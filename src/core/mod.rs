//! The board: one SQLite file and the operations on it.
//!
//! Every action of a person or an agent goes through [`Board::call`] in `ops.rs`. This is the same for the
//! CLI, the web UI, MCP, the hooks and chat. The server and chat sync also store records of their own, such
//! as which chat post belongs to which message. They use [`Board::tx`] and [`Board::set_meta`] for that.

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

pub use rules::presets;
pub use setup::web_url;

const SCHEMA: &str = include_str!("schema.sql");
const SCHEMA_VERSION: i64 = 1;

/// A claim is stale after this many seconds without a sign of life. Then any agent may take it over.
pub const STALE_SECS: i64 = 6 * 3600;
/// A session is live until this many seconds after its last hook, call or heartbeat.
pub const LIVE_SECS: i64 = 3600;
/// Chat sync pings the person about a question that nobody read for this many seconds.
pub const ESCALATE_SECS: i64 = 15 * 60;

/// Who acts: a person, a coding agent, or the board itself.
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
    /// Read a kind. An unknown one counts as an agent, because an agent has the fewest rights.
    pub fn parse(s: &str) -> Kind {
        match s {
            "human" => Kind::Human,
            "system" => Kind::System,
            _ => Kind::Agent,
        }
    }
}

/// Who calls an operation. `person` and `kind` come from a key, a linked chat account or the login on this
/// machine. They never come from the text of a message.
#[derive(Debug, Clone)]
pub struct Actor {
    pub person: String,
    pub kind: Kind,
    /// The agent session, if the call comes from one.
    pub session: Option<String>,
    /// Which agent, such as `claude`. The agent says this itself, so no permission depends on it.
    pub agent: Option<String>,
    /// Where the call came from, such as `cli`, `ui` or `slack`. This is only for display.
    pub via: String,
    pub origin: Option<Origin>,
}

impl Actor {
    pub fn new(person: &str, kind: Kind, via: &str) -> Actor {
        Actor { person: person.into(), kind, session: None, agent: None, via: via.into(), origin: None }
    }
}

/// The chat post that a message came from. Chat sync must not post the message there again.
#[derive(Debug, Clone)]
pub struct Origin {
    pub channel: i64,
    pub external_id: String,
    pub external_thread: Option<String>,
}

/// Why the board refused an operation. docs/api.md lists the codes. `message` is for the person or agent that
/// called. For some codes, `data` has more, such as the claim on a task that is taken.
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
/// Get the `OpError` back out of an `anyhow` error. Any other error becomes `internal`.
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

/// `n` random bytes as URL-safe base64. It never starts with `-`, because an invite's code can be an argument
/// of a command, and there it would look like an option.
pub fn random_token(n: usize) -> String {
    use base64::Engine;
    let mut buf = vec![0u8; n];
    loop {
        getrandom::fill(&mut buf).expect("the system has no randomness");
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&buf);
        if !token.starts_with('-') {
            return token;
        }
    }
}

pub fn sha256(s: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// How long to wait for another process that uses the board.
const BUSY: std::time::Duration = std::time::Duration::from_secs(10);

fn busy(e: &anyhow::Error) -> bool {
    e.downcast_ref::<rusqlite::Error>().and_then(|e| e.sqlite_error_code()) == Some(rusqlite::ErrorCode::DatabaseBusy)
}

/// Set up a connection, and create the tables if the board is new.
fn prepare(conn: &Connection) -> anyhow::Result<()> {
    if !conn.is_autocommit() {
        conn.execute_batch("ROLLBACK")?; // from a try that failed half-way
    }
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;")?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA_VERSION {
        anyhow::bail!("this board was made by a newer agentboard (schema {version}); update agentboard");
    }
    if version < SCHEMA_VERSION {
        let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        // Another process can create the tables while we wait for the lock.
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            conn.execute_batch(SCHEMA)?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        conn.execute_batch("COMMIT")?;
    }
    Ok(())
}

/// An open board. It has one connection behind a lock, so the calls in this process run one after the other.
/// SQLite's own lock does the same between processes.
pub struct Board {
    conn: Mutex<Connection>,
    /// The address for links in chat and invites. It is known only while the server runs.
    url: Mutex<Option<String>>,
}

impl Board {
    /// Open the board in `dir`. If there is none, create it. There is only one schema version so far, so this
    /// has no code to upgrade an older board.
    pub fn open(dir: &Path) -> anyhow::Result<Board> {
        if !dir.exists() {
            std::fs::create_dir_all(dir)?;
            restrict(dir, 0o700);
        }
        let file = dir.join("board.db");
        let fresh = !file.exists();
        if fresh {
            // Make the file private first, because SQLite gives its -wal and -shm files the same mode.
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
        conn.busy_timeout(BUSY)?;
        // Many processes can be the first on a new board. While one of them turns on WAL, SQLite can tell the
        // others "busy" at once, without the timeout.
        let until = std::time::Instant::now() + BUSY;
        loop {
            match prepare(&conn) {
                Err(e) if busy(&e) && std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                done => break done?,
            }
        }
        Ok(Board { conn: Mutex::new(conn), url: Mutex::new(None) })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // After a panic we can still use the connection, because `tx` rolls back an unfinished transaction.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run SQL in one write transaction. If the closure returns `Ok`, this commits it. The closure must not
    /// use the board itself. We hold the lock, so that call would wait forever.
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

    /// The same for an operation. It returns the `OpError` of the closure.
    fn op_tx(&self, f: impl FnOnce(&Connection) -> OpResult) -> OpResult {
        self.tx(|c| f(c).map_err(anyhow::Error::from)).map_err(OpError::from)
    }

    /// Run SQL that only reads, without a transaction. This holds the same lock as [`Board::tx`].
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

    /// A setting of the board itself, such as its `name`.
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

    /// Read a value and delete it, so that it works only once.
    pub fn take_meta(&self, key: &str) -> anyhow::Result<Option<String>> {
        self.tx(|c| {
            let v = c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()?;
            c.execute("DELETE FROM meta WHERE key = ?1", [key])?;
            Ok(v)
        })
    }

    /// The agent of a session. `None` if the session belongs to another person or ended.
    pub fn session_agent(&self, id: &str, person: &str) -> Option<String> {
        self.read(|c| {
            let mut q =
                c.prepare_cached("SELECT agent FROM sessions WHERE id = ?1 AND person = ?2 AND ended IS NULL")?;
            Ok(q.query_row([id, person], |r| r.get(0)).optional()?)
        })
        .ok()
        .flatten()
    }

    /// The highest event id. Every change adds an event, so this number tells if anything changed. The query
    /// is cheap, so callers can ask often.
    pub fn last_event(&self) -> i64 {
        self.read(|c| Ok(c.query_row("SELECT coalesce(max(id), 0) FROM events", [], |r| r.get(0))?)).unwrap_or(0)
    }
    /// The events for the live updates of open pages, oldest first and at most 200 at a time.
    pub fn events_after(&self, id: i64) -> anyhow::Result<Vec<Value>> {
        self.read(|c| {
            let mut q = c.prepare_cached("SELECT id, kind, project FROM events WHERE id > ?1 ORDER BY id LIMIT 200")?;
            let rows = q.query_map([id], |r| {
                Ok(json!({"id": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "project": r.get::<_, Option<String>>(2)?}))
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Are there messages that this session did not look at yet? A hook asks this after every tool call, so
    /// it must be quick. It also saves that the session looked. It says yes at least once a minute, because
    /// the full check that follows also shows that the session is alive.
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

    /// Mark the questions that nobody read for a while. Chat sync then pings people once about each of them.
    /// After a day it is too late for a ping.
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

/// Set the permissions of a file, on systems that have them. This ignores errors.
pub fn restrict(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).ok();
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// A line for the activity view. `kind` is one of the kinds in docs/api.md, such as `claim.done`.
pub(crate) struct NewEvent<'a> {
    pub kind: &'a str,
    pub project: Option<&'a str>,
    pub text: &'a str,
    pub claim: Option<i64>,
    pub message: Option<i64>,
}

/// Record what happened. Open pages reload when there is a new event. So every change that people must see
/// needs one.
pub(crate) fn event(c: &Connection, a: &Actor, e: NewEvent) -> OpResult<()> {
    c.prepare_cached(
        "INSERT INTO events (ts, kind, project, person, actor, agent, text, claim, message)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![now(), e.kind, e.project, a.person, a.kind.as_str(), a.agent, e.text, e.claim, e.message])?;
    Ok(())
}
/// Record an event that belongs to no claim and no message.
pub(crate) fn changed(c: &Connection, a: &Actor, kind: &str, project: Option<&str>, text: &str) -> OpResult<()> {
    event(c, a, NewEvent { kind, project, text, claim: None, message: None })
}

#[cfg(test)]
mod tests;
