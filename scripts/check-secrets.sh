#!/bin/sh
# Fails if a file contains something that looks like a real token. It prints the file and the line number,
# and never the token.
set -eu
cd "$(dirname "$0")/.."

slack='xox[abp]-[0-9]|xapp-[0-9]'
discord='[MNO][A-Za-z0-9_-]{23,27}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,}'
agentboard='agentboard_[A-Za-z0-9_-]{43}'

status=0
found="$(git grep --untracked -InE "$slack|$discord|$agentboard")" || status=$?
[ "$status" -le 1 ] || exit "$status"
if [ -n "$found" ]; then
	echo 'These lines look like they hold a real token. Revoke it, then remove it:' >&2
	echo "$found" | cut -d : -f 1,2 >&2
	exit 1
fi
