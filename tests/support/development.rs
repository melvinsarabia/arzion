//! End-to-end development workflows always use freshly-created temporary repositories.
use super::*;
use std::path::Path;

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Arzion Test",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

struct ProjectLab {
    _worker: ChildGuard,
    _server: ChildGuard,
    lab: Lab,
    root: PathBuf,
    base: String,
    group: Id,
}
impl ProjectLab {
    fn new() -> Self {
        let lab = Lab::new();
        let root = lab.dir.path().join("sample");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--template=", "-q", "-b", "main"]);
        fs::write(root.join("app.txt"), b"base\n").unwrap();
        fs::write(root.join(".gitignore"), b".env\n").unwrap();
        fs::write(root.join(".env"), b"excluded fixture\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "private message"]);
        let base = git(&root, &["rev-parse", "HEAD"]);
        let cfg = lab.dir.path().join("workers/desk");
        fs::create_dir_all(&cfg).unwrap();
        let group = Id::new_v4();
        let fixture = binary("arzion-fixture");
        fs::write(cfg.join("worker.json"),json!({"programs":{"codex":fixture,"claude":fixture,"opencode":fixture},"tools":[],"timeout_sec":75}).to_string()).unwrap();
        let server = lab.server(false);
        let worker = ChildGuard(
            lab.cmd()
                .args(["worker", "desk"])
                .env("ARZION_KEY", &lab.key)
                .spawn()
                .unwrap(),
        );
        until(|| {
            lab.get("state")["workers"]["desk"]
                .is_object()
                .then_some(())
        });
        // Exercise local CLI enrollment, replay and idle reconfiguration.
        for _ in 0..2 {
            let status = lab
                .cmd()
                .args(["pair", "desk", "sample"])
                .arg(&root)
                .arg(group.to_string())
                .status()
                .unwrap();
            assert!(status.success());
        }
        until(|| {
            (lab.get("state")["workers"]["desk"]["metrics"]["projects"]["sample"]["sync_id"]
                == group.to_string())
            .then_some(())
        });
        lab.post(
            "policy",
            serde_json::to_value(Policy {
                cooldown: 0,
                ..Default::default()
            })
            .unwrap(),
        );
        Self {
            lab,
            root,
            group,
            base,
            _worker: worker,
            _server: server,
        }
    }
    fn submit(&self, mut job: Value) -> Id {
        job["group"] = json!(self.group);
        let id = Id::new_v4();
        self.lab.post("tasks",json!({"id":id,"project":"sample","prompt":"Disposable branch check","access":"write","host":"desk","work":job}));
        id
    }
    fn attempt(&self, job: Value, phase: Phase) -> Attempt {
        self.lab
            .task(self.submit(job), phase)
            .last()
            .unwrap()
            .clone()
    }
    fn done(&self, job: Value) -> Attempt {
        self.attempt(job, Phase::Completed)
    }
    fn capture(&self) -> Attempt {
        self.done(json!({"op":"capture","dirty":true,"expected":self.base}))
    }
}
#[test]
fn checkpoint_conflict_comparison_and_atomic_publication() {
    let p = ProjectLab::new();
    fs::write(p.root.join("app.txt"), b"ours\n").unwrap();
    fs::write(p.root.join("new file.txt"), b"untracked\n").unwrap();
    let first = p.capture();
    assert!(first.progress.diff.contains("+untracked"));
    assert!(!first.progress.diff.contains("excluded fixture"));
    fs::write(p.root.join("app.txt"), b"theirs\n").unwrap();
    fs::write(p.root.join("index.txt"), b"staged\n").unwrap();
    git(&p.root, &["add", "index.txt"]);
    fs::write(p.root.join("index.txt"), b"saved files\n").unwrap();
    let index = git(&p.root, &["write-tree"]);
    let second = p.capture();
    let sources = [first.id, second.id];
    let diff = p.done(json!({"op":"compare","sources":sources}));
    assert!(diff.progress.diff.contains("-ours") && diff.progress.diff.contains("+theirs"));
    assert!(!diff.progress.diff.contains("+untracked"));
    let merge = p.submit(json!({"op":"merge","sources":sources,"branch":"reconcile"}));
    let task = p.lab.task(merge, Phase::Waiting);
    let attempt = task.last().unwrap();
    let c = attempt.progress.conflict.as_ref().unwrap();
    assert_eq!(c.base.as_deref(), Some("base\n"));
    assert_eq!(c.right.as_deref(), Some("theirs\n"));
    let q = attempt.progress.question.as_ref().unwrap().id;
    p.lab.post(
        &format!("tasks/{merge}"),
        json!({"action":"answer","question":q,"value":"manual\nreviewed\n"}),
    );
    let merged = p.lab.task(merge, Phase::Completed);
    let point = merged.last().unwrap().progress.checkpoint.as_ref().unwrap();
    let result = p.done(json!({"op":"publish","branch":"ready","sources":[point.blob.run]}));
    assert_eq!(result.progress.workspace, "arzion/ready");
    let head = git(&p.root, &["rev-parse", "arzion/ready"]);
    assert_eq!(
        git(&p.root, &["rev-parse", "arzion/ready^{tree}"]),
        point.tree
    );
    assert_eq!(git(&p.root, &["show", "arzion/ready:app.txt"]), "reviewed");
    assert_eq!(
        git(&p.root, &["show", "arzion/ready:index.txt"]),
        "saved files"
    );
    p.attempt(
        json!({"op":"publish","branch":"ready","expected":p.base,"sources":[point.blob.run]}),
        Phase::Failed,
    );
    p.done(json!({"op":"rename","branch":"reviewed","previous":"ready","expected":head}));
    assert_eq!(git(&p.root, &["rev-parse", "arzion/reviewed"]), head);
    assert_eq!(git(&p.root, &["rev-parse", "HEAD"]), p.base);
    assert_eq!(git(&p.root, &["write-tree"]), index);
    assert_eq!(fs::read(p.root.join("app.txt")).unwrap(), b"theirs\n");
    let path = format!(
        "{}/v1/download/{}/{}/0",
        p.lab.url, point.blob.run, first.id
    );
    for key in [&p.lab.admin, &p.lab.key] {
        let e = p
            .lab
            .agent
            .get(&path)
            .header("Authorization", format!("Bearer {key}"))
            .call()
            .unwrap_err();
        assert!(matches!(e, ureq::Error::StatusCode(403)));
    }
}
#[test]
fn recovery_after_cancel_keeps_files_without_replaying_provider() {
    let p = ProjectLab::new();
    let base = p.capture();
    let turn = p.submit(json!({"op":"agent","sources":[base.id]}));
    let current = p.lab.task(turn, Phase::Waiting);
    let run = current.last().unwrap().id;
    let work = p
        .lab
        .dir
        .path()
        .join("workers/desk/spaces")
        .join(run.to_string())
        .join("files");
    fs::write(work.join("kept.txt"), b"saved before stopping\n").unwrap();
    p.lab
        .post(&format!("tasks/{turn}"), json!({"action":"cancel"}));
    p.lab.task(turn, Phase::Cancelled);
    let recovered = p.done(json!({"op":"refresh","owner":run}));
    assert!(recovered.progress.diff.contains("saved before stopping"));
    assert_eq!(
        fs::read_to_string(work.join("launches.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let id = Id::new_v4();
    p.lab.post("tasks",json!({"id":id,"prompt":"Use the recovered workspace","project":"sample","access":"read","handoff":turn,"work":{"group":p.group,"sources":[recovered.id]}}));
    let done = p.lab.task(id, Phase::Completed);
    assert_eq!(done.last().unwrap().progress.output, "passed");
    assert_eq!(git(&p.root, &["status", "--porcelain"]), "");
}

#[test]
fn plan_fan_in_integrates_actual_files_for_the_dependent_step_and_review() {
    let p = ProjectLab::new();
    let base = p.capture();
    let plan = Id::new_v4();
    p.lab.post(
        "tasks",
        json!({"id":plan,"project":"sample","prompt":"paired workflow fixture","kind":"plan",
        "work":{"group":p.group,"sources":[base.id]}}),
    );
    p.lab.task(plan, Phase::Completed);
    for _ in 0..2 {
        p.lab.post(
            &format!("tasks/{plan}"),
            json!({"action":"expand","access":"write","combine":true}),
        );
    }
    let tasks: Tasks = serde_json::from_value(p.lab.get("state")["tasks"].take()).unwrap();
    let children: Vec<_> = tasks.values().filter(|t| t.parent == Some(plan)).collect();
    assert_eq!(children.len(), 5);
    let review = children
        .iter()
        .find(|t| t.request.kind == Kind::Review)
        .unwrap()
        .request
        .id;
    let merge = children
        .iter()
        .find(|t| t.request.maintenance())
        .unwrap()
        .request
        .id;
    let step = children
        .iter()
        .find(|t| t.request.prompt == "paired write joined")
        .unwrap()
        .request
        .id;
    let merged = p.lab.task(merge, Phase::Completed);
    let joined = p.lab.task(step, Phase::Completed);
    assert_eq!(
        joined.request.work.as_ref().unwrap().sources,
        [merged.last().unwrap().id]
    );
    let review = p.lab.task(review, Phase::Completed);
    assert_eq!(review.request.access, Access::Read);
    assert_eq!(
        review.request.work.as_ref().unwrap().sources,
        [joined.last().unwrap().id]
    );
    assert_eq!(
        review.last().unwrap().progress.output,
        "Reviewed three integrated files"
    );
    p.done(json!({"op":"publish","branch":"integrated","sources":[joined.last().unwrap().id]}));
    for f in ["alpha", "beta", "joined"] {
        assert_eq!(
            git(&p.root, &["show", &format!("arzion/integrated:{f}")]),
            f
        );
    }
    assert_eq!(git(&p.root, &["status", "--porcelain"]), "");
}
#[test]
fn failed_scan_withholds_the_patch_and_preserves_saved_files_locally() {
    let p = ProjectLab::new();
    let base = p.capture();
    let task = Id::new_v4();
    p.lab.post(
        "tasks",
        json!({"id":task,"project":"sample","prompt":"paired sensitive fixture","access":"write",
        "work":{"group":p.group,"sources":[base.id]}}),
    );
    let failed = p.lab.task(task, Phase::Failed);
    let a = failed.last().unwrap();
    assert!(a.progress.checkpoint.is_none() && a.progress.diff.is_empty());
    assert!(
        !serde_json::to_string(&failed)
            .unwrap()
            .contains(&"x".repeat(30))
    );
    assert!(
        a.progress.error.contains("credential"),
        "{:?}",
        a.progress.error
    );
    let work = p
        .lab
        .dir
        .path()
        .join("workers/desk/spaces")
        .join(a.id.to_string())
        .join("files");
    assert_eq!(fs::read_to_string(work.join("app.txt")).unwrap().len(), 38);
    assert_eq!(
        fs::read_to_string(p.root.join("app.txt")).unwrap(),
        "base\n"
    );
}

#[test]
fn native_resume_then_portable_handoff_keeps_the_original_files_and_open_notes() {
    let p = ProjectLab::new();
    fs::write(p.root.join("app.txt"), b"version to hand off\n").unwrap();
    let a = p.capture();
    let root = Id::new_v4();
    let work = json!({"group":p.group,"sources":[a.id]});
    p.lab.post(
        "tasks",
        json!({"id":root,"project":"sample","prompt":"Read this version","work":work}),
    );
    let first = p.lab.task(root, Phase::Completed);
    let run = first.last().unwrap().id;
    let note = Id::new_v4();
    let action = json!({"action":"comment","note":note,"run":run,"body":"Check the exact saved revision. TOKEN=neverprintme"});
    for _ in 0..2 {
        p.lab.post(&format!("tasks/{root}"), action.clone());
    }
    let annotated = p.lab.task(root, Phase::Completed);
    assert_eq!(annotated.notes.len(), 1);
    assert!(!annotated.notes[0].body.contains("neverprintme"));
    let next = Id::new_v4();
    p.lab.post(
        "tasks",
        json!({"id":next,"project":"sample","prompt":"Continue on this machine","follow":root}),
    );
    let follow = p.lab.task(next, Phase::Completed);
    assert_eq!(follow.last().unwrap().progress.output, "resumed");
    let task = Id::new_v4();
    let submit = json!({"id":task,"project":"sample","prompt":"Hand off now","handoff":next});
    let invalid = |req: Value| {
        let result = p
            .lab
            .agent
            .post(format!("{}/v1/tasks", p.lab.url))
            .header("Authorization", format!("Bearer {}", p.lab.admin))
            .send_json(req);
        assert!(matches!(result, Err(ureq::Error::StatusCode(400 | 409))));
    };
    invalid(submit.clone());
    let mut job = submit;
    job["work"] = json!({"group":Id::new_v4(),"sources":[a.id]});
    invalid(job.clone());
    job["work"] = json!({"group":p.group,"upstream":[next]});
    job["dependencies"] = json!([next]);
    invalid(job.clone());
    job["dependencies"] = json!([]);
    job["work"] = work;
    for _ in 0..2 {
        p.lab.post("tasks", job.clone())
    }
    let handoff = p.lab.task(task, Phase::Completed);
    assert_eq!(handoff.attempts.len(), 1);
    let dir = p.lab.dir.path().join("workers/desk");
    let id = handoff.last().unwrap().id.to_string();
    let j = fs::read(dir.join("attempts").join(&id).join("job.json")).unwrap();
    let offer: Value = serde_json::from_slice(&j).unwrap();
    let context = offer["offer"]["context"].as_str().unwrap();
    assert!(
        context.contains("Check the exact saved revision.") && !context.contains("neverprintme")
    );
    assert_eq!(offer["offer"]["session"], "");
    assert_eq!(
        fs::read_to_string(dir.join("spaces").join(id).join("files/app.txt")).unwrap(),
        "version to hand off\n"
    );
}
#[test]
fn cancelled_native_follow_up_recovers_the_first_turn_folder() {
    let p = ProjectLab::new();
    let base = p.capture();
    let parent = Id::new_v4();
    p.lab.post(
        "tasks",
        json!({"id":parent,"project":"sample","prompt":"paired write alpha","access":"write",
        "work":{"group":p.group,"sources":[base.id]}}),
    );
    let first = p.lab.task(parent, Phase::Completed);
    let id = Id::new_v4();
    p.lab.post("tasks",json!({"id":id,"project":"sample","prompt":"Continue writing","follow":parent,"access":"write"}));
    let follow = p.lab.task(id, Phase::Waiting);
    let owner = follow.last().unwrap().id;
    let files = p
        .lab
        .dir
        .path()
        .join("workers/desk/spaces")
        .join(first.last().unwrap().id.to_string())
        .join("files");
    fs::write(files.join("pending.txt"), b"resume evidence\n").unwrap();
    p.lab
        .post(&format!("tasks/{id}"), json!({"action":"cancel"}));
    p.lab.task(id, Phase::Cancelled);
    let after = p.done(json!({"op":"refresh","owner":owner}));
    assert!(
        after.progress.diff.contains("resume evidence") && after.progress.diff.contains("+alpha")
    );
    assert_eq!(
        fs::read_to_string(files.join("launches.txt"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn an_advanced_branch_rejoins_its_last_shared_checkpoint_without_losing_either_edit() {
    let p = ProjectLab::new();
    fs::write(p.root.join("app.txt"), b"shared edit\n").unwrap();
    let shared = p.capture();
    p.done(json!({"op":"publish","sources":[shared.id],"branch":"release"}));
    let work = p.done(json!({"op":"checkout","sources":[shared.id]}));
    let files = p
        .lab
        .dir
        .path()
        .join("workers/desk/spaces")
        .join(work.id.to_string())
        .join("files");
    fs::write(files.join("app.txt"), b"new agent revision\n").unwrap();
    let agent = p.done(json!({"op":"refresh","owner":work.id}));
    let linked = p.lab.dir.path().join("other");
    git(
        &p.root,
        &[
            "worktree",
            "add",
            "-q",
            linked.to_str().unwrap(),
            "arzion/release",
        ],
    );
    fs::write(linked.join("review.txt"), b"advanced locally\n").unwrap();
    git(&linked, &["add", "review.txt"]);
    git(&linked, &["commit", "-qm", "private user commit"]);
    let advanced = git(&linked, &["rev-parse", "HEAD"]);
    git(&p.root, &["worktree", "remove", linked.to_str().unwrap()]);
    let blocked = p.attempt(
        json!({"op":"publish","sources":[agent.id],"expected":advanced,"branch":"release"}),
        Phase::Failed,
    );
    assert!(blocked.progress.error.contains("separate edits"));
    let foreign = git(&p.root, &["commit-tree", "HEAD^{tree}", "-m", "unrelated"]);
    git(&p.root, &["update-ref", "refs/heads/unrelated", &foreign]);
    let rejected = p.attempt(
        json!({"op":"capture","sources":[agent.id],"expected":foreign,"branch":"unrelated"}),
        Phase::Failed,
    );
    assert!(rejected.progress.error.contains("does not descend"));
    let actual = p.done(
        json!({"op":"capture","sources":[agent.id],"expected":advanced,"branch":"arzion/release"}),
    );
    let integrated = p.done(json!({"op":"merge","sources":[actual.id,agent.id]}));
    p.done(
        json!({"op":"publish","sources":[integrated.id],"expected":advanced,"branch":"release"}),
    );
    assert_eq!(
        git(&p.root, &["show", "arzion/release:app.txt"]),
        "new agent revision"
    );
    assert_eq!(
        git(&p.root, &["show", "arzion/release:review.txt"]),
        "advanced locally"
    );
    assert_eq!(git(&p.root, &["rev-parse", "arzion/release^"]), advanced);
    assert_eq!(git(&p.root, &["rev-parse", "HEAD"]), p.base);
    assert_eq!(fs::read(p.root.join("app.txt")).unwrap(), b"shared edit\n");
}

#[test]
fn a_staged_removal_that_became_ignored_never_returns_as_a_saved_edit() {
    let p = ProjectLab::new();
    git(&p.root, &["rm", "--cached", "app.txt"]);
    fs::write(p.root.join(".gitignore"), b".env\napp.txt\n").unwrap();
    fs::write(p.root.join("app.txt"), b"only on this device\n").unwrap();
    let original = git(&p.root, &["write-tree"]);
    let point = p.capture();
    assert!(point.progress.diff.contains("-base"));
    assert!(!point.progress.diff.contains("only on this device"));
    let work = p.done(json!({"op":"checkout","sources":[point.id]}));
    let files = p
        .lab
        .dir
        .path()
        .join("workers/desk/spaces")
        .join(work.id.to_string())
        .join("files");
    assert!(!files.join("app.txt").exists());
    assert_eq!(git(&p.root, &["write-tree"]), original);
    assert_eq!(
        fs::read(p.root.join("app.txt")).unwrap(),
        b"only on this device\n"
    );
}
