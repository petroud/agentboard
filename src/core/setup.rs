//! Projects, repos and chat channels.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::ops::{need, need_id, str_of};
use super::{
    Actor, Board, Kind, OpError, OpResult, changed, forbidden, invalid, not_found, now, rules::project_or_all, text,
    view,
};
use crate::connect::{self, Card, Connector};

pub fn project_save(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let id = text::slug(need(p, "id")?, "a project's id")?;
    let github = match &p["github"] {
        Value::String(g) if !g.trim().is_empty() => {
            let g = g.trim().trim_start_matches("https://github.com/").trim_matches('/');
            if g.is_empty() || g.len() > 39 || !g.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return Err(invalid("'github' is the account that owns the repos, e.g. acme"));
            }
            Some(g.to_string())
        }
        _ => None,
    };
    let name = p["name"].as_str().map(|n| text::line(n, 60)).filter(|n| !n.is_empty());
    let about = p["about"].as_str().map(|n| text::line(n, 300));
    for t in [&name, &about].into_iter().flatten() {
        text::no_secrets(t)?;
    }
    c.execute(
        "INSERT INTO projects (id, name, about, github, created) VALUES (?1, coalesce(?2, ?1), coalesce(?3, ''), ?4, ?5)
         ON CONFLICT (id) DO UPDATE SET name = coalesce(?2, name), about = coalesce(?3, about),
           github = CASE WHEN ?6 THEN ?4 ELSE github END",
        params![id, name, about, github, now(), p.get("github").is_some()],
    )?;
    changed(c, a, "project.changed", Some(&id), &id)?;
    Ok(view::project(c, &id)?.unwrap_or(Value::Null))
}

pub fn project_remove(c: &Connection, a: &Actor, id: &str) -> OpResult {
    let id = text::slug(id, "a project's id")?;
    // Its repos go with it (the foreign key); claims, messages and events stay as they were.
    if c.execute("DELETE FROM projects WHERE id = ?1", [&id])? == 0 {
        return Err(not_found(format!("no project '{id}'")));
    }
    c.execute("DELETE FROM channels WHERE project = ?1", [&id])?;
    c.execute("DELETE FROM rules WHERE project = ?1", [&id])?;
    changed(c, a, "project.changed", Some(&id), &format!("removed {id}"))?;
    Ok(json!({}))
}

pub fn repo_save(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let name = text::repo(need(p, "name")?)?;
    let project = project_or_all(c, &p["project"])?.ok_or_else(|| invalid("'project' is missing"))?;
    let url = match p["url"].as_str().map(str::trim) {
        Some(u) if !u.is_empty() => Some(web_url(u).ok_or_else(|| invalid("'url' is the repo's https:// address"))?),
        _ => None,
    };
    // Rules can differ between projects, so an agent may add a repo but not move one.
    let now_in: Option<(String, Option<String>)> = c
        .query_row("SELECT project, url FROM repos WHERE name = ?1 COLLATE NOCASE", [&name], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    if let Some((old, old_url)) = &now_in
        && a.kind == Kind::Agent
        && (*old != project || url.is_some() && url != *old_url)
    {
        return Err(forbidden(format!("{name} is in {old}: only a person can move it or change its address")));
    }
    c.execute(
        "INSERT INTO repos (name, project, url) VALUES (?1, ?2, ?3)
         ON CONFLICT (name) DO UPDATE SET project = ?2, url = coalesce(?3, url)",
        params![name, project, url],
    )?;
    // Work under way in the repo moves with it.
    c.execute(
        "UPDATE claims SET project = ?1 WHERE repo = ?2 COLLATE NOCASE AND status = 'active'",
        params![project, name],
    )?;
    c.execute(
        "UPDATE sessions SET project = ?1 WHERE repo = ?2 COLLATE NOCASE AND ended IS NULL",
        params![project, name],
    )?;
    changed(c, a, "project.changed", Some(&project), &format!("{name} is in {project}"))?;
    Ok(view::project(c, &project)?.unwrap_or(Value::Null))
}

pub fn repo_remove(c: &Connection, a: &Actor, name: &str) -> OpResult {
    let project: Option<String> =
        c.query_row("SELECT project FROM repos WHERE name = ?1 COLLATE NOCASE", [name], |r| r.get(0)).optional()?;
    let project = project.ok_or_else(|| not_found(format!("no repo '{name}'")))?;
    c.execute("DELETE FROM repos WHERE name = ?1 COLLATE NOCASE", [name])?;
    changed(c, a, "project.changed", Some(&project), &format!("removed {name}"))?;
    Ok(json!({}))
}

/// A git remote or web address as a plain https URL, with any credentials in it dropped.
pub fn web_url(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('/').trim_end_matches(".git");
    let rest = if let Some(r) = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) {
        r.to_string()
    } else if let Some(r) = s.strip_prefix("ssh://") {
        r.to_string()
    } else {
        let (host, path) = s.strip_prefix("git@")?.split_once(':')?;
        format!("{host}/{path}")
    };
    let (host, path) = rest.split_once('/')?;
    let host = host.rsplit('@').next()?;
    let host = if s.starts_with("ssh://") { host.split(':').next()? } else { host };
    let ok =
        |t: &str, extra: &[u8]| !t.is_empty() && t.bytes().all(|b| b.is_ascii_alphanumeric() || extra.contains(&b));
    (ok(host, b".-:") && ok(path, b"._-/~")).then(|| format!("https://{host}/{path}"))
}

// --- Chat -------------------------------------------------------------------------------

fn chat_error(kind: &str, e: anyhow::Error) -> OpError {
    OpError::new("chat", format!("{kind} said: {e:#}"))
}

fn connector(b: &Board, kind: &str) -> OpResult<Box<dyn Connector>> {
    let token: Option<String> = b.read(|c| {
        Ok(c.query_row("SELECT token FROM connectors WHERE kind = ?1", [kind], |r| r.get(0)).optional()?)
    })?;
    let token = token.ok_or_else(|| not_found(format!("{kind} is not connected yet (agentboard connect {kind})")))?;
    connect::build(kind, &token, connect::api_base(kind).as_deref()).map_err(|e| invalid(e.to_string()))
}

pub fn connectors(c: &Connection) -> OpResult {
    let mut out = vec![];
    for kind in ["slack", "discord"] {
        let row: Option<(Option<String>, Option<String>)> = c
            .query_row("SELECT account, error FROM connectors WHERE kind = ?1", [kind], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let links: Vec<Value> = c
            .prepare("SELECT external, person FROM links WHERE connector = ?1 ORDER BY person")?
            .query_map([kind], |r| Ok(json!({"external": r.get::<_, String>(0)?, "person": r.get::<_, String>(1)?})))?
            .collect::<Result<_, _>>()?;
        let configured = row.is_some();
        let (account, error) = row.unwrap_or_default();
        out.push(json!({"kind": kind, "configured": configured, "account": account, "error": error, "links": links}));
    }
    Ok(out.into())
}

pub fn channels(c: &Connection) -> OpResult<Vec<Value>> {
    let mut q = c.prepare("SELECT * FROM channels ORDER BY id")?;
    Ok(q.query_map([], view::channel)?.collect::<Result<_, _>>()?)
}

pub fn connector_save(b: &Board, a: &Actor, p: &Value) -> OpResult {
    let kind = need(p, "kind")?;
    let token = need(p, "token")?.trim();
    let built = connect::build(kind, token, connect::api_base(kind).as_deref()).map_err(|e| invalid(e.to_string()))?;
    let account = built.verify().map_err(|e| chat_error(kind, e))?;
    b.op_tx(|c| {
        c.execute(
            "INSERT INTO connectors (kind, token, account, created) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (kind) DO UPDATE SET token = ?2, account = ?3, error = NULL",
            params![kind, token, account, now()],
        )?;
        changed(c, a, "channel.changed", None, &format!("connected {kind}"))?;
        let all = connectors(c)?;
        Ok(all.as_array().into_iter().flatten().find(|x| x["kind"] == kind).cloned().unwrap_or(Value::Null))
    })
}

pub fn connector_remove(c: &Connection, a: &Actor, kind: &str) -> OpResult {
    if c.execute("DELETE FROM connectors WHERE kind = ?1", [kind])? == 0 {
        return Err(not_found(format!("{kind} is not connected")));
    }
    c.execute("DELETE FROM channels WHERE connector = ?1", [kind])?;
    changed(c, a, "channel.changed", None, &format!("disconnected {kind}"))?;
    Ok(json!({}))
}

pub fn connector_channels(b: &Board, p: &Value) -> OpResult {
    let kind = need(p, "kind")?;
    let list = connector(b, kind)?.channels().map_err(|e| chat_error(kind, e))?;
    Ok(list.into_iter().map(|c| json!({"external": c.external, "name": c.name})).collect::<Vec<_>>().into())
}

pub fn channel_save(b: &Board, a: &Actor, p: &Value) -> OpResult {
    let kind = need(p, "connector")?;
    let external = need(p, "external")?.trim();
    let list = connector(b, kind)?.channels().map_err(|e| chat_error(kind, e))?;
    let plain = external.trim_start_matches('#');
    let found = list
        .iter()
        .find(|c| c.external == external)
        .or_else(|| list.iter().find(|c| c.name.trim_start_matches('#') == plain))
        .ok_or_else(|| not_found(format!("the bot can't see {external}: invite it to that channel first")))?;
    b.op_tx(|c| {
        let project = project_or_all(c, &p["project"])?;
        c.execute(
            "INSERT INTO channels (project, connector, external, name) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (connector, external) DO UPDATE SET project = ?1, name = ?4, enabled = 1, error = NULL",
            params![project, kind, found.external, found.name],
        )?;
        changed(c, a, "channel.changed", project.as_deref(), &format!("{kind} {}", found.name))?;
        Ok(c.query_row(
            "SELECT * FROM channels WHERE connector = ?1 AND external = ?2",
            [kind, &found.external],
            view::channel,
        )?)
    })
}

pub fn channel_remove(c: &Connection, a: &Actor, id: i64) -> OpResult {
    if c.execute("DELETE FROM channels WHERE id = ?1", [id])? == 0 {
        return Err(not_found(format!("no channel {id}")));
    }
    changed(c, a, "channel.changed", None, "removed a channel")?;
    Ok(json!({}))
}

pub fn channel_test(b: &Board, p: &Value) -> OpResult {
    let id = need_id(p)?;
    let row: Option<(String, String)> = b.read(|c| {
        Ok(c.query_row("SELECT connector, external FROM channels WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    })?;
    let (kind, external) = row.ok_or_else(|| not_found(format!("no channel {id}")))?;
    let card = Card {
        headline: "🎟 Agent Board is connected".into(),
        subject: "What agents and people say on the board shows up here".into(),
        footer: "Reply in a thread to answer. To link your account, run agentboard link".into(),
        url: b.public_url(),
        ..Card::default()
    };
    let sent = connector(b, &kind)?.post(&external, None, &card);
    b.tx(|c| {
        c.execute(
            "UPDATE channels SET error = ?1 WHERE id = ?2",
            params![sent.as_ref().err().map(|e| format!("{e:#}")), id],
        )?;
        Ok(())
    })?;
    sent.map(|_| json!({})).map_err(|e| chat_error(&kind, e))
}

pub fn link_code(c: &Connection, a: &Actor) -> OpResult {
    // Letters and digits that are hard to mix up; 32^6 codes, short-lived and single-use.
    const ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let mut raw = [0u8; 6];
    getrandom::fill(&mut raw).map_err(|e| OpError::new("internal", e.to_string()))?;
    let code: String = raw.iter().map(|b| ALPHABET[(b % 32) as usize] as char).collect();
    let (code, expires) = (format!("agentboard-link-{code}"), now() + 15 * 60);
    c.execute("DELETE FROM link_codes WHERE person = ?1 OR expires < ?2", params![a.person, now()])?;
    c.execute("INSERT INTO link_codes (code, person, expires) VALUES (?1, ?2, ?3)", params![code, a.person, expires])?;
    Ok(json!({"code": code, "expires": expires}))
}

pub fn link_remove(c: &Connection, a: &Actor, role: &str, p: &Value) -> OpResult {
    let n = c.execute(
        "DELETE FROM links WHERE connector = ?1 AND external = ?2 AND (?3 OR person = ?4)",
        params![need(p, "connector")?, need(p, "external")?, role == "owner", a.person],
    )?;
    if n == 0 {
        return Err(not_found("no such link of yours"));
    }
    changed(c, a, "channel.changed", None, str_of(p, "connector"))?;
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::web_url;

    #[test]
    fn remotes_become_web_addresses_without_credentials() {
        let want = Some("https://github.com/acme/web".to_string());
        assert_eq!(web_url("git@github.com:acme/web.git"), want);
        assert_eq!(web_url("ssh://git@github.com:22/acme/web.git"), want);
        assert_eq!(web_url("https://bob:s3cret@github.com/acme/web.git"), want);
        assert_eq!(web_url("https://github.com/acme/web/"), want);
        assert_eq!(web_url("javascript:alert(1)"), None);
        assert_eq!(web_url("/srv/git/web.git"), None);
    }
}
