'use strict';
const original = require('../../src/shared/watchPolicy.js');
function watchPollingEnvOverride(env) { return original.watchPollingEnvOverride(env); }
function watchPollingForbidden(env) { return original.watchPollingForbidden(env); }
function resolveWatchUsePolling(preferred, env) { return original.resolveWatchUsePolling(preferred, env); }
function chokidarPollingEnv(env) { return original.chokidarPollingEnv(env); }
function isSelfWatchSqliteSidecarEvent(filePath, rootsByClient) { return original.isSelfWatchSqliteSidecarEvent(filePath, rootsByClient); }
module.exports = { watchPollingEnvOverride, watchPollingForbidden, resolveWatchUsePolling, chokidarPollingEnv, isSelfWatchSqliteSidecarEvent };
