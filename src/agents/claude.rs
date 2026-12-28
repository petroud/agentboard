//! Claude Code: hooks in `~/.claude/settings.json` and a skill.
//! <https://code.claude.com/docs/en/hooks>

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};

use super::files::{Plan, read_json};
use super::{Agent, Host, Options, Reply, SKILL, groups, on_path, text};
use crate::hook::{Call, Event};

pub const AGENT: Agent = Agent {
    id: "claude",
    name: "Claude Code",
    command: "claude",
    folders: |o| vec![o.claude.clone()],
    install,
    uninstall,
    installed,
    problems,
    read,
    write,
    silent: "",
    wait: Duration::from_secs(WAIT_LIMIT - 30),
    hint: "",
    finds_agentboard: cfg!(not(windows)),
};

/// After this many seconds, Claude Code stops the hook that waits.
const WAIT_LIMIT: u64 = 6 * 3600;

fn settings(o: &Options) -> PathBuf {
    o.claude.join("settings.json")
}

fn skill(o: &Options) -> PathBuf {
    o.claude.join("skills").join("agentboard").join("SKILL.md")
}

/// Our hooks, by event. With `args`, Claude Code starts the program without a shell, so we don't have to quote
/// the path.
fn hooks(o: &Options) -> Vec<(&'static str, Value)> {
    let bin = o.binary.display().to_string();
    let hook =
        |timeout: u64| json!({"type": "command", "command": bin, "args": ["hook", "claude"], "timeout": timeout});
    vec![
        ("SessionStart", hook(30)),
        ("UserPromptSubmit", hook(15)),
        ("PostToolUse", hook(10)),
        // This one waits in the background while the session is idle. Exit code 2 wakes the session.
        (
            "Stop",
            json!({"type": "command", "command": bin, "args": ["hook", "claude", "wait"], "asyncRewake": true, "timeout": WAIT_LIMIT}),
        ),
        ("SessionEnd", hook(5)),
    ]
}

fn install(plan: &mut Plan, o: &Options) -> Result<()> {
    let path = settings(o);
    let doc = read_json(&path)?;
    let before = doc.as_ref().map(|d| d.text().to_string());
    let mut doc = doc.map_or_else(|| super::json::Doc::parse(""), Ok)?;
    let ours = groups::present(&doc.value(), AGENT.id);
    groups::sync(&mut doc, &path, AGENT.id, &hooks(o))?;
    plan.edit(&path, before, doc.text().into(), ours, if plugin(&doc.value()) { TWICE } else { "" });
    plan.own(&skill(o), SKILL, "")
}

fn uninstall(plan: &mut Plan, o: &Options) -> Result<()> {
    groups::uninstall(plan, &settings(o), AGENT.id)?;
    plan.disown(&skill(o))
}

fn value(o: &Options) -> Value {
    read_json(&settings(o)).ok().flatten().map(|d| d.value()).unwrap_or_default()
}

fn installed(o: &Options) -> bool {
    groups::present(&value(o), AGENT.id)
}

/// Whether Claude Code uses our plugin and has no hooks from `agentboard setup`.
pub fn plugin_only(o: &Options) -> bool {
    let v = value(o);
    plugin(&v) && !groups::present(&v, AGENT.id)
}

const TWICE: &str = "the agentboard plugin is on too; it stays quiet while these hooks are here, so you can remove it: claude plugin uninstall agentboard";

/// Whether our plugin for Claude Code is on.
fn plugin(settings: &Value) -> bool {
    let on = |(k, v): (&String, &Value)| k.split('@').next() == Some("agentboard") && v.as_bool() == Some(true);
    settings["enabledPlugins"].as_object().is_some_and(|o| o.iter().any(on))
}

fn problems(o: &Options) -> Vec<String> {
    let v = value(o);
    let mut out = Vec::new();
    if v["disableAllHooks"] == true {
        out.push(format!("Claude Code's hooks are off: \"disableAllHooks\" in {}", settings(o).display()));
    }
    if plugin(&v) && groups::present(&v, AGENT.id) {
        out.push(format!("Claude Code has Agent Board twice: {TWICE}"));
    }
    out
}

/// Whether this hook comes from the plugin while the hooks of `agentboard setup` are there too. Then the
/// plugin's hook does nothing, because otherwise every message arrives twice. The plugin's script sets
/// AGENTBOARD_PLUGIN.
pub fn twice(host: &Host) -> bool {
    if (host.env)("AGENTBOARD_PLUGIN").is_none() {
        return false;
    }
    let home = || std::env::home_dir().map(|h| h.join(".claude"));
    let Some(dir) = (host.env)("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(home) else { return false };
    let doc = read_json(&dir.join("settings.json")).ok().flatten();
    doc.is_some_and(|d| groups::present(&d.value(), AGENT.id))
}

/// Whether a script runs this session, with `claude -p` or the Agent SDK. Claude Code does not exit while a
/// hook waits, so the script would hang for hours.
pub fn one_shot(host: &Host) -> bool {
    (host.env)("CLAUDE_CODE_SESSION_ATTENDED").is_some_and(|v| v == "0")
        || (host.env)("CLAUDE_CODE_ENTRYPOINT").is_some_and(|v| v.starts_with("sdk"))
}

fn read(v: &Value, wait: bool) -> Option<Call> {
    // Ignore subagents. A message that a subagent reads would not reach the session that the person sees.
    if !text(v, "agent_id").is_empty() {
        return None;
    }
    let event = match text(v, "hook_event_name") {
        "SessionStart" => Event::Start,
        "UserPromptSubmit" => Event::Prompt,
        "PostToolUse" => Event::Tool,
        "SessionEnd" => Event::End,
        "Stop" if wait => Event::Idle,
        _ => return None,
    };
    Some(Call {
        agent: AGENT.id,
        event,
        session: text(v, "session_id").into(),
        cwd: text(v, "cwd").into(),
        fresh: event == Event::Start && text(v, "source") != "resume",
    })
}

fn write(call: &Call, text: String, wait: bool) -> Reply {
    if wait {
        // Print something on stdout. If it is empty, Claude Code looks for words such as "No such file" in the
        // text. It takes them for a missing script and drops the text.
        return Reply { stdout: "agentboard: new messages\n".into(), stderr: text, code: 2 };
    }
    let event = match call.event {
        Event::Start => "SessionStart",
        Event::Prompt => "UserPromptSubmit",
        Event::Tool => "PostToolUse",
        Event::Idle | Event::End => return Reply::default(),
    };
    Reply::json(json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}}))
}

/// Tell the commands of this session who runs them. Claude Code reads the file CLAUDE_ENV_FILE before each
/// command. Each line has one simple assignment, because that also works for PowerShell.
pub fn export(session: &str, host: &Host) {
    let Some(path) = (host.env)("CLAUDE_ENV_FILE") else { return };
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let id = format!("export AGENTBOARD_SESSION={session}");
    let mut new = String::new();
    if old.lines().rfind(|l| l.starts_with("export AGENTBOARD_SESSION=")) != Some(id.as_str()) {
        new = format!("{id}\nexport AGENTBOARD_AGENT=claude\n");
    }
    if let Some(dir) = host.exe.as_deref().and_then(|e| e.parent())
        && !cfg!(windows)
        && !on_path("agentboard", host.env)
    {
        let line = format!("export PATH=\"$PATH\":{}\n", groups::quote(&dir.display().to_string()));
        if !old.contains(&line) {
            new += &line;
        }
    }
    if new.is_empty() {
        return;
    }
    if !old.is_empty() && !old.ends_with('\n') {
        new.insert(0, '\n');
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(&path) {
        f.write_all(new.as_bytes()).ok();
    }
}
