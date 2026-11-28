use std::collections::HashSet;

/// JS `forceSelfSync` / `sourceSelfSync`: absent, all clients, or an explicit
/// insertion-ordered client set. Merging follows `mergeSelfSyncSelection`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelfSyncSelection {
    All,
    Clients(Vec<String>),
}

pub fn merge_self_sync_selection(
    left: Option<SelfSyncSelection>,
    right: Option<SelfSyncSelection>,
) -> Option<SelfSyncSelection> {
    if matches!(left, Some(SelfSyncSelection::All)) || matches!(right, Some(SelfSyncSelection::All))
    {
        return Some(SelfSyncSelection::All);
    }
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for selection in [left, right].into_iter().flatten() {
        let SelfSyncSelection::Clients(clients) = selection else {
            continue;
        };
        for client in clients {
            if seen.insert(client.clone()) {
                merged.push(client);
            }
        }
    }
    (!merged.is_empty()).then_some(SelfSyncSelection::Clients(merged))
}

pub fn self_sync_selected(selection: Option<&SelfSyncSelection>, kind: &str) -> bool {
    match selection {
        Some(SelfSyncSelection::All) => true,
        Some(SelfSyncSelection::Clients(clients)) => clients.iter().any(|client| client == kind),
        None => false,
    }
}

pub fn self_sync_clients(selection: Option<&SelfSyncSelection>) -> Vec<String> {
    match selection {
        Some(SelfSyncSelection::All) => vec![String::from("cursor"), String::from("antigravity")],
        Some(SelfSyncSelection::Clients(clients)) => clients.clone(),
        None => Vec::new(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickRequest {
    pub reason: String,
    pub today_only: bool,
    pub target_clients: Vec<String>,
    pub force_history: bool,
    pub rollover_history_retry: bool,
    pub force_self_sync: Option<SelfSyncSelection>,
    pub source_self_sync: Option<SelfSyncSelection>,
    pub acknowledged_source_sync: Option<SelfSyncSelection>,
    pub activity_revision: Option<u64>,
    pub cursor_snapshot_refresh: bool,
    pub includes_interval: bool,
}

impl TickRequest {
    pub fn new(reason: &str) -> Self {
        Self {
            reason: reason.to_string(),
            today_only: false,
            target_clients: Vec::new(),
            force_history: false,
            rollover_history_retry: false,
            force_self_sync: None,
            source_self_sync: None,
            acknowledged_source_sync: None,
            activity_revision: None,
            cursor_snapshot_refresh: false,
            includes_interval: false,
        }
    }

    /// The full+history replay used after pricing or scan-source inputs changed
    /// mid-scan. Sync selections are deliberately cleared: the first scan already
    /// consumed them, and the replay must not pay for the same source event twice.
    pub fn input_replay(&self) -> Self {
        Self {
            force_history: true,
            today_only: false,
            target_clients: Vec::new(),
            force_self_sync: None,
            source_self_sync: None,
            acknowledged_source_sync: None,
            ..self.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingTargetScope {
    None,
    All,
    Clients(Vec<String>),
}

impl PendingTargetScope {
    fn merge(&mut self, today_only: bool, targets: &[String]) {
        if !today_only || targets.is_empty() {
            *self = PendingTargetScope::All;
            return;
        }
        if matches!(self, PendingTargetScope::All) {
            return;
        }
        let existing = match std::mem::replace(self, PendingTargetScope::None) {
            PendingTargetScope::Clients(existing) => existing,
            _ => Vec::new(),
        };
        let mut seen = existing.iter().cloned().collect::<HashSet<_>>();
        let mut merged = existing;
        for client in targets {
            if seen.insert(client.clone()) {
                merged.push(client.clone());
            }
        }
        *self = PendingTargetScope::Clients(merged);
    }
}

#[derive(Clone, Debug)]
struct PendingTick {
    force_history: bool,
    rollover_history_retry: bool,
    force_self_sync: Option<SelfSyncSelection>,
    source_self_sync: Option<SelfSyncSelection>,
    today_only: Option<bool>,
    target_scope: PendingTargetScope,
    activity_revision: Option<u64>,
    includes_interval: bool,
}

impl PendingTick {
    fn new(request: &TickRequest) -> Self {
        let mut pending = Self {
            force_history: request.force_history,
            rollover_history_retry: request.rollover_history_retry,
            force_self_sync: request.force_self_sync.clone(),
            source_self_sync: request.source_self_sync.clone(),
            today_only: Some(request.today_only),
            target_scope: PendingTargetScope::None,
            activity_revision: request.activity_revision,
            includes_interval: request.includes_interval,
        };
        pending
            .target_scope
            .merge(request.today_only, &request.target_clients);
        pending
    }

    fn merge(&mut self, request: &TickRequest) {
        self.force_history |= request.force_history;
        self.rollover_history_retry |= request.rollover_history_retry;
        self.force_self_sync = merge_self_sync_selection(
            self.force_self_sync.clone(),
            request.force_self_sync.clone(),
        );
        self.source_self_sync = merge_self_sync_selection(
            self.source_self_sync.clone(),
            request.source_self_sync.clone(),
        );
        self.today_only = Some(self.today_only.unwrap_or(request.today_only) && request.today_only);
        self.target_scope
            .merge(request.today_only, &request.target_clients);
        self.activity_revision = match (self.activity_revision, request.activity_revision) {
            (Some(left), Some(right)) => Some(left.max(right)),
            (Some(left), None) => Some(left),
            (None, Some(right)) => Some(right),
            (None, None) => None,
        };
        self.includes_interval |= request.includes_interval;
    }

    fn into_request(self) -> TickRequest {
        let today_only = self.today_only == Some(true);
        let target_clients = if today_only {
            match self.target_scope {
                PendingTargetScope::Clients(clients) => clients,
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        TickRequest {
            reason: String::from("coalesced"),
            today_only,
            target_clients,
            force_history: self.force_history,
            rollover_history_retry: self.rollover_history_retry,
            force_self_sync: self.force_self_sync,
            source_self_sync: self.source_self_sync,
            acknowledged_source_sync: None,
            activity_revision: self.activity_revision,
            // The JS pending merge deliberately does not carry this pre-lane marker.
            cursor_snapshot_refresh: false,
            includes_interval: self.includes_interval,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickExecution {
    pub request: TickRequest,
    pub input_replay_allowed: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TickSubmit {
    Start(TickExecution),
    Folded,
}

/// The collector's single-scan lane. Requests that arrive behind an active scan
/// are folded into one pending request; input replay budget is scoped to the
/// whole initiating run rather than to each scan.
#[derive(Default)]
pub struct TickRunScheduler {
    in_flight: bool,
    pending: Option<PendingTick>,
    input_replay_used: bool,
}

impl TickRunScheduler {
    pub fn is_busy(&self) -> bool {
        self.in_flight
    }

    pub fn submit(&mut self, request: TickRequest) -> TickSubmit {
        if self.in_flight {
            if let Some(pending) = &mut self.pending {
                pending.merge(&request);
            } else {
                self.pending = Some(PendingTick::new(&request));
            }
            return TickSubmit::Folded;
        }
        self.in_flight = true;
        self.input_replay_used = false;
        TickSubmit::Start(TickExecution {
            request,
            input_replay_allowed: true,
        })
    }

    /// Mark the active scan complete and return the coalesced replay, if one
    /// had accumulated behind it. `input_replay_used` is sticky until the run
    /// drains completely.
    pub fn finish(&mut self, input_replay_used: bool) -> Option<TickExecution> {
        self.input_replay_used |= input_replay_used;
        let Some(pending) = self.pending.take() else {
            self.in_flight = false;
            self.input_replay_used = false;
            return None;
        };
        Some(TickExecution {
            request: pending.into_request(),
            input_replay_allowed: !self.input_replay_used,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targeted(client: &str) -> TickRequest {
        let mut request = TickRequest::new("watch:test");
        request.today_only = true;
        request.target_clients = vec![client.to_string()];
        request
    }

    fn clients(value: &[&str]) -> Option<SelfSyncSelection> {
        Some(SelfSyncSelection::Clients(
            value.iter().map(|client| client.to_string()).collect(),
        ))
    }

    #[test]
    fn folded_full_request_downgrades_neither_scope_nor_width() {
        let mut scheduler = TickRunScheduler::default();
        assert!(matches!(
            scheduler.submit(TickRequest::new("interval")),
            TickSubmit::Start(_)
        ));
        assert_eq!(
            scheduler.submit(TickRequest::new("full")),
            TickSubmit::Folded
        );
        assert_eq!(scheduler.submit(targeted("claude")), TickSubmit::Folded);
        let execution = scheduler.finish(false).expect("coalesced execution");
        assert!(!execution.request.today_only);
        assert!(execution.request.target_clients.is_empty());
        assert_eq!(execution.request.reason, "coalesced");
    }

    #[test]
    fn folded_targeted_requests_union_in_insertion_order() {
        let mut scheduler = TickRunScheduler::default();
        let mut first = targeted("claude");
        first.reason = String::from("held");
        scheduler.submit(first);
        scheduler.submit(targeted("codex"));
        scheduler.submit(targeted("claude"));
        let execution = scheduler.finish(false).unwrap();
        assert!(execution.request.today_only);
        assert_eq!(execution.request.target_clients, vec!["codex", "claude"]);
    }

    #[test]
    fn today_only_uses_and_merge_and_empty_target_means_all_today() {
        let mut scheduler = TickRunScheduler::default();
        scheduler.submit(TickRequest::new("held"));
        scheduler.submit(targeted("claude"));
        let mut all_today = TickRequest::new("interval");
        all_today.today_only = true;
        scheduler.submit(all_today);
        let execution = scheduler.finish(false).unwrap();
        assert!(execution.request.today_only);
        assert!(execution.request.target_clients.is_empty());
    }

    #[test]
    fn pending_flags_merge_or_selections_union_and_activity_takes_max() {
        let mut scheduler = TickRunScheduler::default();
        scheduler.submit(TickRequest::new("held"));
        let mut first = targeted("claude");
        first.force_history = true;
        first.force_self_sync = clients(&["cursor"]);
        first.source_self_sync = clients(&["antigravity"]);
        first.activity_revision = Some(3);
        scheduler.submit(first);
        let mut second = targeted("codex");
        second.rollover_history_retry = true;
        second.force_self_sync = clients(&["antigravity"]);
        second.source_self_sync = clients(&["cursor"]);
        second.activity_revision = Some(7);
        scheduler.submit(second);
        let execution = scheduler.finish(false).unwrap();
        let request = execution.request;
        assert!(request.force_history);
        assert!(request.rollover_history_retry);
        assert_eq!(request.force_self_sync, clients(&["cursor", "antigravity"]));
        assert_eq!(
            request.source_self_sync,
            clients(&["antigravity", "cursor"])
        );
        assert_eq!(request.activity_revision, Some(7));
    }

    #[test]
    fn all_self_sync_selection_dominates_later_merges() {
        assert_eq!(
            merge_self_sync_selection(clients(&["cursor"]), Some(SelfSyncSelection::All)),
            Some(SelfSyncSelection::All)
        );
        assert!(self_sync_selected(Some(&SelfSyncSelection::All), "cursor"));
        assert!(self_sync_selected(clients(&["cursor"]).as_ref(), "cursor"));
        assert!(!self_sync_selected(
            clients(&["cursor"]).as_ref(),
            "antigravity"
        ));
    }

    #[test]
    fn input_replay_budget_spans_the_while_coalesced_run() {
        let mut scheduler = TickRunScheduler::default();
        scheduler.submit(TickRequest::new("first"));
        scheduler.submit(TickRequest::new("second"));
        let first_replay = scheduler.finish(true).expect("coalesced");
        assert!(!first_replay.input_replay_allowed);
        assert!(scheduler.finish(false).is_none());
        match scheduler.submit(TickRequest::new("new run")) {
            TickSubmit::Start(execution) => assert!(execution.input_replay_allowed),
            TickSubmit::Folded => panic!("new run must start"),
        }
    }

    #[test]
    fn input_replay_request_is_full_history_and_clears_sync_selections() {
        let mut request = targeted("cursor");
        request.force_self_sync = clients(&["cursor"]);
        request.source_self_sync = clients(&["cursor"]);
        let replay = request.input_replay();
        assert!(!replay.today_only);
        assert!(replay.target_clients.is_empty());
        assert!(replay.force_history);
        assert!(replay.force_self_sync.is_none());
        assert!(replay.source_self_sync.is_none());
        assert!(replay.acknowledged_source_sync.is_none());
    }
}
