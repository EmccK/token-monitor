#!/bin/bash
# Run the JS agent and the Rust agent side by side (--once --dry-run) against the
# real data on this machine and classify what differs.
#
# `cursor` is dropped from the tracked clients on purpose: with it tracked, JS's
# first tick runs on an empty cursor snapshot and omits history and native
# ranges (see DECISIONS.md ADR-017), which would drown every other difference.
# Both agents run concurrently so live sessions do not drift between them.
#
# usage: rust/compare-real-data.sh [path/to/token-monitor-agent]
set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
RUST_BIN="${1:-$REPO/rust/agent/target/release/token-monitor-agent}"
[ -x "$RUST_BIN" ] || { echo "missing rust agent binary: $RUST_BIN (cargo build --release in rust/agent)" >&2; exit 2; }

WORK="$(mktemp -d /tmp/tm-compare.XXXX)"
trap 'rm -rf "$WORK"' EXIT

CLIENTS="$(cd "$REPO" && node -e "
const { clientsCsvForSetting } = require('./src/shared/clientTracking');
console.log(clientsCsvForSetting(undefined).split(',').filter((c) => c !== 'cursor').join(','));")"

export TOKEN_MONITOR_LIMITS_ENABLED=0 TOKEN_MONITOR_WATCH=0 TOKEN_MONITOR_CLIENTS="$CLIENTS"
mkdir -p "$WORK/rust-shared" "$WORK/js-shared"

(TOKEN_MONITOR_SHARED_DIR="$WORK/rust-shared" "$RUST_BIN" --once --dry-run >"$WORK/rust.json" 2>"$WORK/rust.err") &
rust_pid=$!
(cd "$REPO" && TOKEN_MONITOR_SHARED_DIR="$WORK/js-shared" node src/agent/agent.js --once --dry-run >"$WORK/js.json" 2>"$WORK/js.err") &
js_pid=$!
wait "$rust_pid" || { echo "rust agent failed:" >&2; tail -5 "$WORK/rust.err" >&2; exit 1; }
wait "$js_pid" || { echo "js agent failed:" >&2; tail -5 "$WORK/js.err" >&2; exit 1; }

python3 - "$WORK/rust.json" "$WORK/js.json" <<'EOF'
import collections, json, re, sys

rust, js = (json.load(open(p)) for p in sys.argv[1:3])
diffs = []

def walk(a, b, path):
    if type(a) != type(b):
        diffs.append((path, 'type', a, b))
    elif isinstance(a, dict):
        for k in a:
            if k in b: walk(a[k], b[k], f'{path}.{k}')
            else: diffs.append((f'{path}.{k}', 'only-rust', a[k], None))
        for k in b:
            if k not in a: diffs.append((f'{path}.{k}', 'only-js', None, b[k]))
    elif isinstance(a, list):
        if len(a) != len(b): diffs.append((path, 'len', len(a), len(b)))
        else:
            for i, (x, y) in enumerate(zip(a, b)): walk(x, y, f'{path}[{i}]')
    elif a != b:
        # tokscale lists each day's graph rows in no fixed order, so the same
        # costs summed in another order differ in the last float digits.
        both_float = isinstance(a, float) and isinstance(b, float)
        if both_float and abs(a - b) <= 1e-9 * max(1.0, abs(a), abs(b)):
            return
        # JS decodes tokscale's stdout per pipe chunk (`stdout += chunk.toString()`),
        # so a multibyte character split across chunks becomes U+FFFD there. Only
        # that direction is excused: the Rust side decodes the whole output.
        if isinstance(a, str) and isinstance(b, str) and '\ufffd' in b and '\ufffd' not in a:
            return
        diffs.append((path, 'value', a, b))

walk(rust, js, '$')
# Wall-clock stamps differ by construction between two processes.
clock = ('updatedAt', 'lastAttemptAt', 'lastSuccessAt', 'observedAt')
real = [d for d in diffs if d[0].split('.')[-1] not in clock]
print(f'differences: {len(diffs)} total, {len(real)} beyond wall-clock stamps')

groups, example = collections.Counter(), {}
for path, kind, a, b in real:
    key = re.sub(r'\[\d+\]', '[]', path)
    key = re.sub(r'(sessions|projects|clients|models)\.[^.]+(?=\.|$)', r'\1.*', key)
    key = re.sub(r'(?<=\.)[a-z]+[:_][^.]*', '*', key)
    groups[(key, kind)] += 1
    example.setdefault((key, kind), (path, a, b))
for (key, kind), n in groups.most_common(25):
    path, a, b = example[(key, kind)]
    print(f'{n:5d} [{kind}] {key}\n        e.g. {path[:110]}  rust={str(a)[:40]} js={str(b)[:40]}')
sys.exit(1 if real else 0)
EOF
