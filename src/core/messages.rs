//! Messages: sending, threads, who sees what, read receipts.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::ops::{active, need, session_live, str_of};
use super::{Actor, Kind, NewEvent, OpResult, event, invalid, not_found, now, rules, text, view};

/// A message that is ready to store. `kind` is its type: `ask`, `request`, `fyi`, `alert` or `reply`. The
/// board's own notes about a claim have the types `task` and `update`.
#[derive(Default)]
pub struct NewMessage {
    pub kind: &'static str,
    /// `agents`, `people` or `all`.
    pub audience: &'static str,
    pub project: Option<String>,
    pub to: Option<String>,
    pub to_session: Option<String>,
    pub thread: Option<i64>,
    pub reply_to: Option<i64>,
    pub subject: String,
    pub body: String,
    pub details: String,
    pub options: Vec<String>,
    pub claim: Option<i64>,
}

/// Store a message and queue it for the project's chat channels.
pub fn post(c: &Connection, a: &Actor, m: NewMessage) -> OpResult<i64> {
    c.prepare_cached(
        "INSERT INTO messages (ts, project, thread, reply_to, type, audience, to_person, to_session, from_person, from_kind,
           from_agent, from_session, via, subject, body, details, options, claim)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
    )?
    .execute(params![
        now(), m.project, m.thread, m.reply_to, m.kind, m.audience, m.to, m.to_session, a.person, a.kind.as_str(), a.agent,
        a.session, a.via, m.subject, m.body, m.details, json!(m.options).to_string(), m.claim
    ])?;
    let id = c.last_insert_rowid();
    if m.thread.is_none() {
        c.execute("UPDATE messages SET thread = id WHERE id = ?1", [id])?;
    }
    // This message comes from chat. Record its post, so that the code below does not queue it for the same
    // channel.
    if let Some(o) = &a.origin {
        c.execute(
            "INSERT INTO deliveries (message, channel, external_id, external_thread, status) VALUES (?1, ?2, ?3, ?4, 'sent')",
            params![id, o.channel, o.external_id, o.external_thread],
        )?;
    }
    // The message goes to the channels of its project. If the project has none, it goes to the channels for
    // all projects. A thread stays in the channels where it started, even if the channels of the project
    // change.
    c.prepare_cached(
        "INSERT OR IGNORE INTO deliveries (message, channel)
         SELECT ?1, ch.id FROM channels ch WHERE ch.enabled = 1 AND CASE
           WHEN EXISTS (SELECT 1 FROM deliveries d WHERE d.message = ?3)
             THEN ch.id IN (SELECT channel FROM deliveries WHERE message = ?3)
           WHEN EXISTS (SELECT 1 FROM channels WHERE enabled = 1 AND project = ?2) THEN ch.project = ?2
           ELSE ch.project IS NULL END",
    )?
    .execute(params![id, m.project, m.thread])?;
    Ok(id)
}

/// Tell chat sync that a message changed, so that it updates the post in chat.
pub fn redraw(c: &Connection, id: i64) -> OpResult<()> {
    c.execute("UPDATE deliveries SET edit = 1 WHERE message = ?1", [id])?;
    Ok(())
}

/// What we need to know about a message to store a reply to it.
struct Parent {
    id: i64,
    thread: i64,
    kind: String,
    audience: String,
    project: Option<String>,
    to: Option<String>,
    from: String,
    from_kind: String,
    from_session: Option<String>,
    answered: bool,
    claim: Option<i64>,
}

fn parent(c: &Connection, id: i64) -> OpResult<Parent> {
    c.query_row("SELECT * FROM messages WHERE id = ?1", [id], |r| {
        Ok(Parent {
            id,
            thread: r.get::<_, Option<i64>>("thread")?.unwrap_or(id),
            kind: r.get("type")?,
            audience: r.get("audience")?,
            project: r.get("project")?,
            to: r.get("to_person")?,
            from: r.get("from_person")?,
            from_kind: r.get("from_kind")?,
            from_session: r.get("from_session")?,
            answered: r.get::<_, Option<i64>>("answered_by")?.is_some(),
            claim: r.get("claim")?,
        })
    })
    .optional()?
    .ok_or_else(|| not_found(format!("no message #{id}")))
}

/// Check a message and store it. The sender can leave out many parameters. This then takes them from the
/// message that it answers, the task that it names, or the sender's session.
pub fn send(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let (subject, body, details) = match p["text"].as_str() {
        Some(t) => text::split_message(t),
        None => {
            let (body, below) = text::split_details(&text::clean(str_of(p, "body")));
            let details = text::clean(str_of(p, "details")).trim().to_string();
            let details = if details.is_empty() { below } else { details };
            (text::line(need(p, "subject")?, 200), body, details)
        }
    };
    if subject.is_empty() {
        return Err(invalid("the message is empty"));
    }
    if body.len() + details.len() > 40_000 {
        return Err(invalid("the message is too long (40 KB at most); link to it instead"));
    }
    for part in [&subject, &body, &details] {
        text::no_secrets(part)?;
    }
    let options: Vec<String> = match &p["options"] {
        Value::Array(list) => {
            list.iter().filter_map(Value::as_str).map(|o| text::line(o, 80)).filter(|o| !o.is_empty()).collect()
        }
        _ => vec![],
    };
    for o in &options {
        text::no_secrets(o)?;
    }
    if options.len() == 1 || options.len() > 9 {
        return Err(invalid("give 2 to 9 options, or none"));
    }
    let re = p["re"].as_i64().map(|id| parent(c, id)).transpose()?;
    let kind = match p["type"].as_str() {
        Some("ask") => "ask",
        Some("request") => "request",
        Some("fyi") => "fyi",
        Some("alert") => "alert",
        Some("reply") if re.is_some() => "reply",
        None if re.is_some() => "reply",
        None if !options.is_empty() || subject.ends_with('?') => "ask",
        None => "fyi",
        Some(_) => return Err(invalid("a message's type is ask, request, fyi or alert (reply needs 're')")),
    };
    let mut m = NewMessage { kind, subject, body, details, options, ..Default::default() };
    m.audience = match p["for"].as_str() {
        Some("agents") => "agents",
        Some("people") => "people",
        Some("all") => "all",
        Some(_) => return Err(invalid("'for' is agents, people or all")),
        None if !m.options.is_empty() => "people", // only a person chooses an option
        None => "all",
    };
    m.to = match p["to"].as_str() {
        Some(t) if !t.is_empty() => Some(known_person(c, t)?),
        _ => None,
    };
    m.project = rules::project_or_all(c, &p["project"])?;
    if let Some(r) = &re {
        m.thread = Some(r.thread);
        m.reply_to = Some(r.id);
        m.claim = r.claim;
        m.project = r.project.clone();
        address_reply(c, a, p, r, &mut m)?;
    }
    if m.claim.is_none() {
        m.claim = claim_of(c, p, &m)?;
    }
    if m.project.is_none()
        && let Some(claim) = m.claim
    {
        m.project = c.query_row("SELECT project FROM claims WHERE id = ?1", [claim], |r| r.get(0))?;
    }
    if m.project.is_none()
        && let Some(s) = &a.session
    {
        // The message of an agent belongs to the project where the agent works, unless the agent names
        // another one.
        m.project = c.query_row("SELECT project FROM sessions WHERE id = ?1", [s], |r| r.get(0)).optional()?.flatten();
    }
    let (project, claim, subject, to) = (m.project.clone(), m.claim, m.subject.clone(), m.to.clone());
    let id = post(c, a, m)?;
    // The sender knows their own message, and also the message that it answers. So both count as read.
    receipt(c, a, id)?;
    if let Some(r) = &re {
        receipt(c, a, r.id)?;
        answer(c, a, r, id)?;
    }
    let text = match &to {
        Some(t) => format!("to {t}: {subject}"),
        None => subject,
    };
    event(c, a, NewEvent { kind: "message.sent", project: project.as_deref(), text: &text, claim, message: Some(id) })?;
    Ok(view::message(c, id)?.unwrap_or(Value::Null))
}

fn known_person(c: &Connection, name: &str) -> OpResult<String> {
    let id = text::handle(name)?;
    let there: bool =
        c.query_row("SELECT EXISTS (SELECT 1 FROM people WHERE id = ?1 AND removed = 0)", [&id], |r| r.get(0))?;
    if there {
        return Ok(id);
    }
    let known: Vec<String> =
        c.prepare("SELECT id FROM people WHERE removed = 0")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Err(not_found(format!("nobody called '{id}' is on this board (there are: {})", known.join(", "))))
}

/// Decide who a reply is for. Usually that is the writer of the message. In the thread of a task, it is the
/// holder of the task. If people reply to their own message, the reply goes to the same people as that
/// message.
fn address_reply(c: &Connection, a: &Actor, p: &Value, r: &Parent, m: &mut NewMessage) -> OpResult<()> {
    let own =
        r.from == a.person && r.from_kind == a.kind.as_str() && (a.kind != Kind::Agent || r.from_session == a.session);
    let explicit = p["for"].is_string();
    if matches!(r.kind.as_str(), "task" | "update") {
        if let Some(claim) = r.claim {
            let (person, session, agent): (String, Option<String>, Option<String>) =
                c.query_row("SELECT person, session, agent FROM claims WHERE id = ?1", [claim], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
            if session != a.session || a.session.is_none() {
                m.to.get_or_insert(person);
                m.to_session = session;
                if !explicit {
                    m.audience = if agent.is_some() { "all" } else { "people" };
                }
            }
        }
        return Ok(());
    }
    if own {
        if m.to.is_none() {
            m.to = r.to.clone();
        }
        if !explicit {
            m.audience = match r.audience.as_str() {
                "agents" => "agents",
                "people" => "people",
                _ => "all",
            };
        }
    } else {
        if m.to.is_none() {
            m.to = Some(r.from.clone());
        }
        if m.to.as_deref() == Some(r.from.as_str()) {
            m.to_session = r.from_session.clone();
        }
        if !explicit {
            m.audience = if r.from_kind == "agent" { "agents" } else { "people" };
        }
    }
    Ok(())
}

/// The active claim that a message is about. This is the one in `task`, or else a claim whose key is in the
/// text.
fn claim_of(c: &Connection, p: &Value, m: &NewMessage) -> OpResult<Option<i64>> {
    if p["task"].is_object() {
        let (repo, task) = (text::repo(need(&p["task"], "repo")?)?, text::task(need(&p["task"], "task")?)?);
        return match active(c, &repo, &task)? {
            Some(id) => Ok(Some(id)),
            None => Err(not_found(format!("nobody holds {}", text::key(&repo, &task)))),
        };
    }
    let whole = format!("{}\n{}\n{}", m.subject, m.body, m.details);
    if !whole.contains(['#', '/']) {
        return Ok(None);
    }
    let mut q = c.prepare_cached("SELECT id, repo, task FROM claims WHERE status = 'active' ORDER BY id DESC")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        if text::names(&whole, &text::key(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?)) {
            return Ok(Some(r.get(0)?));
        }
    }
    Ok(None)
}

/// Mark the question as answered, if this reply comes from somebody who may answer it. A later reply changes
/// nothing.
fn answer(c: &Connection, a: &Actor, r: &Parent, reply: i64) -> OpResult<()> {
    // Any reply in a thread can answer the question that started the thread.
    let question = if matches!(r.kind.as_str(), "ask" | "request") { None } else { Some(parent(c, r.thread)?) };
    let q = question.as_ref().unwrap_or(r);
    if !matches!(q.kind.as_str(), "ask" | "request") || q.answered {
        return Ok(());
    }
    let asker =
        q.from == a.person && q.from_kind == a.kind.as_str() && (a.kind == Kind::Human || q.from_session == a.session);
    let addressed = q.to.as_ref().is_none_or(|t| *t == a.person);
    let right_kind = match q.audience.as_str() {
        "people" => a.kind == Kind::Human,
        _ => true, // a person may always answer for their agents
    };
    if asker || !addressed || !right_kind {
        return Ok(());
    }
    c.execute("UPDATE messages SET answered_by = ?1 WHERE id = ?2", [reply, q.id])?;
    redraw(c, q.id)?;
    event(
        c,
        a,
        NewEvent {
            kind: "message.answered",
            project: q.project.as_deref(),
            text: "",
            claim: q.claim,
            message: Some(q.id),
        },
    )
}

// --- Reading ----------------------------------------------------------------------------

/// Record that the caller read a message. Returns `false` if the board already knew that.
fn receipt(c: &Connection, a: &Actor, id: i64) -> OpResult<bool> {
    let n = c
        .prepare_cached(
            "INSERT OR IGNORE INTO reads (message, person, kind, session, agent, ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![id, a.person, a.kind.as_str(), a.session.as_deref().unwrap_or(""), a.agent, now()])?;
    Ok(n > 0)
}

/// The `read` operation. It skips messages that don't exist.
pub fn mark_read(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let ids: Vec<i64> = p["ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).take(500).collect();
    let mut n = 0;
    for id in &ids {
        let project: Option<Option<String>> =
            c.query_row("SELECT project FROM messages WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        let Some(project) = project else { continue };
        if receipt(c, a, *id)? {
            n += 1;
            event(
                c,
                a,
                NewEvent {
                    kind: "message.read",
                    project: project.as_deref(),
                    text: "",
                    claim: None,
                    message: Some(*id),
                },
            )?;
        }
    }
    Ok(json!({"read": n}))
}

/// The whole thread of a message. The message can be any one in it.
pub fn thread(c: &Connection, id: i64) -> OpResult {
    let root = parent(c, id)?.thread;
    let ids: Vec<i64> = c
        .prepare_cached("SELECT id FROM messages WHERE thread = ?1 AND id != ?1 ORDER BY id")?
        .query_map([root], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(json!({"root": view::message(c, root)?, "replies": view::messages(c, &ids)?}))
}

/// Open questions from the last two weeks that the caller can answer, newest first. A person gets the
/// questions for people, and an agent gets the ones for agents.
pub fn waiting(c: &Connection, a: &Actor, project: Option<&str>) -> OpResult<Vec<Value>> {
    let audience = if a.kind == Kind::Human { "people" } else { "agents" };
    let ids: Vec<i64> = c
        .prepare_cached(
            "SELECT id FROM messages WHERE type IN ('ask', 'request') AND answered_by IS NULL
               AND audience IN (?1, 'all') AND (to_person IS NULL OR to_person = ?2)
               AND NOT (from_person = ?2 AND from_kind = ?3)
               AND (?4 IS NULL OR project = ?4 OR project IS NULL) AND ts > ?5 ORDER BY id DESC LIMIT 50",
        )?
        .query_map(params![audience, a.person, a.kind.as_str(), project, now() - 14 * 86400], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(view::messages(c, &ids)?)
}

/// The threads, each as its first message, with the latest activity first.
pub fn list(c: &Connection, a: &Actor, p: &Value, limit: i64) -> OpResult {
    let project = p["project"].as_str().filter(|s| !s.is_empty());
    let filter = match p["filter"].as_str().unwrap_or("all") {
        "waiting" => return Ok(waiting(c, a, project)?.into()),
        "tasks" => "AND root.type = 'task'",
        "talk" => {
            "AND (root.type != 'task' OR EXISTS (SELECT 1 FROM messages r WHERE r.thread = root.id AND r.type = 'reply'))"
        }
        "all" => "",
        _ => return Err(invalid("the filter is all, waiting, tasks or talk")),
    };
    // The next page starts below the `last.id` of the last thread on this one. The caller sends that as `before`.
    let sql = format!(
        "SELECT m.thread, max(m.id) AS last, max(m.ts) FROM messages m JOIN messages root ON root.id = m.thread
         WHERE (?1 IS NULL OR root.project = ?1 OR root.project IS NULL) AND (?4 IS NULL OR root.claim = ?4) {filter}
         GROUP BY m.thread HAVING ?2 IS NULL OR last < ?2 ORDER BY last DESC LIMIT ?3"
    );
    let claim = match &p["claim"] {
        Value::Null => None,
        v => Some(v.as_i64().ok_or_else(|| invalid("'claim' is the id of a claim"))?),
    };
    let rows: Vec<(i64, i64, i64)> = c
        .prepare_cached(&sql)?
        .query_map(params![project, p["before"].as_i64(), limit, claim], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut out = vec![];
    for (root, last, ts) in rows {
        if let Some(mut m) = view::message(c, root)? {
            m["last"] = json!({"id": last, "ts": ts});
            out.push(m);
        }
    }
    Ok(Value::Array(out))
}

/// What is new for the caller. docs/api.md has the rules under "Who sees a message". Without `peek`,
/// everything that this returns counts as read.
pub fn inbox(c: &Connection, a: &Actor, peek: bool) -> OpResult {
    let ids = match a.kind {
        Kind::Human => for_person(c, a)?,
        _ => for_session(c, a)?,
    };
    if !peek {
        for id in &ids {
            receipt(c, a, *id)?;
        }
        if !ids.is_empty() {
            event(
                c,
                a,
                NewEvent { kind: "message.read", project: None, text: "", claim: None, message: ids.last().copied() },
            )?;
        }
    }
    Ok(view::messages(c, &ids)?.into())
}

/// Unread messages for a person, from the last week. A message that the person read on one device is read on
/// all of them.
fn for_person(c: &Connection, a: &Actor) -> OpResult<Vec<i64>> {
    let mut q = c.prepare_cached(
        "SELECT id FROM messages m WHERE type NOT IN ('task', 'update') AND audience IN ('people', 'all')
           AND (to_person IS NULL OR to_person = ?1) AND NOT (from_person = ?1 AND from_kind = 'human') AND ts > ?2
           AND NOT EXISTS (SELECT 1 FROM reads r WHERE r.message = m.id AND r.person = ?1 AND r.kind = 'human')
         ORDER BY id LIMIT 100",
    )?;
    Ok(q.query_map(params![a.person, now() - 7 * 86400], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

/// Unread messages for one agent session, from the last day. A person can have many sessions, so this also
/// decides which session gets a message. The query leaves out what is read. The loop below leaves out
/// messages that another live session must get, because it was the target or holds the task.
fn for_session(c: &Connection, a: &Actor) -> OpResult<Vec<i64>> {
    let me = a.session.as_deref().unwrap_or("");
    let session: Option<(Option<String>, i64)> = c
        .prepare_cached("SELECT project, started FROM sessions WHERE id = ?1 AND person = ?2")?
        .query_row([me, &a.person], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let (project, started) = session.unwrap_or((None, now()));
    // A message is read if this session read it. A question or a reply needs only one agent, so it is also
    // read if any other session of this person read it. The same is true for messages from before this
    // session started. In both cases, we ignore the receipt of the session that sent the message. Otherwise
    // the other sessions of the person would never get it.
    let mut q = c.prepare_cached(
        "SELECT m.id, m.ts, m.type, m.project, m.to_person, m.to_session, cl.session, cl.person
         FROM messages m LEFT JOIN claims cl ON cl.id = m.claim AND cl.status = 'active'
         WHERE m.type NOT IN ('task', 'update') AND m.audience IN ('agents', 'all') AND m.ts > ?3
           AND (m.to_person IS NULL OR m.to_person = ?1)
           AND NOT (m.from_kind = 'agent' AND m.from_person = ?1 AND coalesce(m.from_session, '') = ?2)
           AND NOT EXISTS (SELECT 1 FROM reads r WHERE r.message = m.id AND r.person = ?1 AND r.kind = 'agent'
                 AND (r.session = ?2 OR ((m.type IN ('ask', 'request', 'reply') OR m.ts < ?4)
                      AND NOT (m.from_person = ?1 AND r.session = coalesce(m.from_session, '')))))
         ORDER BY m.id LIMIT 200",
    )?;
    let mut rows = q.query(params![a.person, me, now() - 86400, started])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let (id, kind): (i64, String) = (r.get(0)?, r.get(2)?);
        let (msg_project, to): (Option<String>, Option<String>) = (r.get(3)?, r.get(4)?);
        let (to_session, holder): (Option<String>, Option<String>) = (r.get(5)?, r.get(6)?);
        let mine = |s: &Option<String>| s.as_deref() == Some(me) && !me.is_empty();
        let theirs = |s: &Option<String>| -> OpResult<bool> {
            Ok(match s {
                Some(s) if s != me => session_live(c, s)?,
                _ => false,
            })
        };
        let addressed = mine(&to_session) || mine(&holder);
        if !addressed && kind != "alert" {
            let elsewhere = project.is_some() && msg_project.is_some() && project != msg_project;
            // This message is for another session. Leave it to that session while it is live.
            if theirs(&to_session)? || theirs(&holder)? || (elsewhere && to.is_none()) {
                continue;
            }
        }
        out.push(id);
    }
    Ok(out)
}
