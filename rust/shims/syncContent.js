'use strict';
const original = require('../../src/shared/syncContent.js');
function sharedSyncKinds() { return original.SHARED_SYNC_KINDS; }
function normalizeSharedSyncValue(kind, value) { return original.normalizeSharedSyncValue(kind, value); }
function emptySharedSyncDocument() { return original.emptySharedSyncDocument(); }
function nextSharedSyncDocument(kind, stored, payload) { return original.nextSharedSyncDocument(kind, stored, payload); }
function syncContentCapability(enabled) { return original.syncContentCapability(enabled); }
function syncSessionTitlesEnabled(value) { return original.syncSessionTitlesEnabled(value); }
function normalizeTitlePolicy(policy) { return original.normalizeTitlePolicy(policy); }
function nextTitlePolicy(policy, enabled) { return original.nextTitlePolicy(policy, enabled); }
function acceptsSessionTitles(serverEnabled, policy, generation) { return original.acceptsSessionTitles(serverEnabled, policy, generation); }
module.exports = { sharedSyncKinds, normalizeSharedSyncValue, emptySharedSyncDocument, nextSharedSyncDocument, syncContentCapability, syncSessionTitlesEnabled, normalizeTitlePolicy, nextTitlePolicy, acceptsSessionTitles };
