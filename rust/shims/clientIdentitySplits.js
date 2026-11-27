'use strict';
const original = require('../../src/shared/clientIdentitySplits.js');
function clientIdentityGeneration() { return original.CLIENT_IDENTITY_GENERATION; }
function clientIdentitySplits() { return original.CLIENT_IDENTITY_SPLITS; }
function isPreSplitEntry(entry) { return original.isPreSplitEntry(entry); }
function mergedClientIdFor(value) { return original.mergedClientIdFor(value); }
function seedSplitClients(clientsCsv, options) { return original.seedSplitClients(clientsCsv, options); }
function splitClientIdFor(value) { return original.splitClientIdFor(value); }
module.exports = {
  clientIdentityGeneration, clientIdentitySplits, isPreSplitEntry,
  mergedClientIdFor, seedSplitClients, splitClientIdFor
};
