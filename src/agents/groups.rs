//! The `hooks` object in the config of Claude Code and Codex. Both use the same format:
//! `{"hooks": {"Stop": [{"matcher": "…", "hooks": [{"type": "command", …}]}]}}`.

use std::path::Path;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::files::{Plan, read_json};
use super::json::At::{Item, Key};
use super::json::Doc;

/// Whether we wrote this handler for `agent`. It is ours if it runs `agentboard hook <agent>`.
pub fn ours(handler: &Value, agent: &str) -> bool {
    let Some(command) = handler["command"].as_str() else { return false };
    let (program, args) = match handler["args"].as_array() {
        Some(a) => (command.to_string(), a.iter().map(|x| x.as_str().unwrap_or("")).collect::<Vec<_>>().join(" ")),
        None => match split(command) {
            Some(x) => x,
            None => return false,
        },
    };
    let name = program.rsplit(['/', '\\']).next().unwrap_or("");
    let known = [format!("hook {agent}"), format!("hook {agent} wait")];
    matches!(name, "agentboard" | "agentboard.exe") && known.contains(&args)
}

/// Split a command line that [`shell`] wrote into the program and the rest.
fn split(command: &str) -> Option<(String, String)> {
    let (program, rest) = match command.chars().next()? {
        '\'' => {
            // [`quote`] writes a quote in the path as '\''. There can be a space after it.
            let mut end = 1 + command[1..].find('\'')?;
            while command[end..].starts_with("'\\''") {
                end += 4 + command[end + 4..].find('\'')?;
            }
            (command[1..end].replace("'\\''", "'"), &command[end + 1..])
        }
        '"' => {
            let end = command[1..].find('"')? + 1;
            (command[1..end].to_string(), &command[end + 1..])
        }
        _ => {
            let end = command.find(' ')?;
            (command[..end].to_string(), &command[end..])
        }
    };
    Some((program, rest.trim().to_string()))
}

/// Make a command line for `sh`, or for `cmd.exe` on Windows.
pub fn shell(program: &Path, args: &str) -> String {
    let p = program.display().to_string();
    let plain = |c: char| c.is_alphanumeric() || "/._-+:@%\\".contains(c);
    if cfg!(windows) {
        return if p.chars().all(plain) { format!("{p} {args}") } else { format!("\"{p}\" {args}") };
    }
    if p.chars().all(|c| plain(c) && c != '\\') { format!("{p} {args}") } else { format!("{} {args}", quote(&p)) }
}

/// Quote a text for `sh`.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The positions of our handlers for one event, as (group, handler).
pub fn places(doc: &Value, event: &str, agent: &str) -> Vec<(usize, usize)> {
    let groups = doc["hooks"][event].as_array().into_iter().flatten().enumerate();
    groups
        .flat_map(|(g, group)| {
            let handlers = group["hooks"].as_array().into_iter().flatten().enumerate();
            handlers.filter(|(_, h)| ours(h, agent)).map(move |(h, _)| (g, h))
        })
        .collect()
}

/// Whether any of our handlers is there.
pub fn present(doc: &Value, agent: &str) -> bool {
    doc["hooks"].as_object().is_some_and(|o| o.keys().any(|event| !places(doc, event, agent).is_empty()))
}

/// Change the file so that `wanted`, a list of (event, handler), are our only handlers in it. If a handler is
/// already there, it keeps its position, because Codex saves a person's approval by position.
pub fn sync(doc: &mut Doc, path: &Path, agent: &str, wanted: &[(&str, Value)]) -> Result<()> {
    let v = doc.value();
    let shape = |what: &str| {
        anyhow::anyhow!(
            "{} has a \"{what}\" that is not what the agent expects, so it is left as it is",
            path.display()
        )
    };
    let hooks = match &v["hooks"] {
        Value::Null if v.get("hooks").is_none() => serde_json::Map::new(),
        Value::Object(o) => o.clone(),
        _ => bail!(shape("hooks")),
    };
    for (event, _) in wanted {
        if hooks.get(*event).is_some_and(|e| !e.is_array()) {
            bail!(shape(&format!("hooks.{event}")));
        }
    }
    let mut emptied = false;
    for event in hooks.keys() {
        let want = wanted.iter().find(|(e, _)| e == event).map(|(_, h)| h);
        let event = event.as_str();
        let mut removed = false;
        loop {
            let v = doc.value();
            let all = places(&v, event, agent);
            let extra = if want.is_some() && all.len() == 1 { None } else { all.last() };
            let Some(&(g, h)) = extra else { break };
            if v["hooks"][event][g]["hooks"].as_array().is_some_and(|l| l.len() == 1) {
                doc.remove(&[Key("hooks"), Key(event), Item(g)]);
            } else {
                doc.remove(&[Key("hooks"), Key(event), Item(g), Key("hooks"), Item(h)]);
            }
            removed = true;
        }
        let v = doc.value();
        if let (Some(want), Some(&(g, h))) = (want, places(&v, event, agent).first())
            && v["hooks"][event][g]["hooks"][h] != *want
        {
            doc.replace(&[Key("hooks"), Key(event), Item(g), Key("hooks"), Item(h)], want);
        }
        if removed && doc.value()["hooks"][event].as_array().is_some_and(Vec::is_empty) {
            doc.remove(&[Key("hooks"), Key(event)]);
            emptied = true;
        }
    }
    for (event, handler) in wanted {
        if !places(&doc.value(), event, agent).is_empty() {
            continue;
        }
        if doc.value().get("hooks").is_none() {
            doc.set(&[], "hooks", &json!({}));
        }
        let group = json!({"hooks": [handler]});
        if doc.value()["hooks"].get(event).is_some() {
            doc.push(&[Key("hooks"), Key(event)], &group);
        } else {
            doc.set(&[Key("hooks")], event, &json!([group]));
        }
    }
    if emptied && doc.value()["hooks"].as_object().is_some_and(|o| o.is_empty()) {
        doc.remove(&[Key("hooks")]);
    }
    Ok(())
}

/// Remove our handlers from the file at `path`, and also the groups and events that are then empty.
pub fn uninstall(plan: &mut Plan, path: &Path, agent: &str) -> Result<()> {
    let Some(mut doc) = read_json(path)? else { return Ok(()) };
    if !present(&doc.value(), agent) {
        return Ok(());
    }
    let before = doc.text().to_string();
    sync(&mut doc, path, agent, &[])?;
    let rest = doc.value();
    let empty = rest.as_object().is_some_and(|o| o.is_empty());
    let rest = bare(rest);
    plan.undo(path, before, doc.text().into(), empty, |backup| {
        Doc::parse(backup).is_ok_and(|b| bare(b.value()) == rest)
    });
    Ok(())
}

/// The same settings without the events that have no hooks. Such an event has no effect, so a comparison must
/// ignore it.
fn bare(mut v: Value) -> Value {
    if let Some(hooks) = v["hooks"].as_object_mut() {
        hooks.retain(|_, e| e.as_array().is_none_or(|l| !l.is_empty()));
        if hooks.is_empty() {
            v["hooks"] = Value::Null;
        }
    }
    v
}
