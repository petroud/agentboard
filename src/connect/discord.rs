//! Discord, through the REST API (v10) with a bot token (docs/discord.md).
//!
//! A thread started from a message has that message's id, so a board message's external id is
//! `<message>` in the channel and `<thread>/<message>` inside a thread. Ids are snowflakes:
//! numbers that grow with time.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Answer, Card, Cause, Connector, Http, Inbound, Reaction, RemoteChannel, cut, trouble};
use crate::core::now;

const API: &str = "https://discord.com/api/v10";
const MAX_CONTENT: usize = 2000;
/// Message flag: no link previews.
const SUPPRESS_EMBEDS: u32 = 1 << 2;
/// Pages of 100 read per call when catching up.
const CATCH_UP_PAGES: usize = 8;
/// Threads archive themselves; a reply just before that is found by looking at those too.
const ARCHIVE_EVERY: Duration = Duration::from_secs(600);
const MARK_SECS: i64 = 14 * 86400;
/// 2015-01-01, where snowflakes start counting milliseconds.
const EPOCH_MS: i64 = 1_420_070_400_000;

const VIEW_CHANNEL: u64 = 1 << 10;
const SEND_MESSAGES: u64 = 1 << 11;
const ADMINISTRATOR: u64 = 1 << 3;
/// Application flags: the message content intent is on (the second one for small bots).
const CONTENT_INTENT: u64 = (1 << 18) | (1 << 19);

pub struct Discord {
    http: Http,
    me: Mutex<Option<String>>,
    /// Channel → (server, name).
    known: Mutex<HashMap<String, (String, String)>>,
    /// Channel → when its archived threads were last looked at.
    archive: Mutex<HashMap<String, Instant>>,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct Cursor {
    /// The newest message seen in the channel itself.
    last: u64,
    /// Messages up to here are taken as seen in threads without a mark.
    floor: u64,
    /// Thread → the newest message seen in it.
    #[serde(default)]
    marks: BTreeMap<u64, u64>,
}

impl Cursor {
    fn prune(&mut self) {
        let old = (((now() - MARK_SECS) * 1000 - EPOCH_MS).max(0) as u64) << 22;
        let floor = self.marks.values().copied().filter(|m| *m < old).max().unwrap_or(0);
        self.marks.retain(|_, m| *m >= old);
        self.floor = self.floor.max(floor);
    }
}

fn snowflake(v: &Value) -> u64 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0)
}

fn seconds(id: u64) -> i64 {
    ((id >> 22) as i64 + EPOCH_MS) / 1000
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

impl Discord {
    pub fn new(token: &str, base: Option<&str>) -> Discord {
        // People paste it with the scheme in front.
        let token = token.trim().trim_start_matches("Bot ");
        Discord {
            http: Http::new("Discord", base.unwrap_or(API), token, "Bot"),
            me: Mutex::default(),
            known: Mutex::default(),
            archive: Mutex::default(),
        }
    }

    fn get(&self, bucket: &str, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        self.judge(self.http.call(bucket, "GET", path, query, None)?)
    }

    fn judge(&self, a: Answer) -> Result<Value> {
        if (200..300).contains(&a.status) {
            return Ok(a.body);
        }
        let code = a.body["code"].as_u64().unwrap_or(0);
        let (cause, text) = match (a.status, code) {
            (401, _) => (
                Cause::Token,
                "Discord does not accept the token: run `agentboard connect discord` with a new one".to_string(),
            ),
            (_, 50001) | (_, 10003) => {
                (Cause::Setup, "the bot can't see this channel: give it (or its role) View Channel there".to_string())
            }
            // About one thread or message, not the channel.
            (_, 160005 | 50083) => (Cause::Refused, "this Discord thread is locked or archived".to_string()),
            (_, 90001) => (Cause::Refused, "this person does not allow the bot's reactions".to_string()),
            (403, _) | (_, 160002) => (
                Cause::Setup,
                "the bot lacks a permission here: it needs View Channel, Send Messages, Send Messages in Threads, \
                 Create Public Threads, Read Message History and Add Reactions"
                    .to_string(),
            ),
            (s, _) => {
                let said = [str_of(&a.body, "message"), "no reason given"].into_iter().find(|m| !m.is_empty());
                (Cause::Refused, format!("Discord refused this: {} ({s}/{code})", said.unwrap_or_default()))
            }
        };
        Err(trouble(cause, self.http.scrub(&text)))
    }

    fn me(&self) -> Result<String> {
        if let Some(me) = self.me.lock().unwrap().clone() {
            return Ok(me);
        }
        let me = str_of(&self.get("me", "/users/@me", &[])?, "id").to_string();
        *self.me.lock().unwrap() = Some(me.clone());
        Ok(me)
    }

    /// The server a channel is in, and its name.
    fn whereabouts(&self, channel: &str) -> Result<(String, String)> {
        if let Some(k) = self.known.lock().unwrap().get(channel) {
            return Ok(k.clone());
        }
        let c = self.get("channel", &format!("/channels/{channel}"), &[])?;
        let k = (str_of(&c, "guild_id").to_string(), str_of(&c, "name").to_string());
        self.known.lock().unwrap().insert(channel.to_string(), k.clone());
        Ok(k)
    }

    /// Messages after `after` in a channel or thread, oldest first. Discord returns the
    /// hundred that come right after it, so this pages forward and can stop anywhere.
    fn after(&self, channel: &str, after: u64) -> Result<Vec<Value>> {
        let (mut out, mut at) = (vec![], after);
        for _ in 0..CATCH_UP_PAGES {
            let query = [("after", at.to_string()), ("limit", "100".to_string())];
            let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let v = match self.get(&format!("read {channel}"), &format!("/channels/{channel}/messages"), &query) {
                Ok(v) => v,
                // What was read so far is complete up to its last message.
                Err(_) if !out.is_empty() => break,
                Err(e) => return Err(e),
            };
            let mut page = v.as_array().cloned().unwrap_or_default();
            page.retain(|m| snowflake(&m["id"]) > at);
            page.sort_by_key(|m| snowflake(&m["id"]));
            let full = page.len() >= 100;
            at = page.last().map_or(at, |m| snowflake(&m["id"]));
            out.extend(page);
            if !full {
                break;
            }
        }
        Ok(out)
    }

    /// Threads of a channel as (id, newest message).
    fn threads(&self, channel: &str) -> Result<Vec<(u64, u64)>> {
        let (guild, _) = self.whereabouts(channel)?;
        let active = self.get(&format!("threads {guild}"), &format!("/guilds/{guild}/threads/active"), &[])?;
        let mut list = active["threads"].as_array().cloned().unwrap_or_default();
        let due = self.archive.lock().unwrap().get(channel).is_none_or(|t| t.elapsed() >= ARCHIVE_EVERY);
        if due {
            // The hundred archived last; writing in one makes it active again.
            let path = format!("/channels/{channel}/threads/archived/public");
            let archived = self.get(&format!("archive {channel}"), &path, &[("limit", "100")])?;
            list.extend(archived["threads"].as_array().cloned().unwrap_or_default());
            self.archive.lock().unwrap().insert(channel.to_string(), Instant::now());
        }
        list.retain(|t| str_of(t, "parent_id") == channel);
        Ok(list.iter().map(|t| (snowflake(&t["id"]), snowflake(&t["last_message_id"]))).collect())
    }

    /// Without the message content intent Discord hands out messages with nothing in them.
    fn check_intent(&self) -> Result<()> {
        let app = self.get("app", "/applications/@me", &[])?;
        if app["flags"].as_u64().unwrap_or(0) & CONTENT_INTENT != 0 {
            return Ok(());
        }
        Err(trouble(
            Cause::Setup,
            "Discord hides what people write from this bot: open the app in the Developer Portal, go to Bot, \
             and turn on Message Content Intent",
        ))
    }

    fn inbound(&self, m: &Value, thread: Option<u64>) -> Result<Option<Inbound>> {
        // 0 is a post, 19 a reply. Bots (us included), webhooks, joins and pins are not people.
        let person = matches!(m["type"].as_u64(), Some(0 | 19));
        let author = &m["author"];
        if !person || author["bot"] == true || author["system"] == true || m["webhook_id"].is_string() {
            return Ok(None);
        }
        let listed = |v: &Value| v.as_array().is_some_and(|a| !a.is_empty());
        let forwarded = m["message_reference"]["type"].as_u64() == Some(1);
        let mut raw = str_of(m, "content").to_string();
        if raw.is_empty() && forwarded {
            raw = str_of(&m["message_snapshots"][0]["message"], "content").to_string();
        }
        if raw.is_empty() && !["attachments", "sticker_items", "embeds", "components"].iter().any(|k| listed(&m[*k])) {
            self.check_intent()?;
            return Ok(None);
        }
        let me = self.me()?;
        let people = m["mentions"].as_array().cloned().unwrap_or_default();
        let mut text = undo(&raw, &me, &people, &|c| self.whereabouts(c).map(|k| k.1).unwrap_or("channel".into()));
        for f in m["attachments"].as_array().into_iter().flatten() {
            text.push_str(&format!("\n📎 {}", str_of(f, "filename")));
        }
        let id = str_of(m, "id");
        let parent = (m["type"] == 19).then(|| str_of(&m["message_reference"], "message_id"));
        Ok(Some(Inbound {
            external_id: thread.map_or(id.to_string(), |t| format!("{t}/{id}")),
            thread: thread.map(|t| t.to_string()).or(parent.filter(|p| !p.is_empty()).map(str::to_string)),
            user: str_of(author, "id").to_string(),
            user_name: display(author),
            text: text.trim().to_string(),
            mentions: people.iter().map(|u| str_of(u, "id").to_string()).filter(|u| *u != me).collect(),
            ts: seconds(snowflake(&m["id"])),
        }))
    }

    /// Where a message is: the channel or thread it is in, and its id there.
    fn locate<'a>(channel: &'a str, external_id: &'a str) -> (&'a str, &'a str) {
        external_id.split_once('/').unwrap_or((channel, external_id))
    }

    /// Start the thread of a message; fine if it has one.
    fn open_thread(&self, channel: &str, message: &str, title: &str) -> Result<()> {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        let name: String = title.chars().take(90).collect();
        let name = if name.is_empty() { "Replies".to_string() } else { name };
        let body = json!({"name": name, "auto_archive_duration": 10080});
        let path = format!("/channels/{channel}/messages/{message}/threads");
        let a = self.http.call(&format!("thread {channel}"), "POST", &path, &[], Some(&body))?;
        if a.body["code"] == 160004 { Ok(()) } else { self.judge(a).map(drop) }
    }
}

impl Connector for Discord {
    fn kind(&self) -> &'static str {
        "discord"
    }

    fn verify(&self) -> Result<String> {
        let me = self.get("me", "/users/@me", &[])?;
        if me["bot"] != true {
            return Err(trouble(Cause::Token, "this is not a bot's token: copy it from the Bot page of your app"));
        }
        self.check_intent()?;
        let guilds = self.get("guilds", "/users/@me/guilds", &[])?;
        let names: Vec<&str> = guilds.as_array().into_iter().flatten().map(|g| str_of(g, "name")).collect();
        let place = match names.as_slice() {
            [] => "no server yet: invite it".to_string(),
            [one] => one.to_string(),
            [first, rest @ ..] => format!("{first} and {} more", rest.len()),
        };
        Ok(format!("{} @ {place}", str_of(&me, "username")))
    }

    fn channels(&self) -> Result<Vec<RemoteChannel>> {
        let me = self.me()?;
        let guilds = self.get("guilds", "/users/@me/guilds", &[])?;
        let guilds = guilds.as_array().cloned().unwrap_or_default();
        let mut out = vec![];
        for g in &guilds {
            let id = str_of(g, "id");
            let base = str_of(g, "permissions").parse().unwrap_or(0);
            let member = self.get("member", &format!("/guilds/{id}/members/{me}"), &[])?;
            let roles: Vec<&str> = member["roles"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let list = self.get("guild channels", &format!("/guilds/{id}/channels"), &[])?;
            for c in list.as_array().into_iter().flatten() {
                let may = permissions(base, id, &me, &roles, &c["permission_overwrites"]);
                let need = VIEW_CHANNEL | SEND_MESSAGES;
                // 0: text, 5: announcements.
                if matches!(c["type"].as_u64(), Some(0 | 5)) && may & need == need {
                    let server = if guilds.len() > 1 { format!(" ({})", str_of(g, "name")) } else { String::new() };
                    let name = format!("#{}{server}", str_of(c, "name"));
                    out.push(RemoteChannel { external: str_of(c, "id").to_string(), name });
                }
            }
        }
        Ok(out)
    }

    fn post(&self, channel: &str, thread: Option<&str>, card: &Card) -> Result<String> {
        let mut body = render(card);
        if card.id != 0 {
            // Discord drops a second message with the same nonce for a few minutes, so a
            // retry after a lost answer does not post twice.
            let tail = &channel[channel.len().saturating_sub(8)..];
            body["nonce"] = format!("d{}-{tail}", card.id).into();
            body["enforce_nonce"] = true.into();
        }
        let send = |to: &str| {
            self.http.call(&format!("post {to}"), "POST", &format!("/channels/{to}/messages"), &[], Some(&body))
        };
        let id = |v: Value| str_of(&v, "id").to_string();
        let Some(thread) = thread else { return Ok(id(self.judge(send(channel)?)?)) };
        let mut a = send(thread)?;
        if a.status == 404 {
            // No thread on that message yet: this is its first reply.
            let opened = self.open_thread(channel, thread, &card.thread_title);
            match opened {
                Ok(()) => a = send(thread)?,
                Err(e) if super::cause(&e) != Cause::Refused => return Err(e),
                Err(_) => {}
            }
            if a.status == 404 {
                // Someone deleted the message or its thread: better in the channel than nowhere.
                return Ok(id(self.judge(send(channel)?)?));
            }
        }
        Ok(format!("{thread}/{}", id(self.judge(a)?)))
    }

    fn edit(&self, channel: &str, external_id: &str, card: &Card) -> Result<()> {
        let (at, id) = Self::locate(channel, external_id);
        let path = format!("/channels/{at}/messages/{id}");
        self.judge(self.http.call(&format!("edit {at}"), "PATCH", &path, &[], Some(&render(card)))?).map(drop)
    }

    fn react(&self, channel: &str, external_id: &str, reaction: Reaction) -> Result<()> {
        let emoji = match reaction {
            Reaction::Seen => "%F0%9F%91%80",
            Reaction::Done => "%E2%9C%85",
        };
        let (at, id) = Self::locate(channel, external_id);
        let path = format!("/channels/{at}/messages/{id}/reactions/{emoji}/@me");
        self.judge(self.http.call(&format!("react {at}"), "PUT", &path, &[], None)?).map(drop)
    }

    fn poll(&self, channel: &str, cursor: &str, _watch: &[String]) -> Result<(Vec<Inbound>, String)> {
        let Ok(mut cur) = serde_json::from_str::<Cursor>(cursor) else {
            // First look: everything there is already old, threads included.
            let newest =
                self.get(&format!("read {channel}"), &format!("/channels/{channel}/messages"), &[("limit", "1")])?;
            let last = snowflake(&newest[0]["id"]);
            let floor = self.threads(channel)?.iter().map(|t| t.1).max().unwrap_or(0).max(last);
            return Ok((vec![], serde_json::to_string(&Cursor { last, floor, ..Cursor::default() })?));
        };
        let mut found = vec![];
        for m in self.after(channel, cur.last)? {
            found.extend(self.inbound(&m, None)?);
            cur.last = snowflake(&m["id"]);
        }
        let mut threads = self.threads(channel)?;
        threads.sort_by_key(|t| t.1);
        threads.dedup();
        for (thread, last) in threads {
            let mark = cur.marks.get(&thread).copied().unwrap_or(thread.max(cur.floor));
            if last <= mark {
                continue;
            }
            let new = match self.after(&thread.to_string(), mark) {
                Ok(list) => list,
                // Gone since we asked. Anything else: keep what we have, and this thread
                // comes up again next time because its mark has not moved.
                Err(e) if matches!(super::cause(&e), Cause::Refused | Cause::Setup) => continue,
                Err(_) => break,
            };
            let mut seen = mark;
            for m in &new {
                found.extend(self.inbound(m, Some(thread))?);
                seen = snowflake(&m["id"]);
            }
            if new.is_empty() && now() - seconds(last) > 60 {
                seen = last; // its last message was deleted
            }
            if seen > mark {
                cur.marks.insert(thread, seen);
            }
        }
        cur.prune();
        found.sort_by_key(|p| p.external_id.rsplit('/').next().and_then(|s| s.parse::<u64>().ok()));
        Ok((found, serde_json::to_string(&cur)?))
    }
}

/// What the bot may do in a channel: its server-wide permissions with the channel's
/// exceptions applied for everyone, then its roles, then itself.
fn permissions(base: u64, guild: &str, me: &str, roles: &[&str], overwrites: &Value) -> u64 {
    if base & ADMINISTRATOR != 0 {
        return u64::MAX;
    }
    let sum = |pick: &dyn Fn(&str) -> bool| {
        overwrites.as_array().into_iter().flatten().filter(|o| pick(str_of(o, "id"))).fold((0, 0), |(a, d), o| {
            let bits = |k: &str| str_of(o, k).parse::<u64>().unwrap_or(0);
            (a | bits("allow"), d | bits("deny"))
        })
    };
    let mut may = base;
    for (allow, deny) in [sum(&|id| id == guild), sum(&|id| roles.contains(&id)), sum(&|id| id == me)] {
        may = (may & !deny) | allow;
    }
    may
}

fn display(user: &Value) -> String {
    [str_of(user, "global_name"), str_of(user, "username"), str_of(user, "id")]
        .into_iter()
        .find(|n| !n.is_empty())
        .unwrap_or_default()
        .to_string()
}

// --- Markup -----------------------------------------------------------------------------

fn utf16(c: char) -> usize {
    c.len_utf16()
}
fn len(s: &str) -> usize {
    s.chars().map(utf16).sum()
}

/// Plain text that Discord should show as typed.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, word) in s.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if word.starts_with("https://") || word.starts_with("http://") {
            out.push_str(word);
            continue;
        }
        for (j, c) in word.chars().enumerate() {
            if matches!(c, '\\' | '*' | '_' | '~' | '`' | '|') || (i == 0 && j == 0 && matches!(c, '#' | '>' | '-')) {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

/// The JSON of a message. `allowed_mentions` is always there: only the accounts the board
/// names are pinged, whatever the text says.
fn render(card: &Card) -> Value {
    let pings: Vec<String> = card.mentions.iter().map(|u| format!("<@{u}>")).collect();
    let mut head: Vec<String> =
        [plain(&card.headline), pings.join(" ")].into_iter().filter(|s| !s.is_empty()).collect();
    if card.subject.is_empty() && !head.is_empty() {
        head = vec![format!("{} ", head.join(" "))];
    } else if !head.is_empty() {
        head = vec![head.join(" ") + "\n"];
    }
    let mut top = head.concat();
    if !card.subject.is_empty() {
        top.push_str(&format!("**{}**\n", plain(&card.subject)));
    }
    let mut end = String::new();
    if !card.options.is_empty() {
        let list: Vec<String> =
            card.options.iter().enumerate().map(|(i, o)| format!("**{}.** {}", i + 1, plain(o))).collect();
        end.push_str(&format!("\n{}", list.join("\n")));
    }
    let mut small = vec![plain(&card.footer)];
    if card.id != 0 {
        small.push(format!("#{}", card.id));
    }
    if let Some(url) = &card.url {
        small.push(format!("[Open on the board](<{}>)", url.replace('>', "%3E")));
    }
    small.retain(|s| !s.is_empty());
    if !small.is_empty() {
        end.push_str(&format!("\n-# {}", small.join("  ·  ")));
    }
    let more = "\n… the rest is on the board";
    let room = MAX_CONTENT.saturating_sub(len(&top) + len(&end));
    let body = match cut(&card.body, room, utf16) {
        (whole, false) => whole,
        _ => cut(&card.body, room.saturating_sub(len(more)), utf16).0 + more,
    };
    let content = cut(format!("{top}{body}{end}").trim(), MAX_CONTENT, utf16).0;
    json!({"content": content, "allowed_mentions": {"parse": [], "users": card.mentions}, "flags": SUPPRESS_EMBEDS})
}

/// Discord's `<…>` references back to words. Mentions of the bot itself go away.
fn undo(s: &str, me: &str, people: &[Value], channel: &dyn Fn(&str) -> String) -> String {
    let (mut out, mut rest) = (String::new(), s);
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find('>') else { break };
        let inner = &rest[1..end];
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let emoji: Vec<&str> = inner.split(':').collect();
        let word = if let Some(role) = inner.strip_prefix("@&").filter(|r| digits(r)) {
            let _ = role;
            Some("@role".to_string())
        } else if let Some(user) = inner.strip_prefix("@!").or(inner.strip_prefix('@')).filter(|u| digits(u)) {
            if user == me {
                rest = rest[end + 1..].trim_start_matches(' ');
                continue;
            }
            Some(format!("@{}", people.iter().find(|p| str_of(p, "id") == user).map_or(user.to_string(), display)))
        } else if let Some(c) = inner.strip_prefix('#').filter(|c| digits(c)) {
            Some(format!("#{}", channel(c)))
        } else if let ["" | "a", name, id] = emoji.as_slice()
            && digits(id)
        {
            Some(format!(":{name}:"))
        } else {
            None
        };
        match word {
            Some(w) => {
                out.push_str(&w);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_stays_under_the_limit_and_pings_only_who_we_name() {
        let card = Card {
            id: 57,
            headline: "❓ Ada's Claude asks Bob".into(),
            subject: "Ship web_api *now*? @everyone".into(),
            body: format!("```\n{}", "🚀 line\n".repeat(600)),
            footer: "Reply with the number".into(),
            options: vec!["Ship it".into(), "Wait".into()],
            mentions: vec!["42".into()],
            url: Some("https://b.example/#m57".into()),
            ..Card::default()
        };
        let v = render(&card);
        let text = v["content"].as_str().unwrap();
        assert!(len(text) <= MAX_CONTENT, "{}", len(text));
        assert_eq!(text.matches("```").count(), 2);
        assert!(text.starts_with("❓ Ada's Claude asks Bob <@42>\n**Ship web\\_api \\*now\\*? @everyone**\n"));
        assert!(text.contains("the rest is on the board\n**1.** Ship it\n**2.** Wait\n-# Reply with the number"));
        assert_eq!(v["allowed_mentions"], json!({"parse": [], "users": ["42"]}));
    }

    #[test]
    fn references_become_words() {
        let people = [json!({"id": "2", "username": "bob", "global_name": "Bob"})];
        let name = |c: &str| format!("shop{c}");
        let got = undo("<@1> hi <@!2> in <#7> <:ok:99> a < b <@&3> <", "1", &people, &name);
        assert_eq!(got, "hi @Bob in #shop7 :ok: a < b @role <");
    }

    #[test]
    fn channel_exceptions_apply_in_order() {
        let rules = json!([
            {"id": "g", "allow": "0", "deny": "1024"},
            {"id": "r", "allow": "1024", "deny": "0"},
            {"id": "me", "allow": "0", "deny": "2048"}]);
        let base = VIEW_CHANNEL | SEND_MESSAGES;
        assert_eq!(permissions(base, "g", "me", &[], &rules), 0);
        assert_eq!(permissions(base, "g", "me", &["r"], &rules), VIEW_CHANNEL);
        assert_eq!(permissions(ADMINISTRATOR, "g", "me", &[], &rules), u64::MAX);
    }

    #[test]
    fn snowflakes_tell_the_time() {
        // From Discord's own documentation: 2016-04-30 11:18:25.796 UTC.
        assert_eq!(seconds(175928847299117063), 1462015105);
    }
}
