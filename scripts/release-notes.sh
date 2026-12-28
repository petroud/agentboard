#!/bin/sh
# scripts/release-notes.sh X.Y.Z
# Checks that Cargo.toml, Cargo.lock, npm/package.json, server.json and the plugin all say X.Y.Z.
# Then it prints the section of X.Y.Z in CHANGELOG.md. A pre-release (X.Y.Z-rc.1) uses the section of X.Y.Z, or else "Unreleased".
set -eu
cd "$(dirname "$0")/.."

fail() {
	echo "release-notes: $1" >&2
	exit 1
}

version="${1:?usage: scripts/release-notes.sh X.Y.Z}"
version="${version#v}"

is() {
	[ "$2" = "$version" ] || fail "$1 says ${2:-nothing}, not $version (run scripts/bump.sh $version)"
}
is Cargo.toml "$(awk -F '"' '/^\[/ { on = $0 == "[package]" } on && /^version *=/ { print $2; exit }' Cargo.toml)"
is Cargo.lock "$(awk -F '"' '/^name = / { on = $2 == "agentboard" } on && /^version = / { print $2; exit }' Cargo.lock)"
for file in npm/package.json server.json plugins/agentboard/.claude-plugin/plugin.json; do
	is "$file" "$(awk -F '"' '/^  "version":/ { print $4; exit }' "$file")"
done

section() {
	awk -v wanted="$1" '
		/^## / { if (on) exit; name = $2; gsub(/[][]/, "", name); sub(/^v/, "", name); on = name == wanted; next }
		/^\[(Unreleased|[0-9][^]]*)\]: / { next } # the compare links at the end of the file
		on && (/[^ ]/ || text) { print; text = 1 }
	' CHANGELOG.md
}
notes="$(section "$version")"
case "$version" in
*-*)
	[ -n "$notes" ] || notes="$(section "${version%%-*}")"
	[ -n "$notes" ] || notes="$(section Unreleased)"
	;;
esac
[ -n "$notes" ] || fail "CHANGELOG.md has nothing under \"## [$version]\""
printf '%s\n' "$notes"
