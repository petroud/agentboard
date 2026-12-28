//! House rules: how this team wants its agents and people to work together.
//!
//! Each rule is one sentence. **When** something happens, it **needs** something. If that is missing, the
//! board **blocks** the operation or **warns** about it. A rule that only **guides** has nothing to check.
//! Agents read it at the start of a session.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::{Actor, OpError, OpResult, changed, invalid, not_found, now, text, view};

/// When a rule applies. `always` is for guidance that belongs to no particular moment.
pub const EVENTS: &[&str] = &["always", "claim", "progress", "done", "release", "takeover"];
/// What a rule can ask for. [`unmet`] checks each one.
pub const NEEDS: &[&str] = &["summary", "link", "review", "peer-review", "approval", "max-claims"];
/// What the board does if that is missing.
pub const LEVELS: &[&str] = &["block", "warn", "guide"];

/// What the rules know about the operation that they check.
pub struct Check<'a> {
    pub event: &'a str,
    pub project: Option<&'a str>,
    /// The task, such as `web#123`. The text that says what is missing contains it.
    pub key: &'a str,
    /// The claim of the operation. `None` for a new claim, because it does not exist yet.
    pub claim: Option<i64>,
    /// What the caller wrote: the summary, the note or the reason.
    pub text: &'a str,
}

/// Apply the rules to an operation before it happens. The error lists every rule that blocks it, so that the
/// caller can satisfy all of them at once. `Ok` has the warnings.
pub fn gate(c: &Connection, a: &Actor, k: &Check) -> OpResult<Vec<String>> {
    let mut q = c.prepare_cached(
        "SELECT * FROM rules WHERE enabled = 1 AND on_event = ?1 AND require IS NOT NULL AND level != 'guide'
           AND (project IS NULL OR project = ?2) ORDER BY id",
    )?;
    let rules: Vec<Value> = q.query_map(params![k.event, k.project], view::rule)?.collect::<Result<_, _>>()?;
    let (mut blocks, mut warnings) = (vec![], vec![]);
    for r in rules {
        let Some(missing) = unmet(c, a, k, &r)? else { continue };
        let line = format!("{} ({missing})", r["title"].as_str().unwrap_or("a rule"));
        if r["level"] == "block" {
            blocks.push((line, r));
        } else {
            warnings.push(line);
        }
    }
    if blocks.is_empty() {
        return Ok(warnings);
    }
    let lines: Vec<&str> = blocks.iter().map(|(l, _)| l.as_str()).collect();
    let message = format!("the house rules hold this back: {}", lines.join("; "));
    let rules: Vec<&Value> = blocks.iter().map(|(_, r)| r).collect();
    Err(OpError::new("blocked", message).with(json!({"rules": rules, "warnings": warnings})))
}

/// Check one rule. Returns what is missing and how to get it, or `None` if nothing is missing.
fn unmet(c: &Connection, a: &Actor, k: &Check, rule: &Value) -> OpResult<Option<String>> {
    let key = k.key;
    Ok(match rule["require"].as_str().unwrap_or("") {
        "summary" => k.text.trim().is_empty().then(|| "it needs a sentence saying what changed".into()),
        "link" => (!has_link(k.text)).then(|| "it needs a link or a number like #123 (the pull request)".into()),
        "peer-review" => (!verdict(c, k.claim, "review", true)?).then(|| {
            format!("it needs a review from another person or their agent: they run agentboard review {key} --approve")
        }),
        "review" => (!verdict(c, k.claim, "review", false)?)
            .then(|| format!("it needs a review from someone else: they run agentboard review {key} --approve")),
        "approval" => (!verdict(c, k.claim, "approval", false)?)
            .then(|| format!("it needs a person's approval, in the web UI or with agentboard approve {key}")),
        "max-claims" => {
            let max = rule["value"].as_i64().unwrap_or(3).max(1);
            let held: i64 = c
                .prepare_cached("SELECT count(*) FROM claims WHERE person = ?1 AND status = 'active'")?
                .query_row([&a.person], |r| r.get(0))?;
            (held >= max).then(|| format!("{} already holds {held} tasks and the limit is {max}", a.person))
        }
        _ => None,
    })
}

/// A web address or an issue number such as #123.
fn has_link(s: &str) -> bool {
    s.contains("https://")
        || s.contains("http://")
        || s.match_indices('#').any(|(i, _)| s[i + 1..].starts_with(|c: char| c.is_ascii_digit()))
}

/// Whether a claim is reviewed or approved. Only the latest verdict of each reviewer counts. At least one
/// must be a yes, and none may be a no. With `peers`, only verdicts from other people and their agents count.
fn verdict(c: &Connection, claim: Option<i64>, kind: &str, peers: bool) -> OpResult<bool> {
    let Some(claim) = claim else { return Ok(false) };
    let mut q = c.prepare_cached(
        "SELECT verdict FROM reviews WHERE id IN
           (SELECT max(id) FROM reviews WHERE claim = ?1 AND kind = ?2
              AND NOT (?3 AND person = (SELECT person FROM claims WHERE id = ?1))
            GROUP BY person, actor, coalesce(session, ''))",
    )?;
    let latest: Vec<String> = q.query_map(params![claim, kind, peers], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(!latest.is_empty() && latest.iter().all(|v| v == "approve"))
}

/// Check that a value is in the list. The error names the choices.
fn one_of<'a>(value: &str, allowed: &[&'a str], what: &str) -> OpResult<&'a str> {
    allowed
        .iter()
        .find(|a| **a == value)
        .copied()
        .ok_or_else(|| invalid(format!("{what} is one of: {}", allowed.join(", "))))
}

/// Create a rule, or change the one with this `id`. This refuses a combination that the board can't check.
pub fn save(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let old = match p["id"].as_i64() {
        Some(id) => Some(
            c.query_row("SELECT * FROM rules WHERE id = ?1", [id], view::rule)
                .optional()?
                .ok_or_else(|| not_found(format!("no rule {id}")))?,
        ),
        None => None,
    };
    // If a field is missing, the rule keeps its old value. An explicit null clears it.
    let field = |name: &str| -> Value {
        match (p.get(name), &old) {
            (Some(v), _) => v.clone(),
            (None, Some(o)) => o[name].clone(),
            (None, None) => Value::Null,
        }
    };
    let title = text::line(field("title").as_str().unwrap_or(""), 160);
    if title.is_empty() {
        return Err(invalid("a rule needs a title"));
    }
    let body = text::clip(text::clean(field("body").as_str().unwrap_or("")).trim(), 2000);
    text::no_secrets(&title)?;
    text::no_secrets(&body)?;
    let on = one_of(field("on").as_str().unwrap_or("always"), EVENTS, "when")?;
    let require = match field("require").as_str() {
        Some(r) if !r.is_empty() => Some(one_of(r, NEEDS, "what it needs")?),
        _ => None,
    };
    let default = if require.is_some() { "block" } else { "guide" };
    let mut level = one_of(field("level").as_str().unwrap_or(default), LEVELS, "level")?;
    if require.is_none() {
        level = "guide"; // there is nothing to check, so the rule can only guide
    }
    match (on, require) {
        ("always", Some(_)) => {
            return Err(invalid("a rule that needs something also says when: --on done, for example"));
        }
        ("claim", Some("review" | "peer-review" | "approval")) => {
            return Err(invalid("a task can't be reviewed or approved before someone has claimed it"));
        }
        (e, Some("max-claims")) if e != "claim" => {
            return Err(invalid("max-claims applies when a task is claimed (--on claim)"));
        }
        _ => {}
    }
    let value = match (require, field("value").as_i64()) {
        (Some("max-claims"), v) => Some(v.unwrap_or(3).clamp(1, 100)),
        _ => None,
    };
    let project = project_or_all(c, &field("project"))?;
    let enabled = field("enabled").as_bool().unwrap_or(true);
    let args = params![project, title, body, on, require, value, level, enabled, a.person, now()];
    let id = match &old {
        Some(o) => {
            let id = o["id"].as_i64().unwrap_or(0);
            c.execute(
                &format!(
                    "UPDATE rules SET project = ?1, title = ?2, body = ?3, on_event = ?4, require = ?5, value = ?6,
                     level = ?7, enabled = ?8, updated_by = ?9, updated = ?10 WHERE id = {id}"
                ),
                args,
            )?;
            id
        }
        None => {
            c.execute(
                "INSERT INTO rules (project, title, body, on_event, require, value, level, enabled, updated_by, updated)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                args,
            )?;
            c.last_insert_rowid()
        }
    };
    changed(c, a, "rule.changed", project.as_deref(), &title)?;
    Ok(c.query_row("SELECT * FROM rules WHERE id = ?1", [id], view::rule)?)
}

/// An optional project parameter. `None` means every project, or no particular one.
pub fn project_or_all(c: &Connection, v: &Value) -> OpResult<Option<String>> {
    match v.as_str() {
        None | Some("") => Ok(None),
        Some(p) => {
            let id = text::slug(p, "a project")?;
            let known: bool =
                c.query_row("SELECT EXISTS (SELECT 1 FROM projects WHERE id = ?1)", [&id], |r| r.get(0))?;
            if known {
                Ok(Some(id))
            } else {
                Err(not_found(format!("no project '{id}' (agentboard project add {id})")))
            }
        }
    }
}

pub fn remove(c: &Connection, a: &Actor, id: i64) -> OpResult {
    let title: Option<String> = c.query_row("SELECT title FROM rules WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    let title = title.ok_or_else(|| not_found(format!("no rule {id}")))?;
    c.execute("DELETE FROM rules WHERE id = ?1", [id])?;
    changed(c, a, "rule.changed", None, &format!("removed: {title}"))?;
    Ok(json!({}))
}

/// Sets of rules that a team can start with. They become ordinary rules, which people can change.
pub fn presets() -> Value {
    let r = |title: &str, body: &str, on: &str, require: Option<&str>, value: Option<i64>, level: &str| json!({"title": title, "body": body, "on": on, "require": require, "value": value, "level": level});
    let plain = r(
        "Write for people first",
        "Subjects and progress notes are plain words about what changes for people. File names, branches and commands go below a --- line.",
        "always",
        None,
        None,
        "guide",
    );
    let summary = r("Say what changed", "", "done", Some("summary"), None, "block");
    let scope = r(
        "One goal per task",
        "Do what the task says and nothing more. Anything else you find becomes a new issue or a message, not part of this change.",
        "always",
        None,
        None,
        "guide",
    );
    json!([
        {"id": "solo", "name": "Solo", "about": "One person running several agents: no reviews, just no stepping on each other.",
         "rules": [plain, summary, scope]},
        {"id": "pair", "name": "Pair", "about": "Two people and their agents: a second pair of eyes before anything is done.",
         "rules": [plain, summary, scope,
            r("Someone else reviews first", "Ask with agentboard send --request --task <task>. A reviewer reads the change itself, not the author's summary of it.",
              "done", Some("review"), None, "block"),
            r("Finish before starting more", "", "claim", Some("max-claims"), Some(5), "warn")]},
        {"id": "team", "name": "Team", "about": "Reviews and a person's yes before work is done, and a limit on open tasks.",
         "rules": [plain, summary, scope,
            r("Link the pull request", "", "done", Some("link"), None, "block"),
            r("Someone else reviews first", "A reviewer reads the change itself, not the author's summary of it.", "done", Some("review"), None, "block"),
            r("A person approves", "Show them what changed, how it was tested and what could go wrong.", "done", Some("approval"), None, "block"),
            r("A person approves takeovers", "", "takeover", Some("approval"), None, "block"),
            r("Finish before starting more", "", "claim", Some("max-claims"), Some(3), "block")]}
    ])
}

/// Add the rules of a preset. This skips a rule if the board already has one with the same title.
pub fn add_preset(c: &Connection, a: &Actor, id: &str, project: &Value) -> OpResult {
    let all = presets();
    let preset = all.as_array().into_iter().flatten().find(|p| p["id"] == id);
    let preset = preset.ok_or_else(|| not_found("presets are: solo, pair, team"))?;
    let scope = project_or_all(c, project)?;
    let mut out = vec![];
    for r in preset["rules"].as_array().into_iter().flatten() {
        let there: bool = c.query_row(
            "SELECT EXISTS (SELECT 1 FROM rules WHERE title = ?1 AND project IS ?2)",
            params![r["title"].as_str(), scope],
            |r| r.get(0),
        )?;
        if !there {
            let mut r = r.clone();
            r["project"] = json!(scope);
            out.push(save(c, a, &r)?);
        }
    }
    Ok(Value::Array(out))
}

/// The rules in the form that agents read at the start of a session.
pub fn for_agents(c: &Connection, project: Option<&str>) -> OpResult<String> {
    let mut out = String::new();
    for r in view::rules(c, project)? {
        let elsewhere = r["project"].is_string() && r["project"].as_str() != project;
        if r["enabled"] != true || elsewhere {
            continue;
        }
        let when = match r["on"].as_str().unwrap_or("") {
            "claim" => "When claiming: ",
            "progress" => "With progress notes: ",
            "done" => "Before done: ",
            "release" => "When releasing: ",
            "takeover" => "Before a takeover: ",
            _ => "",
        };
        let enforced = match (r["require"].as_str(), r["level"].as_str()) {
            (Some(_), Some("block")) => " [the board enforces this]",
            (Some(_), Some("warn")) => " [the board warns]",
            _ => "",
        };
        out += &format!("- {when}{}{enforced}", r["title"].as_str().unwrap_or(""));
        let body = r["body"].as_str().unwrap_or("").replace('\n', " ");
        if !body.is_empty() {
            out += &format!(". {body}");
        }
        out.push('\n');
    }
    Ok(out)
}
