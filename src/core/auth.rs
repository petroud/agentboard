//! People, credentials and invites.
//!
//! The board shows a key or an invite code only once, when somebody creates it. It stores only the hash.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};

use super::ops::{need, str_of};
use super::{
    Actor, Board, Kind, OpError, OpResult, changed, forbidden, invalid, not_found, now, random_token, sha256, text,
    view,
};

const DAY: i64 = 86400;

/// The keys that a person gets when they join: one to sign in with, and one for their agents.
pub struct Joined {
    pub person: Value,
    pub human_token: String,
    pub agent_token: String,
}

impl Board {
    /// Make a person the owner of a new board. If the board already has people, this does nothing.
    pub fn found(&self, handle: &str, name: &str) -> anyhow::Result<bool> {
        let id = text::handle(handle)?;
        let name = text::line(name, 60);
        self.tx(|c| {
            let any: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM people)", [], |r| r.get(0))?;
            if any {
                return Ok(false);
            }
            c.execute(
                "INSERT INTO people (id, name, role, joined) VALUES (?1, ?2, 'owner', ?3)",
                params![id, if name.is_empty() { &id } else { &name }, now()],
            )?;
            changed(c, &Actor::new(&id, Kind::Human, "cli"), "person.joined", None, "started this board")?;
            Ok(true)
        })
    }

    /// A new hub has nobody who can invite others. So the server prints an invite for an owner when it
    /// starts. An invite that an earlier start printed stops working.
    pub fn first_invite(&self) -> anyhow::Result<Option<String>> {
        self.tx(|c| {
            let any: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM people)", [], |r| r.get(0))?;
            if any {
                return Ok(None);
            }
            c.execute("UPDATE invites SET revoked = 1", [])?;
            let a = Actor::new("agentboard", Kind::System, "cli");
            let made = invite_create(c, &a, "owner", &json!({"role": "owner", "note": "the first owner"}), None)?;
            Ok(made["code"].as_str().map(String::from))
        })
    }

    /// The person that a key belongs to, and if it is for the person or for their agents. `None` if the key
    /// is not valid.
    pub fn authenticate(&self, key: &str) -> Option<Actor> {
        if key.starts_with(KEY) { self.token(key) } else { None }
    }

    /// The same for a browser's cookie. A cookie does not work as a key, because other programs on the
    /// computer can see it. A key does not work as a cookie either.
    pub fn authenticate_browser(&self, cookie: &str) -> Option<Actor> {
        if cookie.starts_with(BROWSER) { self.token(cookie) } else { None }
    }

    fn token(&self, token: &str) -> Option<Actor> {
        if token.len() > 100 {
            return None;
        }
        let hash = sha256(token);
        self.tx(|c| {
            let found: Option<(i64, String, String, Option<i64>)> = c
                .prepare_cached(
                    "SELECT k.id, k.person, k.kind, k.last_used FROM credentials k JOIN people p ON p.id = k.person
                     WHERE k.hash = ?1 AND k.revoked = 0 AND p.removed = 0 AND (k.expires IS NULL OR k.expires > ?2)",
                )?
                .query_row(params![hash, now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()?;
            let Some((id, person, kind, used)) = found else { return Ok(None) };
            if used.is_none_or(|t| now() - t > 60) {
                c.execute("UPDATE credentials SET last_used = ?1 WHERE id = ?2", params![now(), id])?;
            }
            Ok(Some(Actor::new(&person, Kind::parse(&kind), "api")))
        })
        .ok()
        .flatten()
    }

    /// Make the token that a browser keeps in its cookie.
    pub fn issue_browser_token(&self, person: &str, days: i64) -> anyhow::Result<String> {
        self.tx(|c| Ok(issue(c, BROWSER, person, Kind::Human, "browser", days)?.1))
    }

    /// Sign a browser out. Its token stops working.
    /// The person that a code from [`login_code`] is for. A code works once. A wrong guess does not use it up.
    pub fn use_login_code(&self, code: &str) -> Option<String> {
        let (person, secret) = code.split_once('.')?;
        self.tx(|c| {
            let used = c.execute(
                "DELETE FROM meta WHERE key = 'login:' || ?1 AND value LIKE ?2 || ' %'
                   AND CAST(substr(value, 66) AS INTEGER) > ?3 AND EXISTS (SELECT 1 FROM people WHERE id = ?1 AND removed = 0)",
                params![person, sha256(secret), now()],
            )?;
            Ok((used > 0).then(|| person.to_string()))
        })
        .ok()
        .flatten()
    }

    pub fn revoke_token(&self, token: &str) {
        let hash = sha256(token);
        self.tx(|c| Ok(c.execute("UPDATE credentials SET revoked = 1 WHERE hash = ?1", [hash])?)).ok();
    }

    /// What the join page shows before a person joins. `None` if the invite no longer works.
    pub fn invite_info(&self, code: &str) -> Option<Value> {
        self.read(|c| {
            let Some(i) = open_invite(c, code)? else { return Ok(None) };
            let name: Option<String> =
                c.query_row("SELECT name FROM people WHERE id = ?1", [&i.created_by], |r| r.get(0)).optional()?;
            Ok(Some(json!({"invited_by": name.unwrap_or(i.created_by), "role": i.role, "expires": i.expires,
                "board": meta(c, "name").unwrap_or_else(|| "Agent Board".into())})))
        })
        .ok()
        .flatten()
    }

    /// Use an invite. This creates a person and their first two keys. Nobody can use a handle again, even
    /// after its owner left the board, because old messages and claims contain it.
    pub fn join(&self, code: &str, handle: &str, name: &str) -> OpResult<Joined> {
        let id = text::handle(handle)?;
        let name = text::line(name, 60);
        let name = if name.is_empty() { id.clone() } else { name };
        if RESERVED.contains(&id.as_str()) {
            return Err(invalid(format!("'{id}' is not a name for a person; pick another handle")));
        }
        self.tx(|c| {
            let invite = open_invite(c, code)?
                .ok_or_else(|| not_found("this invite is not valid any more: ask for a new one"))?;
            let taken: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM people WHERE id = ?1)", [&id], |r| r.get(0))?;
            if taken {
                return Err(invalid(format!("'{id}' is already on this board; pick another handle")).into());
            }
            own_name(c, &id, &name)?;
            c.execute("UPDATE invites SET uses = uses + 1 WHERE id = ?1", [invite.id])?;
            c.execute(
                "INSERT INTO people (id, name, role, joined) VALUES (?1, ?2, ?3, ?4)",
                params![id, name, invite.role, now()],
            )?;
            let human_token = issue(c, KEY, &id, Kind::Human, "first sign-in", 365)?.1;
            let agent_token = issue(c, KEY, &id, Kind::Agent, "my agents", 365)?.1;
            let a = Actor::new(&id, Kind::Human, "ui");
            changed(c, &a, "person.joined", None, &format!("invited by {}", invite.created_by))?;
            Ok(Joined { person: view::person(c, &id)?.unwrap_or(Value::Null), human_token, agent_token })
        })
        .map_err(OpError::from)
    }
}

/// Handles and names that look like the board itself or like a whole group.
const RESERVED: &[&str] = &["agentboard", "system", "all", "everyone", "here", "channel", "agents", "people", "you"];

/// Refuse a name that looks like the name of another person or of the board. In chat and in the web UI,
/// people recognise each other by name.
fn own_name(c: &Connection, id: &str, name: &str) -> OpResult<()> {
    text::no_secrets(name)?;
    // "@Ada." looks like "Ada", so compare only the letters and digits. If a name has none, compare it as it
    // is.
    let bare = |s: &str| {
        let letters: String = s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
        if letters.is_empty() { s.to_string() } else { letters }
    };
    let word = bare(name);
    if RESERVED.contains(&word.as_str()) || word == "theboard" {
        return Err(invalid(format!("'{name}' is not a name for a person; pick another one")));
    }
    let mut q = c.prepare("SELECT id, name FROM people WHERE removed = 0 AND id != ?1")?;
    let others: Vec<(String, String)> = q.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let clash = |a: &str, b: &str| bare(a) == bare(b);
    for (other, called) in &others {
        if clash(name, called) || clash(name, other) || clash(id, called) {
            return Err(invalid(format!("someone here is called '{called}' already: add an initial, say")));
        }
    }
    Ok(())
}

/// [`Board::meta`] for code that is already inside a transaction.
pub fn meta(c: &Connection, key: &str) -> Option<String> {
    c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional().ok().flatten()
}

// --- Credentials ------------------------------------------------------------------------

/// How a key starts.
const KEY: &str = "agentboard_";
/// How a browser's cookie starts. This is different from a key, so that nobody can use one in place of the
/// other.
const BROWSER: &str = "agentboard-web_";

/// Make a token and store its hash. Returns the id of the row and the token. The board can't show the token
/// again later.
fn issue(c: &Connection, start: &str, person: &str, kind: Kind, label: &str, days: i64) -> OpResult<(i64, String)> {
    let token = format!("{start}{}", random_token(32));
    c.execute(
        "INSERT INTO credentials (person, kind, label, hash, created, expires) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![person, kind.as_str(), text::line(label, 60), sha256(&token), now(), now() + days.clamp(1, 3650) * DAY],
    )?;
    Ok((c.last_insert_rowid(), token))
}

fn credential(r: &Row) -> rusqlite::Result<Value> {
    Ok(
        json!({"id": r.get::<_, i64>("id")?, "person": r.get::<_, String>("person")?, "kind": r.get::<_, String>("kind")?,
        "label": r.get::<_, String>("label")?, "created": r.get::<_, i64>("created")?,
        "expires": r.get::<_, Option<i64>>("expires")?, "last_used": r.get::<_, Option<i64>>("last_used")?,
        "revoked": r.get::<_, bool>("revoked")?}),
    )
}

/// An owner sees the keys of all people. Everybody else sees only their own.
pub fn credentials(c: &Connection, a: &Actor, role: &str) -> OpResult {
    let mut q = c.prepare("SELECT * FROM credentials WHERE revoked = 0 AND (?1 OR person = ?2) ORDER BY person, id")?;
    let list: Vec<Value> = q.query_map(params![role == "owner", a.person], credential)?.collect::<Result<_, _>>()?;
    Ok(list.into())
}

/// Make a new key for the caller. Nobody can make a key for another person.
pub fn credential_issue(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let kind = match need(p, "kind")? {
        "agent" => Kind::Agent,
        "human" => Kind::Human,
        _ => return Err(invalid("a key is for an 'agent' or a 'human'")),
    };
    let label = str_of(p, "label");
    text::no_secrets(label)?;
    let (id, token) = issue(c, KEY, &a.person, kind, label, p["days"].as_i64().unwrap_or(365))?;
    changed(c, a, "credential.changed", None, "issued a key")?;
    let credential = c.query_row("SELECT * FROM credentials WHERE id = ?1", [id], credential)?;
    Ok(json!({"credential": credential, "token": token}))
}

pub fn credential_revoke(c: &Connection, a: &Actor, role: &str, id: i64) -> OpResult {
    let n = c.execute(
        "UPDATE credentials SET revoked = 1 WHERE id = ?1 AND (?2 OR person = ?3)",
        params![id, role == "owner", a.person],
    )?;
    if n == 0 {
        return Err(not_found(format!("you have no key {id}")));
    }
    changed(c, a, "credential.changed", None, "revoked a key")?;
    Ok(json!({}))
}

// --- Invites ----------------------------------------------------------------------------

/// An invite that still works.
struct Invite {
    id: i64,
    role: String,
    created_by: String,
    expires: i64,
}

fn open_invite(c: &Connection, code: &str) -> rusqlite::Result<Option<Invite>> {
    c.query_row(
        "SELECT id, role, created_by, expires FROM invites
         WHERE hash = ?1 AND revoked = 0 AND uses < max_uses AND expires > ?2",
        params![sha256(code.trim()), now()],
        |r| Ok(Invite { id: r.get(0)?, role: r.get(1)?, created_by: r.get(2)?, expires: r.get(3)? }),
    )
    .optional()
}

fn invite(r: &Row) -> rusqlite::Result<Value> {
    Ok(json!({"id": r.get::<_, i64>("id")?, "role": r.get::<_, String>("role")?, "note": r.get::<_, String>("note")?,
        "created_by": r.get::<_, String>("created_by")?, "expires": r.get::<_, i64>("expires")?,
        "max_uses": r.get::<_, i64>("max_uses")?, "uses": r.get::<_, i64>("uses")?, "revoked": r.get::<_, bool>("revoked")?}))
}

pub fn invites(c: &Connection) -> OpResult {
    let mut q =
        c.prepare("SELECT * FROM invites WHERE revoked = 0 AND expires > ?1 AND uses < max_uses ORDER BY id DESC")?;
    let list: Vec<Value> = q.query_map([now()], invite)?.collect::<Result<_, _>>()?;
    Ok(list.into())
}

/// `role` is the caller's own role. `url` is the hub's address, for the link.
pub fn invite_create(c: &Connection, a: &Actor, role: &str, p: &Value, url: Option<&str>) -> OpResult {
    let wanted = match str_of(p, "role") {
        "" | "member" => "member",
        "owner" if role == "owner" => "owner",
        "owner" => return Err(forbidden("only an owner can invite an owner")),
        _ => return Err(invalid("a role is member or owner")),
    };
    let days = p["days"].as_i64().unwrap_or(7).clamp(1, 90);
    let uses = p["max_uses"].as_i64().unwrap_or(1).clamp(1, 100);
    let note = text::line(str_of(p, "note"), 120);
    text::no_secrets(&note)?;
    let code = random_token(15);
    c.execute(
        "INSERT INTO invites (hash, role, note, created_by, created, expires, max_uses) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![sha256(&code), wanted, note, a.person, now(), now() + days * DAY, uses],
    )?;
    let id = c.last_insert_rowid();
    changed(c, a, "invite.changed", None, "made an invite")?;
    let base = url.unwrap_or("").trim_end_matches('/');
    let invite = c.query_row("SELECT * FROM invites WHERE id = ?1", [id], invite)?;
    // Browsers don't send the part after '#', so the code never gets into an access log. The command does not
    // contain the code either. It asks for the code, because other users of a machine can see the arguments
    // of a command.
    Ok(json!({"invite": invite, "url": format!("{base}/join#{code}"),
        "command": format!("npx @petroud/agentboard join {base}"), "code": code}))
}

/// A code that signs its person in to the web UI once, within two minutes. `agentboard open` puts it in a link.
pub fn login_code(c: &Connection, a: &Actor) -> OpResult {
    let secret = random_token(24);
    c.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('login:' || ?1, ?2)",
        params![a.person, format!("{} {}", sha256(&secret), now() + 120)],
    )?;
    Ok(json!({"code": format!("{}.{secret}", a.person)}))
}

/// People can revoke the invites that they made. An owner can revoke every invite.
pub fn invite_revoke(c: &Connection, a: &Actor, role: &str, id: i64) -> OpResult {
    let by: Option<String> =
        c.query_row("SELECT created_by FROM invites WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    if role != "owner" && by.is_some_and(|by| by != a.person) {
        return Err(forbidden("only an owner can revoke an invite that someone else made"));
    }
    if c.execute("UPDATE invites SET revoked = 1 WHERE id = ?1", [id])? == 0 {
        return Err(not_found(format!("no invite {id}")));
    }
    changed(c, a, "invite.changed", None, "revoked an invite")?;
    Ok(json!({}))
}

// --- People -----------------------------------------------------------------------------

fn owners(c: &Connection) -> OpResult<i64> {
    Ok(c.query_row("SELECT count(*) FROM people WHERE role = 'owner' AND removed = 0", [], |r| r.get(0))?)
}

/// Change a name or a role. `role` is the caller's own role. If a person stops being an owner, the invites
/// for new owners that they made stop working.
pub fn person_save(c: &Connection, a: &Actor, role: &str, p: &Value) -> OpResult {
    let id = text::handle(need(p, "id")?)?;
    let now_role: Option<String> =
        c.query_row("SELECT role FROM people WHERE id = ?1 AND removed = 0", [&id], |r| r.get(0)).optional()?;
    let now_role = now_role.ok_or_else(|| not_found(format!("nobody called '{id}' is on this board")))?;
    if id != a.person && role != "owner" {
        return Err(forbidden("you can change your own name only"));
    }
    if let Some(name) = p["name"].as_str() {
        let name = text::line(name, 60);
        if name.is_empty() {
            return Err(invalid("a name can't be empty"));
        }
        own_name(c, &id, &name)?;
        c.execute("UPDATE people SET name = ?1 WHERE id = ?2", params![name, id])?;
    }
    if let Some(new) = p["role"].as_str().filter(|r| *r != now_role) {
        if role != "owner" {
            return Err(forbidden("only the board's owner can change roles"));
        }
        if !matches!(new, "owner" | "member") {
            return Err(invalid("a role is member or owner"));
        }
        if now_role == "owner" && owners(c)? == 1 {
            return Err(invalid("a board needs an owner: make someone else owner first"));
        }
        c.execute("UPDATE people SET role = ?1 WHERE id = ?2", params![new, id])?;
        if new == "member" {
            c.execute("UPDATE invites SET revoked = 1 WHERE created_by = ?1 AND role = 'owner'", [&id])?;
        }
    }
    changed(c, a, "person.changed", None, &id)?;
    Ok(view::person(c, &id)?.unwrap_or(Value::Null))
}

/// Remove everything that lets a person in: keys, invites, chat links and running sessions. Their row stays,
/// so that nobody else can take the handle. Their messages and claims stay too.
pub fn person_remove(c: &Connection, a: &Actor, id: &str) -> OpResult {
    let id = text::handle(id)?;
    let role: Option<String> =
        c.query_row("SELECT role FROM people WHERE id = ?1 AND removed = 0", [&id], |r| r.get(0)).optional()?;
    match role.as_deref() {
        None => return Err(not_found(format!("nobody called '{id}' is on this board"))),
        Some("owner") if owners(c)? == 1 => {
            return Err(invalid("a board needs an owner: make someone else owner first"));
        }
        _ => {}
    }
    c.execute("UPDATE people SET removed = 1 WHERE id = ?1", [&id])?;
    c.execute("UPDATE credentials SET revoked = 1 WHERE person = ?1", [&id])?;
    c.execute("UPDATE invites SET revoked = 1 WHERE created_by = ?1", [&id])?;
    c.execute("DELETE FROM links WHERE person = ?1", [&id])?;
    c.execute("DELETE FROM link_codes WHERE person = ?1", [&id])?;
    c.execute("UPDATE sessions SET ended = ?1 WHERE person = ?2 AND ended IS NULL", params![now(), id])?;
    changed(c, a, "person.changed", None, &format!("removed {id}"))?;
    Ok(json!({}))
}

pub fn away(c: &Connection, a: &Actor, p: &Value) -> OpResult {
    let on = p["on"].as_bool().ok_or_else(|| invalid("'on' is true or false"))?;
    let note = text::line(str_of(p, "note"), 120);
    text::no_secrets(&note)?;
    c.execute(
        "UPDATE people SET away_since = ?1, away_note = nullif(?2, '') WHERE id = ?3",
        params![on.then(now), if on { note.as_str() } else { "" }, a.person],
    )?;
    changed(c, a, if on { "person.away" } else { "person.back" }, None, &note)?;
    Ok(view::person(c, &a.person)?.unwrap_or(Value::Null))
}
