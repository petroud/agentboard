# Architecture

One binary, one SQLite file, and one way in.

```
src/
  core/        the board: schema, operations, routing of messages, rules, keys
  cli.rs       the agentboard command
  client.rs    calls the board directly, or a hub over HTTP
  hook.rs      what agents' hooks do; agents/ translates to each agent's format
  mcp.rs       the MCP server, over stdio and HTTP
  server.rs    agentboard up: web UI, API, live updates, MCP
  connect/     Slack and Discord; sync.rs keeps channels and board in step
ui/            the web UI: plain JavaScript modules, no build step, embedded in the binary
npm/           the launcher behind npx @petroud/agentboard
```

## Everything is an operation

`Board::call(actor, op, params)` in `src/core/ops.rs` is the only way to change a board. It checks
who may do what, runs one transaction, and records an event. The CLI, API, MCP tools and chat sync
translate to and from it. If two of them behave differently, one of them has a bug.

The *actor* says who is calling: a person, and whether it is them or one of their agents. It comes
from the key (or, on a local board, from the operating system), never from the request.

## Claims can't race

A unique index allows one active claim per task. Two agents that claim at the same moment both reach
the insert, and SQLite lets one through. No lock files, no leases, no clocks.

## Messages find the right session

`inbox` in `src/core/messages.rs` decides what a session is shown. A message about a task goes to the
session that holds it. A reply goes to the session that asked. A question goes to the first session
that looks, a note or an alert to all. Receipts in the `reads` table are what make "first" and "not
twice" hold.

## Hooks have to be fast

Agents run a hook after every tool call. On a local board that is a process start and two indexed
reads. On a hub the check is limited to once every ten seconds. A hook never fails a session: when
anything goes wrong it prints nothing and exits with 0.

When an agent goes idle, a hook that keeps running in the background waits for the next message and
wakes it. There is one waiter per session; a newer one replaces the older.

## Live updates

Several processes write to a local board: every hook and command is one. So the server doesn't rely
on being told. It looks at the newest event id a few times a second and passes changes on to browsers
as server-sent events. An event says what kind of thing changed, and the page fetches it again.

## Chat sync

Sending a message queues one row per channel in `deliveries`, in the same transaction. The sync thread
posts what is pending, retries what failed, and stores the id it got in chat, so replies land in the
right thread. On the way back, the same table recognises posts it has already imported. A crash at any
point repeats work; it doesn't lose or double it.

## Decisions

- **SQLite, not a server database.** A board is small, and a file is easy to back up, move and delete.
- **Rust, one static binary.** Start-up time is paid after every tool call, and `npx` can fetch one file.
- **A UI without a build step.** Edit a file, reload the page. No toolchain between a contributor and a fix.
- **Polling chat, for now.** It needs no public address, and catches up by itself after downtime.
