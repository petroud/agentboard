//! How the CLI, the hooks and the stdio MCP server reach the board. If the board is on this machine, they
//! open it directly. If this machine joined a hub, they use HTTP.

use std::io::IsTerminal;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{Value, json};

use crate::config::{self, Config, Hub};
use crate::core::{Actor, Board, Kind, OpError, OpResult};
use crate::http;

/// How long to wait for a hub when a person or an agent joins it.
const WAIT: Duration = Duration::from_secs(20);

/// Where the board is.
pub enum Target {
    Local(Arc<Board>),
    Hub(Hub, ureq::Agent),
}

/// A board, and who is calling it.
pub struct Client {
    pub target: Target,
    pub actor: Actor,
    /// After this moment, calls to a hub fail at once. A hook makes several calls, and a hub that hangs must
    /// not hold up the agent for each of them.
    pub until: Option<Instant>,
}

/// Who runs this command, as far as we can tell.
pub fn caller() -> Kind {
    if crate::agents::session_from_env().is_some() || std::env::var_os("AGENTBOARD_AGENT").is_some() {
        Kind::Agent
    } else if std::io::stdin().is_terminal() || std::io::stdout().is_terminal() {
        Kind::Human
    } else {
        Kind::Agent // a script or an agent we don't know: never assume a person
    }
}

impl Client {
    /// The board that this machine uses. The caller is an agent if a coding agent runs the command. Otherwise
    /// it is the person at the terminal.
    pub fn open() -> Result<Client> {
        let (session, kind) = (crate::agents::session_from_env(), caller());
        let mut c = Client::open_as(kind, Duration::from_secs(20))?;
        if let Some((agent, id)) = session {
            c.actor.agent = Some(agent);
            c.actor.session = Some(id);
        } else if kind == Kind::Agent {
            c.actor.agent = std::env::var("AGENTBOARD_AGENT").ok().filter(|s| !s.is_empty());
        }
        Ok(c)
    }

    /// The same for a known kind of caller. `timeout` applies only to a hub. On a machine without a hub, the
    /// first call creates the local board and makes the person who is logged in its owner.
    pub fn open_as(kind: Kind, timeout: Duration) -> Result<Client> {
        let config = Config::load()?;
        if let Some(hub) = config.hub {
            let http = http::client(&hub.url, timeout, None);
            let person = config.person.unwrap_or_default();
            return Ok(Client { target: Target::Hub(hub, http), actor: Actor::new(&person, kind, "cli"), until: None });
        }
        let board = Board::open(&config::home())?;
        let person = match config.person {
            Some(p) => p,
            None => {
                let me = config::os_person();
                board.found(&me, &me)?;
                // Save the person. The login name can be different later (sudo, a container), but the person
                // on a local board must stay the same.
                board.meta("local_person").unwrap_or_else(|| {
                    board.set_meta("local_person", &me).ok();
                    me
                })
            }
        };
        Ok(Client { target: Target::Local(Arc::new(board)), actor: Actor::new(&person, kind, "cli"), until: None })
    }

    /// The board itself, if it is on this machine.
    pub fn local(&self) -> Option<&Arc<Board>> {
        match &self.target {
            Target::Local(b) => Some(b),
            Target::Hub(..) => None,
        }
    }

    /// Run an operation of docs/api.md. If we can't reach the hub, the error has the code `offline`. The
    /// board itself never uses that code.
    pub fn call(&self, op: &str, params: Value) -> OpResult {
        match &self.target {
            Target::Local(board) => board.call(&self.actor, op, params),
            Target::Hub(hub, http) => {
                // If this machine has only an agent's key, every call comes from the agent, even if a person
                // types the command.
                let person = self.actor.kind == Kind::Human && !hub.human_token.is_empty();
                let token = if person { &hub.human_token } else { &hub.agent_token };
                let unreachable = |e: String| OpError::new("offline", format!("can't reach {}: {e}", hub.url));
                if self.until.is_some_and(|t| Instant::now() >= t) {
                    return Err(unreachable("it took too long".into()));
                }
                let mut req = http
                    .post(format!("{}/api/op/{op}", hub.url))
                    .header("Authorization", format!("Bearer {token}"))
                    .header("X-Agentboard-Via", &self.actor.via);
                if let Some(s) = &self.actor.session {
                    req = req.header("X-Agentboard-Session", s);
                }
                if let Some(a) = &self.actor.agent {
                    req = req.header("X-Agentboard-Agent", a);
                }
                let mut res = req.send_json(&params).map_err(|e| unreachable(e.to_string()))?;
                let status = res.status();
                let body: Value = res
                    .body_mut()
                    .read_json()
                    .map_err(|_| unreachable(format!("it answered HTTP {} without JSON", status.as_u16())))?;
                if body["ok"] == true {
                    return Ok(body["data"].clone());
                }
                Err(remote_error(&body["error"]))
            }
        }
    }
}

/// Turn the error of a hub into our own type. Codes are fixed strings in this program. If a newer hub sends a
/// code that we don't know, it becomes `internal`.
fn remote_error(e: &Value) -> OpError {
    const CODES: &[&str] =
        &["unauthorized", "forbidden", "not_found", "taken", "blocked", "invalid", "chat", "internal"];
    let code = CODES.iter().find(|c| e["code"] == **c).copied().unwrap_or("internal");
    let mut out = OpError::new(code, e["message"].as_str().unwrap_or("the hub refused without saying why"));
    out.data = e.get("data").filter(|d| !d.is_null()).cloned();
    out
}

/// Join a hub with an invite code. Returns the hub's answer: the new person and their two keys.
pub fn join(url: &str, code: &str, handle: &str, name: &str) -> Result<Value> {
    let mut res = http::client(url, WAIT, None)
        .post(format!("{url}/api/join"))
        .send_json(json!({"code": code, "handle": handle, "name": name}))?;
    let body: Value = res.body_mut().read_json()?;
    if body["ok"] == true { Ok(body["data"].clone()) } else { Err(remote_error(&body["error"]).into()) }
}

/// Connect another machine with a key that the person already has. With a person's key, the machine also gets
/// a new key for their agents. With an agent's key, it gets nothing else. Returns the person's handle and the
/// part to save in the config.
pub fn sign_in(url: &str, key: &str) -> Result<(String, Hub)> {
    let http = http::client(url, WAIT, None);
    let bearer = format!("Bearer {key}");
    let mut res = http.get(format!("{url}/api/me")).header("Authorization", &bearer).call()?;
    let me: Value = res.body_mut().read_json()?;
    let Some(person) = me["person"]["id"].as_str() else { return Err(remote_error(&me["error"]).into()) };
    let mut hub = Hub { url: url.into(), human_token: String::new(), agent_token: key.into() };
    if me["kind"] == "human" {
        let mut res = http
            .post(format!("{url}/api/op/credential.issue"))
            .header("Authorization", &bearer)
            .send_json(json!({"kind": "agent", "label": "my agents, another computer"}))?;
        let body: Value = res.body_mut().read_json()?;
        let Some(token) = body["data"]["token"].as_str() else { return Err(remote_error(&body["error"]).into()) };
        (hub.human_token, hub.agent_token) = (key.into(), token.into());
    }
    Ok((person.into(), hub))
}
