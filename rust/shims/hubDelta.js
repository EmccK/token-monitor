'use strict';
const original = require('../../src/shared/hubDelta.js');
function statsPatch(previous, next) { return original.statsPatch(previous, next); }
function applyStatsPatch(stats, patch) { return original.applyStatsPatch(stats, patch); }
module.exports = { statsPatch, applyStatsPatch };
