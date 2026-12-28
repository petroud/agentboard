//! The operations of docs/api.md.
//!
//! [`Board::call`] checks what the caller may do and then runs the operation. The code for claims, reviews
//! and sessions is in this file. The rest is in the files next to it.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::messages::{NewMessage, post};
use super::rules::{self, Check};
use super::{
    Actor, Board, Kind, LIVE_SECS, NewEvent, OpError, OpResult, STALE_SECS, auth, changed, event, forbidden, invalid,
    messages, not_found, now, setup, text, view,
};

/// Only a person may use these. An agent gets `forbidden`, even if it works for an owner.
pub const HUMAN: &[&str] = &[
    "approve",
    "project.save",
    "project.remove",
    "repo.remove",
    "rule.save",
    "rule.remove",
    "rule.preset",
    "person.save",
    "person.remove",
    "away",
    "invites",
    "invite.create",
    "invite.revoke",
    "credentials",
    "credential.issue",
    "credential.revoke",
    "connector.save",
    "connector.remove",
    "connector.channels",
    "channel.save",
    "channel.remove",
    "channel.test",
    "link.code",
    "link.remove",
];
/// Only a person who is an owner may use these.
const OWNER: &[&str] = &["person.remove", "connector.save", "connector.remove"];
/// The most open sessions that one person can have. See [`end_forgotten`].
const MAX_SESSIONS: i64 = 100;

/// A text parameter. Empty if it is missing.
pub fn str_of<'a>(p: &'a Value, name: &str) -> &'a str {
    p[name].as_str().unwrap_or("")
}
/// A text parameter that the caller must give.
pub fn need<'a>(p: &'a Value, name: &str) -> OpResult<&'a str> {
    match p[name].as_str() {
        Some(s) if !s.trim().is_empty() => Ok(s),
        _ => Err(invalid(format!("'{name}' is missing"))),
    }
}
pub fn need_id(p: &Value) -> OpResult<i64> {
    p["id"].as_i64().ok_or_else(|| invalid("'id' is missing"))
}
fn limit(p: &Value, default: i64) -> i64 {
    p["limit"].as_i64().unwrap_or(default).clamp(1, 200)
}

impl Board {
    /// Run one operation. This checks the caller and then does the work in one transaction, so an operation
    /// happens completely or not at all.
    pub fn call(&self, a: &Actor, op: &str, p: Value) -> OpResult {
        if !p.is_object() && !p.is_null() {
            return Err(invalid("the parameters are a JSON object"));
        }
        let a = &Actor { agent: a.agent.as_deref().map(text::agent), ..a.clone() };
        let role = self.read(|c| {
            Ok(c.query_row("SELECT role FROM people WHERE id = ?1 AND removed = 0", [&a.person], |r| {
                r.get::<_, String>(0)
            })
            .optional()?)
        })?;
        let role = role.ok_or_else(|| OpError::new("unauthorized", format!("{} is not on this board", a.person)))?;
        if a.kind != Kind::Human && HUMAN.contains(&op) {
            return Err(forbidden(format!(
                "only a person can do this ({op}): ask yours to, in the web UI or their terminal"
            )));
        }
        if role != "owner" && OWNER.contains(&op) {
            return Err(forbidden("only the board's owner can do this"));
        }
        let p = if p.is_null() { json!({}) } else { p };
        if !p.is_object() {
            return Err(invalid("parameters must be a JSON object"));
        }
        // These talk to Slack or Discord, so they run outside a transaction.
        match op {
            "connector.save" => return setup::connector_save(self, a, &p),
            "connector.channels" => return setup::connector_channels(self, &p),
            "channel.save" => return setup::channel_save(self, a, &p),
            "channel.test" => return setup::channel_test(self, &p),
            _ => {}
        }
        let url = self.public_url();
        self.op_tx(|c| {
            if a.kind == Kind::Agent {
                // An idle session that waits for messages is live, but it does not work on its claims.
                let idle = matches!(op, "session.wait" | "session.waiting") || p["idle"] == true;
                touch(c, a, !idle)?;
            }
            let project = p["project"].as_str().filter(|s| !s.is_empty());
            match op {
                "status" => status(c, a, project),
                "check" => {
                    let (repo, task) = task_of(&p)?;
                    let claim = match active(c, &repo, &task)? {
                        Some(id) => view::claim(c, id)?,
                        None => None,
                    };
                    Ok(json!({"claim": claim, "history": view::claim_history(c, &repo, &task)?}))
                }
                "claim" => claim(c, a, &p),
                "progress" => progress(c, a, &p),
                "done" => finish(c, a, &p, "done"),
                "release" => finish(c, a, &p, "released"),
                "review" => review(c, a, &p, "review"),
                "approve" => review(c, a, &p, "approval"),
                "claims" => {
                    let status = p["status"].as_str().unwrap_or("active");
                    Ok(view::claims(c, project, status, limit(&p, 100))?.into())
                }
                "send" => messages::send(c, a, &p),
                "messages" => messages::list(c, a, &p, limit(&p, 50)),
                "thread" => messages::thread(c, need_id(&p)?),
                "read" => messages::mark_read(c, a, &p),
                "inbox" => messages::inbox(c, a, p["peek"].as_bool().unwrap_or(false)),
                "projects" => Ok(view::projects(c)?.into()),
                "project.save" => setup::project_save(c, a, &p),
                "project.remove" => setup::project_remove(c, a, need(&p, "id")?),
                "repo.save" => setup::repo_save(c, a, &p),
                "repo.remove" => setup::repo_remove(c, a, need(&p, "name")?),
                "rules" => Ok(view::rules(c, project)?.into()),
                "rules.text" => Ok(json!({"text": rules::for_agents(c, project)?})),
                "rule.save" => rules::save(c, a, &p),
                "rule.remove" => rules::remove(c, a, need_id(&p)?),
                "rule.presets" => Ok(rules::presets()),
                "rule.preset" => rules::add_preset(c, a, need(&p, "id")?, &p["project"]),
                "people" => Ok(view::people(c)?.into()),
                "person.save" => auth::person_save(c, a, &role, &p),
                "person.remove" => auth::person_remove(c, a, need(&p, "id")?),
                "away" => auth::away(c, a, &p),
                "activity" => Ok(view::activity(c, project, p["before"].as_i64(), limit(&p, 100))?.into()),
                "invites" => auth::invites(c),
                "invite.create" => auth::invite_create(c, a, &role, &p, url.as_deref()),
                "invite.revoke" => auth::invite_revoke(c, a, need_id(&p)?),
                "credentials" => auth::credentials(c, a, &role),
                "credential.issue" => auth::credential_issue(c, a, &p),
                "credential.revoke" => auth::credential_revoke(c, a, &role, need_id(&p)?),
                "connectors" => setup::connectors(c),
                "channels" => Ok(setup::channels(c)?.into()),
                "connector.remove" => setup::connector_remove(c, a, need(&p, "kind")?),
                "channel.remove" => setup::channel_remove(c, a, need_id(&p)?),
                "link.code" => setup::link_code(c, a),
                "link.remove" => setup::link_remove(c, a, &role, &p),
                "session.start" => session_start(c, a, &p),
                "session.beat" => session_beat(c, a, p["active"].as_bool().unwrap_or(false)),
                "session.wait" => session_wait(c, a),
                "session.waiting" => session_waiting(c, a, &p),
                "session.end" => session_end(c, a),
                _ => Err(not_found(format!("no operation '{op}'"))),
            }
        })
    }
}

fn task_of(p: &Value) -> OpResult<(String, String)> {
    Ok((text::repo(need(p, "repo")?)?, text::task(need(p, "task")?)?))
}

/// The active claim on a task, if there is one.
pub fn active(c: &Connection, repo: &str, task: &str) -> OpResult<Option<i64>> {
    Ok(c.prepare_cached(
        "SELECT id FROM claims WHERE repo = ?1 COLLATE NOCASE AND task = ?2 COLLATE NOCASE AND status = 'active'",
    )?
    .query_row([repo, task], |r| r.get(0))
    .optional()?)
}

/// Everything that the first screen of the web UI shows, in one call.
fn status(c: &Connection, a: &Actor, project: Option<&str>) -> OpResult {
    Ok(json!({"claims": view::claims(c, project, "active", 200)?, "people": view::people(c)?,
        "projects": view::projects(c)?, "waiting": messages::waiting(c, a, project)?,
        "recent": view::activity(c, project, None, 12)?}))
}

// --- Sessions ---------------------------------------------------------------------------

/// Start a session. If the board knows it already, for example after a restart of the agent, this continues
/// it.
fn session_start(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let Some(id) = &a.session else { return Err(invalid("a session needs an id")) };
    let repo = p["repo"].as_str().and_then(|r| text::repo(r).ok());
    let project = match &repo {
        Some(r) => view::project_of(c, r)?,
        None => None,
    };
    let agent = text::line(a.agent.as_deref().unwrap_or("agent"), 40);
    let live = is_live(c, id)?;
    c.execute(
        "INSERT INTO sessions (id, person, agent, repo, project, started, seen) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
         ON CONFLICT (id) DO UPDATE SET agent = ?3, repo = coalesce(?4, repo), project = coalesce(?5, project),
           seen = ?6, ended = NULL",
        params![id, a.person, agent, repo, project, now()],
    )?;
    if live != Some(true) {
        end_forgotten(c, a)?;
    }
    if live.is_none() {
        changed(c, a, "session.started", project.as_deref(), repo.as_deref().unwrap_or(""))?;
    }
    Ok(json!({"id": id, "project": project, "repo": repo}))
}

/// Whether a session is open. `None` if the board does not know the session.
fn is_live(c: &Connection, id: &str) -> OpResult<Option<bool>> {
    Ok(c.prepare_cached("SELECT ended IS NULL FROM sessions WHERE id = ?1")?
        .query_row([id], |r| r.get(0))
        .optional()?)
}

/// End the oldest sessions of a person if more than `MAX_SESSIONS` are open. Nobody runs that many at once,
/// so these sessions stopped without a message to us. The caller's own session stays open.
fn end_forgotten(c: &Connection, a: &Actor) -> OpResult<()> {
    c.execute(
        "UPDATE sessions SET ended = ?1 WHERE person = ?2 AND ended IS NULL AND id NOT IN
           (SELECT id FROM sessions WHERE person = ?2 AND ended IS NULL
            ORDER BY id = ?4 DESC, seen DESC, started DESC, rowid DESC LIMIT ?3)",
        params![now(), a.person, MAX_SESSIONS, a.session],
    )?;
    Ok(())
}

/// Record that a session is alive. `active` means that it works again.
fn session_beat(c: &Connection, a: &Actor, active: bool) -> OpResult {
    let live = is_live(c, a.session.as_deref().unwrap_or(""))?;
    // A session that works needs no waiter. A new number tells the old waiter to stop.
    let n = c.execute(
        "UPDATE sessions SET seen = ?1, ended = NULL, waiter = waiter + ?2 WHERE id = ?3 AND person = ?4",
        params![now(), active, a.session, a.person],
    )?;
    if n == 0 {
        return Err(not_found("no such session"));
    }
    if live == Some(false) {
        end_forgotten(c, a)?;
    }
    Ok(json!({}))
}

/// Start to wait for messages for an idle session. The waiter gets a number, and only the newest number
/// counts. So each session has one waiter.
fn session_wait(c: &Connection, a: &Actor) -> OpResult {
    session_beat(c, a, true)?;
    let turn: i64 = c.query_row("SELECT waiter FROM sessions WHERE id = ?1", [&a.session], |r| r.get(0))?;
    Ok(json!({"turn": turn}))
}

/// Must the waiter with this number continue? The answer is no if there is a newer waiter or the session
/// ended.
fn session_waiting(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let now_at: Option<(i64, bool)> = c
        .query_row("SELECT waiter, ended IS NOT NULL FROM sessions WHERE id = ?1", [&a.session], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    Ok(json!({"wait": now_at == Some((p["turn"].as_i64().unwrap_or(-1), false))}))
}

fn session_end(c: &Connection, a: &Actor) -> OpResult {
    if let Some(id) = &a.session {
        let n = c.execute(
            "UPDATE sessions SET ended = ?1 WHERE id = ?2 AND person = ?3 AND ended IS NULL",
            params![now(), id, a.person],
        )?;
        if n > 0 {
            changed(c, a, "session.ended", None, "")?;
        }
    }
    Ok(json!({}))
}

/// Any call from a session shows that it is alive. If the session works, this also keeps its claims from
/// becoming stale. Agents call often, so we write this at most every 20 seconds.
fn touch(c: &Connection, a: &Actor, working: bool) -> OpResult<()> {
    let Some(id) = &a.session else { return Ok(()) };
    let owner: Option<String> =
        c.prepare_cached("SELECT person FROM sessions WHERE id = ?1")?.query_row([id], |r| r.get(0)).optional()?;
    if owner.is_some_and(|p| p != a.person) {
        return Err(forbidden("this session belongs to someone else"));
    }
    let t = now();
    let n = c
        .prepare_cached("UPDATE sessions SET seen = ?1 WHERE id = ?2 AND person = ?3 AND seen < ?1 - 20")?
        .execute(params![t, id, a.person])?;
    if n > 0 && working {
        c.prepare_cached("UPDATE claims SET updated = ?1 WHERE session = ?2 AND person = ?3 AND status = 'active'")?
            .execute(params![t, id, a.person])?;
    }
    Ok(())
}

/// Whether a session is live. An open session that was silent for `LIVE_SECS` is not.
pub fn session_live(c: &Connection, id: &str) -> OpResult<bool> {
    Ok(c.prepare_cached("SELECT EXISTS (SELECT 1 FROM sessions WHERE id = ?1 AND ended IS NULL AND seen > ?2)")?
        .query_row(params![id, now() - LIVE_SECS], |r| r.get(0))?)
}

// --- Claims -----------------------------------------------------------------------------

/// What the operations need to know about a claim.
struct Held {
    id: i64,
    person: String,
    session: Option<String>,
    project: Option<String>,
    updated: i64,
    thread: Option<i64>,
    key: String,
}

fn held(c: &Connection, id: i64) -> OpResult<Held> {
    Ok(c.query_row("SELECT * FROM claims WHERE id = ?1", [id], |r| {
        Ok(Held {
            id,
            person: r.get("person")?,
            session: r.get("session")?,
            project: r.get("project")?,
            updated: r.get("updated")?,
            thread: r.get("thread")?,
            key: text::key(&r.get::<_, String>("repo")?, &r.get::<_, String>("task")?),
        })
    })?)
}

/// The caller in words, such as "ada's claude".
fn who(a: &Actor) -> String {
    match (a.kind, &a.agent) {
        (Kind::Agent, Some(agent)) => format!("{}'s {agent}", a.person),
        (Kind::Agent, None) => format!("{}'s agent", a.person),
        _ => a.person.clone(),
    }
}

/// The answer of the claim operations: the claim as it is now, and the warnings of the house rules.
fn with_warnings(c: &Connection, id: i64, warnings: Vec<String>) -> OpResult {
    Ok(json!({"claim": view::claim(c, id)?, "warnings": warnings}))
}

/// Take a task. If the task already has a holder, the error is `taken`, unless the caller asks for a
/// takeover. A person may take over any task. An agent may take over a claim of its own session, a stale
/// claim, or a claim of the same person that no live session holds.
fn claim(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let (repo, task) = task_of(p)?;
    let key = text::key(&repo, &task);
    // Keep this on one line, because agents read it in lists. A second line could look like the board's own
    // words.
    let what = text::line(need(p, "what")?, 500);
    let plain = text::line(str_of(p, "plain"), 200);
    text::no_secrets(&what)?;
    text::no_secrets(&plain)?;
    let project = view::project_of(c, &repo)?;
    let takeover = p["takeover"].as_bool().unwrap_or(false);
    let old = active(c, &repo, &task)?.map(|id| held(c, id)).transpose()?;
    let mut warnings = vec![];
    if let Some(old) = &old {
        if !takeover {
            let taken = view::claim(c, old.id)?.unwrap_or(Value::Null);
            let message = format!("{key} is taken: {} has it", old.person);
            return Err(OpError::new("taken", message).with(taken));
        }
        let gone = now() - old.updated >= STALE_SECS;
        let mine = old.person == a.person && !matches!(&old.session, Some(s) if session_live(c, s)?);
        let same = old.person == a.person && old.session.is_some() && old.session == a.session;
        if a.kind == Kind::Agent && !gone && !mine && !same {
            return Err(forbidden(format!(
                "{} is still working on {key}. A person can take it over (agentboard claim {key} … --takeover), or ask {} first",
                old.person, old.person
            )));
        }
        if !same {
            let check =
                Check { event: "takeover", project: project.as_deref(), key: &key, claim: Some(old.id), text: &what };
            warnings.extend(rules::gate(c, a, &check)?);
        }
        c.execute(
            "UPDATE claims SET status = 'released', finished = ?1, summary = ?2 WHERE id = ?3",
            params![now(), format!("taken over by {}", who(a)), old.id],
        )?;
        note(c, a, old, &format!("Taken over by {}", who(a)), true)?;
        let text = format!("{key}, from {}", old.person);
        event(
            c,
            a,
            NewEvent {
                kind: "claim.takeover",
                project: project.as_deref(),
                text: &text,
                claim: Some(old.id),
                message: None,
            },
        )?;
    }
    let check = Check { event: "claim", project: project.as_deref(), key: &key, claim: None, text: &what };
    warnings.extend(rules::gate(c, a, &check)?);
    let inserted = c.execute(
        "INSERT INTO claims (repo, task, project, person, agent, session, what, plain, started, updated)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, nullif(?8, ''), ?9, ?9)",
        params![repo, task, project, a.person, a.agent, a.session, what, plain, now()],
    );
    // The check above and this insert are in one transaction, so this error should not happen. The unique
    // index guarantees one holder even if this code has a bug.
    if let Err(rusqlite::Error::SqliteFailure(e, _)) = &inserted
        && e.code == rusqlite::ErrorCode::ConstraintViolation
    {
        return Err(OpError::new("taken", format!("{key} is taken")));
    }
    inserted?;
    let id = c.last_insert_rowid();
    let subject = if plain.is_empty() { text::line(&what, 200) } else { plain };
    let details = if subject == what { String::new() } else { what };
    let thread = post(
        c,
        a,
        NewMessage {
            kind: "task",
            audience: "people",
            project: project.clone(),
            subject: subject.clone(),
            details,
            claim: Some(id),
            ..Default::default()
        },
    )?;
    c.execute("UPDATE claims SET thread = ?1 WHERE id = ?2", [thread, id])?;
    let text = format!("{key}: {subject}");
    event(
        c,
        a,
        NewEvent {
            kind: "claim.started",
            project: project.as_deref(),
            text: &text,
            claim: Some(id),
            message: Some(thread),
        },
    )?;
    if project.is_none() {
        warnings.push(format!(
            "{repo} is in no project yet, so it shows under \"Everything\" (agentboard repo add {repo} --project <name>)"
        ));
    }
    with_warnings(c, id, warnings)
}

/// Add an update to the thread of a claim. `finished` means that the claim ended. Then chat sync also updates
/// its first post in chat.
fn note(c: &Connection, a: &Actor, claim: &Held, subject: &str, finished: bool) -> OpResult<()> {
    let Some(thread) = claim.thread else { return Ok(()) };
    let (subject, body, details) = text::split_message(subject);
    post(
        c,
        a,
        NewMessage {
            kind: "update",
            audience: "people",
            project: claim.project.clone(),
            subject,
            body,
            details,
            claim: Some(claim.id),
            thread: Some(thread),
            reply_to: Some(thread),
            ..Default::default()
        },
    )?;
    if finished {
        messages::redraw(c, thread)?;
    }
    Ok(())
}

/// The claim on a task, if the caller's person holds it. Any session of that person may work on it.
fn mine(c: &Connection, a: &Actor, repo: &str, task: &str) -> OpResult<Held> {
    let key = text::key(repo, task);
    let id = active(c, repo, task)?.ok_or_else(|| not_found(format!("nobody holds {key}: claim it first")))?;
    let h = held(c, id)?;
    if h.person != a.person {
        return Err(forbidden(format!("{key} is held by {}, not {}", h.person, a.person)));
    }
    Ok(h)
}

fn progress(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let (repo, task) = task_of(p)?;
    let text = text::clip(text::clean(need(p, "note")?).trim(), 4000);
    text::no_secrets(&text)?;
    let h = mine(c, a, &repo, &task)?;
    let check = Check { event: "progress", project: h.project.as_deref(), key: &h.key, claim: Some(h.id), text: &text };
    let warnings = rules::gate(c, a, &check)?;
    // If another session of the same person reports progress, the claim moves to that session.
    c.execute(
        "UPDATE claims SET updated = ?1, note = ?2, session = coalesce(?3, session), agent = coalesce(?4, agent) WHERE id = ?5",
        params![now(), text::line(&text, 300), a.session, a.agent, h.id],
    )?;
    note(c, a, &h, &text, false)?;
    let line = format!("{}: {}", h.key, text::line(&text, 200));
    event(
        c,
        a,
        NewEvent {
            kind: "claim.progress",
            project: h.project.as_deref(),
            text: &line,
            claim: Some(h.id),
            message: h.thread,
        },
    )?;
    with_warnings(c, h.id, warnings)
}

/// End a claim as `done` or `released`. With `force`, a person may release the claim of another person.
fn finish(c: &Connection, a: &Actor, p: &Value, status: &str) -> OpResult {
    let (repo, task) = task_of(p)?;
    let done = status == "done";
    let text = text::clip(text::clean(str_of(p, if done { "summary" } else { "reason" })).trim(), 4000);
    text::no_secrets(&text)?;
    let key = text::key(&repo, &task);
    let id = active(c, &repo, &task)?.ok_or_else(|| not_found(format!("nobody holds {key}")))?;
    let h = held(c, id)?;
    let force = p["force"].as_bool().unwrap_or(false);
    if h.person != a.person && !(force && !done && a.kind == Kind::Human) {
        let hint = if done { "" } else { "; a person can release it with --force" };
        return Err(forbidden(format!("{key} is held by {}, not {}{hint}", h.person, a.person)));
    }
    let on = if done { "done" } else { "release" };
    let check = Check { event: on, project: h.project.as_deref(), key: &key, claim: Some(id), text: &text };
    let warnings = rules::gate(c, a, &check)?;
    c.execute(
        "UPDATE claims SET status = ?1, finished = ?2, updated = ?2, summary = nullif(?3, '') WHERE id = ?4",
        params![status, now(), text, id],
    )?;
    let head = if done { "Done" } else { "Put back" };
    let line = if text.is_empty() { head.to_string() } else { format!("{head}: {text}") };
    note(c, a, &h, &line, true)?;
    let kind = if done { "claim.done" } else { "claim.released" };
    let line = if text.is_empty() { key } else { format!("{key}: {}", text::line(&text, 200)) };
    event(c, a, NewEvent { kind, project: h.project.as_deref(), text: &line, claim: Some(id), message: h.thread })?;
    with_warnings(c, id, warnings)
}

/// Record a verdict on a claimed task. `kind` is `review` or `approval`. Only a person can give an approval.
fn review(c: &Connection, a: &Actor, p: &Value, kind: &str) -> OpResult {
    let (repo, task) = task_of(p)?;
    let key = text::key(&repo, &task);
    let yes = "approve";
    let no = if kind == "review" { "changes" } else { "reject" };
    let verdict = need(p, "verdict")?;
    if verdict != yes && verdict != no {
        return Err(invalid(format!("the verdict is '{yes}' or '{no}'")));
    }
    let text = text::clip(text::clean(str_of(p, "note")).trim(), 4000);
    text::no_secrets(&text)?;
    let id = active(c, &repo, &task)?.ok_or_else(|| not_found(format!("nobody holds {key}")))?;
    let h = held(c, id)?;
    // The session that holds a task can't review it. Another session of the same person can, so one person
    // with several agents can still get a second opinion. A person may approve the work of their own agents,
    // and also a task that they hold themselves.
    let claimed_by: Option<String> = c.query_row("SELECT agent FROM claims WHERE id = ?1", [id], |r| r.get(0))?;
    let own = h.person == a.person
        && match a.kind {
            Kind::Agent => a.session.is_none() || a.session == h.session,
            _ => kind == "review" && h.session.is_none() && claimed_by.is_none(),
        };
    if own {
        return Err(forbidden(format!("whoever holds {key} can't review it: ask another session or person")));
    }
    c.execute(
        "INSERT INTO reviews (claim, kind, person, actor, session, verdict, note, ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![id, kind, a.person, a.kind.as_str(), a.session, verdict, text, now()],
    )?;
    let head = match (kind, verdict == yes) {
        ("review", true) => "Reviewed, looks good",
        ("review", false) => "Reviewed, needs changes",
        (_, true) => "Approved",
        (_, false) => "Not approved",
    };
    let line = if text.is_empty() { head.to_string() } else { format!("{head}: {text}") };
    let (subject, body, details) = text::split_message(&line);
    // Other updates are for people. This one goes to the session that holds the task.
    let message = post(
        c,
        a,
        NewMessage {
            kind: "reply",
            audience: "all",
            project: h.project.clone(),
            to: Some(h.person.clone()),
            to_session: h.session.clone(),
            subject,
            body,
            details,
            claim: Some(id),
            thread: h.thread,
            reply_to: h.thread,
            ..Default::default()
        },
    )?;
    let line = format!("{key}: {head}");
    event(
        c,
        a,
        NewEvent {
            kind: "claim.reviewed",
            project: h.project.as_deref(),
            text: &line,
            claim: Some(id),
            message: Some(message),
        },
    )?;
    with_warnings(c, id, vec![])
}
