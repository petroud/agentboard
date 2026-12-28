//! The Slack connector. It uses the Web API with the bot token of the team's own app. See docs/slack.md.
//!
//! To find new posts, it reads the history of a channel from the newest post back to the last one that it
//! saw. Slack documents this order. The newest page also gives `latest_reply` for each thread on it, which
//! shows the threads with new replies. The connector looks into older threads one by one, a few per round.
//!
//! Slack identifies a post by its timestamp (`ts`) and a thread by the `ts` of its first post.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Card, Cause, Connector, Http, Inbound, Reaction, RemoteChannel, cut, trouble};
use crate::core::now;

const API: &str = "https://slack.com/api";
/// How many posts to read each time. If all of them are new, we read more pages.
const PAGE: usize = 50;
/// How many pages one call reads at most, so that a busy channel can't hold up the others.
const CATCH_UP_PAGES: usize = 8;
/// The most characters that we put in a section block. Slack allows 3000. The rest is room for the marks
/// that close a code block.
const SECTION: usize = 2900;
/// We cut a longer text and say that the rest is on the board.
const BODY: usize = 8 * 1024;
/// How long to remember the last reply that we saw in a thread.
const MARK_SECS: i64 = 14 * 86400;
const MAX_MARKS: usize = 500;

/// A connection to one Slack workspace.
pub struct Slack {
    http: Http,
    /// The answer of `auth.test`, which says who the bot is.
    me: Mutex<Option<Value>>,
    /// Account → name.
    names: Mutex<HashMap<String, String>>,
    backlog: Mutex<HashMap<String, Backlog>>,
    last_post: Mutex<HashMap<String, Instant>>,
    /// How many older threads we may look into, and when we last calculated it. See [`Slack::looks`].
    looks: Mutex<(f64, Instant)>,
    /// Channel → which older thread is next.
    turn: Mutex<HashMap<String, usize>>,
    /// The time between two posts in a channel. Slack allows about one per second.
    pub(super) gap: Duration,
}

/// The pages that we read so far, when there are too many new posts for one call. This is only in memory.
/// After a restart, the connector reads the pages again.
#[derive(Default)]
struct Backlog {
    since: String,
    before: String,
    messages: Vec<Value>,
}

/// Where we are in a channel. Slack timestamps are decimals with a fixed width, so we can compare them as
/// strings.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
struct Cursor {
    /// The newest post that we saw in the channel itself.
    ts: String,
    /// In a thread without a mark, we count replies up to here as seen.
    floor: String,
    /// Thread → the last reply that we saw in it.
    #[serde(default)]
    marks: BTreeMap<String, String>,
}

impl Cursor {
    /// The last reply that we saw in a thread.
    fn mark(&self, root: &str) -> String {
        match self.marks.get(root) {
            Some(m) => m.clone(),
            None => root.max(self.floor.as_str()).to_string(),
        }
    }

    /// Forget marks that are old or too many, so that the cursor stays small. The floor rises to the newest
    /// mark that we forget. So the replies before that mark still count as seen.
    fn prune(&mut self) {
        let old = format!("{}.000000", now() - MARK_SECS);
        let mut by_age: Vec<(String, String)> = self.marks.iter().map(|(k, v)| (v.clone(), k.clone())).collect();
        by_age.sort();
        let excess = by_age.len().saturating_sub(MAX_MARKS);
        for (i, (mark, root)) in by_age.into_iter().enumerate() {
            if i < excess || mark < old {
                self.marks.remove(&root);
                self.floor = self.floor.clone().max(mark);
            }
        }
    }
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

impl Slack {
    pub fn new(token: &str, base: Option<&str>) -> Slack {
        Slack {
            http: Http::new("Slack", base.unwrap_or(API), token, "Bearer"),
            me: Mutex::default(),
            names: Mutex::default(),
            backlog: Mutex::default(),
            last_post: Mutex::default(),
            looks: Mutex::new((3.0, Instant::now())),
            turn: Mutex::default(),
            gap: Duration::from_secs(1),
        }
    }

    /// Call a method that reads. Slack takes its arguments in the address.
    fn get(&self, method: &str, query: &[(&str, &str)]) -> Result<Value> {
        self.judge(method, self.http.call(method, "GET", &format!("/{method}"), query, None)?.body)
    }
    /// Call a method that writes. Slack takes its arguments as JSON.
    fn send(&self, method: &str, bucket: &str, body: Value) -> Result<Value> {
        self.judge(method, self.http.call(bucket, "POST", &format!("/{method}"), &[], Some(&body))?.body)
    }

    /// Turn an answer into a result. Slack reports most errors with status 200 and `"ok": false`.
    fn judge(&self, method: &str, v: Value) -> Result<Value> {
        if v["ok"] == true {
            return Ok(v);
        }
        let Some(code) = v["error"].as_str() else {
            return Err(trouble(Cause::Down, "Slack gave an answer that makes no sense"));
        };
        let (cause, text) = match code {
            "ratelimited" | "rate_limited" => return Err(self.http.pause(method, 30.0)),
            "internal_error" | "fatal_error" | "service_unavailable" | "request_timeout" | "team_added_to_org" => {
                (Cause::Down, format!("Slack is having problems ({code})"))
            }
            "invalid_auth" | "not_authed" | "token_revoked" | "token_expired" | "account_inactive" => (
                Cause::Token,
                format!("Slack does not accept the token ({code}): run `agentboard connect slack` with a new one"),
            ),
            "missing_scope" => (
                Cause::Setup,
                format!(
                    "the Slack app lacks the permission {}: add it under OAuth & Permissions, then reinstall the app",
                    v["needed"].as_str().unwrap_or("it needs")
                ),
            ),
            "not_in_channel" => {
                (Cause::Setup, "the bot is not in this channel: type /invite and the bot's name there".to_string())
            }
            "channel_not_found" => {
                (Cause::Setup, "Slack finds no such channel; if it is private, invite the bot there first".to_string())
            }
            "is_archived" => (Cause::Setup, "this Slack channel is archived".to_string()),
            "restricted_action_thread_locked" => (Cause::Refused, "this Slack thread is locked".to_string()),
            c if c.starts_with("restricted_action") || c == "access_denied" || c == "no_permission" => {
                (Cause::Setup, format!("the workspace does not let the bot do this here ({c})"))
            }
            c => (Cause::Refused, format!("Slack refused {method}: {c}")),
        };
        Err(trouble(cause, self.http.scrub(&text)))
    }

    /// Who the bot is.
    fn me(&self) -> Result<Value> {
        if let Some(me) = self.me.lock().unwrap().clone() {
            return Ok(me);
        }
        let me = self.send("auth.test", "auth.test", json!({}))?;
        *self.me.lock().unwrap() = Some(me.clone());
        Ok(me)
    }

    /// The name that people see for an account, or its id when Slack does not tell us the name.
    fn name(&self, user: &str) -> String {
        if let Some(n) = self.names.lock().unwrap().get(user) {
            return n.clone();
        }
        let Ok(v) = self.get("users.info", &[("user", user)]) else { return user.to_string() };
        let u = &v["user"];
        let name = [str_of(&u["profile"], "display_name"), str_of(&u["profile"], "real_name"), str_of(u, "name"), user]
            .into_iter()
            .find(|n| !n.is_empty())
            .unwrap_or(user)
            .to_string();
        self.names.lock().unwrap().insert(user.to_string(), name.clone());
        name
    }

    /// One page of the posts in a channel that are older than `before`, newest first. The flag tells if there
    /// are more.
    fn history(&self, channel: &str, before: &str, limit: usize) -> Result<(Vec<Value>, bool)> {
        let limit = limit.to_string();
        let mut v =
            self.get("conversations.history", &[("channel", channel), ("latest", before), ("limit", &limit)])?;
        let more = v["has_more"] == true;
        Ok((take_messages(&mut v), more))
    }

    /// The replies in a thread after `mark`, oldest first.
    fn replies(&self, channel: &str, root: &str, mark: &str) -> Result<Vec<Value>> {
        let (mut out, mut cursor) = (vec![], String::new());
        for _ in 0..20 {
            let query =
                [("channel", channel), ("ts", root), ("oldest", mark), ("limit", "200"), ("cursor", cursor.as_str())];
            let mut v = self.get("conversations.replies", &query)?;
            out.extend(take_messages(&mut v).into_iter().filter(|m| str_of(m, "ts") > mark && str_of(m, "ts") != root));
            cursor = str_of(&v["response_metadata"], "next_cursor").to_string();
            if cursor.is_empty() {
                break;
            }
        }
        out.sort_by(|a, b| str_of(a, "ts").cmp(str_of(b, "ts")));
        Ok(out)
    }

    /// Look for the post of a board message, after an earlier try with an unknown result. The first block of
    /// each post carries the id of its message.
    fn find(&self, channel: &str, thread: Option<&str>, id: i64) -> Result<Option<String>> {
        let list = match thread {
            Some(root) => self.replies(channel, root, &format!("{}.000000", now() - 86400))?,
            None => self.history(channel, "", 100)?.0,
        };
        let me = self.me()?;
        Ok(list
            .iter()
            .filter(|m| m["bot_id"] == me["bot_id"] || m["user"] == me["user_id"])
            .find(|m| str_of(&m["blocks"][0], "block_id").split('-').nth(1) == Some(&id.to_string()))
            .map(|m| str_of(m, "ts").to_string()))
    }

    /// Translate a post. Returns `None` when no person typed it.
    fn inbound(&self, m: &Value, thread: Option<&str>) -> Result<Option<Inbound>> {
        // Skip the posts of bots, which include our own, and notices such as "Ada joined the channel".
        let person = matches!(str_of(m, "subtype"), "" | "file_share" | "thread_broadcast" | "me_message");
        let me = self.me()?;
        let user = str_of(m, "user");
        if !person || m["bot_id"].is_string() || m["hidden"] == true || user.is_empty() || m["user"] == me["user_id"] {
            return Ok(None);
        }
        let ts = str_of(m, "ts");
        let (mut text, mentions) = undo_mrkdwn(str_of(m, "text"), str_of(&me, "user_id"), &|u| self.name(u));
        for f in m["files"].as_array().into_iter().flatten() {
            let name = [str_of(f, "title"), str_of(f, "name"), "a file"].into_iter().find(|n| !n.is_empty());
            text.push_str(&format!("\n📎 {}", name.unwrap_or_default()));
        }
        // A reply with "Also send to channel" is in the channel too. `thread_ts` tells its thread.
        let parent = Some(str_of(m, "thread_ts")).filter(|t| !t.is_empty() && *t != ts);
        Ok(Some(Inbound {
            external_id: ts.to_string(),
            thread: thread.or(parent).map(str::to_string),
            user: user.to_string(),
            user_name: self.name(user),
            text: text.trim().to_string(),
            mentions,
            ts: seconds(ts),
        }))
    }

    /// How many older threads we may look into now. We earn one look every 2.5 seconds and can save up to 6.
    /// That makes about 24 per minute, and Slack allows 50.
    fn looks(&self) -> usize {
        let mut looks = self.looks.lock().unwrap();
        let earned = if self.gap.is_zero() { 6.0 } else { looks.1.elapsed().as_secs_f64() / 2.5 };
        *looks = ((looks.0 + earned).min(6.0), Instant::now());
        looks.0 as usize
    }

    /// Everything after `since`, newest first, and always the whole newest page. Returns `None` when there
    /// is too much to read in one call. The next call then continues from the backlog.
    fn catch_up(&self, channel: &str, since: &str) -> Result<Option<Vec<Value>>> {
        let stored = self.backlog.lock().unwrap().remove(channel).filter(|b| b.since == since);
        let mut b = stored.unwrap_or_else(|| Backlog { since: since.to_string(), ..Backlog::default() });
        for _ in 0..CATCH_UP_PAGES {
            let limit = if b.messages.is_empty() { PAGE } else { 200 };
            let (page, more) = match self.history(channel, &b.before, limit) {
                Ok(p) => p,
                Err(e) => {
                    self.backlog.lock().unwrap().insert(channel.to_string(), b);
                    return Err(e);
                }
            };
            let last = page.iter().map(|m| str_of(m, "ts")).min().unwrap_or("").to_string();
            b.messages.extend(page);
            if !more || last.is_empty() || last.as_str() <= since {
                return Ok(Some(b.messages));
            }
            b.before = last;
        }
        self.backlog.lock().unwrap().insert(channel.to_string(), b);
        Ok(None)
    }
}

fn take_messages(v: &mut Value) -> Vec<Value> {
    match v["messages"].take() {
        Value::Array(a) => a,
        _ => vec![],
    }
}

fn seconds(ts: &str) -> i64 {
    ts.split('.').next().and_then(|s| s.parse().ok()).unwrap_or(0)
}

impl Connector for Slack {
    fn kind(&self) -> &'static str {
        "slack"
    }

    fn verify(&self) -> Result<String> {
        let me = self.send("auth.test", "auth.test", json!({}))?;
        if !me["bot_id"].is_string() {
            return Err(trouble(
                Cause::Token,
                "this is not a bot token: copy the Bot User OAuth Token, which starts with xoxb-",
            ));
        }
        *self.me.lock().unwrap() = Some(me.clone());
        Ok(format!("{} @ {}", str_of(&me, "user"), str_of(&me, "team")))
    }

    fn channels(&self) -> Result<Vec<RemoteChannel>> {
        let (mut out, mut cursor) = (vec![], String::new());
        for _ in 0..50 {
            let v = self.get(
                "users.conversations",
                &[
                    ("types", "public_channel,private_channel"),
                    ("exclude_archived", "true"),
                    ("limit", "200"),
                    ("cursor", &cursor),
                ],
            )?;
            out.extend(v["channels"].as_array().into_iter().flatten().map(|c| RemoteChannel {
                external: str_of(c, "id").to_string(),
                name: format!("#{}", str_of(c, "name")),
            }));
            cursor = str_of(&v["response_metadata"], "next_cursor").to_string();
            if cursor.is_empty() {
                break;
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    fn post(&self, channel: &str, thread: Option<&str>, card: &Card) -> Result<String> {
        if card.retry
            && card.id != 0
            && let Some(ts) = self.find(channel, thread, card.id)?
        {
            return Ok(ts);
        }
        let since = self.last_post.lock().unwrap().get(channel).map(Instant::elapsed);
        if let Some(rest) = since.and_then(|s| self.gap.checked_sub(s)) {
            std::thread::sleep(rest);
        }
        let mut body = render(card, &format!("agentboard-{}", card.id));
        body["channel"] = channel.into();
        body["unfurl_links"] = false.into();
        body["unfurl_media"] = false.into();
        if let Some(t) = thread {
            body["thread_ts"] = t.into();
        }
        let bucket = format!("chat.postMessage {channel}");
        let mut sent = self.send("chat.postMessage", &bucket, body.clone());
        if let Err(e) = &sent
            && thread.is_some()
            && ["thread_not_found", "message_not_found", "cannot_reply_to_message"]
                .iter()
                .any(|c| e.to_string().ends_with(c))
        {
            // Somebody deleted the first post of the thread, so post in the channel itself.
            body.as_object_mut().map(|b| b.remove("thread_ts"));
            sent = self.send("chat.postMessage", &bucket, body);
        }
        self.last_post.lock().unwrap().insert(channel.to_string(), Instant::now());
        Ok(str_of(&sent?, "ts").to_string())
    }

    fn edit(&self, channel: &str, external_id: &str, card: &Card) -> Result<()> {
        // Slack's documentation asks for a new block_id when a post changes.
        let mut body = render(card, &format!("agentboard-{}-{}", card.id, now()));
        body["channel"] = channel.into();
        body["ts"] = external_id.into();
        self.send("chat.update", "chat.update", body).map(drop)
    }

    fn react(&self, channel: &str, external_id: &str, reaction: Reaction) -> Result<()> {
        let name = match reaction {
            Reaction::Seen => "eyes",
            Reaction::Done => "white_check_mark",
        };
        let body = json!({"channel": channel, "timestamp": external_id, "name": name});
        match self.send("reactions.add", "reactions.add", body) {
            Err(e) if e.to_string().ends_with("already_reacted") => Ok(()),
            r => r.map(drop),
        }
    }

    fn poll(&self, channel: &str, cursor: &str, watch: &[String]) -> Result<(Vec<Inbound>, String)> {
        let Ok(mut cur) = serde_json::from_str::<Cursor>(cursor) else {
            // This is the first look at the channel. Everything in it counts as seen, also the replies.
            let (page, _) = self.history(channel, "", PAGE)?;
            let seen = page.iter().flat_map(|m| [str_of(m, "ts"), str_of(m, "latest_reply")]).max().unwrap_or("");
            let seen = if seen.is_empty() { "0" } else { seen };
            let cur = Cursor { ts: seen.into(), floor: seen.into(), ..Cursor::default() };
            return Ok((vec![], serde_json::to_string(&cur)?));
        };
        let Some(page) = self.catch_up(channel, &cur.ts)? else { return Ok((vec![], cursor.to_string())) };

        let (mut found, mut due, mut on_page) = (vec![], vec![], HashSet::new());
        for m in &page {
            let ts = str_of(m, "ts");
            if ts > cur.ts.as_str() {
                found.extend(self.inbound(m, None)?);
            }
            let root = str_of(m, "thread_ts");
            if root.is_empty() || root == ts {
                on_page.insert(ts);
                let latest = str_of(m, "latest_reply");
                if latest > cur.mark(ts).as_str() {
                    due.push((ts, latest));
                }
            }
        }
        // First the threads that have a new reply, oldest reply first. Then a few of the watched threads that
        // are not on this page. We have to ask Slack about each of those, so they take turns.
        due.sort_by_key(|(_, latest)| *latest);
        let quiet: Vec<&str> = watch.iter().map(String::as_str).filter(|t| !on_page.contains(t)).collect();
        if !quiet.is_empty() {
            let looks = self.looks().min(quiet.len());
            let mut turn = self.turn.lock().unwrap();
            let at = turn.entry(channel.to_string()).or_default();
            due.extend((0..looks).map(|i| (quiet[(*at + i) % quiet.len()], "")));
            *at = (*at + looks) % quiet.len();
            self.looks.lock().unwrap().0 -= looks as f64;
        }
        for (root, latest) in due {
            let mark = cur.mark(root);
            let new = match self.replies(channel, root, &mark) {
                Ok(list) => {
                    for m in &list {
                        found.extend(self.inbound(m, Some(root))?);
                    }
                    list.last().map(|m| str_of(m, "ts").to_string())
                }
                // The thread is gone, so don't ask again. After any other error, stop here and keep what we
                // found. The mark of this thread stays the same, so the next call tries it again.
                Err(e) if super::cause(&e) == Cause::Refused => Some(latest.to_string()),
                Err(_) => break,
            };
            // Slack announced a reply but does not return it. After a minute this is no delay: somebody
            // deleted the reply. Count it as seen, so that we stop asking.
            let gone = Some(latest.to_string()).filter(|l| !l.is_empty() && now() - seconds(l) > 60);
            if let Some(seen) = new.or(gone).filter(|s| *s > mark) {
                cur.marks.insert(root.to_string(), seen);
            }
        }
        if let Some(newest) = page.iter().map(|m| str_of(m, "ts")).max().filter(|t| *t > cur.ts.as_str()) {
            cur.ts = newest.to_string();
        }
        cur.prune();
        // We find a reply twice if its writer also sent it to the channel.
        found.sort_by(|a, b| a.external_id.cmp(&b.external_id));
        found.dedup_by(|a, b| a.external_id == b.external_id);
        Ok((found, serde_json::to_string(&cur)?))
    }
}

// --- Markup -----------------------------------------------------------------------------

/// A card as the JSON of a post. Slack shows `blocks` in the channel and `text` in notifications.
fn render(card: &Card, block_id: &str) -> Value {
    let pings: Vec<String> = card.mentions.iter().map(|u| format!("<@{u}>")).collect();
    let first = [plain(&card.headline), pings.join(" ")].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>();
    let mut parts = vec![first.join(" ")];
    if !card.subject.is_empty() {
        parts.push(format!("*{}*", plain(&card.subject)));
    }
    let head = parts.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("\n");
    let (body, was_cut) = cut(&card.body, BODY, |_| 1);
    let body = mrkdwn(&body);
    let mut sections = vec![];
    if card.subject.is_empty() {
        // This is a notice. Put the mention and the sentence on one line.
        sections.push(format!("{head} {body}").trim().to_string());
    } else {
        sections.push(head);
        sections.extend(split(&body, SECTION));
    }
    if was_cut {
        sections.push("_… the rest is on the board_".to_string());
    }
    if !card.options.is_empty() {
        let list: Vec<String> =
            card.options.iter().enumerate().map(|(i, o)| format!("*{}.* {}", i + 1, plain(o))).collect();
        sections.push(list.join("\n"));
    }
    let mut blocks: Vec<Value> = sections
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| json!({"type": "section", "text": {"type": "mrkdwn", "text": s, "verbatim": true}}))
        .collect();
    let mut small = vec![plain(&card.footer)];
    if card.id != 0 {
        small.push(format!("#{}", card.id));
    }
    if let Some(url) = &card.url {
        small.push(format!("<{}|Open on the board>", address(url)));
    }
    small.retain(|s| !s.is_empty());
    if !small.is_empty() {
        let text = small.join("  ·  ");
        blocks.push(json!({"type": "context", "elements": [{"type": "mrkdwn", "text": text, "verbatim": true}]}));
    }
    if let Some(b) = blocks.first_mut() {
        b["block_id"] = block_id.into();
    }
    let short = [&card.headline, if card.subject.is_empty() { &card.body } else { &card.subject }];
    let short: Vec<&str> = short.iter().map(|s| s.as_str()).filter(|s| !s.is_empty()).collect();
    json!({"text": escape(&cut(&short.join(": "), 300, |_| 1).0), "blocks": blocks})
}

/// Escape the characters that start Slack's own markup. So a `<!channel>` or `<@U…>` in a text pings
/// nobody.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Plain text for a field with Slack's markup, with links that work. This drops each `*`, because Slack has
/// no escape for it and we put some of these texts in bold.
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = find_url(rest) {
        let (before, url) = rest.split_at(at);
        let url = &url[..url_len(url)];
        out.push_str(&escape(before).replace('*', ""));
        out.push_str(&format!("<{}>", address(url)));
        rest = &rest[at + url.len()..];
    }
    out + &escape(rest).replace('*', "")
}

/// Where the first URL in `s` starts.
fn find_url(s: &str) -> Option<usize> {
    [s.find("https://"), s.find("http://")].into_iter().flatten().min()
}

/// The length of the URL at the start of `s`. Punctuation at the end belongs to the sentence around it.
fn url_len(s: &str) -> usize {
    let end = s.find(|c: char| c.is_whitespace() || "<>\"|`".contains(c)).unwrap_or(s.len());
    let url = s[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '*', '_']);
    if url.ends_with(')') && !url.contains('(') { url.len() - 1 } else { url.len() }
}

/// Escape a URL for use inside `<…|…>`.
fn address(url: &str) -> String {
    url.replace('&', "&amp;").replace('<', "%3C").replace('>', "%3E").replace('|', "%7C").replace(' ', "%20")
}

/// Translate Markdown to Slack's own markup, which Slack calls mrkdwn.
pub(super) fn mrkdwn(md: &str) -> String {
    let mut out: Vec<String> = vec![];
    let mut fenced = false;
    for line in md.lines() {
        let trimmed = line.trim_start();
        if let Some(after) = trimmed.strip_prefix("```") {
            fenced = !fenced;
            // Slack would show the language as the first line of the code.
            let one_line = after.contains("```");
            fenced &= !one_line;
            out.push(if one_line { escape(trimmed) } else { "```".to_string() });
            continue;
        }
        if fenced {
            out.push(escape(line));
            continue;
        }
        let indent = &line[..line.len() - trimmed.len()];
        let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
            let title = trimmed[hashes..].trim().trim_end_matches('#').trim().replace("**", "");
            out.push(format!("*{}*", plain(&title)));
        } else if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|b| trimmed.strip_prefix(b)) {
            let item = match item.get(..4) {
                Some("[ ] ") => format!("☐ {}", inline(&item[4..])),
                Some("[x] " | "[X] ") => format!("☑ {}", inline(&item[4..])),
                _ => inline(item),
            };
            out.push(format!("{indent}• {item}"));
        } else if let Some(quote) = trimmed.strip_prefix('>') {
            out.push(format!(">{}", inline(quote)));
        } else {
            out.push(format!("{indent}{}", inline(trimmed)));
        }
    }
    out.join("\n")
}

/// Translate the markup inside one line: links, code, bold and the like.
fn inline(s: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while let Some(c) = s[i..].chars().next() {
        let rest = &s[i..];
        // `[label](address)`. An image becomes a link to the image.
        let link = rest.strip_prefix('!').filter(|r| r.starts_with('[')).unwrap_or(rest);
        if link.starts_with('[')
            && let Some((label, url, len)) = md_link(link)
        {
            let label = if label.is_empty() { url } else { label };
            out.push_str(&format!("<{}|{}>", address(url), escape(label).replace('|', "/")));
            i += rest.len() - link.len() + len;
            continue;
        }
        if c == '`'
            && let Some(end) = rest[1..].find('`')
        {
            out.push_str(&escape(&rest[..end + 2]));
            i += end + 2;
            continue;
        }
        if c == '<'
            && find_url(&rest[1..]) == Some(0)
            && let Some(end) = rest.find('>')
        {
            out.push_str(&format!("<{}>", address(&rest[1..end])));
            i += end + 1;
            continue;
        }
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let len = url_len(rest);
            out.push_str(&format!("<{}>", address(&rest[..len])));
            i += len;
            continue;
        }
        let pair = [("**", "*"), ("__", "*"), ("~~", "~"), ("*", "_")]
            .into_iter()
            .filter(|(md, _)| rest.starts_with(md))
            .find_map(|(md, mark)| Some((md, mark, enclosed(rest, md)?)));
        if let Some((md, mark, inner)) = pair
            // A mark after a letter or digit is no emphasis, as in snake__case and 2*3*4.
            && !s[..i].chars().next_back().is_some_and(char::is_alphanumeric)
        {
            out.push_str(&format!("{mark}{}{mark}", inline(inner)));
            i += inner.len() + 2 * md.len();
            continue;
        }
        let next = rest.chars().nth(1);
        if c == '\\' && next.is_some_and(|n| n.is_ascii_punctuation()) {
            let n = next.unwrap_or(c);
            out.push_str(&escape(&n.to_string()));
            i += 1 + n.len_utf8();
            continue;
        }
        out.push_str(&escape(&c.to_string()));
        i += c.len_utf8();
    }
    out
}

/// The text between the `mark` at the start of `s` and the next one. Returns `None` when it is no emphasis,
/// which can't start or end with a space.
fn enclosed<'a>(s: &'a str, mark: &str) -> Option<&'a str> {
    let rest = &s[mark.len()..];
    let end = rest.find(mark)?;
    let inner = &rest[..end];
    let fits = !inner.is_empty() && !inner.starts_with(char::is_whitespace) && !inner.ends_with(char::is_whitespace);
    fits.then_some(inner)
}

/// Read `[label](url)` at the start of `s`. Returns the label, the URL and the length of the whole.
fn md_link(s: &str) -> Option<(&str, &str, usize)> {
    let close = s.find("](")?;
    let label = &s[1..close];
    let (mut depth, start) = (0, close + 2);
    for (i, c) in s[start..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => {
                let url = s[start..start + i].split_whitespace().next()?;
                let good = !label.contains(['[', '\n'])
                    && ["http://", "https://", "mailto:"].iter().any(|p| url.starts_with(p));
                return good.then_some((label, url, start + i + 1));
            }
            ')' => depth -= 1,
            '\n' => return None,
            _ => {}
        }
    }
    None
}

/// Cut a text into pieces of at most `max` characters, at line breaks where possible. If a code block
/// spans two pieces, this closes it in the first and opens it again in the second.
fn split(text: &str, max: usize) -> Vec<String> {
    let (mut out, mut piece, mut count, mut fenced) = (vec![], String::new(), 0, false);
    for line in text.lines() {
        let chars: Vec<char> = line.chars().collect();
        let chunks: Vec<String> = if chars.is_empty() {
            vec![String::new()]
        } else {
            chars.chunks(max - 10).map(|c| c.iter().collect()).collect()
        };
        for chunk in chunks {
            let n = chunk.chars().count() + 1;
            if count + n > max - 8 && !piece.is_empty() {
                piece.push_str(if fenced { "```" } else { "" });
                out.push(std::mem::take(&mut piece));
                piece.push_str(if fenced { "```\n" } else { "" });
                count = piece.len();
            }
            piece.push_str(&chunk);
            piece.push('\n');
            count += n;
        }
        if line == "```" {
            fenced = !fenced;
        }
    }
    out.push(piece);
    out.iter().map(|p| p.trim_end().to_string()).filter(|p| !p.trim().is_empty()).collect()
}

/// Translate Slack's markup back to Markdown. Also returns the accounts that it mentions. Mentions of `me`,
/// the bot, disappear from the text.
pub(super) fn undo_mrkdwn(s: &str, me: &str, name: &dyn Fn(&str) -> String) -> (String, Vec<String>) {
    let (mut out, mut mentions, mut i) = (String::new(), vec![], 0);
    let (mut fenced, mut code) = (false, false);
    // Where a `*` or `~` closes an emphasis that we opened.
    let mut closers: Vec<usize> = vec![];
    while let Some(c) = s[i..].chars().next() {
        let rest = &s[i..];
        if rest.starts_with("```") {
            fenced = !fenced;
            out.push_str("```");
            i += 3;
        } else if c == '`' && !fenced && (code || rest[1..].contains('`')) {
            code = !code;
            out.push('`');
            i += 1;
        } else if c == '<'
            && let Some(end) = rest.find('>')
        {
            let inner = &rest[1..end];
            let (target, label) = inner.split_once('|').map_or((inner, None), |(t, l)| (t, Some(unescape(l))));
            if let Some(user) = target.strip_prefix('@') {
                if user == me {
                    // "@Agent Board please look" → "please look"
                    i += end + 1 + usize::from(rest[end + 1..].starts_with(' '));
                    continue;
                }
                if !mentions.iter().any(|m| m == user) {
                    mentions.push(user.to_string());
                }
                out.push_str(&format!("@{}", name(user)));
            } else if let Some(channel) = target.strip_prefix('#') {
                out.push_str(&format!("#{}", label.as_deref().filter(|l| !l.is_empty()).unwrap_or(channel)));
            } else if let Some(special) = target.strip_prefix('!') {
                let word = special.split('^').next().unwrap_or(special);
                let shown = label.unwrap_or_else(|| word.to_string());
                let at = if word == "date" || shown.starts_with('@') { "" } else { "@" };
                out.push_str(&format!("{at}{shown}"));
            } else {
                let url = unescape(target);
                match label {
                    Some(l) if !l.is_empty() && !url.trim_end_matches('/').ends_with(l.trim_end_matches('/')) => {
                        out.push_str(&format!("[{l}]({url})"))
                    }
                    Some(l) if url.starts_with("mailto:") => out.push_str(&l),
                    _ => out.push_str(&url),
                }
            }
            i += end + 1;
        } else if let Some((entity, ch)) =
            [("&amp;", '&'), ("&lt;", '<'), ("&gt;", '>')].into_iter().find(|(e, _)| rest.starts_with(e))
        {
            out.push(ch);
            i += entity.len();
        } else if !fenced && !code && matches!(c, '*' | '~') {
            let double = if closers.contains(&i) {
                true
            } else {
                let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
                let before = s[..i].chars().next_back();
                match enclosed(line, &rest[..1]) {
                    Some(inner) if !before.is_some_and(char::is_alphanumeric) => {
                        closers.push(i + 1 + inner.len());
                        true
                    }
                    _ => false,
                }
            };
            out.push(c);
            if double {
                out.push(c);
            }
            i += 1;
        } else {
            out.push(c);
            i += c.len_utf8();
        }
    }
    (out.trim().to_string(), mentions)
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_slack_markup() {
        for (md, slack) in [
            ("**bold** and *it* and ~~old~~", "*bold* and _it_ and ~old~"),
            ("# Title\n- one\n* two\n- [x] did", "*Title*\n• one\n• two\n• ☑ did"),
            ("see [the PR](https://x.io/a?b=1&c=2)", "see <https://x.io/a?b=1&amp;c=2|the PR>"),
            ("at https://x.io/a, now", "at <https://x.io/a>, now"),
            ("(https://x.io/a)", "(<https://x.io/a>)"),
            ("`a < b` & *2", "`a &lt; b` &amp; *2"),
            ("```rust\nlet a = **b;\n```", "```\nlet a = **b;\n```"),
            ("snake__case__name 2*3*4", "snake__case__name 2*3*4"),
            ("> quoted <!channel>", "> quoted &lt;!channel&gt;"),
            ("<https://x.io> <@U1>", "<https://x.io> &lt;@U1&gt;"),
            (r"not \*bold\* ελληνικά **ναι**", "not *bold* ελληνικά *ναι*"),
            ("[label](javascript:x)", "[label](javascript:x)"),
        ] {
            assert_eq!(mrkdwn(md), slack, "{md}");
        }
    }

    #[test]
    fn slack_markup_becomes_markdown() {
        let name = |u: &str| if u == "U2" { "Bob".to_string() } else { u.to_string() };
        for (slack, md) in [
            ("<@UBOT> hi <@U2>", "hi @Bob"),
            ("*bold* ~old~ _it_ 2 * 3", "**bold** ~~old~~ _it_ 2 * 3"),
            ("<https://x.io/a?b=1&amp;c=2|the PR>", "[the PR](https://x.io/a?b=1&c=2)"),
            ("<http://x.io|x.io> <https://y.io/>", "http://x.io https://y.io/"),
            ("<mailto:a@b.c|a@b.c>", "a@b.c"),
            ("in <#C1|shop> <!here> <!subteam^S1|@devs>", "in #shop @here @devs"),
            ("a &lt;b&gt; &amp;amp;", "a <b> &amp;"),
            ("`*x*` and ```\n*y*\n```", "`*x*` and ```\n*y*\n```"),
        ] {
            assert_eq!(undo_mrkdwn(slack, "UBOT", &name).0, md, "{slack}");
        }
        assert_eq!(undo_mrkdwn("<@UBOT> <@U2> <@U2> <@U3>", "UBOT", &name).1, ["U2", "U3"]);
    }

    #[test]
    fn a_card_never_exceeds_slacks_limits() {
        let card = Card {
            id: 7,
            headline: "h".into(),
            subject: "s".into(),
            body: format!("```\n{}\n```\n{}", "x & y\n".repeat(700), "<".repeat(9000)),
            ..Card::default()
        };
        let v = render(&card, "agentboard-7");
        let blocks = v["blocks"].as_array().unwrap();
        assert!(blocks.len() <= 50);
        for b in blocks.iter().filter(|b| b["type"] == "section") {
            let t = b["text"]["text"].as_str().unwrap();
            assert!((1..=3000).contains(&t.chars().count()), "{}", t.chars().count());
            assert_eq!(t.matches("```").count() % 2, 0);
        }
        assert!(v.to_string().contains("the rest is on the board"));
    }

    #[test]
    fn old_marks_are_forgotten_without_reading_old_replies_again() {
        let mut cur = Cursor { ts: "5".into(), floor: "1000000000.000001".into(), ..Cursor::default() };
        let (old, fresh) = ("1100000000.000001", format!("{}.000001", now()));
        cur.marks.insert("1000000000.000002".into(), old.into());
        cur.marks.insert("1000000000.000003".into(), fresh.clone());
        cur.prune();
        assert_eq!(cur.marks.len(), 1);
        assert_eq!(cur.mark("1000000000.000002"), old);
        assert_eq!(cur.mark("1000000000.000003"), fresh);
    }
}
