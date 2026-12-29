use crate::{
    model::*,
    planning,
    scheduler::{self, Fleet, Host},
    security::{clip, redact},
    store::{Data, Store},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};

pub struct Coordinator {
    pub store: Store,
    pub fleet: Fleet,
    pub simulation: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Cancel,
    Pause,
    Resume,
    Retry,
    Answer {
        question: Id,
        value: String,
    },
    Expand {
        access: Access,
        #[serde(default)]
        combine: bool,
    },
    Resolve {
        run: Id,
        confirmed_stopped: bool,
    },
    Comment {
        note: Id,
        run: Id,
        #[serde(default)]
        path: String,
        line: Option<u32>,
        body: String,
    },
    Mark {
        note: Id,
        resolved: bool,
    },
}
fn audit(actor: &str, action: &str, task: Option<Id>) -> Event {
    Event {
        actor: actor.into(),
        at: now(),
        action: action.into(),
        task,
    }
}
fn expire(data: &mut Data, fleet: &Fleet, when: u64) {
    for t in data.tasks.values_mut().filter(|t| t.phase.reserved()) {
        let a = t.attempts.last_mut().unwrap();
        if t.phase == Phase::Offered && when.saturating_sub(a.offered) >= OFFER_TTL {
            a.ended = Some(when);
            a.progress.phase = Phase::Cancelled;
            a.progress.error = "Offer expired before permission to launch".into();
            t.phase = Phase::Queued;
        } else if a.granted.is_some() && !fleet.get(&a.host).is_some_and(|h| h.online(when)) {
            t.phase = Phase::Unknown;
        }
    }
}
fn assign(data: &mut Data, fleet: &Fleet, name: &str, when: u64) {
    for id in scheduler::order(&data.tasks, when) {
        let r = &data.tasks[&id].request;
        let Some(winner) = scheduler::candidates(fleet, &data.tasks, r, &data.policy, when)
            .into_iter()
            .next()
        else {
            continue;
        };
        if winner.host != name || winner.score.is_none() {
            continue;
        }
        let t = data.tasks.get_mut(&id).unwrap();
        t.phase = Phase::Offered;
        t.attempts.push(Attempt {
            id: Id::new_v4(),
            host: name.into(),
            offered: when,
            granted: None,
            ended: None,
            reason: winner.reason,
            progress: Progress {
                phase: Phase::Offered,
                ..Progress::default()
            },
            cancel: false,
            pause: false,
            answer: None,
        });
        break;
    }
}
fn clean(mut progress: Progress) -> Result<Progress> {
    ensure!(
        progress.log.len() <= MAX_TEXT
            && progress.output.len() <= MAX_TEXT
            && progress.diff.len() <= MAX_TEXT,
        "Report exceeds limit"
    );
    ensure!(
        progress.session.len() <= 160
            && progress
                .session
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)),
        "Invalid session"
    );
    if progress.phase == Phase::Waiting {
        let q = progress.question.as_mut().context("Missing question")?;
        q.text = clip(&redact(&q.text), 4096);
    } else {
        progress.question = None
    }
    progress.changes.sanitize();
    progress.log = redact(&progress.log);
    progress.output = redact(&progress.output);
    progress.diff = redact(&progress.diff);
    progress.workspace = clip(&redact(&progress.workspace), 256);
    progress.error = clip(&redact(&progress.error), 1024);
    Ok(progress)
}
fn release(run: Id) -> Control {
    Control {
        run,
        start: false,
        cancel: false,
        pause: false,
        answer: None,
        release: true,
    }
}
fn update(data: &mut Data, fleet: &Fleet, name: &str, u: Update, when: u64) -> Result<Control> {
    let run = u.run;
    let Some((&id, task)) = data
        .tasks
        .iter()
        .find(|(_, t)| t.active_on(name) && t.last().is_some_and(|a| a.id == run))
    else {
        return Ok(release(run));
    };
    let prepared = u.progress.phase == Phase::Offered;
    let first = task.phase == Phase::Offered;
    if first {
        ensure!(prepared, "Worker started without a grant");
        let eligible = scheduler::rank(
            name,
            &fleet[name],
            &task.request,
            &data.tasks,
            &data.policy,
            when,
            true,
        );
        let t = data.tasks.get_mut(&id).unwrap();
        let a = t.attempts.last_mut().unwrap();
        if let Err(reason) = eligible {
            a.progress.error = reason.into();
            a.progress.phase = Phase::Cancelled;
            a.ended = Some(when);
            t.phase = Phase::Queued;
            t.eligible = when + 3;
            return Ok(release(run));
        }
        a.granted = Some(when);
        a.progress.phase = Phase::Starting;
        t.phase = Phase::Starting;
    }
    let t = data.tasks.get_mut(&id).unwrap();
    let a = t.attempts.last_mut().unwrap();
    if !prepared {
        ensure!(
            u.progress.phase != Phase::Queued && u.progress.revision > 0,
            "Invalid progress"
        );
        if u.progress.revision > a.progress.revision {
            let progress = clean(u.progress)?;
            if let Some(group) = progress.workspace_group {
                ensure!(
                    fleet[name]
                        .metrics
                        .projects
                        .get(&t.request.project)
                        .and_then(|p| p.sync_id)
                        == Some(group),
                    "Workspace pairing changed"
                );
            }
            if let Some(cp) = &progress.checkpoint {
                cp.validate()?;
                ensure!(
                    cp.blob.run == run
                        && progress.phase == Phase::Completed
                        && fleet[name]
                            .metrics
                            .projects
                            .get(&t.request.project)
                            .and_then(|p| p.sync_id)
                            == Some(cp.group),
                    "Invalid checkpoint owner"
                );
            }
            if let Some(tr) = &progress.transfer {
                tr.blob.validate()?;
                ensure!(tr.done <= tr.blob.bytes, "Invalid transfer progress");
            }
            if let Some(conflict) = &progress.conflict {
                ensure!(
                    progress.phase == Phase::Waiting
                        && conflict.path.len() <= 1024
                        && [&conflict.base, &conflict.left, &conflict.right]
                            .into_iter()
                            .flatten()
                            .all(|x| x.len() <= crate::ade::MAX_RESOLUTION),
                    "Invalid conflict request"
                );
            }
            if a.answer.as_ref().is_some_and(|answer| {
                progress
                    .question
                    .as_ref()
                    .is_none_or(|q| q.id != answer.question)
            }) {
                a.answer = None
            }
            a.progress = progress;
        }
        t.phase = a.progress.phase;
        if t.phase.terminal() {
            a.ended = Some(when);
            if t.phase == Phase::Failed
                && a.progress.retry_safe
                && !a.cancel
                && t.retry_count < t.request.retries
            {
                t.retry_count += 1;
                t.phase = Phase::Queued;
                t.eligible = when + 5 * (1 << t.retry_count);
            }
            return Ok(release(run));
        }
    }
    Ok(Control {
        run,
        start: prepared && a.granted.is_some() && !a.cancel,
        cancel: a.cancel,
        pause: a.pause,
        answer: a.answer.clone(),
        release: false,
    })
}
impl Coordinator {
    pub fn open(dir: &Path, simulation: bool) -> Result<Self> {
        Ok(Self {
            store: Store::open(dir)?,
            fleet: Fleet::new(),
            simulation,
        })
    }
    pub fn submit(&mut self, actor: &str, mut request: Request) -> Result<Id> {
        request.validate()?;
        ensure!(
            request.work.as_ref().is_none_or(|w| w.upstream.is_empty()),
            "Start a plan to delegate checkpoint selection"
        );
        let id = request.id;
        let tasks = &self.store.data.tasks;
        if let Some(parent) = request.follow {
            let prior = tasks.get(&parent).context("Unknown parent task")?;
            let a = prior.last().context("No session")?;
            ensure!(
                prior.phase == Phase::Completed && !a.progress.session.is_empty(),
                "No completed session to resume"
            );
            ensure!(
                request.provider == prior.request.provider
                    && request.project == prior.request.project
                    && request.access <= prior.request.access,
                "Follow-up must use the same provider, project and permission ceiling"
            );
            ensure!(
                request.host.is_empty() || request.host == a.host,
                "Session pinned to original worker"
            );
            request.host = a.host.clone();
        }
        if let Some(t) = tasks.get(&id) {
            ensure!(
                t.request == request,
                "Request ID already used with different input"
            );
            return Ok(id);
        }
        let mut pending_source = false;
        if let Some(source) = request.handoff {
            let prior = tasks.get(&source).context("Unknown handoff source")?;
            ensure!(
                prior.request.project == request.project
                    && request.access <= prior.request.access
                    && prior.request.kind != Kind::Terminal
                    && !prior.request.maintenance(),
                "The previous session cannot grant this access or project"
            );
            let a = prior.last().context("Wait until the source is assigned")?;
            ensure!(a.granted.is_some(), "Wait for the original worker to start");
            if let Some(w) = &request.work {
                ensure!(
                    w.op == crate::ade::Operation::Agent
                        && (crate::ade::continuation(tasks, prior)
                            .is_some_and(|(run, group)| w.sources == [run] && group == w.group)
                            || crate::ade::recovered(tasks, a.id, w.sources[0], w.group)),
                    "Use this session's project checkpoint"
                );
                pending_source = !prior.phase.terminal();
            } else {
                ensure!(
                    request.access == Access::Read
                        && prior.request.access == Access::Read
                        && prior.request.work.is_none()
                        && crate::ade::continuation(tasks, prior).is_none(),
                    "Choose the original checkpoint to move a workspace"
                );
            }
        }
        if !pending_source {
            crate::ade::inputs(tasks, &request)?;
        }
        ensure!(
            request.dependencies.iter().all(|d| tasks.contains_key(d)),
            "Unknown dependency"
        );
        let mut data = self.store.data.clone();
        data.tasks.insert(id, Task::new(request, now()));
        self.store
            .commit(data, vec![audit(actor, "submitted", Some(id))])?;
        Ok(id)
    }
    pub fn action(&mut self, actor: &str, id: Id, action: Action, admin: bool) -> Result<()> {
        let mut data = self.store.data.clone();
        let t = data.tasks.get_mut(&id).context("Unknown task")?;
        let phase = t.phase;
        ensure!(
            admin || t.request.access != Access::Full,
            "Full access requires an administrator"
        );
        let a = t.attempts.last_mut();
        let what = match action {
            Action::Comment {
                note,
                run,
                path,
                line,
                body,
            } => {
                let target = t
                    .attempts
                    .iter()
                    .find(|a| a.id == run)
                    .context("Review run not found")?;
                ensure!(
                    !note.is_nil()
                        && !body.trim().is_empty()
                        && body.len() <= 4096
                        && !body.contains('\0'),
                    "Write a review note up to 4 KiB"
                );
                ensure!(
                    path.is_empty() || target.progress.changes.files.contains(&path),
                    "Select a file in this change"
                );
                ensure!(
                    line.is_none_or(|n| !path.is_empty() && n > 0),
                    "Select the filename for this line"
                );
                let body = redact(body.trim());
                if let Some(existing) = t.notes.iter().find(|n| n.id == note) {
                    ensure!(
                        existing.run == run
                            && existing.path == path
                            && existing.line == line
                            && existing.body == body
                            && existing.by == actor,
                        "Review note ID already used"
                    );
                    return Ok(());
                }
                ensure!(t.notes.len() < 256, "Review thread full. Start a follow-up");
                t.notes.push(crate::ade::Note {
                    id: note,
                    run,
                    by: actor.into(),
                    when: now(),
                    path,
                    line,
                    body,
                    resolved_by: None,
                });
                "added review note"
            }
            Action::Mark { note, resolved } => {
                let note = t
                    .notes
                    .iter_mut()
                    .find(|n| n.id == note)
                    .context("Review note missing")?;
                if note.resolved_by.is_some() == resolved {
                    return Ok(());
                }
                note.resolved_by = resolved.then(|| actor.to_owned());
                if resolved {
                    "resolved review note"
                } else {
                    "reopened review note"
                }
            }
            Action::Cancel => {
                if phase.terminal() {
                    return Ok(());
                }
                if phase == Phase::Queued || phase == Phase::Offered {
                    t.phase = Phase::Cancelled;
                    if phase == Phase::Offered {
                        let a = a.unwrap();
                        a.ended = Some(now());
                        a.progress.phase = Phase::Cancelled;
                    }
                } else {
                    let a = a.unwrap();
                    a.cancel = true;
                    a.pause = false;
                }
                "cancel requested"
            }
            Action::Pause | Action::Resume => {
                let pause = matches!(action, Action::Pause);
                let a = a.context("No execution")?;
                ensure!(
                    !t.request.maintenance()
                        && t.request.kind != Kind::Terminal
                        && matches!(phase, Phase::Running | Phase::Paused)
                        && !a.cancel
                        && self.fleet.get(&a.host).is_some_and(|h| h.metrics.can_pause),
                    "Pause unavailable"
                );
                a.pause = pause;
                if pause {
                    "pause requested"
                } else {
                    "resume requested"
                }
            }
            Action::Retry => {
                ensure!(
                    matches!(phase, Phase::Failed | Phase::Cancelled),
                    "Only confirmed failures or cancellations can retry"
                );
                t.phase = Phase::Queued;
                t.eligible = now();
                "operator retry"
            }
            Action::Answer { question, value } => {
                ensure!(phase == Phase::Waiting, "Question no longer active");
                let a = a.unwrap();
                let q = a.progress.question.as_ref().context("Missing question")?;
                ensure!(
                    question == q.id && q.expires > now() && !a.cancel && a.answer.is_none(),
                    "Expired or already answered"
                );
                ensure!(
                    !value.trim().is_empty()
                        && !value.contains('\0')
                        && value.len()
                            <= if a.progress.conflict.is_some() {
                                crate::ade::MAX_RESOLUTION
                            } else {
                                4096
                            },
                    "Invalid answer"
                );
                if let Some(conflict) = &a.progress.conflict {
                    ensure!(
                        matches!(value.as_str(), "left" | "right")
                            || (conflict.editable && value.starts_with("manual\n")),
                        "Choose a side or resolve the text"
                    );
                }
                if q.approval {
                    ensure!(
                        matches!(value.as_str(), "allow" | "deny"),
                        "Choose allow or deny"
                    )
                }
                let event = if !q.approval {
                    "replied"
                } else if value == "allow" {
                    "approved once"
                } else {
                    "denied"
                };
                a.answer = Some(Answer { question, value });
                event
            }
            Action::Expand { access, combine } => {
                ensure!(
                    admin || access == Access::Read,
                    "Administrator required for write delegation"
                );
                if t.expanded {
                    return Ok(());
                }
                planning::expand(&mut data.tasks, id, access, now(), combine)?;
                if combine {
                    "approved plan with branch integration"
                } else {
                    "approved plan"
                }
            }
            Action::Resolve {
                run,
                confirmed_stopped,
            } => {
                ensure!(
                    admin && phase == Phase::Unknown && confirmed_stopped,
                    "Verify supervisor termination before releasing a reservation"
                );
                let a = a.unwrap();
                ensure!(a.id == run, "Different attempt");
                a.ended = Some(now());
                a.progress.phase = Phase::Failed;
                a.progress.error = "Operator verified stopped".into();
                t.phase = Phase::Failed;
                "operator verified stopped"
            }
        };
        self.store.commit(data, vec![audit(actor, what, Some(id))])
    }
    pub fn policy(&mut self, actor: &str, p: Policy) -> Result<()> {
        p.validate()?;
        let mut data = self.store.data.clone();
        data.policy = p;
        self.store
            .commit(data, vec![audit(actor, "changed scheduling policy", None)])
    }
    pub fn tick(&mut self, when: u64) -> Result<()> {
        if !self.store.data.tasks.values().any(|t| t.phase.reserved()) {
            return Ok(());
        }
        let mut next = self.store.data.clone();
        expire(&mut next, &self.fleet, when);
        self.store.commit(next, vec![])
    }
    pub fn poll(&mut self, name: &str, mut poll: Poll, when: u64) -> Result<Reply> {
        ensure!(
            label(name) && poll.protocol == PROTOCOL && !poll.instance.is_nil(),
            "Invalid protocol or identity"
        );
        ensure!(
            self.simulation == poll.metrics.simulated,
            "Worker type does not match coordinator mode"
        );
        poll.metrics.validate()?;
        ensure!(poll.updates.len() <= MAX_SLOTS * 2, "Too many updates");
        let mut runs = BTreeSet::new();
        ensure!(
            poll.updates.iter().all(|u| runs.insert(u.run)),
            "Duplicate attempts"
        );
        let mut events = vec![];
        if let Some(h) = self.fleet.get_mut(name)
            && h.instance == poll.instance
        {
            h.observe(poll.metrics, when, &self.store.data.policy);
        } else {
            if self.fleet.get(name).is_some_and(|h| h.online(when)) {
                bail!("Another worker is using this name")
            }
            self.fleet.insert(
                name.into(),
                Host::new(poll.instance, poll.metrics, when, &self.store.data.policy),
            );
            events.push(audit(name, "connected", None));
        }
        // The common idle heartbeat updates only in-memory telemetry. Do not copy
        // historical transcripts or start a write transaction while the queue is idle.
        if poll.updates.is_empty()
            && events.is_empty()
            && self.store.data.tasks.values().all(|t| t.phase.terminal())
        {
            return Ok(Reply::default());
        }
        let mut next = self.store.data.clone();
        expire(&mut next, &self.fleet, when);
        for t in next.tasks.values_mut().filter(|t| t.active_on(name)) {
            let a = t.last().unwrap();
            if a.granted.is_some() && !runs.contains(&a.id) {
                t.phase = Phase::Unknown
            }
        }
        let mut reply = Reply::default();
        for u in poll.updates.drain(..) {
            reply
                .controls
                .push(update(&mut next, &self.fleet, name, u, when)?);
        }
        planning::bind_ready(&mut next.tasks);
        assign(&mut next, &self.fleet, name, when);
        for t in next
            .tasks
            .values()
            .filter(|t| t.active_on(name) && t.phase == Phase::Offered)
        {
            let a = t.last().unwrap();
            let r = &t.request;
            let prior = r.follow.and_then(|id| next.tasks[&id].last());
            reply.offers.push(Offer {
                run: a.id,
                request: r.clone(),
                session: prior
                    .map(|x| x.progress.session.clone())
                    .unwrap_or_default(),
                workspace: r
                    .work
                    .as_ref()
                    .and_then(|w| w.owner)
                    .or_else(|| crate::ade::space_id(&next.tasks, r)),
                context: planning::dependency_context(&next.tasks, r),
                checkpoints: crate::ade::inputs(&next.tasks, r)?,
            });
        }
        self.store.commit(next, events)?;
        Ok(reply)
    }
}
