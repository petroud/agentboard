//! opencode: a plugin (`opencode.js`, for opencode 1 and 2) and a skill.
//!
//! opencode has no hooks in its config. Its config file can have comments that we can't keep, so we never
//! change that file. We don't add an AGENTS.md either. opencode reads the instructions of Claude Code when it
//! has no AGENTS.md, and a new one would hide them.
//!
//! The plugin sends `{"event","session","cwd","fresh"?}` and reads `{"text"}`.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};

use super::files::{MARK, Plan, read};
use super::{Agent, Options, Reply, SKILL, text};
use crate::hook::{Call, Event};

pub const AGENT: Agent = Agent {
    id: "opencode",
    name: "opencode",
    command: "opencode",
    folders: |o| vec![o.opencode.clone(), o.home.join(".opencode").join("bin")],
    install,
    uninstall,
    installed: |o| read(&plugin(o)).ok().flatten().is_some_and(|t| t.contains(MARK)),
    problems: |_| Vec::new(),
    read: read_call,
    write: |_, text, _| Reply::json(json!({"text": text})),
    silent: "",
    // The server of opencode never closes old sessions. With this limit, they stop taking messages.
    wait: Duration::from_secs(3600),
    hint: "",
    finds_agentboard: true,
};

const PLUGIN: &str = include_str!("opencode.js");

fn plugin(o: &Options) -> PathBuf {
    o.opencode.join("plugins").join("agentboard.js")
}
fn skill(o: &Options) -> PathBuf {
    o.opencode.join("skills").join("agentboard").join("SKILL.md")
}

fn install(plan: &mut Plan, o: &Options) -> Result<()> {
    let binary = Value::from(o.binary.display().to_string());
    let js = PLUGIN.replacen("const AGENTBOARD = \"agentboard\";", &format!("const AGENTBOARD = {binary};"), 1);
    plan.own(&plugin(o), &js, "")?;
    plan.own(&skill(o), SKILL, "")
}

fn uninstall(plan: &mut Plan, o: &Options) -> Result<()> {
    plan.disown(&plugin(o))?;
    plan.disown(&skill(o))
}

fn read_call(v: &Value, _: bool) -> Option<Call> {
    let event = match text(v, "event") {
        "start" => Event::Start,
        "prompt" => Event::Prompt,
        "tool" => Event::Tool,
        "idle" => Event::Idle,
        "end" => Event::End,
        _ => return None,
    };
    Some(Call {
        agent: AGENT.id,
        event,
        session: text(v, "session").into(),
        cwd: text(v, "cwd").into(),
        fresh: v["fresh"] == true,
    })
}
