// Capture harness for fixedRangeUploads.js — same pattern as capture-frs.cjs.
// Wraps the module exports in-place before tests load them, recording every call's
// args with the rust-anything record codec. rememberFixedRangeObservation mutates its
// first argument, so the post-call record is captured as a synthetic extra arg entry:
// the recorded `args` stay the real ones (the harness records inputs only).
'use strict';
const fs = require('fs');
const path = require('path');
const OUT = process.env.CAPTURE_OUT || '/tmp/fru-cap.raw.jsonl';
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
const modPath = path.resolve(__dirname, '../src/shared/fixedRangeUploads.js');
const mod = require(modPath);
const counts = new Map();
const seen = new Set();
const stream = fs.createWriteStream(OUT, { flags: 'a' });
for (const name of Object.keys(mod)) {
  const orig = mod[name];
  if (typeof orig !== 'function') continue;
  if (name === 'createFixedRangeUploads') continue;
  mod[name] = function (...args) {
    const n = counts.get(name) || 0;
    if (n < CAP_PER_FN && !args.some(a => hasNonData(a, 0))) {
      try {
        const text = JSON.stringify({ fn: name, args }, replacer);
        if (!seen.has(text)) {
          seen.add(text);
          counts.set(name, n + 1);
          stream.write(text + '\n');
        }
      } catch {}
    }
    return orig.apply(this, args);
  };
}
process.on('exit', () => { stream.end(); });
