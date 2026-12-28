//! The coding agents Agent Board knows: how to add its hooks and skill to each one's own config,
//! and how to translate between their hook formats and `crate::hook`.
//!
//! What an agent does and doesn't support is in docs/agents.md.

mod antigravity;
mod claude;
mod codex;
mod files;
mod groups;
mod json;
mod opencode;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use serde::Serialize;
use serde_json::Value;

use crate::hook::{Call, Event};
use files::Plan;

/// The reference that agents load when they need more than the briefing.
const SKILL: &str = include_str!("../../skills/agentboard/SKILL.md");
/// What `agentboard hook` prints and its exit code.
#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

impl Reply {
    fn json(v: Value) -> Reply {
        Reply { stdout: format!("{v}\n"), ..Reply::default() }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Detected {
    pub id: &'static str,
    pub name: &'static str,
    pub found: bool,
    /// What gave it away, or an empty string.
    pub how: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Change {
    pub path: PathBuf,
    /// created, updated, unchanged, backup, removed, or kept (someone else's file)
    pub what: &'static str,
    pub note: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Status {
    pub installed: bool,
    /// `install` would change something.
    pub outdated: bool,
    pub problems: Vec<String>,
}

/// Where everything goes. The folders are each agent's own, wherever its variables put them.
pub struct Options {
    pub binary: PathBuf,
    pub dry_run: bool,
    home: PathBuf,
    claude: PathBuf,
    codex: PathBuf,
    opencode: PathBuf,
}

impl Options {
    /// `binary`: the program that hooks call. It should stay where it is across updates.
    pub fn new(binary: PathBuf, dry_run: bool) -> Self {
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let mut o = Options::at(&std::env::home_dir().unwrap_or_else(|| PathBuf::from(".")), binary, dry_run);
        o.claude = var("CLAUDE_CONFIG_DIR").unwrap_or(o.claude);
        o.codex = var("CODEX_HOME").unwrap_or(o.codex);
        o.opencode = var("XDG_CONFIG_HOME").map(|d| d.join("opencode")).unwrap_or(o.opencode);
        o
    }

    fn at(home: &Path, binary: PathBuf, dry_run: bool) -> Self {
        Options {
            binary,
            dry_run,
            home: home.into(),
            claude: home.join(".claude"),
            codex: home.join(".codex"),
            opencode: home.join(".config").join("opencode"),
        }
    }
}

/// One coding agent.
struct Agent {
    id: &'static str,
    name: &'static str,
    /// Its command, and folders that show it is or was used here.
    command: &'static str,
    folders: fn(&Options) -> Vec<PathBuf>,
    install: fn(&mut Plan, &Options) -> Result<()>,
    uninstall: fn(&mut Plan, &Options) -> Result<()>,
    installed: fn(&Options) -> bool,
    problems: fn(&Options) -> Vec<String>,
    /// What a hook call means; `None` when there is nothing to do. `bool`: this is the
    /// waiter of an idle session.
    read: fn(&Value, bool) -> Option<Call>,
    /// The text in the agent's own format.
    write: fn(&Call, String, bool) -> Reply,
    /// What it wants to read when there is no text.
    silent: &'static str,
    /// How long an idle session waits for a message, where one can be woken.
    wait: Duration,
    /// Goes below the briefing.
    hint: &'static str,
    /// Its shell finds `agentboard`: we could add the folder to its PATH.
    finds_agentboard: bool,
}

const AGENTS: [Agent; 4] = [claude::AGENT, codex::AGENT, antigravity::AGENT, opencode::AGENT];

fn agent(id: &str) -> Result<&'static Agent> {
    match AGENTS.iter().find(|a| a.id == id) {
        Some(a) => Ok(a),
        None => bail!(
            "no agent '{id}'; there is {}. Anything else that speaks MCP can run: npx @petroud/agentboard mcp",
            AGENTS.map(|a| a.id).join(", ")
        ),
    }
}

/// `agentboard hook <agent> [wait]`. Hooks run inside someone's session, so whatever goes wrong
/// here is silent: no output and exit code 0.
pub fn hook(id: &str, mode: Option<&str>, stdin: &str) -> Reply {
    let host = Host {
        env: &|k| std::env::var(k).ok().filter(|v| !v.is_empty()),
        run: &crate::hook::run,
        wait: &crate::hook::wait,
        exe: std::env::current_exe().ok(),
    };
    respond(id, mode, stdin, &host)
}

/// The world outside a hook, so that tests can replace it.
struct Host<'a> {
    env: &'a dyn Fn(&str) -> Option<String>,
    run: &'a dyn Fn(&Call) -> Option<String>,
    wait: &'a dyn Fn(&Call, Duration) -> Option<String>,
    exe: Option<PathBuf>,
}

fn respond(id: &str, mode: Option<&str>, stdin: &str, host: &Host) -> Reply {
    let Ok(agent) = agent(id) else { return Reply::default() };
    let wait = match mode {
        None => false,
        Some("wait") => true,
        Some(_) => return Reply::default(),
    };
    let input: Value = serde_json::from_str(stdin.trim_start_matches('\u{feff}')).unwrap_or(Value::Null);
    let answer = || -> Option<Reply> {
        let call = (agent.read)(&input, wait).filter(|c| valid_session(&c.session))?;
        let claude = agent.id == claude::AGENT.id;
        if claude && (claude::twice(host) || (wait && claude::one_shot(host))) {
            return None;
        }
        if wait {
            return Some((agent.write)(&call, (host.wait)(&call, agent.wait)?, true));
        }
        if claude && call.event == Event::Start {
            claude::export(&call.session, host);
        }
        let mut text = (host.run)(&call)?;
        if call.event == Event::Start && call.fresh {
            text.push_str(agent.hint);
            if let Some(exe) = host.exe.as_ref().filter(|_| !agent.finds_agentboard && !on_path("agentboard", host.env))
            {
                text.push_str(&format!(
                    "\nIf `agentboard` is not found, run it as {}\n",
                    groups::shell(exe, "").trim_end()
                ));
            }
        }
        Some((agent.write)(&call, text, false))
    };
    answer().unwrap_or_else(|| Reply { stdout: agent.silent.into(), ..Reply::default() })
}

/// Session ids end up in file names and in a shell script.
fn valid_session(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !s.starts_with('.')
}

/// The agent and session this process runs in, when a coding agent started it.
pub fn session_from_env() -> Option<(String, String)> {
    session_from(&|k| std::env::var(k).ok())
}

fn session_from(env: &dyn Fn(&str) -> Option<String>) -> Option<(String, String)> {
    let get = |k: &str| env(k).filter(|v| valid_session(v));
    if let Some(s) = get("AGENTBOARD_SESSION") {
        return Some((get("AGENTBOARD_AGENT").unwrap_or_else(|| "agent".into()), s));
    }
    // CODEX_SESSION_ID is the one its hooks are given, also in subagents.
    [
        ("claude", "CLAUDE_CODE_SESSION_ID"),
        ("codex", "CODEX_SESSION_ID"),
        ("codex", "CODEX_THREAD_ID"),
        ("opencode", "OPENCODE_SESSION_ID"),
        ("antigravity", "ANTIGRAVITY_CONVERSATION_ID"),
    ]
    .into_iter()
    .find_map(|(agent, k)| Some((agent.to_string(), get(k)?)))
}

fn on_path(command: &str, env: &dyn Fn(&str) -> Option<String>) -> bool {
    let names: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    let path = env("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|d| names.iter().any(|ext| d.join(format!("{command}{ext}")).is_file()))
}

pub fn detect() -> Vec<Detected> {
    detect_in(&Options::new(PathBuf::new(), true), &|k| std::env::var(k).ok())
}

fn detect_in(o: &Options, env: &dyn Fn(&str) -> Option<String>) -> Vec<Detected> {
    AGENTS
        .iter()
        .map(|a| {
            let how = if on_path(a.command, env) {
                format!("the {} command", a.command)
            } else {
                (a.folders)(o).iter().find(|d| d.exists()).map(|d| d.display().to_string()).unwrap_or_default()
            };
            Detected { id: a.id, name: a.name, found: !how.is_empty(), how }
        })
        .collect()
}

pub fn install(id: &str, o: &Options) -> Result<Vec<Change>> {
    let mut plan = Plan::default();
    (agent(id)?.install)(&mut plan, o)?;
    plan.apply(o.dry_run)
}

/// Take out exactly what [`install`] put in.
pub fn uninstall(id: &str, o: &Options) -> Result<Vec<Change>> {
    let mut plan = Plan::default();
    (agent(id)?.uninstall)(&mut plan, o)?;
    plan.apply(o.dry_run)
}

pub fn status(id: &str, o: &Options) -> Status {
    let Ok(a) = agent(id) else { return Status::default() };
    let mut s = Status { installed: (a.installed)(o), ..Status::default() };
    if a.id == claude::AGENT.id && claude::plugin_only(o) {
        s.installed = true;
        s.problems = (a.problems)(o);
        return s;
    }
    let mut plan = Plan::default();
    match (a.install)(&mut plan, o).and_then(|()| plan.apply(true)) {
        Ok(changes) => s.outdated = s.installed && changes.iter().any(|c| !matches!(c.what, "unchanged" | "kept")),
        Err(e) => s.problems.push(format!("{e:#}")),
    }
    if s.installed && !o.binary.exists() {
        s.problems.push(format!("{} is missing, so the hooks do nothing", o.binary.display()));
    }
    if s.installed {
        s.problems.extend((a.problems)(o));
    }
    s
}

/// How to connect an agent that runs elsewhere to the board at `url`, with a key in
/// `AGENTBOARD_KEY`. `id`: one of ours, or anything else for the general form.
#[allow(dead_code)] // for `agentboard key new`
pub fn cloud_snippet(id: &str, url: &str) -> String {
    let url = format!("{}/mcp", url.trim_end_matches('/').trim_end_matches("/mcp"));
    match id {
        "claude" => format!(
            "claude mcp add --transport http agentboard {url} --header \"Authorization: Bearer $AGENTBOARD_KEY\""
        ),
        "codex" => format!("codex mcp add agentboard --url {url} --bearer-token-env-var AGENTBOARD_KEY"),
        "antigravity" => format!("agy mcp add -H \"Authorization: Bearer $AGENTBOARD_KEY\" agentboard {url}"),
        "opencode" => format!(
            "{{\n  \"mcp\": {{\n    \"agentboard\": {{\n      \"type\": \"remote\",\n      \"url\": \"{url}\",\n      \"oauth\": false,\n      \"headers\": {{ \"Authorization\": \"Bearer {{env:AGENTBOARD_KEY}}\" }}\n    }}\n  }}\n}}"
        ),
        _ => format!(
            "{{\n  \"mcpServers\": {{\n    \"agentboard\": {{\n      \"type\": \"http\",\n      \"url\": \"{url}\",\n      \"headers\": {{ \"Authorization\": \"Bearer ${{AGENTBOARD_KEY}}\" }}\n    }}\n  }}\n}}"
        ),
    }
}

/// The lines for an agent's own instructions file. Hooks bring the full briefing at session
/// start; this is for the sessions where they are off or not approved yet.
fn instructions(o: &Options) -> String {
    format!(
        "## Agent Board: the shared work board\n\n\
         Other agents and people work on the same repos. Before a non-trivial task run `agentboard check TASK`, then\n\
         `agentboard claim TASK \"what you will do\"` before you change a file; if someone else has it, stop and tell your user.\n\
         The `agentboard` skill has the rest. If `agentboard` is not found, run it as {}",
        groups::shell(&o.binary, "").trim_end()
    )
}

/// `v[key]` as text, empty when it isn't there.
fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
