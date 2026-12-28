#!/bin/sh
# Passes a hook call of Claude Code to the agentboard program.
#
# If the program is not installed, the first session gets one message that says how to install it. The file
# setup-hint records that. After that, the script does nothing.

# This tells the program that the plugin runs the hook. The program then does nothing if `agentboard setup` added
# hooks of its own, because otherwise every message arrives twice.
AGENTBOARD_PLUGIN=1
export AGENTBOARD_PLUGIN
agentboard="${AGENTBOARD_HOME:-$HOME/.agentboard}/bin/agentboard"
[ -x "$agentboard" ] || agentboard="$(command -v agentboard)" || {
	said="${CLAUDE_PLUGIN_DATA:-}/setup-hint"
	[ "${1:-}" != wait ] && [ -d "${CLAUDE_PLUGIN_DATA:-}" ] && [ ! -e "$said" ] || exit 0
	grep -q '"SessionStart"' && : >"$said" &&
		echo '{"systemMessage": "The Agent Board plugin needs the agentboard program. In a terminal, run: npx @petroud/agentboard setup claude"}'
	exit 0
}
exec "$agentboard" hook claude "$@"
