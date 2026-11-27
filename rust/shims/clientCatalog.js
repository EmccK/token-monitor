'use strict';
const original = require('../../src/shared/clientCatalog.js');
function clientCatalog() { return original.CLIENT_CATALOG; }
function nonCatalogClientLabels() { return original.NON_CATALOG_CLIENT_LABELS; }
function clientIds() { return original.CLIENT_IDS; }
function defaultClientIds() { return original.DEFAULT_CLIENT_IDS; }
function forkOnlyClientIds() { return original.FORK_ONLY_CLIENT_IDS; }
function clientLabels() { return original.CLIENT_LABELS; }
function knownClientList() { return original.KNOWN_CLIENT_LIST; }
module.exports = {
  clientCatalog, nonCatalogClientLabels, clientIds, defaultClientIds,
  forkOnlyClientIds, clientLabels, knownClientList
};
