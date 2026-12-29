use crate::{
    model::*,
    workspace::{Config, command, revision},
};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};
use sysinfo::{Components, Disks, System};

#[cfg(target_os = "linux")]
fn power() -> (Option<u8>, Option<bool>) {
    use std::fs;
    let mut battery = None;
    let mut ac = None;
    if let Ok(items) = fs::read_dir("/sys/class/power_supply") {
        for p in items.flatten() {
            let read = |name: &str| {
                fs::read_to_string(p.path().join(name))
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            match read("type").as_str() {
                "Battery" => {
                    battery = read("capacity").parse().ok();
                    if ac.is_none() {
                        ac = match read("status").as_str() {
                            "Charging" | "Full" => Some(true),
                            "Discharging" => Some(false),
                            _ => None,
                        }
                    }
                }
                "Mains" => ac = Some(read("online") == "1"),
                _ => (),
            }
        }
    }
    (battery, ac)
}
#[cfg(windows)]
fn power() -> (Option<u8>, Option<bool>) {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    // The Win32 call initializes the entire status record on success.
    unsafe {
        let mut status: SYSTEM_POWER_STATUS = std::mem::zeroed();
        if GetSystemPowerStatus(&mut status) == 0 {
            return (None, None);
        }
        (
            (status.BatteryLifePercent <= 100).then_some(status.BatteryLifePercent),
            (status.ACLineStatus <= 1).then_some(status.ACLineStatus == 1),
        )
    }
}
#[cfg(not(any(windows, target_os = "linux")))]
fn power() -> (Option<u8>, Option<bool>) {
    (None, None)
}
fn gpu(backend: Option<&str>) -> Option<Gpu> {
    match backend? {
        "cuda" => {
            let result = command("nvidia-smi")
                .args([
                    "--query-gpu=memory.free,utilization.gpu",
                    "--format=csv,noheader,nounits",
                ])
                .output()
                .ok()?;
            if !result.status.success() {
                return None;
            }
            let stdout = String::from_utf8_lossy(&result.stdout);
            let (mem, util) = stdout.lines().next()?.split_once(',')?;
            Some(Gpu {
                backend: "cuda".into(),
                free_mb: mem.trim().parse().ok()?,
                utilization: util.trim().parse().ok()?,
            })
        }
        #[cfg(target_os = "linux")]
        "rocm" => {
            for entry in std::fs::read_dir("/sys/class/drm").ok()?.flatten() {
                let path = entry.path().join("device");
                let read = |s: &str| {
                    std::fs::read_to_string(path.join(s))
                        .ok()?
                        .trim()
                        .parse::<u64>()
                        .ok()
                };
                if let Some(total) = read("mem_info_vram_total") {
                    return Some(Gpu {
                        backend: "rocm".into(),
                        free_mb: total.saturating_sub(read("mem_info_vram_used")?) / 1048576,
                        utilization: read("gpu_busy_percent")? as u32,
                    });
                }
            }
            None
        }
        _ => None,
    }
}
fn free(disks: &Disks, root: &Path) -> u64 {
    let path = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    let raw = path.to_string_lossy();
    let normalized = Path::new(raw.trim_start_matches("\\\\?\\"));
    disks
        .iter()
        .filter(|d| normalized.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map_or(0, |d| d.available_space() / 1048576)
}

fn memory_pressure() -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        let psi = std::fs::read_to_string("/proc/pressure/memory").ok()?;
        let some = psi.lines().find(|v| v.starts_with("some "))?;
        let average = some
            .split_whitespace()
            .find_map(|v| v.strip_prefix("avg10="))?;
        Some(average.parse::<f32>().ok()?.round() as u32)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn provider_status(c: &Config, simulation: bool) -> (Vec<Provider>, Vec<Provider>) {
    let mut ready = Vec::new();
    let mut login = Vec::new();
    for &p in Provider::ALL {
        if simulation {
            ready.push(p);
            continue;
        }
        let program = c.program(p);
        if !command(&program)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
        {
            continue;
        }
        let requires_login = match p {
            Provider::Codex => {
                std::env::var_os("OPENAI_API_KEY").is_none()
                    && command(&program)
                        .args(["login", "status"])
                        .output()
                        .is_ok_and(|out| {
                            !out.status.success()
                                && String::from_utf8_lossy(&out.stderr)
                                    .to_lowercase()
                                    .contains("not logged in")
                        })
            }
            Provider::Claude => command(&program)
                .args(["auth", "status", "--json"])
                .output()
                .ok()
                .and_then(|out| serde_json::from_slice::<serde_json::Value>(&out.stdout).ok())
                .is_some_and(|v| v["loggedIn"] == false),
            Provider::OpenCode => false,
        };
        if requires_login {
            login.push(p)
        } else {
            ready.push(p)
        }
    }
    (ready, login)
}

pub struct Monitor {
    system: System,
    disks: Disks,
    components: Components,
    tools: Vec<String>,
    providers: Vec<Provider>,
    login_required: Vec<Provider>,
    last_probe: Instant,
    projects: BTreeMap<String, Project>,
    checked: Option<Instant>,
    gpu: Option<Gpu>,
}
impl Monitor {
    pub fn new(c: &Config, simulation: bool) -> Self {
        let mut system = System::new();
        system.refresh_cpu_all();
        let (providers, login_required) = provider_status(c, simulation);
        let tools = c
            .tools
            .iter()
            .filter(|tool| {
                command(tool)
                    .arg("--version")
                    .output()
                    .is_ok_and(|out| out.status.success())
            })
            .cloned()
            .collect();
        Self {
            system,
            disks: Disks::new_with_refreshed_list(),
            components: Components::new_with_refreshed_list(),
            tools,
            providers,
            login_required,
            last_probe: Instant::now(),
            projects: BTreeMap::new(),
            checked: None,
            gpu: None,
        }
    }
    pub fn sample(&mut self, c: &Config, dir: &Path, active: usize, sim: Option<u32>) -> Metrics {
        if self.last_probe.elapsed() > Duration::from_secs(120) {
            (self.providers, self.login_required) = provider_status(c, sim.is_some());
            self.last_probe = Instant::now();
        }
        self.system.refresh_cpu_all();
        self.system.refresh_memory();
        self.disks.refresh(false);
        let disk_mb = if sim.is_some() {
            8192
        } else {
            free(&self.disks, dir)
        };
        if self
            .checked
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
            self.components.refresh(false);
            self.gpu = gpu(c.gpu_backend.as_deref());
            self.projects.clear();
            for (alias, checkout) in &c.projects {
                if !checkout.root.is_dir() {
                    continue;
                }
                let source =
                    checkout.sync_id.is_none() || crate::workspace::owns_repository(checkout);
                let commit = if source {
                    revision(checkout).unwrap_or_default()
                } else {
                    String::new()
                };
                let current = (source && checkout.sync_id.is_some() && !checkout.base.is_empty())
                    .then(|| crate::workspace::git_revision(checkout, "HEAD").unwrap_or_default());
                if checkout.worktrees && commit.is_empty() && checkout.sync_id.is_none() {
                    continue;
                }
                self.projects.insert(
                    alias.clone(),
                    Project {
                        alias_of: (alias == "relay"
                            && checkout.access == Access::Read
                            && !checkout.worktrees
                            && c.projects.get("arzion") == Some(checkout))
                        .then(|| "arzion".to_string()),
                        sync_id: checkout.sync_id,
                        branches: if source && checkout.sync_id.is_some() {
                            crate::workspace::branches(checkout).unwrap_or_default()
                        } else {
                            vec![]
                        },
                        t3: checkout.t3_cli.as_ref().is_some_and(|p| p.is_file()),
                        revision: commit,
                        current,
                        access: checkout.access,
                        worktrees: checkout.worktrees,
                        terminal: checkout.terminal,
                        disk_mb: 0,
                    },
                );
            }
            self.checked = Some(Instant::now());
        }
        for (name, p) in &mut self.projects {
            p.disk_mb = if p.worktrees {
                disk_mb
            } else {
                free(&self.disks, &c.projects[name].root).min(disk_mb)
            };
        }
        let mut projects = self.projects.clone();
        projects.insert(
            "scratch".into(),
            Project {
                disk_mb,
                ..Project::default()
            },
        );
        let (battery, plugged) = power();
        let temp = self
            .components
            .iter()
            .filter_map(|v| v.temperature())
            .filter(|v| *v > 0.0 && *v < 130.0)
            .map(|v| v.round() as i32)
            .max();
        let threads = self.system.cpus().len().max(1) as u32;
        Metrics {
            ade: sim.is_none(),
            os: std::env::consts::OS.into(),
            cpu: sim
                .unwrap_or(self.system.global_cpu_usage().round() as u32)
                .min(100),
            cores: System::physical_core_count().map_or(threads, |v| v as u32),
            threads,
            total_mb: if sim.is_some() {
                16384
            } else {
                self.system.total_memory() / 1048576
            },
            free_mb: if sim.is_some() {
                8192
            } else {
                self.system.available_memory() / 1048576
            },
            disk_mb,
            temperature: if sim.is_some() { None } else { temp },
            battery,
            plugged,
            gpu: self.gpu.clone(),
            slots: c.slots,
            active,
            providers: self.providers.clone(),
            login_required: self.login_required.clone(),
            pressure: if sim.is_some() {
                None
            } else {
                memory_pressure()
            },
            tools: self.tools.clone(),
            projects,
            simulated: sim.is_some(),
            reserve_mb: c.reserve_mb,
            reserve_cpu: c.reserve_cpu,
            reserve_disk_mb: c.reserve_disk_mb,
            protect_battery: c.protect_battery,
            can_pause: cfg!(unix),
        }
    }
}
