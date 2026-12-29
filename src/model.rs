use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub const PROTOCOL: u8 = 1;
pub const FRESH: u64 = 15;
pub const OFFER_TTL: u64 = 30;
pub const MAX_PROMPT: usize = 32_768;
pub const MAX_TEXT: usize = 65_536;
pub const MAX_BATCH: usize = 12;
pub const MAX_SLOTS: usize = 8;
pub type Id = Uuid;
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
pub fn valid_model(s: &str) -> bool {
    s.len() <= 128
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._/:".contains(&b))
}
pub fn short(id: Id) -> String {
    id.to_string()[..8].to_string()
}

macro_rules! choices {
 ($ty:ident, $first:ident => $key:literal, $($var:ident => $value:literal),+ )=>{
  #[derive(Serialize, Deserialize, Copy,Clone,Debug,Default,PartialEq,Eq,Ord,PartialOrd)]
  pub enum $ty{#[default] #[serde(rename=$key)] $first, $(#[serde(rename=$value)] $var),+}
  impl $ty{
    pub const ALL:&'static [Self]=&[Self::$first,$(Self::$var),+];
    pub fn key(self)->&'static str{match self{Self::$first=>$key,$(Self::$var=>$value),+}}
  }
  impl std::str::FromStr for $ty{
    type Err=anyhow::Error;
    fn from_str(s:&str)->Result<Self>{
    Self::ALL.iter().copied().find(|p|p.key()==s).ok_or_else(||anyhow::anyhow!("Unknown {}",stringify!($ty)))
    }
  }
 }
}
choices!(Provider,Codex=>"codex",Claude=>"claude",OpenCode=>"opencode");
choices!(Access,Read=>"read",Write=>"write",Full=>"full");
choices!(Size,Light=>"light",Standard=>"standard",Heavy=>"heavy",Browser=>"browser",Intensive=>"intensive");
choices!(Phase,Queued=>"queued",Offered=>"scheduled",Starting=>"starting",Running=>"running",Waiting=>"waiting",Paused=>"paused",Unknown=>"unknown",Completed=>"completed",Failed=>"failed",Cancelled=>"cancelled");
choices!(Kind,Task=>"task",Plan=>"plan",Review=>"review",Terminal=>"terminal");
impl Phase {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
    pub fn reserved(self) -> bool {
        !self.terminal() && self != Self::Queued
    }
}
impl Size {
    pub fn mb(self) -> u64 {
        match self {
            Self::Light => 1024,
            Self::Standard => 2048,
            Self::Heavy => 4096,
            Self::Browser => 3072,
            Self::Intensive => 6144,
        }
    }
    pub fn cpu(self) -> u64 {
        match self {
            Self::Light => 25,
            Self::Standard => 75,
            Self::Browser => 100,
            Self::Heavy => 150,
            Self::Intensive => 200,
        }
    }
    pub fn disk(self) -> u64 {
        match self {
            Self::Light => 64,
            Self::Standard => 256,
            Self::Browser => 512,
            Self::Heavy => 1024,
            Self::Intensive => 2048,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    pub id: Id,
    pub prompt: String,
    pub provider: Provider,
    pub model: String,
    pub project: String,
    pub access: Access,
    pub size: Size,
    pub priority: u8,
    pub host: String,
    pub tools: Vec<String>,
    pub gpu: String,
    pub vram_mb: u64,
    pub dependencies: Vec<Id>,
    pub follow: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<crate::ade::Work>,
    pub kind: Kind,
    pub retries: u8,
    pub base: String,
}
impl Default for Request {
    fn default() -> Self {
        Self {
            id: Id::nil(),
            prompt: String::new(),
            provider: Provider::Codex,
            model: String::new(),
            project: "scratch".into(),
            access: Access::Read,
            size: Size::Light,
            priority: 2,
            host: String::new(),
            tools: vec![],
            gpu: String::new(),
            vram_mb: 0,
            dependencies: vec![],
            follow: None,
            handoff: None,
            work: None,
            kind: Kind::Task,
            retries: 0,
            base: String::new(),
        }
    }
}
impl Request {
    pub fn validate(&self) -> Result<()> {
        ensure!(!self.id.is_nil(), "Supply a request UUID");
        ensure!(
            !self.prompt.trim().is_empty()
                && self.prompt.len() <= MAX_PROMPT
                && !self.prompt.contains('\0'),
            "Enter a prompt of at most 32 KiB"
        );
        ensure!(
            label(&self.project)
                && (self.host.is_empty() || label(&self.host))
                && valid_model(&self.model),
            "Invalid project, worker or model"
        );
        ensure!(
            self.priority <= 4 && self.retries <= 3,
            "Invalid priority or retry budget"
        );
        ensure!(
            self.tools.len() <= 16 && self.tools.iter().all(|s| label(s)),
            "Invalid tool list"
        );
        ensure!(
            self.dependencies.len() <= MAX_BATCH && !self.dependencies.contains(&self.id),
            "Invalid dependencies"
        );
        ensure!(
            (self.gpu.is_empty() && self.vram_mb == 0) || label(&self.gpu),
            "Name the GPU backend"
        );
        ensure!(
            self.base.is_empty()
                || ([40, 64].contains(&self.base.len())
                    && self.base.bytes().all(|b| b.is_ascii_hexdigit())),
            "Use a full Git commit ID"
        );
        ensure!(
            self.project != "scratch" || (self.access == Access::Read && self.base.is_empty()),
            "Scratch supports read-only work. Select a configured project for other profiles"
        );
        if let Some(work) = &self.work {
            work.validate(self)?;
        }
        if let Some(prior) = self.handoff {
            ensure!(
                self.follow.is_none()
                    && prior != self.id
                    && matches!(self.kind, Kind::Task | Kind::Review)
                    && !self.maintenance(),
                "Choose a distinct task for a new session"
            );
        }
        if self.kind == Kind::Terminal {
            ensure!(
                self.access == Access::Full
                    && self.provider != Provider::OpenCode
                    && self.follow.is_none()
                    && self.dependencies.is_empty(),
                "Interactive terminals require explicit full access on a Codex or Claude project"
            );
        } else {
            ensure!(
                self.kind == Kind::Task || self.access == Access::Read,
                "Plan and review tasks require read access"
            );
        }
        ensure!(
            self.provider != Provider::OpenCode || self.access == Access::Read,
            "OpenCode currently supports plan mode only"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Gpu {
    pub backend: String,
    pub free_mb: u64,
    pub utilization: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Project {
    /// The installed sample has two names during upgrades. Never infer an
    /// alias from a repository name or revision alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias_of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_id: Option<Id>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<crate::ade::Branch>,
    pub t3: bool,
    pub access: Access,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    pub worktrees: bool,
    pub terminal: bool,
    pub disk_mb: u64,
}
impl Project {
    pub fn head(&self) -> &str {
        self.current.as_deref().unwrap_or(&self.revision)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Metrics {
    pub ade: bool,
    pub os: String,
    pub cpu: u32,
    pub cores: u32,
    pub threads: u32,
    pub total_mb: u64,
    pub free_mb: u64,
    pub disk_mb: u64,
    pub temperature: Option<i32>,
    pub battery: Option<u8>,
    pub plugged: Option<bool>,
    pub gpu: Option<Gpu>,
    pub slots: usize,
    pub active: usize,
    pub providers: Vec<Provider>,
    pub login_required: Vec<Provider>,
    pub pressure: Option<u32>,
    pub tools: Vec<String>,
    pub projects: BTreeMap<String, Project>,
    pub simulated: bool,
    pub reserve_mb: u64,
    pub reserve_disk_mb: u64,
    pub reserve_cpu: u64,
    pub protect_battery: bool,
    pub can_pause: bool,
}
impl Metrics {
    pub fn checkout<'a>(&'a self, name: &'a str) -> &'a str {
        self.projects
            .get(name)
            .and_then(|p| p.alias_of.as_deref())
            .unwrap_or(name)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.cpu <= 100
                && (1..=4096).contains(&self.cores)
                && self.free_mb <= self.total_mb
                && self.total_mb <= (1 << 36),
            "Invalid resource report"
        );
        ensure!(
            (1..=MAX_SLOTS).contains(&self.slots) && self.active <= MAX_SLOTS,
            "Invalid slot count"
        );
        ensure!(
            self.projects.len() <= 128
                && self.projects.keys().all(|n| label(n))
                && self.tools.iter().all(|n| label(n)),
            "Invalid capabilities"
        );
        for project in self.projects.values() {
            ensure!(
                project.branches.len() <= 100
                    && project
                        .branches
                        .iter()
                        .all(|b| crate::ade::safe_branch(&b.name) && crate::ade::oid(&b.head)),
                "Malformed branch report"
            );
            if let Some(group) = project.sync_id {
                ensure!(
                    self.ade
                        && project.worktrees
                        && project.access >= Access::Write
                        && !group.is_nil()
                        && (project.revision.is_empty() || crate::ade::oid(&project.revision))
                        && project
                            .current
                            .as_ref()
                            .is_none_or(|s| s.is_empty() || crate::ade::oid(s)),
                    "Invalid workspace capabilities"
                );
            }
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Question {
    pub id: Id,
    pub text: String,
    pub approval: bool,
    pub expires: u64,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Answer {
    pub question: Id,
    pub value: String,
}
#[derive(Clone, Serialize, Deserialize, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub revision: u64,
    pub log: String,
    pub output: String,
    pub diff: String,
    pub session: String,
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_group: Option<Id>,
    pub port: Option<u16>,
    pub question: Option<Question>,
    pub error: String,
    pub retry_safe: bool,
    #[serde(default)]
    pub changes: Changes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<crate::ade::Checkpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<crate::ade::Transfer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<crate::ade::Conflict>,
}
#[derive(Clone, Serialize, Deserialize, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Changes {
    pub files: Vec<String>,
    pub conflicts: Vec<String>,
    pub truncated: bool,
    pub pull_request: Option<String>,
}
impl Changes {
    pub fn valid_pr(link: &str) -> bool {
        let Some(path) = link.strip_prefix("https://github.com/") else {
            return false;
        };
        let parts: Vec<_> = path.split('/').collect();
        parts.len() == 4
            && link.len() <= 512
            && parts[..2].iter().all(|part| {
                !part.is_empty()
                    && !matches!(*part, "." | "..")
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
            && parts[2] == "pull"
            && parts[3].parse::<u64>().is_ok_and(|n| n > 0)
    }
    pub fn sanitize(&mut self) {
        for paths in [&mut self.files, &mut self.conflicts] {
            let mut bytes = 0;
            paths.retain_mut(|name| {
                *name = crate::security::redact(name);
                bytes += name.len();
                if name.is_empty() || name.len() > 1024 || bytes > 12288 {
                    self.truncated = true;
                    false
                } else {
                    true
                }
            });
            paths.sort_unstable();
            paths.dedup();
            if paths.len() > 256 {
                paths.truncate(256);
                self.truncated = true;
            }
        }
        self.pull_request = self.pull_request.take().filter(|link| Self::valid_pr(link));
    }
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub id: Id,
    pub host: String,
    pub offered: u64,
    pub granted: Option<u64>,
    pub ended: Option<u64>,
    pub reason: String,
    pub progress: Progress,
    pub cancel: bool,
    pub pause: bool,
    pub answer: Option<Answer>,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Task {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<crate::ade::Note>,
    pub request: Request,
    pub created: u64,
    pub eligible: u64,
    pub phase: Phase,
    pub attempts: Vec<Attempt>,
    pub parent: Option<Id>,
    pub expanded: bool,
    pub retry_count: u8,
}
impl Task {
    pub fn new(request: Request, when: u64) -> Self {
        Self {
            request,
            created: when,
            notes: Vec::new(),
            eligible: when,
            phase: Phase::Queued,
            attempts: vec![],
            parent: None,
            expanded: false,
            retry_count: 0,
        }
    }
    pub fn last(&self) -> Option<&Attempt> {
        self.attempts.last()
    }
    pub fn host(&self) -> Option<&str> {
        self.last().map(|x| x.host.as_str())
    }
    pub fn active_on(&self, name: &str) -> bool {
        self.phase.reserved() && self.host() == Some(name)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Offer {
    pub run: Id,
    pub request: Request,
    pub session: String,
    pub workspace: Option<Id>,
    pub context: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<crate::ade::Checkpoint>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Update {
    pub run: Id,
    pub progress: Progress,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Poll {
    pub protocol: u8,
    pub instance: Id,
    pub metrics: Metrics,
    pub updates: Vec<Update>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Control {
    pub run: Id,
    pub start: bool,
    pub cancel: bool,
    pub pause: bool,
    pub answer: Option<Answer>,
    pub release: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Reply {
    pub controls: Vec<Control>,
    pub offers: Vec<Offer>,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Preference {
    pub drain: bool,
    pub bias: i32,
    pub slots: Option<usize>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Policy {
    pub cpu_stop: u32,
    pub cpu_resume: u32,
    pub cooldown: u64,
    pub temp_stop: i32,
    pub weights: [u32; 5],
    pub hosts: BTreeMap<String, Preference>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            cpu_stop: 85,
            cpu_resume: 75,
            cooldown: 10,
            temp_stop: 90,
            weights: [35, 30, 20, 10, 5],
            hosts: BTreeMap::new(),
        }
    }
}
impl Policy {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.cpu_resume > 0
                && self.cpu_resume < self.cpu_stop
                && self.cpu_stop <= 100
                && (50..=110).contains(&self.temp_stop)
                && self.cooldown <= 600,
            "Invalid scheduling thresholds"
        );
        ensure!(
            self.weights.iter().all(|v| *v <= 100) && self.weights[..3].iter().sum::<u32>() > 0,
            "Invalid scheduling weights"
        );
        ensure!(
            self.hosts.iter().all(|(n, h)| label(n)
                && (-20..=20).contains(&h.bias)
                && h.slots.is_none_or(|x| (1..=MAX_SLOTS).contains(&x))),
            "Invalid device preference"
        );
        Ok(())
    }
}
pub type Tasks = BTreeMap<Id, Task>;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub at: u64,
    pub actor: String,
    pub action: String,
    pub task: Option<Id>,
}
