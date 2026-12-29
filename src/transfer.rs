//! Checkpoint bytes never enter a poll, task record or event. A run owns one publication.
use crate::{
    ade::{Blob, CHUNK, Transfer},
    model::*,
    security::{self, create_file, private_dir, write_json},
    worker::{Journal, read},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

pub fn digest(file: &Path) -> Result<String> {
    let mut reader = File::open(file)?;
    let mut h = Sha256::new();
    std::io::copy(&mut reader, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn check(file: &Path, b: &Blob) -> Result<()> {
    ensure!(
        fs::metadata(file)?.len() == b.bytes && digest(file)? == b.digest,
        "Checkpoint integrity check failed"
    );
    Ok(())
}
fn root(dir: &Path, run: Id) -> PathBuf {
    dir.join("checkpoints").join(run.to_string())
}
fn size(file: &Path) -> Result<u64> {
    if file.try_exists()? {
        Ok(fs::metadata(file)?.len())
    } else {
        Ok(0)
    }
}
pub fn verified(dir: &Path, b: &Blob) -> Result<()> {
    b.validate()?;
    let p = root(dir, b.run);
    ensure!(
        read::<Blob>(&p.join("receipt.json"))? == *b && size(&p.join("git.bundle"))? == b.bytes,
        "Checkpoint not finalized"
    );
    Ok(())
}
fn part_len(b: &Blob, offset: u64) -> Result<usize> {
    ensure!(
        offset < b.bytes && offset.is_multiple_of(CHUNK),
        "Invalid transfer offset"
    );
    Ok((b.bytes - offset).min(CHUNK) as usize)
}
fn slice(file: &Path, b: &Blob, offset: u64) -> Result<Vec<u8>> {
    let mut f = File::open(file)?;
    let mut buf = vec![0u8; part_len(b, offset)?];
    f.seek(SeekFrom::Start(offset))?;
    f.read_exact(&mut buf)?;
    Ok(buf)
}
pub fn get(dir: &Path, b: &Blob, offset: u64) -> Result<Vec<u8>> {
    verified(dir, b)?;
    slice(&root(dir, b.run).join("git.bundle"), b, offset)
}
fn append(part: &Path, b: &Blob, offset: u64, data: &[u8]) -> Result<u64> {
    ensure!(part_len(b, offset)? == data.len(), "Invalid chunk length");
    let cursor = size(part)?;
    if cursor >= offset + data.len() as u64 {
        ensure!(
            slice(part, b, offset)? == data,
            "Chunk conflicts with a previous write"
        );
        return Ok(cursor);
    }
    ensure!(
        cursor >= offset && cursor <= b.bytes,
        "Missing previous chunk or invalid offset"
    );
    let mut f = if part.try_exists()? {
        File::options().write(true).open(part)?
    } else {
        create_file(part)?
    };
    f.seek(SeekFrom::Start(offset))?;
    f.write_all(data)?;
    f.sync_data()?;
    Ok(offset + data.len() as u64)
}
/// Probe with an empty body. A repeated chunk must match its original bytes.
pub fn put(dir: &Path, b: &Blob, offset: u64, bytes: &[u8]) -> Result<u64> {
    b.validate()?;
    let p = root(dir, b.run);
    private_dir(&p)?;
    let lease = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p.join("upload.lock"))?;
    lease.try_lock().context("Concurrent upload")?;
    let meta = p.join("descriptor.json");
    if meta.try_exists()? {
        ensure!(
            read::<Blob>(&meta)? == *b,
            "This run already has a different checkpoint"
        )
    } else {
        write_json(&meta, b)?;
    }
    let ready = p.join("git.bundle");
    let receipt = p.join("receipt.json");
    if ready.try_exists()? {
        if !receipt.try_exists()? {
            check(&ready, b)?;
            write_json(&receipt, b)?;
        }
        verified(dir, b)?;
        ensure!(
            bytes.is_empty() || get(dir, b, offset)? == bytes,
            "Conflicting retransmission"
        );
        return Ok(b.bytes);
    }
    let part = p.join("incoming.part");
    let n = if bytes.is_empty() {
        size(&part)?
    } else {
        append(&part, b, offset, bytes)?
    };
    if n == b.bytes {
        if let Err(e) = check(&part, b) {
            // Only the unverified staging file can be reset.
            fs::remove_file(&part)?;
            return Err(e);
        }
        fs::rename(&part, &ready)?;
        write_json(&receipt, b)?;
    }
    Ok(if n == b.bytes { n } else { n / CHUNK * CHUNK })
}
pub fn bundle(folder: &Path, source: Id) -> PathBuf {
    folder.join(format!("{source}.bundle"))
}
fn progress_path(dir: &Path, id: Id) -> PathBuf {
    dir.join(format!("transfer-{id}.json"))
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    done: u64,
    error: String,
}
/// A previous publication from this very worker can be read locally. This
/// never uses an arbitrary path from the network, and a changed file falls
/// back to the authoritative copy on Core.
pub fn receive(j: &mut Journal, b: &Blob) -> Result<()> {
    b.validate()?;
    let attempts = j.folder.parent().context("Missing attempts folder")?;
    let cached = bundle(&attempts.join(b.run.to_string()), b.run);
    let path = bundle(&j.folder, b.run);
    if !cached.is_symlink()
        && check(&cached, b).is_ok()
        && fs::copy(&cached, &path).is_ok()
        && check(&path, b).is_ok()
    {
        j.log("Reused verified checkpoint on this worker");
        return Ok(());
    }
    if path.is_file() {
        fs::remove_file(path)?;
    }
    wait(j, b)
}
pub fn wait(j: &mut Journal, b: &Blob) -> Result<()> {
    b.validate()?;
    let receipt = progress_path(&j.folder, b.run);
    j.log(&format!(
        "{} checkpoint · {} bytes",
        if j.folder.ends_with(b.run.to_string()) {
            "Sending"
        } else {
            "Receiving"
        },
        b.bytes
    ));
    j.status.transfer = Some(Transfer {
        blob: b.clone(),
        done: 0,
    });
    j.phase(Phase::Running)?;
    let mut last = Instant::now();
    let mut reported = 0;
    loop {
        ensure!(!j.control()?.cancel, "Transfer cancelled");
        if receipt.try_exists()? {
            let value: State = read(&receipt)?;
            if !value.error.is_empty() {
                bail!("{}", value.error)
            }
            if value.done == b.bytes {
                break;
            }
            if value.done != reported {
                reported = value.done;
                last = Instant::now();
                j.status.transfer.as_mut().unwrap().done = reported;
                j.save()?;
            }
        }
        ensure!(
            last.elapsed() < Duration::from_secs(900),
            "Transfer stalled. Workspace retained."
        );
        thread::sleep(Duration::from_millis(120));
    }
    j.status.transfer = None;
    j.log("Checkpoint checksum verified");
    j.save()
}
pub fn pending(folder: &Path, b: &Blob) -> bool {
    !read::<State>(&progress_path(folder, b.run))
        .is_ok_and(|s| s.done == b.bytes || !s.error.is_empty())
}
pub struct Pipe {
    pub base: String,
    pub key: String,
    pub agent: ureq::Agent,
    pub folder: PathBuf,
    pub run: Id,
    pub blob: Blob,
}
impl Pipe {
    pub fn run(self) {
        let mut wait = 1;
        loop {
            match self.exchange() {
                Ok(()) => break,
                Err(e) => {
                    let transient=e.downcast_ref::<ureq::Error>().is_some_and(|err|!matches!(err,ureq::Error::StatusCode(code) if *code>=400 && *code<500));
                    if transient && self.active() {
                        thread::sleep(Duration::from_secs(wait));
                        wait = (wait * 2).min(8);
                        continue;
                    }
                    let reason = if e.downcast_ref::<ureq::Error>().is_some() {
                        "Core refused the checkpoint transfer".into()
                    } else {
                        security::clip(&security::redact(&e.to_string()), 360)
                    };
                    let _ = write_json(
                        &progress_path(&self.folder, self.blob.run),
                        &State {
                            done: 0,
                            error: reason,
                        },
                    );
                    break;
                }
            }
        }
    }
    fn active(&self) -> bool {
        read::<Control>(&self.folder.join("control.json")).is_ok_and(|c| !c.cancel && !c.release)
            && read::<Progress>(&self.folder.join("status.json"))
                .is_ok_and(|p| p.transfer.is_some_and(|x| x.blob == self.blob))
    }
    fn exchange(&self) -> Result<()> {
        let b = &self.blob;
        b.validate()?;
        let send = self.run == b.run;
        let dest = bundle(&self.folder, b.run);
        let part = dest.with_extension("part");
        let status = progress_path(&self.folder, b.run);
        let auth = format!("Bearer {}", self.key);
        let put = |offset: u64, v: &[u8]| -> Result<u64> {
            Ok(self
                .agent
                .post(format!("{}/v1/upload/{}/{}", self.base, self.run, offset))
                .header("authorization", &auth)
                .header("x-arzion-size", b.bytes.to_string())
                .header("x-arzion-digest", &b.digest)
                .send(v)?
                .body_mut()
                .with_config()
                .limit(512)
                .read_json()?)
        };
        let mut cursor = if send {
            check(&dest, b)?;
            put(0, &[])?
        } else if dest.try_exists()? {
            check(&dest, b)?;
            b.bytes
        } else {
            let n = size(&part)?;
            if n == b.bytes { n } else { n / CHUNK * CHUNK }
        };
        ensure!(cursor <= b.bytes, "Transfer cursor exceeded file size");
        while cursor < b.bytes {
            ensure!(self.active(), "Transfer cancelled");
            let next = if send {
                put(cursor, &slice(&dest, b, cursor)?)?
            } else {
                let buf = self
                    .agent
                    .get(format!(
                        "{}/v1/download/{}/{}/{}",
                        self.base, self.run, b.run, cursor
                    ))
                    .header("authorization", &auth)
                    .call()?
                    .body_mut()
                    .with_config()
                    .limit(CHUNK + 1)
                    .read_to_vec()?;
                append(&part, b, cursor, &buf)?
            };
            ensure!(
                next > cursor && next <= b.bytes,
                "Checkpoint transfer stopped advancing"
            );
            cursor = next;
            if cursor < b.bytes {
                write_json(
                    &status,
                    &State {
                        done: cursor,
                        error: String::new(),
                    },
                )?;
            }
        }
        if !send && !dest.try_exists()? {
            check(&part, b)?;
            fs::rename(part, &dest)?;
        }
        write_json(
            &status,
            &State {
                done: b.bytes,
                error: String::new(),
            },
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_replay_and_integrity() -> Result<()> {
        let d = tempfile::tempdir()?;
        let path = d.path();
        let data = vec![3; CHUNK as usize + 11];
        let b = Blob {
            run: Id::new_v4(),
            digest: format!("{:x}", Sha256::digest(&data)),
            bytes: data.len() as u64,
        };
        let (one, two) = data.split_at(CHUNK as usize);
        assert!(put(path, &b, CHUNK, two).is_err());
        assert_eq!(put(path, &b, 0, one)?, CHUNK);
        assert!(get(path, &b, 0).is_err());
        assert!(put(path, &b, 0, &vec![4; one.len()]).is_err());
        assert_eq!(put(path, &b, 0, &[])?, CHUNK);
        assert_eq!(put(path, &b, 0, one)?, CHUNK);
        assert!(put(path, &b, CHUNK, &[2; 11]).is_err());
        assert_eq!(put(path, &b, 0, &[])?, 0);
        put(path, &b, 0, one)?;
        assert_eq!(put(path, &b, CHUNK, two)?, b.bytes);
        assert_eq!(get(path, &b, CHUNK)?, two);
        fs::remove_file(root(path, b.run).join("receipt.json"))?;
        assert_eq!(put(path, &b, CHUNK, two)?, b.bytes);
        assert_eq!(get(path, &b, 0)?, one);
        let mut changed = b.clone();
        changed.digest = "a".repeat(64);
        assert!(put(path, &changed, 0, one).is_err());
        assert!(get(path, &changed, 0).is_err());
        Ok(())
    }
}
