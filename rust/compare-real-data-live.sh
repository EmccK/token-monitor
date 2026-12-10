#!/bin/bash
# Run the JS agent and the Rust agent side by side in continuous mode (full tick
# plus watch ticks) against real local data, each posting to its own throwaway
# Rust hub behind a recording proxy, then compare the two hubs' stored state.
#
# This covers what compare-real-data.sh cannot: the hand-off from the full scan
# to watch ticks (anchor contents, delta patches) and the real POST path.
# Nothing touches the live hub or the desktop app's data: every port, data file
# and shared dir is temporary, and the device id is private to this run.
#
# `cursor` is dropped for the same reason as in compare-real-data.sh (ADR-017).
# Live sessions keep producing usage while both agents run, so token totals and
# history drift between the two final ticks; only structural differences count.
#
# usage: rust/compare-real-data-live.sh [seconds]   (default 240)
set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
RUST_BIN="$REPO/rust/agent/target/release/token-monitor-agent"
HUB_BIN="$REPO/rust/app/target/release/server"
SECONDS_TO_RUN="${1:-240}"
for bin in "$RUST_BIN" "$HUB_BIN"; do
  [ -x "$bin" ] || { echo "missing binary: $bin (cargo build --release in rust/agent and rust/app)" >&2; exit 2; }
done

WORK="$(mktemp -d /tmp/tm-live-compare.XXXX)"
PIDS=()
cleanup() { for pid in "${PIDS[@]:-}"; do kill "$pid" 2>/dev/null || true; done; wait 2>/dev/null || true; rm -rf "$WORK"; }
trap cleanup EXIT

free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }
wait_ready() { for _ in $(seq 1 30); do [ "$(curl -s -m2 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$1/api/health")" = 200 ] && return 0; sleep 1; done; echo "port $1 never became ready" >&2; exit 1; }

CLIENTS="$(cd "$REPO" && node -e "
const { clientsCsvForSetting } = require('./src/shared/clientTracking');
console.log(clientsCsvForSetting(undefined).split(',').filter((c) => c !== 'cursor').join(','));")"

for side in rust js; do
  hub_port="$(free_port)"; proxy_port="$(free_port)"
  mkdir -p "$WORK/hub-$side" "$WORK/shared-$side"
  "$HUB_BIN" --port "$hub_port" --host 127.0.0.1 --secret cmp-secret --dataFile "$WORK/hub-$side/devices.json" --sync-session-titles >"$WORK/hub-$side/out.log" 2>&1 &
  PIDS+=($!); disown $!
  wait_ready "$hub_port"
  python3 "$REPO/rust/live-compare-proxy.py" "$proxy_port" "$hub_port" "$WORK/proxy-$side.jsonl" >"$WORK/proxy-$side.out" 2>&1 &
  PIDS+=($!); disown $!
  wait_ready "$proxy_port"
  eval "PROXY_PORT_$side=$proxy_port"
done

export TOKEN_MONITOR_SECRET=cmp-secret TOKEN_MONITOR_DEVICE_ID=cmp-live TOKEN_MONITOR_LIMITS_ENABLED=0 \
  TOKEN_MONITOR_INTERVAL_MS=3600000 TOKEN_MONITOR_CLIENTS="$CLIENTS"
# tokscale is found through the executable's or the working directory's ancestors.
cd "$REPO"
TOKEN_MONITOR_SHARED_DIR="$WORK/shared-rust" TOKEN_MONITOR_HUB_URL="http://127.0.0.1:$PROXY_PORT_rust" "$RUST_BIN" >"$WORK/agent-rust.out" 2>&1 &
rust_pid=$!
TOKEN_MONITOR_SHARED_DIR="$WORK/shared-js" TOKEN_MONITOR_HUB_URL="http://127.0.0.1:$PROXY_PORT_js" node src/agent/agent.js >"$WORK/agent-js.out" 2>&1 &
js_pid=$!
PIDS+=("$rust_pid" "$js_pid")

sleep "$SECONDS_TO_RUN"
for pid in "$rust_pid" "$js_pid"; do kill -0 "$pid" 2>/dev/null || { echo "an agent exited early:" >&2; tail -3 "$WORK"/agent-*.out >&2; exit 1; }; done
kill -TERM "$rust_pid" "$js_pid"
wait "$rust_pid" "$js_pid" 2>/dev/null || true

python3 - "$WORK" <<'EOF'
import collections, json, re, sys

work = sys.argv[1]
state = {side: json.load(open(f'{work}/hub-{side}/devices.json'))['devices']['cmp-live'] for side in ('rust', 'js')}
requests = {side: [json.loads(line) for line in open(f'{work}/proxy-{side}.jsonl')
                   if json.loads(line)['path'] != '/api/health'] for side in ('rust', 'js')}
for side, rows in requests.items():
    kinds = collections.Counter((r['method'], r['path'].split('?')[0], r['status']) for r in rows)
    print(f'{side}: {len(rows)} requests, statuses {sorted({r["status"] for r in rows})}, kinds {len(kinds)}')
if {(r['method'], r['path'].split('?')[0]) for r in requests['rust']} != {(r['method'], r['path'].split('?')[0]) for r in requests['js']}:
    print('request kinds differ between the two agents')

diffs = []
clock = ('updatedAt', 'lastAttemptAt', 'lastSuccessAt', 'observedAt', 'receivedAt')
def walk(a, b, path):
    if type(a) != type(b):
        diffs.append((path, 'type', a, b))
    elif isinstance(a, dict):
        for k in a:
            walk(a[k], b[k], f'{path}.{k}') if k in b else diffs.append((f'{path}.{k}', 'only-rust', a[k], None))
        diffs.extend((f'{path}.{k}', 'only-js', None, b[k]) for k in b if k not in a)
    elif isinstance(a, list):
        if len(a) != len(b): diffs.append((path, 'len', len(a), len(b)))
        else:
            for i, (x, y) in enumerate(zip(a, b)): walk(x, y, f'{path}[{i}]')
    elif a != b:
        if isinstance(a, float) and isinstance(b, float) and abs(a - b) <= 1e-9 * max(1.0, abs(a), abs(b)): return
        if isinstance(a, str) and isinstance(b, str) and '\ufffd' in b and '\ufffd' not in a: return
        diffs.append((path, 'value', a, b))
walk(state['rust'], state['js'], '$')
real = [d for d in diffs if d[0].split('.')[-1] not in clock]

# Live sessions keep growing between the two final ticks: numeric usage drifts.
drift = re.compile(r'\.(tokens|cost|costUsd|totalTokens|messages|messageCount|activeTimeMs|timed\w*|\w*Tokens|clients\.\w+|modelThroughput\..*|perClient\..*|perModel\..*|history\..*|lastUsedAt|startedAt)$')
structural = [d for d in real if not (d[1] == 'value' and drift.search(d[0]))]
print(f'hub state: {len(diffs)} differing leaves, {len(real)} beyond wall-clock stamps, {len(structural)} structural')
groups = collections.Counter(); example = {}
for path, kind, a, b in structural:
    key = re.sub(r'(?<=sessions\.)[^.]+', '*', re.sub(r'\[\d+\]', '[]', path))
    groups[(key, kind)] += 1
    example.setdefault((key, kind), (a, b))
for (key, kind), n in groups.most_common(25):
    a, b = example[(key, kind)]
    print(f'{n:4d} [{kind}] {key[:100]}  e.g. rust={str(a)[:30]} js={str(b)[:30]}')
sys.exit(1 if structural else 0)
EOF
