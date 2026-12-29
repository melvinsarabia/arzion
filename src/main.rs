mod open;
use anyhow::{Context, Result, bail, ensure};
use arzion::{
    coordinator::Action,
    model::*,
    security::{self, Role},
    server, worker, workspace,
};
use std::{env, io::Read, path::PathBuf, time::Duration};

const HELP: &str = "Arzion · personal coding cluster

  Arzion Deck     Dashboard and command center
  Arzion Core     Coordinator and durable queue
  Arzion Forge    Worker on each computer
  Arzion Mesh     Private machine connections
  Arzion Swarm    Agent orchestration
  Arzion Flux     Resource-aware scheduling

  arzion init                       Create an admin key in the current directory
  arzion enroll NAME [operator]     Issue a scoped device key
  arzion revoke NAME                Revoke a device
  arzion serve [--simulate]         Run Arzion Core on loopback (port 7481)
  arzion worker NAME                Run an Arzion Forge worker
  arzion simulate NAME CPU          Report test CPU to a simulation server
  arzion demo                       Run a local simulation with two workers
  arzion submit codex|claude|opencode [UUID] < prompt.txt
  arzion enqueue < request.json     Submit a full request
  arzion open                       Sign in once in your default browser
  arzion status [UUID]              Inspect cluster or task state
  arzion action UUID < action.json  Answer, pause, cancel or retry
  arzion pair NAME PROJECT ROOT [GROUP] [--t3 [CLI_PATH]]
                                    Enable an isolated write project locally
  arzion pair NAME PROJECT --receive GROUP [--t3 [CLI_PATH]]
                                    Receive checkpoints on a second device
  arzion cleanup NAME RUN_UUID      Remove a clean, owned worktree locally

Run serve and worker in their own private directories. Arzion listens on loopback.
Use ARZION_URL for a private HTTPS server. See PROJECT.md.";

fn demo(port: u16) -> Result<()> {
    ensure!(
        security::setting("HOSTS").ok().is_none(),
        "Use a separate simulation directory with no ARZION_HOSTS"
    );
    let base = env::current_dir()?;
    let legacy = base.join("relay-demo");
    let dir = if legacy.join("devices.json").is_file() {
        legacy
    } else {
        base.join("arzion-demo")
    };
    security::private_dir(&dir)?;
    if !dir.join("devices.json").try_exists()? {
        security::enroll(&dir, "admin", Role::Admin)?;
    }
    for (name, cpu) in [("desktop", "91"), ("laptop", "18")] {
        if !security::keys(&dir)?.contains_key(name) {
            security::enroll(&dir, name, Role::Worker)?;
        }
        let key = std::fs::read_to_string(dir.join(format!("{name}.key")))?;
        let root = dir.join("workers").join(name);
        let endpoint = format!("http://127.0.0.1:{port}");
        let cpu = cpu.parse()?;
        std::thread::spawn(move || {
            if let Err(error) = worker::run_with_key(name, Some(cpu), &root, &endpoint, key) {
                eprintln!("Simulator {name} stopped: {error}");
            }
        });
    }
    server::serve(&dir, port, true, true)
}
// The installed CLI works from any project. Explicit client directories and
// environment settings always take precedence over an installed profile.
fn client_directory(args: &[String]) -> Result<()> {
    if !matches!(
        args.get(1).map(String::as_str),
        Some("status" | "submit" | "enqueue" | "action" | "open")
    ) || ["KEY", "URL", "PORT", "HOSTS"]
        .iter()
        .any(|k| security::setting(k).is_ok())
        || ["admin.key", "operator.key", "devices.json"]
            .iter()
            .any(|k| std::path::Path::new(k).is_file())
    {
        return Ok(());
    }
    let exe = env::current_exe()?;
    if let Some(root) = exe.parent().and_then(|p| p.parent()) {
        for (name, key) in [("client", "operator.key"), ("coordinator", "admin.key")] {
            let path = root.join(name);
            if path.join(key).is_file() {
                env::set_current_dir(path)?;
                break;
            }
        }
    }
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    client_directory(&args)?;
    let arg = |i: usize| args.get(i).map(String::as_str).context(HELP);
    let port = security::setting("PORT")
        .unwrap_or_else(|_| "7481".into())
        .parse::<u16>()?;
    ensure!(port > 0, "Invalid port");
    // ring supports the portable musl build. Install it explicitly for ureq.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let remote = security::setting("URL").ok().or_else(|| {
        if matches!(
            args.get(1).map(String::as_str),
            Some("open" | "submit" | "enqueue" | "status" | "action")
        ) && std::path::Path::new("operator.key").is_file()
            && security::setting("KEY").ok().is_none()
        {
            std::fs::read_to_string("origin.txt")
                .ok()
                .map(|s| s.trim().to_string())
        } else {
            None
        }
    });
    let url = if let Some(remote) = remote {
        ensure!(
            security::https_origin(&remote),
            "ARZION_URL must be a private HTTPS origin with no path"
        );
        remote
    } else {
        format!("http://127.0.0.1:{port}")
    };
    let dir = env::current_dir()?;
    let data = |name: &str| -> Result<PathBuf> {
        ensure!(label(name) && name != "admin", "Invalid worker name");
        Ok(dir.join("workers").join(name))
    };
    let stdin = || -> Result<String> {
        let mut text = String::new();
        std::io::stdin().take(131073).read_to_string(&mut text)?;
        ensure!(text.len() <= 131072, "Input exceeds 128 KiB");
        Ok(text)
    };
    let auth = || {
        security::read_token(if dir.join("operator.key").is_file() {
            "operator.key"
        } else {
            "admin.key"
        })
        .map(|key| format!("Bearer {key}"))
    };
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(0)
        .proxy(None)
        .build()
        .new_agent();
    match args.get(1).map(String::as_str) {
        Some("init") => security::enroll(&dir, "admin", Role::Admin)?,
        Some("enroll") => security::enroll(
            &dir,
            arg(2)?,
            match args.get(3).map(String::as_str) {
                None | Some("worker") => Role::Worker,
                Some("operator") => Role::Operator,
                _ => bail!("Expected operator or worker"),
            },
        )?,
        Some("revoke") => security::revoke(&dir, arg(2)?)?,
        Some("serve") => {
            ensure!(
                args.len() == 2 || args.get(2).is_some_and(|s| s == "--simulate"),
                "Unknown serve option"
            );
            server::serve(&dir, port, args.len() > 2, false)?
        }
        Some("demo") => demo(port)?,
        Some("worker") => worker::run(arg(2)?, None, &data(arg(2)?)?, &url)?,
        Some("simulate") => worker::run(arg(2)?, Some(arg(3)?.parse()?), &data(arg(2)?)?, &url)?,
        Some("supervise") => worker::supervise(arg(2)?.parse()?)?,
        Some("pair") => {
            let name = arg(2)?;
            let mut local = data(name)?;
            if !local.join("worker.json").is_file()
                && let Some(home) = env::current_exe()?.parent().and_then(|p| p.parent())
            {
                local = home.join("worker").join("workers").join(name);
            }
            let mut flags = args.iter().skip(5).peekable();
            let group = if flags.peek().is_some_and(|s| s.as_str() != "--t3") {
                Some(flags.next().unwrap().parse::<Id>()?)
            } else {
                None
            };
            let cli = match flags.next().map(String::as_str) {
                Some("--t3") => Some(match flags.next() {
                    Some(path) => PathBuf::from(path),
                    None => {
                        #[cfg(windows)]
                        let default = env::var_os("LOCALAPPDATA")
                            .map(|p| PathBuf::from(p).join("Programs/T3Code-CLI/t3.exe"));
                        #[cfg(not(windows))]
                        let default =
                            env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/bin/t3"));
                        default
                            .filter(|p| p.is_file() && p.is_absolute())
                            .context("Supply the absolute T3 Code CLI path after --t3")?
                    }
                }),
                None => None,
                _ => bail!("Expected --t3 CLI_PATH"),
            };
            ensure!(
                flags.next().is_none() && (arg(4)? != "--receive" || group.is_some()),
                "Supply an existing pairing ID on the receiver"
            );
            let id = workspace::pair(&local, arg(3)?, arg(4)?, group, cli)?;
            println!("{} on {name} · pairing {id}", arg(3)?);
            println!(
                "On the other worker, run arzion pair MACHINE {} --receive {id}",
                arg(3)?
            );
        }
        Some("cleanup") => workspace::cleanup(&data(arg(2)?)?.canonicalize()?, arg(3)?.parse()?)?,
        Some("open") => open::dashboard(&agent, &url, &auth()?)?,
        Some("submit" | "enqueue") => {
            let mut request = if args[1] == "enqueue" {
                serde_json::from_str::<Request>(&stdin()?)?
            } else {
                Request {
                    provider: arg(2)?.parse()?,
                    prompt: stdin()?,
                    id: args
                        .get(3)
                        .map(|v| v.parse())
                        .transpose()?
                        .unwrap_or_else(Id::new_v4),
                    ..Default::default()
                }
            };
            if request.id.is_nil() {
                request.id = Id::new_v4();
            }
            request.validate()?;
            println!("Request {}", request.id);
            agent
                .post(format!("{url}/v1/tasks"))
                .header("Authorization", auth()?)
                .send_json(request)?;
        }
        Some("status") => {
            let route = if let Some(id) = args.get(2) {
                format!("tasks/{}", id.parse::<Id>()?)
            } else {
                "state".into()
            };
            let mut response = agent
                .get(format!("{url}/v1/{route}"))
                .header("Authorization", auth()?)
                .call()?;
            println!(
                "{}",
                response
                    .body_mut()
                    .with_config()
                    .limit(32 * 1024 * 1024)
                    .read_to_string()?
            );
        }
        Some("action") => {
            let id: Id = arg(2)?.parse()?;
            let action: Action = serde_json::from_str(&stdin()?)?;
            agent
                .post(format!("{url}/v1/tasks/{id}"))
                .header("Authorization", auth()?)
                .send_json(action)?;
        }
        Some("--version") => println!("arzion {}", env!("CARGO_PKG_VERSION")),
        None | Some("--help" | "-h") => println!("{HELP}"),
        _ => bail!("{HELP}"),
    }
    Ok(())
}
