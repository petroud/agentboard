# Contributing

Thank you for your help. Bug reports, connectors, support for more agents, clearer docs and better wording
are all welcome.

## Set up

You need git and Rust 1.88 or newer. You need Node 18 or newer only to work on the npm launcher.

```sh
git clone https://github.com/petroud/agentboard && cd agentboard
cargo run -- demo
```

The demo is a board with a made-up team in a temporary folder. It does not touch your own board in
`~/.agentboard`.

To work on the web UI without a new build each time, let the program read the files from `ui/`. Then reload
the page to see a change:

```sh
AGENTBOARD_UI_DIR=ui cargo run -- demo
```

Other commands can write to your own board. Before you run them, set `AGENTBOARD_HOME` to an empty folder.

## Find your way

[docs/architecture.md](docs/architecture.md) explains how the parts work together. Every change to the
board goes through one function, `Board::call` in `src/core`. The CLI, the web UI, MCP, the hooks and the
chat sync are thin layers over it. [docs/api.md](docs/api.md) is the contract between them.

## Before you open a pull request

Run these checks:

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release && scripts/smoke.sh      # needs curl and jq
npm test --prefix npm                          # only if you changed npm/
node scripts/check-docs.mjs                    # only if you changed a page of the docs
```

- **One goal per pull request.** If you find something else on the way, open an issue for it.
- **A bug fix starts with a test that fails.** New behaviour comes with tests. They also cover what the new
  code must refuse.
- **The title says what changes for people**, in plain words. "Search no longer misses renamed tasks" is
  better than "fix(core): refactor lookup".
- **Users notice the change?** Add a line under *Unreleased* in [CHANGELOG.md](CHANGELOG.md).
- **Talk to us first** about a new dependency, a new table or a change to `docs/api.md`. An issue is enough.
  Agent Board stays one small binary, and a "no" is easier to hear before you do the work.

You can use a coding agent. This project is about them. You are responsible for what you submit, so read it,
run it, and be ready to explain it.

## Good places to start

- **A connector** for another chat tool, such as Teams, Mattermost or Telegram. Implement the `Connector`
  trait in `src/connect/mod.rs`. `slack.rs` is the example, and `sync.rs` does the hard part.
- **Another coding agent.** Its hooks need one file in `src/agents`. `scripts/try-agents.mjs` runs the
  real agents with a scripted model, so a test needs no account. An agent without hooks can use
  `agentboard mcp` today.
- **An app that speaks MCP.** If you connected one that is not in [docs/integrations.md](docs/integrations.md),
  add its settings and say which version you tried.
- **Pictures.** If you changed the web UI, `scripts/screenshots.py` takes the pictures of the docs again.
- **Words.** If a message confused you, that is a bug.

## Project rules

- `main` is always ready to release. A pull request needs a green CI and the approval of one maintainer.
- Reviews are about the change and never about the person. Reviewers explain why. Authors may disagree.
- Report a security problem [in private](SECURITY.md), never in a public issue.
- We follow the [code of conduct](CODE_OF_CONDUCT.md).
- Your contribution has the same [MIT license](LICENSE) as the rest. You can add yourself to [AUTHORS](AUTHORS).

Maintainers decide by discussion. If they do not agree, the lead maintainer
([@petroud](https://github.com/petroud)) decides. We invite people who contribute well and often to become
maintainers. [RELEASING.md](RELEASING.md) describes the releases.
