'use strict';
const original = require('../../src/shared/clientTracking.js');
function defaultClients() { return original.DEFAULT_CLIENTS; }
function knownClients() { return original.KNOWN_CLIENTS; }
function legacyClientIdAliases() { return original.LEGACY_CLIENT_ID_ALIASES; }
function normalizeTrackedClientId(value) { return original.normalizeTrackedClientId(value); }
function normalizeClientsCsv(value) { return original.normalizeClientsCsv(value); }
function clientsCsvForSetting(value, fallback) { return original.clientsCsvForSetting(value, fallback); }
module.exports = {
  defaultClients, knownClients, legacyClientIdAliases,
  normalizeTrackedClientId, normalizeClientsCsv, clientsCsvForSetting
};
