'use strict';
const original = require('../../src/shared/fixedRangeUploads.js');
function retireFixedRangeSnapshot(...args) { return original.retireFixedRangeSnapshot(...args); }
// rememberFixedRangeObservation returns undefined; its whole effect is the in-place
// mutation of `record`. Return the post-call record so the mutation is observable.
function rememberFixedRangeObservation(...args) { original.rememberFixedRangeObservation(...args); return args[0]; }
function hasCurrentFixedRangeObservation(...args) { return original.hasCurrentFixedRangeObservation(...args); }
function withoutFixedRangeObservation(...args) { return original.withoutFixedRangeObservation(...args); }
function fixedRangeRequestPages(...args) { return original.fixedRangeRequestPages(...args); }
module.exports = { retireFixedRangeSnapshot, rememberFixedRangeObservation, hasCurrentFixedRangeObservation, withoutFixedRangeObservation, fixedRangeRequestPages };
