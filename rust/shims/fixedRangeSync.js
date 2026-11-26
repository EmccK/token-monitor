'use strict';
const original = require('../../src/shared/fixedRangeSync.js');
function dailyRangeKeys(...args) { return original.dailyRangeKeys(...args); }
function encodeFixedRangeSnapshot(...args) { return original.encodeFixedRangeSnapshot(...args); }
function decodeFixedRangePeriod(...args) { return original.decodeFixedRangePeriod(...args); }
function legacyFixedRangeView(...args) { return original.legacyFixedRangeView(...args); }
function removedPagedClients(...args) { return original.removedPagedClients(...args); }
function restorePagedClientSessions(...args) { return original.restorePagedClientSessions(...args); }
function redactDailyRangeSnapshot(...args) { return original.redactDailyRangeSnapshot(...args); }
function admitFixedRangeIndex(...args) { return original.admitFixedRangeIndex(...args); }
function admitFixedRangePage(...args) { return original.admitFixedRangePage(...args); }
function rangesMatchDeviceDay(...args) { return original.rangesMatchDeviceDay(...args); }
function fixedRangeRowKey(...args) { return original.fixedRangeRowKey(...args); }
function compareFixedRangeRows(...args) { return original.compareFixedRangeRows(...args); }
module.exports = { dailyRangeKeys, encodeFixedRangeSnapshot, decodeFixedRangePeriod, legacyFixedRangeView, removedPagedClients, restorePagedClientSessions, redactDailyRangeSnapshot, admitFixedRangeIndex, admitFixedRangePage, rangesMatchDeviceDay, fixedRangeRowKey, compareFixedRangeRows };
