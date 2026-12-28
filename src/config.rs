//! Where things live and which board this machine uses.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 2627; // "boar(d)" on a phone keypad

/// `AGENTBOARD_HOME`, else `~/.agentboard`.
pub fn home() -> PathBuf {
    match std::env::var_os("AGENTBOARD_HOME") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".agentboard"),
    }
}

/// `config.json`: which board to use. With no hub it is the local one, in [`home`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<Hub>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hub {
    pub url: String,
    pub human_token: String,
    pub agent_token: String,
}

impl Config {
    pub fn load() -> Result<Config> {
        let path = home().join("config.json");
        match std::fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str(&s).with_context(|| format!("{} is not valid", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("can't read {}", path.display())),
        }
    }
    pub fn save(&self) -> Result<()> {
        write_private(&home().join("config.json"), &serde_json::to_string_pretty(self)?)
    }
}

/// Write a file only its owner can read, all or nothing.
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    let dir = path.parent().context("no folder")?;
    if !dir.exists() {
        std::fs::create_dir_all(dir)?;
        crate::core::restrict(dir, 0o700);
    }
    let tmp = dir.join(format!(".{}.{}", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// The login name, as a handle.
pub fn os_person() -> String {
    let raw = ["AGENTBOARD_PERSON", "USER", "LOGNAME", "USERNAME"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .unwrap_or_default()
        .to_lowercase();
    let id: String =
        raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    let id: String = id.trim_matches(['-', '_']).chars().take(32).collect();
    if id.is_empty() { "me".into() } else { id }
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// The repo a folder belongs to: (name, web address). Named after its `origin`, so every
/// clone and worktree of it has the same name on the board.
pub fn repo_at(dir: &Path) -> Option<(String, Option<String>)> {
    if let Some(remote) = git(dir, &["config", "--get", "remote.origin.url"]) {
        let name = remote.trim_end_matches('/').trim_end_matches(".git").rsplit(['/', ':', '\\']).next()?.to_string();
        if let Ok(name) = crate::core::text::repo(&name) {
            return Some((name, crate::core::web_url(&remote)));
        }
    }
    // No remote: the main checkout's folder, also from one of its worktrees.
    let common = git(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let root = Path::new(&common).parent()?;
    Some((crate::core::text::repo(&root.file_name()?.to_string_lossy()).ok()?, None))
}
