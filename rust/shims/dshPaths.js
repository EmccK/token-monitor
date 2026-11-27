'use strict';
const original = require('../../src/shared/providers/dsh/paths.js');
function dshClient() { return original.DSH_CLIENT; }
function dshSourceCheckId() { return original.DSH_SOURCE_CHECK_ID; }
function resolveDshHome(options) { return original.resolveDshHome(options); }
function resolveDshSessionsDir(options) { return original.resolveDshSessionsDir(options); }
module.exports = { dshClient, dshSourceCheckId, resolveDshHome, resolveDshSessionsDir };
