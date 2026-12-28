#!/usr/bin/env bash
# Tests the real binary from end to end: two people on a hub, a cloud agent over MCP, and thirty sessions that
# claim the same task. Every board is in a temporary folder.
#   scripts/smoke.sh [path/to/agentboard]
set -euo pipefail
AGENTBOARD=$(realpath "${1:-target/release/agentboard}")
TMP=$(mktemp -d)
PORT=$((20000 + RANDOM % 20000))
HUB=http://127.0.0.1:$PORT
PID=""
trap '[ -z "$PID" ] || kill "$PID" 2>/dev/null || true; rm -rf "$TMP"' EXIT
unset AGENTBOARD_SESSION AGENTBOARD_AGENT CLAUDE_CODE_SESSION_ID CODEX_THREAD_ID OPENCODE_SESSION_ID ANTIGRAVITY_CONVERSATION_ID CLAUDECODE

say()  { printf 'ok   %s\n' "$*"; }
fail() { printf 'FAIL %s\n' "$*" >&2; exit 1; }
is()   { [ "$2" = "$3" ] && say "$1" || fail "$1: wanted '$3', got '$2'"; }
# as PERSON SESSION ARGS…    runs agentboard for a person. With "" as the session, it runs without an agent.
as() {
  local who=$1 session=$2; shift 2
  (cd "$TMP/web" && if [ -n "$session" ]
    then AGENTBOARD_HOME=$TMP/$who AGENTBOARD_SESSION=$session AGENTBOARD_AGENT=claude "$AGENTBOARD" "$@"
    else AGENTBOARD_HOME=$TMP/$who "$AGENTBOARD" "$@"; fi)
}
api() { curl -sS -H "Authorization: Bearer $1" -H 'Content-Type: application/json' "$HUB/api/op/$2" -d "$3"; }

mkdir -p "$TMP/web"
git -C "$TMP/web" init -q
git -C "$TMP/web" remote add origin git@github.com:acme/web.git

AGENTBOARD_HOME=$TMP/hub "$AGENTBOARD" up --port "$PORT" --url "$HUB" --name "Smoke" 2>"$TMP/hub.log" &
PID=$!
for _ in $(seq 50); do curl -sf "$HUB/healthz" >/dev/null && break; sleep 0.1; done
CODE=$(sed -n 's/.*join#//p' "$TMP/hub.log")
[ -n "$CODE" ] || { cat "$TMP/hub.log"; fail "a new hub prints an owner's invite"; }

as ada "" join "$HUB/join#$CODE" --handle ada --name Ada >/dev/null
KEY=$(jq -r .hub.human_token "$TMP/ada/config.json")
is "a new hub's first person owns it" "$(api "$KEY" people '{}' | jq -r '.data[0].role')" owner
is "keys are private" "$(ls -l "$TMP/ada/config.json" | cut -c1-10)" "-rw-------"
CODE=$(api "$KEY" invite.create '{}' | jq -r .data.code)
as bob "" join "$HUB" "$CODE" --handle bob --name Bob >/dev/null
is "an invite works once" "$(as mei "" join "$HUB" "$CODE" --handle mei --name Mei 2>&1 | grep -c 'not valid any more')" 1
api "$KEY" project.save '{"id":"shop"}' >/dev/null
api "$KEY" repo.save '{"name":"web","project":"shop","url":"https://github.com/acme/web"}' >/dev/null
api "$KEY" rule.save '{"title":"Someone else reviews first","on":"done","require":"review"}' >/dev/null

as ada s-ada claim '#7' 'faster search' --plain 'Search is instant' >/dev/null
rc=0; as bob s-bob claim web#7 'me too' >"$TMP/out" 2>&1 || rc=$?
is "a taken task exits with 2" "$rc" 2
grep -q "ada has it" "$TMP/out" && say "and says who has it" || fail "$(cat "$TMP/out")"
rc=0; as ada s-ada done '#7' 'see web#8' >/dev/null 2>&1 || rc=$?
is "a house rule holds back an unreviewed task with 3" "$rc" 3
as bob s-bob review web#7 --approve 'tried it' >/dev/null
as ada s-ada done '#7' 'see web#8' >/dev/null && say "and lets it through once reviewed"

# An agent asks Bob a question and waits. Bob answers over the HTTP API, and the command prints the answer.
as ada s-ada ask 'Ship it?' --options 'Yes,Not yet' --to bob --wait 20s >"$TMP/answer" 2>/dev/null &
ASK=$!
BOB=$(jq -r .hub.human_token "$TMP/bob/config.json")
for _ in $(seq 50); do
  Q=$(api "$BOB" status '{}' | jq -r '.data.waiting[0].id // empty'); [ -n "$Q" ] && break; sleep 0.1
done
api "$BOB" send "{\"re\":$Q,\"text\":\"Not yet\"}" >/dev/null
wait $ASK
is "a question comes back with its answer" "$(cat "$TMP/answer")" "@bob: Not yet"

# Other programs on a computer can see a browser's cookie, so the API must not accept it as a key.
COOKIE=$(curl -sS -D - -o /dev/null -H 'Content-Type: application/json' "$HUB/api/login" -d "{\"token\":\"$KEY\"}" |
  sed -n 's/^set-cookie: [^=]*=\([^;]*\).*/\1/Ip')
is "signing in gives a cookie" "$(printf %.4s "$COOKIE")" agen
is "and the cookie is not a key" "$(api "$COOKIE" people '{}' | jq -r .error.code)" unauthorized

# A cloud agent connects over MCP with a key of its own.
AGENT=$(api "$KEY" credential.issue '{"kind":"agent","label":"cloud"}' | jq -r .data.token)
mcp() { curl -sS -D "$TMP/head" -H "Authorization: Bearer $AGENT" -H 'Content-Type: application/json' \
  ${SID:+-H "Mcp-Session-Id: $SID"} "$HUB/mcp" -d "$1"; }
SID="" ; mcp '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"test"}}}' >/dev/null
SID=$(tr -d '\r' <"$TMP/head" | awk 'tolower($1)=="mcp-session-id:"{print $2}')
OUT=$(mcp '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"claim","arguments":{"task":"web/dark-mode","what":"dark mode"}}}')
is "a cloud agent claims over MCP" "$(jq -r '.result.isError' <<<"$OUT")" false
is "an agent's key can't approve" "$(api "$AGENT" approve '{"repo":"web","task":"dark-mode","verdict":"approve"}' | jq -r .error.code)" forbidden
is "nor can it be used to sign in" "$(curl -sS -H 'Content-Type: application/json' "$HUB/api/login" -d "{\"token\":\"$AGENT\"}" | jq -r .error.code)" forbidden
is "no key, no entry" "$(curl -sS -o /dev/null -w '%{http_code}' -H 'Content-Type: application/json' "$HUB/mcp" -d '{}')" 401
is "another host name is refused" "$(curl -sS -o /dev/null -w '%{http_code}' -H 'Host: evil.example' "$HUB/")" 421
is "the web UI is served" "$(curl -sS -o /dev/null -w '%{http_code}' "$HUB/")" 200

# These are problems from a security review. The hub must handle each one.
OUT=$(mcp '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ask","arguments":"x"}}')
is "malformed arguments are refused" "$(jq -r .error.code <<<"$OUT")" -32602
is "and the hub is still there" "$(curl -sS "$HUB/healthz")" ok
WAITS=()
for _ in $(seq 60); do mcp '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"wait","arguments":{"seconds":4}}}' >>"$TMP/waits" & WAITS+=($!); done
sleep 1
is "waiting agents don't hold up the hub" "$(curl -sS -m 2 -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $KEY" "$HUB/api/me")" 200
api "$BOB" send '{"text":"Dinner at eight","to":"ada"}' >/dev/null
wait "${WAITS[@]}"
grep -q "Dinner at eight" "$TMP/waits" && say "a message ends the wait" || fail "$(head -c 600 "$TMP/waits")"
curl -sS -c "$TMP/jar" -H 'Content-Type: application/json' "$HUB/api/login" -d "{\"token\":\"$KEY\"}" >"$TMP/login"
me() { curl -sS -b "$TMP/jar" -o /dev/null -w '%{http_code}' "$@" "$HUB/api/me"; }
is "a cookie signs in with the page's proof" "$(me -H "X-Agentboard: $(jq -r .data.page "$TMP/login")")" 200
is "but not alone" "$(me; me -H 'X-Agentboard: 1')" 401401
is "another site can't load anything" "$(curl -sS -o /dev/null -w '%{http_code}' -H 'Sec-Fetch-Site: cross-site' -H 'Sec-Fetch-Mode: no-cors' "$HUB/login?k=x")" 403

# A person joins from a second computer. Another machine joins with only an agent's key.
AGENTBOARD_KEY=$KEY as ada2 "" join "$HUB" >/dev/null 2>&1
is "a key joins a second computer" "$(jq -r '.person' "$TMP/ada2/config.json")" ada
is "which gets its own key for agents" "$(jq -r '.hub.agent_token != .hub.human_token' "$TMP/ada2/config.json")" true
as builder "" join "$HUB" <<<"$AGENT" >/dev/null 2>&1
is "an agent's key makes no person" "$(jq -r '.hub.human_token' "$TMP/builder/config.json")" ""
is "a wrong key is refused" "$(AGENTBOARD_KEY=agentboard_wrong as nobody "" join "$HUB" 2>&1 | grep -c 'agentboard:')" 1
is "a key is refused as an argument" "$(as nobody "" join "$HUB" "$KEY" 2>&1 | grep -c 'command line')" 1

# Thirty sessions on one machine claim the same task at once. Exactly one must get it.
RACERS=()
for i in $(seq 30); do
  { rc=0; AGENTBOARD_HOME=$TMP/race AGENTBOARD_SESSION=s$i AGENTBOARD_AGENT=claude "$AGENTBOARD" claim web#1 "try $i" >/dev/null 2>&1 || rc=$?; echo $rc >"$TMP/rc.$i"; } &
  RACERS+=($!)
done
wait "${RACERS[@]}"
is "thirty race, one wins" "$(cat "$TMP"/rc.* | sort | uniq -c | xargs)" "1 0 29 2"
echo "all good"
