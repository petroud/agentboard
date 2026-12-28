//! Agent Board: one board for coding agents and people.
//!
//! docs/architecture.md explains the parts. In the code, start with `Board::call` in `src/core/ops.rs`. The
//! CLI, the web API, MCP, the hooks and chat sync are thin layers around it.

mod agents;
mod cli;
mod client;
mod config;
mod connect;
mod core;
mod demo;
mod docker;
mod hook;
mod http;
mod mcp;
mod render;
mod server;
mod setup;

fn main() {
    // `println!` panics if the reader of a pipe stops early, as in `agentboard log | head`. In that case, end
    // without an error.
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
