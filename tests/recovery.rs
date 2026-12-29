use arzion::{model::*, security::token};
use serde_json::{Value, json};
use std::{
    fs,
    net::TcpListener,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

// Cargo paths point at the build host during a cross build. Packaged tests
// use sibling executables in the caller-specified disposable test directory.
fn binary(name: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os("ARZION_TEST_DIR") {
        let root = PathBuf::from(dir).canonicalize().unwrap();
        return root.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    }
    match name {
        "arzion" => env!("CARGO_BIN_EXE_arzion").into(),
        #[cfg(feature = "fixture")]
        "arzion-fixture" => env!("CARGO_BIN_EXE_arzion-fixture").into(),
        _ => unreachable!(),
    }
}

#[cfg(feature = "fixture")]
#[path = "support/development.rs"]
mod development;

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct Lab {
    dir: TempDir,
    url: String,
    admin: String,
    key: String,
    port: String,
    agent: ureq::Agent,
}
fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(result) = f() {
            return result;
        }
        assert!(start.elapsed() < Duration::from_secs(120), "Timed out");
        thread::sleep(Duration::from_millis(150));
    }
}
impl Lab {
    fn new() -> Self {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
            .to_string();
        let dir = tempfile::tempdir().unwrap();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(4)))
            .proxy(None)
            .build()
            .new_agent();
        Self {
            dir,
            url: format!("http://127.0.0.1:{port}"),
            port,
            admin: token(),
            key: token(),
            agent,
        }
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(binary("arzion"));
        c.current_dir(self.dir.path())
            .env("ARZION_PORT", &self.port)
            .env_remove("RELAY_HOSTS")
            .env_remove("RELAY_KEY")
            .env_remove("RELAY_ORIGIN")
            .env_remove("RELAY_URL")
            .env_remove("RELAY_PORT")
            .env_remove("ARZION_URL")
            .env_remove("ARZION_HOSTS")
            .env_remove("ARZION_KEY")
            .env_remove("ARZION_ORIGIN")
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        c
    }
    fn server(&self, sim: bool) -> ChildGuard {
        let mut c = self.cmd();
        c.arg("serve").env(
            "ARZION_HOSTS",
            json!({"admin":self.admin,"desk":self.key}).to_string(),
        );
        if sim {
            c.arg("--simulate");
        }
        let server = ChildGuard(c.spawn().unwrap());
        until(|| self.agent.get(&self.url).call().ok());
        server
    }
    fn post(&self, path: &str, value: Value) {
        self.agent
            .post(format!("{}/v1/{path}", self.url))
            .header("Authorization", format!("Bearer {}", self.admin))
            .send_json(value)
            .unwrap();
    }
    fn get(&self, path: &str) -> Value {
        self.agent
            .get(format!("{}/v1/{path}", self.url))
            .header("Authorization", format!("Bearer {}", self.admin))
            .call()
            .unwrap()
            .body_mut()
            .read_json()
            .unwrap()
    }
    fn task(&self, id: Id, phase: Phase) -> Task {
        until(|| {
            let task: Task = serde_json::from_value(self.get(&format!("tasks/{id}"))).unwrap();
            if task.phase.terminal() && task.phase != phase {
                panic!("{:?}", task.last())
            }
            (task.phase == phase).then_some(task)
        })
    }
    fn submit(&self, prompt: &str) -> Id {
        let id = Id::new_v4();
        self.post("tasks", json!({"id":id,"provider":"codex","prompt":prompt}));
        id
    }
    #[cfg(feature = "fixture")]
    fn worker(&self) -> ChildGuard {
        let cfg = self.dir.path().join("workers/desk");
        fs::create_dir_all(&cfg).unwrap();
        let fixture = binary("arzion-fixture");
        fs::write(cfg.join("worker.json"),json!({"programs":{"codex":fixture,"claude":fixture,"opencode":fixture},"tools":[],"timeout_sec":100}).to_string()).unwrap();
        ChildGuard(
            self.cmd()
                .args(["worker", "desk"])
                .env("ARZION_KEY", &self.key)
                .spawn()
                .unwrap(),
        )
    }
}
#[test]
fn auth_idempotency_and_restart() {
    let lab = Lab::new();
    let server = lab.server(true);
    let id = lab.submit("recovery");
    lab.post(
        "tasks",
        json!({"id":id,"provider":"codex","prompt":"recovery"}),
    );
    assert_eq!(lab.get("state")["tasks"].as_object().unwrap().len(), 1);
    for key in [&lab.key, "invalid"] {
        let err = lab
            .agent
            .get(format!("{}/v1/state", lab.url))
            .header("Authorization", format!("Bearer {key}"))
            .call()
            .unwrap_err();
        assert!(matches!(err, ureq::Error::StatusCode(403)));
    }
    let err = lab
        .agent
        .post(format!("{}/login", lab.url))
        .header("Origin", "https://other.invalid")
        .send_form([("key", "example")])
        .unwrap_err();
    assert!(matches!(err, ureq::Error::StatusCode(403)));
    let err = lab
        .agent
        .post(format!("{}/v1/tasks", lab.url))
        .header("Authorization", format!("Bearer {}", lab.admin))
        .send_json(json!({"id":id,"prompt":"different"}))
        .unwrap_err();
    assert!(matches!(err, ureq::Error::StatusCode(409)));
    let worker = ChildGuard(
        lab.cmd()
            .args(["simulate", "desk", "10"])
            .env("ARZION_KEY", &lab.key)
            .spawn()
            .unwrap(),
    );
    let run = lab.task(id, Phase::Running).last().unwrap().id;
    drop(server);
    let _server = lab.server(true);
    let done = lab.task(id, Phase::Completed);
    assert_eq!(done.last().unwrap().id, run);
    assert_eq!(done.attempts.len(), 1);
    assert_eq!(done.last().unwrap().progress.output, "Simulated completion");
    drop(worker);
}
#[test]
fn real_concurrent_submissions() {
    let lab = Lab::new();
    let _server = lab.server(true);
    let id = Id::new_v4();
    thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| lab.post("tasks", json!({"id":id,"prompt":"first"})));
        }
        for _ in 0..3 {
            s.spawn(|| lab.submit("next"));
        }
    });
    assert_eq!(lab.get("state")["tasks"].as_object().unwrap().len(), 4);
    let _worker = ChildGuard(
        lab.cmd()
            .args(["simulate", "desk", "12"])
            .env("ARZION_KEY", &lab.key)
            .spawn()
            .unwrap(),
    );
    let tasks = until(|| {
        let tasks: Tasks = serde_json::from_value(lab.get("state")["tasks"].take()).unwrap();
        tasks
            .values()
            .any(|t| t.phase == Phase::Running)
            .then_some(tasks)
    });
    assert_eq!(tasks.values().filter(|t| t.phase.reserved()).count(), 1);
    for id in tasks.keys() {
        lab.post(&format!("tasks/{id}"), json!({"action":"cancel"}));
    }
    for id in tasks.keys() {
        lab.task(*id, Phase::Cancelled);
    }
}
#[cfg(feature = "fixture")]
#[test]
fn supervisor_survives_restarts() {
    let lab = Lab::new();
    let server = lab.server(false);
    let worker = lab.worker();
    let id = lab.submit("restart fixture");
    let run = lab.task(id, Phase::Running).last().unwrap().id;
    #[cfg(unix)]
    {
        lab.post(&format!("tasks/{id}"), json!({"action":"pause"}));
        lab.task(id, Phase::Paused);
        lab.post(&format!("tasks/{id}"), json!({"action":"resume"}));
        lab.task(id, Phase::Running);
    }
    drop(worker);
    drop(server);
    let _server = lab.server(false);
    let _worker = lab.worker();
    let task = lab.task(id, Phase::Completed);
    let launches = lab
        .dir
        .path()
        .join("workers/desk/spaces")
        .join(run.to_string())
        .join("files/launches.txt");
    assert_eq!(fs::read_to_string(&launches).unwrap().lines().count(), 1);
    assert_eq!(task.last().unwrap().progress.output, "passed");
    let follow = Id::new_v4();
    lab.post("tasks", json!({"id":follow,"prompt":"another","follow":id}));
    let done = lab.task(follow, Phase::Completed);
    assert_eq!(done.last().unwrap().progress.output, "resumed");
    assert_eq!(fs::read_to_string(launches).unwrap().lines().count(), 2);
}
#[cfg(feature = "fixture")]
#[test]
fn cancellation_failure_and_adapters() {
    let lab = Lab::new();
    let _server = lab.server(false);
    let _worker = lab.worker();
    let id = lab.submit("long fixture");
    lab.task(id, Phase::Running);
    lab.post(&format!("tasks/{id}"), json!({"action":"cancel"}));
    lab.task(id, Phase::Cancelled);
    let failure = lab.submit("fail fixture");
    let t = lab.task(failure, Phase::Failed);
    assert!(!t.last().unwrap().progress.error.contains("supersecret"));
    for (name, output) in [
        ("claude", "Claude fixture"),
        ("opencode", "OpenCode fixture"),
    ] {
        let id = Id::new_v4();
        lab.post("tasks", json!({"id":id,"prompt":"check","provider":name}));
        assert_eq!(
            lab.task(id, Phase::Completed)
                .last()
                .unwrap()
                .progress
                .output,
            output
        );
    }
}
#[cfg(feature = "fixture")]
#[test]
fn reviewed_plan() {
    let lab = Lab::new();
    let _server = lab.server(false);
    let _worker = lab.worker();
    let id = Id::new_v4();
    lab.post("tasks", json!({"id":id,"prompt":"plan","kind":"plan"}));
    lab.task(id, Phase::Completed);
    assert_eq!(lab.get("state")["tasks"].as_object().unwrap().len(), 1);
    for _ in 0..2 {
        lab.post(
            &format!("tasks/{id}"),
            json!({"action":"expand","access":"read"}),
        );
    }
    let tasks: Tasks = serde_json::from_value(lab.get("state")["tasks"].take()).unwrap();
    assert_eq!(tasks.len(), 4);
    let review = tasks
        .values()
        .find(|t| t.request.kind == Kind::Review)
        .unwrap();
    assert_eq!(
        lab.task(review.request.id, Phase::Completed)
            .last()
            .unwrap()
            .progress
            .output,
        "reviewed"
    );
}

#[cfg(feature = "fixture")]
#[test]
fn authenticated_approvals() {
    let lab = Lab::new();
    let repo = lab.dir.path().join("project");
    fs::create_dir(&repo).unwrap();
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
    git(&[
        "-c",
        "user.name=Arzion Test",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--allow-empty",
        "-qm",
        "fixture",
    ]);
    let cfg = lab.dir.path().join("workers/desk");
    fs::create_dir_all(&cfg).unwrap();
    let fixture = binary("arzion-fixture");
    fs::write(cfg.join("worker.json"),json!({"programs":{"codex":fixture,"claude":fixture},"tools":[],"projects":{"sample":{"root":repo,"worktrees":true,"access":"full","terminal":true}},"timeout_sec":60}).to_string()).unwrap();
    let _server = lab.server(false);
    let _worker = ChildGuard(
        lab.cmd()
            .args(["worker", "desk"])
            .env("ARZION_KEY", &lab.key)
            .spawn()
            .unwrap(),
    );
    let term = Id::new_v4();
    lab.post("tasks",json!({"id":term,"provider":"codex","prompt":"CLI","project":"sample","access":"full","kind":"terminal"}));
    let ready: Task = until(|| {
        let t = lab.task(term, Phase::Waiting);
        t.last()
            .unwrap()
            .progress
            .output
            .contains("Terminal ready")
            .then_some(t)
    });
    let q = ready.last().unwrap().progress.question.as_ref().unwrap();
    lab.post(
        &format!("tasks/{term}"),
        json!({"action":"answer","question":q.id,"value":"hello"}),
    );
    let done = lab.task(term, Phase::Completed);
    assert!(done.last().unwrap().progress.output.is_empty());
    for (provider, answer) in [("codex", "deny"), ("claude", "allow")] {
        let id = Id::new_v4();
        lab.post("tasks",json!({"id":id,"provider":provider,"prompt":"fixture","project":"sample","access":"write"}));
        let waiting = lab.task(id, Phase::Waiting);
        let q = waiting.last().unwrap().progress.question.as_ref().unwrap();
        assert!(q.approval);
        lab.post(
            &format!("tasks/{id}"),
            json!({"action":"answer","question":q.id,"value":answer}),
        );
        if provider == "codex" {
            let next: Task = until(|| {
                let t = lab.task(id, Phase::Waiting);
                (t.last().unwrap().progress.question.as_ref().unwrap().id != q.id).then_some(t)
            });
            let q = next.last().unwrap().progress.question.as_ref().unwrap();
            assert!(!q.approval);
            lab.post(
                &format!("tasks/{id}"),
                json!({"action":"answer","question":q.id,"value":"hello"}),
            );
        }
        let done = lab.task(id, Phase::Completed);
        assert!(
            done.last()
                .unwrap()
                .progress
                .workspace
                .starts_with("arzion/")
        );
        assert!(done.last().unwrap().progress.diff.contains("launches.txt"));
    }
}

#[test]
fn one_time_sign_in_and_revocation() {
    let lab = Lab::new();
    let mut init = lab.cmd();
    assert!(init.arg("init").status().unwrap().success());
    assert!(
        lab.cmd()
            .args(["enroll", "mobile", "operator"])
            .status()
            .unwrap()
            .success()
    );
    let key = fs::read_to_string(lab.dir.path().join("mobile.key")).unwrap();
    let _server = ChildGuard(lab.cmd().arg("serve").spawn().unwrap());
    until(|| lab.agent.get(&lab.url).call().ok());
    let ticket = || {
        lab.agent
            .post(format!("{}/v1/ticket", lab.url))
            .header("Authorization", format!("Bearer {key}"))
            .send_empty()
            .unwrap()
            .body_mut()
            .read_json::<String>()
            .unwrap()
    };
    let first = ticket();
    let unspent = ticket();
    assert_ne!(key, first);
    let client = ureq::Agent::config_builder()
        .max_redirects(0)
        .proxy(None)
        .build()
        .new_agent();
    let sign_in = |value: &str| {
        client
            .post(format!("{}/login", lab.url))
            .header("Origin", &lab.url)
            .send_form([("key", value)])
    };
    let response = sign_in(&first).unwrap();
    assert_eq!(response.status(), 303);
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let state = || {
        client
            .get(format!("{}/v1/state", lab.url))
            .header("Cookie", cookie)
            .call()
    };
    assert!(state().is_ok());
    assert!(cookie.starts_with("arzion_session="));
    // An old HttpOnly cookie can outlive a server restart. Both browser
    // orderings must prefer the current sign-in, even during migration.
    for cookies in [
        format!("relay_session=stale; {cookie}"),
        format!("{cookie}; relay_session=stale"),
        cookie.replacen("arzion_session=", "relay_session=", 1),
    ] {
        assert!(
            client
                .get(format!("{}/v1/state", lab.url))
                .header("Cookie", cookies)
                .call()
                .is_ok()
        );
    }
    assert!(matches!(sign_in(&first), Err(ureq::Error::StatusCode(401))));
    assert!(matches!(
        client
            .post(format!("{}/v1/policy", lab.url))
            .header("Authorization", format!("Bearer {key}"))
            .send_json(Policy::default()),
        Err(ureq::Error::StatusCode(403))
    ));
    assert!(
        lab.cmd()
            .args(["revoke", "mobile"])
            .status()
            .unwrap()
            .success()
    );
    assert!(matches!(state(), Err(ureq::Error::StatusCode(403))));
    assert!(matches!(
        sign_in(&unspent),
        Err(ureq::Error::StatusCode(401))
    ));
}

#[test]
fn migration_preserves_existing_queue_and_settings() {
    let lab = Lab::new();
    let server = lab.server(false);
    lab.submit("pending at upgrade");
    let before = lab.get("state");
    let audit = lab.get("events");
    drop(server);
    let current = lab.dir.path().join("arzion.redb");
    let legacy = lab.dir.path().join("relay.redb");
    fs::rename(&current, &legacy).unwrap();
    let server = ChildGuard(
        lab.cmd()
            .env_remove("ARZION_PORT")
            .env("RELAY_PORT", &lab.port)
            .env(
                "RELAY_HOSTS",
                json!({"admin":lab.admin,"desk":lab.key}).to_string(),
            )
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    until(|| lab.agent.get(&lab.url).call().ok());
    let after = lab.get("state");
    assert_eq!(after["tasks"], before["tasks"]);
    assert_eq!(after["policy"], before["policy"]);
    assert_eq!(lab.get("events"), audit);
    assert!(!current.exists() && legacy.is_file());
    let result = lab
        .cmd()
        .env("ARZION_KEY", &lab.admin)
        .env("RELAY_KEY", "old")
        .env("RELAY_PORT", "0")
        .arg("status")
        .status()
        .unwrap();
    assert!(result.success());
    drop(server);
    fs::write(current, b"keep").unwrap();
    assert!(arzion::store::Store::open(lab.dir.path()).is_err());
}
