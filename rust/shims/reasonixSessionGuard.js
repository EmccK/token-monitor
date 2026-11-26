'use strict';
const original = require('../../src/shared/providers/reasonix/sessionGuard.js');
function isReasonixSyntheticSession(session, key) { return original.isReasonixSyntheticSession(session, key); }
function filterReasonixSyntheticSessions(sessions) { return original.filterReasonixSyntheticSessions(sessions); }
module.exports = { isReasonixSyntheticSession, filterReasonixSyntheticSessions };
