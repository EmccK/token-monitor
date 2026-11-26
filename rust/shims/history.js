'use strict';
const original = require('../../src/shared/history.js');
function hasDisjointReasoning(client) { return original.hasDisjointReasoning(client); }
function num(value) { return original.num(value); }
function normalizeTokscaleClientName(value) { return original.normalizeTokscaleClientName(value); }
function normalizeTokscaleModelNameForClient(value, client) { return original.normalizeTokscaleModelNameForClient(value, client); }
function normalizeTokscaleModelComponentSummary(summary, rows) { return original.normalizeTokscaleModelComponentSummary(summary, rows); }
function sumOutputTokens(breakdown, client) { return original.sumOutputTokens(breakdown, client); }
function sumTokens(breakdown, client) { return original.sumTokens(breakdown, client); }
function parseGraphResult(raw) { return original.parseGraphResult(raw); }
function computeIntensities(days) { return original.computeIntensities(days); }
function dayKeyAddDays(key, delta) { return original.dayKeyAddDays(key, delta); }
function computeStreaks(days, todayKey) { return original.computeStreaks(days, todayKey); }
function monthlyRollup(days) { return original.monthlyRollup(days); }
function normalizeHistory(graphData, options) { return original.normalizeHistory(graphData, options); }
function mergeHistories(histories, options) { return original.mergeHistories(histories, options); }
function mergeDailyMaps(histories) { return original.mergeDailyMaps(histories); }
function coerceHistory(raw) { return original.coerceHistory(raw); }
function historyPreview(history, options) { return original.historyPreview(history, options); }
function historyRevision(history) { return original.historyRevision(history); }
function deviceHistoryRevision(devices) { return original.deviceHistoryRevision(devices); }
module.exports = {
  hasDisjointReasoning, num, normalizeTokscaleClientName, normalizeTokscaleModelNameForClient,
  normalizeTokscaleModelComponentSummary, sumOutputTokens, sumTokens, parseGraphResult,
  computeIntensities, dayKeyAddDays, computeStreaks, monthlyRollup, normalizeHistory,
  mergeHistories, mergeDailyMaps, coerceHistory, historyPreview, historyRevision, deviceHistoryRevision
};
