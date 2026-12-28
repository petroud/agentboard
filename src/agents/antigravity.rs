//! Google Antigravity (the app, `agy` and the IDE): hooks in `~/.gemini/config/hooks.json`,
//! a few lines in `~/.gemini/AGENTS.md` and a skill.
//! <https://antigravity.google/docs/hooks>

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::files::{Block, Plan, read_json};
use super::json::{At::Key, Doc};
use super::{Agent, Options, Reply, SKILL, groups, instructions, text};
use crate::hook::{Call, Event};

pub const AGENT: Agent = Agent {
    id: "antigravity",
    name: "Antigravity",
    command: "agy",
    // Don't look for ~/.gemini alone, because Gemini CLI has the same folder.
    folders: |o| vec![o.home.join(".gemini").join("config"), o.home.join(".gemini").join("antigravity")],
    install,
    uninstall,
    installed,
    problems: |_| Vec::new(),
    read,
    write,
    silent: "{}\n",
    wait: Duration::ZERO,
    hint: "",
    finds_agentboard: false,
};

/// The name of our group. In this file, every tool that adds hooks has a group of its own.
const OURS: &str = "agentboard";

fn hooks_json(o: &Options) -> PathBuf {
    o.home.join(".gemini").join("config").join("hooks.json")
}
fn agents_md(o: &Options) -> PathBuf {
    o.home.join(".gemini").join("AGENTS.md")
}
fn skill(o: &Options) -> PathBuf {
    o.home.join(".gemini").join("config").join("skills").join("agentboard").join("SKILL.md")
}

fn install(plan: &mut Plan, o: &Options) -> Result<()> {
    let path = hooks_json(o);
    let doc = read_json(&path)?;
    let before = doc.as_ref().map(|d| d.text().to_string());
    let mut doc = doc.map_or_else(|| Doc::parse(""), Ok)?;
    let old = doc.value().get(OURS).cloned();
    if old.as_ref().is_some_and(|v| !mine(v)) {
        bail!(
            "{} has a \"{OURS}\" group that is not from setup, so it is left as it is. Rename it and try again",
            path.display()
        );
    }
    let command = groups::shell(&o.binary, "hook antigravity");
    let hook = |timeout: u64| json!([{"type": "command", "command": command, "timeout": timeout}]);
    let new = json!({"SessionStart": hook(30), "PreInvocation": hook(15), "Stop": hook(15)});
    if old.as_ref() != Some(&new) {
        doc.set(&[], OURS, &new);
    }
    plan.edit(&path, before, doc.text().into(), old.is_some(), "");
    Block(&instructions(o)).install(plan, &agents_md(o), "")?;
    plan.own(&skill(o), SKILL, "")
}

/// Whether every hook in the group is one of ours.
fn mine(group: &Value) -> bool {
    let mut handlers =
        group.as_object().into_iter().flat_map(|o| o.values()).flat_map(|e| e.as_array().into_iter().flatten());
    group.is_object() && handlers.all(|h| groups::ours(h, AGENT.id))
}

fn uninstall(plan: &mut Plan, o: &Options) -> Result<()> {
    let path = hooks_json(o);
    if let Some(mut doc) = read_json(&path)?
        && doc.value().get(OURS).is_some_and(mine)
    {
        let before = doc.text().to_string();
        doc.remove(&[Key(OURS)]);
        let rest = doc.value();
        let empty = rest.as_object().is_some_and(|o| o.is_empty());
        plan.undo(&path, before, doc.text().into(), empty, |b| Doc::parse(b).is_ok_and(|b| b.value() == rest));
    }
    Block::uninstall(plan, &agents_md(o))?;
    plan.disown(&skill(o))
}

fn installed(o: &Options) -> bool {
    read_json(&hooks_json(o)).ok().flatten().is_some_and(|d| d.value().get(OURS).is_some_and(mine))
}

fn read(v: &Value, wait: bool) -> Option<Call> {
    let session = text(v, "conversationId");
    let root = text(v, "rootConversationId");
    // Ignore subagents. A message that a subagent reads would not reach the session that the person sees.
    if wait || (!root.is_empty() && root != session) {
        return None;
    }
    let event = match text(v, "hookEventName") {
        "SessionStart" => Event::Start,
        // Antigravity runs this hook before every call of the model. The first call of a turn has the prompt.
        "PreInvocation" if v["invocationNum"].as_i64().unwrap_or(0) == 0 => Event::Prompt,
        "PreInvocation" => Event::Tool,
        "Stop" if v["continuationActive"] != true && !gave_up(text(v, "terminationReason")) => Event::Idle,
        _ => return None,
    };
    let cwd = match text(v, "cwd") {
        "" => v["workspacePaths"][0].as_str().unwrap_or(""),
        c => c,
    };
    Some(Call { agent: AGENT.id, event, session: session.into(), cwd: cwd.into(), fresh: event == Event::Start })
}

/// Whether the person, an error or a limit stopped the turn. Then a message must not start it again.
fn gave_up(reason: &str) -> bool {
    let reason = reason.rsplit("TERMINATION_REASON_").next().unwrap_or(reason);
    ["USER_CANCELED", "ERROR", "MAX_INVOCATIONS", "MAX_FORCED_INVOCATIONS", "MAX_TOKEN_BUDGET_EXCEEDED"]
        .contains(&reason)
}

fn write(call: &Call, text: String, _: bool) -> Reply {
    if call.event == Event::Idle {
        return Reply::json(json!({"decision": "continue", "reason": text}));
    }
    Reply::json(json!({"injectSteps": [{"systemMessage": {"systemMessage": text}}]}))
}
