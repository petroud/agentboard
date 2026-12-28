//! Chat connectors: Slack and Discord channels mirrored both ways with the board.
//!
//! A connector only talks to its service. [`sync`] decides what to post, edit or react to,
//! and turns what people type in a synced channel into board messages.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::Value;

pub mod discord;
pub mod slack;
pub mod sync;

#[cfg(test)]
mod tests;

/// A message rendered for people in chat. Connectors turn it into their own markup.
/// Empty parts are left out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    /// Board message id, shown small so people can refer to it. 0: not a board message.
    pub id: i64,
    /// "❓ Ada's Claude asks Bob" (plain text).
    pub headline: String,
    /// One line, plain text.
    pub subject: String,
    /// Markdown, already cut at the `---` line.
    pub body: String,
    /// "Needs an answer: reply in this thread" (plain text).
    pub footer: String,
    /// Choices of a multiple-choice question, numbered from 1 when shown.
    pub options: Vec<String>,
    /// External ids of the accounts to ping, on this service.
    pub mentions: Vec<String>,
    /// Link to the message in the web UI, when the board has a public address.
    pub url: Option<String>,
    /// What the thread is about: the subject of its first message. Discord names threads.
    pub thread_title: String,
    /// An earlier attempt may have gone through without us hearing back: look for it, or
    /// let the service drop the duplicate, before posting again.
    pub retry: bool,
}

impl Card {
    /// A short line from the board itself, such as a hint or a ping.
    pub fn notice(text: impl Into<String>, mentions: Vec<String>) -> Card {
        Card { body: text.into(), mentions, ..Card::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    /// An agent or a person has read it.
    Seen,
    /// It was answered, or the task is done.
    Done,
}

/// Something a person typed in a synced channel.
#[derive(Debug, Clone, PartialEq)]
pub struct Inbound {
    pub external_id: String,
    /// External id of the thread's first message, or of the message it replies to;
    /// `None` for a top-level post.
    pub thread: Option<String>,
    pub user: String,
    pub user_name: String,
    /// Plain text or Markdown, with the service's own markup undone.
    pub text: String,
    /// External ids of the accounts it mentions.
    pub mentions: Vec<String>,
    pub ts: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteChannel {
    pub external: String,
    pub name: String,
}

pub trait Connector: Send + Sync {
    fn kind(&self) -> &'static str;
    /// Check the token; returns the account to show, e.g. "Agent Board @ Acme".
    fn verify(&self) -> Result<String>;
    /// Channels the bot can read and post in.
    fn channels(&self) -> Result<Vec<RemoteChannel>>;
    /// Post, in `thread` when given; returns the new message's external id.
    fn post(&self, channel: &str, thread: Option<&str>, card: &Card) -> Result<String>;
    fn edit(&self, channel: &str, external_id: &str, card: &Card) -> Result<()>;
    fn react(&self, channel: &str, external_id: &str, reaction: Reaction) -> Result<()>;
    /// What people posted since `cursor`, oldest first, and the cursor to pass next time.
    /// The cursor is the connector's own JSON; an empty string means "start from now".
    /// `watch` lists the threads the board has a message in, latest activity first: Slack
    /// does not say that an old thread has a new reply, so the connector looks into those.
    fn poll(&self, channel: &str, cursor: &str, watch: &[String]) -> Result<(Vec<Inbound>, String)>;
}

/// The connector for a kind; `base` overrides the API address (tests, proxies).
pub fn build(kind: &str, token: &str, base: Option<&str>) -> Result<Box<dyn Connector>> {
    match kind {
        "slack" => Ok(Box::new(slack::Slack::new(token, base))),
        "discord" => Ok(Box::new(discord::Discord::new(token, base))),
        other => anyhow::bail!("unknown connector '{other}' (slack or discord)"),
    }
}

/// Where a service's API is, when not at its usual address: AGENTBOARD_SLACK_API, AGENTBOARD_DISCORD_API.
pub fn api_base(kind: &str) -> Option<String> {
    std::env::var(format!("AGENTBOARD_{}_API", kind.to_uppercase())).ok().filter(|s| !s.is_empty())
}

/// Why a chat service did not do what we asked, as far as it matters for what to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// Too fast: try again after this many seconds. Not a fault, never shown.
    Wait(u64),
    /// Unreachable or broken on their side: nothing is lost, it goes out later.
    Down,
    /// The token is no longer accepted: everything waits for a new one.
    Token,
    /// This channel is not set up right (bot not invited, permission missing).
    Setup,
    /// This one request was refused; repeating it is unlikely to help.
    Refused,
}

/// An error from a connector: the cause, and a sentence a person can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Trouble {
    pub cause: Cause,
    pub text: String,
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}
impl std::error::Error for Trouble {}

pub(crate) fn trouble(cause: Cause, text: impl Into<String>) -> anyhow::Error {
    Trouble { cause, text: text.into() }.into()
}

pub(crate) fn cause(e: &anyhow::Error) -> Cause {
    e.downcast_ref::<Trouble>().map_or(Cause::Refused, |t| t.cause)
}

/// Waits this short are slept through; longer ones are left to the sync engine.
const NAP: Duration = Duration::from_millis(1100);

/// HTTP to one chat service: JSON, one token, and a pause per rate-limit bucket that no
/// caller can get around.
pub(crate) struct Http {
    agent: ureq::Agent,
    service: &'static str,
    base: String,
    token: String,
    auth: String,
    paused: Mutex<HashMap<String, Instant>>,
}

pub(crate) struct Answer {
    pub status: u16,
    pub body: Value,
}

impl Http {
    pub fn new(service: &'static str, base: &str, token: &str, scheme: &str) -> Http {
        // Discord turns away clients that don't name themselves in this form.
        let product = if service == "Discord" { "DiscordBot" } else { "agentboard" };
        let version = env!("CARGO_PKG_VERSION");
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)))
            .user_agent(format!("{product} (https://github.com/petroud/agentboard, {version})"))
            .build();
        Http {
            agent: config.into(),
            service,
            base: base.trim_end_matches('/').to_string(),
            token: token.trim().to_string(),
            auth: format!("{scheme} {}", token.trim()),
            paused: Mutex::default(),
        }
    }

    /// One request. `bucket` names what the service counts together for rate limits.
    /// Any answer below 500 other than 429 is returned for the connector to judge.
    pub fn call(
        &self,
        bucket: &str,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Answer> {
        self.wait_turn(bucket)?;
        let url = format!("{}{path}", self.base);
        let pairs = query.iter().filter(|(_, v)| !v.is_empty()).copied();
        let sent = match (method, body) {
            ("GET", _) => self.agent.get(&url).query_pairs(pairs).header("Authorization", &self.auth).call(),
            ("PUT", _) => self.agent.put(&url).header("Authorization", &self.auth).send_empty(),
            ("PATCH", Some(b)) => self.agent.patch(&url).header("Authorization", &self.auth).send_json(b),
            (_, Some(b)) => self.agent.post(&url).header("Authorization", &self.auth).send_json(b),
            (_, None) => self.agent.post(&url).header("Authorization", &self.auth).send_empty(),
        };
        let mut answer =
            sent.map_err(|e| trouble(Cause::Down, self.scrub(&format!("can't reach {}: {e}", self.service))))?;
        let status = answer.status().as_u16();
        let header = |name: &str| {
            answer.headers().get(name).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<f64>().ok())
        };
        let (retry, left, reset) =
            (header("retry-after"), header("x-ratelimit-remaining"), header("x-ratelimit-reset-after"));
        let text = answer.body_mut().read_to_string().unwrap_or_default();
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status == 429 {
            // Discord's body has the exact figure, its header a rounded one.
            let secs = body["retry_after"].as_f64().or(retry).unwrap_or(30.0);
            let everything = body["global"].as_bool().unwrap_or(false);
            return Err(self.pause(if everything { "" } else { bucket }, secs));
        }
        if status >= 500 {
            return Err(trouble(Cause::Down, format!("{} is having problems (HTTP {status})", self.service)));
        }
        if left == Some(0.0)
            && let Some(secs) = reset
        {
            self.pause(bucket, secs);
        }
        Ok(Answer { status, body })
    }

    /// Hold a bucket back ("" is all of them); returns the error that says so.
    pub fn pause(&self, bucket: &str, secs: f64) -> anyhow::Error {
        let secs = secs.clamp(0.05, 3600.0);
        let until = Instant::now() + Duration::from_secs_f64(secs);
        self.paused.lock().unwrap().insert(bucket.to_string(), until);
        trouble(Cause::Wait(secs.ceil() as u64), format!("{} asked us to slow down", self.service))
    }

    fn wait_turn(&self, bucket: &str) -> Result<()> {
        let left = {
            let mut paused = self.paused.lock().unwrap();
            let now = Instant::now();
            paused.retain(|_, until| *until > now);
            ["", bucket].iter().filter_map(|b| paused.get(*b)).max().map(|until| *until - now)
        };
        match left {
            Some(d) if d > NAP => Err(trouble(
                Cause::Wait(d.as_secs_f64().ceil() as u64),
                format!("{} asked us to slow down", self.service),
            )),
            Some(d) => {
                std::thread::sleep(d);
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Errors are stored and shown: the token must never be in one.
    pub fn scrub(&self, text: &str) -> String {
        if self.token.len() < 6 { text.to_string() } else { text.replace(&self.token, "[token]") }
    }
}

/// Cut `text` to `max` units as `size` counts them, at a line break when there is one, and
/// close a code block the cut left open. Says whether anything was cut.
pub(crate) fn cut(text: &str, max: usize, size: impl Fn(char) -> usize) -> (String, bool) {
    if text.chars().map(&size).sum::<usize>() <= max {
        return (text.to_string(), false);
    }
    let room = max.saturating_sub(4); // "\n```"
    let (mut used, mut end) = (0, 0);
    for (i, c) in text.char_indices() {
        used += size(c);
        if used > room {
            break;
        }
        end = i + c.len_utf8();
    }
    let kept = &text[..end];
    let kept = match kept.rfind('\n') {
        Some(at) if at > end / 2 => &kept[..at],
        _ => kept,
    };
    let open = kept.lines().filter(|l| l.trim_start().starts_with("```")).count() % 2 == 1;
    (format!("{}{}", kept.trim_end(), if open { "\n```" } else { "" }), true)
}
