use crate::model::*;
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::Path,
    sync::LazyLock,
};

pub fn https_origin(url: &str) -> bool {
    let Some(host) = url.strip_prefix("https://") else {
        return false;
    };
    let (name, port) = host.split_once(':').unwrap_or((host, "443"));
    name.len() <= 253
        && name.split('.').all(|s| {
            !s.is_empty()
                && s.len() <= 63
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && port.parse::<u16>().is_ok_and(|p| p > 0)
}
pub fn token() -> String {
    format!("{}{}", Id::new_v4().simple(), Id::new_v4().simple())
}
pub fn digest(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}
pub fn private_dir(path: &Path) -> Result<()> {
    let mut dirs = fs::DirBuilder::new();
    dirs.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dirs.mode(0o700);
    }
    dirs.create(path)?;
    Ok(())
}
pub fn create_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("{}.partial", Id::new_v4()));
    let result = (|| -> Result<()> {
        let mut f = create_file(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    atomic(path, &serde_json::to_vec_pretty(value)?)
}
pub fn clip(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    format!("{}…", &s[..s.floor_char_boundary(n.saturating_sub(3))])
}
pub fn redact(s: &str) -> String {
    static SECRETS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:\b(?:bearer|basic)\s+[a-z0-9+._~=-]+|(?:sk-|gh[pousr]_|github_pat_|xox[baprs]-|AKIA)[a-z0-9_./+-]{10,}|[a-z0-9._-]*(?:token|password|passwd|api[_-]?key|authorization|secret|cookie|credential|private[_-]?key)["']?\s*[:=]\s*["']?(?:(?:bearer|basic)\s+)?[^"'\s,;]+|(?:https?://)[^/\s@]+:[^/\s@]+@|\beyJ[\w-]+\.[\w-]+\.[\w-]+|\b[0-9a-f]{64}\b)"#).unwrap()
    });
    if s.contains("PRIVATE KEY-----") {
        return "[private key omitted]".into();
    }
    let text = SECRETS.replace_all(s, "[redacted]");
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Operator,
    Worker,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    pub role: Role,
    pub hash: String,
}
pub type Keys = BTreeMap<String, Device>;
pub fn validate_keys(keys: &Keys) -> Result<()> {
    ensure!(
        keys.get("admin").is_some_and(|d| d.role == Role::Admin),
        "Missing admin"
    );
    let mut unique = std::collections::HashSet::new();
    for (name, d) in keys {
        ensure!(
            label(name) && d.hash.len() == 64 && unique.insert(&d.hash),
            "Invalid or duplicate device identity"
        );
    }
    Ok(())
}
pub fn keys(dir: &Path) -> Result<Keys> {
    let map = if let Ok(raw) = setting("HOSTS") {
        let entries: BTreeMap<String, String> =
            serde_json::from_str(&raw).map_err(|_| anyhow::anyhow!("Invalid ARZION_HOSTS"))?;
        let mut out = Keys::new();
        for (name, key) in entries {
            ensure!(key.len() >= 32, "Use a distinct random key for each device");
            let role = if name == "admin" {
                Role::Admin
            } else {
                Role::Worker
            };
            out.insert(
                name,
                Device {
                    role,
                    hash: digest(&key),
                },
            );
        }
        out
    } else {
        serde_json::from_slice(
            &fs::read(dir.join("devices.json"))
                .context("Run arzion init in the coordinator directory")?,
        )?
    };
    validate_keys(&map)?;
    Ok(map)
}
pub fn enroll(dir: &Path, name: &str, role: Role) -> Result<()> {
    ensure!(
        setting("HOSTS").ok().is_none(),
        "Use either file identities or ARZION_HOSTS"
    );
    ensure!(
        label(name) && (name == "admin") == (role == Role::Admin),
        "Invalid device name"
    );
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("devices.lock"))?;
    lock.try_lock()
        .context("Another enrollment is in progress")?;
    let mut map = if role == Role::Admin {
        ensure!(
            !dir.join("devices.json").try_exists()?,
            "Already initialized"
        );
        Keys::new()
    } else {
        keys(dir)?
    };
    ensure!(!map.contains_key(name), "Name already enrolled");
    let key = token();
    let path = dir.join(format!("{name}.key"));
    let mut f =
        create_file(&path).context("Choose a new name or move the previous key file first")?;
    f.write_all(key.as_bytes())?;
    f.sync_all()?;
    map.insert(
        name.into(),
        Device {
            role,
            hash: digest(&key),
        },
    );
    write_json(&dir.join("devices.json"), &map)?;
    println!("Created {}. Keep this file private.", path.display());
    Ok(())
}
pub fn revoke(dir: &Path, name: &str) -> Result<()> {
    ensure!(
        setting("HOSTS").ok().is_none(),
        "Edit the environment identity list and restart"
    );
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("devices.lock"))?;
    lock.try_lock()?;
    let mut map = keys(dir)?;
    if !label(name) || name == "admin" || map.remove(name).is_none() {
        bail!("Choose an enrolled non-admin identity")
    }
    write_json(&dir.join("devices.json"), &map)
}
pub fn read_token(file: &str) -> Result<String> {
    let key = match setting("KEY") {
        Ok(v) => v,
        Err(_) => fs::read_to_string(file).with_context(|| format!("Missing key file {file}"))?,
    };
    let key = key.trim();
    ensure!(key.len() >= 32, "Device key is too short");
    Ok(key.into())
}
/// Prefer the new names, while keeping existing working deployments intact.
pub fn setting(key: &str) -> Result<String, std::env::VarError> {
    match std::env::var(format!("ARZION_{key}")) {
        Err(std::env::VarError::NotPresent) => std::env::var(format!("RELAY_{key}")),
        other => other,
    }
}
pub fn private_setting(key: &str) -> bool {
    let name = key.to_ascii_uppercase();
    name.starts_with("ARZION_") || name.starts_with("RELAY_")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remove_secrets() {
        for s in [
            "Authorization: Bearer abcde12345",
            "TOKEN=abcde12345",
            r#"{"api_key":"abcde12345"}"#,
            "https://user:abcde12345@server/repo",
        ] {
            assert!(!redact(s).contains("abcde12345"));
        }
    }
}
