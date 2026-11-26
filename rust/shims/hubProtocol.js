'use strict';
const original = require('../../src/shared/hubProtocol.js');
function acceptsEncoding(source, encoding) { return original.acceptsEncoding(source, encoding); }
function headerValue(source, name) { return original.headerValue(source, name); }
function wantsMinimalResponse(source) { return original.wantsMinimalResponse(source); }
function wantsFreshnessEvents(source) { return original.wantsFreshnessEvents(source); }
function wantsDeltaEvents(source) { return original.wantsDeltaEvents(source); }
function applyFreshnessEvent(stats, event) { return original.applyFreshnessEvent(stats, event); }
function encodeSseEvent(event, data) { return original.encodeSseEvent(event, data); }
function freshnessEvent(stats, reason, at) { return original.freshnessEvent(stats, reason, at); }
function hubStatsContentKey(stats) { return original.hubStatsContentKey(stats); }
function prepareSseFanout(options) { return original.prepareSseFanout(options); }
function sseClientKinds(clients) { return original.sseClientKinds(clients); }
function sseFrameForClient(frames, client) { return original.sseFrameForClient(frames, client); }
module.exports = {
  acceptsEncoding, headerValue, wantsMinimalResponse, wantsFreshnessEvents, wantsDeltaEvents,
  applyFreshnessEvent, encodeSseEvent, freshnessEvent, hubStatsContentKey,
  prepareSseFanout, sseClientKinds, sseFrameForClient
};
