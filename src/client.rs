//! How the CLI, hooks and the stdio MCP server reach the board: directly when it is on
//! this machine, over HTTP when this machine has joined a hub.

use std::io::IsTerminal;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};

use crate::config::{self, Config, Hub};
use crate::core::{Actor, Board, Kind, OpError, OpResult};

pub enum Target {
    Local(Arc<Board>),
    Hub(Hub, ureq::Agent),
}

pub struct Client {
    pub target: Target,
    pub actor: Actor,
}

impl Client {
    /// The board this machine uses, as whoever is calling: an agent when a coding agent
    /// runs the command, otherwise the person at the terminal.
    pub fn open() -> Result<Client> {
        let session = crate::agents::session_from_env();
        let kind = if session.is_some() || std::env::var_os("AGENTBOARD_AGENT").is_some() {
            Kind::Agent
        } else if std::io::stdin().is_terminal() || std::io::stdout().is_terminal() {
            Kind::Human
        } else {
            Kind::Agent // a script or an agent we don't know: never assume a person
        };
        let mut c = Client::open_as(kind, Duration::from_secs(20))?;
        if let Some((agent, id)) = session {
            c.actor.agent = Some(agent);
            c.actor.session = Some(id);
        } else if kind == Kind::Agent {
            c.actor.agent = std::env::var("AGENTBOARD_AGENT").ok().filter(|s| !s.is_empty());
        }
        Ok(c)
    }

    pub fn open_as(kind: Kind, timeout: Duration) -> Result<Client> {
        let config = Config::load()?;
        if let Some(hub) = config.hub {
            let http = ureq::Agent::config_builder()
                .timeout_global(Some(timeout))
                .http_status_as_error(false)
                .user_agent(concat!("agentboard/", env!("CARGO_PKG_VERSION")))
                .build()
                .into();
            let person = config.person.unwrap_or_default();
            return Ok(Client { target: Target::Hub(hub, http), actor: Actor::new(&person, kind, "cli") });
        }
        let board = Board::open(&config::home())?;
        let person = match config.person {
            Some(p) => p,
            None => {
                let me = config::os_person();
                board.found(&me, &me)?;
                // The first one here owns a local board, whatever they are called today.
                board.meta("local_person").unwrap_or_else(|| {
                    board.set_meta("local_person", &me).ok();
                    me
                })
            }
        };
        Ok(Client { target: Target::Local(Arc::new(board)), actor: Actor::new(&person, kind, "cli") })
    }

    pub fn local(&self) -> Option<&Arc<Board>> {
        match &self.target {
            Target::Local(b) => Some(b),
            Target::Hub(..) => None,
        }
    }

    pub fn call(&self, op: &str, params: Value) -> OpResult {
        match &self.target {
            Target::Local(board) => board.call(&self.actor, op, params),
            Target::Hub(hub, http) => {
                // A machine that was given only an agent's key has no key for the person.
                let person = self.actor.kind == Kind::Human && !hub.human_token.is_empty();
                let token = if person { &hub.human_token } else { &hub.agent_token };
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
                let unreachable = |e: String| OpError::new("offline", format!("can't reach {}: {e}", hub.url));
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

fn remote_error(e: &Value) -> OpError {
    const CODES: &[&str] =
        &["unauthorized", "forbidden", "not_found", "taken", "blocked", "invalid", "chat", "internal"];
    let code = CODES.iter().find(|c| e["code"] == **c).copied().unwrap_or("internal");
    let mut out = OpError::new(code, e["message"].as_str().unwrap_or("the hub refused without saying why"));
    out.data = e.get("data").filter(|d| !d.is_null()).cloned();
    out
}

fn plain_http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Join a hub with an invite code; returns what the hub said (person and tokens).
pub fn join(url: &str, code: &str, handle: &str, name: &str) -> Result<Value> {
    let mut res = plain_http()
        .post(format!("{url}/api/join"))
        .send_json(json!({"code": code, "handle": handle, "name": name}))?;
    let body: Value = res.body_mut().read_json()?;
    if body["ok"] == true { Ok(body["data"].clone()) } else { Err(remote_error(&body["error"]).into()) }
}

/// Use a key someone already has, on another machine. A person's key also gets this machine a
/// key of its own for their agents; an agent's key is all there is. Returns the person's handle.
pub fn sign_in(url: &str, key: &str) -> Result<(String, Hub)> {
    let http = plain_http();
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
