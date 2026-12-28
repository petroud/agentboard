//! Where Agent Board keeps its files, and which board this machine uses.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// The default port of the web UI and the API. On a phone keypad, 2627 is the start of the word "board".
pub const DEFAULT_PORT: u16 = 2627;

/// The folder for the board and the settings of this machine: `AGENTBOARD_HOME`, or else `~/.agentboard`.
pub fn home() -> PathBuf {
    match std::env::var_os("AGENTBOARD_HOME") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".agentboard"),
    }
}

/// `config.json`: who uses this machine, and which board. Without a `hub`, it is the local board in [`home`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<Hub>,
}

/// The hub that this machine joined, with a key for the person and one for their agents. `human_token` is
/// empty if the machine has only an agent's key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hub {
    pub url: String,
    pub human_token: String,
    pub agent_token: String,
}

impl Config {
    /// Read `config.json`. If the file is missing, this returns the defaults, because nobody set up this
    /// machine yet. A broken file is an error.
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

/// Write a file that only its owner can read. This writes a temporary file first and then renames it. So a
/// reader gets the old text or the new one, and never a part of it.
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

/// The login name as a valid handle. It names the person on a local board. `AGENTBOARD_PERSON` overrides it.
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

/// The repo that a folder belongs to, as (name, web address). The name comes from the remote `origin`, so
/// every clone and worktree has the same name on the board.
pub fn repo_at(dir: &Path) -> Option<(String, Option<String>)> {
    if let Some(remote) = git(dir, &["config", "--get", "remote.origin.url"]) {
        let name = remote.trim_end_matches('/').trim_end_matches(".git").rsplit(['/', ':', '\\']).next()?.to_string();
        if let Ok(name) = crate::core::text::repo(&name) {
            return Some((name, crate::core::web_url(&remote)));
        }
    }
    // Without a remote, use the name of the folder of the main checkout. This also works from one of its
    // worktrees.
    let common = git(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let root = Path::new(&common).parent()?;
    Some((crate::core::text::repo(&root.file_name()?.to_string_lossy()).ok()?, None))
}
