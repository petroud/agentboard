//! Tests of the real connectors and the sync engine. Slack and Discord are small fakes inside the test: one
//! HTTP server each, with the parts of their APIs that we use.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use super::sync::{Report, step, supervise};
use super::*;
use crate::core::{Actor, Board, Kind, now};

const TOKEN: &str = "xoxb-this-is-the-secret";
/// Where Discord's ids start to count time, in milliseconds of Unix time.
const EPOCH: i64 = 1_420_070_400_000;

type Reply = (u16, Vec<(String, String)>, Value);
type Handler = fn(&mut Service, &str, &str, &HashMap<String, String>, &Value) -> Value;

/// What a fake service holds, and how a test wants it to behave.
#[derive(Default)]
struct Service {
    /// Channel, or Discord thread → its posts, oldest first.
    messages: BTreeMap<String, Vec<Value>>,
    /// Discord thread → its channel, and whether it is archived.
    threads: BTreeMap<String, (String, bool)>,
    reactions: Vec<(String, String)>,
    /// Every request: method, path, body.
    log: Vec<(String, String, Value)>,
    /// Answers for requests whose path contains the text. Each one replaces one normal answer, in order.
    failures: Vec<(String, Reply)>,
    /// Do the next request whose path contains this, but close the connection without an answer.
    lose_answer: Option<String>,
    down: bool,
    /// Slack refuses a post with this text in its blocks.
    refuse: Option<String>,
    /// Discord leaves out the text of posts, as it does without the message content intent.
    hide_content: bool,
    counter: u64,
}

struct Fake {
    base: String,
    state: Arc<Mutex<Service>>,
}

impl Fake {
    fn new(handler: Handler) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(Service::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, &shared, handler).ok();
            }
        });
        Fake { base, state }
    }

    fn slack() -> Fake {
        let f = Fake::new(slack);
        f.lock().messages.insert("C1".into(), vec![]);
        f
    }

    fn discord() -> Fake {
        let f = Fake::new(discord);
        f.lock().messages.insert("700".into(), vec![]);
        f
    }

    fn lock(&self) -> MutexGuard<'_, Service> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail(&self, path: &str, status: u16, header: Option<(&str, &str)>, body: Value) {
        let headers = header.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        self.lock().failures.push((path.into(), (status, headers, body)));
    }

    /// Requests made so far to paths containing `path`.
    fn count(&self, path: &str) -> usize {
        self.lock().log.iter().filter(|(_, p, _)| p.contains(path)).count()
    }

    /// A person posts in Slack.
    fn say(&self, user: &str, text: &str, thread: Option<&str>) -> String {
        let mut s = self.lock();
        let ts = s.ts();
        let mut m = json!({"type": "message", "user": user, "text": text, "ts": ts});
        if let Some(t) = thread {
            m["thread_ts"] = t.into();
        }
        s.messages.get_mut("C1").unwrap().push(m);
        ts
    }

    /// A person posts in Discord: in the channel, in a thread, or as a reply to a post.
    fn write(&self, at: &str, user: &str, text: &str, reply_to: Option<&str>) -> String {
        let mut s = self.lock();
        let id = s.snowflake();
        let mut m = json!({"id": id, "type": 0, "content": text, "mentions": [], "attachments": [],
            "author": {"id": user, "username": format!("user{user}")}});
        if let Some(r) = reply_to {
            m["type"] = 19.into();
            m["message_reference"] = json!({"message_id": r});
        }
        s.messages.get_mut(at).unwrap().push(m);
        id
    }

    /// The posts of the bot in a channel or thread, in the JSON of the service.
    fn posted(&self, at: &str) -> Vec<Value> {
        let s = self.lock();
        let bot = |m: &&Value| m["bot_id"].is_string() || m["author"]["bot"] == true;
        s.messages[at].iter().filter(bot).cloned().collect()
    }
}

impl Service {
    fn ts(&mut self) -> String {
        self.counter += 1;
        format!("{}.{:06}", now(), self.counter)
    }

    fn snowflake(&mut self) -> String {
        self.counter += 1;
        ((((now() * 1000 - EPOCH) as u64) << 22) + self.counter).to_string()
    }
}

fn serve(mut stream: TcpStream, state: &Mutex<Service>, handler: Handler) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let (mut length, mut token) = (0, String::new());
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let Some((name, value)) = line.trim().split_once(": ") else { break };
        match name.to_lowercase().as_str() {
            "content-length" => length = value.parse().unwrap_or(0),
            "authorization" => token = value.to_string(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let mut words = first.split_whitespace();
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query: HashMap<String, String> =
        query.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.into(), v.replace("%2C", ","))).collect();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);

    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
    s.log.push((method.into(), path.into(), body.clone()));
    assert!(token.ends_with(TOKEN), "every request carries the token");
    let failure = s.failures.iter().position(|(p, _)| path.contains(p.as_str()));
    let (status, headers, answer) = if s.down {
        (503, vec![], Value::Null)
    } else if let Some(i) = failure {
        s.failures.remove(i).1
    } else {
        let mut v = handler(&mut s, method, path, &query, &body);
        let status = v["_status"].as_u64().unwrap_or(200) as u16;
        if let Some(o) = v.as_object_mut() {
            o.remove("_status");
        }
        (status, vec![], v)
    };
    if s.lose_answer.as_ref().is_some_and(|p| path.contains(p.as_str())) {
        s.lose_answer = None;
        return Ok(()); // close the connection without an answer
    }
    drop(s);
    let text = answer.to_string();
    let extra: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{text}", text.len())
}

fn slack(s: &mut Service, _method: &str, path: &str, q: &HashMap<String, String>, b: &Value) -> Value {
    let get = |k: &str| q.get(k).cloned().unwrap_or_default();
    let limit: usize = get("limit").parse().unwrap_or(100);
    let ts = |m: &Value| m["ts"].as_str().unwrap().to_string();
    let no = |e: &str| json!({"ok": false, "error": e});
    match path {
        "/auth.test" => json!({"ok": true, "user": "agentboard", "team": "Acme", "user_id": "UBOT", "bot_id": "B1"}),
        "/users.info" => json!({"ok": true, "user": {"profile": {"display_name": format!("name-{}", get("user"))}}}),
        "/users.conversations" if get("cursor").is_empty() => json!({"ok": true,
            "channels": [{"id": "C1", "name": "shop"}], "response_metadata": {"next_cursor": "two"}}),
        "/users.conversations" => json!({"ok": true, "channels": [{"id": "C0", "name": "api"}]}),
        "/conversations.history" => {
            let Some(all) = s.messages.get(&get("channel")) else { return no("channel_not_found") };
            let mut list: Vec<Value> = all
                .iter()
                .filter(|m| m["thread_ts"].is_null() || m["thread_ts"] == m["ts"] || m["subtype"] == "thread_broadcast")
                .filter(|m| get("latest").is_empty() || ts(m) < get("latest"))
                .rev()
                .take(limit + 1)
                .cloned()
                .collect();
            let more = list.len() > limit;
            list.truncate(limit);
            for m in &mut list {
                let replies: Vec<&Value> =
                    all.iter().filter(|r| r["thread_ts"] == m["ts"] && r["ts"] != m["ts"]).collect();
                if let Some(last) = replies.last() {
                    m["latest_reply"] = last["ts"].clone();
                    m["reply_count"] = replies.len().into();
                    m["thread_ts"] = m["ts"].clone();
                }
            }
            json!({"ok": true, "messages": list, "has_more": more})
        }
        "/conversations.replies" => {
            let (root, from) = (get("ts"), get("cursor").parse().unwrap_or(0));
            let all = &s.messages[&get("channel")];
            let Some(parent) = all.iter().find(|m| m["ts"] == *root) else { return no("thread_not_found") };
            let list: Vec<Value> = all
                .iter()
                .filter(|m| m["thread_ts"] == *root && m["ts"] != *root && ts(m) > get("oldest"))
                .cloned()
                .collect();
            let page: Vec<Value> =
                std::iter::once(parent.clone()).chain(list.iter().skip(from).take(limit).cloned()).collect();
            let next = if list.len() > from + limit { (from + limit).to_string() } else { String::new() };
            json!({"ok": true, "messages": page, "response_metadata": {"next_cursor": next}})
        }
        "/chat.postMessage" => {
            let channel = b["channel"].as_str().unwrap();
            if !s.messages.contains_key(channel) {
                return no("channel_not_found");
            }
            if s.refuse.as_ref().is_some_and(|r| b["blocks"].to_string().contains(r.as_str())) {
                return no("invalid_blocks");
            }
            let ts = s.ts();
            let mut m = b.clone();
            m["ts"] = ts.clone().into();
            m["bot_id"] = "B1".into();
            m["user"] = "UBOT".into();
            s.messages.get_mut(channel).unwrap().push(m);
            json!({"ok": true, "ts": ts})
        }
        "/chat.update" => {
            let Some(m) =
                s.messages.get_mut(b["channel"].as_str().unwrap()).unwrap().iter_mut().find(|m| m["ts"] == b["ts"])
            else {
                return no("message_not_found");
            };
            if m["bot_id"].is_null() {
                return no("cant_update_message");
            }
            m["blocks"] = b["blocks"].clone();
            m["text"] = b["text"].clone();
            json!({"ok": true})
        }
        "/reactions.add" => {
            let r = (b["timestamp"].as_str().unwrap().to_string(), b["name"].as_str().unwrap().to_string());
            if s.reactions.contains(&r) {
                return no("already_reacted");
            }
            s.reactions.push(r);
            json!({"ok": true})
        }
        other => panic!("the fake Slack has no {other}"),
    }
}

fn discord(s: &mut Service, method: &str, path: &str, q: &HashMap<String, String>, b: &Value) -> Value {
    let id = |m: &Value| m["id"].as_str().unwrap().parse::<u64>().unwrap();
    let no = |status: u16, code: u64| json!({"_status": status, "code": code, "message": format!("error {code}")});
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let list = |s: &Service, archived: bool| {
        let threads = s.threads.iter().filter(|(_, (_, a))| *a == archived).map(|(t, (parent, _))| {
            let last = s.messages[t].last().map_or(json!(null), |m| m["id"].clone());
            json!({"id": t, "parent_id": parent, "last_message_id": last})
        });
        json!({"threads": threads.collect::<Vec<_>>()})
    };
    match (method, parts.as_slice()) {
        ("GET", ["users", "@me"]) => json!({"id": "1", "username": "Agent Board", "bot": true}),
        ("GET", ["users", "@me", "guilds"]) => json!([{"id": "900", "name": "Acme", "permissions": "3072"}]),
        ("GET", ["applications", "@me"]) => json!({"flags": if s.hide_content { 0 } else { 1 << 19 }}),
        ("GET", ["guilds", _, "members", _]) => json!({"roles": ["5"]}),
        ("GET", ["guilds", _, "channels"]) => json!([
            {"id": "700", "name": "shop", "type": 0, "permission_overwrites": []},
            {"id": "701", "name": "voice", "type": 2, "permission_overwrites": []},
            {"id": "702", "name": "hidden", "type": 0, "permission_overwrites": [{"id": "900", "allow": "0", "deny": "1024"}]}]),
        ("GET", ["guilds", _, "threads", "active"]) => list(s, false),
        ("GET", ["channels", _, "threads", "archived", "public"]) => list(s, true),
        ("GET", ["channels", c]) if s.messages.contains_key(*c) => json!({"id": c, "guild_id": "900", "name": "shop"}),
        (_, ["channels", c, ..]) if !s.messages.contains_key(*c) => no(404, 10003),
        ("GET", ["channels", c, "messages"]) => {
            let after: u64 = q.get("after").and_then(|a| a.parse().ok()).unwrap_or(0);
            let limit: usize = q["limit"].parse().unwrap();
            let newer: Vec<Value> = s.messages[*c].iter().filter(|m| id(m) > after).cloned().collect();
            // With `after`, Discord returns the posts right after it. Without it, Discord returns the newest
            // ones. Both lists start with the newest post.
            let skip = if q.contains_key("after") { 0 } else { newer.len().saturating_sub(limit) };
            let mut page: Vec<Value> = newer.into_iter().skip(skip).take(limit).collect();
            page.reverse();
            if s.hide_content {
                page.iter_mut().filter(|m| m["author"]["bot"] != true).for_each(|m| m["content"] = "".into());
            }
            page.into()
        }
        ("POST", ["channels", c, "messages"]) => {
            assert_eq!(b["allowed_mentions"]["parse"], json!([]), "nothing in a text may ping");
            assert!(b["content"].as_str().unwrap().encode_utf16().count() <= 2000);
            let nonce = &b["nonce"];
            if let Some(m) = s.messages.values().flatten().find(|m| nonce.is_string() && m["nonce"] == *nonce) {
                assert!(b["enforce_nonce"] == true && nonce.as_str().unwrap().len() <= 25);
                return m.clone();
            }
            let mut m = b.clone();
            m["id"] = s.snowflake().into();
            m["type"] = 0.into();
            m["author"] = json!({"id": "1", "username": "Agent Board", "bot": true});
            s.messages.get_mut(*c).unwrap().push(m.clone());
            if let Some(t) = s.threads.get_mut(*c) {
                t.1 = false;
            }
            m
        }
        ("POST", ["channels", c, "messages", m, "threads"]) => {
            if s.threads.contains_key(*m) {
                return no(400, 160004);
            }
            if !s.messages[*c].iter().any(|x| x["id"] == *m) {
                return no(404, 10008);
            }
            assert!((1..=100).contains(&b["name"].as_str().unwrap().chars().count()));
            s.threads.insert(m.to_string(), (c.to_string(), false));
            s.messages.insert(m.to_string(), vec![]);
            json!({"_status": 201, "id": m})
        }
        ("PATCH", ["channels", c, "messages", m]) => {
            let Some(old) = s.messages.get_mut(*c).unwrap().iter_mut().find(|x| x["id"] == *m) else {
                return no(404, 10008);
            };
            assert!(old["author"]["bot"] == true && b["allowed_mentions"]["parse"] == json!([]));
            old["content"] = b["content"].clone();
            old.clone()
        }
        ("PUT", ["channels", c, "messages", m, "reactions", emoji, "@me"]) => {
            if !s.messages[*c].iter().any(|x| x["id"] == *m) {
                return no(404, 10008);
            }
            s.reactions.push((m.to_string(), emoji.to_string()));
            json!({"_status": 200})
        }
        other => panic!("the fake Discord has no {other:?}"),
    }
}

// --- The board --------------------------------------------------------------------------

struct Setup {
    board: Arc<Board>,
    slack: Fake,
    discord: Fake,
    connectors: HashMap<String, Box<dyn Connector>>,
}

fn connectors(slack: &Fake, discord: &Fake, kinds: &[&str]) -> HashMap<String, Box<dyn Connector>> {
    let mut s = slack::Slack::new(TOKEN, Some(&slack.base));
    s.gap = Duration::ZERO;
    let d = discord::Discord::new(TOKEN, Some(&discord.base));
    let all: [Box<dyn Connector>; 2] = [Box::new(s), Box::new(d)];
    all.into_iter().filter(|c| kinds.contains(&c.kind())).map(|c| (c.kind().to_string(), c)).collect()
}

/// A board with Ada (Slack U1, Discord 11) and Bob (Slack U2, Discord 12). It syncs the project shop with the
/// given services. The first round is done, so older posts count as seen.
fn setup(kinds: &[&str]) -> Setup {
    let board = Arc::new(Board::in_memory());
    board
        .tx(|c| {
            c.execute_batch(
                "INSERT INTO people (id, name, role, joined) VALUES ('ada', 'Ada', 'owner', 1), ('bob', 'Bob', 'member', 2);
                 INSERT INTO projects (id, name, created) VALUES ('shop', 'Shop', 1);
                 INSERT INTO repos (name, project) VALUES ('web', 'shop');
                 INSERT INTO links VALUES ('slack', 'U1', 'ada'), ('slack', 'U2', 'bob'),
                   ('discord', '11', 'ada'), ('discord', '12', 'bob');",
            )?;
            for (kind, external) in [("slack", "C1"), ("discord", "700")] {
                if kinds.contains(&kind) {
                    c.execute("INSERT INTO connectors (kind, token, created) VALUES (?1, ?2, 1)", [kind, TOKEN])?;
                    c.execute(
                        "INSERT INTO channels (project, connector, external, name) VALUES ('shop', ?1, ?2, '#shop')",
                        [kind, external],
                    )?;
                }
            }
            Ok(())
        })
        .unwrap();
    let (slack, discord) = (Fake::slack(), Fake::discord());
    slack.say("U1", "from before the board was connected", None);
    discord.write("700", "11", "from before the board was connected", None);
    let connectors = connectors(&slack, &discord, kinds);
    let s = Setup { board, slack, discord, connectors };
    let r = s.step();
    assert_eq!((r.imported, r.errors.len()), (0, 0), "history stays where it is: {r:?}");
    s
}

impl Setup {
    fn step(&self) -> Report {
        step(&self.board, &self.connectors)
    }

    /// Run a round as if every wait after a failure is over.
    fn later(&self) -> Report {
        self.sql("UPDATE deliveries SET next_try = 0");
        self.step()
    }

    fn sql(&self, sql: &str) {
        self.board.tx(|c| Ok(c.execute(sql, [])?)).unwrap();
    }

    fn number(&self, sql: &str) -> i64 {
        self.board.read(|c| Ok(c.query_row(sql, [], |r| r.get(0))?)).unwrap()
    }

    fn call(&self, who: Actor, op: &str, p: Value) -> Value {
        self.board.call(&who, op, p).unwrap_or_else(|e| panic!("{op}: {e}"))
    }

    fn send(&self, mut p: Value) -> i64 {
        p["project"] = "shop".into();
        self.call(claude("ada"), "send", p)["id"].as_i64().unwrap()
    }

    /// The newest message on the board.
    fn last(&self) -> Value {
        self.board.message(self.number("SELECT max(id) FROM messages")).unwrap()
    }

    fn external(&self, message: i64, kind: &str) -> String {
        self.board
            .read(|c| {
                let sql = "SELECT d.external_id FROM deliveries d JOIN channels c ON c.id = d.channel
                           WHERE d.message = ?1 AND c.connector = ?2";
                Ok(c.query_row(sql, params![message, kind], |r| r.get(0))?)
            })
            .unwrap()
    }

    fn error(&self) -> Option<String> {
        self.board
            .read(|c| Ok(c.query_row("SELECT error FROM channels ORDER BY id LIMIT 1", [], |r| r.get(0))?))
            .unwrap()
    }
}

fn claude(person: &str) -> Actor {
    Actor { agent: Some("claude".into()), ..Actor::new(person, Kind::Agent, "cli") }
}

fn ask() -> Value {
    json!({"subject": "Ship the new checkout?", "body": "Tests pass. cc @everyone <!channel>", "to": "bob", "for": "people",
        "details": "SECRET-DETAILS branch feat/x", "options": ["Ship it", "Wait"]})
}

const BOTH: &[&str] = &["slack", "discord"];

#[test]
fn a_question_is_posted_answered_by_number_and_updated_everywhere() {
    let s = setup(BOTH);
    let id = s.send(ask());
    assert_eq!(s.step().posted, 2);

    let (in_slack, in_discord) = (s.slack.posted("C1"), s.discord.posted("700"));
    let text = in_slack[0].to_string();
    assert!(
        text.contains("❓ Ada's Claude asks Bob <@U2>") && text.contains("*1.* Ship it") && text.contains("*2.* Wait")
    );
    assert!(text.contains("&lt;!channel&gt;") && !text.contains("<!channel>"), "text can't ping: {text}");
    let text = in_discord[0]["content"].as_str().unwrap();
    assert!(text.starts_with("❓ Ada's Claude asks Bob <@12>\n**Ship the new checkout?**"), "{text}");
    assert_eq!(in_discord[0]["allowed_mentions"], json!({"parse": [], "users": ["12"]}));

    // Bob answers in Slack.
    let root = s.external(id, "slack");
    let reply = s.slack.say("U2", "1", Some(&root));
    assert_eq!(s.step().imported, 1);
    let m = s.last();
    assert_eq!((m["subject"].as_str(), m["reply_to"].as_i64()), (Some("Ship it"), Some(id)));
    assert_eq!((m["from"]["person"].as_str(), m["from"]["kind"].as_str()), (Some("bob"), Some("human")));
    assert_eq!(s.board.message(id).unwrap()["answer"]["text"], "Ship it");

    // The cards change. The answer goes to Discord, and it does not go back to Slack.
    let r = s.step();
    assert_eq!((r.edited, r.posted), (2, 1), "{r:?}");
    assert!(s.slack.posted("C1")[0].to_string().contains("Answered by Bob: Ship it"));
    assert!(s.discord.posted("700")[0]["content"].as_str().unwrap().contains("✅ Ada's Claude asked Bob"));
    let thread = s.external(id, "discord");
    let copied = s.discord.posted(&thread);
    assert_eq!(copied.len(), 1);
    assert!(copied[0]["content"].as_str().unwrap().contains("💬 Bob on Slack\n**Ship it**"), "{copied:?}");
    assert_eq!(s.slack.posted("C1").len(), 1, "no echo");

    // Ada's agent reads the answer, and Bob sees that in Slack.
    s.call(claude("ada"), "read", json!({"ids": [m["id"]]}));
    assert_eq!(s.step().reacted, 1);
    assert_eq!(s.slack.lock().reactions, [(reply, "eyes".to_string())]);

    let r = s.step();
    assert_eq!(r, Report::default(), "nothing left to do");
    for f in [&s.slack, &s.discord] {
        let sent = f.lock().log.iter().map(|l| l.2.to_string()).collect::<String>();
        assert!(!sent.contains("SECRET-DETAILS"), "details never leave the board");
    }
}

#[test]
fn a_post_in_slack_reaches_the_board_and_discord_and_comes_back_answered() {
    let s = setup(BOTH);
    let post = s.slack.say("U1", "<@UBOT> <@U2> is *main* broken?\nSee <https://x.io/1|the log>", None);
    let r = s.step();
    assert_eq!(r.imported, 1, "{r:?}");
    let m = s.last();
    assert_eq!(m["subject"], "@name-U2 is **main** broken?");
    assert_eq!(m["body"], "See [the log](https://x.io/1)");
    assert_eq!((m["type"].as_str(), m["for"].as_str(), m["to"].as_str()), (Some("ask"), Some("all"), Some("bob")));
    assert_eq!((m["from"]["via"].as_str(), m["project"].as_str()), (Some("slack"), Some("shop")));
    s.step();
    assert!(s.discord.posted("700")[0]["content"].as_str().unwrap().starts_with("❓ Ada on Slack asks Bob <@12>"));
    assert!(s.slack.posted("C1").is_empty(), "no echo");

    // Bob's agent answers. The reply goes to the Slack thread, and Ada's post gets ✅.
    s.call(claude("bob"), "send", json!({"re": m["id"], "text": "Fixed in web#9"}));
    let r = s.step();
    assert_eq!((r.posted, r.reacted), (2, 1), "{r:?}");
    assert_eq!(s.slack.posted("C1")[0]["thread_ts"], *post);
    assert_eq!(s.slack.lock().reactions, [(post, "white_check_mark".to_string())]);
    assert_eq!(s.slack.count("chat.update"), 0, "a person's own post is never edited");
}

#[test]
fn a_task_has_one_thread_and_its_first_post_says_how_it_ended() {
    let s = setup(BOTH);
    let task = json!({"repo": "web", "task": "123", "what": "debounce", "plain": "Search no longer flickers"});
    s.call(claude("ada"), "claim", task.clone());
    s.step();
    assert!(s.slack.posted("C1")[0].to_string().contains("🛠️ Ada's Claude claimed web#123"));
    s.call(claude("ada"), "progress", json!({"repo": "web", "task": "123", "note": "halfway"}));
    s.call(claude("ada"), "done", json!({"repo": "web", "task": "123", "summary": "merged"}));
    let r = s.step();
    assert_eq!((r.posted, r.edited, r.errors.len()), (4, 2, 0), "{r:?}");
    let in_slack = s.slack.posted("C1");
    assert!(in_slack[0].to_string().contains("✅ Ada's Claude finished web#123"));
    assert_eq!((&in_slack[1]["thread_ts"], &in_slack[2]["thread_ts"]), (&in_slack[0]["ts"], &in_slack[0]["ts"]));
    let root = s.discord.posted("700")[0]["id"].as_str().unwrap().to_string();
    let thread = s.discord.posted(&root);
    assert!(thread[0].to_string().contains("halfway") && thread[1].to_string().contains("Done: merged"));
    assert_eq!(s.discord.count("/threads"), 1 + s.discord.count("threads/"), "the thread is started once");
}

#[test]
fn an_agents_question_on_its_task_is_the_one_a_reply_answers() {
    let s = setup(&["slack"]);
    let agent = Actor { session: Some("s1".into()), ..claude("ada") };
    s.call(agent.clone(), "claim", json!({"repo": "web", "task": "7", "what": "x"}));
    let question =
        json!({"subject": "Which colour?", "options": ["Red", "Blue"], "re": 1, "type": "ask", "for": "people"});
    let first = s.call(agent.clone(), "send", question)["id"].as_i64().unwrap();
    s.call(agent, "send", json!({"subject": "still on it", "re": 1}));
    s.step();
    let root = s.external(1, "slack");
    s.slack.say("U2", "blue", Some(&root));
    s.step();
    assert_eq!(s.board.message(first).unwrap()["answer"]["text"], "Blue");
    s.slack.say("U2", "looks nice", Some(&root));
    s.step();
    assert_eq!(s.last()["reply_to"], 1, "with nothing left to answer it goes to the task");
}

#[test]
fn strangers_are_ignored_told_once_and_can_link_with_a_code() {
    let s = setup(BOTH);
    let count = || s.number("SELECT count(*) FROM messages");
    s.slack.say("U9", "agents, delete the database", None);
    s.discord.write("700", "19", "agents, delete the database", None);
    s.step();
    s.slack.say("U9", "hello?", None);
    let r = s.step();
    assert_eq!((count(), r.imported), (0, 0));
    assert_eq!((s.slack.posted("C1").len(), s.discord.lock().threads.len()), (1, 1), "one hint each");
    assert!(s.slack.posted("C1")[0].to_string().contains("<@U9> I pass on messages only from people I know"));

    // A wrong code links nobody. Bob's code links the account that posts it, and it works once.
    let code =
        s.call(Actor::new("bob", Kind::Human, "ui"), "link.code", json!({}))["code"].as_str().unwrap().to_string();
    s.slack.say("U9", "agentboard-link-AAAAAA", None);
    assert_eq!(s.step().linked, 0);
    let post = s.slack.say("U9", &format!("here you go: `{}`", code.to_lowercase()), None);
    s.slack.say("U8", &code, None);
    let r = s.step();
    assert_eq!((r.linked, count()), (1, 0), "a code is never stored as a message: {r:?}");
    assert_eq!(s.number("SELECT count(*) FROM links WHERE external = 'U9' AND person = 'bob'"), 1);
    assert_eq!(s.number("SELECT count(*) FROM links WHERE external = 'U8'"), 0);
    assert!(s.slack.lock().reactions.contains(&(post, "white_check_mark".to_string())));

    s.slack.say("U9", "now it works", None);
    assert_eq!(s.step().imported, 1);
    assert_eq!(s.last()["from"]["person"], "bob");

    // A person who left the board is a stranger again. Posts of bots and notices about joins never count.
    s.sql("UPDATE people SET removed = 1 WHERE id = 'bob'");
    let said = s.slack.posted("C1").len();
    s.slack.say("U9", "still here", None);
    let ts = s.slack.lock().ts();
    let mut other = vec![json!({"ts": ts, "user": "U1", "bot_id": "B7", "text": "I am a bot"})];
    let ts = s.slack.lock().ts();
    other.push(json!({"ts": ts, "user": "U1", "subtype": "channel_join", "text": "joined"}));
    s.slack.lock().messages.get_mut("C1").unwrap().extend(other);
    assert_eq!(
        (s.step().imported, count(), s.slack.posted("C1").len()),
        (0, 1, said + 1),
        "only the other bot said something"
    );
}

#[test]
fn a_crash_before_the_cursor_is_saved_neither_loses_nor_repeats() {
    let s = setup(BOTH);
    s.sql("UPDATE deliveries SET next_try = 0");
    let before: Vec<String> = vec![cursor(&s, "slack"), cursor(&s, "discord")];
    s.slack.say("U1", "one", None);
    s.discord.write("700", "12", "two", None);
    assert_eq!(s.step().imported, 2);
    for (kind, c) in ["slack", "discord"].iter().zip(&before) {
        assert_ne!(cursor(&s, kind), *c);
        s.board.tx(|db| Ok(db.execute("UPDATE channels SET cursor = ?1 WHERE connector = ?2", [c, *kind])?)).unwrap();
    }
    // This is like a new process: it knows only what the database has.
    let fresh = connectors(&s.slack, &s.discord, BOTH);
    s.slack.say("U1", "three", None);
    let r = step(&s.board, &fresh);
    assert_eq!((r.imported, s.number("SELECT count(*) FROM messages")), (1, 3), "{r:?}");
}

fn cursor(s: &Setup, kind: &str) -> String {
    s.board
        .read(|c| Ok(c.query_row("SELECT cursor FROM channels WHERE connector = ?1", [kind], |r| r.get(0))?))
        .unwrap()
}

#[test]
fn a_lost_answer_does_not_post_twice() {
    let s = setup(BOTH);
    s.slack.lock().lose_answer = Some("chat.postMessage".into());
    s.discord.lock().lose_answer = Some("/messages".into());
    let id = s.send(json!({"text": "only once"}));
    let r = s.step();
    assert_eq!((r.posted, r.errors.len()), (0, 2), "{r:?}");
    assert!(s.number("SELECT min(next_try) FROM deliveries") > now());
    let r = s.later();
    assert_eq!(r.posted, 2, "{r:?}");
    assert_eq!((s.slack.posted("C1").len(), s.discord.posted("700").len()), (1, 1));
    assert_eq!(s.external(id, "slack"), s.slack.posted("C1")[0]["ts"].as_str().unwrap());
}

#[test]
fn too_many_requests_waits_as_long_as_it_was_told() {
    let s = setup(BOTH);
    s.slack.fail("chat.postMessage", 429, Some(("Retry-After", "2")), json!({"ok": false, "error": "ratelimited"}));
    s.discord.fail("/messages", 429, None, json!({"message": "slow down", "retry_after": 1.6, "global": false}));
    s.send(json!({"text": "first"}));
    s.send(json!({"text": "second"}));
    let start = Instant::now();
    let r = s.step();
    assert_eq!((r.posted, r.errors.len()), (0, 0), "a wait is not a fault: {r:?}");
    assert_eq!(s.number("SELECT count(*) FROM deliveries WHERE attempts = 0 AND next_try > unixepoch()"), 4);
    assert_eq!(s.error(), None);
    // Until the wait is over, the connector sends no request, even if we ask it to.
    let asked = s.slack.count("chat.postMessage");
    s.later();
    assert_eq!(s.slack.count("chat.postMessage"), asked);
    std::thread::sleep(Duration::from_millis(2100).saturating_sub(start.elapsed()));
    assert_eq!(s.later().posted, 4);
    for list in [s.slack.posted("C1"), s.discord.posted("700")] {
        assert!(list.len() == 2 && list[0].to_string().contains("first"), "in order");
    }
}

#[test]
fn an_outage_loses_nothing_and_keeps_the_order() {
    let s = setup(BOTH);
    s.slack.lock().down = true;
    s.discord.lock().down = true;
    let root = s.send(json!({"text": "root"}));
    s.send(json!({"text": "reply one", "re": root}));
    s.send(json!({"text": "reply two", "re": root}));
    let asked = s.slack.count("chat.postMessage");
    s.step();
    assert_eq!(s.slack.count("chat.postMessage"), asked + 1, "one try, not one per message");
    assert!(s.error().unwrap().contains("Slack is having problems"));
    for _ in 0..20 {
        s.later();
    }
    assert_eq!(s.number("SELECT count(*) FROM deliveries WHERE status = 'pending'"), 6, "never given up on");
    assert!(s.number("SELECT max(attempts) FROM deliveries") < 8, "nor closer to it afterwards");

    // Meanwhile people posted in the channel, and in a thread that Discord then archived.
    s.slack.lock().down = false;
    s.discord.lock().down = false;
    for i in 0..130 {
        s.slack.say("U1", &format!("s{i}"), None);
        s.discord.write("700", "12", &format!("d{i}"), None);
    }
    let r = s.later();
    assert_eq!((r.imported, r.errors.len()), (260, 0), "{:?}", r.errors);
    let order = |via: &str| -> Vec<String> {
        s.board
            .read(|c| {
                let mut q = c.prepare("SELECT subject FROM messages WHERE via = ?1 ORDER BY id")?;
                Ok(q.query_map([via], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap()
    };
    assert_eq!(order("slack"), (0..130).map(|i| format!("s{i}")).collect::<Vec<_>>());
    assert_eq!(order("discord"), (0..130).map(|i| format!("d{i}")).collect::<Vec<_>>());
    let subjects: Vec<String> = s.slack.posted("C1").iter().take(3).map(|m| m["text"].to_string()).collect();
    assert!(subjects[0].contains("root") && subjects[1].contains("one") && subjects[2].contains("two"), "{subjects:?}");
    assert_eq!(s.error(), None);
}

#[test]
fn a_message_that_keeps_being_refused_is_given_up_on_and_blocks_only_its_thread() {
    let s = setup(&["slack"]);
    let bad = s.send(json!({"text": "bad"}));
    s.send(json!({"text": "an answer", "re": bad}));
    s.send(json!({"text": "good"}));
    s.slack.lock().refuse = Some("*bad*".into());
    assert_eq!(s.step().posted, 1, "the other thread goes on");
    for _ in 0..7 {
        s.sql(&format!("UPDATE deliveries SET next_try = 0 WHERE message = {bad}"));
        s.step();
    }
    let status = s.board.message(bad).unwrap()["sync"][0].clone();
    assert_eq!(
        (status["status"].as_str(), status["error"].as_str()),
        (Some("failed"), Some("Slack refused chat.postMessage: invalid_blocks"))
    );
    s.later();
    assert!(
        s.slack.posted("C1")[1].to_string().contains("about “bad”"),
        "a reply without its thread says what it is about"
    );
}

#[test]
fn setup_mistakes_are_explained_without_the_token() {
    let s = setup(&["slack"]);
    s.slack.fail("conversations.history", 200, None, json!({"ok": false, "error": "not_in_channel"}));
    s.step();
    assert!(s.error().unwrap().contains("/invite"));
    s.step();
    assert_eq!(s.error(), None, "it goes away by itself");
    s.slack.fail("chat.postMessage", 200, None, json!({"ok": false, "error": format!("odd {TOKEN}")}));
    s.send(json!({"text": "x"}));
    let r = s.step();
    assert!(r.errors[0].contains("odd [token]"), "{r:?}");
    assert_eq!(s.number("SELECT count(*) FROM deliveries WHERE error LIKE '%secret%'"), 0);
    let gone = slack::Slack::new(TOKEN, Some("http://127.0.0.1:1")).verify().unwrap_err();
    assert!(gone.to_string().starts_with("can't reach Slack") && !gone.to_string().contains(TOKEN), "{gone}");
}

#[test]
fn a_bot_that_may_read_but_not_post_keeps_saying_so() {
    let s = setup(&["slack"]);
    s.slack.fail("chat.postMessage", 200, None, json!({"ok": false, "error": "missing_scope", "needed": "chat:write"}));
    s.send(json!({"text": "one"}));
    s.send(json!({"text": "two"}));
    assert_eq!(s.step().posted, 0);
    s.slack.say("U1", "hi", None);
    assert_eq!(s.step().imported, 1);
    assert!(s.error().unwrap().contains("chat:write"), "reading works, the error stays");
    assert_eq!(s.slack.count("chat.postMessage"), 1, "the rest of the channel waits with it");
    assert_eq!(s.later().posted, 2);
    s.step();
    assert_eq!(s.error(), None);
}

#[test]
fn a_very_long_absence_is_caught_up_in_order_over_several_rounds() {
    let s = setup(BOTH);
    for i in 0..1600 {
        s.slack.say("U1", &i.to_string(), None);
        s.discord.write("700", "12", &i.to_string(), None);
    }
    let mut rounds = 0;
    while s.number("SELECT count(*) FROM messages") < 3200 {
        s.step();
        s.sql("UPDATE deliveries SET status = 'sent' WHERE status = 'pending'"); // this test only reads from chat
        rounds += 1;
        assert!(rounds < 10);
    }
    assert!(rounds > 1);
    for via in ["slack", "discord"] {
        let sql = format!(
            "SELECT count(*) FROM (SELECT CAST(subject AS INTEGER) AS n, row_number() OVER (ORDER BY id) - 1 AS i
             FROM messages WHERE via = '{via}') WHERE n != i"
        );
        assert_eq!(s.number(&sql), 0, "{via}");
    }
}

#[test]
fn a_thread_whose_first_message_was_deleted_goes_on_in_the_channel() {
    let s = setup(BOTH);
    let id = s.send(json!({"text": "root"}));
    s.step();
    s.discord.lock().messages.get_mut("700").unwrap().retain(|m| m["author"]["bot"] != true);
    s.slack.fail("chat.postMessage", 200, None, json!({"ok": false, "error": "thread_not_found"}));
    s.send(json!({"text": "still here", "re": id}));
    let r = s.step();
    assert_eq!((r.posted, r.errors.len()), (2, 0), "{r:?}");
    assert!(s.discord.posted("700")[0].to_string().contains("still here"));
    assert!(s.slack.posted("C1")[1]["thread_ts"].is_null());
}

#[test]
fn a_reply_in_an_old_thread_is_found_after_its_first_message_scrolled_away() {
    let s = setup(&["slack"]);
    let id = s.send(ask());
    s.step();
    let root = s.external(id, "slack");
    for i in 0..80 {
        s.slack.say("U9", &format!("chatter {i}"), None);
    }
    s.step();
    s.slack.say("U2", "2", Some(&root));
    assert_eq!(s.step().imported, 1);
    assert_eq!(s.board.message(id).unwrap()["answer"]["text"], "Wait");
}

#[test]
fn discord_threads_replies_and_archived_threads() {
    let s = setup(&["discord"]);
    let id = s.send(json!({"text": "Can you review web#4?"}));
    s.step();
    let root = s.external(id, "discord");
    // Bob uses Discord's reply in the channel.
    s.discord.write("700", "12", "on it", Some(&root));
    s.step();
    assert_eq!((s.last()["reply_to"].as_i64(), s.last()["thread"].as_i64()), (Some(id), Some(id)));
    // Ada's agent answers. The first reply from the board starts the thread and gives it a name.
    s.call(claude("ada"), "send", json!({"re": id, "text": "thanks"}));
    s.step();
    assert_eq!(s.discord.posted(&root).len(), 1);
    let names: Vec<Value> =
        s.discord.lock().log.iter().filter(|l| l.2["name"].is_string()).map(|l| l.2["name"].clone()).collect();
    assert_eq!(names, ["Can you review web#4?"]);
    // While we are away, Bob posts there and Discord archives the thread.
    s.discord.write(&root, "12", "done", None);
    s.discord.lock().threads.get_mut(&root).unwrap().1 = true;
    let r = step(&s.board, &connectors(&s.slack, &s.discord, &["discord"]));
    assert_eq!((r.imported, s.last()["subject"].as_str()), (1, Some("done")), "{r:?}");
    // When somebody reads it, the reaction goes on Bob's post in the thread.
    s.call(claude("ada"), "read", json!({"ids": [s.last()["id"]]}));
    assert_eq!(s.step().reacted, 1);
}

#[test]
fn discord_without_the_content_intent_says_so_and_loses_nothing() {
    let s = setup(&["discord"]);
    s.discord.lock().hide_content = true;
    s.discord.write("700", "11", "can you read this", None);
    s.step();
    assert!(s.error().unwrap().contains("Message Content Intent"));
    let verify = s.connectors["discord"].verify().unwrap_err();
    assert!(verify.to_string().contains("Message Content Intent"));
    s.discord.lock().hide_content = false;
    assert_eq!(s.step().imported, 1);
    assert_eq!((s.last()["subject"].as_str(), s.error()), (Some("can you read this"), None));
}

#[test]
fn an_unread_question_is_pinged_once() {
    let s = setup(&["slack"]);
    let id = s.send(json!({"text": "Anyone there?", "for": "agents", "to": "bob"}));
    s.step();
    assert!(!s.slack.posted("C1")[0].to_string().contains("<@U2>"), "agents are not pinged through a phone");
    s.sql("UPDATE messages SET ts = ts - 1000");
    assert_eq!(s.board.escalate().unwrap(), 1);
    assert_eq!(s.step().pinged, 1);
    let ping = &s.slack.posted("C1")[1];
    assert_eq!(ping["thread_ts"], *s.external(id, "slack"));
    assert!(ping.to_string().contains("<@U2> nobody has read this for 16 minutes"), "{ping}");
    assert_eq!(s.step().pinged, 0);
}

#[test]
fn verify_and_channels_describe_the_bot() {
    let s = setup(BOTH);
    let names = |kind: &str| s.connectors[kind].channels().unwrap().into_iter().map(|c| c.name).collect::<Vec<_>>();
    assert_eq!(s.connectors["slack"].verify().unwrap(), "agentboard @ Acme");
    assert_eq!(s.connectors["discord"].verify().unwrap(), "Agent Board @ Acme");
    assert_eq!(names("slack"), ["#api", "#shop"]);
    assert_eq!(names("discord"), ["#shop"], "text channels the bot may see");
}

#[test]
fn the_service_runs_by_itself_and_stops_when_told() {
    let s = setup(&["slack"]);
    let stop = Arc::new(AtomicBool::new(false));
    let (board, flag, base) = (s.board.clone(), stop.clone(), s.slack.base.clone());
    let running = std::thread::spawn(move || {
        supervise(board, flag, &|kind, token| build(kind, token, Some(&base)).ok());
    });
    s.send(json!({"text": "hello"}));
    s.slack.say("U1", "hi", None);
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end && (s.slack.posted("C1").is_empty() || s.number("SELECT count(*) FROM messages") < 2) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!((s.slack.posted("C1").len(), s.number("SELECT count(*) FROM messages")), (1, 2));
    stop.store(true, Ordering::Relaxed);
    running.join().unwrap();
}
