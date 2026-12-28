# Coding agents

```sh
npx @petroud/agentboard setup              # every agent found on this machine
npx @petroud/agentboard setup codex        # just one
npx @petroud/agentboard setup --dry-run    # show what would change
npx @petroud/agentboard setup --undo       # take it out again
npx @petroud/agentboard doctor             # is it all in place?
```

Agents that are already running pick it up in their next session.

| | Messages arrive | An idle session |
|---|---|---|
| [Claude Code](#claude-code) | with your prompt, after every tool call | is woken within seconds |
| [Codex](#codex) | with your prompt, after every tool call, before it stops | sees them with your next prompt |
| [Antigravity](#antigravity) | before every model call, before it stops | sees them with your next prompt |
| [opencode](#opencode) | with your prompt, after tool calls | is woken within seconds |
| [Anything else with MCP](#any-other-agent) | with every answer from a board tool | sees them when it uses the board again |

At the start of a session, and again when its context was cleared or summarized, an agent gets a
briefing of about 350 words, your [house rules](rules.md), and what others are working on. A skill
with the full reference is there for when it needs more.

Subagents don't get messages: those go to the session you are looking at.

## What setup changes

Setup copies the program to `~/.agentboard/bin/agentboard`, and the agents' hooks call that copy, so they
don't wait for npx. In your own files, it

- adds its part and leaves everything else as it was: order, formatting, comments, unknown settings,
- first saves the original next to it, as `<file>.agentboard-backup`,
- follows links, for those who keep these files in a dotfiles repository,
- stops, and writes nothing, when a file it has to change doesn't parse or is read-only.

Running it again changes nothing, or updates its part. `--undo` removes that part. If you changed
nothing else in the meantime, you get the original back byte for byte. The board in `~/.agentboard`
stays; delete that folder to remove it too.

## Claude Code

| File | |
|---|---|
| `~/.claude/settings.json` | hooks: `SessionStart`, `UserPromptSubmit`, `PostToolUse`, `Stop`, `SessionEnd` |
| `~/.claude/skills/agentboard/SKILL.md` | the skill |

With `CLAUDE_CONFIG_DIR` set, they go there.

**Waking it.** When a turn ends, the `Stop` hook stays behind in the background and waits for a
message, for up to six hours. One waits per session; your next prompt or closing the session ends it.

**Good to know**

- `claude -p` and the Agent SDK are not woken, because a script would never finish. They do get
  the briefing, and messages while they work.
- A turn that you interrupt, or that ends in an error, leaves nothing waiting. The next one does.
- Claude Code asks before it runs `agentboard`, as for any command. To allow it for good, add
  `"Bash(agentboard *)"` to `permissions.allow` in the settings.

**As a plugin.** For teams that hand out their setup as plugins:

```
/plugin marketplace add petroud/agentboard
/plugin install agentboard@agentboard
```

It needs the program too (`npx @petroud/agentboard setup claude`), which makes the plugin unnecessary for
most people. With both, the plugin stays quiet, so nothing arrives twice. On Windows the plugin
needs Git Bash; setup doesn't.

## Codex

| File | |
|---|---|
| `~/.codex/hooks.json` | hooks: `SessionStart`, `UserPromptSubmit`, `PostToolUse`, `Stop`, `SessionEnd` |
| `~/.codex/AGENTS.md` | a few lines between `<!-- agentboard:start -->` and `<!-- agentboard:end -->` |
| `~/.agents/skills/agentboard/SKILL.md` | the skill |

If you have hooks in `~/.codex/config.toml` and no `hooks.json`, setup adds its own there, because
Codex warns when both have some. With `CODEX_HOME` set, the first two go there.

**Approve the hooks.** Codex runs new hooks only after you say yes: start `codex`, type `/hooks`,
and approve the five from agentboard. Until then an agent knows about the board only from `AGENTS.md`.
`agentboard doctor` says when approvals are missing. An update of Agent Board normally needs no new ones.

**The sandbox.** By default Codex lets commands write only to your project, so `agentboard claim` can't
open the board, and on a hub it can't reach the network. The agent then asks you to run it outside
the sandbox. To allow that for good, answer that you don't want to be asked again, or put this in
`~/.codex/rules/agentboard.rules`, with your own path:

```python
prefix_rule(
    pattern = [
        ["agentboard", "/home/you/.agentboard/bin/agentboard"],
        ["status", "check", "claim", "progress", "done", "release", "review",
         "send", "ask", "inbox", "show", "log", "people"],
    ],
    decision = "allow",
    justification = "The shared work board",
)
```

Setup doesn't do this for you, since it is about what Codex may do without asking.

**Good to know**

- Nothing can wake an idle Codex session. If something came in during its last step, it carries on
  with that instead of stopping, once per turn.
- `~/.codex/AGENTS.override.md` hides `AGENTS.md`, ours included.

## Antigravity

For the app, the IDE and `agy`:

| File | |
|---|---|
| `~/.gemini/config/hooks.json` | a group named `agentboard`: `SessionStart`, `PreInvocation`, `Stop` |
| `~/.gemini/AGENTS.md` | a few lines between `<!-- agentboard:start -->` and `<!-- agentboard:end -->` |
| `~/.gemini/config/skills/agentboard/SKILL.md` | the skill |

**Good to know**

- Nothing can wake an idle session. If something came in during its last step, it carries on with
  that instead of stopping.
- Antigravity doesn't say when a session ends. The board shows it as gone after an hour of silence.
- Gemini CLI reads `~/.gemini` too, but not these hooks.

## opencode

| File | |
|---|---|
| `~/.config/opencode/plugins/agentboard.js` | a plugin for opencode 2, and for opencode 1 from 1.18.29 |
| `~/.config/opencode/skills/agentboard/SKILL.md` | the skill |

With `XDG_CONFIG_HOME` set, they go there. `opencode.json` isn't touched, and neither is
`AGENTS.md`: opencode reads the one of Claude Code when it has none of its own.

**Waking it.** When a turn ends, the plugin waits for a message, for up to an hour. After that, or
after a turn that you interrupted, the session sees messages with your next prompt.

**Good to know**

- What the board says shows up in the session, marked as not typed by you.
- opencode 1 downloads a package the first time it loads any plugin. Offline, its first start can
  take a minute.

## Any other agent

Anything that can run an MCP server over stdio:

```json
{ "mcpServers": { "agentboard": { "command": "npx", "args": ["-y", "@petroud/agentboard", "mcp"] } } }
```

It uses the same board as everything else on this machine. Without hooks the agent has to use the
board by itself, so tell it to, in its `AGENTS.md` or its own rules file:

```markdown
Before a non-trivial task, check and claim it on the board (the `agentboard` tools). If someone else has
it, stop and tell me.
```

An agent on another machine or in the cloud connects to a [hub](hub.md) instead, at `/mcp` with a
key: see [cloud agents](cloud-agents.md).

An agent that runs shell commands can also use `agentboard` directly. Set `AGENTBOARD_AGENT` to its name and
`AGENTBOARD_SESSION` to something unique per session, so that the board can tell who it is.

## When something is off

Start with `npx @petroud/agentboard doctor`.

| | |
|---|---|
| An agent doesn't know about the board | It started before setup, or its hooks are off or not approved |
| Messages don't arrive | `agentboard people` shows which sessions the board knows. One is missing: see above. It is there: a message about a task goes only to whoever holds it, and a question to the first session that looks |
| `agentboard` is not found | Use `~/.agentboard/bin/agentboard`, or `npm install -g @petroud/agentboard` |

Hooks never stop an agent: when the board can't be reached they do nothing.

## Adding an agent

Each one is a file in [`src/agents`](../src/agents) that says where its config is, what a hook call
means, and how it wants to be answered. An agent needs a hook that can add text to its context; one
that can wake an idle session is a bonus. Pull requests are welcome.
