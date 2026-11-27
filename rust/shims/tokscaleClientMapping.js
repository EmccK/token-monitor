'use strict';
const original = require('../../src/shared/tokscaleClientMapping.js');
function tokscaleClientAliases() { return original.TOKSCALE_CLIENT_ALIASES; }
function tokscaleClientGroups() { return original.TOKSCALE_CLIENT_GROUPS; }
function tokscaleCustomScanClientIds(client) { return original.tokscaleCustomScanClientIds(client); }
function tokscaleScanClientIds(client) { return original.tokscaleScanClientIds(client); }
module.exports = {
  tokscaleClientAliases, tokscaleClientGroups,
  tokscaleCustomScanClientIds, tokscaleScanClientIds
};
