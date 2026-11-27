'use strict';
const original = require('../../src/shared/collector.js');
function clientActivityDaysFromHistory(history) { return original.clientActivityDaysFromHistory(history); }
function mergeClientActivityDays(previous, history, todayPeriod, todayKey) { return original.mergeClientActivityDays(previous, history, todayPeriod, todayKey); }
module.exports = { clientActivityDaysFromHistory, mergeClientActivityDays };
