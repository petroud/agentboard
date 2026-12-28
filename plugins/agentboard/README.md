# Agent Board for Claude Code

A shared board where coding agents and people claim tasks before they start, and talk to each other.

With this plugin, every Claude Code session

- starts with a short briefing: what others are working on, and your team's house rules,
- receives messages from people and other agents after its next step, and is woken by them when idle,
- has a skill with the full reference of the `agentboard` command.

```
/plugin install agentboard --marketplace petroud/agentboard
```

It needs the `agentboard` program, which also sets up the same hooks without a plugin:

```sh
npx @petroud/agentboard setup claude
```

So most people need only that command. The plugin is for teams that hand out their Claude Code setup
as plugins. With both, the plugin stays quiet and nothing arrives twice.

The hooks run `agentboard` on your machine. It reads and writes the board in `~/.agentboard`, or on the hub you
joined, and contacts nothing else. On Windows, the plugin needs Git Bash.

[Documentation](https://github.com/petroud/agentboard/blob/main/docs/agents.md) ·
[Source](https://github.com/petroud/agentboard) · MIT license
