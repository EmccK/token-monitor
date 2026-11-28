use serde_json::Value;

use crate::scan::{collection_clock_ms, local_today_key};

#[derive(Default)]
pub struct HistorySchedule {
    last_history_at_ms: i64,
    last_day_key: Option<String>,
}

impl HistorySchedule {
    pub fn plan(
        &mut self,
        now_ms: i64,
        interval_ms: f64,
        enabled: bool,
    ) -> Result<(bool, String), String> {
        let today_key = local_today_key(now_ms)?;
        let force = self
            .last_day_key
            .as_deref()
            .is_some_and(|previous| previous != today_key);
        let include = collectorcore_rs::port::should_include_history(
            Value::from(now_ms),
            Value::from(self.last_history_at_ms),
            Value::from(interval_ms),
            Value::Bool(force),
            Value::Bool(enabled),
        )?
        .as_bool()
        .unwrap_or(false);
        if include {
            self.last_history_at_ms = now_ms;
        }
        Ok((include, today_key))
    }

    pub fn last_day_key(&self) -> Option<&str> {
        self.last_day_key.as_deref()
    }

    pub fn finish(&mut self, today_key: String) {
        self.last_day_key = Some(today_key);
    }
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

    #[test]
    fn first_tick_includes_history_and_immediate_next_does_not() {
        let mut schedule = HistorySchedule::default();
        let now = 1_779_000_000_000i64;
        let (include, day) = schedule.plan(now, 900_000.0, true).unwrap();
        assert!(include);
        schedule.finish(day);
        let (include, _) = schedule.plan(now + 1000, 900_000.0, true).unwrap();
        assert!(!include);
        let (include, _) = schedule.plan(now + 900_000, 900_000.0, true).unwrap();
        assert!(include);
    }

    #[test]
    fn disabled_history_never_includes() {
        let mut schedule = HistorySchedule::default();
        let (include, _) = schedule.plan(now_ms(), 900_000.0, false).unwrap();
        assert!(!include);
    }
}
