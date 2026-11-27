'use strict';
const original = require('../../src/shared/providers/reasonix/paths.js');
function reasonixClient() { return original.REASONIX_CLIENT; }
function reasonixSourceCheckId() { return original.REASONIX_SOURCE_CHECK_ID; }
function cleanEnvDir(value, options) { return original.cleanEnvDir(value, options); }
function resolveReasonixHome(options) { return original.resolveReasonixHome(options); }
function resolveReasonixStatsDir(options) { return original.resolveReasonixStatsDir(options); }
module.exports = { reasonixClient, reasonixSourceCheckId, cleanEnvDir, resolveReasonixHome, resolveReasonixStatsDir };
