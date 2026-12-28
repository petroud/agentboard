//! OpenAI Codex: hooks in `~/.codex/hooks.json`, a few lines in `~/.codex/AGENTS.md` and a skill. If
//! `config.toml` already has hooks, ours go there.
//! <https://learn.chatgpt.com/docs/hooks>

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

use super::files::{Block, MARK, Plan, read, read_json};
use super::{Agent, Options, Reply, SKILL, groups, instructions, text};
use crate::hook::{Call, Event};

pub const AGENT: Agent = Agent {
    id: "codex",
    name: "Codex",
    command: "codex",
    folders: |o| vec![o.codex.clone()],
    install,
    uninstall,
    installed,
    problems,
    read: read_call,
    write,
    silent: "",
    wait: Duration::ZERO,
    hint: SANDBOX,
    finds_agentboard: false,
};

/// The board is outside the folders where Codex lets commands write. A person can change that with [`rule`].
const SANDBOX: &str = "\nYour sandbox keeps commands away from the board. If `agentboard` can't open or reach it, ask to run that command outside the sandbox.\n";

const APPROVE: &str =
    "Codex asks before it runs new hooks: start codex, type /hooks and approve the ones from agentboard";

fn hooks_json(o: &Options) -> PathBuf {
    o.codex.join("hooks.json")
}
fn config_toml(o: &Options) -> PathBuf {
    o.codex.join("config.toml")
}
fn rule_file(o: &Options) -> PathBuf {
    o.codex.join("rules").join("agentboard.rules")
}
fn skill(o: &Options) -> PathBuf {
    o.home.join(".agents").join("skills").join("agentboard").join("SKILL.md")
}

/// What an agent needs for its own work. Commands that decide something for people (`approve`,
/// `rule`, `key`, `setup` and so on) are left out, so Codex keeps asking about those.
pub const EVERYDAY: [&str; 13] = [
    "status", "check", "claim", "progress", "done", "release", "review", "send", "ask", "inbox", "show", "log",
    "people",
];

/// <https://learn.chatgpt.com/docs/agent-configuration/rules>
fn rule(o: &Options) -> String {
    let mut programs = vec!["agentboard"];
    programs.extend(o.binary.to_str());
    format!(
        "# https://{MARK}
# Lets Codex run these commands outside its sandbox without asking, so that they reach the board.
# `agentboard setup codex --codex-rule` wrote this file, and `agentboard setup codex --undo` removes it.
prefix_rule(
    pattern = [
        {},
        {},
    ],
    decision = \"allow\",
    justification = \"The shared work board\",
)
",
        json!(programs),
        json!(EVERYDAY),
    )
}

fn has_rule(o: &Options) -> bool {
    read(&rule_file(o)).ok().flatten().is_some_and(|t| t.contains(MARK))
}

/// Where the rule would go, when there is no such file yet.
pub fn missing_rule(o: &Options) -> Option<PathBuf> {
    Some(rule_file(o)).filter(|f| !f.exists())
}

/// Our hooks, by event. The command must stay the same after an update, because Codex asks the person to
/// approve a changed one again.
fn hooks(o: &Options) -> Vec<(&'static str, Value)> {
    let command = groups::shell(&o.binary, "hook codex");
    // Codex gives SessionEnd three seconds at most.
    [("SessionStart", 30), ("UserPromptSubmit", 15), ("PostToolUse", 10), ("Stop", 15), ("SessionEnd", 3)]
        .map(|(event, timeout)| (event, json!({"type": "command", "command": command, "timeout": timeout})))
        .to_vec()
}

fn read_toml(path: &Path) -> Result<Option<(String, DocumentMut)>> {
    let Some(text) = read(path)? else { return Ok(None) };
    let doc = text.parse::<DocumentMut>().with_context(|| {
        format!("{} is not valid TOML, so it is left as it is. Fix it and try again", path.display())
    })?;
    Ok(Some((text, doc)))
}

/// `[hooks]` of config.toml in the shape of hooks.json. This skips `state`, where Codex saves the approvals.
fn toml_hooks(doc: &DocumentMut) -> Value {
    let mut out = serde_json::Map::new();
    for (event, item) in doc.get("hooks").and_then(Item::as_table_like).into_iter().flat_map(|t| t.iter()) {
        if event != "state" {
            out.insert(event.into(), to_json(item));
        }
    }
    json!({"hooks": out})
}

fn to_json(item: &Item) -> Value {
    fn scalar(v: &toml_edit::Value) -> Value {
        use toml_edit::Value as T;
        match v {
            T::String(s) => json!(s.value()),
            T::Integer(n) => json!(n.value()),
            T::Float(n) => json!(n.value()),
            T::Boolean(b) => json!(b.value()),
            T::Datetime(d) => json!(d.value().to_string()),
            T::Array(a) => a.iter().map(scalar).collect(),
            T::InlineTable(t) => {
                t.iter().map(|(k, v)| (k.to_string(), scalar(v))).collect::<serde_json::Map<_, _>>().into()
            }
        }
    }
    let table = |t: &Table| Value::Object(t.iter().map(|(k, v)| (k.to_string(), to_json(v))).collect());
    match item {
        Item::None => Value::Null,
        Item::Value(v) => scalar(v),
        Item::Table(t) => table(t),
        Item::ArrayOfTables(a) => a.iter().map(table).collect(),
    }
}

/// Whether our hooks belong in config.toml. Codex reads both files, but it warns when both have hooks. So ours
/// go where the person already has some.
fn in_toml(o: &Options) -> Result<bool> {
    let json = read_json(&hooks_json(o))?.map(|d| d.value()).unwrap_or_default();
    let has_events = |v: &Value| v["hooks"].as_object().is_some_and(|h| !h.is_empty());
    let Some((_, doc)) = read_toml(&config_toml(o))? else { return Ok(false) };
    let toml = toml_hooks(&doc);
    if groups::present(&json, AGENT.id) || groups::present(&toml, AGENT.id) {
        return Ok(groups::present(&toml, AGENT.id));
    }
    // We can't add to an inline table, `hooks = { … }`, without a rewrite of that line. So those stay as they are.
    let tables = doc
        .get("hooks")
        .and_then(Item::as_table)
        .is_some_and(|t| t.iter().all(|(k, v)| k == "state" || v.is_array_of_tables()));
    Ok(has_events(&toml) && !has_events(&json) && tables)
}

fn install(plan: &mut Plan, o: &Options) -> Result<()> {
    if in_toml(o)? {
        install_toml(plan, o)?
    } else {
        install_json(plan, o)?
    }
    let agents = o.codex.join("AGENTS.md");
    Block(&instructions(o)).install(plan, &agents, "")?;
    // One that is there already is kept in step with where the program is.
    if o.codex_rule || has_rule(o) {
        plan.own(&rule_file(o), &rule(o), "")?;
    }
    plan.own(&skill(o), SKILL, "")
}

fn install_json(plan: &mut Plan, o: &Options) -> Result<()> {
    let path = hooks_json(o);
    let doc = read_json(&path)?;
    let before = doc.as_ref().map(|d| d.text().to_string());
    let mut doc = doc.map_or_else(|| super::json::Doc::parse(""), Ok)?;
    let ours = groups::present(&doc.value(), AGENT.id);
    groups::sync(&mut doc, &path, AGENT.id, &hooks(o))?;
    plan.edit(&path, before, doc.text().into(), ours, "");
    Ok(())
}

fn install_toml(plan: &mut Plan, o: &Options) -> Result<()> {
    let path = config_toml(o);
    let (before, mut doc) = read_toml(&path)?.context("no config.toml")?;
    let ours = groups::present(&toml_hooks(&doc), AGENT.id);
    let table = doc["hooks"].as_table_mut().context("[hooks] is not a table")?;
    for (event, handler) in hooks(o) {
        let command = text(&handler, "command");
        let timeout = handler["timeout"].as_i64().unwrap_or(10);
        let groups = table.entry(event).or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
        let Some(groups) = groups.as_array_of_tables_mut() else {
            bail!("{} has a \"hooks.{event}\" that is not a list, so it is left as it is", path.display());
        };
        let mine = groups.iter_mut().find_map(|g| {
            let handlers = g.get_mut("hooks")?.as_array_of_tables_mut()?;
            handlers.iter_mut().find(|h| groups::ours(&to_json(&Item::Table((*h).clone())), AGENT.id))
        });
        if let Some(h) = mine {
            // Set only what differs, so that the rest of the file stays byte by byte the same.
            if h.get("command").and_then(Item::as_str) != Some(command) {
                h["command"] = value(command);
            }
            if h.get("timeout").and_then(Item::as_integer) != Some(timeout) {
                h["timeout"] = value(timeout);
            }
            continue;
        }
        let mut handler = Table::new();
        handler["type"] = value("command");
        handler["command"] = value(command);
        handler["timeout"] = value(timeout);
        let mut handlers = ArrayOfTables::new();
        handlers.push(handler);
        let mut group = Table::new();
        group.insert("hooks", Item::ArrayOfTables(handlers));
        groups.push(group);
    }
    let after = doc.to_string();
    plan.edit(&path, Some(before), after, ours, "");
    Ok(())
}

fn uninstall(plan: &mut Plan, o: &Options) -> Result<()> {
    groups::uninstall(plan, &hooks_json(o), AGENT.id)?;
    uninstall_toml(plan, &config_toml(o))?;
    Block::uninstall(plan, &o.codex.join("AGENTS.md"))?;
    plan.disown(&rule_file(o))?;
    plan.disown(&skill(o))
}

fn uninstall_toml(plan: &mut Plan, path: &Path) -> Result<()> {
    let Some((before, mut doc)) = read_toml(path)? else { return Ok(()) };
    if !groups::present(&toml_hooks(&doc), AGENT.id) {
        return Ok(());
    }
    let table = doc["hooks"].as_table_mut().context("[hooks] is not a table")?;
    let events: Vec<String> = table.iter().map(|(k, _)| k.to_string()).filter(|k| k != "state").collect();
    for event in events {
        let Some(groups) = table.get_mut(&event).and_then(Item::as_array_of_tables_mut) else { continue };
        let was = groups.len();
        for g in groups.iter_mut() {
            if let Some(h) = g.get_mut("hooks").and_then(Item::as_array_of_tables_mut) {
                h.retain(|h| !groups::ours(&to_json(&Item::Table(h.clone())), AGENT.id));
            }
        }
        groups.retain(|g| g.get("hooks").and_then(Item::as_array_of_tables).is_none_or(|h| !h.is_empty()));
        if groups.len() < was && groups.is_empty() {
            table.remove(&event);
        }
    }
    let after = doc.to_string();
    let rest = to_json(doc.as_item());
    let same = |backup: &str| backup.parse::<DocumentMut>().is_ok_and(|b| to_json(b.as_item()) == rest);
    plan.undo(path, before, after.clone(), after.trim().is_empty(), same);
    Ok(())
}

fn installed(o: &Options) -> bool {
    let json = read_json(&hooks_json(o)).ok().flatten().is_some_and(|d| groups::present(&d.value(), AGENT.id));
    json || read_toml(&config_toml(o)).ok().flatten().is_some_and(|(_, d)| groups::present(&toml_hooks(&d), AGENT.id))
}

fn problems(o: &Options) -> Vec<String> {
    let mut out = Vec::new();
    let config = read_toml(&config_toml(o)).ok().flatten().map(|(_, d)| to_json(d.as_item())).unwrap_or_default();
    if config["features"]["hooks"] == false {
        out.push(format!("Codex's hooks are off: hooks = false under [features] in {}", config_toml(o).display()));
    }
    if let Some(n) = unapproved(o, &config).filter(|n| *n > 0) {
        out.push(format!(
            "{n} of the Codex hooks {} approved yet. {APPROVE}",
            if n == 1 { "is not" } else { "are not" }
        ));
    }
    let other = o.codex.join("AGENTS.override.md");
    if other.exists() {
        out.push(format!("{} hides AGENTS.md from Codex, and with it the lines about agentboard", other.display()));
    }
    out
}

/// How many of our hooks still need the person's approval. Codex saves approvals in config.toml, by file, event
/// and position.
fn unapproved(o: &Options, config: &Value) -> Option<usize> {
    let json = in_toml(o).ok().filter(|t| !t).is_some();
    let path = if json { hooks_json(o) } else { config_toml(o) };
    let doc = if json { read_json(&path).ok()??.value() } else { toml_hooks(&read_toml(&path).ok()??.1) };
    let real = path.canonicalize().unwrap_or_else(|_| path.clone());
    let mut missing = 0;
    for (event, _) in hooks(o) {
        let snake: String = event
            .char_indices()
            .map(|(i, c)| {
                if c.is_uppercase() && i > 0 { format!("_{}", c.to_lowercase()) } else { c.to_lowercase().to_string() }
            })
            .collect();
        for (g, h) in groups::places(&doc, event, AGENT.id) {
            let approved = [&path, &real].iter().any(|p| {
                config["hooks"]["state"][format!("{}:{snake}:{g}:{h}", p.display())]["trusted_hash"].is_string()
            });
            missing += usize::from(!approved);
        }
    }
    Some(missing)
}

fn read_call(v: &Value, wait: bool) -> Option<Call> {
    // Ignore subagents. They have the session id of the session that started them, and a message that a
    // subagent reads would not reach that session.
    if wait || !text(v, "agent_id").is_empty() {
        return None;
    }
    let event = match text(v, "hook_event_name") {
        "SessionStart" => Event::Start,
        "UserPromptSubmit" => Event::Prompt,
        "PostToolUse" => Event::Tool,
        // If a hook already kept this turn going, let it end. Otherwise it could go on forever.
        "Stop" if v["stop_hook_active"] != true => Event::Idle,
        "SessionEnd" => Event::End,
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

fn write(call: &Call, text: String, _: bool) -> Reply {
    let event = match call.event {
        Event::Start => "SessionStart",
        Event::Prompt => "UserPromptSubmit",
        Event::Tool => "PostToolUse",
        Event::Idle => return Reply::json(json!({"decision": "block", "reason": text})),
        Event::End => return Reply::default(),
    };
    Reply::json(json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}}))
}
