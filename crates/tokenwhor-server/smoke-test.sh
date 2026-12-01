#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 2 || ! -x $2 ]]; then
    echo "Usage: bash $0 SERVER_IMAGE PATH_TO_TOKENWHOR_RS" >&2
    exit 2
fi

image=$1
binary=$(realpath -- "$2")
work=$(mktemp -d "${TMPDIR:-/tmp}/tokenwhor-smoke.XXXXXXXX")
prefix=${work##*/}
pg=$prefix-pg
server=$prefix-server
volume=$prefix-data

cleanup() {
    if [[ $? != 0 ]]; then
        docker logs --tail 40 "$server" >&2 || true
        docker logs --tail 40 "$pg" >&2 || true
    fi
    docker rm -fv "$server" "$pg" >/dev/null 2>&1 || true
    docker volume rm "$volume" >/dev/null 2>&1 || true
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

read -r pg_port server_port < <(python3 - <<'PY'
import socket

with socket.socket() as pg, socket.socket() as server:
    pg.bind(("127.0.0.1", 0))
    server.bind(("127.0.0.1", 0))
    print(pg.getsockname()[1], server.getsockname()[1])
PY
)
python3 -c 'import secrets; print(secrets.token_hex(32))' > "$work/owner-token"
url=http://127.0.0.1:$server_port

ready() {
    for ((i = 0; i < 60; i++)); do
        if "$@" >/dev/null 2>&1; then
            return
        fi
        sleep 1
    done
    echo "Timed out waiting for ${1}" >&2
    return 1
}

pg_ready() {
    docker exec "$pg" pg_isready -h 127.0.0.1 -p "$pg_port" -U smoke -d tokenwhor_smoke
}

health() {
    curl --noproxy '*' --max-time 2 -fsS "$url/health"
}

client() (
    device=$work/$1
    shift
    cd "$device"
    env -i PATH="$PATH" HOME="$device/home" TMPDIR="$device/tmp" TZ=UTC \
        XDG_CONFIG_HOME="$device/home/.config" XDG_DATA_HOME="$device/home/.local/share" \
        TOKENWHOR_DATA_DIR="$device/data" "$binary" "$@"
)

write_log() {
    cat > "$work/$1/home/.codex/sessions/synthetic.jsonl" <<JSONL
{"type":"session_meta","timestamp":"2025-01-01T12:00:00Z","payload":{"id":"shared-synthetic-id"}}
{"type":"turn_context","timestamp":"2025-01-01T12:00:00Z","payload":{"model":"gpt-5"}}
{"type":"event_msg","timestamp":"2025-01-01T12:01:00Z","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":$2}}}}
JSONL
}

expect() {
    if [[ $1 != "$2" ]]; then
        printf '%s expected %s, got %s\n' "$3" "$1" "$2" >&2
        return 1
    fi
}

totals() {
    local actual
    actual=$(client "$1" --json --offline --sources codex --device "$2" |
        jq -r '[.totals.sessions, .totals.tokens.total] | join("/")')
    expect "$3" "$actual" "Device $1 with selector $2 (sessions/tokens)"
}

pending() {
    local actual
    actual=$(client "$1" cloud status | sed -n 's/^Pending changes in next batch: //p')
    expect "$2" "$actual" "Device $1 pending changes"
}

sql() {
    docker exec "$pg" psql -X -Aqt -v ON_ERROR_STOP=1 -p "$pg_port" -U smoke -d tokenwhor_smoke -c "$1"
}

server_state() {
    sql 'SELECT (SELECT count(*) FROM devices), (SELECT count(*) FROM session_state WHERE snapshot IS NOT NULL), (SELECT count(*) FROM change_log), cursor FROM account_state;'
}

mkdir -p "$work"/{a,b}/{home/.codex/sessions,data,tmp}
docker run -d --name "$pg" --network host -e POSTGRES_USER=smoke \
    -e POSTGRES_PASSWORD=synthetic-smoke-password -e POSTGRES_DB=tokenwhor_smoke \
    --mount "type=volume,source=$volume,target=/var/lib/postgresql/data" \
    postgres:17-alpine -c listen_addresses=127.0.0.1 -c "port=$pg_port" >/dev/null
ready pg_ready
OWNER_TOKEN=$(cat "$work/owner-token") docker run -d --name "$server" --network host \
    -e OWNER_TOKEN -e BIND=127.0.0.1 -e "PORT=$server_port" \
    -e "DATABASE_URL=postgres://smoke:synthetic-smoke-password@127.0.0.1:$pg_port/tokenwhor_smoke?sslmode=disable" \
    "$image" >/dev/null
ready health

write_log a 100
client a sync --offline
client a cloud enroll --url "$url" --name smoke-a --owner-token-file "$work/owner-token"
client b cloud enroll --url "$url" --name smoke-b --owner-token-file "$work/owner-token"
a_id=$(jq -er .deviceId "$work/a/data/cloud-device.json")
b_id=$(jq -er .deviceId "$work/b/data/cloud-device.json")
active_devices=$(client a device list | awk -F '\t' '$3 == "active" {print $2}' | sort)
expect $'smoke-a\nsmoke-b' "$active_devices" 'Active devices'
totals b "$a_id" 1/100
totals b this 0/0
expect 1 "$(sql 'SELECT count(*) FROM change_log;')" 'Uploaded changes after enrollment'

docker stop --time 2 "$server" >/dev/null
write_log b 250
client b sync --offline
if client b sync >"$work/offline-sync.log" 2>&1; then
    echo 'Expected cloud sync to fail while the server is stopped' >&2
    exit 1
fi
if [[ $(< "$work/offline-sync.log") != *'local history saved; cloud sync is pending'* ]]; then
    cat "$work/offline-sync.log" >&2
    exit 1
fi
totals a all 1/100
totals b this 1/250
totals b all 2/350
pending b 1
expect 1 "$(sql 'SELECT count(*) FROM change_log;')" 'Uploaded changes during the outage'
cp -a "$work/b/data" "$work/b-before-push"

docker start "$server" >/dev/null
ready health
client a sync
totals a all 1/100
client b sync
client a sync
totals a this 1/100
totals a "$b_id" 1/250
totals a all 2/350
totals b "$a_id" 1/100
totals b this 1/250
totals b all 2/350
state=$(server_state)
expect '2|2|2' "${state%|*}" 'Device, live snapshot, and change log row counts'

docker stop --time 2 "$server" >/dev/null
docker restart "$pg" >/dev/null
ready pg_ready
docker start "$server" >/dev/null
ready health
expect "$state" "$(server_state)" 'Server rows and cursor after restart'

# Restore B's unacknowledged outbox to replay the exact same revision over HTTP.
mv "$work/b/data" "$work/b-after-push"
mv "$work/b-before-push" "$work/b/data"
pending b 1
client b sync
pending b 0
client b sync
client a sync
totals a all 2/350
totals b all 2/350
expect "$state" "$(server_state)" 'Server rows and cursor after replay'
echo 'PASS: two devices, 100 + 250 = 350 tokens in two sessions, with restart and idempotent replay'
