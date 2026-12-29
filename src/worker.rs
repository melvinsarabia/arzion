use crate::{
    agent,
    model::*,
    scheduler::{Reserved, capacity},
    security::{clip, create_file, private_dir, read_token, redact, write_json},
    telemetry::Monitor,
    workspace::{Config, Space, command},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    thread,
    time::{Duration, Instant},
};

pub fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn lock(path: &Path) -> Result<File> {
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    f.try_lock()
        .context("A process already owns this directory")?;
    Ok(f)
}
#[derive(Serialize, Deserialize)]
struct LocalJob {
    offer: Offer,
    simulation: bool,
}
/// A follow-up reuses the first turn's folder. Resolve refresh requests
/// through the worker's own journal, never through a submitted path.
pub(crate) fn recorded_workspace(dir: &Path, run: Id, project: &str) -> Result<Id> {
    let original: LocalJob = read(&dir.join("attempts").join(run.to_string()).join("job.json"))?;
    ensure!(
        original.offer.run == run
            && original.offer.request.project == project
            && original.offer.request.access != Access::Read,
        "Invalid retained workspace"
    );
    Ok(original.offer.workspace.unwrap_or(run))
}

pub struct Journal {
    pub(crate) folder: PathBuf,
    pub status: Progress,
}
impl Journal {
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: folder.to_owned(),
            status: Progress::default(),
        }
    }
    pub fn save(&mut self) -> Result<()> {
        self.status.revision += 1;
        write_json(&self.folder.join("status.json"), &self.status)
    }
    pub fn phase(&mut self, phase: Phase) -> Result<()> {
        self.status.phase = phase;
        self.save()
    }
    pub fn log(&mut self, text: &str) {
        let s = &mut self.status.log;
        s.push_str(&clip(&redact(text), 4096));
        s.push('\n');
        if s.len() > MAX_TEXT {
            let n = s.ceil_char_boundary(s.len() - MAX_TEXT + 32);
            s.replace_range(..n, "[older output omitted]\n");
        }
    }
    pub fn control(&self) -> Result<Control> {
        read(&self.folder.join("control.json"))
    }
    pub fn ask(&mut self, text: &str, approval: bool) -> Result<()> {
        self.status.question = Some(Question {
            id: Id::new_v4(),
            approval,
            text: clip(&redact(text), 4096),
            expires: now() + 900,
        });
        self.phase(Phase::Waiting)
    }
    pub fn answer(&mut self, control: &Control) -> Result<Option<String>> {
        let Some(q) = &self.status.question else {
            return Ok(None);
        };
        ensure!(now() < q.expires, "Interaction timed out");
        if let Some(answer) = &control.answer
            && answer.question == q.id
        {
            self.status.question = None;
            self.status.conflict = None;
            self.phase(Phase::Running)?;
            return Ok(Some(answer.value.clone()));
        }
        Ok(None)
    }
    fn run(&mut self, dir: &Path, job: &LocalJob) -> Result<Phase> {
        let c = Config::load(dir)?;
        c.authorize(&job.offer)?;
        let control = self.control()?;
        if control.cancel {
            return Ok(Phase::Cancelled);
        }
        ensure!(
            control.start && control.run == job.offer.run,
            "Start grant missing"
        );
        self.log("Start grant recorded");
        self.phase(Phase::Starting)?;
        if job.simulation {
            return self.simulate(&job.offer);
        }
        for cp in &job.offer.checkpoints {
            crate::transfer::receive(self, &cp.blob)?;
        }
        if self.control()?.cancel {
            return Ok(Phase::Cancelled);
        }
        if job.offer.request.maintenance() {
            return crate::workspace::portable::run(self, dir, &c, &job.offer);
        }
        let space = Space::prepare(dir, &c, &job.offer)?;
        self.status.port = Some(space.port);
        self.status.workspace_group = space.checkout.sync_id;
        self.status.workspace = if space.record.branch.is_empty() {
            job.offer.request.project.clone()
        } else {
            space.record.branch.clone()
        };
        self.log("Workspace ready");
        self.save()?;
        space.hook(&space.checkout.setup)?;
        let result = if self.control()?.cancel {
            Ok(Phase::Cancelled)
        } else if job.offer.request.kind == Kind::Terminal {
            crate::terminal::execute(&c, &job.offer, &space, self)
        } else {
            agent::execute(&c, &job.offer, &space, self)
        };
        let teardown = space.hook(&space.checkout.teardown);
        // A portable writer's diff must pass the same path and content checks
        // as the pack. Never publish an unchecked diff on failure or cancellation.
        if space.checkout.sync_id.is_none() {
            match space.changes() {
                Ok((diff, changes)) => {
                    self.status.diff = diff;
                    self.status.changes = changes;
                }
                Err(_) => self.log("Git diff unavailable. Inspect the retained checkout."),
            }
        }
        let phase = result?;
        teardown?;
        if phase == Phase::Completed {
            crate::workspace::portable::export(self, &job.offer, &space)?;
        }
        Ok(phase)
    }
    fn simulate(&mut self, offer: &Offer) -> Result<Phase> {
        self.status.session = if offer.session.is_empty() {
            Id::new_v4().to_string()
        } else {
            offer.session.clone()
        };
        self.log("Simulated worker · no provider invoked");
        self.phase(Phase::Running)?;
        let mut ticks = 0;
        while ticks < 20 {
            let control = self.control()?;
            if control.cancel {
                return Ok(Phase::Cancelled);
            }
            let next = if control.pause {
                Phase::Paused
            } else {
                Phase::Running
            };
            if self.status.phase != next {
                self.phase(next)?;
            }
            if !control.pause {
                ticks += 1;
            }
            thread::sleep(Duration::from_millis(200));
        }
        self.status.output = if offer.request.kind == Kind::Plan {
            r#"[{"prompt":"Inspect the API contract","provider":"codex","size":"light","after":[]},{"prompt":"Review the test coverage","provider":"claude","size":"light","after":[]}]"#.into()
        } else {
            "Simulated completion".into()
        };
        Ok(Phase::Completed)
    }
}

pub fn supervise(run: Id) -> Result<()> {
    let dir = env::current_dir()?;
    let folder = dir.join("attempts").join(run.to_string());
    let _lock = lock(&folder.join("supervisor.lock"))?;
    let job: LocalJob = read(&folder.join("job.json"))?;
    ensure!(job.offer.run == run, "Run ID mismatch");
    create_file(&folder.join("launched"))?.sync_all()?;
    let mut journal = Journal::new(&folder);
    let phase = match journal.run(&dir, &job) {
        Ok(phase) => phase,
        Err(_) if journal.control().is_ok_and(|control| control.cancel) => Phase::Cancelled,
        Err(err) => {
            journal.status.error = clip(&redact(&err.to_string()), 1024);
            journal.log("Attempt failed. Workspace retained.");
            Phase::Failed
        }
    };
    if phase != Phase::Completed {
        journal.status.checkpoint = None;
    }
    journal.status.question = None;
    journal.status.transfer = None;
    journal.status.conflict = None;
    journal.phase(phase)
}

struct Worker {
    pipes: BTreeMap<Id, thread::JoinHandle<()>>,
    dir: PathBuf,
    name: String,
    key: String,
    instance: Id,
    config: Config,
    sim: Option<u32>,
    monitor: Monitor,
    children: BTreeMap<Id, Child>,
    pending: BTreeSet<Id>,
    agent: ureq::Agent,
}
impl Worker {
    fn folder(&self, id: Id) -> PathBuf {
        self.dir.join("attempts").join(id.to_string())
    }
    fn snapshot(&mut self) -> Result<Poll> {
        let mut updates = vec![];
        let mut active = 0;
        for &run in &self.pending {
            let folder = self.folder(run);
            let file = folder.join("status.json");
            let mut p: Progress = if file.try_exists()? {
                read(&file)?
            } else {
                Progress {
                    phase: Phase::Offered,
                    ..Default::default()
                }
            };
            if !p.phase.terminal() && folder.join("launched").try_exists()? {
                if lock(&folder.join("supervisor.lock")).is_ok() {
                    // Read once more after the lock became available in case completion raced us.
                    if file.try_exists()? {
                        p = read(&file)?;
                    }
                    if !p.phase.terminal() {
                        p.phase = Phase::Unknown;
                        p.revision += 1;
                        p.error = "Supervisor stopped without a confirmed result".into();
                    }
                } else if p.phase == Phase::Offered {
                    p.phase = Phase::Starting;
                    p.revision = 1;
                }
            }
            if !p.phase.terminal() && p.phase != Phase::Offered {
                active += 1;
            }
            updates.push(Update { run, progress: p });
        }
        let metrics = self
            .monitor
            .sample(&self.config, &self.dir, active, self.sim);
        Ok(Poll {
            protocol: PROTOCOL,
            instance: self.instance,
            metrics,
            updates,
        })
    }
    fn accept(&mut self, offer: Offer) -> Result<()> {
        let id = offer.run;
        if self.pending.contains(&id) {
            return Ok(());
        }
        ensure!(self.pending.len() < MAX_SLOTS * 2, "Too many attempts");
        self.config.authorize(&offer)?;
        ensure!(
            offer.request.host.is_empty() || offer.request.host == self.name,
            "Wrong worker"
        );
        let folder = self.folder(id);
        private_dir(&folder)?;
        ensure!(
            !folder.join("released").try_exists()? && !folder.join("launched").try_exists()?,
            "Stale offer"
        );
        write_json(
            &folder.join("job.json"),
            &LocalJob {
                offer,
                simulation: self.sim.is_some(),
            },
        )?;
        self.pending.insert(id);
        Ok(())
    }
    fn apply(&mut self, mut control: Control, poll: &Poll, res: &mut Reserved) -> Result<()> {
        let run = control.run;
        ensure!(self.pending.contains(&run), "Unexpected attempt");
        let folder = self.folder(run);
        if control.release {
            if !folder.join("released").try_exists()? {
                create_file(&folder.join("released"))?.sync_all()?;
            }
            self.pending.remove(&run);
            // Input belongs to the current question only. Completed jobs don’t need it.
            let _ = fs::remove_file(folder.join("control.json"));
            return Ok(());
        }
        let path = folder.join("control.json");
        let launched = folder.join("launched").try_exists()?;
        if launched && control.start {
            return Ok(());
        }
        // The supervisor may have created the launch marker before checking the grant.
        // Retain a previously persisted start while delivering all subsequent controls.
        if launched {
            control.start = true;
        }
        if !path.try_exists()? || read::<Control>(&path)? != control {
            write_json(&path, &control)?;
        }
        if launched || self.children.contains_key(&run) {
            return Ok(());
        }
        if control.cancel {
            let mut journal = Journal::new(&folder);
            return journal.phase(Phase::Cancelled);
        }
        if !control.start {
            return Ok(());
        }
        let job: LocalJob = read(&folder.join("job.json"))?;
        let r = &job.offer.request;
        let metrics = &poll.metrics;
        let workspace_disk = job
            .offer
            .checkpoints
            .iter()
            .map(|cp| cp.reservation_mb())
            .sum::<u64>();
        res.disk = res.disk.saturating_add(workspace_disk);
        let local = capacity(metrics, r, res, self.config.slots);
        if local.is_err() || metrics.cpu >= 95 || metrics.temperature.is_some_and(|v| v >= 95) {
            let mut journal = Journal::new(&folder);
            journal.status.retry_safe = true;
            journal.status.error = local.err().unwrap_or("Host safety limit reached").into();
            return journal.phase(Phase::Failed);
        }
        res.add(r, true, now());
        let mut cmd = command(env::current_exe()?);
        cmd.current_dir(&self.dir)
            .arg("supervise")
            .arg(run.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        match cmd.spawn() {
            Ok(child) => {
                self.children.insert(run, child);
            }
            Err(_) => {
                let mut journal = Journal::new(&folder);
                journal.status.retry_safe = true;
                journal.status.error = "Could not launch local supervisor".into();
                journal.phase(Phase::Failed)?;
            }
        }
        Ok(())
    }
    fn cycle(&mut self, url: &str) -> Result<()> {
        if self.pending.is_empty() {
            let next = Config::load(&self.dir)?;
            if next != self.config {
                self.monitor = Monitor::new(&next, self.sim.is_some());
                self.config = next;
            }
        }
        self.children
            .retain(|_, child| !matches!(child.try_wait(), Ok(Some(_))));
        let poll = self.snapshot()?;
        let mut response = self
            .agent
            .post(url)
            .header("Authorization", format!("Bearer {}", self.key))
            .send_json(&poll)?;
        let reply: Reply = response
            .body_mut()
            .with_config()
            .limit(4 * 1024 * 1024)
            .read_json()?;
        let mut res = Reserved::default();
        for control in reply.controls {
            self.apply(control, &poll, &mut res)?;
        }
        self.pipes.retain(|_, p| !p.is_finished());
        for u in &poll.updates {
            if self.pending.contains(&u.run)
                && let Some(tr) = &u.progress.transfer
                && u.progress.phase == Phase::Running
                && !self.pipes.contains_key(&u.run)
            {
                let folder = self.folder(u.run);
                if !crate::transfer::pending(&folder, &tr.blob) {
                    continue;
                }
                let job: LocalJob = read(&folder.join("job.json"))?;
                ensure!(
                    job.offer.run == u.run
                        && (tr.blob.run == u.run
                            || job.offer.checkpoints.iter().any(|cp| cp.blob == tr.blob)),
                    "Unassigned checkpoint"
                );
                let pipe = crate::transfer::Pipe {
                    base: url
                        .rsplit_once("/v1/poll/")
                        .context("Invalid endpoint")?
                        .0
                        .into(),
                    key: self.key.clone(),
                    agent: self.agent.clone(),
                    folder,
                    run: u.run,
                    blob: tr.blob.clone(),
                };
                self.pipes.insert(u.run, thread::spawn(move || pipe.run()));
            }
        }
        for offer in reply.offers {
            self.accept(offer)?;
        }
        Ok(())
    }
}
pub fn run(name: &str, sim: Option<u32>, dir: &Path, url: &str) -> Result<()> {
    run_with_key(name, sim, dir, url, read_token("worker.key")?)
}
pub fn run_with_key(
    name: &str,
    sim: Option<u32>,
    dir: &Path,
    url: &str,
    key: String,
) -> Result<()> {
    ensure!(
        label(name) && name != "admin" && sim.is_none_or(|v| v <= 100),
        "Invalid worker name or CPU"
    );
    private_dir(dir)?;
    let dir = dir.canonicalize()?;
    let _lock = lock(&dir.join("worker.lock"))?;
    let attempts = dir.join("attempts");
    private_dir(&attempts)?;
    let config = Config::load(&dir)?;
    let mut pending = BTreeSet::new();
    for entry in fs::read_dir(&attempts)? {
        let path = entry?.path();
        if path.join("job.json").try_exists()? && !path.join("released").try_exists()? {
            let job: LocalJob = read(&path.join("job.json"))?;
            ensure!(
                job.simulation == sim.is_some(),
                "Do not share state between test and live workers"
            );
            pending.insert(job.offer.run);
        }
    }
    let monitor = Monitor::new(&config, sim.is_some());
    let endpoint = format!("{url}/v1/poll/{name}");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .max_redirects(0)
        .proxy(None)
        .build()
        .new_agent();
    let mut worker = Worker {
        pipes: BTreeMap::new(),
        dir,
        key,
        config,
        agent,
        name: name.into(),
        instance: Id::new_v4(),
        sim,
        monitor,
        children: BTreeMap::new(),
        pending,
    };
    println!(
        "Arzion Forge · {name} · {} · {}",
        if sim.is_some() { "simulation" } else { "live" },
        worker.monitor_summary()
    );
    thread::sleep(Duration::from_millis(500));
    let mut delay = 1;
    loop {
        let start = Instant::now();
        match worker.cycle(&endpoint) {
            Ok(()) => {
                if delay > 1 {
                    println!("Reconnected")
                };
                delay = 1;
            }
            Err(err) => {
                eprintln!("Poll failed: {}. Retrying.", redact(&err.to_string()));
                delay = (delay * 2).min(12);
            }
        }
        thread::sleep(Duration::from_secs(delay).saturating_sub(start.elapsed()));
    }
}
impl Worker {
    fn monitor_summary(&mut self) -> String {
        let m = self.monitor.sample(&self.config, &self.dir, 0, self.sim);
        format!("{} · {} slots · providers {:?}", m.os, m.slots, m.providers)
    }
}
