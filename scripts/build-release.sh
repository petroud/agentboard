#!/bin/sh
# scripts/build-release.sh [folder]
# Builds the five archives of a release and SHA256SUMS on one Linux machine, for when GitHub's machines
# are not available. The folder is dist/ if you don't name one.
# It needs rustup, python3, zig and cargo-zigbuild: pip install cargo-zigbuild ziglang
# RELEASING.md, "Release from your own machine", says what to do with the result.
set -eu
cd "$(dirname "$0")/.."

dist="${1:-dist}"
mkdir -p "$dist"
dist="$(cd "$dist" && pwd)"
if [ -n "$(ls "$dist")" ]; then
	echo "build-release: $dist is not empty" >&2
	exit 1
fi

linux='x86_64-unknown-linux-musl aarch64-unknown-linux-musl'
mac='x86_64-apple-darwin aarch64-apple-darwin'
windows=x86_64-pc-windows-gnu
# Without this, the Mac programs ask for the newest macOS.
export MACOSX_DEPLOYMENT_TARGET=11.0

set --
for target in $linux $mac $windows; do
	rustup target add "$target"
	set -- "$@" --target "$target"
done
cargo zigbuild --release --locked "$@"

built="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
for target in $linux $mac; do
	tar -czf "$dist/agentboard-$target.tar.gz" --owner=0 --group=0 \
		-C "$built/$target/release" agentboard -C "$PWD" LICENSE README.md
done
python3 -m zipfile -c "$dist/agentboard-x86_64-windows.zip" "$built/$windows/release/agentboard.exe" LICENSE README.md
(cd "$dist" && sha256sum agentboard-* | tee SHA256SUMS)
