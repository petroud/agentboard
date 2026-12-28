# Contributing

Thanks for helping. Bug reports, connectors, support for more agents, clearer docs and better
wording are all welcome.

## Set up

You need Rust (1.88 or newer) and git. Node 18+ only for the npm launcher.

```sh
git clone https://github.com/petroud/agentboard && cd agentboard
cargo run -- demo
```

The demo is a board with a made-up team in a temporary folder; your own board in `~/.agentboard` is
not touched. To work on the web UI without rebuilding, serve it from disk and reload the page:

```sh
AGENTBOARD_UI_DIR=ui cargo run -- demo
```

For anything else that writes to a board, set `AGENTBOARD_HOME` to a scratch folder.

## Find your way

[docs/architecture.md](docs/architecture.md) is a five-minute tour. In short: every change to the
board goes through one function, `Board::call` in `src/core`, and the CLI, web UI, MCP, hooks and
chat sync are thin layers over it. [docs/api.md](docs/api.md) is the contract between them.

## Before you open a pull request

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release && scripts/smoke.sh      # needs curl, jq
node --test npm/test/                          # only if you touched npm/
```

- **One goal per pull request.** Found something else on the way? Open an issue.
- **A bug fix starts with a test that fails.** New behaviour comes with tests, including what it
  should refuse.
- **Say what changes for people** in the title, in plain words. "Search no longer misses renamed
  tasks" beats "fix(core): refactor lookup".
- Add a line under *Unreleased* in [CHANGELOG.md](CHANGELOG.md) if users will notice.
- **Talk first about** new dependencies, new tables, and changes to `docs/api.md`. An issue is
  enough. Agent Board stays one small binary, and "no" is easier to hear before the work is done.

Used a coding agent? Fine: this project is about them. You are responsible for what you submit:
read it, run it, and be ready to explain it.

## Good places to start

- **A connector** (Teams, Mattermost, Telegram…): implement the `Connector` trait in
  `src/connect/mod.rs`. `slack.rs` is the example, and `sync.rs` does the hard part.
- **Another coding agent**: one file in `src/agents`, translating its hooks. Agents without hooks
  can use `agentboard mcp` today.
- **Words**: if a message confused you, that is a bug.

## Rules of the house

- `main` is always releasable. Pull requests need a green CI and one maintainer's approval.
- Reviews are about the change, not the person. Reviewers explain why; authors may push back.
- Security problems go through [private reports](SECURITY.md), never public issues.
- We follow the [code of conduct](CODE_OF_CONDUCT.md).
- Your contribution is licensed under the [MIT license](LICENSE), like the rest.

Maintainers decide by discussion, and when that doesn't settle it, the lead maintainer
([@petroud](https://github.com/petroud)) does. People who contribute well and regularly are
invited to become maintainers. Releases are described in [RELEASING.md](RELEASING.md).
