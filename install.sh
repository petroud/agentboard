#!/bin/sh
# Installs the `agentboard` program on Linux and macOS:
#
#   curl -fsSL https://raw.githubusercontent.com/petroud/agentboard/main/install.sh | sh
#
# AGENTBOARD_VERSION        a version such as 0.1.0 (default: the latest release)
# AGENTBOARD_INSTALL_DIR    where to put it (default: ~/.local/bin)
# AGENTBOARD_DOWNLOAD_BASE  a mirror of https://github.com/petroud/agentboard/releases
#
# The script never uses sudo. It installs the program only if the archive matches the release's SHA256SUMS.

set -eu

fail() {
	printf 'agentboard: %s\n' "$1" >&2
	exit 1
}

# fetch URL FILE    downloads URL to FILE
fetch() {
	if command -v curl >/dev/null 2>&1; then
		curl -fsSL --connect-timeout 30 --retry 2 -o "$2" "$1"
	elif command -v wget >/dev/null 2>&1; then
		wget -q -O "$2" "$1"
	else
		fail 'this needs curl or wget'
	fi || fail "could not download $1"
}

sha256() {
	if command -v sha256sum >/dev/null 2>&1; then
		sha256sum "$1"
	elif command -v shasum >/dev/null 2>&1; then
		shasum -a 256 "$1"
	else
		fail 'this needs sha256sum or shasum, to check the download'
	fi | cut -d ' ' -f 1
}

# All the work is in this function, and the last line of the script calls it. So if the download of the script
# stops halfway, the shell runs nothing.
main() {
	case "$(uname -s)" in
	Linux) os=unknown-linux-musl ;;
	Darwin) os=apple-darwin ;;
	MINGW* | MSYS* | CYGWIN*) fail 'on Windows, run "npx @petroud/agentboard" or take the zip from https://github.com/petroud/agentboard/releases' ;;
	*) fail "there is no ready-made binary for $(uname -s). Build it with: cargo install --locked --git https://github.com/petroud/agentboard" ;;
	esac
	case "$(uname -m)" in
	x86_64 | amd64) cpu=x86_64 ;;
	arm64 | aarch64) cpu=aarch64 ;;
	*) fail "there is no ready-made binary for $(uname -m). Build it with: cargo install --locked --git https://github.com/petroud/agentboard" ;;
	esac

	archive="agentboard-$cpu-$os.tar.gz"
	base="${AGENTBOARD_DOWNLOAD_BASE:-https://github.com/petroud/agentboard/releases}"
	base="${base%/}"
	if [ -n "${AGENTBOARD_VERSION:-}" ]; then
		release="$base/download/v${AGENTBOARD_VERSION#v}"
	else
		release="$base/latest/download"
	fi
	if [ -z "${AGENTBOARD_INSTALL_DIR:-}" ] && [ -z "${HOME:-}" ]; then
		fail 'HOME is not set. Say where to install with AGENTBOARD_INSTALL_DIR'
	fi
	dir="${AGENTBOARD_INSTALL_DIR:-$HOME/.local/bin}"

	temp="$(mktemp -d)"
	new=''
	trap 'rm -rf "$temp" ${new:+"$new"}' EXIT
	trap 'exit 1' HUP INT TERM

	echo "Downloading $release/$archive"
	fetch "$release/SHA256SUMS" "$temp/SHA256SUMS"
	fetch "$release/$archive" "$temp/$archive"
	expected="$(awk -v name="$archive" '$2 == name { print $1 }' "$temp/SHA256SUMS")"
	[ -n "$expected" ] || fail "SHA256SUMS has no line for $archive, so nothing was installed"
	actual="$(sha256 "$temp/$archive")"
	[ "$actual" = "$expected" ] || fail "the download does not match its checksum, so nothing was installed
  expected $expected
  got      $actual"

	tar -xzf "$temp/$archive" -C "$temp" agentboard
	mkdir -p "$dir" || fail "could not create $dir. Choose another folder with AGENTBOARD_INSTALL_DIR"
	# Copy the file into the same folder first and then rename it. So an agentboard that runs now is not disturbed.
	new="$dir/.agentboard.$$"
	cp "$temp/agentboard" "$new" || fail "could not write to $dir. Choose another folder with AGENTBOARD_INSTALL_DIR"
	chmod 755 "$new"
	mv -f "$new" "$dir/agentboard"

	installed="$("$dir/agentboard" --version)" || fail "$dir/agentboard was installed but does not run on this system"
	echo "Installed $installed to $dir/agentboard"
	case ":$PATH:" in
	*":$dir:"*) echo 'Start with: agentboard setup' ;;
	*)
		echo
		echo "$dir is not on your PATH. Add this line to your shell's profile:"
		echo "  export PATH=\"$dir:\$PATH\""
		;;
	esac
}

main "$@"
