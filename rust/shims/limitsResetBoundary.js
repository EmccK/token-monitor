'use strict';
const original = require('../../src/shared/limits/resetBoundary.js');
function limitsResetBoundaryDelayMs() { return original.LIMITS_RESET_BOUNDARY_DELAY_MS; }
function limitsResetBoundaryMinTimerMs() { return original.LIMITS_RESET_BOUNDARY_MIN_TIMER_MS; }
function limitsResetBoundaryMaxTimerMs() { return original.LIMITS_RESET_BOUNDARY_MAX_TIMER_MS; }
function limitResetBoundaryEntries(limits) { return original.limitResetBoundaryEntries(limits); }
function asSet(value) { return Array.isArray(value) ? new Set(value) : value; }
function nextLimitsResetBoundary(limits, nowMs, attempted) { return original.nextLimitsResetBoundary(limits, nowMs, asSet(attempted)); }
// prune mutates its Set in place. The binary wire cannot carry Set, so the shim
// receives insertion-ordered keys, observes the post-call set as an array.
function pruneAttemptedResetBoundaries(limits, attempted) {
  const set = asSet(attempted);
  original.pruneAttemptedResetBoundaries(limits, set);
  return Array.from(set || []);
}
module.exports = { limitsResetBoundaryDelayMs, limitsResetBoundaryMinTimerMs, limitsResetBoundaryMaxTimerMs, limitResetBoundaryEntries, nextLimitsResetBoundary, pruneAttemptedResetBoundaries };
