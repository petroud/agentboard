//! What the hooks of a coding agent do. They tell the board that the session is alive, and they return what
//! the agent must know now. `src/agents` translates between this and the format of each agent.
//!
//! A hook must never disturb the session that it runs in. So after any error here, it returns nothing.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::client::{Client, Target};
use crate::config;
use crate::core::{Kind, now};
use crate::render;

/// What happened in the agent. Each agent has its own names for these events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A session started or continued.
    Start,
    /// The person sent a prompt, so the agent starts to work.
    Prompt,
    /// The agent used a tool.
    Tool,
    /// The agent finished its turn.
    Idle,
    /// The session is over.
    End,
}

/// One call of a hook.
#[derive(Debug, Clone)]
pub struct Call {
    pub agent: &'static str,
    pub event: Event,
    pub session: String,
    pub cwd: PathBuf,
    /// This is a new session, or the agent reset its context. So it needs the full briefing.
    pub fresh: bool,
}

const BRIEFING: &str = include_str!("../assets/rules/agent.md");
/// After a tool call, ask a hub for messages at most once in this many seconds.
const HUB_EVERY: i64 = 10;

/// Connect to the board as this session.
fn client(call: &Call, timeout: Duration) -> Option<Client> {
    let mut c = Client::open_as(Kind::Agent, timeout).ok()?;
    c.actor.session = Some(call.session.clone());
    c.actor.agent = Some(call.agent.to_string());
    Some(c)
}

/// Whether this is an ordinary session id. [`stamp`] uses it in a file name, so other characters must not get
/// through.
fn valid(session: &str) -> bool {
    (1..=128).contains(&session.len())
        && session.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Handle a hook. Returns the text to add to the agent's context, if there is any.
pub fn run(call: &Call) -> Option<String> {
    if !valid(&call.session) {
        return None;
    }
    let mut c = client(call, Duration::from_secs(4))?;
    c.until = Some(Instant::now() + Duration::from_secs(4));
    match call.event {
        Event::End => {
            c.call("session.end", json!({})).ok();
            std::fs::remove_file(stamp(&call.session)).ok();
            None
        }
        Event::Start => {
            autostart(&c);
            begin(&c, call);
            if call.fresh { briefing(&c, call) } else { news(&c) }
        }
        Event::Tool => {
            if !due(&c, call) {
                return None;
            }
            if let Some(b) = c.local()
                && !b.session_has_news(&call.session)
            {
                return None;
            }
            news(&c)
        }
        Event::Prompt | Event::Idle => {
            if c.call("session.beat", json!({"active": call.event == Event::Prompt})).is_err() {
                begin(&c, call); // the board does not know this session, because it started before we added the hooks
            }
            news(&c)
        }
    }
}

/// Start the session on the board.
fn begin(c: &Client, call: &Call) {
    let repo = config::repo_at(&call.cwd).map(|r| r.0);
    c.call("session.start", json!({"repo": repo})).ok();
}

/// New messages for a session that works now.
fn news(c: &Client) -> Option<String> {
    unread(c, false)
}

/// New messages in the form that the agent reads. After this, they count as read. An `idle` session only
/// waits, so this call must not keep its claims from becoming stale.
fn unread(c: &Client, idle: bool) -> Option<String> {
    let list = c.call("inbox", json!({"idle": idle})).ok()?;
    let list = list.as_array().filter(|l| !l.is_empty())?;
    Some(render::for_agent(list, &c.actor.person))
}

/// The briefing for a new session: how to use the board, the house rules, the active claims and the new
/// messages.
fn briefing(c: &Client, call: &Call) -> Option<String> {
    let repo = config::repo_at(&call.cwd).map(|r| r.0);
    let project = c.call("projects", json!({})).ok().and_then(|list| project_of(&list, repo.as_deref()?));
    let status = c.call("status", json!({"project": project})).ok()?;
    let rules = c.call("rules.text", json!({"project": project})).ok();
    let mut out = BRIEFING.trim().to_string();
    if let Some(r) = rules.as_ref().and_then(|r| r["text"].as_str()).filter(|r| !r.is_empty()) {
        out += "\n\n## House rules of this team\n\n";
        out += r.trim_end();
    }
    out += "\n\n## The board now\n\n";
    out += &format!(
        "You work for {}. Repo: {}. Project: {}.\n",
        c.actor.person,
        repo.as_deref().unwrap_or("none here"),
        project.as_deref().unwrap_or("none, so you see every project")
    );
    out += &render::claims_for_agent(&status["claims"], &c.actor, false);
    if let Some(n) = news(c) {
        out += "\n";
        out += &n;
    }
    Some(out)
}

/// The project of a repo, from the answer of the `projects` operation.
pub fn project_of(projects: &Value, repo: &str) -> Option<String> {
    projects.as_array()?.iter().find_map(|p| {
        let has =
            p["repos"].as_array()?.iter().any(|r| r["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(repo)));
        has.then(|| p["id"].as_str().map(String::from)).flatten()
    })
}

/// The file that shows when this session last asked a hub.
fn stamp(session: &str) -> PathBuf {
    config::home().join("run").join(format!("{session}.last"))
}

/// Whether to look for messages now. The local board answers quickly, so we always ask it. We ask a hub at
/// most once in `HUB_EVERY` seconds, because the agent has to wait for each request.
fn due(c: &Client, call: &Call) -> bool {
    if c.local().is_some() {
        return true;
    }
    let path = stamp(&call.session);
    let last: i64 = std::fs::read_to_string(&path).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    if now() - last < HUB_EVERY {
        return false;
    }
    config::write_private(&path, &now().to_string()).ok();
    true
}

/// Wait for a message to this idle session. Returns `None` if the session works again or ends, if a newer
/// waiter starts, if the agent quits, or after `max`.
pub fn wait(call: &Call, max: Duration) -> Option<String> {
    if !valid(&call.session) {
        return None;
    }
    let c = client(call, Duration::from_secs(15))?;
    let turn = match c.call("session.wait", json!({})) {
        Ok(v) => v["turn"].as_i64()?,
        Err(_) => {
            begin(&c, call);
            c.call("session.wait", json!({})).ok()?["turn"].as_i64()?
        }
    };
    let started = Instant::now();
    let every = if c.local().is_some() { Duration::from_secs(2) } else { Duration::from_secs(8) };
    #[cfg(unix)]
    let parent = std::os::unix::process::parent_id();
    while started.elapsed() < max {
        #[cfg(unix)]
        if std::os::unix::process::parent_id() != parent {
            return None; // the parent process changed, so the agent quit
        }
        match c.call("session.waiting", json!({"turn": turn})) {
            Ok(v) if v["wait"] == false => return None,
            Ok(_) => {
                if let Some(text) = unread(&c, true) {
                    return Some(text);
                }
            }
            Err(e) if e.code == "unauthorized" => return None,
            Err(_) => {} // we can't reach the hub now, so try again
        }
        std::thread::sleep(every);
    }
    None
}

/// Start the server in the background, if chat is connected to a local board and no server runs. Only the
/// server copies messages to and from chat.
fn autostart(c: &Client) {
    let Target::Local(board) = &c.target else { return };
    if board.has_connectors() && !crate::server::running() {
        crate::server::start_in_background(None).ok();
    }
}
