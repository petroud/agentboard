//! `agentboard setup`: the board, a first project and the coding agents of this machine, in one
//! command that a person or an agent can run. It only adds what is missing, so running it again
//! is safe. What it did comes back as a report, as text or as JSON.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::Args;
use serde::Serialize;
use serde_json::{Value, json};

use crate::client::{self, Client};
use crate::config::{self, Config, Hub};
use crate::core::Kind;
use crate::render::Paint;
use crate::{agents, cli, docker};

const NPX: &str = "npx @petroud/agentboard";

#[derive(Args)]
pub struct Setup {
    /// claude, codex, antigravity, opencode (default: those found here)
    agents: Vec<String>,
    /// Run the board in a Docker container on this machine, instead of in a folder
    #[arg(long, conflicts_with = "undo")]
    docker: bool,
    /// The container's port on this machine
    #[arg(long, requires = "docker")]
    port: Option<u16>,
    /// Make this project, with the repo you are in
    #[arg(long, short, value_name = "ID", conflicts_with = "undo")]
    project: Option<String>,
    /// Put this repo in the project instead (repeat it for more)
    #[arg(long, value_name = "NAME", requires = "project")]
    repo: Vec<String>,
    /// Start with a set of house rules
    #[arg(long, value_name = "SET", value_parser = ["solo", "pair", "team"], conflicts_with = "undo")]
    rules: Option<String>,
    /// Let Codex use the board without asking each time. Only a person can turn this on
    #[arg(long, conflicts_with = "undo")]
    codex_rule: bool,
    /// Remove what setup added to the agents
    #[arg(long)]
    undo: bool,
    /// Show what would change
    #[arg(long)]
    dry_run: bool,
}

#[derive(Default, Serialize)]
struct Report {
    ok: bool,
    dry_run: bool,
    version: &'static str,
    board: Board,
    project: Option<Project>,
    /// House rules that were added.
    rules: Vec<String>,
    agents: Vec<Agent>,
    /// What only the person can do now.
    for_your_user: Vec<String>,
}

#[derive(Default, Serialize)]
struct Board {
    /// folder, docker, or hub (somewhere else, joined before)
    runs_in: &'static str,
    folder: PathBuf,
    url: Option<String>,
    image: Option<String>,
    /// With Docker: created, started or running.
    container: Option<&'static str>,
    person: String,
}

#[derive(Serialize)]
struct Project {
    id: String,
    created: bool,
    added: Vec<String>,
    /// Repos that are in another project, and stay there.
    left: Vec<String>,
}

#[derive(Serialize)]
struct Agent {
    id: String,
    name: String,
    ok: bool,
    changes: Vec<agents::Change>,
    error: Option<String>,
}

impl Setup {
    pub fn run(&self, as_json: bool, p: &Paint) -> Result<i32> {
        let person = client::caller() == Kind::Human;
        if self.codex_rule && !person {
            // An agent must not widen what it may do by itself.
            bail!(
                "only a person can turn on --codex-rule: ask your user to run {NPX} setup codex --codex-rule in a terminal"
            );
        }
        let found = agents::detect();
        let ids: Vec<String> = if self.agents.is_empty() {
            found.iter().filter(|d| d.found).map(|d| d.id.to_string()).collect()
        } else {
            self.agents.clone()
        };
        let name = |id: &str| found.iter().find(|d| d.id == id).map_or(id, |d| d.name).to_string();
        let codex = ids.iter().any(|id| id == "codex");
        if self.codex_rule && !codex {
            bail!(
                "Codex is not here, so there is nothing to allow: name it, as in agentboard setup codex --codex-rule"
            );
        }

        let mut r = Report { ok: true, dry_run: self.dry_run, version: env!("CARGO_PKG_VERSION"), ..Report::default() };
        let board = self.board(&mut r)?;
        if self.project.is_some() || self.rules.is_some() {
            self.configure(board.as_ref(), person, &mut r)?;
        }
        let mut options = agents::Options::new(cli::stable_binary(self.dry_run || self.undo)?, self.dry_run);
        options.codex_rule = self.codex_rule;
        if codex && !self.undo && !self.codex_rule && !self.dry_run && !as_json && person {
            options.codex_rule = offer_codex_rule(&options)?;
        }
        for id in &ids {
            let done = if self.undo { agents::uninstall(id, &options) } else { agents::install(id, &options) };
            let ok = done.is_ok();
            r.ok &= ok;
            let (changes, error) = done.map_or_else(|e| (vec![], Some(format!("{e:#}"))), |c| (c, None));
            r.agents.push(Agent { id: id.clone(), name: name(id), ok, changes, error });
            if ok && !self.undo && !self.dry_run {
                r.for_your_user.extend(agents::status(id, &options).problems);
            }
        }
        if ids.is_empty() {
            r.ok = false;
            r.for_your_user.push(format!(
                "No coding agent was found here. Name one: {NPX} setup claude, codex, antigravity or opencode. Anything else that speaks MCP can run: {NPX} mcp"
            ));
        } else if !self.undo && !self.dry_run && r.ok {
            r.for_your_user.push("Start a new session in each agent: it is on the board from then on.".into());
            if codex && !person && agents::missing_codex_rule(&options).is_some() {
                r.for_your_user.push(format!(
                    "Codex asks before a command may leave its sandbox to reach the board. To allow the everyday ones for good: {NPX} setup codex --codex-rule"
                ));
            }
            r.for_your_user.push(format!("See the board, and talk to your agents there: {NPX} open"));
        }
        if as_json {
            println!("{:#}", serde_json::to_value(&r)?);
        } else {
            r.print(p, self.undo);
        }
        Ok(if r.ok { 0 } else { 1 })
    }

    /// The board this machine uses, made on the first run. `None` in a dry run without one.
    fn board(&self, r: &mut Report) -> Result<Option<Client>> {
        let mut config = Config::load()?;
        r.board.folder = config::home();
        r.board.runs_in = if config.hub.is_some() { "hub" } else { "folder" };
        if self.docker {
            let hub = config.hub.as_ref().map(|h| h.url.clone());
            if hub.is_none() && crate::server::running() {
                bail!("a board is up on this machine already: stop it first, with agentboard down");
            }
            if let Some(h) = hub.as_ref().filter(|h| !h.starts_with("http://localhost:")) {
                bail!("this machine is on {h} already; run agentboard leave first");
            }
            let c = docker::start(self.port, self.dry_run)?;
            if hub.as_ref().is_some_and(|h| *h != c.url) {
                bail!("this machine is on {} already; run agentboard leave first", hub.unwrap_or_default());
            }
            if hub.is_none() && !self.dry_run {
                let me = config::os_person();
                let v = client::join(&c.url, &docker::owner_code()?, &me, &me)?;
                config = joined(&c.url, &v);
                config.save()?;
            }
            if c.image != docker::image() {
                r.for_your_user.push(format!(
                    "The container runs {}. To update it: docker rm -f agentboard, then run setup --docker again. The board itself is in a volume and stays.",
                    c.image
                ));
            }
            r.board.runs_in = "docker";
            (r.board.url, r.board.image, r.board.container) = (Some(c.url), Some(c.image), Some(c.was));
        } else if let Some(h) = &config.hub {
            r.board.url = Some(h.url.clone());
        }
        let there = config.hub.is_some() || config::home().join("board.db").exists();
        if self.dry_run && !there {
            r.board.person = config::os_person();
            return Ok(None);
        }
        let c = Client::open_as(Kind::Human, Duration::from_secs(20))?;
        r.board.person = c.actor.person.clone();
        Ok(Some(c))
    }

    /// A first project and first rules. These shape the work of everyone on the board, so an
    /// agent may set them only while its own person is alone there.
    fn configure(&self, board: Option<&Client>, person: bool, r: &mut Report) -> Result<()> {
        let ask = |op: &str, params: Value| board.map_or(Ok(json!([])), |c| c.call(op, params));
        let act = |op: &str, params: Value| if self.dry_run { Ok(json!([])) } else { ask(op, params) };
        if !person && ask("people", json!({}))?.as_array().map_or(0, Vec::len) > 1 {
            let mut command = format!("{NPX} setup");
            for (flag, value) in [("project", &self.project), ("rules", &self.rules)] {
                command.extend(value.iter().map(|v| format!(" --{flag} {v}")));
            }
            command.extend(self.repo.iter().map(|v| format!(" --repo {v}")));
            r.for_your_user.push(format!(
                "Other people are on this board too, so only a person can set up projects and rules: {command}"
            ));
            return Ok(());
        }
        if let Some(id) = &self.project {
            let projects = ask("projects", json!({}))?;
            let list = projects.as_array().map(Vec::as_slice).unwrap_or_default();
            let created = !list.iter().any(|x| x["id"] == id.as_str());
            if created {
                act("project.save", json!({"id": id}))?;
            }
            let mut out = Project { id: id.clone(), created, added: vec![], left: vec![] };
            for (repo, url) in cli::repos_for_project(&self.repo)? {
                let has = |x: &&Value| {
                    x["repos"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|n| n["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&repo)))
                };
                match list.iter().find(has).and_then(|x| x["id"].as_str()) {
                    Some(at) if at == id => {}
                    Some(at) => out.left.push(format!("{repo} (in {at})")),
                    None => {
                        act("repo.save", json!({"name": repo, "project": id, "url": url}))?;
                        out.added.push(repo);
                    }
                }
            }
            r.project = Some(out);
        }
        if let Some(set) = &self.rules {
            let sets = crate::core::presets();
            let titles = |list: &Value| -> Vec<String> {
                list.as_array().into_iter().flatten().filter_map(|x| x["title"].as_str().map(String::from)).collect()
            };
            let wanted = sets.as_array().into_iter().flatten().find(|x| x["id"] == set.as_str());
            let wanted = wanted.map(|x| titles(&x["rules"])).unwrap_or_default();
            let mut there = ask("rules", json!({"project": self.project}))?;
            if let (None, Some(all)) = (&self.project, there.as_array_mut()) {
                all.retain(|x| x["project"].is_null()); // without a project, the board lists every rule
            }
            let there = titles(&there);
            if there.is_empty() {
                act("rule.preset", json!({"id": set, "project": self.project}))?;
                r.rules = wanted;
            } else if wanted.iter().any(|t| !there.contains(t)) {
                // Somebody can have removed one of the set on purpose.
                r.for_your_user.push(format!(
                    "There are house rules here already, so setup added none. To add what is missing from the set: agentboard rule preset {set}"
                ));
            }
        }
        Ok(())
    }
}

/// What this machine keeps after joining a hub.
pub fn joined(url: &str, v: &Value) -> Config {
    let token = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Config {
        person: v["person"]["id"].as_str().map(String::from),
        hub: Some(Hub { url: url.into(), human_token: token("human_token"), agent_token: token("agent_token") }),
    }
}

fn offer_codex_rule(o: &agents::Options) -> Result<bool> {
    let Some(file) = agents::missing_codex_rule(o).filter(|_| std::io::stdin().is_terminal()) else {
        return Ok(false);
    };
    eprintln!(
        "Codex runs commands in a sandbox that can't reach the board, so it asks you each time.\n\
         A rule can allow the everyday commands for good:\n  {}\n\
         Codex still asks before the ones that decide something for you, such as approve and rule.\n\
         The rule goes in {}, and agentboard setup codex --undo removes it.",
        agents::CODEX_EVERYDAY.join(", "),
        file.display()
    );
    let answer = cli::ask_line("Add it? [y/N] ")?;
    Ok(matches!(answer.to_lowercase().as_str(), "y" | "yes"))
}

impl Report {
    fn print(&self, p: &Paint, undo: bool) {
        let note = if self.dry_run { " (nothing written)" } else { "" };
        if let (Some(url), Some(image), Some(was)) = (&self.board.url, &self.board.image, self.board.container) {
            println!("{} {}{note}", p.green("OK"), p.bold("The board in Docker"));
            println!("   {was:<9} {image}, at {url}");
        }
        if let Some(x) = &self.project {
            println!("{} {}{note}", p.green("OK"), p.bold(&format!("Project {}", x.id)));
            println!("   {}", if x.created { "created" } else { "there already" });
            for (what, list) in [("added", &x.added), ("left", &x.left)] {
                if !list.is_empty() {
                    println!("   {what:<9} {}", list.join(", "));
                }
            }
        }
        if !self.rules.is_empty() {
            println!("{} {}{note}", p.green("OK"), p.bold("House rules"));
            for title in &self.rules {
                println!("   added     {title}");
            }
        }
        for a in &self.agents {
            let Some(e) = &a.error else {
                println!("{} {}{note}", p.green("OK"), p.bold(&a.name));
                for c in &a.changes {
                    let more = if c.note.is_empty() { String::new() } else { format!("  {}", c.note) };
                    println!("   {:<9} {}{more}", c.what, c.path.display());
                }
                continue;
            };
            println!("{} {}: {e}", p.red("NO"), p.bold(&a.name));
        }
        if self.board.runs_in == "docker" && !undo && !self.dry_run {
            println!("\nThe container starts again with Docker. Its data is in the volume agentboard.");
        }
        if !self.for_your_user.is_empty() {
            println!("\nNext:");
            for step in &self.for_your_user {
                println!("  - {step}");
            }
        }
    }
}
