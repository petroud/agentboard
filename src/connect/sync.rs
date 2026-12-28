//! Chat sync. It posts board messages in chat and brings what linked people write in chat to the board. It
//! also shows in chat that somebody read or answered a message.
//!
//! A row in `deliveries` stands for one message in one channel. `src/core/messages.rs` makes a row with the
//! status `pending`, and this module posts it.
//!
//! Everything that this module must remember is in the database, so it can stop at any point:
//!
//! - `attempts` goes up before each request. So after a crash, we know that the post may already be in
//!   chat, and the connector looks for it ([`Card::retry`]). `attempts` also shows whose post it is. It is 1
//!   or more for our own posts and 0 for a post that a person wrote, which we can't edit.
//! - The board saves a post from chat together with its external id. We save the cursor of the channel
//!   after the whole batch. After a crash in between, we read the batch again and skip the posts that the
//!   board already has.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::{Card, Cause, Connector, Inbound, Reaction, cause};
use crate::core::{self, Actor, Board, Kind, NewEvent, Origin, now};

/// We give up on a post after the service refused it this many times.
const MAX_ATTEMPTS: i64 = 8;
/// The longest wait between two tries, in seconds.
const MAX_BACKOFF: i64 = 15 * 60;
/// The same while the service is down or rejects the token. Then we never give up.
const MAX_OUTAGE_BACKOFF: i64 = 5 * 60;
/// How many posts, and how many edits, pings and reactions, one round sends at most. This keeps the wait for
/// new posts from chat short.
const PER_ROUND: usize = 15;
/// We look for new replies in a thread until its last message is this old.
const WATCH_SECS: i64 = 7 * 86400;
/// The most threads per channel that we look into.
const WATCH_MAX: i64 = 60;
/// We add reactions to a post until it is this old.
const REACT_SECS: i64 = 14 * 86400;
/// How a link code starts. A person posts the code in chat to link their account. See [`link`].
const CODE: &str = "agentboard-link-";

/// What one round did. The tests check the counts.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Report {
    pub posted: usize,
    pub edited: usize,
    pub pinged: usize,
    pub reacted: usize,
    pub imported: usize,
    pub linked: usize,
    pub errors: Vec<String>,
    /// The channels where something happened.
    busy: Vec<i64>,
}

/// A synced channel, as the database has it.
struct Channel {
    id: i64,
    project: Option<String>,
    external: String,
    cursor: String,
    error: Option<String>,
    last_ok: Option<i64>,
}

// --- Running ----------------------------------------------------------------------------

/// The thread for one service.
struct Worker {
    token: String,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

/// Run chat sync until `stop`. Each connected service gets a thread of its own, so a slow service does not
/// hold up the other one. When a token changes, its thread starts again.
pub fn run(board: Arc<Board>, stop: Arc<AtomicBool>) {
    supervise(board, stop, &|kind, token| super::build(kind, token, super::api_base(kind).as_deref()).ok())
}

type Build<'a> = &'a dyn Fn(&str, &str) -> Option<Box<dyn Connector>>;

/// The loop of [`run`]. `build` makes the connectors, so that a test can pass its own.
pub(super) fn supervise(board: Arc<Board>, stop: Arc<AtomicBool>, build: Build) {
    let mut workers: HashMap<String, Worker> = HashMap::new();
    while !stop.load(Ordering::Relaxed) {
        let wanted: HashMap<String, String> = board.read(tokens).unwrap_or_default();
        let old: Vec<String> = workers
            .iter()
            .filter(|(kind, w)| wanted.get(*kind) != Some(&w.token) || w.thread.is_finished())
            .map(|(kind, _)| kind.clone())
            .collect();
        for w in old.iter().filter_map(|kind| workers.remove(kind)) {
            w.stop.store(true, Ordering::Relaxed);
            w.thread.join().ok();
        }
        for (kind, token) in wanted {
            if workers.contains_key(&kind) {
                continue;
            }
            let Some(connector) = build(&kind, &token) else { continue };
            let (board, stop) = (board.clone(), Arc::new(AtomicBool::new(false)));
            let flag = stop.clone();
            let thread = std::thread::spawn(move || work(&board, &*connector, &flag));
            workers.insert(kind, Worker { token, stop, thread });
        }
        nap(&stop, Duration::from_secs(1));
    }
    for w in workers.values() {
        w.stop.store(true, Ordering::Relaxed);
    }
    for (_, w) in workers {
        w.thread.join().ok();
    }
}

fn tokens(c: &Connection) -> Result<HashMap<String, String>> {
    let mut q = c.prepare_cached("SELECT kind, token FROM connectors")?;
    Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
}

/// Sleep, but wake up soon after `stop`.
fn nap(stop: &AtomicBool, time: Duration) {
    let end = Instant::now() + time;
    while !stop.load(Ordering::Relaxed) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100).min(time));
    }
}

/// The work of one thread: one round after another.
fn work(board: &Board, connector: &dyn Connector, stop: &AtomicBool) {
    let mut pace = Pace::default();
    // We start after a restart or with a new token. The old wait times may no longer apply, so try everything
    // now.
    let ready = "UPDATE deliveries SET next_try = 0 WHERE next_try > 0 AND status = 'pending'
       AND channel IN (SELECT id FROM channels WHERE connector = ?1)";
    board.tx(|db| Ok(db.execute(ready, [connector.kind()])?)).ok();
    while !stop.load(Ordering::Relaxed) {
        round(board, connector, Some(&mut pace));
        nap(stop, Duration::from_millis(500));
    }
}

/// When to read each channel next. We read a busy channel every 3 seconds and a quiet one every 15. While
/// reading fails, the wait grows to a minute.
#[derive(Default)]
struct Pace(HashMap<i64, (Instant, f64)>);

impl Pace {
    fn due(&self, channel: i64) -> bool {
        self.0.get(&channel).is_none_or(|(next, _)| *next <= Instant::now())
    }

    /// Plan the next read. All `channels` share the rate limit of the service, so the wait grows with their
    /// number. Slack allows 50 reads per minute.
    fn after(&mut self, channel: i64, channels: usize, outcome: Outcome) {
        let fast = (channels as f64 * 1.5).max(3.0);
        let wait = self.0.get(&channel).map_or(fast, |(_, w)| *w);
        let wait = match outcome {
            Outcome::Busy => fast,
            Outcome::Quiet => (wait * 1.25).clamp(fast, fast.max(15.0)),
            Outcome::Wait(secs) => secs as f64,
            Outcome::Failed => (wait * 2.0).clamp(fast, fast.max(60.0)),
        };
        self.0.insert(channel, (Instant::now() + Duration::from_secs_f64(wait), wait));
    }
}

/// How the last read of a channel went.
enum Outcome {
    Busy,
    Quiet,
    Wait(u64),
    Failed,
}

/// One round for every connector, which reads every channel once. The tests use this in place of [`run`].
#[cfg(test)]
pub fn step(board: &Board, connectors: &HashMap<String, Box<dyn Connector>>) -> Report {
    let mut all = Report::default();
    let mut kinds: Vec<&String> = connectors.keys().collect();
    kinds.sort();
    for kind in kinds {
        let r = round(board, &*connectors[kind], None);
        all.posted += r.posted;
        all.edited += r.edited;
        all.pinged += r.pinged;
        all.reacted += r.reacted;
        all.imported += r.imported;
        all.linked += r.linked;
        all.errors.extend(r.errors);
        all.busy.extend(r.busy);
    }
    all
}

/// Send what is due, then read the channels that are due. Without a `pace`, read all of them.
fn round(board: &Board, c: &dyn Connector, mut pace: Option<&mut Pace>) -> Report {
    let mut r = Report::default();
    // Posts go first, because the other steps need them. If a step finds that the service is down, skip the
    // rest.
    let steps = [outbound, edits, pings, reactions];
    for step in steps {
        match step(board, c, &mut r) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                r.errors.push(format!("{e:#}"));
                break;
            }
        }
    }
    let channels = match board.read(|db| channels(db, c.kind())) {
        Ok(list) => list,
        Err(e) => {
            r.errors.push(format!("{e:#}"));
            return r;
        }
    };
    for ch in &channels {
        if pace.as_ref().is_some_and(|p| !p.due(ch.id) && !r.busy.contains(&ch.id)) {
            continue;
        }
        let outcome = match inbound(board, c, ch, &mut r) {
            Ok(()) if r.busy.contains(&ch.id) => Outcome::Busy,
            Ok(()) => Outcome::Quiet,
            Err(e) => {
                if let Cause::Wait(secs) = cause(&e) {
                    Outcome::Wait(secs)
                } else {
                    r.errors.push(format!("{e:#}"));
                    fault(board, c.kind(), ch.id, &e).ok();
                    Outcome::Failed
                }
            }
        };
        if let Some(p) = pace.as_mut() {
            p.after(ch.id, channels.len(), outcome);
        }
    }
    r
}

fn channels(c: &Connection, kind: &str) -> Result<Vec<Channel>> {
    let mut q = c.prepare_cached(
        "SELECT id, project, external, cursor, error, last_ok FROM channels
         WHERE connector = ?1 AND enabled = 1 ORDER BY id",
    )?;
    let rows = q.query_map([kind], |r| {
        Ok(Channel {
            id: r.get(0)?,
            project: r.get(1)?,
            external: r.get(2)?,
            cursor: r.get(3)?,
            error: r.get(4)?,
            last_ok: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Tell the web UI that the state of the sync changed, so that it loads its data again.
fn changed(c: &Connection, project: Option<&str>, message: Option<i64>) -> Result<()> {
    let system = Actor::new("agentboard", Kind::System, "sync");
    core::event(c, &system, NewEvent { kind: "sync.changed", project, text: "", claim: None, message })?;
    Ok(())
}

/// Save an error where people see it: on the channel, and also on the connector if the whole service has the
/// problem.
fn fault(board: &Board, kind: &str, channel: i64, e: &anyhow::Error) -> Result<()> {
    let text = format!("{e:#}");
    board.tx(|c| {
        let n =
            c.execute("UPDATE channels SET error = ?1 WHERE id = ?2 AND error IS NOT ?1", params![text, channel])?;
        if matches!(cause(e), Cause::Token | Cause::Down) {
            c.execute("UPDATE connectors SET error = ?1 WHERE kind = ?2 AND error IS NOT ?1", params![text, kind])?;
        }
        if n > 0 { changed(c, None, None) } else { Ok(()) }
    })
}

// --- Board to chat ----------------------------------------------------------------------

/// A row of `deliveries` to work on.
struct Job {
    id: i64,
    message: i64,
    channel: i64,
    external: String,
    /// The channel is for all projects, so its posts must name their project.
    shared: bool,
    attempts: i64,
    external_id: Option<String>,
    external_thread: Option<String>,
}

/// The start of every query for jobs. `?1` is the kind of the connector and `?2` is the time now.
const JOB: &str =
    "SELECT d.id, d.message, d.channel, ch.external, ch.project IS NULL, d.attempts, d.external_id, d.external_thread
   FROM deliveries d JOIN channels ch ON ch.id = d.channel JOIN messages m ON m.id = d.message
   WHERE ch.connector = ?1 AND ch.enabled = 1 AND d.next_try <= ?2";

fn job(r: &rusqlite::Row) -> rusqlite::Result<Job> {
    Ok(Job {
        id: r.get(0)?,
        message: r.get(1)?,
        channel: r.get(2)?,
        external: r.get(3)?,
        shared: r.get(4)?,
        attempts: r.get(5)?,
        external_id: r.get(6)?,
        external_thread: r.get(7)?,
    })
}

/// How many seconds to wait after this many tries: 10, 20, 40 and so on.
fn backoff(attempts: i64) -> i64 {
    (10 << (attempts - 1).clamp(0, 10)).min(MAX_BACKOFF)
}

/// Post the messages that are due, oldest first. Returns `false` if the service can't take more now.
fn outbound(board: &Board, c: &dyn Connector, out: &mut Report) -> Result<bool> {
    for _ in 0..PER_ROUND {
        // A reply waits until every earlier message of its thread is in the channel.
        let sql = format!(
            "{JOB} AND d.status = 'pending' AND NOT EXISTS (
               SELECT 1 FROM deliveries e JOIN messages n ON n.id = e.message
               WHERE e.channel = d.channel AND e.status = 'pending' AND e.message < d.message
                 AND coalesce(n.thread, n.id) = coalesce(m.thread, m.id))
             ORDER BY d.message, d.id LIMIT 1"
        );
        let due =
            board.read(|db| Ok(db.prepare_cached(&sql)?.query_row(params![c.kind(), now()], job).optional()?))?;
        let Some(mut j) = due else { return Ok(true) };
        // Count the try before the request. The top of this file says why. `edit` is 1 when a card must change.
        // This post will show the current state, so 1 becomes 2. If the message changes again while we post,
        // `edit` goes back to 1.
        let before = j.attempts;
        j.attempts += 1;
        board.tx(|db| {
            db.execute(
                "UPDATE deliveries SET attempts = ?1, next_try = ?2, edit = min(edit, 1) * 2 WHERE id = ?3 AND status = 'pending'",
                params![j.attempts, now() + backoff(j.attempts), j.id],
            )?;
            Ok(())
        })?;
        let thread = board.read(|db| anchor(db, &j))?;
        let sent = match card(board, c.kind(), &j, thread.is_some()) {
            Ok(mut card) => {
                card.retry = before > 0;
                c.post(&j.external, thread.as_deref(), &card)
            }
            Err(e) => Err(e),
        };
        match sent {
            Ok(id) => {
                board.tx(|db| {
                    db.execute(
                        "UPDATE deliveries SET status = 'sent', external_id = ?1, external_thread = ?2, error = NULL,
                           next_try = 0, edit = CASE edit WHEN 1 THEN 1 ELSE 0 END WHERE id = ?3",
                        params![id, thread, j.id],
                    )?;
                    changed(db, None, Some(j.message))
                })?;
                out.posted += 1;
                out.busy.push(j.channel);
            }
            Err(e) => {
                let cause = cause(&e);
                if !matches!(cause, Cause::Wait(_)) {
                    out.errors.push(format!("{e:#}"));
                }
                board.tx(|db| postpone(db, c.kind(), &j, before, cause, &format!("{e:#}")))?;
                if matches!(cause, Cause::Down | Cause::Token | Cause::Setup) {
                    fault(board, c.kind(), j.channel, &e)?;
                }
                if matches!(cause, Cause::Wait(_) | Cause::Down | Cause::Token) {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// Plan the next try after a failed post. The cause decides which other posts wait too, and if this try
/// counts.
fn postpone(db: &Connection, kind: &str, j: &Job, before: i64, cause: Cause, error: &str) -> Result<()> {
    let hold = |until: i64, channel: Option<i64>| {
        db.execute(
            "UPDATE deliveries SET next_try = max(next_try, ?1) WHERE status = 'pending'
               AND channel IN (SELECT id FROM channels WHERE connector = ?2 AND (?3 IS NULL OR id = ?3))",
            params![until, kind, channel],
        )
    };
    let set = |attempts: i64, next: i64, error: Option<&str>| {
        db.execute(
            "UPDATE deliveries SET attempts = ?1, next_try = ?2, error = ?3 WHERE id = ?4",
            params![attempts, next, error, j.id],
        )
    };
    match cause {
        Cause::Wait(secs) => {
            // The service did not look at the post, so this try does not count.
            let until = now() + secs as i64;
            set(before, until, None)?;
            hold(until, None)?;
        }
        Cause::Down | Cause::Token => {
            let until = now() + backoff(j.attempts).min(MAX_OUTAGE_BACKOFF);
            set(j.attempts.min(MAX_ATTEMPTS - 2), until, Some(error))?;
            hold(until, None)?;
        }
        _ if j.attempts >= MAX_ATTEMPTS => {
            db.execute("UPDATE deliveries SET status = 'failed', error = ?1 WHERE id = ?2", params![error, j.id])?;
            changed(db, None, Some(j.message))?;
        }
        _ => {
            let until = now() + backoff(j.attempts);
            set(j.attempts, until, Some(error))?;
            if cause == Cause::Setup {
                // All other posts in this channel would fail for the same reason.
                hold(until, Some(j.channel))?;
            }
        }
    }
    Ok(())
}

/// The external id of the thread that this message belongs to in the channel. `None` if no message of the
/// thread is there yet.
fn anchor(c: &Connection, j: &Job) -> Result<Option<String>> {
    Ok(c.prepare_cached(
        "SELECT coalesce(d.external_thread, d.external_id) FROM deliveries d JOIN messages m ON m.id = d.message
         WHERE d.channel = ?1 AND d.external_id IS NOT NULL AND m.id != ?2
           AND coalesce(m.thread, m.id) = (SELECT coalesce(thread, id) FROM messages WHERE id = ?2)
         ORDER BY m.id LIMIT 1",
    )?
    .query_row(params![j.channel, j.message], |r| r.get(0))
    .optional()?)
}

/// Edit the posts whose message changed. For example, somebody answered the question or finished the task.
fn edits(board: &Board, c: &dyn Connector, out: &mut Report) -> Result<bool> {
    let jobs = some_jobs(board, c.kind(), "d.edit > 0 AND d.status = 'sent' AND d.external_id IS NOT NULL")?;
    for j in jobs {
        let mine = j.attempts > 0;
        // 2 means that we edit the post now. If the message changes again, `edit` goes back to 1.
        set(board, &j, "edit = CASE WHEN attempts > 0 THEN 2 ELSE 0 END")?;
        if !mine {
            continue; // a person wrote this post, so we can't edit it
        }
        let external_id = j.external_id.as_deref().unwrap_or_default();
        let done = card(board, c.kind(), &j, true).and_then(|card| c.edit(&j.external, external_id, &card));
        match done.as_ref().map_err(cause) {
            Ok(()) => {
                out.edited += 1;
                set(board, &j, "edit = CASE edit WHEN 1 THEN 1 ELSE 0 END, next_try = 0")?;
            }
            // Somebody deleted the post, or it is too old to edit. The replies in the thread still show what
            // happened.
            Err(Cause::Refused) => set(board, &j, "edit = CASE edit WHEN 1 THEN 1 ELSE 0 END, next_try = 0")?,
            Err(why) => {
                if !later(board, &j, why)? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// Ping the person about a question that nobody read. The ping is a short reply in the thread.
fn pings(board: &Board, c: &dyn Connector, out: &mut Report) -> Result<bool> {
    let jobs = some_jobs(board, c.kind(), "d.ping > 0 AND d.status = 'sent' AND d.external_id IS NOT NULL")?;
    for j in jobs {
        let m = board.message(j.message)?;
        let from = &m["from"];
        let read = m["reads"].as_array().into_iter().flatten().any(|r| {
            r["person"] != from["person"] || r["kind"] != from["kind"] // the sender's own read does not count
        });
        if m["open"] != true || read {
            set(board, &j, "ping = 0")?;
            continue;
        }
        let mentions = board.read(|db| accounts(db, c.kind(), &m))?;
        let minutes = ((now() - m["ts"].as_i64().unwrap_or(0)) / 60).max(1);
        let who = match m["to"].as_str() {
            Some(to) if mentions.is_empty() => format!("{}: ", board.read(|db| name(db, to))?),
            _ => String::new(),
        };
        let text = format!("{who}nobody has read this for {minutes} minutes. Can you take a look?");
        let thread = j.external_thread.as_deref().or(j.external_id.as_deref());
        let card = Card { thread_title: str_of(&m, "subject"), ..Card::notice(text, mentions) };
        match c.post(&j.external, thread, &card).as_ref().map_err(cause) {
            Ok(_) => {
                out.pinged += 1;
                out.busy.push(j.channel);
                set(board, &j, "ping = 0, next_try = 0")?;
            }
            Err(Cause::Refused) => set(board, &j, "ping = 0, next_try = 0")?,
            Err(why) => {
                if !later(board, &j, why)? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// Add 👀 to a person's post after somebody else read it on the board, and ✅ after somebody answered it.
fn reactions(board: &Board, c: &dyn Connector, out: &mut Report) -> Result<bool> {
    let want = "CASE WHEN m.answered_by IS NOT NULL THEN 2
        WHEN EXISTS (SELECT 1 FROM reads r WHERE r.message = m.id AND (r.person != m.from_person OR r.kind != m.from_kind))
        THEN 1 ELSE 0 END";
    let filter = format!(
        "d.reacted < 2 AND d.attempts = 0 AND d.status = 'sent' AND d.external_id IS NOT NULL
         AND m.ts > unixepoch() - {REACT_SECS} AND d.reacted < {want}"
    );
    for j in some_jobs(board, c.kind(), &filter)? {
        let answered: bool = board.read(|db| {
            let sql = "SELECT answered_by IS NOT NULL FROM messages WHERE id = ?1";
            Ok(db.query_row(sql, [j.message], |r| r.get(0))?)
        })?;
        let reaction = if answered { Reaction::Done } else { Reaction::Seen };
        let external_id = j.external_id.as_deref().unwrap_or_default();
        match c.react(&j.external, external_id, reaction).as_ref().map_err(cause) {
            Ok(()) => {
                out.reacted += 1;
                set(board, &j, if answered { "reacted = 2" } else { "reacted = 1" })?;
            }
            // Somebody deleted the post, or the bot may not react here. Don't try this post again.
            Err(Cause::Refused | Cause::Setup) => set(board, &j, "reacted = 2")?,
            Err(why) => {
                if !later(board, &j, why)? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// The next jobs that match `filter`, for one round.
fn some_jobs(board: &Board, kind: &str, filter: &str) -> Result<Vec<Job>> {
    let sql = format!("{JOB} AND {filter} ORDER BY d.message, d.id LIMIT {PER_ROUND}");
    board.read(|db| {
        let mut q = db.prepare_cached(&sql)?;
        Ok(q.query_map(params![kind, now()], job)?.collect::<rusqlite::Result<_>>()?)
    })
}

/// Change the row of a job. `what` is SQL from this file, never text from outside.
fn set(board: &Board, j: &Job, what: &str) -> Result<()> {
    board.tx(|db| {
        db.prepare_cached(&format!("UPDATE deliveries SET {what} WHERE id = ?1"))?.execute([j.id])?;
        Ok(())
    })
}

/// Plan the next try of an edit, a ping or a reaction. Returns `false` if the whole service has to wait.
fn later(board: &Board, j: &Job, why: Cause) -> Result<bool> {
    let secs = match why {
        Cause::Wait(secs) => secs as i64,
        Cause::Setup => MAX_BACKOFF,
        _ => 60,
    };
    set(board, j, &format!("next_try = {}", now() + secs))?;
    Ok(why == Cause::Setup)
}

// --- Cards ------------------------------------------------------------------------------

fn str_of(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

/// The name of a person, or their handle if there is no such person.
fn name(c: &Connection, person: &str) -> Result<String> {
    let found =
        c.prepare_cached("SELECT name FROM people WHERE id = ?1")?.query_row([person], |r| r.get(0)).optional()?;
    Ok(found.unwrap_or_else(|| person.to_string()))
}

/// The accounts to ping for a message. If it has no recipient, these are all people except the writer and
/// the people who are away.
fn accounts(c: &Connection, kind: &str, m: &Value) -> Result<Vec<String>> {
    let from = &m["from"];
    let writer = if from["kind"] == "human" { from["person"].as_str() } else { None };
    let mut q = c.prepare_cached(
        "SELECT l.external FROM links l JOIN people p ON p.id = l.person WHERE l.connector = ?1 AND p.removed = 0
           AND CASE WHEN ?2 IS NULL THEN p.away_since IS NULL AND l.person IS NOT ?3 ELSE l.person = ?2 END
         ORDER BY l.person LIMIT 20",
    )?;
    let rows = q.query_map(params![kind, m["to"].as_str(), writer], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The sender in words: "Ada's Claude" for an agent and "Ada" for a person.
fn who(from: &Value) -> String {
    let name = str_of(from, "name");
    let agent = match from["agent"].as_str().unwrap_or("agent") {
        "opencode" => "OpenCode".to_string(),
        "agent" => "agent".to_string(),
        a => a.chars().take(1).flat_map(char::to_uppercase).chain(a.chars().skip(1)).collect(),
    };
    match from["kind"].as_str() {
        Some("agent") => format!("{name}'s {agent}"),
        Some("system") => "Agent Board".to_string(),
        _ => name,
    }
}

/// Make the card of a message. It never contains the `details`, because those are for agents. `threaded`
/// tells if the post goes in the thread of its conversation.
fn card(board: &Board, kind: &str, j: &Job, threaded: bool) -> Result<Card> {
    let m = board.message(j.message)?;
    let (m_type, open) = (str_of(&m, "type"), m["open"] == true);
    let from = &m["from"];
    let via = match from["via"].as_str() {
        Some("slack") if kind != "slack" => " on Slack",
        Some("discord") if kind != "discord" => " on Discord",
        _ => "",
    };
    let who = who(from) + via;
    let (to, claim, root, project, answerer) = board.read(|db| {
        let to = m["to"].as_str().map(|p| name(db, p)).transpose()?;
        let claim: Option<(String, Option<String>)> = match m["claim"]["id"].as_i64() {
            Some(id) => db
                .query_row("SELECT status, summary FROM claims WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?,
            None => None,
        };
        let root: String = db.query_row(
            "SELECT subject FROM messages WHERE id = (SELECT coalesce(thread, id) FROM messages WHERE id = ?1)",
            [j.message],
            |r| r.get(0),
        )?;
        let project: Option<String> = match m["project"].as_str() {
            Some(p) if j.shared => {
                db.query_row("SELECT name FROM projects WHERE id = ?1", [p], |r| r.get(0)).optional()?
            }
            _ => None,
        };
        let answerer = m["answer"]["person"].as_str().map(|p| name(db, p)).transpose()?;
        Ok((to, claim, root, project, answerer))
    })?;
    let to_agents = m["for"] == "agents";
    let target = match (&to, to_agents) {
        (Some(p), true) => format!("{p}'s agent"),
        (Some(p), false) => p.clone(),
        (None, true) => "the agents".to_string(),
        (None, false) => String::new(),
    };
    let key = str_of(&m["claim"], "key");
    let headline = match m_type.as_str() {
        "ask" | "request" if !open => match target.as_str() {
            "" => format!("✅ {who} asked"),
            t => format!("✅ {who} asked {t}"),
        },
        "ask" if target.is_empty() => format!("❓ {who} has a question"),
        "ask" => format!("❓ {who} asks {target}"),
        "request" if target.is_empty() => format!("📌 {who} has a request"),
        "request" => format!("📌 {who} needs something from {target}"),
        "alert" => format!("🚨 {who}"),
        "task" => match claim.as_ref().map(|(status, summary)| (status.as_str(), summary.as_deref().unwrap_or(""))) {
            Some(("done", _)) => format!("✅ {who} finished {key}"),
            Some(("released", s)) if s.starts_with("taken over by") => format!("🔁 {key} was {s}"),
            Some(("released", _)) => format!("↩️ {who} put {key} back"),
            _ => format!("🛠️ {who} claimed {key}"),
        },
        "update" => format!("📝 {who}"),
        "reply" => format!("💬 {who}"),
        _ if target.is_empty() => format!("ℹ️ {who}"),
        _ => format!("ℹ️ {who}, for {target}"),
    };
    // The thread of this reply is not in this channel, so say what the reply is about.
    let is_root = m["thread"].as_i64().is_none_or(|t| t == j.message);
    let headline = if is_root || threaded { headline } else { format!("{headline}, about “{root}”") };
    let options: Vec<String> =
        m["options"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
    let mut footer = match (m_type.as_str(), open, &answerer) {
        ("ask" | "request", _, Some(p)) => {
            format!("Answered by {p}: {}", core::text::clip(&str_of(&m["answer"], "text"), 80))
        }
        ("ask" | "request", true, _) if !options.is_empty() => "Reply with the number in this thread".to_string(),
        ("ask" | "request", true, _) if to_agents => "For agents: their answer will show up here".to_string(),
        ("ask" | "request", true, _) => "Reply in this thread to answer".to_string(),
        _ => String::new(),
    };
    if let Some(p) = project {
        footer = if footer.is_empty() { p } else { format!("{p}  ·  {footer}") };
    }
    // A message for agents pings nobody, because their people don't have to act. An alert pings everyone.
    let ping = !to_agents
        && match m_type.as_str() {
            "ask" | "request" => open && to.is_some(),
            "alert" => true,
            _ => false,
        };
    Ok(Card {
        id: j.message,
        headline,
        subject: str_of(&m, "subject"),
        body: str_of(&m, "body"),
        footer,
        options,
        mentions: if ping { board.read(|db| accounts(db, kind, &m))? } else { vec![] },
        url: board.public_url().map(|u| {
            // This is the page of the conversation in the web UI.
            format!("{}/#/talk/{}", u.trim_end_matches('/'), m["thread"].as_i64().unwrap_or(j.message))
        }),
        thread_title: root,
        retry: false,
    })
}

// --- Chat to board ----------------------------------------------------------------------

/// Read the new posts of a channel and bring them to the board.
fn inbound(board: &Board, c: &dyn Connector, ch: &Channel, out: &mut Report) -> Result<()> {
    let watch: Vec<String> = board.read(|db| {
        let mut q = db.prepare_cached(
            "SELECT coalesce(d.external_thread, d.external_id) AS t FROM deliveries d JOIN messages m ON m.id = d.message
             WHERE d.channel = ?1 AND d.external_id IS NOT NULL AND m.ts > ?2 GROUP BY t ORDER BY max(m.id) DESC LIMIT ?3",
        )?;
        let rows = q.query_map(params![ch.id, now() - WATCH_SECS, WATCH_MAX], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })?;
    let (posts, cursor) = c.poll(&ch.external, &ch.cursor, &watch)?;
    if !posts.is_empty() {
        out.busy.push(ch.id);
    }
    for p in &posts {
        take(board, c, ch, p, out)?;
    }
    // Save the cursor last. After a crash before this point, we read the batch again and lose nothing.
    let stale = ch.last_ok.is_none_or(|t| now() - t >= 30);
    // This read worked, but posts may still fail. So keep the error while a failed post waits.
    let healed = ch.error.is_some()
        && board.read(|db| {
            let sql = "SELECT NOT EXISTS (SELECT 1 FROM deliveries WHERE channel = ?1 AND status = 'pending' AND error IS NOT NULL)";
            Ok(db.prepare_cached(sql)?.query_row([ch.id], |r| r.get(0))?)
        })?;
    if cursor != ch.cursor || healed || stale {
        board.tx(|db| {
            db.execute(
                "UPDATE channels SET cursor = ?1, last_ok = ?2, error = CASE WHEN ?3 THEN NULL ELSE error END
                 WHERE id = ?4 AND external = ?5",
                params![cursor, now(), healed, ch.id, ch.external],
            )?;
            db.execute("UPDATE connectors SET error = NULL WHERE kind = ?1 AND error IS NOT NULL", [c.kind()])?;
            // The first time, the web UI still says "not used yet".
            if healed || ch.last_ok.is_none() { changed(db, ch.project.as_deref(), None) } else { Ok(()) }
        })?;
    }
    Ok(())
}

/// Handle one post from chat. An error stops the batch, and the next round reads it again.
fn take(board: &Board, c: &dyn Connector, ch: &Channel, p: &Inbound, out: &mut Report) -> Result<()> {
    let known: bool = board.read(|db| {
        Ok(db
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM deliveries WHERE channel = ?1 AND external_id = ?2)")?
            .query_row(params![ch.id, p.external_id], |r| r.get(0))?)
    })?;
    if known {
        return Ok(());
    }
    let say = |text: String| {
        let thread = p.thread.as_deref().unwrap_or(&p.external_id);
        let card = Card { thread_title: "Agent Board".into(), ..Card::notice(text, vec![p.user.clone()]) };
        c.post(&ch.external, Some(thread), &card)
    };
    if let Some(code) = find_code(&p.text) {
        // A post with a code never becomes a message, even if the code is wrong.
        match board.tx(|db| link(db, c.kind(), ch, p, &code))? {
            Some(name) => {
                out.linked += 1;
                c.react(&ch.external, &p.external_id, Reaction::Done).ok();
                say(format!("Linked. What you write in this channel now reaches the board as {name}.")).ok();
            }
            None => {
                say("This code is used or expired. Run `agentboard link` for a new one.".into()).ok();
            }
        }
        return Ok(());
    }
    let person: Option<String> = board.read(|db| person(db, c.kind(), &p.user))?;
    let Some(person) = person else {
        // Anyone can be in a channel, and the board accepts messages only from its own people. Tell a stranger
        // this once per channel.
        let hint = format!("chat.hint {} {}", ch.id, p.user);
        if board.meta(&hint).is_none() {
            board.set_meta(&hint, &now().to_string())?;
            say("I pass on messages only from people I know. If you are on this board, run `agentboard link` and post the \
                 code it prints here."
                .into())
            .ok();
        }
        return Ok(());
    };
    if p.text.trim().is_empty() {
        return Ok(());
    }
    let (params, actor) = board.read(|db| {
        let origin = Origin { channel: ch.id, external_id: p.external_id.clone(), external_thread: p.thread.clone() };
        let actor = Actor { origin: Some(origin), ..Actor::new(&person, Kind::Human, c.kind()) };
        let root = match &p.thread {
            Some(t) => board_thread(db, ch.id, t)?,
            None => None,
        };
        Ok((as_message(db, c.kind(), ch, p, &person, root)?, actor))
    })?;
    match board.call(&actor, "send", params) {
        Ok(_) => out.imported += 1,
        Err(e) if e.code == "internal" => return Err(e.into()),
        // The board refused the message, for example because it contains a secret. The person can't see that in
        // chat, so tell them.
        Err(e) => {
            say(format!("The board did not take this: {}", e.message)).ok();
        }
    }
    Ok(())
}

/// The board thread for a thread in chat, or for a post that somebody replied to.
fn board_thread(c: &Connection, channel: i64, external: &str) -> Result<Option<i64>> {
    Ok(c.prepare_cached(
        "SELECT coalesce(m.thread, m.id) FROM deliveries d JOIN messages m ON m.id = d.message
         WHERE d.channel = ?1 AND (d.external_id = ?2 OR d.external_thread = ?2) ORDER BY m.id LIMIT 1",
    )?
    .query_row(params![channel, external], |r| r.get(0))
    .optional()?)
}

/// The parameters of `send` for a post. A post in the thread `root` becomes a reply. Any other post becomes an
/// `ask` if it ends with a question mark, and otherwise an `fyi`. If it mentions exactly one person, it is for
/// that person.
fn as_message(
    c: &Connection,
    kind: &str,
    ch: &Channel,
    p: &Inbound,
    person_id: &str,
    root: Option<i64>,
) -> Result<Value> {
    if let Some(root) = root {
        let (re, text) = answer_to(c, root, person_id, &p.text)?;
        return Ok(json!({"re": re, "text": text}));
    }
    let first = p.text.trim().lines().next().unwrap_or("").trim_end();
    let mut people: Vec<String> =
        p.mentions.iter().filter_map(|u| person(c, kind, u).transpose()).collect::<Result<_>>()?;
    people.retain(|id| id != person_id);
    people.dedup();
    let to = if people.len() == 1 { people.pop() } else { None };
    let question = first.ends_with('?') || p.text.trim_end().ends_with('?');
    let project = ch.project.as_deref();
    Ok(
        json!({"text": p.text, "for": "all", "type": if question { "ask" } else { "fyi" }, "to": to, "project": project}),
    )
}

/// Find the message that a reply in a thread answers, and the text to send.
///
/// A thread can hold several questions, because an agent asks in the thread of its task. The reply answers
/// the newest open question for this person. If there is none, it answers the first message. If the reply
/// chooses an option, as in "2" or "ship it", the text to send is that option.
fn answer_to(c: &Connection, root: i64, person: &str, text: &str) -> Result<(i64, String)> {
    let mut q = c.prepare_cached(
        "SELECT id, options, answered_by IS NULL FROM messages
         WHERE coalesce(thread, id) = ?1 AND type IN ('ask', 'request')
           AND (id = ?1 OR (answered_by IS NULL AND audience != 'agents'))
           AND NOT (from_kind = 'human' AND from_person = ?2) AND (to_person IS NULL OR to_person = ?2)
         ORDER BY answered_by IS NULL DESC, id DESC LIMIT 20",
    )?;
    let asks: Vec<(i64, Vec<String>, bool)> = q
        .query_map(params![root, person], |r| {
            let options: String = r.get(1)?;
            Ok((r.get(0)?, serde_json::from_str(&options).unwrap_or_default(), r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if let Some((id, label)) = asks.iter().find_map(|(id, options, _)| Some((*id, pick(options, text)?))) {
        return Ok((id, label));
    }
    let open = asks.iter().find(|(_, _, open)| *open).map(|(id, ..)| *id);
    Ok((open.unwrap_or(root), text.to_string()))
}

/// The option that a text chooses, by number ("2", "2.", "#2" or "2️⃣") or by its words.
fn pick(options: &[String], text: &str) -> Option<String> {
    let said: String = text.trim().chars().filter(|c| !matches!(c, '\u{FE0F}' | '\u{20E3}')).collect();
    let said = said.trim_matches(|c: char| matches!(c, '*' | '`' | '"' | '“' | '”') || c.is_whitespace());
    let number = said.trim_start_matches(['#', '(']).trim_end_matches(['.', ')', '!']);
    if let Ok(n) = number.parse::<usize>() {
        return options.get(n.checked_sub(1)?).cloned();
    }
    let same = |a: &str, b: &str| {
        a.trim_end_matches(['.', '!']).to_lowercase() == b.trim_end_matches(['.', '!']).to_lowercase()
    };
    options.iter().find(|o| same(o, said)).cloned()
}

// --- Accounts ---------------------------------------------------------------------------

/// The person who linked this account.
fn person(c: &Connection, kind: &str, account: &str) -> Result<Option<String>> {
    Ok(c.prepare_cached(
        "SELECT l.person FROM links l JOIN people p ON p.id = l.person
         WHERE l.connector = ?1 AND l.external = ?2 AND p.removed = 0",
    )?
    .query_row([kind, account], |r| r.get(0))
    .optional()?)
}

/// Find a link code in a text. Returns it in the form that the database has.
fn find_code(text: &str) -> Option<String> {
    // ASCII lowercase keeps every byte in its place, so `at` is also right for `text`.
    let at = text.to_ascii_lowercase().find(CODE)? + CODE.len();
    let code: String = text[at..].chars().take_while(char::is_ascii_alphanumeric).take(12).collect();
    (code.len() == 6).then(|| format!("{CODE}{}", code.to_uppercase()))
}

/// Link the account that posted a code to the person who asked for the code. Each code works once. Returns the
/// name of the person, or `None` if the code is wrong or too old.
fn link(db: &Connection, kind: &str, ch: &Channel, p: &Inbound, code: &str) -> Result<Option<String>> {
    let found: Option<String> = db
        .query_row("SELECT person FROM link_codes WHERE code = ?1 AND expires > ?2", params![code, now()], |r| r.get(0))
        .optional()?;
    let Some(person) = found else { return Ok(None) };
    db.execute("DELETE FROM link_codes WHERE code = ?1", [code])?;
    db.execute(
        "INSERT OR REPLACE INTO links (connector, external, person) VALUES (?1, ?2, ?3)",
        params![kind, p.user, person],
    )?;
    let actor = Actor::new(&person, Kind::Human, kind);
    let text = format!("linked their {kind} account {}", core::text::line(&p.user_name, 60));
    core::changed(db, &actor, "channel.changed", ch.project.as_deref(), &text)?;
    Ok(Some(name(db, &person)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_found_in_any_text() {
        assert_eq!(find_code("here: `agentboard-link-7F3K9Q`").as_deref(), Some("agentboard-link-7F3K9Q"));
        assert_eq!(find_code("Ω AGENTBOARD-LINK-7f3k9q.").as_deref(), Some("agentboard-link-7F3K9Q"));
        assert_eq!(find_code("agentboard-link-toolong1"), None);
        assert_eq!(find_code("run agentboard link"), None);
    }

    #[test]
    fn options_by_number_or_words() {
        let o = ["Ship it".to_string(), "Wait".to_string()];
        for said in ["1", " 1. ", "#1", "1️⃣", "ship it", "Ship it!", "**ship it**"] {
            assert_eq!(pick(&o, said).as_deref(), Some("Ship it"), "{said}");
        }
        for said in ["0", "3", "ship", "1 or 2?", ""] {
            assert_eq!(pick(&o, said), None, "{said}");
        }
    }

    #[test]
    fn tries_get_further_apart() {
        let all: Vec<i64> = (1..=9).map(backoff).collect();
        assert_eq!(all, [10, 20, 40, 80, 160, 320, 640, 900, 900]);
    }

    #[test]
    fn reading_slows_down_when_quiet_and_when_channels_share_a_limit() {
        let mut p = Pace::default();
        assert!(p.due(1));
        for _ in 0..20 {
            p.after(1, 1, Outcome::Quiet);
        }
        assert_eq!(p.0[&1].1, 15.0);
        p.after(1, 1, Outcome::Busy);
        assert_eq!(p.0[&1].1, 3.0);
        p.after(1, 20, Outcome::Busy);
        assert_eq!(p.0[&1].1, 30.0);
        assert!(!p.due(1));
    }
}
