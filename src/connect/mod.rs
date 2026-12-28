//! Chat connectors. They mirror messages between the board and channels in Slack or Discord, in both
//! directions.
//!
//! A connector only talks to its service. [`sync`] decides what to post, edit or react to. It also makes
//! board messages from what people type in a synced channel.
//!
//! In these files, a "message" is on the board and a "post" is its counterpart in chat. An "external id"
//! is the service's own id for a post, a channel or an account.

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

/// What a post says, in a form that fits every service. Each connector writes it in the markup of its
/// service and leaves out the empty parts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    /// The id of the board message. The post shows it, so that people can refer to it. 0 means that this
    /// is no board message.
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
    /// We tried to post this before and don't know if it worked. The connector must prevent a second copy:
    /// it looks for the first one, or lets the service drop the duplicate.
    pub retry: bool,
}

impl Card {
    /// A short text from the board itself, such as a hint or a ping.
    pub fn notice(text: impl Into<String>, mentions: Vec<String>) -> Card {
        Card { body: text.into(), mentions, ..Card::default() }
    }
}

/// The emoji that the bot adds to a person's post, to show what happened to it on the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    /// Somebody else read it: 👀.
    Seen,
    /// Somebody answered it, or the board accepted the link code in it: ✅.
    Done,
}

/// Something a person typed in a synced channel.
#[derive(Debug, Clone, PartialEq)]
pub struct Inbound {
    pub external_id: String,
    /// The external id of the first post in its thread, or of the post that it replies to. `None` for a
    /// post in the channel itself.
    pub thread: Option<String>,
    pub user: String,
    pub user_name: String,
    /// Plain text or Markdown. The connector translated the markup of the service.
    pub text: String,
    /// External ids of the accounts it mentions.
    pub mentions: Vec<String>,
    pub ts: i64,
}

/// A channel that a person can choose to sync.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteChannel {
    pub external: String,
    pub name: String,
}

/// What [`sync`] needs from a chat service.
pub trait Connector: Send + Sync {
    fn kind(&self) -> &'static str;
    /// Check the token. Returns the name of the bot and its workspace, such as "Agent Board @ Acme".
    fn verify(&self) -> Result<String>;
    /// Channels the bot can read and post in.
    fn channels(&self) -> Result<Vec<RemoteChannel>>;
    /// Post in the channel, or in `thread` if there is one. Returns the external id of the new post.
    fn post(&self, channel: &str, thread: Option<&str>, card: &Card) -> Result<String>;
    /// Replace the content of one of our own posts.
    fn edit(&self, channel: &str, external_id: &str, card: &Card) -> Result<()>;
    /// Add a reaction to a post.
    fn react(&self, channel: &str, external_id: &str, reaction: Reaction) -> Result<()>;
    /// Returns what people posted since `cursor`, oldest first, and the cursor for the next call. The
    /// cursor is JSON that only the connector understands. An empty cursor means "start from now".
    ///
    /// `watch` lists the threads that hold a board message, latest activity first. Slack does not say when
    /// an old thread gets a new reply, so its connector has to look into these threads.
    fn poll(&self, channel: &str, cursor: &str, watch: &[String]) -> Result<(Vec<Inbound>, String)>;
}

/// Make the connector for a kind. `base` replaces the address of the API, for tests and proxies.
pub fn build(kind: &str, token: &str, base: Option<&str>) -> Result<Box<dyn Connector>> {
    match kind {
        "slack" => Ok(Box::new(slack::Slack::new(token, base))),
        "discord" => Ok(Box::new(discord::Discord::new(token, base))),
        other => anyhow::bail!("unknown connector '{other}' (slack or discord)"),
    }
}

/// The address of the API from AGENTBOARD_SLACK_API or AGENTBOARD_DISCORD_API. `None` means the usual
/// address.
pub fn api_base(kind: &str) -> Option<String> {
    std::env::var(format!("AGENTBOARD_{}_API", kind.to_uppercase())).ok().filter(|s| !s.is_empty())
}

/// Why a chat service did not do what we asked. The cause decides what [`sync`] does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// We sent too many requests. Try again after this many seconds. People never see this, because it is
    /// no fault.
    Wait(u64),
    /// We can't reach the service, or it has a problem. Nothing is lost: we try again later.
    Down,
    /// The service does not accept the token. Everything waits for a new one.
    Token,
    /// The setup of this channel is wrong. For example, nobody invited the bot, or it lacks a permission.
    Setup,
    /// The service refused this one request. The same request will probably fail again.
    Refused,
}

/// An error from a connector: the cause, and a sentence that tells a person what to do.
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

/// Make an error with a cause.
pub(crate) fn trouble(cause: Cause, text: impl Into<String>) -> anyhow::Error {
    Trouble { cause, text: text.into() }.into()
}

/// The cause of an error. An error without one, such as a failed read of the database, counts as
/// [`Cause::Refused`].
pub(crate) fn cause(e: &anyhow::Error) -> Cause {
    e.downcast_ref::<Trouble>().map_or(Cause::Refused, |t| t.cause)
}

/// For a pause up to this long, the request sleeps. For a longer one it fails with [`Cause::Wait`], and
/// the sync engine tries again later.
const NAP: Duration = Duration::from_millis(1100);

/// The HTTP client for one chat service. It sends JSON with one token. When the service asks us to slow
/// down, the client holds back every request that counts toward the same limit.
pub(crate) struct Http {
    agent: ureq::Agent,
    service: &'static str,
    base: String,
    token: String,
    auth: String,
    /// Bucket → until when to hold it back.
    paused: Mutex<HashMap<String, Instant>>,
}

/// An answer that the connector has to judge. The body is `Null` when it is no JSON.
pub(crate) struct Answer {
    pub status: u16,
    pub body: Value,
}

impl Http {
    pub fn new(service: &'static str, base: &str, token: &str, scheme: &str) -> Http {
        // Discord's rules ask for a user agent of the form "DiscordBot (url, version)".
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

    /// Send one request. The service counts all requests with the same `bucket` toward one rate limit.
    /// This handles 429 and every status from 500. The connector judges all other answers.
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
            // Discord gives the exact time in the body and a rounded one in the header.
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

    /// Hold back a bucket, or all of them if it is "". Returns the error for the caller.
    pub fn pause(&self, bucket: &str, secs: f64) -> anyhow::Error {
        let secs = secs.clamp(0.05, 3600.0);
        let until = Instant::now() + Duration::from_secs_f64(secs);
        self.paused.lock().unwrap().insert(bucket.to_string(), until);
        trouble(Cause::Wait(secs.ceil() as u64), format!("{} asked us to slow down", self.service))
    }

    /// Wait for the end of a pause, if it is short. See [`NAP`].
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

    /// Remove the token from a text. The board stores errors and shows them to people.
    pub fn scrub(&self, text: &str) -> String {
        if self.token.len() < 6 { text.to_string() } else { text.replace(&self.token, "[token]") }
    }
}

/// Cut `text` to a length of `max`, where `size` gives the length of each character. This cuts at a line
/// break if there is one in the second half, and closes an open code block. The flag tells if it cut.
pub(crate) fn cut(text: &str, max: usize, size: impl Fn(char) -> usize) -> (String, bool) {
    if text.chars().map(&size).sum::<usize>() <= max {
        return (text.to_string(), false);
    }
    let room = max.saturating_sub(4); // for the closing "\n```"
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
