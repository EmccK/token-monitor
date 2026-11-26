'use strict';
const original = require('../../src/shared/subscriptionDisplay.js');
function intervals() { return original.INTERVALS; }
function kinds() { return original.KINDS; }
function activeSubscriptions(subscriptions, today) { return original.activeSubscriptions(subscriptions, today); }
function addMonthsAnchored(anchor, monthsToAdd) { return original.addMonthsAnchored(anchor, monthsToAdd); }
function amountUnits(subscription) { return original.amountUnits(subscription); }
function amountUsd(subscription, currencyApi) { return original.amountUsd(subscription, currencyApi); }
function bindingFromAccount(account) { return original.bindingFromAccount(account); }
function convertMinor(amountMinor, fromCurrency, toCurrency, currencyApi) { return original.convertMinor(amountMinor, fromCurrency, toCurrency, currencyApi); }
function coverageEndDate(subscription, today) { return original.coverageEndDate(subscription, today); }
function coverageStopDate(subscription) { return original.coverageStopDate(subscription); }
function daysBetween(fromDate, toDate) { return original.daysBetween(fromDate, toDate); }
function daysUntilRenewal(subscription, today) { return original.daysUntilRenewal(subscription, today); }
function elapsedPeriods(subscription, today) { return original.elapsedPeriods(subscription, today); }
function emptySubscriptionDocument() { return original.emptySubscriptionDocument(); }
function firstTopUpDate(record) { return original.firstTopUpDate(record); }
function intervalMonths(subscription) { return original.intervalMonths(subscription); }
function isBalanceOnlyAccount(provider) { return original.isBalanceOnlyAccount(provider); }
function isStaleSubscriptionWrite(stored, baseUpdatedAt) { return original.isStaleSubscriptionWrite(stored, baseUpdatedAt); }
function isTopUp(record) { return original.isTopUp(record); }
function lastTopUp(record) { return original.lastTopUp(record); }
function matchProviderAccount(subscription, providers) { return original.matchProviderAccount(subscription, providers); }
function monthlyAmountUsd(subscription, currencyApi, today) { return original.monthlyAmountUsd(subscription, currencyApi, today); }
function monthlyTotalUsd(subscriptions, currencyApi, today) { return original.monthlyTotalUsd(subscriptions, currencyApi, today); }
function needsRebinding(subscription, providers) { return original.needsRebinding(subscription, providers); }
function nextRenewalDate(subscription, today) { return original.nextRenewalDate(subscription, today); }
function normalizeSubscription(input, options) { return original.normalizeSubscription(input, options); }
function normalizeSubscriptions(input, options) { return original.normalizeSubscriptions(input, options); }
function normalizeTopUps(input) { return original.normalizeTopUps(input); }
function paidToDateMinor(subscription, today) { return original.paidToDateMinor(subscription, today); }
function providerRollup(subscriptions, providerId, currencyApi, today) { return original.providerRollup(subscriptions, providerId, currencyApi, today); }
function subscribedMonths(subscription, today) { return original.subscribedMonths(subscription, today); }
function subscriptionDocument(subscriptions, options) { return original.subscriptionDocument(subscriptions, options); }
function todayString(now) { return original.todayString(now); }
function topUpEntries(record) { return original.topUpEntries(record); }
function topUpMonthMinor(record, today) { return original.topUpMonthMinor(record, today); }
function topUpProjection(record, balanceAmount, today, options) { return original.topUpProjection(record, balanceAmount, today, options); }
function topUpTotalMinor(record) { return original.topUpTotalMinor(record); }
function valueMultiple(monthlyUsd, usageCostUsd) { return original.valueMultiple(monthlyUsd, usageCostUsd); }
module.exports = { intervals, kinds, activeSubscriptions, addMonthsAnchored, amountUnits, amountUsd, bindingFromAccount, convertMinor, coverageEndDate, coverageStopDate, daysBetween, daysUntilRenewal, elapsedPeriods, emptySubscriptionDocument, firstTopUpDate, intervalMonths, isBalanceOnlyAccount, isStaleSubscriptionWrite, isTopUp, lastTopUp, matchProviderAccount, monthlyAmountUsd, monthlyTotalUsd, needsRebinding, nextRenewalDate, normalizeSubscription, normalizeSubscriptions, normalizeTopUps, paidToDateMinor, providerRollup, subscribedMonths, subscriptionDocument, todayString, topUpEntries, topUpMonthMinor, topUpProjection, topUpTotalMinor, valueMultiple };
