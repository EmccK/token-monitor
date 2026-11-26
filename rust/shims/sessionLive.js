'use strict';
const original = require('../../src/shared/sessionLive.js');
function normalizeLiveActivity(value) { return original.normalizeLiveActivity(value); }
function normalizeReasoningEffort(value) { return original.normalizeReasoningEffort(value); }
function isSessionReasoningEffortClient(client) { return original.isSessionReasoningEffortClient(client); }
function canReplaceLiveActivity(previous, next, now) { return original.canReplaceLiveActivity(previous, next, now); }
function sessionWithActivity(period, key, session, now) { return original.sessionWithActivity(period, key, session, now); }
function liveActivityExpiryAt(session, now) { return original.liveActivityExpiryAt(session, now); }
function contextTone(percentLeft) { return original.contextTone(percentLeft); }
function isArchivedSession(session) { return original.isArchivedSession(session); }
function isGrokBotSession(session, key) { return original.isGrokBotSession(session, key); }
function isRunningSession(session, now) { return original.isRunningSession(session, now); }
function sessionActivityState(session, now) { return original.sessionActivityState(session, now); }
function sessionContextForRow(session, now) { return original.sessionContextForRow(session, now); }
function sessionPromptCacheForRow(session, now) { return original.sessionPromptCacheForRow(session, now); }
function nextPromptCacheChangeAt(sessions, now) { return original.nextPromptCacheChangeAt(sessions, now); }
function nextSessionStatusChangeAt(sessions, now) { return original.nextSessionStatusChangeAt(sessions, now); }
function sessionContextRow(session) { return original.sessionContextRow(session); }
function sessionContextWindow(session) { return original.sessionContextWindow(session); }
function sessionStateMarkup(classes) { return original.sessionStateMarkup(classes); }
module.exports = {
  normalizeLiveActivity, normalizeReasoningEffort, isSessionReasoningEffortClient,
  canReplaceLiveActivity, sessionWithActivity, liveActivityExpiryAt, contextTone,
  isArchivedSession, isGrokBotSession, isRunningSession, sessionActivityState,
  sessionContextForRow, sessionPromptCacheForRow, nextPromptCacheChangeAt,
  nextSessionStatusChangeAt, sessionContextRow, sessionContextWindow, sessionStateMarkup
};
