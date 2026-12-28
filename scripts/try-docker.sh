#!/usr/bin/env bash
# Tests `agentboard setup --docker` the way an agent runs it, with an image from this machine.
#   scripts/try-docker.sh path/to/agentboard IMAGE
# The container and its volume are called agentboard. If this machine has them already, the script stops.
set -euo pipefail
AGENTBOARD=$(realpath "$1")
IMAGE=$2
for what in container volume; do
  ! docker "$what" inspect agentboard >/dev/null 2>&1 || { echo "there is a $what called agentboard here already" >&2; exit 1; }
done
TMP=$(mktemp -d)
PORT=$((20000 + RANDOM % 20000))
trap 'docker rm --force agentboard >/dev/null; docker volume rm agentboard >/dev/null; rm -rf "$TMP"' EXIT
mkdir -p "$TMP/home/.claude" "$TMP/web"
git -C "$TMP/web" init -q
git -C "$TMP/web" remote add origin git@github.com:acme/web.git
cd "$TMP/web"

# Nothing of the person who runs this. docker still needs to find its socket.
clean() { env -i PATH="$PATH" HOME="$TMP/home" USER=ada ${DOCKER_HOST:+DOCKER_HOST="$DOCKER_HOST"} AGENTBOARD_IMAGE="$IMAGE" "$@"; }
agent() { clean AGENTBOARD_AGENT=claude AGENTBOARD_SESSION=try "$AGENTBOARD" "$@" </dev/null; }
is()    { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: wanted '$3', got '$2'" >&2; exit 1; fi; }

agent setup claude --docker --port "$PORT" --project shop --rules solo --dry-run --json >"$TMP/dry"
is "a dry run says what it would do" "$(jq -r '.board.container, .project.created, (.rules | length)' "$TMP/dry" | xargs)" "created true 3"
is "and makes nothing" "$(docker ps --all --quiet --filter name=^agentboard$)" ""

agent setup claude --docker --port "$PORT" --project shop --rules solo --json >"$TMP/first" ||
  { cat "$TMP/first" >&2; docker logs agentboard >&2; exit 1; }
is "an agent starts the board in Docker" "$(jq -r '.ok, .board.runs_in, .board.container, .board.url' "$TMP/first" | xargs)" \
  "true docker created http://localhost:$PORT"
is "with a project and rules" "$(jq -r '.project.added[0], (.rules | length)' "$TMP/first" | xargs)" "web 3"
is "only this machine can reach it" "$(docker port agentboard 2627/tcp)" "127.0.0.1:$PORT"
is "the hooks are there" "$(jq '.hooks | length > 0' "$TMP/home/.claude/settings.json")" true
agent claim web#1 "try the container" >/dev/null
is "an agent claims a task on it" "$(agent status --all --json | jq -r '.claims[0].key')" "web#1"
# Other agents on this machine are not set up, and doctor says so. Look only at what this script made.
is "doctor agrees" "$(agent doctor --json | jq '[.checks[] | select(.what | test("board answers|Claude")).ok] | length == 2 and all')" true

docker stop agentboard >/dev/null
is "a second setup starts it again" "$(agent setup claude --docker --json | jq -r '.ok, .board.container, .project' | xargs)" "true started null"
is "a third one changes nothing" \
  "$(agent setup claude --docker --json | jq -r '.board.container, ([.agents[].changes[].what] | unique[])' | xargs)" "running unchanged"
is "and the claim is still there" "$(agent status --all --json | jq -r '.claims[0].key')" "web#1"

is "an agent gets no link that signs a person in" "$(agent open --print 2>&1 | grep -c '#/open/' || true)" 0
# `script` gives the command a terminal, so the board takes the caller for a person.
LINK=$(clean script -qec "'$AGENTBOARD' open --print" /dev/null </dev/null | tr -d '\r' | grep '#/open/')
login() { curl -sS -o /dev/null -w '%{http_code}' -H 'Content-Type: application/json' "http://localhost:$PORT/api/login" -d "{\"code\":\"${LINK##*/}\"}"; }
is "a person's link signs them in once" "$(login) $(login)" "200 401"

agent setup claude --undo >/dev/null
is "undo leaves no file behind" "$(find "$TMP/home/.claude" -type f)" ""
echo "all good"
