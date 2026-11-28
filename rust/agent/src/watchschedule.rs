use std::collections::HashSet;

const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;
const DEFAULT_DEBOUNCE_MS: u64 = 1500;
const DEFAULT_MAX_WAIT_MS: u64 = 5000;

fn clamp_timer_delay_ms(value: f64, fallback_ms: u64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        return fallback_ms;
    }
    (value as u64).clamp(1, MAX_TIMER_DELAY_MS)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchFire {
    Rearm { delay_ms: u64 },
    Fire { target_clients: Vec<String> },
}

/// Watch event coalescing state. Timer ownership stays outside so tests and the
/// Tokio runtime observe exactly the same state transitions.
pub struct WatchScheduler {
    debounce_ms: u64,
    max_wait_ms: u64,
    deadline_at_ms: Option<i64>,
    scheduled_clients: Vec<String>,
    scheduled_client_set: HashSet<String>,
    needs_full_scan: bool,
}

impl WatchScheduler {
    pub fn new(debounce_ms: f64, max_wait_ms: f64) -> Self {
        let debounce_ms = clamp_timer_delay_ms(debounce_ms, DEFAULT_DEBOUNCE_MS);
        let max_wait_ms = clamp_timer_delay_ms(max_wait_ms, DEFAULT_MAX_WAIT_MS).max(debounce_ms);
        Self {
            debounce_ms,
            max_wait_ms,
            deadline_at_ms: None,
            scheduled_clients: Vec::new(),
            scheduled_client_set: HashSet::new(),
            needs_full_scan: false,
        }
    }

    fn record_clients(&mut self, event_clients: &[String]) {
        if event_clients.is_empty() {
            self.needs_full_scan = true;
            return;
        }
        for client in event_clients {
            if self.scheduled_client_set.insert(client.clone()) {
                self.scheduled_clients.push(client.clone());
            }
        }
    }

    pub fn note_tick_failure(&mut self) {
        self.needs_full_scan = true;
    }

    pub fn take_watch_clients(&mut self, additional_clients: &[String]) -> Vec<String> {
        let clients = if self.needs_full_scan {
            Vec::new()
        } else {
            let mut seen = self.scheduled_client_set.clone();
            let mut clients = self.scheduled_clients.clone();
            for client in additional_clients {
                if seen.insert(client.clone()) {
                    clients.push(client.clone());
                }
            }
            clients
        };
        self.scheduled_clients.clear();
        self.scheduled_client_set.clear();
        self.needs_full_scan = false;
        clients
    }

    /// Record one source event batch and return the replacement debounce delay.
    pub fn schedule_event(
        &mut self,
        event_clients: &[String],
        now_ms: i64,
        tick_in_flight: bool,
    ) -> u64 {
        self.record_clients(event_clients);
        if tick_in_flight {
            self.deadline_at_ms = None;
        } else if self.deadline_at_ms.is_none() {
            self.deadline_at_ms = Some(now_ms + self.max_wait_ms as i64);
        }
        match self.deadline_at_ms {
            None => self.debounce_ms,
            Some(deadline) => (deadline - now_ms).clamp(1, self.debounce_ms as i64) as u64,
        }
    }

    /// Fire the armed debounce. A mid-tick fire re-arms without queueing onto
    /// the active scan; there is deliberately no cooldown after completion.
    pub fn fire(&mut self, tick_in_flight: bool) -> WatchFire {
        if tick_in_flight {
            self.deadline_at_ms = None;
            return WatchFire::Rearm {
                delay_ms: self.debounce_ms,
            };
        }
        self.deadline_at_ms = None;
        WatchFire::Fire {
            target_clients: self.take_watch_clients(&[]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lone_event_uses_debounce_before_ceiling() {
        let mut scheduler = WatchScheduler::new(1500.0, 5000.0);
        assert_eq!(
            scheduler.schedule_event(&[String::from("claude")], 0, false),
            1500
        );
        assert_eq!(
            scheduler.fire(false),
            WatchFire::Fire {
                target_clients: vec![String::from("claude")]
            }
        );
    }

    #[test]
    fn continuous_storm_is_bounded_by_max_wait() {
        let mut scheduler = WatchScheduler::new(1500.0, 5000.0);
        let client = [String::from("claude")];
        assert_eq!(scheduler.schedule_event(&client, 0, false), 1500);
        assert_eq!(scheduler.schedule_event(&client, 1400, false), 1500);
        assert_eq!(scheduler.schedule_event(&client, 2900, false), 1500);
        assert_eq!(scheduler.schedule_event(&client, 4400, false), 600);
    }

    #[test]
    fn mid_tick_fire_rearms_without_clearing_clients() {
        let mut scheduler = WatchScheduler::new(1500.0, 5000.0);
        let client = [String::from("claude")];
        scheduler.schedule_event(&client, 0, true);
        assert_eq!(scheduler.fire(true), WatchFire::Rearm { delay_ms: 1500 });
        assert_eq!(
            scheduler.fire(false),
            WatchFire::Fire {
                target_clients: vec![String::from("claude")]
            }
        );
    }

    #[test]
    fn mid_tick_fire_pauses_the_max_wait_ceiling() {
        let mut scheduler = WatchScheduler::new(1500.0, 5000.0);
        let client = [String::from("claude")];
        assert_eq!(scheduler.schedule_event(&client, 0, false), 1500);
        assert_eq!(scheduler.fire(true), WatchFire::Rearm { delay_ms: 1500 });
        assert_eq!(scheduler.schedule_event(&client, 2000, false), 1500);
        assert_eq!(scheduler.schedule_event(&client, 3400, false), 1500);
    }

    #[test]
    fn target_scope_unions_in_insertion_order() {
        let mut scheduler = WatchScheduler::new(1500.0, 5000.0);
        scheduler.schedule_event(&[String::from("claude"), String::from("codex")], 0, false);
        scheduler.schedule_event(&[String::from("claude"), String::from("zed")], 100, false);
        assert_eq!(
            scheduler.fire(false),
            WatchFire::Fire {
                target_clients: vec![
                    String::from("claude"),
                    String::from("codex"),
                    String::from("zed")
                ]
            }
        );
    }

    #[test]
    fn empty_event_or_failure_means_full_scan_once() {
        let mut scheduler = WatchScheduler::new(1500.0, 5000.0);
        scheduler.schedule_event(&[], 0, false);
        assert_eq!(
            scheduler.fire(false),
            WatchFire::Fire {
                target_clients: Vec::new()
            }
        );
        scheduler.schedule_event(&[String::from("claude")], 0, false);
        assert_eq!(
            scheduler.take_watch_clients(&[]),
            vec![String::from("claude")]
        );
        scheduler.schedule_event(&[String::from("zed")], 0, false);
        scheduler.note_tick_failure();
        assert_eq!(scheduler.take_watch_clients(&[]), Vec::<String>::new());
    }

    #[test]
    fn invalid_delays_fall_back_and_max_wait_is_floored() {
        let scheduler = WatchScheduler::new(f64::NAN, 10.0);
        assert_eq!(scheduler.debounce_ms, 1500);
        assert_eq!(scheduler.max_wait_ms, 1500);
    }
}
