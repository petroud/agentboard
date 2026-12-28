//! The `agentboard` command. It reads the arguments, calls the board through [`Client`] and prints the
//! answer.
//!
//! Most commands run one operation of docs/api.md. A person gets text that is easy to read. An agent gets the
//! text of other people fenced and labelled, as from its hooks. `--json` prints the answer without a change.

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

use crate::client::{self, Client};
use crate::config::{self, Config, DEFAULT_PORT, Hub};
use crate::core::{Kind, OpError, text};
use crate::render::{self, Paint};
use crate::{agents, demo, mcp, server};

// The `///` comments on the types that clap reads, down to `Channel`, are the text of `--help`. Write them
// for the people who use the command. Notes for the people who read the code start with `//`.

/// One board for coding agents and the people they work with: claim tasks, talk, and stay in
/// sync.
///
/// TASK is an issue (web#123), a short name (web/fix-login), or either without the repo when
/// you are inside it (fix-login, "#123" with quotes: a shell drops a bare #).
#[derive(Parser)]
#[command(name = "agentboard", version, max_term_width = 100, propagate_version = true)]
struct Cli {
    /// Print JSON instead of text
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Who is working on what (also: plain `agentboard`)
    Status {
        #[arg(long, short)]
        project: Option<String>,
        /// Every project, not only this repo's
        #[arg(long)]
        all: bool,
    },
    /// Is this task free? Exits with 2 when it is taken
    Check { task: String },
    /// Take a task before starting. Exits with 2 when someone else has it
    Claim {
        task: String,
        /// What you will do, for other agents
        what: String,
        /// The same for people: what it changes for them
        #[arg(long)]
        plain: Option<String>,
        /// Take it from whoever has it
        #[arg(long)]
        takeover: bool,
    },
    /// Note a milestone on a task you hold
    Progress { task: String, note: String },
    /// Finish a task you hold
    Done { task: String, summary: Option<String> },
    /// Give a task back unfinished
    Release {
        task: String,
        reason: Option<String>,
        /// Release someone else's (people only)
        #[arg(long)]
        force: bool,
    },
    /// Review a task someone else holds
    Review {
        task: String,
        note: Option<String>,
        #[arg(long, conflicts_with = "changes", required_unless_present = "changes")]
        approve: bool,
        /// It needs changes first
        #[arg(long)]
        changes: bool,
    },
    /// Approve a task as a person
    Approve {
        task: String,
        note: Option<String>,
        /// Say no instead
        #[arg(long)]
        reject: bool,
    },
    /// Send a message to people and agents, or answer one with --re
    Send(Send),
    /// Ask the people something, with choices if you can
    Ask {
        question: String,
        /// Choices, separated by commas
        #[arg(long, value_delimiter = ',')]
        options: Vec<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        task: Option<String>,
        /// Wait this long for the answer and print it: 90s, 10m, 2h. Exits with 4 if none came
        #[arg(long, value_parser = duration)]
        wait: Option<Duration>,
    },
    /// New messages for you
    Inbox {
        /// Leave them unread
        #[arg(long)]
        peek: bool,
    },
    /// A message with its whole thread
    Show { id: i64 },
    /// Wait for the next message and print it
    Watch {
        #[arg(long, value_parser = duration)]
        max: Option<Duration>,
    },
    /// What happened lately
    Log {
        #[arg(default_value_t = 30)]
        n: i64,
    },
    /// Say you are away (`agentboard away off` when you are back)
    Away { note: Option<String> },

    /// Projects: groups of repos that belong together
    #[command(subcommand)]
    Project(Project),
    /// Put a repo in a project
    #[command(subcommand)]
    Repo(Repo),
    /// House rules: how this team works together
    #[command(subcommand)]
    Rule(Rule),
    /// Invite a person to this board
    Invite {
        /// Who it is for, as a note to yourself
        note: Option<String>,
        #[arg(long)]
        owner: bool,
        #[arg(long, default_value_t = 7)]
        days: i64,
        #[arg(long, default_value_t = 1)]
        uses: i64,
    },
    /// Join a board with an invite, or with your key on another computer
    Join {
        /// The hub's address, or the whole invite link
        url: String,
        /// The invite's code, or a key you already have (asked for when left out)
        code: Option<String>,
        /// Your handle on the board (default: your login name)
        #[arg(long)]
        handle: Option<String>,
        #[arg(long)]
        name: Option<String>,
    },
    /// Go back to the board on this machine
    Leave,
    /// Keys for agents and browsers
    #[command(subcommand)]
    Key(Key),
    /// People on the board
    People,

    /// Connect Slack or Discord with a bot token
    Connect { kind: Chat },
    /// Disconnect Slack or Discord and forget its token
    Disconnect { kind: Chat },
    /// Chat channels mirrored with the board
    #[command(subcommand)]
    Channel(Channel),
    /// Link your Slack or Discord account: prints a code to post in a mirrored channel
    Link,

    /// Set up the coding agents on this machine
    Setup {
        /// claude, codex, antigravity, opencode (default: those found here)
        agents: Vec<String>,
        /// Remove what setup added
        #[arg(long)]
        undo: bool,
        /// Show what would change
        #[arg(long)]
        dry_run: bool,
    },
    /// Start the web UI, live updates, chat sync and the MCP endpoint
    Up {
        #[arg(long, default_value = "127.0.0.1", env = "AGENTBOARD_HOST")]
        host: String,
        #[arg(long, default_value_t = DEFAULT_PORT, env = "AGENTBOARD_PORT")]
        port: u16,
        /// The address people will use, e.g. https://agentboard.example.com: makes this board a hub
        #[arg(long, env = "AGENTBOARD_URL")]
        url: Option<String>,
        /// The board's name, shown to people who join
        #[arg(long, env = "AGENTBOARD_NAME")]
        name: Option<String>,
        /// Keep running in the background
        #[arg(long, short)]
        detach: bool,
    },
    /// Stop a board started with `up --detach`
    Down,
    /// Open the web UI
    Open {
        /// Print the link instead
        #[arg(long)]
        print: bool,
    },
    /// Check the installation and say what to fix
    Doctor,
    /// Try Agent Board with a made-up team, in a temporary folder
    Demo {
        #[arg(long, default_value_t = DEFAULT_PORT + 1)]
        port: u16,
        #[arg(long)]
        no_open: bool,
    },

    /// The board as an MCP server on stdin/stdout
    Mcp,
    #[command(hide = true)]
    Hook { agent: String, mode: Option<String> },
    #[command(hide = true)]
    Healthz {
        #[arg(long, default_value_t = DEFAULT_PORT, env = "AGENTBOARD_PORT")]
        port: u16,
    },
}

#[derive(Args)]
struct Send {
    /// First line: what it is about. Below a line `---`: details for agents. `-` reads stdin
    text: String,
    /// A person's handle (default: everyone in the project)
    #[arg(long)]
    to: Option<String>,
    /// Answer message #N
    #[arg(long, value_name = "N")]
    re: Option<i64>,
    /// You need an answer
    #[arg(long, group = "kind")]
    ask: bool,
    /// You need them to do something
    #[arg(long, group = "kind")]
    request: bool,
    /// No answer needed
    #[arg(long, group = "kind")]
    fyi: bool,
    /// Urgent: reaches every session at once
    #[arg(long, group = "kind")]
    alert: bool,
    /// Who it is written for
    #[arg(long = "for", value_enum)]
    audience: Option<Audience>,
    #[arg(long, short)]
    project: Option<String>,
    /// The task it is about: whoever holds it gets the message
    #[arg(long)]
    task: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Audience {
    Agents,
    People,
    All,
}
#[derive(Clone, Copy, ValueEnum)]
enum Chat {
    Slack,
    Discord,
}
impl Chat {
    fn id(self) -> &'static str {
        match self {
            Chat::Slack => "slack",
            Chat::Discord => "discord",
        }
    }
}

#[derive(Subcommand)]
enum Project {
    List,
    /// Create or change a project
    Add {
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        about: Option<String>,
        /// The GitHub account that owns its repos, to link issues
        #[arg(long)]
        github: Option<String>,
        /// Repos to put in it (default: the one you are in)
        #[arg(long)]
        repo: Vec<String>,
    },
    /// Remove a project; its history stays
    Rm {
        id: String,
    },
}
#[derive(Subcommand)]
enum Repo {
    Add {
        /// Default: the repo you are in
        name: Option<String>,
        #[arg(long, short)]
        project: String,
        #[arg(long)]
        url: Option<String>,
    },
    Rm {
        name: String,
    },
}
#[derive(Subcommand)]
enum Rule {
    List {
        #[arg(long, short)]
        project: Option<String>,
    },
    /// Add a rule: something agents should know, or something the board checks
    #[command(
        after_help = "Examples:\n  agentboard rule add \"Write tests first\"\n  agentboard rule add \"Someone else reviews first\" --on done --require review\n  agentboard rule add \"Three tasks at most\" --on claim --require max-claims=3 --level warn"
    )]
    Add {
        title: String,
        /// Longer guidance for agents
        #[arg(long, default_value = "")]
        body: String,
        /// always, claim, progress, done, release, takeover
        #[arg(long, default_value = "always")]
        on: String,
        /// summary, link, review, approval, max-claims=N
        #[arg(long)]
        require: Option<String>,
        /// block, warn, guide
        #[arg(long)]
        level: Option<String>,
        #[arg(long, short)]
        project: Option<String>,
    },
    On {
        id: i64,
    },
    Off {
        id: i64,
    },
    Rm {
        id: i64,
    },
    /// Start from a ready-made set: solo, pair, team
    Preset {
        id: Option<String>,
        #[arg(long, short)]
        project: Option<String>,
    },
}
#[derive(Subcommand)]
enum Key {
    List,
    /// Make a key for an agent that runs elsewhere (or, with --human, for a browser)
    New {
        label: Option<String>,
        #[arg(long)]
        human: bool,
        #[arg(long, default_value_t = 365)]
        days: i64,
    },
    Revoke {
        id: i64,
    },
}
#[derive(Subcommand)]
enum Channel {
    List,
    /// Mirror a channel the bot is in, e.g. `agentboard channel add slack "#shop" --project shop`
    Add {
        kind: Chat,
        channel: String,
        /// Default: every project without a channel of its own
        #[arg(long, short)]
        project: Option<String>,
    },
    Test {
        id: i64,
    },
    Rm {
        id: i64,
    },
}

fn duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (n, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: u64 = n.parse().map_err(|_| "a time like 90s, 10m or 2h")?;
    let secs = match unit {
        "s" | "" => n,
        "m" => n.saturating_mul(60),
        "h" => n.saturating_mul(3600),
        _ => return Err("a time like 90s, 10m or 2h".into()),
    };
    Ok(Duration::from_secs(secs.min(7 * 86400)))
}

/// Run the command and return the exit code. 0 means that it worked. 2 means that somebody else has the task.
/// 3 means that a house rule blocks it. 4 means that a wait ended without a message. 1 is any other error.
/// Scripts and agents rely on these codes.
pub fn main() -> i32 {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(code) => code,
        Err(e) => {
            let op = e.downcast_ref::<OpError>();
            if cli.json {
                let v =
                    op.map(|o| o.to_json()).unwrap_or_else(|| json!({"code": "error", "message": format!("{e:#}")}));
                println!("{}", json!({"error": v}));
            } else {
                eprintln!("agentboard: {e:#}");
                if let Some(OpError { code: "taken", data: Some(c), .. }) = op {
                    match Client::open() {
                        Ok(me) => eprint!("{}", claims(&me, &Paint::new(), &json!([c]))),
                        Err(_) => eprint!("{}", render::claim(&Paint::new(), c)),
                    }
                    eprintln!("  Don't start it. Ask them (agentboard send --task …) or pick something else.");
                }
            }
            match op.map(|o| o.code) {
                Some("taken") => 2,
                Some("blocked") => 3,
                _ => 1,
            }
        }
    }
}

/// The parameters for a task such as `web#12`, `#12` or `fix-login`. If the task has no repo, this uses the
/// repo of the current folder.
fn task(s: &str) -> Result<Value> {
    let (repo, task) = text::parse_key(s);
    let repo = match repo {
        Some(r) => r,
        None => config::repo_at(&std::env::current_dir()?)
            .map(|r| r.0)
            .context("you are not in a git repo, so say which one: repo#123 or repo/short-name")?,
    };
    Ok(json!({"repo": repo, "task": task}))
}
/// Add `more` to `v`. This skips what is null in `more`, so we don't send an option that the person did not
/// give.
fn with(mut v: Value, more: Value) -> Value {
    for (k, x) in more.as_object().into_iter().flatten() {
        if !x.is_null() {
            v[k] = x.clone();
        }
    }
    v
}

/// The project of the current folder, if its repo is in one.
fn here(c: &Client) -> Result<Option<String>> {
    let Some((repo, _)) = config::repo_at(&std::env::current_dir()?) else { return Ok(None) };
    Ok(crate::hook::project_of(&c.call("projects", json!({}))?, &repo))
}

fn run(cli: &Cli) -> Result<i32> {
    let p = Paint::new();
    let Some(cmd) = &cli.cmd else {
        return status(cli, &p, None, false);
    };
    // Skip this for hooks. They must be quick, and the program that they run is that copy itself.
    if !matches!(cmd, Cmd::Hook { .. }) {
        refresh_copy();
    }
    // Print an answer. With `--json` this is the JSON, and otherwise the text that the closure makes from it.
    let show = |v: &Value, f: &dyn Fn(&Value) -> String| {
        if cli.json { println!("{v:#}") } else { print!("{}", f(v)) }
    };
    // Run an operation on a claim. Then print that it worked and the warnings of the house rules.
    let act = |op: &str, params: Value, say: &str| -> Result<i32> {
        let v = Client::open()?.call(op, params)?;
        show(&v, &|v| {
            let key = v["claim"]["key"].as_str().unwrap_or("");
            let mut out = format!("{} {}\n", p.green("OK"), say.replace("{key}", key));
            for w in v["warnings"].as_array().into_iter().flatten() {
                out += &format!("{} {}\n", p.yellow("note:"), w.as_str().unwrap_or(""));
            }
            out
        });
        Ok(0)
    };
    match cmd {
        Cmd::Status { project, all } => return status(cli, &p, project.clone(), *all),
        Cmd::Check { task: t } => {
            let c = Client::open()?;
            let v = c.call("check", task(t)?)?;
            let taken = !v["claim"].is_null();
            show(&v, &|v| {
                let mut out = if taken {
                    format!("{}\n{}", p.yellow("TAKEN"), claims(&c, &p, &json!([v["claim"]])))
                } else {
                    format!("{} nobody has it\n", p.green("FREE"))
                };
                for e in v["history"].as_array().into_iter().flatten() {
                    out += &event_line(&p, e);
                }
                out
            });
            return Ok(if taken { 2 } else { 0 });
        }
        Cmd::Claim { task: t, what, plain, takeover } => {
            let params = with(task(t)?, json!({"what": what, "plain": plain, "takeover": takeover}));
            return act("claim", params, "{key} is yours");
        }
        Cmd::Progress { task: t, note } => {
            return act("progress", with(task(t)?, json!({"note": note})), "noted on {key}");
        }
        Cmd::Done { task: t, summary } => {
            return act("done", with(task(t)?, json!({"summary": summary})), "{key} is done");
        }
        Cmd::Release { task: t, reason, force } => {
            return act("release", with(task(t)?, json!({"reason": reason, "force": force})), "{key} is free again");
        }
        Cmd::Review { task: t, note, approve, .. } => {
            let verdict = if *approve { "approve" } else { "changes" };
            return act(
                "review",
                with(task(t)?, json!({"verdict": verdict, "note": note})),
                "your review of {key} is in",
            );
        }
        Cmd::Approve { task: t, note, reject } => {
            let verdict = if *reject { "reject" } else { "approve" };
            return act("approve", with(task(t)?, json!({"verdict": verdict, "note": note})), "recorded on {key}");
        }
        Cmd::Send(s) => {
            let kind = match (s.ask, s.request, s.fyi, s.alert) {
                (true, ..) => Some("ask"),
                (_, true, ..) => Some("request"),
                (_, _, true, _) => Some("fyi"),
                (.., true) => Some("alert"),
                _ => None,
            };
            let audience = s.audience.map(|a| match a {
                Audience::Agents => "agents",
                Audience::People => "people",
                Audience::All => "all",
            });
            let body = if s.text == "-" { stdin()? } else { s.text.clone() };
            let c = Client::open()?;
            let project = match (&s.project, s.re) {
                (Some(p), _) => Some(p.clone()),
                (None, None) => here(&c)?,
                _ => None,
            };
            let mut params = with(
                json!({"text": body}),
                json!({"type": kind, "to": s.to, "re": s.re, "for": audience, "project": project}),
            );
            if let Some(t) = &s.task {
                params["task"] = task(t)?;
            }
            let v = c.call("send", params)?;
            show(&v, &|v| format!("{} sent as #{}\n", p.green("OK"), v["id"]));
        }
        Cmd::Ask { question, options, to, task: t, wait } => {
            let c = Client::open()?;
            let project = here(&c)?;
            let body = if question == "-" { stdin()? } else { question.clone() };
            let mut params = with(
                json!({"text": body, "type": "ask", "for": "people", "options": options}),
                json!({"to": to, "project": project}),
            );
            if let Some(t) = t {
                params["task"] = task(t)?;
            }
            let v = c.call("send", params)?;
            let Some(max) = wait else {
                show(&v, &|v| format!("{} asked as #{}. The answer arrives as a message.\n", p.green("OK"), v["id"]));
                return Ok(0);
            };
            eprintln!("asked as #{}, waiting for the answer…", v["id"]);
            let started = Instant::now();
            while started.elapsed() < *max {
                std::thread::sleep(Duration::from_secs(2).min(max.saturating_sub(started.elapsed())));
                // If the hub does not answer now, try again. The question is still on the board.
                let Ok(now) = c.call("thread", json!({"id": v["id"]})) else { continue };
                let answer = &now["root"]["answer"];
                if !answer.is_null() {
                    c.call("read", json!({"ids": [answer["message"]]})).ok();
                    let part = |k: &str| text::line(answer[k].as_str().unwrap_or(""), 500);
                    show(answer, &|_| format!("@{}: {}\n", part("person"), part("text")));
                    return Ok(0);
                }
            }
            eprintln!("agentboard: no answer yet; it will arrive as a message");
            return Ok(4);
        }
        Cmd::Inbox { peek } => {
            let c = Client::open()?;
            let v = c.call("inbox", json!({"peek": peek}))?;
            show(&v, &|v| messages(&c, &p, v, "Nothing new.\n"));
        }
        Cmd::Show { id } => {
            let c = Client::open()?;
            let v = c.call("thread", json!({"id": id}))?;
            show(&v, &|v| {
                let replies = v["replies"].as_array().into_iter().flatten();
                let all: Vec<Value> = std::iter::once(&v["root"]).chain(replies).cloned().collect();
                match agent(&c) {
                    Some(me) => render::fenced(&all, me, true).trim_start().to_string(),
                    None => all.iter().map(|m| render::message(&p, m, true)).collect::<Vec<_>>().join("\n"),
                }
            });
        }
        Cmd::Watch { max } => {
            let c = Client::open()?;
            let started = Instant::now();
            let every = Duration::from_secs(if c.local().is_some() { 1 } else { 5 });
            loop {
                let v = c.call("inbox", json!({}))?;
                if v.as_array().is_some_and(|l| !l.is_empty()) {
                    show(&v, &|v| messages(&c, &p, v, ""));
                    return Ok(0);
                }
                if max.is_some_and(|m| started.elapsed() >= m) {
                    return Ok(4);
                }
                std::thread::sleep(every);
            }
        }
        Cmd::Log { n } => {
            let v = Client::open()?.call("activity", json!({"limit": n}))?;
            show(&v, &|v| v.as_array().into_iter().flatten().rev().map(|e| event_line(&p, e)).collect());
        }
        Cmd::Away { note } => {
            let on = !matches!(note.as_deref(), Some("off" | "back"));
            Client::open()?.call("away", json!({"on": on, "note": if on { note.as_deref() } else { None }}))?;
            println!(
                "{} {}",
                p.green("OK"),
                if on { "you are away; agentboard away off when you are back" } else { "welcome back" }
            );
        }
        Cmd::Project(x) => project(cli, &p, x)?,
        Cmd::Repo(x) => {
            let c = Client::open()?;
            match x {
                Repo::Add { name, project, url } => {
                    let at = config::repo_at(&std::env::current_dir()?);
                    let same = name.is_none() || at.as_ref().map(|a| &a.0) == name.as_ref();
                    let name = name
                        .clone()
                        .or(at.as_ref().map(|a| a.0.clone()))
                        .context("name the repo, or run this inside it")?;
                    let url = url.clone().or(if same { at.and_then(|a| a.1) } else { None });
                    c.call("repo.save", json!({"name": name, "project": project, "url": url}))?;
                    println!("{} {name} is in {project}", p.green("OK"));
                }
                Repo::Rm { name } => {
                    c.call("repo.remove", json!({"name": name}))?;
                    println!("{} {name} is in no project now", p.green("OK"));
                }
            }
        }
        Cmd::Rule(x) => rule(cli, &p, x)?,
        Cmd::Invite { note, owner, days, uses } => {
            let c = Client::open()?;
            if c.local().is_some() && !server::info().is_some_and(|i| i["url"] != i["local"]) {
                bail!(
                    "this board is only on this machine. Put it on a hub first, so others can reach it: https://github.com/petroud/agentboard/blob/main/docs/hub.md"
                );
            }
            let role = if *owner { "owner" } else { "member" };
            let mut v = c.call("invite.create", json!({"note": note, "role": role, "days": days, "max_uses": uses}))?;
            if let (Some(_), Some(i)) = (c.local(), server::info()) {
                let (url, code) =
                    (i["url"].as_str().unwrap_or("").to_string(), v["code"].as_str().unwrap_or("").to_string());
                v["url"] = json!(format!("{url}/join#{code}"));
                v["command"] = json!(format!("npx @petroud/agentboard join {url}"));
            }
            show(&v, &|v| {
                format!(
                    "Send them one of these. It works for {days} day(s), {uses} time(s).\n\n  In a browser:   {}\n  In a terminal:  {}\n                  and this code when it asks: {}\n",
                    v["url"].as_str().unwrap_or(""),
                    v["command"].as_str().unwrap_or(""),
                    v["code"].as_str().unwrap_or("")
                )
            });
        }
        Cmd::Join { url, code, handle, name } => join(&p, url, code.as_deref(), handle.as_deref(), name.as_deref())?,
        Cmd::Leave => {
            let mut c = Config::load()?;
            match c.hub.take() {
                Some(h) => {
                    c.person = None;
                    c.save()?;
                    println!("{} left {}; this machine uses its own board again", p.green("OK"), h.url);
                }
                None => println!("This machine uses its own board already."),
            }
        }
        Cmd::Key(x) => key(cli, &p, x)?,
        Cmd::People => {
            let v = Client::open()?.call("people", json!({}))?;
            show(&v, &|v| v.as_array().into_iter().flatten().map(|x| person_line(&p, x)).collect());
        }
        Cmd::Connect { kind } => connect(&p, kind.id())?,
        Cmd::Disconnect { kind } => {
            Client::open()?.call("connector.remove", json!({"kind": kind.id()}))?;
            println!("{} {} is disconnected", p.green("OK"), kind.id());
        }
        Cmd::Channel(x) => channel(cli, &p, x)?,
        Cmd::Link => {
            let v = Client::open()?.call("link.code", json!({}))?;
            show(&v, &|v| {
                format!(
                    "Post this in a mirrored Slack or Discord channel within 15 minutes:\n\n  {}\n",
                    v["code"].as_str().unwrap_or("")
                )
            });
        }
        Cmd::Setup { agents, undo, dry_run } => return setup(&p, agents, *undo, *dry_run),
        Cmd::Up { host, port, url, name, detach } => {
            if *detach {
                return up_detached(&p, *port);
            }
            if Config::load()?.hub.is_some() {
                bail!(
                    "this machine uses a hub, which runs its own server (agentboard leave to go back to a local board)"
                );
            }
            let hub = url.is_some() || host != "127.0.0.1" && host != "localhost" && host != "::1";
            let board = if hub {
                std::sync::Arc::new(crate::core::Board::open(&config::home())?)
            } else {
                Client::open_as(Kind::Human, Duration::from_secs(20))?.local().context("no local board")?.clone()
            };
            let host = if host == "localhost" { "127.0.0.1".into() } else { host.clone() };
            if !hub {
                eprintln!("agentboard open signs you in; Ctrl+C stops it");
            }
            server::serve(board, server::Options { host, port: *port, url: url.clone(), name: name.clone() })?;
        }
        Cmd::Down => {
            let was = server::shut_down()?;
            println!("{}", if was { "Stopped." } else { "Nothing was running." });
        }
        Cmd::Open { print } => {
            let c = Client::open()?;
            let link = match c.local() {
                None => Config::load()?.hub.map(|h| h.url).unwrap_or_default(),
                Some(board) => {
                    if !server::running() {
                        server::start_in_background(None)?;
                        wait_for_server()?;
                    }
                    let info =
                        server::info().context("the server did not start; see agentboard.log in ~/.agentboard")?;
                    server::login_link(board, &c.actor.person, info["local"].as_str().unwrap_or(""))?
                }
            };
            if *print {
                println!("{link}");
            } else {
                open_browser(&link);
            }
        }
        Cmd::Doctor => return doctor(&p),
        Cmd::Demo { port, no_open } => demo::run(*port, !*no_open)?,
        Cmd::Mcp => mcp::stdio()?,
        Cmd::Hook { agent, mode } => {
            let mut input = String::new();
            if !std::io::stdin().is_terminal() {
                std::io::stdin().take(4 << 20).read_to_string(&mut input).ok();
            }
            let r = agents::hook(agent, mode.as_deref(), &input);
            print!("{}", r.stdout);
            eprint!("{}", r.stderr);
            std::io::stdout().flush().ok();
            return Ok(r.code);
        }
        Cmd::Healthz { port } => {
            let http: ureq::Agent =
                ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(3))).build().into();
            http.get(format!("http://127.0.0.1:{port}/healthz")).call()?;
        }
    }
    Ok(0)
}

fn stdin() -> Result<String> {
    let mut s = String::new();
    std::io::stdin().take(1 << 20).read_to_string(&mut s)?;
    Ok(s)
}

/// The person whose agent runs this command, or `None` if a person runs it. An agent gets the text of other
/// people fenced and labelled, as from its hooks.
fn agent(c: &Client) -> Option<&str> {
    (c.actor.kind == Kind::Agent).then_some(c.actor.person.as_str())
}

/// Messages as text, for a person or for an agent. If there are none, the text is `none`.
fn messages(c: &Client, p: &Paint, v: &Value, none: &str) -> String {
    match (v.as_array().filter(|l| !l.is_empty()), agent(c)) {
        (None, _) => none.to_string(),
        (Some(list), Some(me)) => render::for_agent(list, me),
        (Some(list), None) => list.iter().map(|m| render::message(p, m, false)).collect::<Vec<_>>().join("\n"),
    }
}

/// The same for claims.
fn claims(c: &Client, p: &Paint, list: &Value) -> String {
    match agent(c) {
        Some(_) => render::claims_for_agent(list, &c.actor, true),
        None => list.as_array().into_iter().flatten().map(|x| render::claim(p, x)).collect(),
    }
}

/// One line of `agentboard log`.
fn event_line(p: &Paint, e: &Value) -> String {
    let kind = e["kind"].as_str().unwrap_or("");
    let who = match (e["person"].as_str(), e["agent"].as_str()) {
        (Some(x), Some(a)) => format!("{x}'s {a}"),
        (Some(x), None) => x.to_string(),
        _ => String::new(),
    };
    let when = render::ago(e["ts"].as_i64().unwrap_or(0));
    format!("  {:<11} {:<18} {who}  {}\n", p.dim(&when), kind, text::line(e["text"].as_str().unwrap_or(""), 500))
}

fn person_line(p: &Paint, x: &Value) -> String {
    let sessions: Vec<String> = x["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| match s["repo"].as_str() {
            Some(r) => format!("{} in {r}", s["agent"].as_str().unwrap_or("")),
            None => s["agent"].as_str().unwrap_or("").to_string(),
        })
        .collect();
    let mut line = format!("  {}", p.bold(x["id"].as_str().unwrap_or("")));
    if !x["away"].is_null() {
        line +=
            &p.yellow(&format!("  away{}", x["away"]["note"].as_str().map(|n| format!(": {n}")).unwrap_or_default()));
    }
    if !sessions.is_empty() {
        line += &p.dim(&format!("  running {}", sessions.join(", ")));
    }
    line + "\n"
}

fn status(cli: &Cli, p: &Paint, project: Option<String>, all: bool) -> Result<i32> {
    let c = Client::open()?;
    let project = match project {
        Some(x) => Some(x),
        None if all => None,
        None => here(&c)?,
    };
    let v = c.call("status", json!({"project": project}))?;
    if cli.json {
        println!("{v:#}");
        return Ok(0);
    }
    let title = match &project {
        Some(x) => format!("Project {x}"),
        None => "Everything".into(),
    };
    println!(
        "{}{}",
        p.bold(&title),
        if project.is_some() { p.dim("   (agentboard status --all for everything)") } else { String::new() }
    );
    if v["claims"].as_array().is_none_or(|l| l.is_empty()) {
        println!("  Nobody has claimed anything. Take a task: agentboard claim \"#123\" \"what you will do\"");
    } else {
        print!("{}", claims(&c, p, &v["claims"]));
    }
    let waiting = v["waiting"].as_array().filter(|w| !w.is_empty());
    if let Some(w) = waiting {
        println!("\n{}", p.bold("Waiting for your answer"));
        match agent(&c) {
            Some(me) => print!("{}", render::fenced(w, me, false).trim_start()),
            None => w.iter().for_each(|m| print!("{}", render::message(p, m, false))),
        }
    }
    println!("\n{}", p.bold("People"));
    for x in v["people"].as_array().into_iter().flatten() {
        print!("{}", person_line(p, x));
    }
    Ok(0)
}

fn project(cli: &Cli, p: &Paint, x: &Project) -> Result<()> {
    let c = Client::open()?;
    match x {
        Project::List => {
            let v = c.call("projects", json!({}))?;
            if cli.json {
                println!("{v:#}");
                return Ok(());
            }
            let list = v.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("No projects yet. In a repo: agentboard project add <name>");
            }
            for x in list {
                let names = |k: &str| -> String {
                    let l: Vec<&str> =
                        x[k].as_array().into_iter().flatten().filter_map(|r| r["name"].as_str()).collect();
                    if l.is_empty() { "none".into() } else { l.join(", ") }
                };
                println!("  {}  {}", p.bold(x["id"].as_str().unwrap_or("")), x["about"].as_str().unwrap_or(""));
                println!("      {}", p.dim(&format!("repos: {}   channels: {}", names("repos"), names("channels"))));
            }
        }
        Project::Add { id, name, about, github, repo } => {
            let mut params = json!({"id": id, "name": name, "about": about});
            if let Some(g) = github {
                params["github"] = json!(g);
            }
            c.call("project.save", params)?;
            let at = config::repo_at(&std::env::current_dir()?);
            let repos: Vec<(String, Option<String>)> = if repo.is_empty() {
                at.into_iter().collect()
            } else {
                repo.iter().map(|r| (r.clone(), at.as_ref().filter(|a| a.0 == *r).and_then(|a| a.1.clone()))).collect()
            };
            for (name, url) in &repos {
                c.call("repo.save", json!({"name": name, "project": id, "url": url}))?;
            }
            let names: Vec<&str> = repos.iter().map(|r| r.0.as_str()).collect();
            println!(
                "{} project {id}{}",
                p.green("OK"),
                if names.is_empty() { String::new() } else { format!(" with {}", names.join(", ")) }
            );
        }
        Project::Rm { id } => {
            c.call("project.remove", json!({"id": id}))?;
            println!("{} removed {id}; its history stays", p.green("OK"));
        }
    }
    Ok(())
}

/// A house rule as text. A rule in a preset has no id yet.
fn rule_line(p: &Paint, r: &Value) -> String {
    let on = r["on"].as_str().unwrap_or("");
    let needs = match (r["require"].as_str(), r["value"].as_i64()) {
        (Some(n), Some(v)) => format!("needs {n}={v}, {}s", r["level"].as_str().unwrap_or("")),
        (Some(n), None) => format!("needs {n}, {}s", r["level"].as_str().unwrap_or("")),
        _ => "tells agents".into(),
    };
    let scope = r["project"].as_str().unwrap_or("everywhere");
    let off = if r["enabled"] == false { p.yellow("  (off)") } else { String::new() };
    let id = r["id"].as_i64().map(|i| format!("{i:>3}  ")).unwrap_or_else(|| "  - ".into());
    format!(
        "{id}{}{off}\n     {}\n",
        p.bold(r["title"].as_str().unwrap_or("")),
        p.dim(&format!("on {on}: {needs} · {scope}"))
    )
}

fn rule(cli: &Cli, p: &Paint, x: &Rule) -> Result<()> {
    let c = Client::open()?;
    let v = match x {
        Rule::List { project } => c.call("rules", json!({"project": project}))?,
        Rule::Add { title, body, on, require, level, project } => {
            let (need, value) = match require.as_deref().map(|r| r.split_once('=').unwrap_or((r, ""))) {
                Some((n, v)) => (Some(n), v.parse::<i64>().ok()),
                None => (None, None),
            };
            let r =
                json!({"title": title, "body": body, "on": on, "require": need, "value": value, "project": project});
            json!([c.call("rule.save", with(r, json!({"level": level})))?])
        }
        Rule::On { id } => json!([c.call("rule.save", json!({"id": id, "enabled": true}))?]),
        Rule::Off { id } => json!([c.call("rule.save", json!({"id": id, "enabled": false}))?]),
        Rule::Rm { id } => {
            c.call("rule.remove", json!({"id": id}))?;
            println!("{} rule {id} is gone", p.green("OK"));
            return Ok(());
        }
        Rule::Preset { id: None, .. } => {
            let v = c.call("rule.presets", json!({}))?;
            for s in v.as_array().into_iter().flatten() {
                println!("{}  {}", p.bold(s["id"].as_str().unwrap_or("")), s["about"].as_str().unwrap_or(""));
                for r in s["rules"].as_array().into_iter().flatten() {
                    print!("{}", rule_line(p, r));
                }
            }
            println!("Use one: agentboard rule preset pair");
            return Ok(());
        }
        Rule::Preset { id: Some(id), project } => c.call("rule.preset", json!({"id": id, "project": project}))?,
    };
    if cli.json {
        println!("{v:#}");
        return Ok(());
    }
    let list = v.as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!(
            "{}",
            if matches!(x, Rule::Preset { .. }) {
                "Those rules are already there."
            } else {
                "No house rules yet. Start from a set: agentboard rule preset"
            }
        );
    }
    for r in &list {
        print!("{}", rule_line(p, r));
    }
    Ok(())
}

fn key(cli: &Cli, p: &Paint, x: &Key) -> Result<()> {
    let c = Client::open()?;
    match x {
        Key::List => {
            let v = c.call("credentials", json!({}))?;
            if cli.json {
                println!("{v:#}");
                return Ok(());
            }
            for k in v.as_array().into_iter().flatten() {
                let used = k["last_used"].as_i64().map(render::ago).unwrap_or_else(|| "never".into());
                println!(
                    "{:>4}  {:<10} {:<6} {}  {}",
                    k["id"],
                    k["person"].as_str().unwrap_or(""),
                    k["kind"].as_str().unwrap_or(""),
                    k["label"].as_str().unwrap_or(""),
                    p.dim(&format!("last used {used}"))
                );
            }
        }
        Key::New { label, human, days } => {
            let kind = if *human { "human" } else { "agent" };
            let v = c.call("credential.issue", json!({"kind": kind, "label": label, "days": days}))?;
            if cli.json {
                println!("{v:#}");
                return Ok(());
            }
            println!("{}\n", v["token"].as_str().unwrap_or(""));
            eprintln!(
                "Shown only once: anyone who has it acts as you{}. Cloud agents: https://github.com/petroud/agentboard/blob/main/docs/cloud-agents.md",
                if *human { "" } else { "r agent" }
            );
        }
        Key::Revoke { id } => {
            c.call("credential.revoke", json!({"id": id}))?;
            println!("{} key {id} no longer works", p.green("OK"));
        }
    }
    Ok(())
}

/// Ask the person something. The question goes to stderr, so that stdout has only the answer of the command.
fn ask_line(question: &str) -> Result<String> {
    eprint!("{question}");
    std::io::stderr().flush()?;
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim().to_string())
}

fn connect(p: &Paint, kind: &str) -> Result<()> {
    let c = Client::open()?;
    // Read the token from the environment or from stdin. We don't accept it as an argument, because arguments
    // are visible in `ps` and in the history of the shell.
    let var = format!("AGENTBOARD_{}_TOKEN", kind.to_uppercase());
    let token = match std::env::var(&var) {
        Ok(t) if !t.is_empty() => t,
        _ => {
            if std::io::stdin().is_terminal() {
                eprintln!(
                    "How to make the bot, step by step: https://github.com/petroud/agentboard/blob/main/docs/{kind}.md"
                );
            }
            ask_line("Bot token: ")?
        }
    };
    if token.is_empty() {
        bail!("no token given");
    }
    let v = c.call("connector.save", json!({"kind": kind, "token": token}))?;
    println!("{} connected as {}", p.green("OK"), v["account"].as_str().unwrap_or("?"));
    let list = c.call("connector.channels", json!({"kind": kind}))?;
    let names: Vec<&str> = list.as_array().into_iter().flatten().filter_map(|x| x["name"].as_str()).collect();
    if names.is_empty() {
        println!("The bot is in no channel yet: invite it to one, then run agentboard channel add {kind} \"#channel\"");
    } else {
        println!("Channels it is in: {}", names.join(", "));
        println!("Mirror one: agentboard channel add {kind} \"{}\" --project <project>", names[0]);
    }
    Ok(())
}

fn channel(cli: &Cli, p: &Paint, x: &Channel) -> Result<()> {
    let c = Client::open()?;
    match x {
        Channel::List => {
            let v = c.call("channels", json!({}))?;
            if cli.json {
                println!("{v:#}");
                return Ok(());
            }
            let list = v.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("No channel is mirrored yet: agentboard connect slack");
            }
            for x in list {
                let health = match (x["error"].as_str(), x["last_ok"].as_i64()) {
                    (Some(e), _) => p.red(e),
                    (None, Some(t)) => p.dim(&format!("synced {}", render::ago(t))),
                    _ => p.dim("not synced yet"),
                };
                println!(
                    "{:>3}  {} {}  → {}  {health}",
                    x["id"],
                    x["connector"].as_str().unwrap_or(""),
                    x["name"].as_str().unwrap_or(""),
                    x["project"].as_str().unwrap_or("projects without their own")
                );
            }
        }
        Channel::Add { kind, channel, project } => {
            let v = c.call("channel.save", json!({"connector": kind.id(), "external": channel, "project": project}))?;
            c.call("channel.test", json!({"id": v["id"]}))?;
            println!("{} {} is mirrored; it just got a hello", p.green("OK"), v["name"].as_str().unwrap_or(""));
            if c.local().is_some() && !server::running() {
                server::start_in_background(None)?;
                println!("Started agentboard in the background to keep it in sync (agentboard down stops it).");
            }
            println!("Link your account so that what you type there counts as yours: agentboard link");
        }
        Channel::Test { id } => {
            c.call("channel.test", json!({"id": id}))?;
            println!("{} sent a hello", p.green("OK"));
        }
        Channel::Rm { id } => {
            c.call("channel.remove", json!({"id": id}))?;
            println!("{} no longer mirrored", p.green("OK"));
        }
    }
    Ok(())
}

/// Whether this is an http address on this machine. For any other hub, the address must start with https.
fn loopback(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match host.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

/// Join a hub with an invite code, or with a key that the person already has.
fn join(p: &Paint, url: &str, code: Option<&str>, handle: Option<&str>, name: Option<&str>) -> Result<()> {
    // The person can give `join URL CODE` or the link of the invite, `join https://…/join#CODE`.
    let (base, tail) = match url.split_once("/join#") {
        Some((b, c)) => (b, Some(c)),
        None => (url, None),
    };
    let base = base.trim_end_matches('/');
    if !base.starts_with("https://") && !loopback(base) {
        bail!("a hub's address starts with https://: your keys would travel in the clear otherwise");
    }
    let mut c = Config::load()?;
    if let Some(h) = &c.hub {
        bail!("this machine is on {} already; run agentboard leave first", h.url);
    }
    let tty = std::io::stdin().is_terminal();
    // Other users of this machine can see the arguments of a command, so we refuse a key there. We accept the
    // code of an invite for scripts, because it works only a few times. If it is missing, we ask for it.
    let code = match (code.or(tail), std::env::var("AGENTBOARD_KEY")) {
        (Some(c), _) if c.starts_with("agentboard_") => {
            bail!("a key doesn't belong on the command line: leave it out, and paste it when asked")
        }
        (Some(c), _) => c.to_string(),
        (None, Ok(k)) if !k.is_empty() => {
            eprintln!("Using the key in AGENTBOARD_KEY.");
            k
        }
        (None, _) => ask_line("Invite code, or your key: ")?,
    };
    if code.is_empty() {
        bail!("the invite's code is missing: run agentboard join <url> and paste it");
    }
    let done = |c: &Config| {
        println!("{} you are {} on {base}", p.green("OK"), c.person.as_deref().unwrap_or(""));
        println!("Now connect the coding agents on this machine: npx @petroud/agentboard setup");
    };
    if code.starts_with("agentboard_") {
        let (person, hub) = client::sign_in(base, &code)?;
        (c.person, c.hub) = (Some(person), Some(hub));
        c.save()?;
        done(&c);
        return Ok(());
    }
    let suggested = config::os_person();
    let handle = match handle {
        Some(h) => h.to_string(),
        None if tty => Some(ask_line(&format!("Your handle on the board [{suggested}]: "))?)
            .filter(|s| !s.is_empty())
            .unwrap_or(suggested),
        None => suggested,
    };
    let name = match name {
        Some(n) => n.to_string(),
        None if tty => {
            Some(ask_line(&format!("Your name [{handle}]: "))?).filter(|s| !s.is_empty()).unwrap_or(handle.clone())
        }
        None => handle.clone(),
    };
    let v = client::join(base, &code, &handle, &name)?;
    let token = |k: &str| v[k].as_str().unwrap_or("").to_string();
    c.person = v["person"]["id"].as_str().map(String::from);
    c.hub = Some(Hub { url: base.into(), human_token: token("human_token"), agent_token: token("agent_token") });
    c.save()?;
    done(&c);
    Ok(())
}

/// Copy this program to `~/.agentboard/bin` and return that path. Hooks run after every tool call, and `npx`
/// is too slow for that. So the hooks call this copy. It also stays when npm removes its own copy. With
/// `dry_run`, this only returns the path.
fn stable_binary(dry_run: bool) -> Result<PathBuf> {
    let to = config::home().join("bin").join(if cfg!(windows) { "agentboard.exe" } else { "agentboard" });
    let me = std::env::current_exe()?;
    if dry_run || me == to {
        return Ok(to);
    }
    let dir = to.parent().context("no folder")?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".agentboard-{}", std::process::id()));
    let aside = dir.join(format!("agentboard-old-{}.exe", crate::core::now()));
    let put = || {
        std::fs::copy(&me, &tmp)?;
        if cfg!(windows) && to.exists() {
            // Windows can't replace a program that runs, but it can rename it.
            std::fs::rename(&to, &aside).ok();
        }
        std::fs::rename(&tmp, &to)
    };
    if let Err(e) = put() {
        std::fs::remove_file(&tmp).ok(); // remove an incomplete copy, because the disk can be full
        if !to.exists() {
            std::fs::rename(&aside, &to).ok();
        }
        return Err(e).context("could not copy this program");
    }
    std::fs::write(dir.join("version"), env!("CARGO_PKG_VERSION"))?;
    Ok(to)
}

/// Update the copy that the hooks use, if this program is newer. So the first run of a new version, for
/// example with `npx`, also updates the hooks.
fn refresh_copy() {
    let copy = std::fs::read_to_string(config::home().join("bin").join("version")).unwrap_or_default();
    if !copy.is_empty() && version(env!("CARGO_PKG_VERSION")) > version(&copy) {
        stable_binary(false).ok();
    }
}

/// Turn a version into a value that sorts in the right order. 0.2.0-rc.1 comes before 0.2.0.
fn version(v: &str) -> (Vec<u32>, bool, u32) {
    let (numbers, pre) = v.trim().split_once('-').unwrap_or((v.trim(), ""));
    let last = pre.rsplit('.').next().and_then(|n| n.parse().ok()).unwrap_or(0);
    (numbers.split('.').map(|n| n.parse().unwrap_or(0)).collect(), pre.is_empty(), last)
}

fn setup(p: &Paint, ids: &[String], undo: bool, dry_run: bool) -> Result<i32> {
    let found = agents::detect();
    let ids: Vec<String> = if ids.is_empty() {
        found.iter().filter(|d| d.found).map(|d| d.id.to_string()).collect()
    } else {
        ids.to_vec()
    };
    if ids.is_empty() {
        println!("Found no coding agent here. Name one: agentboard setup claude, codex, antigravity or opencode");
        println!("Anything else that speaks MCP can run: npx @petroud/agentboard mcp");
        return Ok(1);
    }
    Client::open_as(Kind::Human, Duration::from_secs(20))?; // this creates the board if there is none
    let options = agents::Options::new(stable_binary(dry_run || undo)?, dry_run);
    let mut code = 0;
    for id in &ids {
        let name = found.iter().find(|d| d.id == id).map(|d| d.name.to_string()).unwrap_or_else(|| id.clone());
        let r = if undo { agents::uninstall(id, &options) } else { agents::install(id, &options) };
        match r {
            Ok(changes) => {
                println!("{} {}{}", p.green("OK"), p.bold(&name), if dry_run { " (nothing written)" } else { "" });
                for c in changes {
                    println!(
                        "   {:<9} {}{}",
                        c.what,
                        c.path.display(),
                        if c.note.is_empty() { String::new() } else { format!("  {}", c.note) }
                    );
                }
            }
            Err(e) => {
                println!("{} {}: {e:#}", p.red("NO"), p.bold(&name));
                code = 1;
            }
        }
    }
    if !undo && !dry_run && code == 0 {
        println!("\nNew agent sessions are on the board from now on. See it: npx @petroud/agentboard open");
    }
    Ok(code)
}

/// Wait up to five seconds until a new server in the background answers.
fn wait_for_server() -> Result<()> {
    for _ in 0..50 {
        if server::running() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("the server did not start; see {}", config::home().join("agentboard.log").display())
}

/// `agentboard up --detach`: start the server in the background.
fn up_detached(p: &Paint, port: u16) -> Result<i32> {
    if server::running() {
        println!("Already up. agentboard open shows it.");
        return Ok(0);
    }
    Client::open_as(Kind::Human, Duration::from_secs(20))?;
    server::start_in_background(Some(port))?;
    wait_for_server()?;
    println!("{} up in the background; agentboard open shows it, agentboard down stops it", p.green("OK"));
    Ok(0)
}

/// Open a link in the browser. If there is no browser, for example over ssh, print the link.
pub fn open_browser(link: &str) {
    let cmd: &[&str] = if cfg!(target_os = "macos") {
        &["open"]
    } else if cfg!(windows) {
        &["rundll32", "url.dll,FileProtocolHandler"]
    } else {
        &["xdg-open"]
    };
    let opened = std::process::Command::new(cmd[0])
        .args(&cmd[1..])
        .arg(link)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if opened {
        println!("Opened the board in your browser.")
    } else {
        println!("Open this link (it works once, for 2 minutes):\n  {link}")
    }
}

/// Check the board, the agents on this machine and the chat channels, and print how to fix each problem.
/// Returns 1 if there is a problem.
fn doctor(p: &Paint) -> Result<i32> {
    let mut bad = 0;
    let mut line = |ok: bool, what: &str, fix: &str| {
        if ok {
            println!("{}  {what}", p.green("ok"));
        } else {
            bad += 1;
            println!("{}  {what}\n    {}", p.red("no"), p.dim(fix));
        }
    };
    println!("agentboard {} · {}", env!("CARGO_PKG_VERSION"), config::home().display());
    let c = match Client::open() {
        Ok(c) => c,
        Err(e) => {
            line(false, &format!("the board: {e:#}"), "check the folder above, or set AGENTBOARD_HOME");
            return Ok(1);
        }
    };
    match c.call("people", json!({})) {
        Ok(v) => line(
            true,
            &format!("the board answers ({} on it, you are {})", v.as_array().map_or(0, Vec::len), c.actor.person),
            "",
        ),
        Err(e) => line(
            false,
            &format!("the board: {e}"),
            "on a hub: is it up, and is your key still valid? (agentboard leave, then join again)",
        ),
    }
    let options = agents::Options::new(stable_binary(true)?, true);
    for d in agents::detect().iter().filter(|d| d.found) {
        let s = agents::status(d.id, &options);
        let fix = format!("npx @petroud/agentboard setup {}", d.id);
        if !s.installed {
            line(false, &format!("{} is here but not on the board", d.name), &fix);
        } else if s.outdated {
            line(false, &format!("{}'s setup is from an older agentboard", d.name), &fix);
        } else {
            line(true, &format!("{} is set up", d.name), "");
        }
        for problem in &s.problems {
            line(false, problem, &fix);
        }
    }
    if let Some(b) = c.local()
        && b.has_connectors()
    {
        line(server::running(), "chat sync is running", "agentboard up --detach");
    }
    for x in c.call("channels", json!({})).ok().as_ref().and_then(Value::as_array).into_iter().flatten() {
        if let Some(e) = x["error"].as_str() {
            line(
                false,
                &format!("{} {}: {e}", x["connector"].as_str().unwrap_or(""), x["name"].as_str().unwrap_or("")),
                "agentboard channel test",
            );
        }
    }
    Ok(if bad == 0 { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_version_is_told_from_an_older_one() {
        let order = ["0.1.0-rc.1", "0.1.0-rc.10", "0.1.0", "0.2.0", "0.10.0-rc.1", "0.10.0", "1.0.0"];
        for pair in order.windows(2) {
            assert!(version(pair[1]) > version(pair[0]), "{pair:?}");
        }
        assert_eq!(version("0.1.0\n"), version("0.1.0"));
    }

    #[test]
    fn only_this_machine_may_go_without_https() {
        for yes in ["http://127.0.0.1:2627", "http://localhost", "http://[::1]:80/x"] {
            assert!(loopback(yes), "{yes}");
        }
        for no in
            ["http://localhost.example", "http://127.0.0.1.example:80", "http://localhost@evil.example", "http://hub"]
        {
            assert!(!loopback(no), "{no}");
        }
    }
}
