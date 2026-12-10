use serde_json::Value;

use crate::scan::{collection_calendar_key, collection_clock_ms, local_today_key};

/// Execution-time history/input state owned by the collector runtime. The two
/// input revisions are deliberately independent of the usage anchor: once a
/// change has been observed it is consumed even if that scan later fails.
#[derive(Debug, Default)]
pub struct HistoryExecutionState {
    last_history_at_ms: i64,
    pricing_revision: Option<String>,
    source_revision: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryExecutionPlan {
    pub today_key: String,
    pub calendar_key: String,
    pub include_history: bool,
    pub local_day_rolled_over: bool,
    pub inputs_invalidated: bool,
    pub pricing_changed: bool,
    pub sources_changed: bool,
    pub timezone_changed: bool,
}

impl HistoryExecutionState {
    pub fn initialize_revisions(&mut self, pricing_revision: String, source_revision: String) {
        self.pricing_revision.get_or_insert(pricing_revision);
        self.source_revision.get_or_insert(source_revision);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn plan(
        &mut self,
        now_ms: i64,
        interval_ms: f64,
        enabled: bool,
        force_history: bool,
        anchor_date_key: Option<&str>,
        anchor_calendar_key: Option<&str>,
        tick_pricing_revision: &str,
        tick_source_revision: &str,
    ) -> Result<HistoryExecutionPlan, String> {
        self.plan_for_keys(
            now_ms,
            interval_ms,
            enabled,
            force_history,
            anchor_date_key,
            anchor_calendar_key,
            tick_pricing_revision,
            tick_source_revision,
            &local_today_key(now_ms)?,
            &collection_calendar_key(now_ms)?,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_for_keys(
        &mut self,
        now_ms: i64,
        interval_ms: f64,
        enabled: bool,
        force_history: bool,
        anchor_date_key: Option<&str>,
        anchor_calendar_key: Option<&str>,
        tick_pricing_revision: &str,
        tick_source_revision: &str,
        today_key: &str,
        calendar_key: &str,
    ) -> Result<HistoryExecutionPlan, String> {
        // A collector runtime starts with no observed input revision. The first
        // execution initializes that baseline; later executions compare against
        // it. Continuous mode performs the same initialization explicitly at
        // startup so pre-first-tick input changes are still observed once.
        self.pricing_revision
            .get_or_insert_with(|| tick_pricing_revision.to_string());
        self.source_revision
            .get_or_insert_with(|| tick_source_revision.to_string());

        let timezone_changed = anchor_calendar_key.is_some_and(|saved| saved != calendar_key);
        let pricing_changed = self.pricing_revision.as_deref() != Some(tick_pricing_revision);
        let sources_changed = self.source_revision.as_deref() != Some(tick_source_revision);
        let inputs_invalidated = pricing_changed || sources_changed || timezone_changed;
        if inputs_invalidated {
            self.last_history_at_ms = 0;
            self.pricing_revision = Some(tick_pricing_revision.to_string());
            self.source_revision = Some(tick_source_revision.to_string());
        }

        // Input invalidation clears the anchor before the rollover question is
        // asked. When both happen together, the tick is forced by the input
        // change but is not a midnight rollover finalization.
        let local_day_rolled_over =
            !inputs_invalidated && anchor_date_key.is_some_and(|saved| saved != today_key);
        let include_history = collectorcore_rs::port::should_include_history(
            Value::from(now_ms),
            Value::from(self.last_history_at_ms),
            Value::from(interval_ms),
            Value::Bool(
                force_history
                    || local_day_rolled_over
                    || pricing_changed
                    || sources_changed
                    || timezone_changed,
            ),
            Value::Bool(enabled),
        )?
        .as_bool()
        .unwrap_or(false);
        if include_history {
            self.last_history_at_ms = now_ms;
        }
        Ok(HistoryExecutionPlan {
            today_key: today_key.to_string(),
            calendar_key: calendar_key.to_string(),
            include_history,
            local_day_rolled_over,
            inputs_invalidated,
            pricing_changed,
            sources_changed,
            timezone_changed,
        })
    }

    pub fn last_history_at_ms(&self) -> i64 {
        self.last_history_at_ms
    }
}

/// A file time as Node's `stat.mtime.toISOString()` renders it: libuv's
/// seconds and nanoseconds become fractional milliseconds, and `dateFromMs`
/// applies `Math.round` (halves toward +infinity) before building the `Date`.
/// Truncating instead lands a millisecond early on every file whose
/// sub-millisecond part is half or more.
pub fn iso_from_file_time(time: std::time::SystemTime) -> String {
    let ms = match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => {
            duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1e6
        }
        Err(error) => {
            let duration = error.duration();
            -(duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1e6)
        }
    };
    iso_from_ms(limitscore_rs::js::math_round(ms) as i64)
}

pub fn iso_from_ms(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .map(|timestamp| {
            let zoned = timestamp.to_zoned(jiff::tz::TimeZone::UTC);
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
                zoned.year(),
                zoned.month(),
                zoned.day(),
                zoned.hour(),
                zoned.minute(),
                zoned.second(),
                zoned.millisecond()
            )
        })
        .unwrap_or_else(|_| String::from("1970-01-01T00:00:00.000Z"))
}

pub fn now_ms() -> i64 {
    collection_clock_ms()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tickschedule::{TickRequest, TickRunScheduler, TickSubmit};

    fn initialized() -> HistoryExecutionState {
        let mut state = HistoryExecutionState::default();
        state.initialize_revisions(String::from("pricing-a"), String::from("source-a"));
        state
    }

    fn adjacent_day_pair() -> (i64, i64) {
        const DAY_MS: i64 = 24 * 60 * 60 * 1000;
        let base = 1_772_000_000_000i64;
        for offset in 0..370 {
            let first = base + offset * DAY_MS;
            let second = first + DAY_MS;
            if local_today_key(first).unwrap() != local_today_key(second).unwrap()
                && collection_calendar_key(first).unwrap()
                    == collection_calendar_key(second).unwrap()
            {
                return (first, second);
            }
        }
        panic!("no adjacent day pair with a stable calendar key found");
    }

    #[test]
    fn folded_interval_request_is_replanned_at_execution_time() {
        let (fired_at, executed_at) = adjacent_day_pair();
        let anchor_day = local_today_key(fired_at).unwrap();
        let anchor_calendar = collection_calendar_key(fired_at).unwrap();
        let mut scheduler = TickRunScheduler::default();
        assert!(matches!(
            scheduler.submit(TickRequest::new("watch")),
            TickSubmit::Start(_)
        ));
        let mut interval = TickRequest::new("interval");
        interval.today_only = true;
        interval.includes_interval = true;
        assert_eq!(scheduler.submit(interval), TickSubmit::Folded);
        let execution = scheduler.finish(false).expect("folded interval execution");
        assert!(!execution.request.force_history);

        let mut history = initialized();
        history.last_history_at_ms = fired_at;
        let plan = history
            .plan(
                executed_at,
                900_000.0,
                true,
                execution.request.force_history,
                Some(&anchor_day),
                Some(&anchor_calendar),
                "pricing-a",
                "source-a",
            )
            .unwrap();
        assert!(plan.local_day_rolled_over);
        assert!(plan.include_history);
    }

    #[test]
    fn failed_history_scan_does_not_roll_back_last_history_at() {
        let now = 1_772_000_000_000i64;
        let today = local_today_key(now).unwrap();
        let calendar = collection_calendar_key(now).unwrap();
        let mut history = initialized();
        let first = history
            .plan(
                now,
                900_000.0,
                true,
                false,
                Some(&today),
                Some(&calendar),
                "pricing-a",
                "source-a",
            )
            .unwrap();
        assert!(first.include_history);
        assert_eq!(history.last_history_at_ms(), now);

        // The scan failure itself performs no state rollback. A nearby ordinary
        // tick therefore does not pay for another history scan.
        let second = history
            .plan(
                now + 1_000,
                900_000.0,
                true,
                false,
                Some(&today),
                Some(&calendar),
                "pricing-a",
                "source-a",
            )
            .unwrap();
        assert!(!second.include_history);
    }

    #[test]
    fn input_invalidation_is_consumed_once_and_precedes_rollover() {
        let (_, executed_at) = adjacent_day_pair();
        let old_anchor_day =
            crate::scan::day_key_add_days(&local_today_key(executed_at).unwrap(), -1).unwrap();
        let calendar = collection_calendar_key(executed_at).unwrap();
        let mut history = initialized();
        history.last_history_at_ms = executed_at;

        let invalidated = history
            .plan(
                executed_at,
                900_000.0,
                true,
                false,
                Some(&old_anchor_day),
                Some(&calendar),
                "pricing-b",
                "source-a",
            )
            .unwrap();
        assert!(invalidated.inputs_invalidated);
        assert!(invalidated.pricing_changed);
        assert!(!invalidated.local_day_rolled_over);
        assert!(invalidated.include_history);

        // Even after a scan failure, the already consumed input change is not a
        // new change on the next execution. The anchor was cleared by the caller,
        // so there is no rollover force either.
        let next = history
            .plan(
                executed_at + 1_000,
                900_000.0,
                true,
                false,
                None,
                None,
                "pricing-b",
                "source-a",
            )
            .unwrap();
        assert!(!next.inputs_invalidated);
        assert!(!next.include_history);

        let changed_again = history
            .plan(
                executed_at + 2_000,
                900_000.0,
                true,
                false,
                None,
                None,
                "pricing-c",
                "source-a",
            )
            .unwrap();
        assert!(changed_again.inputs_invalidated);
        assert!(changed_again.include_history);
    }

    #[test]
    fn disabled_history_never_includes() {
        let now = now_ms();
        let mut history = initialized();
        let plan = history
            .plan(
                now,
                900_000.0,
                false,
                true,
                None,
                None,
                "pricing-a",
                "source-a",
            )
            .unwrap();
        assert!(!plan.include_history);
    }

    /// Expected values are what Node's `fs.statSync(file).mtime.toISOString()`
    /// printed for files stamped with exactly these nanosecond times.
    #[test]
    fn file_time_rounds_like_node_stat_mtime() {
        let at =
            |secs: u64, nanos: u32| std::time::UNIX_EPOCH + std::time::Duration::new(secs, nanos);
        for (secs, nanos, want) in [
            (1_700_000_000, 499_900, "2023-11-14T22:13:20.001Z"),
            (1_700_000_000, 500_000, "2023-11-14T22:13:20.001Z"),
            (1_700_000_000, 500_010, "2023-11-14T22:13:20.001Z"),
            (1_700_000_000, 999_900, "2023-11-14T22:13:20.001Z"),
            (1_700_000_000, 123_456_700, "2023-11-14T22:13:20.123Z"),
            (1_700_000_000, 999_600_000, "2023-11-14T22:13:21.000Z"),
            (1_700_000_000, 835_815_154, "2023-11-14T22:13:20.836Z"),
        ] {
            assert_eq!(
                iso_from_file_time(at(secs, nanos)),
                want,
                "{secs}.{nanos:09}"
            );
        }
    }
}
