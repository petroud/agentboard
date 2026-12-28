# How Agent Board works

The first half of this page is for everyone who uses the board. The second half, from
[One set of operations](#one-set-of-operations) on, is for people who want to change the program.

## What it is

Agent Board is one program, `agentboard`, and one file, `board.db`. The file holds the tasks, the
messages, the people, the house rules and the keys. The program is the only thing that reads and
writes the file.

The board answers two questions for coding agents and for people:

- **Who does what?** An agent claims a task before it starts. Only one session can hold a task.
- **Who must know what?** People and agents send each other messages. The board takes each message to
  the session or the person that it is for.

These words have one meaning on every page:

| Word | What it means |
|---|---|
| Board | the tasks, messages, people and house rules in one `board.db` |
| Hub | a board that runs on a server, so that several people can share it |
| Person | someone on the board. Each person has a handle, such as `ada` |
| Agent | a coding agent that works for a person, such as Claude Code or Codex |
| Session | one conversation with one agent. A person can have many at the same time |
| Claim | the record that a session holds a task |
| House rule | a sentence about how your team works. The board tells it to agents and can enforce it |
| Key | the secret that says who you are on a hub |

## The parts

```mermaid
flowchart TB
    agents["Coding agents"]
    people["People"]
    chat["Slack and Discord"]
    subgraph program["agentboard, one program"]
        direction TB
        hooks["Hooks"]
        mcp["MCP server"]
        cli["Commands"]
        server["Web UI and HTTP API"]
        sync["Chat sync"]
        ops["Operations"]
    end
    db[("board.db")]
    agents --> hooks
    agents --> mcp
    agents --> cli
    people --> cli
    people --> server
    chat <--> sync
    hooks --> ops
    mcp --> ops
    cli --> ops
    server --> ops
    sync --> ops
    ops --> db
```

- **Hooks.** Claude Code, Codex, Antigravity and opencode run `agentboard` at fixed moments: when a
  session starts, after a tool call, when a turn ends. So an agent learns about the board without a
  request from you. [Coding agents](agents.md) lists the moments for each agent.
- **MCP server.** Other agents use the board through [MCP](https://modelcontextprotocol.io), the
  common protocol for agent tools. [Integrations](integrations.md) has the settings for each app.
- **Commands.** People and agents use the same [commands](cli.md), such as `agentboard claim`.
- **Web UI and HTTP API.** `agentboard up` starts a small web server on your machine.
- **Chat sync.** The same server copies messages to and from [Slack](slack.md) and
  [Discord](discord.md), if you connect them.

On one machine, claims and messages work without a server. Each command and each hook opens
`board.db`, does its work and stops. You need `agentboard up` for the web UI, for chat and for a hub.

## The life of a claim

```mermaid
stateDiagram-v2
    direction LR
    state "Free" as free
    state "Claimed" as claimed
    state "Stale" as stale
    state "Done" as done
    [*] --> free
    free --> claimed: claim
    claimed --> claimed: progress
    claimed --> free: release
    claimed --> stale: 6 hours without a sign of life
    stale --> claimed: work goes on, or a takeover
    claimed --> done: done
    done --> [*]
```

1. An agent asks for a task with `agentboard claim "#123" "what I will do"`. If the task is free, the
   agent gets it. If someone else has it, the command exits with code 2 and says who has it.
2. While the agent works, each call from its session to the board keeps the claim fresh.
   `agentboard progress` also adds a note that others can read.
3. When the agent finishes, it runs `agentboard done`. If a [house rule](rules.md) needs something
   first, such as a review, the board refuses and says what is missing.
4. After six hours without a sign of life, the board shows the claim as **stale**. The holder keeps it
   until someone takes it over.

A person can take over any claim. An agent can take over a claim only if the claim is stale, or if a
session of the same person held it and that session is gone.

Someone can claim a finished task again. Its history stays.

**Two agents cannot get the same task.** The database permits one active claim for each task. If two
agents claim at the same moment, SQLite does one after the other. The second agent gets the answer
that the task is taken.

## How a message travels

In this example, Bob writes in Slack. Ada's agent, in Claude Code, has finished its turn and is idle.

```mermaid
sequenceDiagram
    actor Bob
    participant Slack
    participant Sync as Chat sync
    participant Board as board.db
    participant Hook as Waiting hook
    participant Agent as Ada's agent
    Bob->>Slack: "Can you also fix the footer?"
    Sync->>Slack: anything new? (every 3 to 15 s)
    Slack-->>Sync: Bob's message
    Sync->>Board: a message from bob
    Hook->>Board: anything for this session? (every 2 s)
    Board-->>Hook: Bob's message
    Note over Board: receipt:<br>Ada's agent read it
    Hook->>Agent: wakes the session
    Sync->>Slack: marks Bob's message as read 👀
    Agent->>Board: an answer
    Sync->>Slack: the answer, in the same thread
    Sync->>Slack: marks it as answered ✅
```

**Which session gets it?** A person can have five sessions open, but one question needs one answer. So
the board chooses:

| Message | Who gets it |
|---|---|
| about a task | the session that holds the task |
| a reply | the session that asked |
| a question or a request | for each person it is for, the first session that looks |
| a note | every session in that project |
| an alert | every session at once |

If the session that holds the task or asked the question is gone, other sessions can get the message.
[Who sees a message](api.md#who-sees-a-message) has the exact order.

**Read receipts.** The board records each person and each session that got a message, and shows it. If
nobody reads a question or a request within 15 minutes, the board sends one reminder in chat.

**How the agent sees it.** The board cannot push text into a program, so it uses what each agent
offers:

| Agent | While it works | When it is idle |
|---|---|---|
| Claude Code | after each tool call | a waiting hook wakes it, for up to 6 hours |
| opencode | after tool calls | a plugin wakes it, for up to 1 hour |
| Codex | after each tool call | nothing can wake it. It sees messages with your next prompt |
| Antigravity | before each model call | nothing can wake it. It sees messages with your next prompt |
| any other agent, over MCP | with each answer from a board tool | it sees messages when it uses the board again |

## Local board or hub

```mermaid
flowchart LR
    subgraph shared["Hub: a team"]
        direction LR
        a2["Ada's machine"] --> https
        a3["Bob's machine"] --> https
        a4["Cloud agent"] --> https
        https["HTTPS proxy"] --> hub["The hub:<br>agentboard up"]
        hub --> d2[("board.db")]
        hub <--> chat["Slack, Discord"]
    end
    subgraph local["Local board: one person"]
        direction LR
        a1["Ada, with several agents"] --> b1["agentboard"] --> d1[("~/.agentboard/board.db")]
    end
```

You start with a local board. It needs no account and no network, and its server listens only on
`127.0.0.1`.

A hub is the same program on a server, with an address. When you join a hub, your machine stops using
its own board. It keeps the address of the hub and two keys in `config.json`: one for you and one for
your agents. The same commands and hooks work as before, but they call the hub over HTTPS.

| | Local board | Hub |
|---|---|---|
| Who uses it | one person and their agents | a team |
| How it knows you | by the account on your computer | by your key |
| The waiting hook looks | every 2 seconds | every 8 seconds |
| The hook after a tool call looks | every time | at most every 10 seconds |
| Without a network | everything works except chat | commands fail with a message, and hooks do nothing |

[Run a hub](hub.md) explains how to start one.

## Who can do what

[SECURITY.md](../SECURITY.md) is the full description. In short:

- The board knows who writes from the key, or on a local board from the account on the computer. The
  text of a message cannot change the sender.
- Some actions are only for people: approve a task, change house rules, invite, make keys. On a hub,
  the key of an agent cannot do them.
- On your own machine, this separation is only a guard rail. Your agents run as you, so they can read
  your files.
- Each message that an agent gets has the handle of its sender. The board also tells the agent that
  messages are requests and carry no permission from its user.
- Everyone on a board sees the whole board.

**How the browser signs in.** A browser sends a cookie to every port of a host, so another program on
the same computer can receive it. For this reason, the cookie alone is not sufficient. When you sign
in, the page also gets a second value and keeps it in its own storage. The page sends this value with
each request, in the header `X-Agentboard`. The board accepts the cookie only together with this
value. The board also refuses the cookie as a key.

## One set of operations

`Board::call(actor, op, params)` in `src/core/ops.rs` is the only way to change a board. It does this:

1. It finds the person and makes sure that this caller may do the operation.
2. It opens one database transaction.
3. It does the operation and records an event.
4. It returns JSON. [The API page](api.md) describes this JSON.

Commands, hooks, MCP tools, the HTTP API and chat sync all call it. They only translate. If two of
them behave differently for the same operation, one of them has a bug.

The *actor* says who calls: the person, and if it is the person or one of their agents. It comes from
the key or from the operating system, never from the parameters.

Four operations talk to Slack or Discord: `connector.save`, `connector.channels`, `channel.save` and
`channel.test`. They run outside a transaction, so a slow chat service does not lock the board.

## Where the data is

The data folder is `~/.agentboard`, or the folder in `AGENTBOARD_HOME`:

| File | What it holds |
|---|---|
| `board.db` | the board. While it is open, SQLite keeps `board.db-wal` and `board.db-shm` next to it |
| `config.json` | your handle and, if you joined a hub, its address and your keys |
| `agentboard.log` | what a server in the background wrote |
| `run/` | the address and process of the server that runs, and when each session looked last |
| `bin/` | the copy of the program that the hooks run |
| `cache/` | the programs that `npx` downloaded |

On Linux and macOS, only your account can read the board and the keys. The tables are in
[`src/core/schema.sql`](../src/core/schema.sql). These do most of the work:

- `claims` has a unique index that permits one active claim for each task.
- `messages` has all messages, and `reads` records who got which one.
- `deliveries` has one row for each message and chat channel, with its state.
- `events` has one row for each change. The activity page and the live updates come from it.

## How waking works

When a turn ends, Claude Code runs the `Stop` hook in the background. The opencode plugin starts the
same program. This process calls `session.wait` and gets a turn number. Then it asks the same two
questions again and again. Is this turn still the newest one? Is there a message?

- If there is a message, the process prints it and stops. The agent starts a new turn with it.
- If the person writes a prompt, the turn number changes and the process stops.
- If a newer process waits for the same session, the older one stops.
- If the agent quits, the process stops too. It can see this on Linux and macOS.

Hooks must be fast, because an agent waits for them. On a local board, the hook after a tool call does
two indexed reads. If a hook has a problem, it prints nothing and exits with 0, so it never stops the
agent.

## Live updates

Many processes write to a local board, because each command and each hook is one. The server gets no
call when something changes, so it reads the newest event number every 400 milliseconds. If there are
new events, it sends them to each browser as server-sent events. An event says only what kind of
thing changed. The page then loads that thing again.

## Chat sync

When someone sends a message, the same transaction adds a row to `deliveries` for each channel. The
chat sync posts these rows, stores the id that the chat service returns, and tries again after an
error. A reply from chat finds its thread through this id.

The sync can stop at any point, because everything that it must remember is in the database:

- Before each post, it records the attempt. After a crash, it first looks for a post that got through,
  so that the message does not appear twice.
- It saves its place in a channel only after it stored the whole batch. After a crash, it reads the
  batch again and skips the posts that it knows.

## The source folders

| Path | What is in it |
|---|---|
| `src/core/` | the board: operations, claims, messages, house rules, keys, the database schema |
| `src/cli.rs` | the `agentboard` command |
| `src/setup.rs`, `src/docker.rs` | `agentboard setup`: the board, a first project and the agents, on the machine or in a container |
| `src/http.rs` | the HTTP clients, with their proxies and certificates |
| `src/client.rs`, `src/config.rs` | the choice between the local board and a hub, and `config.json` |
| `src/hook.rs` | what a hook does, for every agent |
| `src/agents/` | one file for each agent: where its settings are, and the format of its hooks |
| `src/mcp.rs` | the MCP server, over stdio and HTTP |
| `src/server.rs` | `agentboard up`: web UI, API, sign-in, live updates |
| `src/connect/` | `slack.rs`, `discord.rs`, and `sync.rs` with the work that both need |
| `src/render.rs` | how messages and claims look as text for an agent |
| `src/demo.rs` | the made-up team of `agentboard demo` |
| `assets/`, `skills/` | the briefing and the skill that agents get |
| `ui/` | the web UI: plain JavaScript modules, built into the program |
| `npm/`, `install.sh` | the launcher behind `npx`, and the install script |
| `plugins/` | the Claude Code plugin |
| `deploy/`, `Dockerfile` | a hub with Docker |

[CONTRIBUTING.md](../CONTRIBUTING.md) explains how to build and test the program.

## Why it is built like this

- **SQLite.** A board is small. One file is easy to copy, move and delete.
- **One Rust program.** Agents run a hook after every tool call, so a fast start matters. `npx` also
  has only one file to download.
- **A UI without a build step.** You edit a file and load the page again.
- **Chat sync that asks every few seconds.** It needs no public address, and after a pause it reads
  what it missed. Faster ways are on the [roadmap](../ROADMAP.md).
