'use strict';
const original = require('../../src/shared/clientSourceRegistration.js');
function claudeDesktopAppRoots() { return original.CLAUDE_DESKTOP_APP_ROOTS; }
function sourceMarkers() { return original.SOURCE_MARKERS; }
function wslDataMarkers() { return original.WSL_DATA_MARKERS; }
function markerClients() { return original.MARKER_CLIENTS; }
function simpleHostSourceRoots(client, home) { return original.simpleHostSourceRoots(client, home); }
module.exports = { claudeDesktopAppRoots, sourceMarkers, wslDataMarkers, markerClients, simpleHostSourceRoots };
