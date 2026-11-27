'use strict';
const original = require('../../src/shared/collector.js');
function dateArg(ms) { return ms === undefined ? undefined : new Date(ms); }
// The binary wire cannot carry Date objects. Epoch milliseconds are the exact
// observable instant; undefined preserves the original default-now branch.
function localTodayKey(ms) { return original.localTodayKey(dateArg(ms)); }
function collectionCalendarKey(ms) { return original.collectionCalendarKey(dateArg(ms)); }
function computePeriodWindows(ms) { return original.computePeriodWindows(dateArg(ms)); }
module.exports = { localTodayKey, collectionCalendarKey, computePeriodWindows };
