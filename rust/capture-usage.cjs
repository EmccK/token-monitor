// Capture harness: wraps usage.js exports in-place before tests load them,
// recording every call's args with the rust-anything record codec.
'use strict';
const fs = require('fs');
const path = require('path');

const OUT = process.env.CAPTURE_OUT || path.join(__dirname, 'usage-capture.raw.jsonl');
const CAP_PER_FN = 800;

const replacer = function (k, v) {
  const raw = this[k]
  if (raw instanceof Date) return { $date: Number.isNaN(raw.getTime()) ? 'Invalid' : raw.toISOString() }
  if (typeof Buffer !== 'undefined' && Buffer.isBuffer(raw)) return { $buffer: Array.from(raw) }
  if (raw instanceof Uint8Array) return { $bytes: Array.from(raw) }
  if (raw instanceof Map) return { $map: [...raw] }
  if (raw instanceof Set) return { $set: [...raw] }
  return v === undefined ? { $undefined: true }
    : typeof v === 'bigint' ? { $bigint: String(v) }
    : typeof v === 'number' ? (Number.isFinite(v) && !Object.is(v, -0) ? v : { $num: Object.is(v, -0) ? '-0' : String(v) })
    : typeof v === 'string' && !v.isWellFormed() ? { $utf16: Array.from({ length: v.length }, (_, i) => v.charCodeAt(i)) }
    : v
}

function hasNonData(v, depth) {
  if (depth > 40) return true;
  if (typeof v === 'function' || typeof v === 'symbol') return true;
  if (v === null || typeof v !== 'object') return false;
  if (v instanceof Date || v instanceof Map || v instanceof Set || (typeof Buffer !== 'undefined' && Buffer.isBuffer(v)) || v instanceof Uint8Array) return false;
  if (Array.isArray(v)) return v.some(x => hasNonData(x, depth + 1));
  if (Object.getPrototypeOf(v) !== Object.prototype && Object.getPrototypeOf(v) !== null) return true;
  return Object.values(v).some(x => hasNonData(x, depth + 1));
}

const usagePath = path.resolve(__dirname, '../src/shared/usage.js');
const usage = require(usagePath);
const counts = new Map();
const seen = new Set();
let written = 0;
const stream = fs.createWriteStream(OUT, { flags: 'a' });

for (const name of Object.keys(usage)) {
  const orig = usage[name];
  if (typeof orig !== 'function') continue;
  usage[name] = function (...args) {
    const n = counts.get(name) || 0;
    if (n < CAP_PER_FN && !args.some(a => hasNonData(a, 0))) {
      try {
        const text = JSON.stringify({ fn: name, args }, replacer);
        if (!seen.has(text)) {
          seen.add(text);
          counts.set(name, n + 1);
          stream.write(text + '\n');
          written++;
        }
      } catch {}
    }
    return orig.apply(this, args);
  };
}
process.on('exit', () => {
  stream.end();
  console.error(`captured ${written} unique calls across ${counts.size} functions`);
});
