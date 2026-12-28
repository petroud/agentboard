//! `agentboard setup --docker`: the board in a container on this machine, instead of in a folder.
//! It is the image that hubs use, open to this machine only.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::config::DEFAULT_PORT;
use crate::http;

/// The container, and the volume with the board in it.
const NAME: &str = "agentboard";

pub struct Container {
    pub url: String,
    pub image: String,
    /// created, started (it was stopped), or running
    pub was: &'static str,
}

/// The image of this version, or the one in `AGENTBOARD_IMAGE`.
pub fn image() -> String {
    std::env::var("AGENTBOARD_IMAGE")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| concat!("ghcr.io/petroud/agentboard:", env!("CARGO_PKG_VERSION")).into())
}

fn docker(args: &[&str]) -> Result<String> {
    let out = Command::new("docker").args(args).stdin(Stdio::null()).output();
    let out = match out {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("there is no docker command here: install Docker, or run setup without --docker")
        }
        r => r.context("could not run docker")?,
    };
    if !out.status.success() {
        bail!("docker {}: {}", args[0], String::from_utf8_lossy(&out.stderr).trim());
    }
    // `docker logs` keeps the container's stderr apart, and that is where a hub writes.
    Ok(format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).trim().into())
}

/// The arguments that create the container.
fn create<'a>(port: &'a str, url: &'a str, image: &'a str) -> Vec<&'a str> {
    let mut args = vec!["create", "--name", NAME, "--restart", "unless-stopped"];
    args.extend(["--publish", port, "--volume", "agentboard:/data"]);
    args.extend(["--read-only", "--tmpfs", "/tmp", "--cap-drop", "ALL", "--security-opt", "no-new-privileges"]);
    args.extend([image, "--url", url]);
    args
}

/// `127.0.0.1:2700`, from what `docker port` prints.
fn published(text: &str) -> Option<u16> {
    text.lines().find_map(|l| l.trim().rsplit_once(':')?.1.parse().ok())
}

/// Create or start the container, and wait until the board in it answers.
pub fn start(port: Option<u16>, dry_run: bool) -> Result<Container> {
    docker(&["version", "--format", "{{.Server.Version}}"]).context("Docker does not answer")?;
    let state = docker(&["inspect", "--type", "container", "--format", "{{.State.Running}} {{.Config.Image}}", NAME]);
    let (was, port, image) = match state.as_deref().ok().and_then(|s| s.split_once(' ')) {
        Some((running, image)) => {
            let was = if running == "true" { "running" } else { "started" };
            if was == "started" && !dry_run {
                docker(&["start", NAME])?;
            }
            // A stopped container has no ports to show; its own address always says.
            let args = docker(&["inspect", "--type", "container", "--format", "{{json .Args}}", NAME])?;
            let args: Vec<String> = serde_json::from_str(&args).unwrap_or_default();
            let url = args.iter().skip_while(|a| *a != "--url").nth(1).cloned().unwrap_or_default();
            let Some(there) = published(&url).filter(|_| url.starts_with("http://localhost:")) else {
                bail!("a container named {NAME} is here already, and setup did not make it: join its board instead")
            };
            if port.is_some_and(|p| p != there) {
                bail!("the board's container is on port {there} already: leave --port out");
            }
            (was, there, image.to_string())
        }
        None => {
            let (port, image) = (port.unwrap_or(DEFAULT_PORT), image());
            if !dry_run {
                let (map, url) = (format!("127.0.0.1:{port}:{DEFAULT_PORT}"), format!("http://localhost:{port}"));
                docker(&create(&map, &url, &image))?;
                if let Err(e) = docker(&["start", NAME]) {
                    // The one from just now would be in the way of the next try.
                    docker(&["rm", NAME]).ok();
                    return Err(e);
                }
            }
            ("created", port, image)
        }
    };
    let url = format!("http://localhost:{port}");
    if !dry_run {
        wait(&url)?;
    }
    Ok(Container { url, image, was })
}

/// Asks at the address that people use, because the board answers to no other name.
fn wait(url: &str) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(30);
    while !http::healthy(url, Duration::from_secs(2)) {
        if Instant::now() > until {
            bail!("the container runs, but its board does not answer at {url}: see docker logs {NAME}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// The code that makes the first person its owner. A hub prints it while it has no people.
pub fn owner_code() -> Result<String> {
    let logs = docker(&["logs", NAME])?;
    code_in(&logs).context("this board has people already, so join it with your key: agentboard join")
}

fn code_in(logs: &str) -> Option<String> {
    let (_, code) = logs.rsplit_once("/join#")?;
    Some(code.split_whitespace().next()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_container_is_for_this_machine_only() {
        let args = create("127.0.0.1:2700:2627", "http://localhost:2700", "an-image").join(" ");
        assert!(args.contains("--publish 127.0.0.1:2700:2627 --volume agentboard:/data"));
        assert!(args.contains("--read-only") && args.contains("--cap-drop ALL"));
        assert!(args.ends_with("an-image --url http://localhost:2700"));
    }

    #[test]
    fn reads_what_docker_prints() {
        assert_eq!(published("http://localhost:2700"), Some(2700));
        assert_eq!(published(""), None);
        let logs = "first\n  http://localhost:2627/join#OLD\n\nagain\n  http://localhost:2627/join#NEW\n\nup";
        assert_eq!(code_in(logs).as_deref(), Some("NEW"));
        assert_eq!(code_in("nothing"), None);
    }
}
