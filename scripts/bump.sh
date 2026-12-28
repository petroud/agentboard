#!/bin/sh
# scripts/bump.sh [--dry-run] X.Y.Z
# Sets the version in Cargo.toml, Cargo.lock, npm/package.json, server.json and the plugin. It also
# turns the "Unreleased" section of CHANGELOG.md into X.Y.Z with today's date. A pre-release
# (X.Y.Z-rc.1) leaves the changelog alone. The script shows the changes. With --dry-run it writes none.
set -eu
cd "$(dirname "$0")/.."

fail() {
	echo "bump: $1" >&2
	exit 1
}

dry=''
if [ "${1:-}" = --dry-run ]; then
	dry=1
	shift
fi
version="${1:?usage: scripts/bump.sh [--dry-run] X.Y.Z}"
echo "$version" | grep -qE '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-(alpha|beta|rc)\.[0-9]+)?$' ||
	fail "\"$version\" is not a version like 0.2.0 or 0.2.0-rc.1"

temp="$(mktemp -d)"
trap 'rm -rf "$temp"' EXIT
plugin=plugins/agentboard/.claude-plugin/plugin.json
mkdir -p "$temp/npm" "$temp/$(dirname "$plugin")"

awk -v v="$version" '/^\[/ { on = $0 == "[package]" }
	on && !done && /^version *=/ { $0 = "version = \"" v "\""; done = 1 } { print }' Cargo.toml >"$temp/Cargo.toml"
awk -v v="$version" '/^name = / { on = $0 == "name = \"agentboard\"" }
	on && !done && /^version = / { $0 = "version = \"" v "\""; done = 1 } { print }' Cargo.lock >"$temp/Cargo.lock"
for file in npm/package.json "$plugin"; do
	awk -v v="$version" '!done && /^  "version":/ { $0 = "  \"version\": \"" v "\","; done = 1 } { print }' "$file" >"$temp/$file"
done

# The registry entry has the version twice: its own, and that of the npm package it points at.
awk -v v="$version" '/^ *"version":/ { sub(/"version": "[^"]*"/, "\"version\": \"" v "\"") } { print }' server.json >"$temp/server.json"

heading="## [$version] - $(date +%Y-%m-%d)"
case "$version" in
*-*) cp CHANGELOG.md "$temp/CHANGELOG.md" ;;
*)
	if grep -qF "## [$version]" CHANGELOG.md; then
		# Somebody already wrote the section for this version. Set only its date.
		awk -v v="$version" -v h="$heading" '$0 == "## [" v "]" { $0 = h } { print }' CHANGELOG.md >"$temp/CHANGELOG.md"
	else
		grep -q '^## \[Unreleased\]' CHANGELOG.md || fail 'CHANGELOG.md has no "## [Unreleased]" heading'
		# Add the new heading. Then change the links at the end: [Unreleased]: …/compare/vOLD...HEAD
		awk -v v="$version" -v h="$heading" '
			!done && /^## \[Unreleased\]/ { print; print "\n" h; done = 1; next }
			/^\[Unreleased\]: .*\/compare\/v.*\.\.\.HEAD$/ {
				url = $2; sub(/v[^\/]*$/, "", url)
				old = $2; sub(/.*\/compare\//, "", old); sub(/\.\.\.HEAD$/, "", old)
				print "[Unreleased]: " url "v" v "...HEAD"
				print "[" v "]: " url old "...v" v
				next
			}
			{ print }' CHANGELOG.md >"$temp/CHANGELOG.md"
	fi
	;;
esac

changed=''
for file in Cargo.toml Cargo.lock npm/package.json server.json "$plugin" CHANGELOG.md; do
	if ! diff -u "$file" "$temp/$file"; then
		changed=1
		[ -n "$dry" ] || cat "$temp/$file" >"$file"
	fi
done
[ -n "$changed" ] || echo "everything already says $version"
if [ -z "$dry" ]; then
	./scripts/release-notes.sh "$version" >/dev/null
	echo "Next: git switch -c release-$version && git commit -am 'Release $version'"
fi
