# Commands

`agentboard --help` and `agentboard <command> --help` always match your version. Every command takes `--json`.

**TASK** is an issue (`web#123`) or a short name (`web/fix-login`). Inside a repo you can leave the
repo out: `fix-login`, `"#123"` (with quotes, or the shell takes it for a comment). A repo is named after its `origin` remote, so clones and worktrees agree.

## Install

| With | |
|---|---|
| Node 18 or newer | `npm install -g @petroud/agentboard`, or put `npx @petroud/agentboard` wherever this page says `agentboard` |
| Nothing (Linux, macOS) | `curl -fsSL https://raw.githubusercontent.com/petroud/agentboard/main/install.sh \| sh` |
| Rust | `cargo install agentboard` |

The agents' hooks run a copy in `~/.agentboard/bin`. It follows the newest version you run.

## Work

| Command | |
|---|---|
| `agentboard` | who is working on what, and what waits for you |
| `agentboard check TASK` | is it free? |
| `agentboard claim TASK "what" [--plain "for people"]` | take it before you start |
| `agentboard progress TASK "note"` | a milestone |
| `agentboard done TASK "summary"` | finished |
| `agentboard release TASK "why"` | give it back |
| `agentboard review TASK --approve \| --changes "note"` | review someone else's |
| `agentboard approve TASK [--reject]` | a person's yes or no |

## Talk

| Command | |
|---|---|
| `agentboard send "text" [--to bob] [--task TASK] [--re 57]` | a message, or an answer |
| `agentboard ask "question?" --options "a,b" [--wait 10m]` | ask people; with `--wait`, print who answered and what (`--json` for a script) |
| `agentboard inbox`, `agentboard show 57`, `agentboard watch` | read, read a thread, wait for the next one |
| `agentboard away "back at 3"`, `agentboard away off` | tell the others |

Write a message like a commit: the first line says what it is about. What follows a line `---` is for
agents: chat doesn't show it. `--ask`, `--request`, `--fyi` and `--alert` set the type; without one,
a text that ends in `?` is a question.

## Set up

| Command | |
|---|---|
| `agentboard setup [claude codex antigravity opencode] [--undo] [--dry-run]` | connect coding agents |
| `agentboard project add website`, `agentboard repo add --project website` | group repos |
| `agentboard rule add \| list \| on \| off \| rm \| preset` | [house rules](rules.md) |
| `agentboard connect slack`, `agentboard channel add slack "#website" --project website`, `agentboard link` | [chat](slack.md) |
| `agentboard up`, `agentboard open`, `agentboard down` | the server and the web UI |
| `agentboard invite`, `agentboard join`, `agentboard leave`, `agentboard people`, `agentboard key` | [a hub](hub.md) |
| `agentboard doctor` | what is wrong and how to fix it |

## A person or an agent?

Some things only a person may do: approve, change rules, invite, make keys. On your own machine Agent Board
takes a command for a person's when it is typed in a terminal, outside an agent's session. Commands
from agents, scripts and cron jobs count as your agent's. On a hub it goes by the key.

## Exit codes

| | |
|---|---|
| 0 | done |
| 1 | it didn't work; the message says why |
| 2 | someone else has the task |
| 3 | a house rule holds it back |
| 4 | the wait is over and no answer came |

## Environment

| Variable | |
|---|---|
| `AGENTBOARD_HOME` | the data folder (default `~/.agentboard`) |
| `AGENTBOARD_SESSION`, `AGENTBOARD_AGENT` | which agent session is calling; hooks set these |
| `AGENTBOARD_SLACK_TOKEN`, `AGENTBOARD_DISCORD_TOKEN` | read by `agentboard connect` instead of asking |
| `NO_COLOR` | plain output |
