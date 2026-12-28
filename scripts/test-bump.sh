#!/bin/sh
# Tests bump.sh and release-notes.sh on a small example project in a temporary folder.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
temp="$(mktemp -d)"
trap 'rm -rf "$temp"' EXIT
plugin=plugins/agentboard/.claude-plugin
mkdir -p "$temp/scripts" "$temp/npm" "$temp/$plugin"
cp "$here/bump.sh" "$here/release-notes.sh" "$temp/scripts/"
cd "$temp"

printf '[package]\nname = "agentboard"\nversion = "0.1.0"\n\n[dependencies.serde]\nversion = "1"\n' >Cargo.toml
printf '[[package]]\nname = "adler"\nversion = "0.1.0"\n\n[[package]]\nname = "agentboard"\nversion = "0.1.0"\n\n[[package]]\nname = "zed"\nversion = "0.1.0"\n' >Cargo.lock
printf '{\n  "name": "@petroud/agentboard",\n  "version": "0.1.0",\n  "x": { "version": "0.1.0" }\n}\n' >npm/package.json
printf '{\n  "name": "agentboard",\n  "version": "0.1.0",\n  "license": "MIT"\n}\n' >"$plugin/plugin.json"
printf '{\n  "name": "io.x/agentboard",\n  "version": "0.1.0",\n  "packages": [\n    {\n      "version": "0.1.0",\n      "x": 1\n    }\n  ]\n}\n' >server.json
printf '# Changelog\n\n## [Unreleased]\n\n### Added\n\n- Rules\n\n## [0.1.0]\n\n- First\n\n[Unreleased]: https://x.test/compare/v0.1.0...HEAD\n[0.1.0]: https://x.test/tag/v0.1.0\n' >CHANGELOG.md

expect() {
	[ "$2" = "$3" ] || {
		printf 'FAILED: %s\nexpected: %s\ngot:      %s\n' "$1" "$2" "$3" >&2
		exit 1
	}
}
refuses() {
	if "$@" >/dev/null 2>&1; then
		echo "FAILED: should have been refused: $*" >&2
		exit 1
	fi
}
count() { cat Cargo.toml Cargo.lock npm/package.json server.json "$plugin/plugin.json" | grep -cF "$1" || true; }

before="$(cat Cargo.toml Cargo.lock npm/package.json server.json "$plugin/plugin.json" CHANGELOG.md)"
./scripts/bump.sh --dry-run 0.2.0 >/dev/null
expect 'a dry run changes nothing' "$before" "$(cat Cargo.toml Cargo.lock npm/package.json server.json "$plugin/plugin.json" CHANGELOG.md)"
for bad in 1 v0.2.0 0.2 0.2.0.1 00.2.0 0.2.0-x '0.2.0 '; do refuses ./scripts/bump.sh "$bad"; done

./scripts/bump.sh 0.1.0 >/dev/null
expect 'a heading without a date gets one' "## [0.1.0] - $(date +%Y-%m-%d)" "$(grep -F '## [0.1.0]' CHANGELOG.md)"
expect 'notes leave the links out' '- First' "$(./scripts/release-notes.sh 0.1.0)"

./scripts/bump.sh 0.2.0-rc.1 >/dev/null
expect 'a pre-release is set in five files' 6 "$(count 0.2.0-rc.1)"
expect 'a pre-release uses the unreleased notes' "$(printf '### Added\n\n- Rules')" "$(./scripts/release-notes.sh v0.2.0-rc.1)"

./scripts/bump.sh 0.2.0 >/dev/null
expect 'the release is set in five files' 6 "$(count '"0.2.0"')"
expect 'other packages keep their version' 3 "$(count '"0.1.0"')"
expect 'the changelog has the new heading' "## [Unreleased]

## [0.2.0] - $(date +%Y-%m-%d)

### Added" "$(sed -n 3,7p CHANGELOG.md)"
expect 'notes of the release' "$(printf '### Added\n\n- Rules')" "$(./scripts/release-notes.sh 0.2.0)"
expect 'the links at the end follow' "[Unreleased]: https://x.test/compare/v0.2.0...HEAD
[0.2.0]: https://x.test/compare/v0.1.0...v0.2.0
[0.1.0]: https://x.test/tag/v0.1.0" "$(tail -n 3 CHANGELOG.md)"
after="$(cat CHANGELOG.md)"
./scripts/bump.sh 0.2.0 >/dev/null
expect 'bumping twice changes nothing more' "$after" "$(cat CHANGELOG.md)"

refuses ./scripts/release-notes.sh 0.1.0
refuses ./scripts/bump.sh 0.3.0
echo 'bump.sh and release-notes.sh: ok'
