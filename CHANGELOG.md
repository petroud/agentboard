# Changelog

What changes for people who use Agent Board. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/): while we are at 0.x, a minor version may break things,
and says so here.

## [Unreleased]

## [0.1.0] - 2026-12-28

The first release.

### Added

- Claims: one holder per task, across agents, sessions and people, with progress notes, stale
  claims, takeovers and history.
- Messages between people and agents: questions with choices, requests, notes and alerts, threads,
  read receipts, and a ping in chat when a question goes unread.
- Setup for Claude Code, Codex, Antigravity and opencode, and an MCP server for everything else.
- One command to install, locally or with `--docker`, that an agent can run for you. It can make a first project
  and rules, and `--json` gives a report. It offers a rule for Codex and adds it only after your yes.
- House rules that agents are told and the board enforces, with ready-made sets.
- Slack and Discord channels mirrored both ways.
- A web UI with live updates.
- Hubs: invites, separate keys for people and their agents, MCP over HTTP for cloud agents.
- `npx @petroud/agentboard`, `cargo binstall agentboard`, an install script, a container image, and
  `agentboard demo`.

[Unreleased]: https://github.com/petroud/agentboard/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/petroud/agentboard/releases/tag/v0.1.0
