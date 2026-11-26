'use strict';
const original = require('../../src/shared/limits/core.js');
function aggregateLimits(devices, staleAfterMs, nowMs) { return original.aggregateLimits(devices, staleAfterMs, nowMs); }
function isProviderStale(provider, summary, device, staleAfterMs, nowMs) { return original.isProviderStale(provider, summary, device, staleAfterMs, nowMs); }
function mergeCodexTransientWindows(previousInput, currentInput, nowMs, retentionMs) { return original.mergeCodexTransientWindows(previousInput, currentInput, nowMs, retentionMs); }
function normalizeLimitProvider(input) { return original.normalizeLimitProvider(input); }
function normalizeLimitsSummary(input) { return original.normalizeLimitsSummary(input); }
function normalizeLimitWindow(input) { return original.normalizeLimitWindow(input); }
function normalizeProviderUsageSummary(input) { return original.normalizeProviderUsageSummary(input); }
function openCodeWindowKey(window) { return original.openCodeWindowKey(window); }
function publicLimits(limits) { return original.publicLimits(limits); }
function syncLimits(limits) { return original.syncLimits(limits); }
module.exports = {
  aggregateLimits, isProviderStale, mergeCodexTransientWindows, normalizeLimitProvider,
  normalizeLimitsSummary, normalizeLimitWindow, normalizeProviderUsageSummary,
  openCodeWindowKey, publicLimits, syncLimits
};
