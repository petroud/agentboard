//! The board: one SQLite file and the operations on it. Every part of Agent Board (CLI, web UI,
//! MCP, hooks, chat sync) changes the board only through [`Board::call`].

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

mod auth;
mod messages;
mod ops;
mod rules;
mod setup;
pub mod text;
mod view;

pub use setup::web_url;

const SCHEMA: &str = include_str!("schema.sql");
const SCHEMA_VERSION: i64 = 1;

/// A claim with no sign of life for this long is shown as stale.
pub const STALE_SECS: i64 = 6 * 3600;
/// A session counts as live this long after its last hook, call or heartbeat.
pub const LIVE_SECS: i64 = 3600;
/// An unread question is pinged in chat after this long.
pub const ESCALATE_SECS: i64 = 15 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Human,
    Agent,
    System,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Human => "human",
            Kind::Agent => "agent",
            Kind::System => "system",
        }
    }
    pub fn parse(s: &str) -> Kind {
        match s {
            "human" => Kind::Human,
            "system" => Kind::System,
            _ => Kind::Agent,
        }
    }
}

/// Who is calling. `person` and `kind` come from a credential or the operating system,
/// never from what a message says.
#[derive(Debug, Clone)]
pub struct Actor {
    pub person: String,
    pub kind: Kind,
    pub session: Option<String>,
    pub agent: Option<String>,
    pub via: String,
    pub origin: Option<Origin>,
}

impl Actor {
    pub fn new(person: &str, kind: Kind, via: &str) -> Actor {
        Actor { person: person.into(), kind, session: None, agent: None, via: via.into(), origin: None }
    }
}

/// The chat post a message came from, so that it isn't posted back there.
#[derive(Debug, Clone)]
pub struct Origin {
    pub channel: i64,
    pub external_id: String,
    pub external_thread: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpError {
    pub code: &'static str,
    pub message: String,
    pub data: Option<Value>,
}

impl OpError {
    pub fn new(code: &'static str, message: impl Into<String>) -> OpError {
        OpError { code, message: message.into(), data: None }
    }
    pub fn with(mut self, data: Value) -> OpError {
        self.data = Some(data);
        self
    }
    pub fn to_json(&self) -> Value {
        json!({"code": self.code, "message": self.message, "data": self.data})
    }
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for OpError {}

impl From<rusqlite::Error> for OpError {
    fn from(e: rusqlite::Error) -> OpError {
        OpError::new("internal", format!("the board's database said: {e}"))
    }
}
impl From<anyhow::Error> for OpError {
    fn from(e: anyhow::Error) -> OpError {
        match e.downcast::<OpError>() {
            Ok(op) => op,
            Err(e) => OpError::new("internal", format!("{e:#}")),
        }
    }
}

pub type OpResult<T = Value> = Result<T, OpError>;

pub fn invalid(message: impl Into<String>) -> OpError {
    OpError::new("invalid", message)
}
pub fn not_found(message: impl Into<String>) -> OpError {
    OpError::new("not_found", message)
}
pub fn forbidden(message: impl Into<String>) -> OpError {
    OpError::new("forbidden", message)
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `n` random bytes as URL-safe base64.
pub fn random_token(n: usize) -> String {
    use base64::Engine;
    let mut buf = vec![0u8; n];
    getrandom::fill(&mut buf).expect("the system has no randomness");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

pub fn sha256(s: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Board {
    conn: Mutex<Connection>,
    url: Mutex<Option<String>>,
}

impl Board {
    /// Open the board in `dir`, creating or upgrading it as needed.
    pub fn open(dir: &Path) -> anyhow::Result<Board> {
        if !dir.exists() {
            std::fs::create_dir_all(dir)?;
            restrict(dir, 0o700);
        }
        let file = dir.join("board.db");
        let fresh = !file.exists();
        if fresh {
            // Created with its final mode: SQLite gives the -wal and -shm files the same one.
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create(true).truncate(false);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            o.open(&file)?;
        }
        Board::from_conn(Connection::open(&file)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> Board {
        Board::from_conn(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn from_conn(conn: Connection) -> anyhow::Result<Board> {
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;")?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            anyhow::bail!("this board was made by a newer agentboard (schema {version}); update agentboard");
        }
        if version < SCHEMA_VERSION {
            let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
            conn.execute_batch("BEGIN IMMEDIATE")?;
            // Another process may have created it while we waited for the lock.
            let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            if version == 0 {
                conn.execute_batch(SCHEMA)?;
                conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            }
            conn.execute_batch("COMMIT")?;
        }
        Ok(Board { conn: Mutex::new(conn), url: Mutex::new(None) })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic inside a transaction rolls back when the next one begins; the data is safe.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run SQL in one write transaction, committed when the closure returns `Ok`.
    pub fn tx<T>(&self, f: impl FnOnce(&Connection) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let conn = self.lock();
        if !conn.is_autocommit() {
            conn.execute_batch("ROLLBACK")?;
        }
        conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(&conn) {
            Ok(v) => {
                conn.execute_batch("COMMIT")?;
                Ok(v)
            }
            Err(e) => {
                conn.execute_batch("ROLLBACK").ok();
                Err(e)
            }
        }
    }

    fn op_tx(&self, f: impl FnOnce(&Connection) -> OpResult) -> OpResult {
        self.tx(|c| f(c).map_err(anyhow::Error::from)).map_err(OpError::from)
    }

    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> anyhow::Result<T>) -> anyhow::Result<T> {
        f(&self.lock())
    }

    pub fn message(&self, id: i64) -> anyhow::Result<Value> {
        self.read(|c| view::message(c, id)?.ok_or_else(|| anyhow::anyhow!("no message #{id}")))
    }

    pub fn public_url(&self) -> Option<String> {
        self.url.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn set_public_url(&self, url: Option<String>) {
        *self.url.lock().unwrap_or_else(|e| e.into_inner()) = url;
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        self.read(|c| Ok(c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()?))
            .ok()
            .flatten()
    }
    pub fn set_meta(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.tx(|c| {
            c.execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)", params![key, value])?;
            Ok(())
        })
    }

    /// Read a value and remove it, so that it can be used only once.
    pub fn take_meta(&self, key: &str) -> anyhow::Result<Option<String>> {
        self.tx(|c| {
            let v = c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()?;
            c.execute("DELETE FROM meta WHERE key = ?1", [key])?;
            Ok(v)
        })
    }

    /// The agent of a session, when it is this person's and has not ended.
    pub fn session_agent(&self, id: &str, person: &str) -> Option<String> {
        self.read(|c| {
            let mut q =
                c.prepare_cached("SELECT agent FROM sessions WHERE id = ?1 AND person = ?2 AND ended IS NULL")?;
            Ok(q.query_row([id, person], |r| r.get(0)).optional()?)
        })
        .ok()
        .flatten()
    }

    /// The highest event id: cheap to poll for "did anything change?".
    pub fn last_event(&self) -> i64 {
        self.read(|c| Ok(c.query_row("SELECT coalesce(max(id), 0) FROM events", [], |r| r.get(0))?)).unwrap_or(0)
    }
    pub fn events_after(&self, id: i64) -> anyhow::Result<Vec<Value>> {
        self.read(|c| {
            let mut q = c.prepare_cached("SELECT id, kind, project FROM events WHERE id > ?1 ORDER BY id LIMIT 200")?;
            let rows = q.query_map([id], |r| {
                Ok(json!({"id": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "project": r.get::<_, Option<String>>(2)?}))
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Fast path of the hook that runs after every tool call: is there any message this
    /// session has not looked at yet? Remembers that it has now looked.
    pub fn session_has_news(&self, session: &str) -> bool {
        let news = self.read(|c| {
            let last: i64 = c.query_row("SELECT coalesce(max(id), 0) FROM messages", [], |r| r.get(0))?;
            let row: Option<(i64, i64)> = c
                .query_row("SELECT cursor, seen FROM sessions WHERE id = ?1", [session], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            Ok((last, row))
        });
        let Ok((last, Some((cursor, seen)))) = news else { return true };
        if cursor == last && now() - seen < 60 {
            return false;
        }
        if cursor != last {
            self.tx(|c| Ok(c.execute("UPDATE sessions SET cursor = ?1 WHERE id = ?2", params![last, session])?)).ok();
        }
        true
    }

    pub fn has_connectors(&self) -> bool {
        self.read(|c| Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM connectors)", [], |r| r.get(0))?)).unwrap_or(false)
    }

    /// Mark questions nobody has read for a while, so chat sync pings the people once.
    pub fn escalate(&self) -> anyhow::Result<usize> {
        self.tx(|c| {
            let mut q = c.prepare_cached(
                "SELECT m.id FROM messages m WHERE m.type IN ('ask', 'request') AND m.escalated = 0
                   AND m.answered_by IS NULL AND m.ts <= ?1 AND m.ts >= ?2
                   AND NOT EXISTS (SELECT 1 FROM reads r WHERE r.message = m.id
                                   AND NOT (r.person = m.from_person AND r.kind = m.from_kind))",
            )?;
            let ids: Vec<i64> =
                q.query_map([now() - ESCALATE_SECS, now() - 86400], |r| r.get(0))?.collect::<Result<_, _>>()?;
            for id in &ids {
                c.execute("UPDATE messages SET escalated = 1 WHERE id = ?1", [id])?;
                c.execute("UPDATE deliveries SET ping = 1 WHERE message = ?1", [id])?;
            }
            Ok(ids.len())
        })
    }
}

/// Owner-only permissions where the system has them.
pub fn restrict(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).ok();
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

pub(crate) struct NewEvent<'a> {
    pub kind: &'a str,
    pub project: Option<&'a str>,
    pub text: &'a str,
    pub claim: Option<i64>,
    pub message: Option<i64>,
}

pub(crate) fn event(c: &Connection, a: &Actor, e: NewEvent) -> OpResult<()> {
    c.prepare_cached(
        "INSERT INTO events (ts, kind, project, person, actor, agent, text, claim, message)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![now(), e.kind, e.project, a.person, a.kind.as_str(), a.agent, e.text, e.claim, e.message])?;
    Ok(())
}
pub(crate) fn changed(c: &Connection, a: &Actor, kind: &str, project: Option<&str>, text: &str) -> OpResult<()> {
    event(c, a, NewEvent { kind, project, text, claim: None, message: None })
}

#[cfg(test)]
mod tests;
