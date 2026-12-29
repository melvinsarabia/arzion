use crate::model::*;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};

pub type Fleet = BTreeMap<String, Host>;
#[derive(Clone, Debug, Serialize)]
pub struct Host {
    pub instance: Id,
    pub seen: u64,
    pub metrics: Metrics,
    pub average: u32,
    pub blocked: bool,
    pub reliability: u32,
    pub history: VecDeque<(u64, u32)>,
    #[serde(skip)]
    cool_since: Option<u64>,
}
impl Host {
    pub fn new(instance: Id, metrics: Metrics, when: u64, policy: &Policy) -> Self {
        let cpu = metrics.cpu;
        Self {
            instance,
            seen: when,
            metrics,
            average: cpu,
            blocked: cpu >= policy.cpu_stop,
            reliability: 100,
            history: VecDeque::from([(when, cpu)]),
            cool_since: None,
        }
    }
    pub fn observe(&mut self, metrics: Metrics, when: u64, policy: &Policy) {
        let gap = when.saturating_sub(self.seen);
        self.seen = when;
        self.metrics = metrics;
        if gap == 0 {
            return;
        }
        if gap > FRESH {
            self.history.clear();
        }
        self.reliability = (self.reliability * 9 + if gap <= 6 { 100 } else { 0 }) / 10;
        self.history.push_back((when, self.metrics.cpu));
        self.history.retain(|(t, _)| when.saturating_sub(*t) <= 180);
        let samples = self
            .history
            .iter()
            .rev()
            .take_while(|(t, _)| when.saturating_sub(*t) < 30);
        let (sum, count) = samples.fold((0, 0), |(sum, n), (_, v)| (sum + v, n + 1));
        self.average = sum / count;
        if self.average >= policy.cpu_stop {
            self.blocked = true;
        }
        if self.average < policy.cpu_resume {
            let start = self.cool_since.get_or_insert(when);
            if when.saturating_sub(*start) >= 20 {
                self.blocked = false;
            }
        } else {
            self.cool_since = None
        }
    }
    pub fn online(&self, when: u64) -> bool {
        when.saturating_sub(self.seen) < FRESH
    }
}
#[derive(Default)]
pub struct Reserved {
    pub slots: usize,
    pub ram: u64,
    pub cpu: u64,
    pub disk: u64,
    pub gpu: u64,
    pub pending_ram: u64,
    pub pending_cpu: u64,
    pub latest: Option<u64>,
}
impl Reserved {
    pub fn add(&mut self, r: &Request, pending: bool, at: u64) {
        self.slots += 1;
        self.ram += r.size.mb();
        self.cpu += r.size.cpu();
        self.disk += r.size.disk();
        self.gpu = self.gpu.saturating_add(r.vram_mb);
        if pending {
            self.pending_ram += r.size.mb();
            self.pending_cpu += r.size.cpu()
        }
        self.latest = Some(self.latest.unwrap_or(0).max(at));
    }
    pub fn on(tasks: &Tasks, name: &str, except: Option<Id>, when: u64) -> Self {
        let mut out = Self::default();
        for t in tasks
            .values()
            .filter(|t| t.active_on(name) && Some(t.request.id) != except)
        {
            let a = t.last().unwrap();
            if let Some(w) = &t.request.work {
                for source in &w.sources {
                    if let Some(cp) = crate::ade::checkpoint(tasks, *source) {
                        out.disk = out.disk.saturating_add(cp.reservation_mb());
                    }
                }
            }
            out.add(
                &t.request,
                a.granted.is_none_or(|at| when.saturating_sub(at) < 10),
                a.offered,
            );
        }
        out
    }
}
pub fn capacity(
    m: &Metrics,
    r: &Request,
    res: &Reserved,
    slots: usize,
) -> Result<(u64, u64, usize), &'static str> {
    let Some(project) = m.projects.get(&r.project) else {
        return Err("Missing project");
    };
    if r.kind == Kind::Terminal && !project.terminal {
        return Err("Native terminal disabled");
    }
    if project.access < r.access {
        return Err("Access profile unavailable");
    }
    if !r.base.is_empty() && project.revision != r.base {
        return Err("Base commit unavailable");
    }
    if (r.work.is_some() || r.handoff.is_some()) && !m.ade {
        return Err("Worker update required");
    }
    if let Some(w) = &r.work {
        use crate::ade::Operation;
        if project.sync_id != Some(w.group) || !project.worktrees {
            return Err("Project is not paired on this machine");
        }
        if w.op == Operation::OpenT3 && !project.t3 {
            return Err("T3 Code CLI unavailable");
        }
        if matches!(
            w.op,
            Operation::Capture | Operation::Publish | Operation::Rename
        ) && project.head().is_empty()
        {
            return Err("Choose a machine with the original repository");
        }
    } else if project.worktrees && project.revision.is_empty() && r.follow.is_none() {
        return Err("Start from a synced checkpoint");
    }
    if !r.maintenance() && m.login_required.contains(&r.provider) {
        return Err("Provider needs sign-in");
    }
    if m.pressure.is_some_and(|v| v >= 20) {
        return Err("Memory pressure is high");
    }
    if !r.maintenance() && !m.providers.contains(&r.provider) {
        return Err("Provider unavailable");
    }
    if !r.tools.iter().all(|tool| m.tools.contains(tool)) {
        return Err("Required tool unavailable");
    }
    if m.protect_battery
        && m.plugged != Some(true)
        && (r.size.mb() >= 3072 || m.battery.is_some_and(|b| b < 20))
    {
        return Err("Battery protection");
    }
    if !r.gpu.is_empty() {
        let Some(gpu) = &m.gpu else {
            return Err("GPU unavailable");
        };
        if gpu.backend != r.gpu
            || gpu.utilization >= 90
            || gpu.free_mb.saturating_sub(res.gpu) < r.vram_mb
        {
            return Err("GPU incompatible or busy");
        }
    }
    let available = slots.min(m.slots).saturating_sub(res.slots.max(m.active));
    if available == 0 {
        return Err("All slots reserved");
    }
    let ram = m
        .free_mb
        .saturating_sub(res.pending_ram)
        .min(m.total_mb.saturating_sub(res.ram))
        .saturating_sub(m.reserve_mb);
    if ram < r.size.mb() {
        return Err("Insufficient RAM");
    }
    let cpu = (u64::from(m.cores) * u64::from(100_u32.saturating_sub(m.cpu)))
        .saturating_sub(res.pending_cpu)
        .min((u64::from(m.cores) * 100).saturating_sub(res.cpu))
        .saturating_sub(m.reserve_cpu);
    if cpu < r.size.cpu() {
        return Err("Insufficient CPU capacity");
    }
    if project
        .disk_mb
        .saturating_sub(m.reserve_disk_mb)
        .saturating_sub(res.disk)
        < r.size.disk()
    {
        return Err("Insufficient disk space");
    }
    Ok((ram, cpu, available))
}
#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub host: String,
    pub score: Option<i32>,
    pub reason: String,
    pub expected_seconds: Option<u64>,
}

// Use the median of recent comparable successful runs. Long-running interactive
// terminals are intentionally excluded. Missing history is not a penalty.
pub fn estimate(tasks: &Tasks, name: &str, request: &Request) -> Option<u64> {
    if request.kind == Kind::Terminal {
        return None;
    }
    let mut times: Vec<_> = tasks
        .values()
        .filter_map(|task| {
            let r = &task.request;
            if r.id == request.id
                || task.phase != Phase::Completed
                || r.work.as_ref().map(|w| w.op).unwrap_or_default()
                    != request.work.as_ref().map(|w| w.op).unwrap_or_default()
                || r.provider != request.provider
                || r.kind != request.kind
                || r.project != request.project
                || r.model != request.model
                || r.access != request.access
                || r.size != request.size
                || r.gpu != request.gpu
            {
                return None;
            }
            let attempt = task.last()?;
            if attempt.host != name {
                return None;
            }
            let end = attempt.ended?;
            Some((end, end.saturating_sub(attempt.granted?).max(1)))
        })
        .collect();
    if times.len() < 3 {
        return None;
    }
    times.sort_unstable_by(|a, b| b.cmp(a));
    times.truncate(21);
    times.sort_unstable_by_key(|(_, duration)| *duration);
    Some(times[times.len() / 2].1)
}
pub fn history(tasks: &Tasks, name: &str) -> (usize, usize, Option<u64>) {
    let mut successful = vec![];
    let mut failed = 0;
    for t in tasks.values() {
        for a in t.attempts.iter().filter(|a| a.host == name) {
            if let (Some(start), Some(end)) = (a.granted, a.ended) {
                match a.progress.phase {
                    Phase::Completed => successful.push(end.saturating_sub(start).max(1)),
                    Phase::Failed => failed += 1,
                    _ => (),
                }
            }
        }
    }
    successful.sort_unstable();
    (
        successful.len(),
        failed,
        successful.get(successful.len() / 2).copied(),
    )
}
pub fn rank(
    name: &str,
    h: &Host,
    r: &Request,
    tasks: &Tasks,
    p: &Policy,
    when: u64,
    confirm: bool,
) -> Result<(i32, String), &'static str> {
    if !r.host.is_empty() && name != r.host {
        return Err("Pinned elsewhere");
    }
    if !h.online(when) {
        return Err("Offline");
    }
    let pref = p.hosts.get(name).cloned().unwrap_or_default();
    if pref.drain {
        return Err("Draining");
    }
    if h.blocked || h.average >= p.cpu_stop || h.metrics.cpu >= p.cpu_stop {
        return Err("CPU above limit or cooling down");
    }
    if h.metrics
        .temperature
        .is_some_and(|temp| temp >= p.temp_stop)
    {
        return Err("Temperature limit");
    }
    let res = Reserved::on(tasks, name, Some(r.id), when);
    if !confirm
        && res
            .latest
            .is_some_and(|at| when.saturating_sub(at) < p.cooldown)
    {
        return Err("Launch cooldown");
    }
    let m = &h.metrics;
    let slots = pref.slots.unwrap_or(m.slots).min(m.slots);
    let (ram, cpu, free) = capacity(m, r, &res, slots)?;
    if let Some(w) = &r.work {
        let mut space = 0u64;
        for source in &w.sources {
            let cp = crate::ade::checkpoint(tasks, *source)
                .ok_or("Waiting for the source checkpoint")?;
            space = space.saturating_add(cp.reservation_mb());
        }
        if space + r.size.disk()
            > m.projects[&r.project]
                .disk_mb
                .saturating_sub(res.disk)
                .saturating_sub(m.reserve_disk_mb)
        {
            return Err("Insufficient disk for checkpoint and checkout");
        }
    }
    if let Some(owner) = crate::ade::space_id(tasks, r)
        && tasks.values().any(|t| {
            t.request.id != r.id
                && t.active_on(name)
                && (t.last().is_some_and(|a| a.id == owner)
                    || crate::ade::space_id(tasks, &t.request) == Some(owner))
        })
    {
        return Err("Workspace is busy");
    }
    if !m.projects[&r.project].worktrees
        && r.project != "scratch"
        && tasks.values().any(|t| {
            t.request.id != r.id
                && t.active_on(name)
                && m.checkout(&t.request.project) == m.checkout(&r.project)
        })
    {
        return Err("Checkout reserved");
    }
    let temp = m
        .temperature
        .map(|v| ((i64::from(p.temp_stop) - i64::from(v)) * 100 / 35).clamp(0, 100) as u64);
    let terms = [
        Some(ram.min(16384) * 100 / 16384),
        Some(cpu.min(800) / 8),
        Some((free * 100 / slots) as u64),
        temp,
        Some(u64::from(h.reliability)),
    ];
    let mut sum = 0;
    let mut total = 0;
    for (term, weight) in terms.into_iter().zip(p.weights) {
        if let Some(value) = term {
            sum += value * u64::from(weight);
            total += u64::from(weight)
        }
    }
    let score = (sum / total) as i32 + pref.bias;
    Ok((
        score,
        format!(
            "Score {score} · {ram} MiB free · {}% CPU · {free}/{slots} slots free",
            m.cpu
        ),
    ))
}
pub fn candidates(
    fleet: &Fleet,
    tasks: &Tasks,
    r: &Request,
    p: &Policy,
    when: u64,
) -> Vec<Candidate> {
    let local_bytes = |name: &str| {
        r.work
            .iter()
            .flat_map(|w| &w.sources)
            .filter_map(|id| crate::ade::by_run(tasks, *id))
            .filter(|(_, a)| a.host == name)
            .filter_map(|(_, a)| a.progress.checkpoint.as_ref().map(|cp| cp.blob.bytes))
            .sum::<u64>()
    };
    let mut options: Vec<_> = fleet
        .iter()
        .map(|(name, h)| {
            let (score, mut reason) = match rank(name, h, r, tasks, p, when, false) {
                Ok((v, why)) => (Some(v), why),
                Err(why) => (None, why.into()),
            };
            let expected_seconds = score.and_then(|_| estimate(tasks, name, r));
            if let Some(seconds) = expected_seconds {
                reason += &format!(" · median {seconds}s for similar tasks");
            }
            if score.is_some() && local_bytes(name) > 0 {
                reason += " · local checkpoint";
            }
            Candidate {
                host: name.clone(),
                score,
                reason,
                expected_seconds,
            }
        })
        .collect();
    // Historical speed breaks equal resource scores once each contender in
    // that score band has comparable observations. Keep a total order.
    let missing = options
        .iter()
        .filter(|x| x.expected_seconds.is_none())
        .map(|x| x.score)
        .collect::<std::collections::BTreeSet<_>>();
    options.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| {
                if missing.contains(&a.score) {
                    std::cmp::Ordering::Equal
                } else {
                    a.expected_seconds.cmp(&b.expected_seconds)
                }
            })
            .then_with(|| local_bytes(&b.host).cmp(&local_bytes(&a.host)))
            .then_with(|| {
                fleet[&a.host]
                    .metrics
                    .active
                    .cmp(&fleet[&b.host].metrics.active)
            })
            .then_with(|| a.host.cmp(&b.host))
    });
    options
}
pub fn blocked(task: &Task, tasks: &Tasks, when: u64) -> Option<&'static str> {
    if task.eligible > when {
        return Some("Retry cooldown");
    }
    if let Some(source) = task.request.handoff {
        let Some(parent) = tasks.get(&source) else {
            return Some("Handoff source missing");
        };
        if !parent.phase.terminal() {
            return Some("Waiting for the original agent to stop");
        }
        if task.request.work.as_ref().is_some_and(|w| {
            w.sources
                .iter()
                .any(|id| crate::ade::checkpoint(tasks, *id).is_none())
        }) {
            return Some(
                "Source did not produce a checkpoint. Recover its workspace or cancel this handoff",
            );
        }
    }
    for id in &task.request.dependencies {
        match tasks.get(id).map(|t| t.phase) {
            Some(Phase::Completed) => (),
            Some(Phase::Failed | Phase::Cancelled) => {
                return Some("Dependency failed or cancelled");
            }
            _ => return Some("Waiting for dependencies"),
        }
    }
    if task
        .request
        .work
        .as_ref()
        .is_some_and(|w| !w.upstream.is_empty())
    {
        return Some("Waiting for compatible project checkpoints from earlier steps");
    }
    if let Some(parent) = task.request.follow
        && tasks
            .values()
            .any(|t| t.phase.reserved() && t.request.follow == Some(parent))
    {
        return Some("Session in use");
    }
    None
}
pub fn order(tasks: &Tasks, when: u64) -> Vec<Id> {
    let mut list: Vec<_> = tasks
        .values()
        .filter(|t| t.phase == Phase::Queued && blocked(t, tasks, when).is_none())
        .collect();
    list.sort_by_key(|t| {
        (
            std::cmp::Reverse(
                u64::from(t.request.priority) + (when.saturating_sub(t.created) / 300).min(5),
            ),
            t.created,
            t.request.id,
        )
    });
    list.into_iter().map(|t| t.request.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn host(cpu: u32) -> Host {
        Host::new(
            Id::new_v4(),
            Metrics {
                cpu,
                cores: 6,
                total_mb: 16000,
                free_mb: 8000,
                slots: 1,
                providers: vec![Provider::Codex],
                projects: BTreeMap::from([(
                    "scratch".into(),
                    Project {
                        disk_mb: 4096,
                        ..Project::default()
                    },
                )]),
                ..Metrics::default()
            },
            100,
            &Policy::default(),
        )
    }
    #[test]
    fn routing_and_recovery() {
        let mut fleet = Fleet::from([("desktop".into(), host(90)), ("laptop".into(), host(15))]);
        let r = Request::default();
        let p = Policy::default();
        let options = |f: &Fleet, r: &Request| candidates(f, &Tasks::new(), r, &p, 101);
        assert_eq!(options(&fleet, &r)[0].host, "laptop");
        fleet.insert("laptop".into(), host(99));
        assert!(options(&fleet, &r).iter().all(|c| c.score.is_none()));
        let h = fleet.get_mut("desktop").unwrap();
        for t in 101..=130 {
            h.observe(host(5).metrics, t, &p);
        }
        assert!(rank("desktop", h, &r, &Tasks::new(), &p, 130, false).is_ok());
        assert!(rank("desktop", h, &r, &Tasks::new(), &p, 146, false).is_err());
    }
    #[test]
    fn gates() {
        let mut h = host(10);
        let mut r = Request::default();
        let check = |h: &Host, r: &Request| capacity(&h.metrics, r, &Reserved::default(), 1);
        r.provider = Provider::Claude;
        assert_eq!(check(&h, &r), Err("Provider unavailable"));
        r.provider = Provider::Codex;
        r.gpu = "cuda".into();
        r.vram_mb = 8000;
        assert!(check(&h, &r).is_err());
        h.metrics.gpu = Some(Gpu {
            backend: "cuda".into(),
            free_mb: 8192,
            utilization: 30,
        });
        assert!(check(&h, &r).is_ok());
        h.metrics.protect_battery = true;
        h.metrics.plugged = Some(false);
        r.size = Size::Heavy;
        assert_eq!(check(&h, &r), Err("Battery protection"));
        h.metrics.plugged = Some(true);
        assert!(check(&h, &r).is_ok());
        h.metrics.projects.get_mut("scratch").unwrap().disk_mb = 50;
        assert_eq!(check(&h, &r), Err("Insufficient disk space"));
    }
}
