pub(crate) mod portable;
use crate::{
    model::*,
    security::{clip, private_dir, redact, write_json},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Checkout {
    pub root: PathBuf,
    pub access: Access,
    pub worktrees: bool,
    pub terminal: bool,
    pub base: String,
    pub setup: Vec<String>,
    pub teardown: Vec<String>,
    pub environment: BTreeMap<String, String>,
    pub pr_links: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_id: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t3_cli: Option<PathBuf>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub slots: usize,
    pub reserve_mb: u64,
    pub reserve_cpu: u64,
    pub reserve_disk_mb: u64,
    pub protect_battery: bool,
    pub programs: BTreeMap<Provider, PathBuf>,
    pub tools: Vec<String>,
    pub projects: BTreeMap<String, Checkout>,
    pub timeout_sec: u64,
    pub port_start: u16,
    pub gpu_backend: Option<String>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            slots: 1,
            reserve_mb: 1024,
            reserve_cpu: 25,
            reserve_disk_mb: 1024,
            protect_battery: false,
            programs: BTreeMap::new(),
            tools: vec![
                "git".into(),
                "node".into(),
                "python".into(),
                "python3".into(),
                "cargo".into(),
                "docker".into(),
                "gh".into(),
            ],
            projects: BTreeMap::new(),
            timeout_sec: 3600,
            port_start: 24100,
            gpu_backend: None,
        }
    }
}
impl Config {
    pub fn load(dir: &Path) -> Result<Self> {
        let file = dir.join("worker.json");
        let mut c = if file.try_exists()? {
            serde_json::from_slice::<Self>(&fs::read(file)?).context("Invalid worker.json")?
        } else {
            Self::default()
        };
        ensure!(
            (1..=MAX_SLOTS).contains(&c.slots)
                && c.port_start >= 1024
                && c.port_start <= 64000
                && (10..=86400).contains(&c.timeout_sec),
            "Invalid worker limits"
        );
        for (name, p) in &mut c.projects {
            ensure!(
                label(name) && name != "scratch" && p.root.is_absolute(),
                "Set a local absolute project path and unique alias"
            );
            ensure!(
                p.base.is_empty() || valid_model(&p.base),
                "Invalid base branch"
            );
            ensure!(
                !p.terminal || p.access == Access::Full,
                "Only trusted projects allow native terminals"
            );
            ensure!(
                p.worktrees || p.access == Access::Read,
                "Write-enabled checkouts require worktree isolation"
            );
            ensure!(
                p.setup.iter().chain(&p.teardown).all(|v| !v.contains('\0')),
                "Invalid hook"
            );
            ensure!(
                p.sync_id
                    .is_none_or(|id| !id.is_nil() && p.worktrees && p.access >= Access::Write),
                "Sync requires an explicitly paired, isolated write project"
            );
            ensure!(
                p.t3_cli
                    .as_ref()
                    .is_none_or(|path| p.sync_id.is_some() && path.is_absolute()),
                "T3 integration needs a paired project and an absolute CLI path"
            );
            for hook in [&p.setup, &p.teardown] {
                if let Some(program) = hook.first() {
                    ensure!(
                        Path::new(program).is_absolute(),
                        "Hook executables must have absolute paths"
                    )
                }
            }
            ensure!(
                p.environment
                    .keys()
                    .all(|key| label(key) && !crate::security::private_setting(key)),
                "Invalid environment entry"
            );
        }
        ensure!(
            c.programs.values().all(|path| path.is_absolute()),
            "Use absolute paths for provider overrides"
        );
        ensure!(c.tools.iter().all(|t| label(t)), "Invalid local tool name");
        Ok(c)
    }
    pub fn program(&self, p: Provider) -> PathBuf {
        self.programs
            .get(&p)
            .cloned()
            .unwrap_or_else(|| PathBuf::from(p.key()))
    }
    pub fn authorize(&self, offer: &Offer) -> Result<()> {
        offer.request.validate()?;
        let r = &offer.request;
        crate::ade::authorize_inputs(r, &offer.checkpoints)?;
        ensure!(
            r.follow.is_some() || offer.workspace == r.work.as_ref().and_then(|w| w.owner),
            "Unexpected workspace reuse"
        );
        ensure!(
            offer.session.len() <= 160
                && offer
                    .session
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
                && !offer.session.starts_with('-'),
            "Invalid session ID"
        );
        ensure!(
            offer.context.len() <= MAX_TEXT,
            "Dependency report too large"
        );
        if r.project == "scratch" {
            ensure!(
                r.access == Access::Read && r.base.is_empty(),
                "Scratch accepts read-only prompts"
            );
        } else {
            let p = self
                .projects
                .get(&r.project)
                .context("Project unavailable")?;
            ensure!(r.access <= p.access, "Access denied by this host");
            if let Some(w) = &r.work {
                ensure!(
                    p.sync_id == Some(w.group) && p.worktrees,
                    "Workspace pairing does not match this computer"
                );
                ensure!(
                    w.op != crate::ade::Operation::OpenT3
                        || p.t3_cli.as_ref().is_some_and(|p| p.is_file()),
                    "T3 Code is unavailable on this computer"
                );
            }
            ensure!(
                r.kind != Kind::Terminal || p.terminal,
                "Interactive terminals disabled on this host"
            );
        }
        Ok(())
    }
}

/// Pairing is deliberately a local operation. A network request cannot supply
/// an arbitrary executable or expand a worker's filesystem access.
pub fn pair(
    dir: &Path,
    alias: &str,
    path: &str,
    group: Option<Id>,
    cli: Option<PathBuf>,
) -> Result<Id> {
    ensure!(
        label(alias) && alias != "scratch" && group.is_none_or(|id| !id.is_nil()),
        "Use a project name and a valid pairing ID"
    );
    ensure!(
        dir.is_dir() && dir.join("worker.json").is_file(),
        "Run this on the enrolled worker using its local machine name"
    );
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("configuration.lock"))?;
    lock.try_lock()
        .context("Another project update is in progress")?;
    let mut cfg = Config::load(dir)?;
    let file = dir.join("worker.json");
    let mut raw: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
    let old = cfg.projects.get(alias);
    ensure!(
        old.is_none_or(|p| p.sync_id.is_some()),
        "That alias already has local limits. Use a different alias"
    );
    let group = group
        .or_else(|| old.and_then(|p| p.sync_id))
        .unwrap_or_else(Id::new_v4);
    let root = if path == "--receive" {
        let p = dir.join("receivers").join(alias);
        private_dir(&p)?;
        ensure!(
            !p.is_symlink() && p.read_dir()?.next().is_none(),
            "The receive directory must be empty"
        );
        p.canonicalize()?
    } else {
        let p = Path::new(path)
            .canonicalize()
            .context("The project directory does not exist")?;
        ensure!(
            !dir.canonicalize()?.starts_with(&p) && !p.starts_with(dir.canonicalize()?),
            "Keep worker state outside a synced project"
        );
        portable::owned_checkout(&p)?;
        p
    };
    if let Some(t3) = &cli {
        ensure!(
            t3.is_absolute() && t3.is_file(),
            "Choose an absolute path to the T3 Code CLI"
        );
    }
    if let Some(old) = old {
        ensure!(
            old.sync_id == Some(group)
                && old.root.canonicalize()? == root
                && old.access == Access::Write
                && old.worktrees,
            "The existing pairing differs. No configuration changed"
        );
        if cli.is_none() || cli == old.t3_cli {
            return Ok(group);
        }
        ensure!(old.t3_cli.is_none(), "T3 Code is already configured");
    }
    let mut project = old.cloned().unwrap_or_else(|| Checkout {
        root,
        access: Access::Write,
        worktrees: true,
        sync_id: Some(group),
        ..Default::default()
    });
    project.t3_cli = cli;
    if path != "--receive" {
        revision(&project).context("Create the first commit before pairing a project")?;
    }
    raw["projects"][alias] = serde_json::to_value(&project)?;
    cfg.projects.insert(alias.into(), project);
    ensure!(cfg.projects.len() < 128, "Worker project list is full");
    ensure!(
        serde_json::from_value::<Config>(raw.clone())? == cfg,
        "Worker configuration changed during update"
    );
    write_json(&file, &raw)?;
    Ok(group)
}

pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    for (key, _) in std::env::vars_os() {
        if crate::security::private_setting(&key.to_string_lossy()) {
            cmd.env_remove(key);
        }
    }
    cmd
}

fn git(root: &Path) -> Command {
    let mut cmd = command("git");
    cmd.current_dir(root).args([
        "--no-pager",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=",
    ]);
    cmd
}
fn inspect(root: &Path, args: &[&str]) -> Result<String> {
    let mut child = git(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut bytes = vec![];
    child
        .stdout
        .take()
        .unwrap()
        .take(MAX_TEXT as u64 + 1)
        .read_to_end(&mut bytes)?;
    let status = child.wait()?;
    ensure!(
        status.success() || bytes.len() > MAX_TEXT,
        "Git inspection failed"
    );
    Ok(String::from_utf8_lossy(&bytes).trim_end().to_string())
}
pub fn owns_repository(project: &Checkout) -> bool {
    portable::owned_checkout(&project.root).is_ok()
}
pub fn revision(project: &Checkout) -> Result<String> {
    let base = if project.base.is_empty() {
        "HEAD"
    } else {
        &project.base
    };
    git_revision(project, base)
}
pub fn git_revision(project: &Checkout, base: &str) -> Result<String> {
    let commit = inspect(
        &project.root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )?;
    ensure!(
        matches!(commit.len(), 40 | 64) && commit.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid Git revision"
    );
    Ok(commit)
}
pub fn allocate_port(dir: &Path, start: u16) -> Result<(u16, File)> {
    let ports = dir.join("ports");
    private_dir(&ports)?;
    for port in start..start + 128 {
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(ports.join(port.to_string()))?;
        if file.try_lock().is_ok() && TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok((port, file));
        }
    }
    bail!("No local development port available")
}
#[derive(Serialize, Deserialize)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::ade::Checkpoint>,
    pub project: String,
    pub folder: PathBuf,
    pub branch: String,
    pub base: String,
    pub worktree: bool,
}
pub struct Space {
    pub record: Record,
    pub checkout: Checkout,
    pub port: u16,
    _lease: File,
    _port: File,
}
impl Space {
    pub fn prepare(dir: &Path, c: &Config, offer: &Offer) -> Result<Self> {
        c.authorize(offer)?;
        let r = &offer.request;
        let mut owner = offer.workspace.unwrap_or(offer.run);
        if r.work
            .as_ref()
            .is_some_and(|w| w.op == crate::ade::Operation::Refresh)
        {
            owner = crate::worker::recorded_workspace(dir, owner, &r.project)?;
        }
        let base_dir = dir.join("spaces").join(owner.to_string());
        private_dir(&base_dir)?;
        let lease = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(base_dir.join("lease"))?;
        lease.try_lock().context("Workspace is in use")?;
        let (port, port_lock) = allocate_port(dir, c.port_start)?;
        let info = base_dir.join("record.json");
        let scratch = r.project == "scratch";
        let project = c.projects.get(&r.project).cloned().unwrap_or_default();
        let target = base_dir.join("files");
        let record = if offer.workspace.is_some() {
            let record: Record = serde_json::from_slice(&fs::read(&info)?)?;
            ensure!(
                record.project == r.project
                    && record.worktree == project.worktrees
                    && record
                        .source
                        .as_ref()
                        .is_none_or(|cp| project.sync_id == Some(cp.group)),
                "Project identity changed"
            );
            ensure!(
                record.folder
                    == if scratch || project.worktrees {
                        target
                    } else {
                        project.root.clone()
                    },
                "Checkout moved"
            );
            ensure!(
                record.folder.is_dir() && !record.folder.is_symlink(),
                "Workspace vanished or was replaced"
            );
            record
        } else {
            let mut record = Record {
                source: None,
                project: r.project.clone(),
                folder: target.clone(),
                branch: String::new(),
                base: String::new(),
                worktree: project.worktrees,
            };
            if !offer.checkpoints.is_empty() {
                portable::checkout(
                    &base_dir,
                    &mut record,
                    offer,
                    &dir.join("attempts").join(offer.run.to_string()),
                )?;
            } else if scratch {
                fs::create_dir(&target)?;
            } else {
                ensure!(project.root.is_dir(), "Local checkout unavailable");
                if project.worktrees {
                    ensure!(
                        project.sync_id.is_none() || owns_repository(&project),
                        "Choose a checkpoint on this receiving machine"
                    );
                    record.base = revision(&project)?;
                    ensure!(
                        r.base.is_empty() || r.base == record.base,
                        "Base revision changed"
                    );
                    record.branch = format!("arzion/{owner}");
                    ensure!(!target.try_exists()?, "Workspace already exists");
                    ensure!(
                        git(&project.root)
                            .args(["worktree", "add", "--quiet", "-b", &record.branch])
                            .arg(&target)
                            .arg(&record.base)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status()?
                            .success(),
                        "Worktree creation failed"
                    );
                } else {
                    if !r.base.is_empty() {
                        ensure!(
                            inspect(&project.root, &["rev-parse", "HEAD"])? == r.base,
                            "Checkout revision changed"
                        );
                    }
                    record.folder = project.root.clone();
                }
            }
            write_json(&info, &record)?;
            record
        };
        Ok(Self {
            record,
            checkout: project,
            port,
            _lease: lease,
            _port: port_lock,
        })
    }
    pub fn apply_env(&self, cmd: &mut Command) {
        cmd.current_dir(&self.record.folder)
            .envs(&self.checkout.environment)
            .env("PORT", self.port.to_string());
    }
    pub fn hook(&self, argv: &[String]) -> Result<()> {
        let Some(program) = argv.first() else {
            return Ok(());
        };
        let mut cmd = command(program);
        self.apply_env(&mut cmd);
        let mut child = cmd
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "Project hook failed");
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(120) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Project hook timed out")
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
    pub fn diff(&self) -> Result<String> {
        Ok(self.changes()?.0)
    }
    pub fn changes(&self) -> Result<(String, Changes)> {
        let mut changes = Changes::default();
        if !self.record.worktree {
            return Ok((String::new(), changes));
        }
        let root = &self.record.folder;
        let status = inspect(root, &["status", "--short", "--untracked-files=normal"])?;
        let diff = inspect(
            root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                &self.record.base,
                "--",
            ],
        )?;
        let report = format!("{status}\n{diff}");
        // NUL boundaries handle spaces, non-ASCII names and quoting consistently on both OSes.
        for args in [
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--name-only",
                "--no-renames",
                "-z",
                &self.record.base,
                "--",
            ][..],
            &["ls-files", "--others", "--exclude-standard", "-z"][..],
            &[
                "diff",
                "--no-ext-diff",
                "--name-only",
                "--diff-filter=U",
                "-z",
                "--",
            ][..],
        ] {
            let names = inspect(root, args)?;
            if names.len() > MAX_TEXT {
                changes.truncated = true;
            }
            let target = if args.contains(&"--diff-filter=U") {
                &mut changes.conflicts
            } else {
                &mut changes.files
            };
            target.extend(
                names
                    .split_terminator('\0')
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned),
            );
        }
        if self.checkout.pr_links {
            let output = command("gh")
                .current_dir(root)
                .args(["pr", "view", "--json", "url", "--jq", ".url"])
                .env("GH_PROMPT_DISABLED", "1")
                .stdin(Stdio::null())
                .output();
            if let Ok(result) = output
                && result.status.success()
            {
                let url = String::from_utf8_lossy(&result.stdout);
                if Changes::valid_pr(url.trim()) {
                    changes.pull_request = Some(url.trim().into());
                }
            }
        }
        changes.sanitize();
        Ok((clip(&redact(report.trim()), MAX_TEXT), changes))
    }
}
pub fn cleanup(dir: &Path, id: Id) -> Result<()> {
    let config = Config::load(dir)?;
    let root = dir.join("spaces").join(id.to_string());
    let lease = File::options().write(true).open(root.join("lease"))?;
    lease.try_lock().context("Workspace in use")?;
    let record: Record = serde_json::from_slice(&fs::read(root.join("record.json"))?)?;
    let project = config
        .projects
        .get(&record.project)
        .context("Project no longer configured")?;
    ensure!(
        record.worktree
            && project.worktrees
            && record.folder == root.join("files")
            && (record.branch == format!("arzion/{id}")
                || record.branch == format!("relay/{id}")
                || (record.source.is_some()
                    && record.branch.starts_with("arzion/")
                    && crate::ade::safe_branch(&record.branch)))
            && !record.folder.is_symlink(),
        "Refusing unowned checkout"
    );
    ensure!(
        inspect(&record.folder, &["branch", "--show-current"])? == record.branch,
        "Branch changed"
    );
    ensure!(
        inspect(
            &record.folder,
            &[
                "status",
                "--porcelain",
                "--ignored",
                "--untracked-files=all"
            ]
        )?
        .is_empty(),
        "Keep this checkout. Local files remain"
    );
    ensure!(
        git(&if record.source.is_some() {
            root.join("repo.git")
        } else {
            project.root.clone()
        })
        .args(["worktree", "remove"])
        .arg(&record.folder)
        .status()?
        .success(),
        "Git refused removal"
    );
    println!(
        "Removed the clean worktree. Retained branch {}",
        record.branch
    );
    Ok(())
}

/// File overlap is a review hint. Only Git unmerged paths establish a real conflict.
pub fn overlaps(task: &Task, tasks: &Tasks) -> Vec<(Id, Vec<String>)> {
    let Some(here) = task.last() else {
        return vec![];
    };
    if here.progress.changes.files.is_empty() {
        return vec![];
    }
    let mut results = vec![];
    for other in tasks.values() {
        if other.request.id == task.request.id || other.request.project != task.request.project {
            continue;
        }
        let Some(there) = other.last() else { continue };
        if here.progress.workspace == there.progress.workspace && here.host == there.host {
            continue;
        }
        let siblings = task.parent.is_some() && task.parent == other.parent;
        if !siblings
            && (here.ended.is_some_and(|t| t < there.offered)
                || there.ended.is_some_and(|t| t < here.offered))
        {
            continue;
        }
        let shared: Vec<_> = here
            .progress
            .changes
            .files
            .iter()
            .filter(|path| there.progress.changes.files.binary_search(path).is_ok())
            .cloned()
            .collect();
        if !shared.is_empty() {
            results.push((other.request.id, shared));
        }
    }
    results
}

pub fn branches(p: &Checkout) -> Result<Vec<crate::ade::Branch>> {
    let raw = inspect(
        &p.root,
        &[
            "for-each-ref",
            "--count=100",
            "--sort=-committerdate",
            "--format=%(objectname)%09%(refname:strip=2)%09%(worktreepath)",
            "refs/heads/",
        ],
    )?;
    Ok(raw
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (head, name) = (fields.next()?, fields.next()?);
            (crate::ade::oid(head) && crate::ade::safe_branch(name)).then(|| crate::ade::Branch {
                name: name.into(),
                head: head.into(),
                checked_out: fields.next().is_some_and(|p| !p.is_empty()),
            })
        })
        .collect())
}
