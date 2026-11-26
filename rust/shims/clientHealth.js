'use strict';
const original = require('../../src/shared/clientHealth.js');
function countOverall(health) { return original.countOverall(health); }
function deriveClientOverall(health) { return original.deriveClientOverall(health); }
function deriveLegacyClientStatus(health) { return original.deriveLegacyClientStatus(health); }
function normalizeClientHealth(value) { return original.normalizeClientHealth(value); }
function normalizeClientSyncDetailCode(value) { return original.normalizeClientSyncDetailCode(value); }
function normalizeClientSyncExitCode(value) { return original.normalizeClientSyncExitCode(value); }
function normalizeClientSyncFailureStage(value) { return original.normalizeClientSyncFailureStage(value); }
function classifyClientSyncDetailCode(value) { return original.classifyClientSyncDetailCode(value); }
module.exports = {
  countOverall, deriveClientOverall, deriveLegacyClientStatus, normalizeClientHealth,
  normalizeClientSyncDetailCode, normalizeClientSyncExitCode, normalizeClientSyncFailureStage,
  classifyClientSyncDetailCode
};
