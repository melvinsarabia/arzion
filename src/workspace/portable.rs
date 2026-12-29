//! A checkpoint contains selected files and synthetic Arzion ancestry only.
//! No clone, remote, provider state, original commit message or user index travels.
use super::*;
use crate::{
    ade::{self, Blob, Checkpoint, Conflict, Operation, Work},
    transfer,
    worker::{Journal, read},
};
use regex::bytes::Regex;
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Write},
    sync::LazyLock,
};

const MANIFEST: u64 = 32 * 1024 * 1024;

fn isolated(c: &mut Command) -> &mut Command {
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            c.env_remove(&name);
        }
    }
    c.env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_AUTHOR_NAME", "Arzion")
        .env("GIT_AUTHOR_EMAIL", "workspace@arzion.invalid")
        .env("GIT_COMMITTER_NAME", "Arzion")
        .env("GIT_COMMITTER_EMAIL", "workspace@arzion.invalid")
        .env("GIT_AUTHOR_DATE", "2001-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2001-01-01T00:00:00Z")
        .args([
            "-c",
            "protocol.allow=never",
            "-c",
            "core.longpaths=true",
            "-c",
            "core.symlinks=false",
            "-c",
            "core.protectNTFS=true",
            "-c",
            "core.protectHFS=true",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "gc.auto=0",
            "-c",
            "transfer.fsckObjects=true",
            "-c",
            "pack.threads=1",
            "-c",
            "pack.windowMemory=32m",
        ])
}
fn local(dir: &Path) -> Command {
    let mut c = git(dir);
    isolated(&mut c);
    c
}

// Reading the entire output of arbitrary Git commands would allow an oversized
// tree or diff to consume all worker memory. Always cap what crosses this boundary.
fn output(cmd: &mut Command, limit: u64) -> Result<Vec<u8>> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut bytes = vec![];
    child
        .stdout
        .take()
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        bail!("Git result exceeds the workspace size limit")
    }
    ensure!(child.wait()?.success(), "Git operation failed");
    Ok(bytes)
}
fn line(c: &mut Command) -> Result<String> {
    Ok(String::from_utf8(output(c, 8192)?)?.trim_end().to_owned())
}
fn quiet(c: &mut Command) -> Result<()> {
    ensure!(
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success(),
        "Git operation failed"
    );
    Ok(())
}
fn feed(c: &mut Command, bytes: &[u8]) -> Result<()> {
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let sent = child.stdin.take().unwrap().write_all(bytes);
    let status = child.wait()?;
    sent?;
    ensure!(
        status.success(),
        "Git refused to change the branch. Refresh the revision and retry"
    );
    Ok(())
}
pub(super) fn owned_checkout(root: &Path) -> Result<()> {
    let path = line(local(root).args(["rev-parse", "--show-toplevel"]))
        .context("Choose a local Git checkout as the source")?;
    ensure!(
        fs::canonicalize(path)? == fs::canonicalize(root)?,
        "Select the project's repository root"
    );
    Ok(())
}
fn commit_oid(root: &Path, name: &str) -> Result<String> {
    let sha = line(local(root).args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{name}^{{commit}}"),
    ]))?;
    ensure!(ade::oid(&sha), "Invalid commit");
    Ok(sha)
}
fn path_string(p: &Path) -> Result<String> {
    let s = p.to_str().context("Workspace paths must use Unicode")?;
    Ok(s.strip_prefix(r"\\?\").unwrap_or(s).to_owned())
}

struct Index {
    repo: PathBuf,
    checkout: Option<PathBuf>,
    alternates: Option<String>,
}
impl Index {
    fn new(repo: &Path, oid: &str, source: Option<&Path>) -> Result<Self> {
        ensure!(
            !repo.try_exists()? && ade::oid(oid),
            "A fresh staging directory is required"
        );
        private_dir(repo)?;
        let fmt = if oid.len() == 40 { "sha1" } else { "sha256" };
        quiet(local(repo).args([
            "init",
            "--quiet",
            "--bare",
            "--template=",
            &format!("--object-format={fmt}"),
        ]))?;
        let alternates = source
            .map(|p| {
                line(local(p).args([
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-path",
                    "objects",
                ]))
            })
            .transpose()?;
        if let Some(objects) = &alternates {
            ensure!(
                !objects.contains(if cfg!(windows) { ';' } else { ':' })
                    && Path::new(objects).is_absolute(),
                "Unsupported Git object directory"
            );
        }
        Ok(Self {
            repo: repo.into(),
            checkout: source.map(PathBuf::from),
            alternates,
        })
    }
    fn cmd(&self) -> Command {
        let mut c = local(self.checkout.as_ref().unwrap_or(&self.repo));
        c.env("GIT_DIR", &self.repo);
        if let Some(working) = &self.checkout {
            c.env("GIT_WORK_TREE", working);
        }
        if let Some(objects) = &self.alternates {
            c.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects);
        }
        c
    }
    fn tree(&self, commit: &str) -> Result<String> {
        let tree = line(
            self.cmd()
                .args(["rev-parse", "--verify", &format!("{commit}^{{tree}}")]),
        )?;
        ensure!(ade::oid(&tree), "Invalid tree");
        Ok(tree)
    }
    fn commit(&self, tree: &str, parents: &[&str]) -> Result<String> {
        let mut c = self.cmd();
        c.args([
            "commit-tree",
            tree,
            "-m",
            if parents.is_empty() {
                "Arzion base"
            } else {
                "Arzion checkpoint"
            },
        ]);
        for parent in parents {
            c.args(["-p", parent]);
        }
        let sha = line(&mut c)?;
        ensure!(ade::oid(&sha), "Invalid checkpoint commit");
        Ok(sha)
    }
    fn stage(&self, from: &str) -> Result<String> {
        let root = self.checkout.as_ref().context("Missing source")?;
        let unresolved = output(local(root).args(["ls-files", "-u", "-z"]), MANIFEST)?;
        ensure!(
            unresolved.is_empty(),
            "Resolve the source checkout's outstanding conflicts first"
        );
        // Respect the source checkout's local excludes. Never stage a complete
        // untracked directory from the temporary Git repository.
        let list = output(
            local(root).args(["ls-files", "--others", "--exclude-standard", "-z"]),
            MANIFEST,
        )?;
        let tracked = output(local(root).args(["ls-files", "--cached", "-z"]), MANIFEST)?;
        let mut add = vec![];
        let mut selected = HashSet::new();
        let mut checked = HashSet::new();
        let mut total = 0u64;
        for path in fields(&list)?.into_iter().chain(fields(&tracked)?) {
            safe_path(path)?;
            let file = root.join(path);
            if file.try_exists()? {
                for end in path.match_indices('/').map(|(i, _)| i) {
                    let component = &path[..end];
                    if checked.insert(component) {
                        let meta = fs::symlink_metadata(root.join(component))?;
                        ensure!(
                            meta.is_dir() && !link(&meta),
                            "A workspace directory is a link"
                        );
                    }
                }
                let meta = fs::symlink_metadata(&file)?;
                ensure!(
                    meta.is_file() && !link(&meta),
                    "Only regular files can be synchronized"
                );
                selected.insert(path);
                total = total.saturating_add(meta.len());
                ensure!(
                    total <= ade::MAX_EXPANDED,
                    "Saved files exceed the portable checkout limit"
                );
                add.extend_from_slice(path.as_bytes());
                add.push(0);
            }
        }
        quiet(self.cmd().args(["read-tree", from]))?;
        // A staged removal may leave a newly ignored file at the same
        // path. Only include the explicit current selection in the pack.
        let mut removed = vec![];
        for path in fields(&output(self.cmd().args(["ls-files", "-z"]), MANIFEST)?)? {
            if !selected.contains(path) {
                removed.extend_from_slice(path.as_bytes());
                removed.push(0);
            }
        }
        if !removed.is_empty() {
            feed(
                self.cmd()
                    .args(["update-index", "--force-remove", "-z", "--stdin"]),
                &removed,
            )
            .context("Could not record removed files")?;
        }
        if !add.is_empty() {
            feed(
                self.cmd()
                    .args(["add", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"]),
                &add,
            )
            .context("Could not stage the selected files")?;
        }
        let tree = line(self.cmd().arg("write-tree"))?;
        ensure!(ade::oid(&tree), "Invalid staged tree");
        Ok(tree)
    }
}
fn fields(buf: &[u8]) -> Result<Vec<&str>> {
    Ok(std::str::from_utf8(buf)
        .context("Git names must be UTF-8 for portable workspaces")?
        .split_terminator('\0')
        .collect())
}
fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Directory junctions are reparse points but not all are symlinks.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}
fn safe_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty()
            && path.len() <= 1024
            && !path
                .chars()
                .any(|c| c.is_control() || "\\:*?\"<>|".contains(c)),
        "Invalid or non-portable path"
    );
    for part in path.split('/') {
        let s = part.to_lowercase();
        let bare = s.split('.').next().unwrap_or("");
        ensure!(
            !part.is_empty()
                && part.len() <= 255
                && !part.ends_with([' ', '.'])
                && !matches!(
                    bare,
                    "con" | "prn" | "aux" | "nul" | "clock$" | "conin$" | "conout$"
                )
                && !(bare.len() == 4
                    && (bare.starts_with("com") || bare.starts_with("lpt"))
                    && bare.as_bytes()[3].is_ascii_digit())
                && s != ".git"
                && !s.starts_with("git~"),
            "Unsupported portable path"
        );
        ensure!(
            !matches!(
                s.as_str(),
                ".gitmodules"
                    | ".ssh"
                    | ".gnupg"
                    | ".aws"
                    | ".netrc"
                    | ".npmrc"
                    | ".pypirc"
                    | ".git-credentials"
                    | "id_ed25519"
                    | "id_rsa"
                    | "id_ecdsa"
                    | "id_dsa"
                    | "auth.json"
                    | "credentials.json"
                    | ".credentials.json"
                    | "settings.local.json"
                    | ".env"
            ) && !(s.starts_with(".env.")
                && !matches!(s.as_str(), ".env.example" | ".env.sample" | ".env.template"))
                && ![".pem", ".key", ".p12", ".pfx", ".kdbx"]
                    .iter()
                    .any(|suffix| s.ends_with(suffix)),
            "Private or unsupported file in checkpoint. Exclude it before synchronizing"
        );
    }
    Ok(())
}

struct Contents {
    expanded: u64,
    files: u32,
    blobs: BTreeMap<String, u64>,
}
impl Index {
    fn manifest(&self, tree: &str) -> Result<Contents> {
        let tree_bytes = output(
            self.cmd().args(["ls-tree", "-l", "-r", "-z", tree]),
            MANIFEST,
        )?;
        let mut contents = Contents {
            expanded: 0,
            files: 0,
            blobs: BTreeMap::new(),
        };
        let mut entries = BTreeMap::<String, &str>::new();
        for row in fields(&tree_bytes)? {
            let (meta, path) = row.split_once('\t').context("Malformed Git entry")?;
            let fields: Vec<_> = meta.split_whitespace().collect();
            ensure!(
                fields.len() == 4
                    && matches!(fields[0], "100644" | "100755")
                    && fields[1] == "blob"
                    && ade::oid(fields[2]),
                "Checkpoints require regular files. Symlinks and submodules are unsupported"
            );
            safe_path(path)?;
            // Colliding directories matter too, even if their children have different names.
            for end in path.match_indices('/').map(|(i, _)| i).chain([path.len()]) {
                let prefix = &path[..end];
                let old = entries.entry(prefix.to_lowercase()).or_insert(prefix);
                ensure!(*old == prefix, "Case collision in the portable checkout");
            }
            let size = fields[3].parse::<u64>()?;
            contents.expanded = contents
                .expanded
                .checked_add(size)
                .context("Invalid file size")?;
            contents.files += 1;
            ensure!(
                contents.expanded <= ade::MAX_EXPANDED && contents.files <= 100_000,
                "Project exceeds the portable checkout limit"
            );
            contents.blobs.insert(fields[2].into(), size);
        }
        Ok(contents)
    }
    fn scan(&self, blobs: &BTreeMap<String, u64>) -> Result<()> {
        static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?i)-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----|(?:sk-(?:proj-|ant-)?|gh[pousr]_|github_pat_|xox[baprs]-)[a-z0-9_-]{24,}|AKIA[0-9A-Z]{16}|https?://[^\s/@:]{1,64}:[^\s/@]{5,100}@|(?:password|api[_-]?key|client[_-]?secret|access[_-]?token)\s*["']?\s*[:=]\s*["'][\w/+.-]{16,}["']"#).unwrap()
        });
        let names = blobs.keys().map(|s| format!("{s}\n")).collect::<String>();
        let mut child = self
            .cmd()
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        let sender = thread::spawn(move || stdin.write_all(names.as_bytes()));
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let result = (|| -> Result<()> {
            let mut data = vec![0; 64 * 1024 + 512];
            for (hash, bytes) in blobs {
                let mut header = String::new();
                reader.read_line(&mut header)?;
                ensure!(
                    header == format!("{hash} blob {bytes}\n"),
                    "Incomplete file in checkpoint"
                );
                let mut left = *bytes;
                let mut kept = 0;
                while left > 0 {
                    let n = left.min(65536) as usize;
                    reader.read_exact(&mut data[kept..kept + n])?;
                    let total = kept + n;
                    ensure!(
                        !PRIVATE.is_match(&data[..total]),
                        "A likely credential was found. Remove it before synchronizing"
                    );
                    if left == *bytes {
                        ensure!(
                            !data[..total]
                                .starts_with(b"version https://git-lfs.github.com/spec/v1"),
                            "Git LFS pointers cannot be moved without their backing files"
                        );
                    }
                    kept = total.min(512);
                    data.copy_within(total - kept..total, 0);
                    left -= n as u64;
                }
                let mut sep = [0u8];
                reader.read_exact(&mut sep)?;
                ensure!(sep == *b"\n", "Malformed blob");
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        drop(reader);
        let status = child.wait()?;
        let sent = sender.join();
        result?;
        sent.map_err(|_| anyhow::anyhow!("Credential inspection interrupted"))??;
        ensure!(status.success(), "Git content inspection failed");
        Ok(())
    }
    fn verify(&self, cp: &Checkpoint) -> Result<()> {
        cp.validate()?;
        ensure!(
            self.tree(&cp.root)? == cp.base_tree && self.tree(&cp.tip)? == cp.tree,
            "Checkpoint content does not match its descriptor"
        );
        ensure!(
            line(self.cmd().args(["rev-list", "--max-parents=0", &cp.tip]))? == cp.root,
            "Invalid checkpoint ancestry"
        );
        ensure!(
            self.commit(&cp.base_tree, &[])? == cp.root,
            "Unknown base commit"
        );
        let rev = output(
            self.cmd()
                .args(["rev-list", "--parents", "--max-count=513", &cp.tip]),
            256 * 1024,
        )?;
        let mut trees = HashSet::new();
        let mut blobs = BTreeMap::new();
        let lines = std::str::from_utf8(&rev)?;
        ensure!(
            lines.lines().count() <= 512,
            "Checkpoint lineage is full. Capture a fresh source branch"
        );
        for row in lines.lines() {
            let ids: Vec<_> = row.split_whitespace().collect();
            ensure!(
                (1..=3).contains(&ids.len()) && ids.iter().all(|s| ade::oid(s)),
                "Unexpected Git ancestry"
            );
            let tree = self.tree(ids[0])?;
            ensure!(
                self.commit(&tree, &ids[1..])? == ids[0],
                "Only Arzion checkpoint history may be transferred"
            );
            if !trees.insert(tree.clone()) {
                continue;
            }
            let files = self.manifest(&tree)?;
            if tree == cp.tree {
                ensure!(
                    files.expanded == cp.expanded && files.files == cp.files,
                    "Checkpoint file counts changed"
                );
            }
            blobs.extend(files.blobs);
            ensure!(
                blobs.values().sum::<u64>() <= ade::MAX_EXPANDED,
                "Checkpoint history exceeds the content limit"
            );
        }
        self.scan(&blobs)
    }
    fn import(&self, file: &Path, cp: &Checkpoint) -> Result<()> {
        cp.validate()?;
        ensure!(
            fs::metadata(file)?.len() == cp.blob.bytes && transfer::digest(file)? == cp.blob.digest,
            "Invalid bundle checksum"
        );
        let head = line(self.cmd().args(["bundle", "list-heads"]).arg(file))?;
        ensure!(
            head == format!("{} refs/heads/point", cp.tip),
            "Unexpected bundle reference"
        );
        quiet(self.cmd().args(["bundle", "unbundle"]).arg(file))
            .context("Git rejected the checkpoint")?;
        self.verify(cp)
    }
    fn review(&self, j: &mut Journal, cp: &Checkpoint) -> Result<()> {
        let mut c = self.cmd();
        c.args([
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-renames",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &cp.root,
            &cp.tip,
            "--",
        ]);
        let mut child = c
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut data = vec![];
        child
            .stdout
            .take()
            .unwrap()
            .take(MAX_TEXT as u64 + 1)
            .read_to_end(&mut data)?;
        let truncated = data.len() > MAX_TEXT;
        if truncated {
            let _ = child.kill();
        }
        ensure!(
            child.wait()?.success() || truncated,
            "Checkpoint diff unavailable"
        );
        let paths = output(
            self.cmd().args([
                "diff",
                "--name-only",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "-z",
                &cp.root,
                &cp.tip,
                "--",
            ]),
            MANIFEST,
        )?;
        j.status.changes.files = fields(&paths)?.into_iter().map(str::to_owned).collect();
        j.status.changes.truncated = truncated;
        j.status.changes.sanitize();
        j.status.diff = clip(&redact(&String::from_utf8_lossy(&data)), MAX_TEXT);
        Ok(())
    }
}

pub(super) fn checkout(
    base_dir: &Path,
    record: &mut Record,
    offer: &Offer,
    job: &Path,
) -> Result<()> {
    let first = offer.checkpoints.first().context("Choose a checkpoint")?;
    let git = Index::new(&base_dir.join("repo.git"), &first.tip, None)?;
    for cp in &offer.checkpoints {
        git.import(&transfer::bundle(job, cp.blob.run), cp)?;
    }
    let w = offer
        .request
        .work
        .as_ref()
        .context("Missing workspace action")?;
    let name = w.branch.strip_prefix("arzion/").unwrap_or(&w.branch);
    record.branch = if name.is_empty() || w.op == Operation::Publish {
        format!("arzion/{}", offer.run)
    } else {
        format!("arzion/{name}")
    };
    record.base = first.root.clone();
    record.source = Some(first.clone());
    quiet(
        git.cmd()
            .args(["worktree", "add", "--quiet", "-b", &record.branch])
            .arg(&record.folder)
            .arg(&first.tip),
    )
    .context("Could not materialize the isolated branch")?;
    Ok(())
}

/// Find the nearest previously shared tree when a local branch has advanced.
/// Only verified synthetic commits can become parents of the new point.
fn shared_parent(index: &Index, root: &Path, from: &Checkpoint, head: &str) -> Result<String> {
    quiet(local(root).args(["merge-base", "--is-ancestor", &from.origin, head]))
        .context("This branch does not descend from the original revision")?;
    let history = output(
        index.cmd().args(["log", "--format=%T %H", &from.tip]),
        MANIFEST,
    )?;
    let mut known = BTreeMap::new();
    for row in std::str::from_utf8(&history)?.lines() {
        let (tree, commit) = row
            .split_once(' ')
            .context("Unreadable checkpoint history")?;
        ensure!(
            ade::oid(tree) && ade::oid(commit),
            "Invalid checkpoint history"
        );
        known.entry(tree).or_insert(commit);
    }
    let range = format!("{}..{head}", from.origin);
    let local_trees = output(
        local(root).args([
            "log",
            "--first-parent",
            "--max-count=512",
            "--format=%T",
            &range,
        ]),
        MANIFEST,
    )?;
    for tree in std::str::from_utf8(&local_trees)?.lines() {
        if let Some(parent) = known.get(tree) {
            return Ok((*parent).into());
        }
    }
    Ok(from.root.clone())
}
fn pack(
    j: &mut Journal,
    offer: &Offer,
    root: &Path,
    base: &str,
    parents: &[Checkpoint],
    group: Id,
    revision: Option<&str>,
) -> Result<Checkpoint> {
    owned_checkout(root)?;
    ensure!(!j.control()?.cancel, "Cancelled before capture");
    let index = Index::new(&j.folder.join("export.git"), base, Some(root))?;
    let base_tree = index.tree(base)?;
    index.manifest(&base_tree)?;
    let initial = index.commit(&base_tree, &[])?;
    let mut heads = vec![];
    for point in parents {
        ensure!(
            point.group == group && point.root == initial && point.base_tree == base_tree,
            "Cannot mix unrelated bases"
        );
        if !heads.contains(&point.tip.as_str()) {
            heads.push(point.tip.as_str());
        }
    }
    let common;
    if let Some(head) = revision
        && let [from] = offer.checkpoints.as_slice()
    {
        ensure!(
            from.group == group && from.root == initial && from.base_tree == base_tree,
            "The local repository has a different base"
        );
        index.import(&transfer::bundle(&j.folder, from.blob.run), from)?;
        common = shared_parent(&index, root, from, head)?;
        heads.push(common.as_str());
    }
    if heads.is_empty() {
        heads.push(initial.as_str());
    }
    let start = heads[0];
    let tree = if let Some(sha) = revision {
        index.tree(sha)?
    } else {
        index.stage(start)?
    };
    let tip = if heads.len() == 1 && index.tree(start)? == tree {
        start.to_owned()
    } else {
        index.commit(&tree, &heads)?
    };
    let files = index.manifest(&tree)?;
    let target = transfer::bundle(&j.folder, offer.run);
    quiet(index.cmd().args(["update-ref", "refs/heads/point", &tip]))?;
    quiet(
        index
            .cmd()
            .args(["bundle", "create"])
            .arg(&target)
            .arg("refs/heads/point"),
    )
    .context("Git could not create the checkpoint")?;
    let blob = Blob {
        run: offer.run,
        bytes: fs::metadata(&target)?.len(),
        digest: transfer::digest(&target)?,
    };
    let cp = Checkpoint {
        blob,
        group,
        root: initial,
        base_tree,
        tip,
        tree,
        origin: parents
            .first()
            .map_or_else(|| base.into(), |p| p.origin.clone()),
        expanded: files.expanded,
        files: files.files,
    };
    index.verify(&cp)?;
    index.review(j, &cp)?;
    Ok(cp)
}
fn submit(j: &mut Journal, point: Checkpoint) -> Result<()> {
    transfer::wait(j, &point.blob)?;
    j.status.checkpoint = Some(point);
    Ok(())
}
fn capture(j: &mut Journal, offer: &Offer, project: &Checkout, w: &Work) -> Result<()> {
    let root = &project.root;
    owned_checkout(root)?;
    let name = if w.branch.is_empty() {
        "HEAD".to_string()
    } else {
        format!("refs/heads/{}", w.branch)
    };
    ensure!(
        commit_oid(root, &name)? == w.expected,
        "The source moved. Refresh the branch list"
    );
    let base = offer
        .checkpoints
        .first()
        .map_or(w.expected.as_str(), |cp| cp.origin.as_str());
    let cp = pack(
        j,
        offer,
        root,
        base,
        &[],
        w.group,
        (!w.dirty).then_some(w.expected.as_str()),
    )?;
    ensure!(
        commit_oid(root, &name)? == w.expected,
        "Source branch changed during capture"
    );
    j.status.workspace = if w.branch.is_empty() {
        "HEAD".into()
    } else {
        w.branch.clone()
    };
    j.status.output = format!(
        "Captured {} files from {} at {}.",
        cp.files,
        j.status.workspace,
        &cp.tip[..12]
    );
    submit(j, cp)
}
pub(crate) fn export(j: &mut Journal, offer: &Offer, space: &Space) -> Result<()> {
    let Some(group) = space.checkout.sync_id else {
        return Ok(());
    };
    if offer.request.access == Access::Read || !space.record.worktree {
        return Ok(());
    }
    let mut parents = vec![];
    let home = space
        .record
        .folder
        .parent()
        .context("Missing workspace root")?;
    let latest = home.join("latest.json");
    if let Some(first) = &space.record.source {
        if offer.checkpoints.is_empty() {
            parents.push(if latest.try_exists()? {
                read(&latest)?
            } else {
                first.clone()
            });
        } else {
            parents.clone_from(&offer.checkpoints);
        }
    }
    ensure!(
        line(local(&space.record.folder).args(["branch", "--show-current"]))?
            == space.record.branch,
        "Workspace branch changed. Inspect the retained checkout"
    );
    let cp = pack(
        j,
        offer,
        &space.record.folder,
        &space.record.base,
        &parents,
        group,
        None,
    )?;
    if space.record.source.is_some() {
        // Keep a local ref so a native resume can build on this point after gc.
        let repo = home.join("repo.git");
        let index = Index {
            repo,
            checkout: None,
            alternates: None,
        };
        index.import(&transfer::bundle(&j.folder, offer.run), &cp)?;
        quiet(
            index
                .cmd()
                .args(["update-ref", "refs/arzion/latest", &cp.tip]),
        )?;
    }
    submit(j, cp.clone())?;
    if space.record.source.is_some() {
        write_json(&latest, &cp)?;
    }
    Ok(())
}
fn read_stage(dir: &Path, hash: Option<&String>, editable: &mut bool) -> Result<Option<String>> {
    let Some(hash) = hash else { return Ok(None) };
    let size = line(local(dir).args(["cat-file", "-s", hash]))?.parse::<u64>()?;
    if size <= ade::MAX_RESOLUTION as u64 {
        let bytes = output(
            local(dir).args(["cat-file", "blob", hash]),
            ade::MAX_RESOLUTION as u64,
        )?;
        if let Ok(text) = String::from_utf8(bytes)
            && !text.contains('\0')
            && redact(&text) == text
        {
            return Ok(Some(text));
        }
    }
    *editable = false;
    Ok(Some(format!(
        "Content withheld · {size} bytes · {}",
        &hash[..12]
    )))
}
fn resolve(j: &mut Journal, dir: &Path, path: &str, stages: &[Option<String>; 3]) -> Result<()> {
    safe_path(path)?;
    let mut editable = true;
    let base = read_stage(dir, stages[0].as_ref(), &mut editable)?;
    let left = read_stage(dir, stages[1].as_ref(), &mut editable)?;
    let right = read_stage(dir, stages[2].as_ref(), &mut editable)?;
    j.status.conflict = Some(Conflict {
        path: path.into(),
        left,
        right,
        base,
        editable,
    });
    j.ask(&format!("Resolve the merge conflict in {path}"), false)?;
    let answer = loop {
        let control = j.control()?;
        ensure!(!control.cancel, "Merge cancelled");
        if let Some(value) = j.answer(&control)? {
            break value;
        }
        thread::sleep(Duration::from_millis(100));
    };
    let file = dir.join(path);
    let mut parent = dir.to_owned();
    for part in path.split('/') {
        parent.push(part);
        ensure!(!parent.is_symlink(), "Conflict path was replaced");
    }
    if let Some(text) = answer.strip_prefix("manual\n") {
        ensure!(
            editable && text.len() <= ade::MAX_RESOLUTION && !text.contains('\0'),
            "Manual resolution unavailable"
        );
        fs::write(&file, text)?;
    } else {
        ensure!(
            matches!(answer.as_str(), "left" | "right"),
            "Choose a side or enter resolved text"
        );
        let i = if answer == "left" { 1 } else { 2 };
        if stages[i].is_some() {
            quiet(local(dir).args([
                "checkout",
                if i == 1 { "--ours" } else { "--theirs" },
                "--",
                path,
            ]))?;
        } else {
            quiet(local(dir).args(["rm", "-f", "--", path]))?;
            return Ok(());
        }
    }
    quiet(local(dir).args(["add", "-f", "--", path]))
}
fn merge(j: &mut Journal, offer: &Offer, space: &Space) -> Result<()> {
    let dir = &space.record.folder;
    let theirs = &offer.checkpoints[1].tip;
    let status = local(dir)
        .args([
            "merge",
            "--no-edit",
            "--no-ff",
            "--no-commit",
            "--no-gpg-sign",
            theirs,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        let buf = output(local(dir).args(["ls-files", "--unmerged", "-z"]), MANIFEST)?;
        let mut paths = BTreeMap::<String, [Option<String>; 3]>::new();
        for s in fields(&buf)? {
            let (meta, path) = s.split_once('\t').context("Missing conflict path")?;
            let fields = meta.split_whitespace().collect::<Vec<_>>();
            ensure!(
                fields.len() == 3 && ade::oid(fields[1]),
                "Invalid Git stage"
            );
            let stage = fields[2].parse::<usize>()?;
            ensure!((1..=3).contains(&stage), "Invalid merge stage");
            paths.entry(path.into()).or_default()[stage - 1] = Some(fields[1].into());
        }
        ensure!(
            !paths.is_empty(),
            "Unable to merge the supplied checkpoints"
        );
        j.status.changes.conflicts = paths.keys().cloned().collect();
        j.status.changes.sanitize();
        for (path, stages) in paths {
            resolve(j, dir, &path, &stages)?;
            j.status.changes.conflicts.retain(|s| s != &path);
        }
    }
    ensure!(
        output(local(dir).args(["ls-files", "--unmerged", "-z"]), MANIFEST)?.is_empty(),
        "Unresolved merge paths remain"
    );
    if commit_oid(dir, "MERGE_HEAD").is_ok() {
        quiet(local(dir).args([
            "commit",
            "--no-gpg-sign",
            "--no-verify",
            "--quiet",
            "-m",
            "Merge reviewed Arzion checkpoints",
        ]))?;
    }
    j.status.output = "Merged both checkpoints on the isolated branch.".into();
    Ok(())
}

fn available(root: &Path, name: &str, expected: &str) -> Result<()> {
    let reference = format!("refs/heads/arzion/{name}");
    let status = line(local(root).args([
        "for-each-ref",
        "--format=%(refname)%09%(objectname)%09%(worktreepath)",
        &reference,
    ]))?;
    let current = status.lines().find_map(|s| {
        let (branch, fields) = s.split_once('\t')?;
        (branch == reference).then_some(fields)
    });
    if expected.is_empty() {
        ensure!(current.is_none(), "That branch already exists");
    } else {
        ensure!(
            current.is_some_and(|v| v.trim_end() == expected),
            "Branch moved or is checked out. Refresh the branch list"
        );
    }
    // Include unborn refs and linked worktrees as checked out.
    let listed = output(
        local(root).args(["worktree", "list", "--porcelain", "-z"]),
        MANIFEST,
    )?;
    ensure!(
        !fields(&listed)?.contains(&format!("branch {reference}").as_str()),
        "A worktree is using that branch"
    );
    Ok(())
}
fn publish(j: &mut Journal, w: &Work, project: &Checkout, cp: &Checkpoint) -> Result<()> {
    let root = &project.root;
    owned_checkout(root)?;
    let origin =
        line(local(root).args(["rev-parse", "--verify", &format!("{}^{{tree}}", cp.origin)]))
            .context("Original revision unavailable on this machine")?;
    ensure!(
        origin == cp.base_tree,
        "This checkout has a different source tree"
    );
    available(root, &w.branch, &w.expected)?;
    let private = j.folder.join("publish.git");
    let index = Index::new(&private, &cp.tip, None)?;
    let path = transfer::bundle(&j.folder, cp.blob.run);
    index.import(&path, cp)?;
    index.review(j, cp)?;
    let branch = format!("refs/heads/arzion/{}", w.branch);
    let parent = if w.expected.is_empty() {
        &cp.origin
    } else {
        &w.expected
    };
    if !w.expected.is_empty() {
        let old_tree =
            line(local(root).args(["rev-parse", "--verify", &format!("{parent}^{{tree}}")]))?;
        let lineage = output(index.cmd().args(["log", "--format=%T", &cp.tip]), MANIFEST)?;
        ensure!(
            std::str::from_utf8(&lineage)?
                .lines()
                .any(|tree| tree == old_tree),
            "The destination has separate edits. Choose Bring in branch changes, then merge before applying"
        );
    }
    // Repack only reachable, verified objects before importing into a real checkout.
    quiet(
        index
            .cmd()
            .args(["update-ref", "refs/heads/point", &cp.tip]),
    )?;
    let clean = j.folder.join("reviewed.bundle");
    quiet(
        index
            .cmd()
            .args(["bundle", "create"])
            .arg(&clean)
            .arg("refs/heads/point"),
    )?;
    ensure!(!j.control()?.cancel, "Cancelled before publication");
    quiet(local(root).args(["bundle", "unbundle"]).arg(&clean))?;
    let sha = line(
        local(root)
            .env_remove("GIT_AUTHOR_DATE")
            .env_remove("GIT_COMMITTER_DATE")
            .args([
                "commit-tree",
                &cp.tree,
                "-p",
                parent,
                "-m",
                &format!("Apply Arzion checkpoint {}", cp.blob.run),
            ]),
    )?;
    ensure!(ade::oid(&sha), "Failed to write commit");
    available(root, &w.branch, &w.expected)?;
    ensure!(!j.control()?.cancel, "Cancelled before reference update");
    quiet(local(root).args(["update-ref", "--no-deref", &branch, &sha, &w.expected]))
        .context("Branch moved. No reference changed")?;
    j.status.workspace = format!("arzion/{}", w.branch);
    j.status.output = format!(
        "{} now points to {sha}. The active checkout is unchanged.",
        j.status.workspace
    );
    Ok(())
}
fn rename(j: &mut Journal, w: &Work, project: &Checkout) -> Result<()> {
    let dir = &project.root;
    owned_checkout(dir)?;
    available(dir, &w.previous, &w.expected)?;
    available(dir, &w.branch, "")?;
    ensure!(!j.control()?.cancel, "Cancelled before branch rename");
    let transaction = format!(
        "start\ncreate refs/heads/arzion/{} {}\ndelete refs/heads/arzion/{} {}\nprepare\ncommit\n",
        w.branch, w.expected, w.previous, w.expected
    );
    feed(
        local(dir).args(["update-ref", "--no-deref", "--stdin"]),
        transaction.as_bytes(),
    )?;
    j.status.workspace = format!("arzion/{}", w.branch);
    j.status.output = format!("Renamed arzion/{} to {}.", w.previous, j.status.workspace);
    Ok(())
}
fn t3_command(j: &Journal, program: &Path, args: &[&str]) -> Result<bool> {
    ensure!(!j.control()?.cancel, "Cancelled before T3 Code request");
    let mut child = command(program)
        .current_dir(&j.folder)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        if start.elapsed() > Duration::from_secs(60) || j.control()?.cancel {
            let _ = child.kill();
            let _ = child.wait();
            bail!("T3 Code request interrupted. Check local projects before retrying")
        }
        thread::sleep(Duration::from_millis(100));
    }
}
fn open_t3(j: &mut Journal, space: &Space, offer: &Offer) -> Result<()> {
    let program = space
        .checkout
        .t3_cli
        .as_ref()
        .context("T3 Code is not configured here")?;
    ensure!(
        program.is_absolute() && program.is_file(),
        "T3 Code executable missing"
    );
    let name = format!(
        "Arzion · {} · {}",
        offer.request.project,
        &offer.run.to_string()[..8]
    );
    let path = path_string(&space.record.folder)?;
    ensure!(
        t3_command(j, program, &["project", "add", &path, "--title", &name])?,
        "T3 Code could not register this workspace"
    );
    let launched = t3_command(j, program, &["app", &path])?;
    let status = if launched {
        "Opened in the running desktop app."
    } else {
        "Open the registered project in the local desktop app."
    };
    j.status.output = format!(
        "{name} is registered on this computer. {status} Capture saved edits in Deck when ready."
    );
    Ok(())
}
pub(crate) fn run(j: &mut Journal, dir: &Path, c: &Config, offer: &Offer) -> Result<Phase> {
    let w = offer
        .request
        .work
        .as_ref()
        .context("Missing workspace job")?;
    let p = c
        .projects
        .get(&offer.request.project)
        .context("Unknown project")?;
    j.phase(Phase::Running)?;
    j.log(w.op.label());
    match w.op {
        Operation::Capture => capture(j, offer, p, w)?,
        Operation::Compare => {
            let [before, after] = offer.checkpoints.as_slice() else {
                bail!("Select two checkpoints")
            };
            let index = Index::new(&j.folder.join("compare.git"), &before.tip, None)?;
            for cp in &offer.checkpoints {
                index.import(&transfer::bundle(&j.folder, cp.blob.run), cp)?;
            }
            index.review(
                j,
                &Checkpoint {
                    root: before.tip.clone(),
                    ..after.clone()
                },
            )?;
            j.status.output = format!(
                "Compared {} to {}. {} changed files.",
                &before.tip[..10],
                &after.tip[..10],
                j.status.changes.files.len()
            );
        }
        Operation::Publish => publish(j, w, p, &offer.checkpoints[0])?,
        Operation::Rename => rename(j, w, p)?,
        Operation::Agent => bail!("Agent execution requires the provider supervisor"),
        _ => {
            let space = Space::prepare(dir, c, offer)?;
            j.status.workspace = space.record.branch.clone();
            j.save()?;
            if j.control()?.cancel {
                return Ok(Phase::Cancelled);
            }
            match w.op {
                Operation::Merge => merge(j, offer, &space)?,
                Operation::OpenT3 => {
                    // Capture the baseline before handing control to the editor.
                    export(j, offer, &space)?;
                    open_t3(j, &space, offer)?;
                    return Ok(Phase::Completed);
                }
                Operation::Refresh => j.status.output = "Captured saved workspace files.".into(),
                _ => {
                    j.status.output = format!(
                        "Created and retained {} on this worker.",
                        space.record.branch
                    )
                }
            }
            export(j, offer, &space)?;
        }
    }
    Ok(Phase::Completed)
}
