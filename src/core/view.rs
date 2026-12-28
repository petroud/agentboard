//! The JSON objects of docs/api.md, from the database.
//!
//! One function makes each kind of object, so it looks the same in every answer.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};

use super::{LIVE_SECS, STALE_SECS, now, text};

type Sql<T> = rusqlite::Result<T>;

fn rows(c: &Connection, sql: &str, p: impl rusqlite::Params, f: impl FnMut(&Row) -> Sql<Value>) -> Sql<Vec<Value>> {
    c.prepare_cached(sql)?.query_map(p, f)?.collect()
}

pub fn session(r: &Row) -> Sql<Value> {
    let (seen, ended): (i64, Option<i64>) = (r.get("seen")?, r.get("ended")?);
    Ok(
        json!({"id": r.get::<_, String>("id")?, "person": r.get::<_, String>("person")?, "agent": r.get::<_, String>("agent")?,
        "project": r.get::<_, Option<String>>("project")?, "repo": r.get::<_, Option<String>>("repo")?,
        "started": r.get::<_, i64>("started")?, "seen": seen, "live": ended.is_none() && now() - seen < LIVE_SECS}),
    )
}

/// A person with their live sessions. `None` if there is no such person or they left the board.
pub fn person(c: &Connection, id: &str) -> Sql<Option<Value>> {
    let base = c
        .prepare_cached(
            "SELECT id, name, role, joined, away_since, away_note FROM people WHERE id = ?1 AND removed = 0",
        )?
        .query_row([id], |r| {
            let away = r
                .get::<_, Option<i64>>(4)?
                .map(|since| json!({"since": since, "note": r.get::<_, Option<String>>(5).ok().flatten()}));
            Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "role": r.get::<_, String>(2)?,
                "away": away, "joined": r.get::<_, i64>(3)?}))
        })
        .optional()?;
    let Some(mut p) = base else { return Ok(None) };
    p["sessions"] = Value::Array(rows(
        c,
        "SELECT * FROM sessions WHERE person = ?1 AND ended IS NULL AND seen > ?2 ORDER BY started",
        params![id, now() - LIVE_SECS],
        session,
    )?);
    Ok(Some(p))
}

pub fn people(c: &Connection) -> Sql<Vec<Value>> {
    let ids: Vec<String> = c
        .prepare_cached("SELECT id FROM people WHERE removed = 0 ORDER BY joined, id")?
        .query_map([], |r| r.get(0))?
        .collect::<Sql<_>>()?;
    Ok(ids.iter().map(|id| person(c, id)).collect::<Sql<Vec<_>>>()?.into_iter().flatten().collect())
}

pub fn channel(r: &Row) -> Sql<Value> {
    Ok(json!({"id": r.get::<_, i64>("id")?, "project": r.get::<_, Option<String>>("project")?,
        "connector": r.get::<_, String>("connector")?, "external": r.get::<_, String>("external")?,
        "name": r.get::<_, String>("name")?, "enabled": r.get::<_, bool>("enabled")?,
        "last_ok": r.get::<_, Option<i64>>("last_ok")?, "error": r.get::<_, Option<String>>("error")?}))
}

/// A project with its repos, its channels and the number of active claims.
pub fn project(c: &Connection, id: &str) -> Sql<Option<Value>> {
    let base = c
        .prepare_cached("SELECT id, name, about, github FROM projects WHERE id = ?1")?
        .query_row([id], |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "about": r.get::<_, String>(2)?,
                "github": r.get::<_, Option<String>>(3)?}))
        })
        .optional()?;
    let Some(mut p) = base else { return Ok(None) };
    p["repos"] = Value::Array(rows(c, "SELECT name, url FROM repos WHERE project = ?1 ORDER BY name", [id], |r| {
        Ok(json!({"name": r.get::<_, String>(0)?, "url": r.get::<_, Option<String>>(1)?}))
    })?);
    p["channels"] = Value::Array(rows(c, "SELECT * FROM channels WHERE project = ?1 ORDER BY id", [id], channel)?);
    p["claims"] = c
        .prepare_cached("SELECT count(*) FROM claims WHERE project = ?1 AND status = 'active'")?
        .query_row([id], |r| r.get::<_, i64>(0))?
        .into();
    Ok(Some(p))
}

pub fn projects(c: &Connection) -> Sql<Vec<Value>> {
    let ids: Vec<String> =
        c.prepare_cached("SELECT id FROM projects ORDER BY id")?.query_map([], |r| r.get(0))?.collect::<Sql<_>>()?;
    Ok(ids.iter().map(|id| project(c, id)).collect::<Sql<Vec<_>>>()?.into_iter().flatten().collect())
}

/// The project that a repo belongs to, if there is one.
pub fn project_of(c: &Connection, repo: &str) -> Sql<Option<String>> {
    c.prepare_cached("SELECT project FROM repos WHERE name = ?1 COLLATE NOCASE")?
        .query_row([repo], |r| r.get(0))
        .optional()
}

/// The web address of the issue for a numbered task. It is below the address of the repo, or else below the
/// project's GitHub owner.
fn task_url(c: &Connection, repo: &str, task: &str) -> Sql<Option<String>> {
    let Some(n) = task.strip_prefix('#') else { return Ok(None) };
    let found: Option<(Option<String>, Option<String>)> = c
        .prepare_cached(
            "SELECT r.url, p.github FROM repos r JOIN projects p ON p.id = r.project WHERE r.name = ?1 COLLATE NOCASE",
        )?
        .query_row([repo], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match found {
        Some((Some(url), _)) => Some(format!("{}/issues/{n}", url.trim_end_matches('/'))),
        Some((None, Some(owner))) => Some(format!("https://github.com/{owner}/{repo}/issues/{n}")),
        _ => None,
    })
}

/// A claim with its reviews.
pub fn claim(c: &Connection, id: i64) -> Sql<Option<Value>> {
    let base = c
        .prepare_cached("SELECT * FROM claims WHERE id = ?1")?
        .query_row([id], |r| {
            let (repo, task): (String, String) = (r.get("repo")?, r.get("task")?);
            let (status, updated): (String, i64) = (r.get("status")?, r.get("updated")?);
            Ok(json!({"id": id, "repo": repo, "task": task, "key": text::key(&repo, &task),
                "project": r.get::<_, Option<String>>("project")?, "person": r.get::<_, String>("person")?,
                "agent": r.get::<_, Option<String>>("agent")?, "session": r.get::<_, Option<String>>("session")?,
                "what": r.get::<_, String>("what")?, "plain": r.get::<_, Option<String>>("plain")?,
                "status": status, "stale": status == "active" && now() - updated >= STALE_SECS,
                "started": r.get::<_, i64>("started")?, "updated": updated, "finished": r.get::<_, Option<i64>>("finished")?,
                "summary": r.get::<_, Option<String>>("summary")?, "note": r.get::<_, Option<String>>("note")?,
                "thread": r.get::<_, Option<i64>>("thread")?}))
        })
        .optional()?;
    let Some(mut v) = base else { return Ok(None) };
    v["url"] = task_url(c, v["repo"].as_str().unwrap_or(""), v["task"].as_str().unwrap_or(""))?.into();
    v["reviews"] = Value::Array(rows(
        c,
        "SELECT kind, person, actor, verdict, note, ts FROM reviews WHERE claim = ?1 ORDER BY id",
        [id],
        |r| {
            Ok(
                json!({"kind": r.get::<_, String>(0)?, "person": r.get::<_, String>(1)?, "actor": r.get::<_, String>(2)?,
                "verdict": r.get::<_, String>(3)?, "note": r.get::<_, String>(4)?, "ts": r.get::<_, i64>(5)?}),
            )
        },
    )?);
    Ok(Some(v))
}

/// Claims, newest first. `status` is `active`, `closed` (done or released) or `all`.
pub fn claims(c: &Connection, project: Option<&str>, status: &str, limit: i64) -> Sql<Vec<Value>> {
    let filter = match status {
        "closed" => "status != 'active'",
        "all" => "1",
        _ => "status = 'active'",
    };
    let sql = format!(
        "SELECT id FROM claims WHERE {filter} AND (?1 IS NULL OR project = ?1)
         ORDER BY coalesce(finished, started) DESC, id DESC LIMIT ?2"
    );
    let ids: Vec<i64> =
        c.prepare_cached(&sql)?.query_map(params![project, limit], |r| r.get(0))?.collect::<Sql<_>>()?;
    Ok(ids.iter().map(|id| claim(c, *id)).collect::<Sql<Vec<_>>>()?.into_iter().flatten().collect())
}

/// A message with its answer, its claim, its readers and its copies in chat.
pub fn message(c: &Connection, id: i64) -> Sql<Option<Value>> {
    let base = c
        .prepare_cached(
            "SELECT m.*, coalesce(p.name, m.from_person) AS from_name FROM messages m
             LEFT JOIN people p ON p.id = m.from_person WHERE m.id = ?1",
        )?
        .query_row([id], |r| {
            let kind: String = r.get("type")?;
            let answered: Option<i64> = r.get("answered_by")?;
            let options: String = r.get("options")?;
            Ok((
                json!({"id": id, "ts": r.get::<_, i64>("ts")?, "project": r.get::<_, Option<String>>("project")?,
                    "thread": r.get::<_, Option<i64>>("thread")?, "reply_to": r.get::<_, Option<i64>>("reply_to")?,
                    "type": kind, "for": r.get::<_, String>("audience")?, "to": r.get::<_, Option<String>>("to_person")?,
                    "from": {"person": r.get::<_, String>("from_person")?, "name": r.get::<_, String>("from_name")?,
                        "kind": r.get::<_, String>("from_kind")?, "agent": r.get::<_, Option<String>>("from_agent")?,
                        "via": r.get::<_, String>("via")?},
                    "subject": r.get::<_, String>("subject")?, "body": r.get::<_, String>("body")?,
                    "details": r.get::<_, String>("details")?,
                    "options": serde_json::from_str::<Value>(&options).unwrap_or_else(|_| json!([])),
                    "open": matches!(kind.as_str(), "ask" | "request") && answered.is_none()}),
                answered,
                r.get::<_, Option<i64>>("claim")?,
            ))
        })
        .optional()?;
    let Some((mut m, answered, claim)) = base else { return Ok(None) };
    m["answer"] = match answered {
        Some(a) => c
            .prepare_cached("SELECT id, from_person, subject, ts FROM messages WHERE id = ?1")?
            .query_row([a], |r| {
                Ok(json!({"message": r.get::<_, i64>(0)?, "person": r.get::<_, String>(1)?,
                    "text": r.get::<_, String>(2)?, "ts": r.get::<_, i64>(3)?}))
            })
            .optional()?
            .unwrap_or(Value::Null),
        None => Value::Null,
    };
    m["claim"] = match claim {
        Some(id) => c
            .prepare_cached("SELECT repo, task FROM claims WHERE id = ?1")?
            .query_row([id], |r| {
                Ok(json!({"id": id, "key": text::key(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?)}))
            })
            .optional()?
            .unwrap_or(Value::Null),
        None => Value::Null,
    };
    m["reads"] = Value::Array(rows(
        c,
        "SELECT person, kind, agent, min(ts) FROM reads WHERE message = ?1 GROUP BY person, kind, agent ORDER BY 4",
        [id],
        |r| {
            Ok(json!({"person": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?,
                "agent": r.get::<_, Option<String>>(2)?, "ts": r.get::<_, i64>(3)?}))
        },
    )?);
    m["sync"] = Value::Array(rows(
        c,
        "SELECT ch.connector, ch.name, d.status, d.error FROM deliveries d JOIN channels ch ON ch.id = d.channel
         WHERE d.message = ?1 ORDER BY d.id",
        [id],
        |r| {
            Ok(json!({"connector": r.get::<_, String>(0)?, "channel": r.get::<_, String>(1)?,
                "status": r.get::<_, String>(2)?, "error": r.get::<_, Option<String>>(3)?}))
        },
    )?);
    m["replies"] = c
        .prepare_cached("SELECT count(*) FROM messages WHERE thread = ?1 AND id != ?1")?
        .query_row([id], |r| r.get::<_, i64>(0))?
        .into();
    Ok(Some(m))
}

pub fn messages(c: &Connection, ids: &[i64]) -> Sql<Vec<Value>> {
    Ok(ids.iter().map(|id| message(c, *id)).collect::<Sql<Vec<_>>>()?.into_iter().flatten().collect())
}

/// What happened, newest first. This leaves out read receipts and news from chat sync, because they only make
/// open pages reload.
pub fn activity(c: &Connection, project: Option<&str>, before: Option<i64>, limit: i64) -> Sql<Vec<Value>> {
    rows(
        c,
        "SELECT * FROM events WHERE (?1 IS NULL OR project = ?1 OR project IS NULL) AND (?2 IS NULL OR id < ?2)
           AND kind NOT IN ('message.read', 'sync.changed')
         ORDER BY id DESC LIMIT ?3",
        params![project, before, limit],
        event,
    )
}

pub fn event(r: &Row) -> Sql<Value> {
    Ok(json!({"id": r.get::<_, i64>("id")?, "ts": r.get::<_, i64>("ts")?, "kind": r.get::<_, String>("kind")?,
        "project": r.get::<_, Option<String>>("project")?, "person": r.get::<_, Option<String>>("person")?,
        "actor": r.get::<_, Option<String>>("actor")?, "agent": r.get::<_, Option<String>>("agent")?,
        "text": r.get::<_, String>("text")?, "claim": r.get::<_, Option<i64>>("claim")?,
        "message": r.get::<_, Option<i64>>("message")?}))
}

/// The last five events of a task, from all of its claims.
pub fn claim_history(c: &Connection, repo: &str, task: &str) -> Sql<Vec<Value>> {
    rows(
        c,
        "SELECT * FROM events WHERE claim IN (SELECT id FROM claims WHERE repo = ?1 COLLATE NOCASE AND task = ?2 COLLATE NOCASE)
         ORDER BY id DESC LIMIT 5",
        [repo, task],
        event,
    )
}

pub fn rule(r: &Row) -> Sql<Value> {
    Ok(json!({"id": r.get::<_, i64>("id")?, "project": r.get::<_, Option<String>>("project")?,
        "title": r.get::<_, String>("title")?, "body": r.get::<_, String>("body")?, "on": r.get::<_, String>("on_event")?,
        "require": r.get::<_, Option<String>>("require")?, "value": r.get::<_, Option<i64>>("value")?,
        "level": r.get::<_, String>("level")?, "enabled": r.get::<_, bool>("enabled")?,
        "updated_by": r.get::<_, String>("updated_by")?, "updated": r.get::<_, i64>("updated")?}))
}

/// The rules that apply in a project. The rules for all projects come first. Without a project, this returns
/// all rules.
pub fn rules(c: &Connection, project: Option<&str>) -> Sql<Vec<Value>> {
    rows(
        c,
        "SELECT * FROM rules WHERE ?1 IS NULL OR project IS NULL OR project = ?1 ORDER BY project IS NOT NULL, id",
        params![project],
        rule,
    )
}
