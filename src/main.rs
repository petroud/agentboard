//! Agent Board: one board for coding agents and people. See README.md and docs/.

mod agents;
mod cli;
mod client;
mod config;
mod connect;
mod core;
mod demo;
mod hook;
mod mcp;
mod render;
mod server;

fn main() {
    // `agentboard log | head` should end quietly, not with a panic about a closed pipe.
    #[cfg(unix)]
    let default = std::panic::take_hook();
    #[cfg(unix)]
    std::panic::set_hook(Box::new(move |info| {
        if info.to_string().contains("Broken pipe") {
            std::process::exit(0);
        }
        default(info);
    }));
    std::process::exit(cli::main());
}
