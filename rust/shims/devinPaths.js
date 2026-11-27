'use strict';
const original = require('../../src/shared/providers/devin/paths.js');
function devinClient() { return original.DEVIN_CLIENT; }
function devinCliSourceCheckId() { return original.DEVIN_CLI_SOURCE_CHECK_ID; }
function devinDesktopSourceCheckId() { return original.DEVIN_DESKTOP_SOURCE_CHECK_ID; }
function devinCliDbDirs(options) { return original.devinCliDbDirs(options); }
function devinCliDbPaths(options) { return original.devinCliDbPaths(options); }
function devinDesktopAcpDirs(options) { return original.devinDesktopAcpDirs(options); }
module.exports = { devinClient, devinCliSourceCheckId, devinDesktopSourceCheckId, devinCliDbDirs, devinCliDbPaths, devinDesktopAcpDirs };
