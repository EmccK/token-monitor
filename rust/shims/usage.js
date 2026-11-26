'use strict';
const original = require('../../src/shared/usage.js');
function addPeriodInto(...args) { return original.addPeriodInto(...args); }
function isPeriodExpired(...args) { return original.isPeriodExpired(...args); }
function aggregateDevices(...args) { return original.aggregateDevices(...args); }
function aggregateHistory(...args) { return original.aggregateHistory(...args); }
function applyPeriodDelta(...args) { return original.applyPeriodDelta(...args); }
function applyProjectRollups(...args) { return original.applyProjectRollups(...args); }
function canonicalProjectKey(...args) { return original.canonicalProjectKey(...args); }
function carryDeviceHistory(...args) { return original.carryDeviceHistory(...args); }
function restoreDeviceHistory(...args) { return original.restoreDeviceHistory(...args); }
function emptyPeriod(...args) { return original.emptyPeriod(...args); }
function extractUsageBundleFromTokscale(...args) { return original.extractUsageBundleFromTokscale(...args); }
function extractUsageFromTokscale(...args) { return original.extractUsageFromTokscale(...args); }
function mergeDeviceRecord(...args) { return original.mergeDeviceRecord(...args); }
function mergeNormalizedPeriods(...args) { return original.mergeNormalizedPeriods(...args); }
function mergeSyncDeviceRecord(...args) { return original.mergeSyncDeviceRecord(...args); }
function mergePeriods(...args) { return original.mergePeriods(...args); }
function normalizeClientName(...args) { return original.normalizeClientName(...args); }
function normalizeModelName(...args) { return original.normalizeModelName(...args); }
function normalizeModelNameForClient(...args) { return original.normalizeModelNameForClient(...args); }
function normalizeLatestModel(...args) { return original.normalizeLatestModel(...args); }
function normalizeDeviceRecord(...args) { return original.normalizeDeviceRecord(...args); }
function normalizePeriod(...args) { return original.normalizePeriod(...args); }
function projectRollupFromSessions(...args) { return original.projectRollupFromSessions(...args); }
function stripSessionTextFromDeviceRecord(...args) { return original.stripSessionTextFromDeviceRecord(...args); }
function stripSessionTextFromPeriod(...args) { return original.stripSessionTextFromPeriod(...args); }
module.exports = { addPeriodInto, isPeriodExpired, aggregateDevices, aggregateHistory, applyPeriodDelta, applyProjectRollups, canonicalProjectKey, carryDeviceHistory, restoreDeviceHistory, emptyPeriod, extractUsageBundleFromTokscale, extractUsageFromTokscale, mergeDeviceRecord, mergeNormalizedPeriods, mergeSyncDeviceRecord, mergePeriods, normalizeClientName, normalizeModelName, normalizeModelNameForClient, normalizeLatestModel, normalizeDeviceRecord, normalizePeriod, projectRollupFromSessions, stripSessionTextFromDeviceRecord, stripSessionTextFromPeriod };
