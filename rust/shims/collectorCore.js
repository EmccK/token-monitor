'use strict';
const original = require('../../src/shared/collector.js');
function tokscaleEnvWithBlanksDropped(env, platform) { return original.tokscaleEnvWithBlanksDropped(env, platform); }
function tokscaleClientFilter(clients) { return original.tokscaleClientFilter(clients); }
function normalizeHistoryIntervalMs(value) { return original.normalizeHistoryIntervalMs(value); }
function shouldIncludeHistory(nowMs, lastHistoryAtMs, historyIntervalMs, force, enabled) { return original.shouldIncludeHistory(nowMs, lastHistoryAtMs, historyIntervalMs, force, enabled); }
module.exports = { tokscaleEnvWithBlanksDropped, tokscaleClientFilter, normalizeHistoryIntervalMs, shouldIncludeHistory };
