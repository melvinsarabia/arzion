use crate::{
    coordinator::{Action, Coordinator},
    model::*,
};
use tempfile::tempdir;
fn request() -> Request {
    Request {
        id: Id::new_v4(),
        prompt: "Synthetic check".into(),
        ..Request::default()
    }
}
fn fixture(cpu: u32) -> Poll {
    Poll {
        protocol: PROTOCOL,
        instance: Id::new_v4(),
        metrics: Metrics {
            cpu,
            cores: 6,
            slots: 1,
            free_mb: 8000,
            total_mb: 16000,
            providers: vec![Provider::Codex],
            projects: std::collections::BTreeMap::from([(
                "scratch".into(),
                Project {
                    disk_mb: 5000,
                    ..Default::default()
                },
            )]),
            simulated: true,
            ..Default::default()
        },
        updates: vec![],
    }
}
fn report(run: Id, phase: Phase, revision: u64) -> Update {
    Update {
        run,
        progress: Progress {
            phase,
            revision,
            ..Default::default()
        },
    }
}
#[test]
fn recover_and_fence() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let mut c = Coordinator::open(dir.path(), true)?;
    let mut h = fixture(10);
    let r = request();
    let id = r.id;
    c.submit("admin", r.clone())?;
    c.submit("admin", r.clone())?;
    assert!(
        c.submit(
            "admin",
            Request {
                prompt: "other".into(),
                ..r
            }
        )
        .is_err()
    );
    let start = now();
    let first = c.poll("desk", h.clone(), start)?.offers[0].run;
    c.tick(start + 31)?;
    let run = c.poll("desk", h.clone(), start + 32)?.offers[0].run;
    assert_ne!(run, first);
    h.updates = vec![
        report(first, Phase::Offered, 0),
        report(run, Phase::Offered, 0),
    ];
    let reply = c.poll("desk", h.clone(), start + 33)?;
    assert!(reply.controls[0].release && reply.controls[1].start);
    drop(c);
    let mut c = Coordinator::open(dir.path(), true)?;
    assert_eq!(c.store.data.tasks[&id].phase, Phase::Unknown);
    assert!(c.poll("other", fixture(5), start + 70)?.offers.is_empty());
    let mut other = fixture(5);
    other.updates = vec![report(run, Phase::Completed, 3)];
    assert!(c.poll("third", other, start + 70)?.controls[0].release);
    assert_eq!(c.store.data.tasks[&id].phase, Phase::Unknown);
    h.updates = vec![report(run, Phase::Running, 1)];
    assert!(!c.poll("desk", h.clone(), start + 70)?.controls[0].start);
    h.updates = vec![report(run, Phase::Completed, 2)];
    for _ in 0..2 {
        assert!(c.poll("desk", h.clone(), start + 72)?.controls[0].release);
    }
    drop(c);
    let c = Coordinator::open(dir.path(), true)?;
    assert_eq!(c.store.data.tasks.len(), 1);
    assert_eq!(c.store.data.tasks[&id].phase, Phase::Completed);
    assert_eq!(
        c.store
            .events(0)?
            .iter()
            .filter(|(_, e)| e.action == "completed")
            .count(),
        1
    );
    Ok(())
}
#[test]
fn priority_dependencies_and_approval() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let mut c = Coordinator::open(dir.path(), true)?;
    let h = fixture(10);
    let low = c.submit("a", request())?;
    let high = c.submit(
        "a",
        Request {
            priority: 4,
            ..request()
        },
    )?;
    c.submit(
        "a",
        Request {
            dependencies: vec![low],
            priority: 4,
            ..request()
        },
    )?;
    let reply = c.poll("desk", h.clone(), now())?;
    assert_eq!(reply.offers[0].request.id, high);
    let run = reply.offers[0].run;
    let mut h = h;
    h.updates = vec![report(run, Phase::Offered, 0)];
    assert!(c.poll("desk", h.clone(), now())?.controls[0].start);
    let q = Id::new_v4();
    h.updates = vec![report(run, Phase::Waiting, 1)];
    h.updates[0].progress.question = Some(Question {
        id: q,
        text: "Allow?".into(),
        approval: true,
        expires: now() + 60,
    });
    assert!(c.poll("desk", h.clone(), now())?.offers.is_empty());
    let answer = Action::Answer {
        question: q,
        value: "deny".into(),
    };
    c.action("admin", high, answer.clone(), true)?;
    assert!(c.action("admin", high, answer, true).is_err());
    assert_eq!(
        c.poll("desk", h.clone(), now())?.controls[0]
            .answer
            .as_ref()
            .unwrap()
            .value,
        "deny"
    );
    c.action("admin", high, Action::Cancel, true)?;
    assert!(c.poll("desk", h.clone(), now())?.controls[0].cancel);
    h.updates = vec![report(run, Phase::Cancelled, 2)];
    let reply = c.poll("desk", h, now())?;
    assert_eq!(reply.offers[0].request.id, low);
    Ok(())
}
#[test]
fn migration_and_reopen() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let id = Id::new_v4();
    std::fs::write(
        dir.path().join("queue.json"),
        serde_json::to_vec(
            &serde_json::json!([{"id":id,"provider":"codex","prompt":"old","host":"desk","result":null,"reason":"old claim"}]),
        )?,
    )?;
    for _ in 0..2 {
        let c = Coordinator::open(dir.path(), false)?;
        assert_eq!(c.store.data.tasks[&id].phase, Phase::Unknown);
    }
    Ok(())
}

#[test]
fn concurrent_worktrees() -> anyhow::Result<()> {
    use crate::{security::write_json, workspace::*};
    use std::{fs, process::Command};
    let root = tempdir()?;
    let repo = root.path().join("repo");
    fs::create_dir(&repo)?;
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["-c", "core.hooksPath=", "-c", "commit.gpgSign=false"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init", "-q"]);
    fs::write(repo.join("a.txt"), "base\n")?;
    git(&["add", "a.txt"]);
    git(&[
        "-c",
        "user.name=Arzion Test",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-qm",
        "fixture",
    ]);
    fs::write(repo.join("a.txt"), "local edits\n")?;
    let mut config = Config::default();
    config.projects.insert(
        "fixture".into(),
        Checkout {
            root: repo.clone(),
            access: Access::Write,
            worktrees: true,
            ..Default::default()
        },
    );
    write_json(&root.path().join("worker.json"), &config)?;
    let offer = || Offer {
        request: Request {
            access: Access::Write,
            project: "fixture".into(),
            ..request()
        },
        run: Id::new_v4(),
        session: String::new(),
        workspace: None,
        context: String::new(),
        checkpoints: vec![],
    };
    let one = offer();
    let two = offer();
    let a = Space::prepare(root.path(), &config, &one)?;
    let b = Space::prepare(root.path(), &config, &two)?;
    assert_ne!(a.port, b.port);
    assert_ne!(a.record.branch, b.record.branch);
    assert_ne!(a.record.folder, b.record.folder);
    let original = fs::read(b.record.folder.join("a.txt"))?;
    fs::write(a.record.folder.join("a.txt"), "change A\n")?;
    fs::write(b.record.folder.join("a.txt"), "change B\n")?;
    assert!(a.diff()?.contains("+change A"));
    assert!(b.diff()?.contains("+change B"));
    let mut tasks = Tasks::new();
    for (o, space) in [(&one, &a), (&two, &b)] {
        let mut task = Task::new(o.request.clone(), 10);
        let (_, changes) = space.changes()?;
        assert_eq!(changes.files, vec!["a.txt"]);
        let progress = Progress {
            changes,
            workspace: space.record.branch.clone(),
            phase: Phase::Completed,
            ..Default::default()
        };
        task.phase = Phase::Completed;
        task.attempts.push(Attempt {
            id: o.run,
            host: "self".into(),
            offered: 11,
            granted: Some(12),
            ended: Some(33),
            reason: String::new(),
            progress,
            cancel: false,
            pause: false,
            answer: None,
        });
        tasks.insert(o.request.id, task);
    }
    assert_eq!(
        overlaps(&tasks[&one.request.id], &tasks),
        vec![(two.request.id, vec!["a.txt".into()])]
    );
    assert!(Changes::valid_pr("https://github.com/owner/repo/pull/12"));
    assert!(!Changes::valid_pr(
        "https://github.com/owner/repo/pull/12?token=123"
    ));
    assert_eq!(fs::read_to_string(repo.join("a.txt"))?, "local edits\n");
    assert!(cleanup(root.path(), one.run).is_err());
    drop(a);
    assert!(cleanup(root.path(), one.run).is_err());
    fs::write(b.record.folder.join("a.txt"), original)?;
    drop(b);
    cleanup(root.path(), two.run)?;
    Ok(())
}

#[test]
fn saturated_queue_persists_then_starts_when_capacity_recovers() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let mut c = Coordinator::open(dir.path(), true)?;
    let start = now();
    let desktop = fixture(90);
    let mut laptop = fixture(92);
    let id = c.submit("owner", request())?;
    assert!(c.poll("desktop", desktop.clone(), start)?.offers.is_empty());
    assert!(c.poll("laptop", laptop.clone(), start)?.offers.is_empty());
    assert_eq!(c.store.data.tasks[&id].phase, Phase::Queued);
    drop(c);
    let mut c = Coordinator::open(dir.path(), true)?;
    assert_eq!(c.store.data.tasks[&id].phase, Phase::Queued);
    assert!(
        c.poll("desktop", desktop.clone(), start + 1)?
            .offers
            .is_empty()
    );
    assert!(
        c.poll("laptop", laptop.clone(), start + 1)?
            .offers
            .is_empty()
    );
    laptop.metrics.cpu = 15;
    for i in 2..=36 {
        assert!(
            c.poll("desktop", desktop.clone(), start + i)?
                .offers
                .is_empty()
        );
        let reply = c.poll("laptop", laptop.clone(), start + i)?;
        if let Some(offer) = reply.offers.first() {
            assert!(i >= 22);
            assert_eq!(offer.request.id, id);
            laptop.updates = vec![report(offer.run, Phase::Offered, 0)];
            assert!(c.poll("laptop", laptop.clone(), start + i + 1)?.controls[0].start);
            assert_eq!(c.store.data.tasks[&id].phase, Phase::Starting);
            return Ok(());
        }
    }
    panic!("The queued task was never offered");
}

#[test]
fn stable_ranking_uses_successful_history_only_when_comparable() -> anyhow::Result<()> {
    use crate::scheduler::*;
    let mut tasks = Tasks::new();
    let policy = Policy::default();
    let hosts = Fleet::from_iter(["a", "b"].map(|name| {
        (
            name.into(),
            Host::new(Id::new_v4(), fixture(15).metrics, 500, &policy),
        )
    }));
    let next = request();
    let winner = |ts: &Tasks| candidates(&hosts, ts, &next, &policy, 500)[0].host.clone();
    assert_eq!(winner(&tasks), "a");
    for (name, seconds) in [("a", 50), ("b", 10)] {
        for duration in [seconds, seconds + 1, 999] {
            let mut t = Task::new(request(), 10);
            t.phase = Phase::Completed;
            t.attempts.push(Attempt {
                id: Id::new_v4(),
                host: name.into(),
                offered: 11,
                granted: Some(12),
                ended: Some(12 + duration),
                reason: String::new(),
                progress: Progress {
                    phase: Phase::Completed,
                    ..Default::default()
                },
                cancel: false,
                pause: false,
                answer: None,
            });
            tasks.insert(t.request.id, t);
        }
        assert_eq!(estimate(&tasks, name, &next), Some(seconds + 1));
        if name == "a" {
            assert_eq!(winner(&tasks), "a");
        }
    }
    assert_eq!(winner(&tasks), "b");
    assert_eq!(
        estimate(
            &tasks,
            "b",
            &Request {
                size: Size::Heavy,
                ..next
            }
        ),
        None
    );
    Ok(())
}

#[test]
fn mesh_reflects_reports_and_view_permissions() -> anyhow::Result<()> {
    use crate::{server::View, ui::render};
    let dir = tempdir()?;
    let mut c = Coordinator::open(dir.path(), true)?;
    let mut laptop = fixture(31);
    laptop.metrics.battery = Some(72);
    laptop.metrics.free_mb = 2600;
    laptop.metrics.reserve_mb = 2048;
    laptop.metrics.plugged = Some(false);
    c.poll("laptop", laptop.clone(), now())?;
    c.poll("desktop", fixture(8), now())?;
    c.poll("third", fixture(16), now())?;
    let mut view = View {
        machine: "laptop".into(),
        range: 180,
        ..Default::default()
    };
    let map = render(&c, &view, false, "guest");
    assert!(map.contains("Low memory"));
    assert!(map.contains("Arzion Mesh") && map.contains("Arzion Core"));
    assert!(map.contains("31% CPU") && map.contains("72%") && map.contains("last 180 seconds"));
    assert!(map.contains("roster-third") && !map.contains("{{SAMPLES}}"));
    view.mode = "list".into();
    let list = render(&c, &view, false, "guest");
    assert!(!list.contains("class=\"topology\""));
    assert!(list.contains("roster-laptop") && list.contains("roster-desktop"));
    view.page = "settings".into();
    let operator = render(&c, &view, false, "guest");
    assert!(!operator.contains("name=\"cpu_stop\""));
    assert!(render(&c, &view, true, "operator").contains("name=\"cpu_stop\""));
    view.page = "new".into();
    assert!(!render(&c, &view, false, "guest").contains("value=\"full\""));
    assert!(render(&c, &view, true, "admin").contains("value=\"full\""));
    Ok(())
}

#[test]
fn read_only_sample_alias_shares_one_checkout() -> anyhow::Result<()> {
    use crate::{server::View, ui::render};
    let dir = tempdir()?;
    let mut c = Coordinator::open(dir.path(), true)?;
    let mut host = fixture(10);
    host.metrics.slots = 2;
    let p = Project {
        disk_mb: 4096,
        ..Project::default()
    };
    host.metrics.projects.insert("arzion".into(), p.clone());
    host.metrics.projects.insert(
        "relay".into(),
        Project {
            alias_of: Some("arzion".into()),
            ..p
        },
    );
    let legacy = Request {
        project: "relay".into(),
        ..request()
    };
    let next = Request {
        project: "arzion".into(),
        ..request()
    };
    c.submit("admin", legacy)?;
    let start = now();
    assert_eq!(c.poll("desktop", host, start)?.offers.len(), 1);
    let candidates = crate::scheduler::candidates(
        &c.fleet,
        &c.store.data.tasks,
        &next,
        &c.store.data.policy,
        start + 11,
    );
    assert_eq!(candidates[0].reason, "Checkout reserved");
    let new = render(
        &c,
        &View {
            page: "new".into(),
            ..Default::default()
        },
        true,
        "admin",
    );
    assert!(new.contains("value=\"arzion\"") && !new.contains("value=\"relay\""));
    Ok(())
}

#[test]
fn handoff_waits_for_source_and_opens_a_fresh_session() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let mut c = Coordinator::open(dir.path(), true)?;
    let mut a = fixture(10);
    let mut b = fixture(8);
    b.metrics.providers = vec![Provider::Claude];
    let parent = c.submit(
        "owner",
        Request {
            prompt: "Find the module. token=DO_NOT_COPY".into(),
            host: "one".into(),
            ..request()
        },
    )?;
    let start = now();
    let run = c.poll("one", a.clone(), start)?.offers[0].run;
    a.updates = vec![report(run, Phase::Offered, 0)];
    c.poll("one", a.clone(), start + 1)?;
    let child = c.submit(
        "owner",
        Request {
            provider: Provider::Claude,
            handoff: Some(parent),
            host: "two".into(),
            ..request()
        },
    )?;
    assert!(c.poll("two", b.clone(), start + 2)?.offers.is_empty());
    a.updates = vec![report(run, Phase::Completed, 2)];
    a.updates[0].progress.session = "codex-private-session".into();
    a.updates[0].progress.output = "scheduler.rs".into();
    c.poll("one", a, start + 3)?;
    assert!(
        c.poll("two", b.clone(), start + 4)?.offers.is_empty(),
        "legacy worker must not receive handoffs"
    );
    b.metrics.ade = true;
    let offer = c.poll("two", b, start + 5)?.offers.pop().unwrap();
    assert_eq!(offer.request.id, child);
    assert!(offer.session.is_empty() && offer.workspace.is_none());
    assert!(offer.context.contains("scheduler.rs"));
    assert!(
        !offer.context.contains("DO_NOT_COPY") && !offer.context.contains("codex-private-session")
    );
    Ok(())
}
#[test]
fn workspace_jobs_require_paired_checkout_not_a_provider() {
    use crate::{
        ade::{Operation, Work},
        scheduler::{Reserved, capacity},
    };
    let id = Id::new_v4();
    let mut m = fixture(10).metrics;
    m.providers.clear();
    m.ade = true;
    m.projects.insert(
        "app".into(),
        Project {
            sync_id: Some(id),
            access: Access::Write,
            revision: "a".repeat(40),
            worktrees: true,
            disk_mb: 5000,
            ..Default::default()
        },
    );
    let r = Request {
        host: "desk".into(),
        access: Access::Write,
        project: "app".into(),
        work: Some(Work {
            group: id,
            op: Operation::Capture,
            expected: "a".repeat(40),
            ..Default::default()
        }),
        ..request()
    };
    r.validate().unwrap();
    assert!(capacity(&m, &r, &Reserved::default(), 1).is_ok());
    m.projects.get_mut("app").unwrap().sync_id = Some(Id::new_v4());
    assert!(capacity(&m, &r, &Reserved::default(), 1).is_err());
}
