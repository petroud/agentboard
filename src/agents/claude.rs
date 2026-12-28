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

/// Seconds until Claude Code stops the waiting hook.
const WAIT_LIMIT: u64 = 6 * 3600;

fn settings(o: &Options) -> PathBuf {
    o.claude.join("settings.json")
}

fn skill(o: &Options) -> PathBuf {
    o.claude.join("skills").join("agentboard").join("SKILL.md")
}

/// With `args` the program is started directly: no shell, so nothing to quote.
fn hooks(o: &Options) -> Vec<(&'static str, Value)> {
    let bin = o.binary.display().to_string();
    let hook =
        |timeout: u64| json!({"type": "command", "command": bin, "args": ["hook", "claude"], "timeout": timeout});
    vec![
        ("SessionStart", hook(30)),
        ("UserPromptSubmit", hook(15)),
        ("PostToolUse", hook(10)),
        // Waits in the background while the session is idle; exit code 2 wakes it.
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

/// Connected through the plugin, without `agentboard setup`.
pub fn plugin_only(o: &Options) -> bool {
    let v = value(o);
    plugin(&v) && !groups::present(&v, AGENT.id)
}

const TWICE: &str = "the agentboard plugin is on too; it stays quiet while these hooks are here, so you can remove it: claude plugin uninstall agentboard";

/// Whether the Claude Code plugin of the same name is switched on.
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

/// The plugin's hooks next to those of `agentboard setup`: one of them has to keep quiet, or every
/// message arrives twice. The plugin's wrapper sets AGENTBOARD_PLUGIN.
pub fn twice(host: &Host) -> bool {
    if (host.env)("AGENTBOARD_PLUGIN").is_none() {
        return false;
    }
    let home = || std::env::home_dir().map(|h| h.join(".claude"));
    let Some(dir) = (host.env)("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(home) else { return false };
    let doc = read_json(&dir.join("settings.json")).ok().flatten();
    doc.is_some_and(|d| groups::present(&d.value(), AGENT.id))
}

/// `claude -p` and the Agent SDK: Claude Code doesn't exit while a hook is still waiting, so
/// a script would hang for hours.
pub fn one_shot(host: &Host) -> bool {
    (host.env)("CLAUDE_CODE_SESSION_ATTENDED").is_some_and(|v| v == "0")
        || (host.env)("CLAUDE_CODE_ENTRYPOINT").is_some_and(|v| v.starts_with("sdk"))
}

fn read(v: &Value, wait: bool) -> Option<Call> {
    // A subagent would take messages away from the session a person sees.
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
        // With an empty stdout, Claude Code takes some words in the text ("No such file")
        // for a missing script and drops it.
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

/// Tell the commands this session runs who they are, through the file that Claude Code
/// reads before each one. One plain assignment per line: that also works for PowerShell.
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
