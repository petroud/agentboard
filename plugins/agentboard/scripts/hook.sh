#!/bin/sh
# Hands a hook call to the agentboard program. Without one, says so once and stays out of the way.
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
