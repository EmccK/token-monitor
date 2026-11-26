// Generates targeted inputs.jsonl entries for fixedrangeuploads-rs, covering the
// validation branches of the five ported functions that the captured hub-test
// corpus does not reach. Output uses the record wire codec.
'use strict';
const fs = require('fs');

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
const lines = [];
const seen = new Set();
function add(fn, args) {
  const text = JSON.stringify({ fn, args }, replacer);
  if (!seen.has(text)) {
    seen.add(text);
    lines.push(text);
  }
}

const ISO_A = '2026-11-25T01:00:00.000Z';
const ISO_B = '2026-11-25T02:00:00.000Z';
const ISO_C = '2026-11-25T03:00:00.000Z';

// ---- retireFixedRangeSnapshot -------------------------------------------------
for (const snap of [
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: ['a', 'b'], ranges: { x: 1 } },
  { observedAt: ISO_A, revision: 'rev-1' },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: [] },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: null },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: 0 },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: false },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: '' },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: [null, undefined, 0, -0, NaN, Infinity, { x: 1 }, [1, 2], '', 'z'] },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: 'abc' },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: 'a😀b' },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: {} },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: 5 },
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: true },
  { revision: 'rev-1' },
  { observedAt: ISO_A },
  {},
  { observedAt: undefined, revision: undefined, retiredRevisions: undefined },
  { observedAt: null, revision: null, retiredRevisions: [undefined] },
  null,
  undefined,
  5,
  'str',
  true,
  [1, 2],
  { observedAt: ISO_A, revision: 'rev-1', retiredRevisions: ['x'], '10': 'intkey', '2': 'intkey2' },
]) add('retireFixedRangeSnapshot', [snap]);

// ---- rememberFixedRangeObservation --------------------------------------------
const rem = (record, previous) => add('rememberFixedRangeObservation', [record, previous]);
rem({ updatedAt: ISO_A }, { updatedAt: ISO_B });
rem({ updatedAt: ISO_C }, { updatedAt: ISO_B });
rem({ updatedAt: ISO_B }, { updatedAt: ISO_B });
rem({ updatedAt: ISO_A }, { updatedAt: ISO_A, fixedRangeObservedAt: ISO_B });
rem({ updatedAt: ISO_A }, { updatedAt: ISO_B, fixedRangeObservedAt: null });
rem({ updatedAt: ISO_A }, { updatedAt: ISO_B, fixedRangeObservedAt: undefined });
rem({ updatedAt: ISO_A }, undefined);
rem({ updatedAt: ISO_A }, null);
rem({ updatedAt: ISO_A }, {});
rem({}, { updatedAt: ISO_B });
rem({ updatedAt: 'garbage' }, { updatedAt: ISO_B });
rem({ updatedAt: ISO_A }, { updatedAt: 'garbage' });
rem({ updatedAt: 'garbage' }, { updatedAt: 'also garbage' });
rem(null, { updatedAt: ISO_B });
rem(undefined, { updatedAt: ISO_B });
rem(5, { updatedAt: ISO_B });
rem(5, {});
rem('str', { updatedAt: ISO_B });
rem(true, { updatedAt: ISO_B });
rem({ a: 1, fixedRangeObservedAt: 'old', b: 2, updatedAt: ISO_A }, { updatedAt: ISO_B });
rem({ updatedAt: ISO_A }, { updatedAt: ISO_B, extra: 'x' });
rem([1, 2], { updatedAt: ISO_B });
rem({ updatedAt: null }, { updatedAt: ISO_B });
rem({ updatedAt: ISO_A }, { updatedAt: null });
rem({ updatedAt: ISO_A }, { updatedAt: true });
rem({ updatedAt: ISO_A }, { updatedAt: NaN });
rem({ updatedAt: NaN }, { updatedAt: ISO_B });
// non-string but finite-parse edge: empty array coerces to "" -> NaN; single ISO array parses.
rem({ updatedAt: [ISO_A] }, { updatedAt: ISO_B });
rem({ updatedAt: ISO_A }, { updatedAt: [ISO_B] });
// no second argument at all
add('rememberFixedRangeObservation', [{ updatedAt: ISO_A }]);
// zero arguments
add('rememberFixedRangeObservation', []);
// extra keys in record must retain order after mutation
rem({ z: 1, updatedAt: ISO_A, a: 2 }, { updatedAt: ISO_B });

// ---- hasCurrentFixedRangeObservation ------------------------------------------
for (const device of [
  null, undefined, 0, '', false, NaN,
  { a: 1 },
  { fixedRangeObservedAt: null },
  { fixedRangeObservedAt: undefined },
  { fixedRangeObservedAt: 0 },
  { fixedRangeObservedAt: '' },
  { fixedRangeObservedAt: false },
  { fixedRangeObservedAt: 'x' },
  { fixedRangeObservedAt: ISO_A },
  { fixedRangeObservedAt: 1 },
  { fixedRangeObservedAt: {} },
  5, 'str', true, [],
  [1],
]) add('hasCurrentFixedRangeObservation', [device]);
add('hasCurrentFixedRangeObservation', []);

// ---- withoutFixedRangeObservation ----------------------------------------------
for (const device of [
  null, undefined, 5, 'ab', true,
  { a: 1, b: 2 },
  { fixedRangeObservedAt: 0, a: 1 },
  { fixedRangeObservedAt: null, a: 1 },
  { fixedRangeObservedAt: '', a: 1 },
  { fixedRangeObservedAt: undefined, a: 1 },
  { a: 1, fixedRangeObservedAt: 'x', b: 2 },
  { fixedRangeObservedAt: 'x', a: 1 },
  { fixedRangeObservedAt: ISO_A },
  { b: 1, '10': 'x', '2': 'y', fixedRangeObservedAt: 'z', a: 1 },
  { fixedRangeObservedAt: { nested: true }, a: [1, 2] },
  [1, 2, 3],
  [],
  { fixedRangeObservedAt: NaN, a: 1 },
]) add('withoutFixedRangeObservation', [device]);
add('withoutFixedRangeObservation', []);

// ---- fixedRangeRequestPages -----------------------------------------------------
const pg = (page, extra) => ({ page, revision: 'r', observedAt: 'o', ...extra });
const pages = [
  // passthrough forms
  null, undefined, 5, 'str', true, [], {},
  { a: 1 },
  { pages: undefined },
  { page: 0, rows: [] },
  // firstPage expansion
  { firstPage: 0, revision: 'r', observedAt: 'o', pages: [{ x: 1 }, { y: 2 }] },
  { firstPage: 0, revision: 'r', pages: [3] },
  { firstPage: 0, revision: 'r', baseRevision: 'b', pages: [3, { z: 1 }] },
  { firstPage: 0, revision: 'r', baseRevision: 'b', pages: [0] },
  { firstPage: 0, revision: 'r', baseRevision: 'b', pages: [-1] },
  { firstPage: 0, revision: 'r', baseRevision: 'b', pages: [1.5] },
  { firstPage: 0, revision: 'r', baseRevision: 'b', pages: [NaN] },
  { firstPage: 0, revision: 'r', baseRevision: 5, pages: [3] },
  { firstPage: 2, revision: 'r', observedAt: 'o', pages: [{ page: 99, a: 1 }] },
  { firstPage: 0, revision: 'r', observedAt: 'o', sessionTitleSyncGeneration: 7, pages: [{ sessionTitleSyncGeneration: 1, revision: 2, observedAt: 3, page: 4, z: 5 }] },
  { firstPage: 0, pages: [[1, 2]] },
  { firstPage: 0, pages: [null] },
  { firstPage: 0, pages: [undefined] },
  { firstPage: 0, pages: [0] },
  { firstPage: 0, pages: ['str'] },
  { firstPage: 0, pages: [true] },
  { firstPage: 0, pages: [false] },
  { firstPage: -1, pages: [{}] },
  { firstPage: 63, pages: [{}, {}] },
  { firstPage: 62, pages: [{}, {}] },
  { firstPage: 0.5, pages: [{}] },
  { firstPage: 0, pages: [] },
  { firstPage: 0, pages: 'xy' },
  { firstPage: 0, pages: null },
  { firstPage: 0, pages: [{}], extra: 1 },
  { firstPage: '0', pages: [{}] },
  { firstPage: NaN, pages: [{}] },
  { firstPage: 64, pages: [{}] },
  { firstPage: 0, revision: 'r', baseRevision: 'b', pages: [3, 'bad', { z: 1 }] },
  { firstPage: 1, revision: 'r', baseRevision: 'b', pages: [Number.MAX_SAFE_INTEGER] },
  // batch validation
  { pages: [pg(0), pg(1)] },
  { pages: [pg(0)] },
  { pages: [] },
  { pages: [pg(0), pg(2)] },
  { pages: [pg(0), pg(1, { revision: 'x' })] },
  { pages: [pg(0), pg(1, { observedAt: 'x' })] },
  { pages: [{ page: 0 }, { page: 1 }] },
  { pages: [null, pg(1)] },
  { pages: [undefined, pg(1)] },
  { pages: [pg(0), null] },
  { pages: [pg(0), undefined] },
  { pages: [pg(0), 5] },
  { pages: [pg(0), 'x'] },
  { pages: 'xy' },
  { pages: [pg(1), pg(2)] },
  { pages: [pg(63), pg(64)] },
  { pages: [pg(62), pg(63)] },
  { pages: [pg(-1), pg(0)] },
  { pages: [{ page: 0.5 }, pg(1)] },
  { pages: [pg(0, { rows: [1] }), pg(1, { rows: [2] })] },
  { pages: [{ page: 0, revision: 'r', observedAt: 'o', sessionTitleSyncGeneration: 1 }, { page: 1, revision: 'r', observedAt: 'o' }] },
  { pages: [{ page: 0, revision: 'r', observedAt: 'o' }, { page: 1, revision: 'r', observedAt: 'o' }] },
  { pages: [{ page: 0, revision: NaN, observedAt: 'o' }, { page: 1, revision: NaN, observedAt: 'o' }] },
  { pages: [{ page: 0, revision: 'r', observedAt: 'o' }, { page: '1', revision: 'r', observedAt: 'o' }] },
  { pages: [{ page: 0, revision: 'r', observedAt: 'o' }, { page: 1, revision: 'r', observedAt: 'o', sessionTitleSyncGeneration: undefined }] },
  { pages: Array.from({ length: 64 }, (_, i) => pg(i)) },
  { pages: Array.from({ length: 65 }, (_, i) => pg(i)) },
  // firstPage wins over batch shape when both present
  { firstPage: 0, revision: 'r', pages: [pg(0), pg(1)] },
  // integer-like keys in entries
  { firstPage: 0, revision: 'r', pages: [{ b: 1, '10': 'x', '2': 'y', a: 1 }] },
];
for (const payload of pages) add('fixedRangeRequestPages', [payload]);
add('fixedRangeRequestPages', []);

process.stdout.write(lines.join('\n') + '\n');
console.error(`generated ${lines.length} targeted inputs`);
