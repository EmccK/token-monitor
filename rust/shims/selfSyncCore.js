'use strict';
const original = require('../../src/shared/selfSyncThrottle.js');
function clampTimerDelayMs(value, fallbackMs) { return original.clampTimerDelayMs(value, fallbackMs); }
function selfSyncSelected(selection, kind) { return original.selfSyncSelected(selection, kind); }
function mergeSelfSyncSelection(left, right) { return original.mergeSelfSyncSelection(left, right); }
function maxTimerDelayMs() { return original.MAX_TIMER_DELAY_MS; }
function syncMinIntervalMs() { return original.SYNC_MIN_INTERVAL_MS; }
function syncSourceEventMinIntervalMs() { return original.SYNC_SOURCE_EVENT_MIN_INTERVAL_MS; }
function selfSyncKinds() { return original.SELF_SYNC_KINDS; }
// Binary wire cannot carry Set; array preserves the same insertion-ordered content.
function selfSyncFailureCodes() { return Array.from(original.SELF_SYNC_FAILURE_CODES); }
module.exports = { clampTimerDelayMs, selfSyncSelected, mergeSelfSyncSelection, maxTimerDelayMs, syncMinIntervalMs, syncSourceEventMinIntervalMs, selfSyncKinds, selfSyncFailureCodes };
