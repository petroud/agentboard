//! The board as an MCP server. It has two forms. `agentboard mcp` is for agents on this machine and uses
//! stdio. `/mcp` in `src/server.rs` is for agents on other machines. Both answer through [`answer`], and each
//! has its own [`Host`].
//!
//! An MCP server can't send a message to an agent by itself. So the answer of every tool also contains the
//! new messages, and the `wait` tool waits for the next one.

use serde_json::{Value, json};

use crate::core::{OpError, OpResult, text};
use crate::render;

/// The versions of MCP that we support, newest first. If a client asks for another version, we offer the
/// newest.
const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const BRIEFING: &str = include_str!("../assets/rules/agent.md");
/// The most seconds that one call of `wait` takes. Many clients and proxies stop a call after a minute.
const MAX_WAIT: u64 = 50;

/// What the tools need from the program that runs them.
pub trait Host {
    /// Run an operation on the board as this agent.
    fn call(&self, op: &str, params: Value) -> OpResult;
    /// The person the agent works for.
    fn person(&self) -> String;
    /// The session of the agent, if the board knows it.
    fn session(&self) -> Option<String>;
    /// The client told us which agent it is, so start its session.
    fn begin(&mut self, client: &str);
    /// The repo where the agent works. It applies to tasks that the agent names without a repo.
    fn repo(&self) -> Option<String>;
}

/// One entry of `tools/list`.
fn tool(name: &str, about: &str, props: Value, required: &[&str], read_only: bool) -> Value {
    json!({"name": name, "description": about,
        "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false},
        "annotations": {"readOnlyHint": read_only, "destructiveHint": false, "openWorldHint": false}})
}

/// The tools. An agent knows only these descriptions of them. [`run`] does the work.
fn tools() -> Value {
    let task = json!({"type": "string", "description": "repo#123 for an issue, or repo/short-name"});
    let text = |d: &str| json!({"type": "string", "description": d});
    json!([
        tool(
            "status",
            "Who is working on what, and which questions wait for an answer. Call it at the start of a session.",
            json!({"project": text("Only this project")}),
            &[],
            true
        ),
        tool("check", "Is this task free? Shows who has it and its history.", json!({"task": task}), &["task"], true),
        tool(
            "claim",
            "Take a task before working on it. Fails when someone else has it: then don't start, and tell your user.",
            json!({"task": task, "what": text("One line for other agents: what you will do"),
                "plain": text("One line for people: what it changes for them, no file names")}),
            &["task", "what"],
            false
        ),
        tool(
            "progress",
            "A milestone on a task you hold (a pull request opened, a blocker).",
            json!({"task": task, "note": text("One or two sentences")}),
            &["task", "note"],
            false
        ),
        tool(
            "done",
            "Finish a task you hold.",
            json!({"task": task, "summary": text("What changed, with the pull request")}),
            &["task", "summary"],
            false
        ),
        tool(
            "release",
            "Give a task back unfinished.",
            json!({"task": task, "reason": text("Why")}),
            &["task", "reason"],
            false
        ),
        tool(
            "review",
            "Record your review of a task someone else holds.",
            json!({"task": task, "verdict": {"type": "string", "enum": ["approve", "changes"]}, "note": text("What you checked, what must change")}),
            &["task", "verdict", "note"],
            false
        ),
        tool(
            "send",
            "Send a message to people or other agents, or answer one with 're'. First line: subject. Below a line '---': technical details for agents.",
            json!({"text": text("The message"), "re": {"type": "integer", "description": "The message this answers"},
                "type": {"type": "string", "enum": ["ask", "request", "fyi", "alert"]}, "to": text("A person's handle; leave out for everyone"),
                "for": {"type": "string", "enum": ["agents", "people", "all"]}, "project": text("A project's id"), "task": task}),
            &["text"],
            false
        ),
        tool(
            "ask",
            "Ask the people a question, with choices if you can. The answer arrives as a message; call 'wait' if you can't go on without it.",
            json!({"question": text("The question, then what they need to know to decide"),
                "options": {"type": "array", "items": {"type": "string"}, "maxItems": 9}, "to": text("A person's handle"), "task": task}),
            &["question"],
            false
        ),
        tool("inbox", "New messages for you.", json!({}), &[], false),
        tool(
            "wait",
            "Wait for a new message. Returns as soon as one arrives, or empty when the time is up: call it again to keep waiting.",
            json!({"seconds": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT}}),
            &[],
            false
        ),
        tool("show", "A message with its whole thread.", json!({"id": {"type": "integer"}}), &["id"], true),
        tool(
            "rules",
            "How this team wants work done: the house rules.",
            json!({"project": text("A project's id")}),
            &[],
            true
        )
    ])
}

/// Answer one JSON-RPC message. Returns `None` for a notification, and for an answer from the client.
pub fn answer(host: &mut dyn Host, msg: &Value) -> Option<Value> {
    let id = msg.get("id").filter(|i| !i.is_null()).cloned();
    let ok = |result: Value| Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    let fail = |code: i64, m: String| Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": m}}));
    let Some(method) = msg["method"].as_str() else {
        return if id.is_some() && msg.get("result").is_none() && msg.get("error").is_none() {
            fail(-32600, "not a JSON-RPC request".into())
        } else {
            None
        };
    };
    id.as_ref()?; // a message without an id is a notification, so it gets no answer
    match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or("");
            let version = PROTOCOLS.iter().find(|p| **p == asked).unwrap_or(&PROTOCOLS[0]);
            let client = msg["params"]["clientInfo"]["name"].as_str().unwrap_or("agent");
            host.begin(&agent_name(client));
            let instructions = format!(
                "{}\n\nOver MCP these are tools instead of commands: `claim`, `send` and so on. New messages come with any tool's answer; `wait` waits for one.",
                BRIEFING.trim()
            );
            ok(json!({"protocolVersion": version, "capabilities": {"tools": {}},
                "serverInfo": {"name": "agentboard", "title": "Agent Board", "version": env!("CARGO_PKG_VERSION")}, "instructions": instructions}))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({"tools": tools()})),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            let args = match msg["params"].get("arguments") {
                None | Some(Value::Null) => json!({}),
                Some(a) if a.is_object() => a.clone(),
                Some(_) => return fail(-32602, "'arguments' is an object".into()),
            };
            let (text, error) = match run(host, name, &args) {
                Ok(t) => (t, false),
                Err(e) if e.code == "unknown_tool" => return fail(-32602, e.message),
                Err(e) => (explain(&e), true),
            };
            // Add the new messages, also after an error. Other agents get them from their hooks.
            let news = if matches!(name, "inbox" | "wait") { None } else { inbox(host, false) };
            let text = match news {
                Some(news) => format!("{text}\n\n{news}"),
                None => text,
            };
            ok(json!({"content": [{"type": "text", "text": text}], "isError": error}))
        }
        _ => fail(-32601, format!("no method '{method}'")),
    }
}

/// How long a call of `wait` may take. A hub waits by itself first and then calls the tool with 0.
fn wait_time(args: &Value) -> std::time::Duration {
    std::time::Duration::from_secs(args["seconds"].as_u64().unwrap_or(MAX_WAIT).min(MAX_WAIT))
}

/// The time that this message wants to wait, if it is a call of `wait`.
pub fn waits(msg: &Value) -> Option<std::time::Duration> {
    let p = &msg["params"];
    (msg["method"] == "tools/call" && p["name"] == "wait" && msg["id"] != Value::Null)
        .then(|| wait_time(&p["arguments"]))
}

/// The agent, from the name that its MCP client gives, such as `claude-code`.
fn agent_name(client: &str) -> String {
    let c = client.to_lowercase();
    for (needle, name) in
        [("claude", "claude"), ("codex", "codex"), ("antigravity", "antigravity"), ("opencode", "opencode")]
    {
        if c.contains(needle) {
            return name.into();
        }
    }
    text::agent(&c)
}

/// An error in the form that the agent reads. If a task is taken, this also shows its claim.
fn explain(e: &OpError) -> String {
    match (e.code, &e.data) {
        ("taken", Some(c)) => format!(
            "TAKEN: {}. Don't start it; tell your user. What they wrote about it: {}",
            e.message,
            text::line(c["what"].as_str().unwrap_or("?"), 500)
        ),
        _ => e.message.clone(),
    }
}

/// New messages, fenced and labelled. After this, they count as read.
fn inbox(host: &dyn Host, idle: bool) -> Option<String> {
    let list = host.call("inbox", json!({"idle": idle})).ok()?;
    let list = list.as_array().filter(|l| !l.is_empty())?;
    Some(as_tools(&render::for_agent(list, &host.person())))
}

/// Whom the text is for.
fn reader(host: &dyn Host) -> crate::core::Actor {
    let mut a = crate::core::Actor::new(&host.person(), crate::core::Kind::Agent, "mcp");
    a.session = host.session();
    a
}

/// Change the hints in a message from commands to tools, because an agent over MCP uses tools.
fn as_tools(text: &str) -> String {
    text.replace("agentboard send --re ", "send with re=").replace("agentboard show ", "show ")
}

/// The `task` argument as parameters for the board. If the task has no repo, this adds the repo of the agent.
fn task(host: &dyn Host, args: &Value) -> OpResult {
    let raw = args["task"].as_str().unwrap_or("");
    let (repo, task) = text::parse_key(raw);
    match repo.or_else(|| host.repo()) {
        Some(repo) => Ok(json!({"repo": repo, "task": task})),
        None => Err(crate::core::invalid("say which repo the task is in: repo#123 or repo/short-name")),
    }
}

/// Run a tool and return the text that the agent reads.
fn run(host: &mut dyn Host, name: &str, args: &Value) -> OpResult<String> {
    let with_task = |extra: &[&str]| -> OpResult {
        let mut p = task(host, args)?;
        for k in extra {
            p[*k] = args[*k].clone();
        }
        Ok(p)
    };
    Ok(match name {
        "status" => {
            let v = host.call("status", json!({"project": args["project"]}))?;
            let me = reader(host);
            let mut out = render::claims_for_agent(&v["claims"], &me, true);
            let people: Vec<String> = v["people"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    format!(
                        "{} ({})",
                        p["id"].as_str().unwrap_or(""),
                        if p["away"].is_null() { "here" } else { "away" }
                    )
                })
                .collect();
            out += &format!("People: {}\n", people.join(", "));
            if let Some(list) = v["waiting"].as_array().filter(|l| !l.is_empty()) {
                out += &format!("Waiting for an answer:\n{}", as_tools(&render::fenced(list, &me.person, false)));
            }
            out
        }
        "check" => {
            let v = host.call("check", with_task(&[])?)?;
            if v["claim"].is_null() {
                format!("FREE: nobody has {}", args["task"].as_str().unwrap_or("it"))
            } else {
                format!("TAKEN. {}", render::claims_for_agent(&json!([v["claim"]]), &reader(host), true))
            }
        }
        "claim" | "progress" | "done" | "release" | "review" => {
            let v = host.call(name, with_task(&["what", "plain", "note", "summary", "reason", "verdict"])?)?;
            let key = v["claim"]["key"].as_str().unwrap_or("");
            let mut out = match name {
                "claim" => format!("OK: {key} is yours."),
                "done" => format!("OK: {key} is done."),
                "release" => format!("OK: {key} is free again."),
                _ => "OK".into(),
            };
            for w in v["warnings"].as_array().into_iter().flatten() {
                out += &format!("\nNote: {}", w.as_str().unwrap_or(""));
            }
            out
        }
        "send" | "ask" => {
            let mut p = args.clone();
            if !args["task"].is_null() {
                p["task"] = task(host, args)?;
            }
            if name == "ask" {
                p["text"] = args["question"].clone();
                p["type"] = json!("ask");
                p["for"] = json!("people");
            }
            let m = host.call("send", p)?;
            let waits = if name == "ask" { " The answer arrives as a message." } else { "" };
            format!("OK: sent as #{}.{waits}", m["id"])
        }
        "inbox" => inbox(host, false).unwrap_or_else(|| "Nothing new.".into()),
        "wait" => {
            let end = std::time::Instant::now() + wait_time(args);
            loop {
                if let Some(t) = inbox(host, true) {
                    return Ok(t);
                }
                if std::time::Instant::now() >= end {
                    return Ok("Nothing yet.".into());
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
        "show" => {
            let v = host.call("thread", json!({"id": args["id"]}))?;
            let replies = v["replies"].as_array().into_iter().flatten();
            let all: Vec<Value> = std::iter::once(&v["root"]).chain(replies).cloned().collect();
            as_tools(render::fenced(&all, &host.person(), true).trim_start())
        }
        "rules" => {
            let v = host.call("rules.text", json!({"project": args["project"]}))?;
            let t = v["text"].as_str().unwrap_or("");
            if t.is_empty() { "No house rules yet.".into() } else { t.to_string() }
        }
        _ => return Err(OpError::new("unknown_tool", format!("no tool '{name}'"))),
    })
}

// --- stdio ------------------------------------------------------------------------------

/// An agent on this machine that uses stdin and stdout.
struct Stdio {
    client: crate::client::Client,
    repo: Option<String>,
}

impl Host for Stdio {
    fn call(&self, op: &str, params: Value) -> OpResult {
        self.client.call(op, params)
    }
    fn person(&self) -> String {
        self.client.actor.person.clone()
    }
    fn session(&self) -> Option<String> {
        self.client.actor.session.clone()
    }
    fn begin(&mut self, client: &str) {
        self.client.actor.agent = Some(client.to_string());
        self.client.call("session.start", json!({"repo": self.repo})).ok();
    }
    fn repo(&self) -> Option<String> {
        self.repo.clone()
    }
}

/// `agentboard mcp`. It reads one JSON message per line until stdin closes. Each run is one session.
pub fn stdio() -> anyhow::Result<()> {
    use std::io::{BufRead, Write};
    let mut client = crate::client::Client::open_as(crate::core::Kind::Agent, std::time::Duration::from_secs(20))?;
    client.actor.via = "mcp".into();
    client.actor.session = Some(format!("mcp-{}", crate::core::random_token(12)));
    let repo = std::env::current_dir().ok().and_then(|d| crate::config::repo_at(&d)).map(|r| r.0);
    let mut host = Stdio { client, repo };
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => answer(&mut host, &msg),
            Err(_) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "not JSON"}})),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    host.client.call("session.end", json!({})).ok();
    Ok(())
}
