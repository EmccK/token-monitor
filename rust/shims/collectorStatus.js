'use strict';
const original = require('../../src/shared/collector.js');
function clientDataDirPresence(clientsCsv, options) { return original.clientDataDirPresence(clientsCsv, options); }
function statusFromSignals(clients, presence, usageClients) { return original.statusFromSignals(clients, presence, usageClients); }
function deriveClientStatus(clientsCsv, allTimePeriod, options) { return original.deriveClientStatus(clientsCsv, allTimePeriod, options); }
function wslPeriodsForPreview(wslAnchor, anchorDateKey, todayKey) { return original.wslPeriodsForPreview(wslAnchor, anchorDateKey, todayKey); }
module.exports = { clientDataDirPresence, statusFromSignals, deriveClientStatus, wslPeriodsForPreview };
