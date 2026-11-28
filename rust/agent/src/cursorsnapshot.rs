use serde_json::{Map, Value};
use sha2::Digest;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorSnapshotContext {
    pub day: String,
    pub pricing: String,
    pub calendar: String,
}

#[derive(Clone, Debug)]
pub struct CursorSnapshot {
    pub context: CursorSnapshotContext,
    desired_context: CursorSnapshotContext,
    pub revision: u64,
    pub today: Value,
    pub month: Value,
    pub all_time: Value,
    pub graph: Value,
    pub days: Option<Value>,
    pub graph_failed: bool,
}

#[derive(Clone, Debug)]
pub struct CursorSnapshotRead {
    pub today: Value,
    pub month: Value,
    pub all_time: Value,
    pub graph: Value,
    pub days: Option<Value>,
    pub graph_failed: bool,
}

pub enum PublishOutcome {
    Published { changed: bool },
    ContextSuperseded,
}

impl CursorSnapshot {
    pub fn empty(context: CursorSnapshotContext) -> Self {
        Self {
            desired_context: context.clone(),
            context,
            revision: 0,
            today: serde_json::json!({ "entries": [] }),
            month: serde_json::json!({ "entries": [] }),
            all_time: serde_json::json!({ "entries": [] }),
            graph: Value::Null,
            days: None,
            graph_failed: false,
        }
    }

    /// Move the desired scan context. A true result means the next refresh must
    /// reread the offline cache even if no sync is due.
    pub fn request_context(&mut self, next: CursorSnapshotContext) -> bool {
        if next == self.desired_context {
            return false;
        }
        self.desired_context = next;
        true
    }

    pub fn desired_context(&self) -> &CursorSnapshotContext {
        &self.desired_context
    }

    /// Adopt one complete offline cache read. Partial reads are never passed
    /// here; callers keep the previous immutable snapshot on scan failure.
    pub fn publish_read(
        &mut self,
        current: &CursorSnapshotContext,
        read: CursorSnapshotRead,
    ) -> PublishOutcome {
        if *current != self.desired_context {
            return PublishOutcome::ContextSuperseded;
        }
        let changed = self.revision == 0
            || self.context != *current
            || report_content(&self.today) != report_content(&read.today)
            || report_content(&self.month) != report_content(&read.month)
            || report_content(&self.all_time) != report_content(&read.all_time)
            || graph_content(&self.graph) != graph_content(&read.graph)
            || self.graph_failed != read.graph_failed
            || days_content(self.days.as_ref()) != days_content(read.days.as_ref());
        if changed {
            self.context = current.clone();
            self.today = read.today;
            self.month = read.month;
            self.all_time = read.all_time;
            self.graph = read.graph;
            self.days = read.days;
            self.graph_failed = read.graph_failed;
            self.revision += 1;
        }
        PublishOutcome::Published { changed }
    }
}

fn sorted_json_rows(value: &Value) -> Value {
    let Some(rows) = value.as_array() else {
        return value.clone();
    };
    let mut rows = rows.clone();
    rows.sort_by_key(|row| serde_json::to_string(row).unwrap_or_default());
    Value::Array(rows)
}

pub fn report_content(report: &Value) -> Value {
    let Some(object) = report.as_object() else {
        return report.clone();
    };
    let mut content = object.clone();
    if let Some(entries) = content.get("entries").cloned() {
        content.insert(String::from("entries"), sorted_json_rows(&entries));
    }
    if let Some(sessions) = content.get("sessions").cloned() {
        content.insert(String::from("sessions"), sorted_json_rows(&sessions));
    }
    content.remove("processingTimeMs");
    Value::Object(content)
}

pub fn graph_content(graph: &Value) -> Value {
    let Some(object) = graph.as_object() else {
        return graph.clone();
    };
    let mut content = object.clone();
    if let Some(Value::Object(meta)) = content.get("meta").cloned() {
        let mut meta = meta.clone();
        meta.remove("generatedAt");
        content.insert(String::from("meta"), Value::Object(meta));
    }
    if let Some(contributions) = content.get("contributions").cloned()
        && let Some(days) = contributions.as_array()
    {
        let contributions = days
            .iter()
            .map(|day| {
                let Some(day_object) = day.as_object() else {
                    return day.clone();
                };
                let mut day_object = day_object.clone();
                if let Some(clients) = day_object.get("clients").cloned() {
                    day_object.insert(String::from("clients"), sorted_json_rows(&clients));
                }
                Value::Object(day_object)
            })
            .collect();
        content.insert(String::from("contributions"), Value::Array(contributions));
    }
    Value::Object(content)
}

pub fn days_content(days: Option<&Value>) -> Value {
    let Some(Value::Object(days)) = days else {
        return Value::Null;
    };
    let content = days
        .iter()
        .map(|(name, report)| (name.clone(), report_content(report)))
        .collect::<Map<_, _>>();
    Value::Object(content)
}

/// Key of the exact cached usage a snapshot was built from. Revision numbers
/// are process-local; this key is what a persisted anchor can compare after a
/// restart.
pub fn snapshot_usage_key(snapshot: &CursorSnapshot) -> Option<String> {
    if snapshot.revision == 0 {
        return None;
    }
    let mut hash = sha2::Sha256::new();
    for report in [&snapshot.today, &snapshot.month, &snapshot.all_time] {
        hash.update(
            serde_json::to_string(&report_content(report))
                .expect("snapshot report serialization failed"),
        );
        hash.update("\n");
    }
    if snapshot.days.is_some() {
        hash.update(
            serde_json::to_string(&days_content(snapshot.days.as_ref()))
                .expect("snapshot days serialization failed"),
        );
        hash.update("\n");
    }
    Some(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn context() -> CursorSnapshotContext {
        CursorSnapshotContext {
            day: String::from("2026-11-28"),
            pricing: String::from("pricing-v1"),
            calendar: String::from("UTC|gregory"),
        }
    }

    fn read(entries: Value) -> CursorSnapshotRead {
        CursorSnapshotRead {
            today: json!({ "entries": entries, "processingTimeMs": 1 }),
            month: json!({ "entries": [] }),
            all_time: json!({ "entries": [] }),
            graph: Value::Null,
            days: None,
            graph_failed: false,
        }
    }

    #[test]
    fn reordered_rows_and_processing_time_do_not_increment_revision() {
        let mut snapshot = CursorSnapshot::empty(context());
        let first = read(json!([{ "id": "a", "tokens": 1 }, { "id": "b", "tokens": 2 }]));
        let outcome = snapshot.publish_read(&context(), first);
        assert!(matches!(
            outcome,
            PublishOutcome::Published { changed: true }
        ));
        assert_eq!(snapshot.revision, 1);

        let mut second = read(json!([{ "id": "b", "tokens": 2 }, { "id": "a", "tokens": 1 }]));
        second.today["processingTimeMs"] = json!(999);
        let outcome = snapshot.publish_read(&context(), second);
        assert!(matches!(
            outcome,
            PublishOutcome::Published { changed: false }
        ));
        assert_eq!(snapshot.revision, 1);
    }

    #[test]
    fn changed_rows_increment_revision() {
        let mut snapshot = CursorSnapshot::empty(context());
        snapshot.publish_read(&context(), read(json!([{ "id": "a" }])));
        let outcome = snapshot.publish_read(&context(), read(json!([{ "id": "b" }])));
        assert!(matches!(
            outcome,
            PublishOutcome::Published { changed: true }
        ));
        assert_eq!(snapshot.revision, 2);
    }

    #[test]
    fn graph_noise_and_graph_row_order_are_ignored() {
        let mut snapshot = CursorSnapshot::empty(context());
        let mut first = read(json!([]));
        first.graph = json!({
            "meta": { "generatedAt": "one", "totalTokens": 3 },
            "contributions": [{ "date": "2026-11-28", "clients": [{ "id": "a" }, { "id": "b" }] }]
        });
        snapshot.publish_read(&context(), first);
        let mut second = read(json!([]));
        second.graph = json!({
            "meta": { "generatedAt": "two", "totalTokens": 3 },
            "contributions": [{ "date": "2026-11-28", "clients": [{ "id": "b" }, { "id": "a" }] }]
        });
        let outcome = snapshot.publish_read(&context(), second);
        assert!(matches!(
            outcome,
            PublishOutcome::Published { changed: false }
        ));
        assert_eq!(snapshot.revision, 1);
    }

    #[test]
    fn native_day_movement_changes_snapshot_even_when_periods_match() {
        let mut snapshot = CursorSnapshot::empty(context());
        let mut first = read(json!([]));
        first.days = Some(json!({ "2026-11-28": { "entries": [{ "tokens": 1 }] } }));
        snapshot.publish_read(&context(), first);
        let first_key = snapshot_usage_key(&snapshot).unwrap();

        let mut second = read(json!([]));
        second.days = Some(json!({ "2026-11-27": { "entries": [{ "tokens": 1 }] } }));
        let outcome = snapshot.publish_read(&context(), second);
        assert!(matches!(
            outcome,
            PublishOutcome::Published { changed: true }
        ));
        assert_eq!(snapshot.revision, 2);
        assert_ne!(snapshot_usage_key(&snapshot).unwrap(), first_key);
    }

    #[test]
    fn matching_content_under_new_context_still_increments_revision() {
        let mut snapshot = CursorSnapshot::empty(context());
        snapshot.publish_read(&context(), read(json!([])));
        let next = CursorSnapshotContext {
            pricing: String::from("pricing-v2"),
            ..context()
        };
        assert!(snapshot.request_context(next.clone()));
        let outcome = snapshot.publish_read(&next, read(json!([])));
        assert!(matches!(
            outcome,
            PublishOutcome::Published { changed: true }
        ));
        assert_eq!(snapshot.revision, 2);
        assert_eq!(snapshot.context, next);
    }

    #[test]
    fn superseded_context_is_not_published() {
        let mut snapshot = CursorSnapshot::empty(context());
        let other = CursorSnapshotContext {
            day: String::from("2026-11-29"),
            ..context()
        };
        let outcome = snapshot.publish_read(&other, read(json!([])));
        assert!(matches!(outcome, PublishOutcome::ContextSuperseded));
        assert_eq!(snapshot.revision, 0);
        assert_eq!(snapshot_usage_key(&snapshot), None);
    }

    #[test]
    fn report_graph_status_and_context_dimensions_each_invalidate_snapshot() {
        let mut requested = context();
        let mut snapshot = CursorSnapshot::empty(requested.clone());
        let mut graph_failed = false;
        for step in 0..12 {
            let mut next = read(json!([{ "id": "stable", "tokens": 1 }]));
            next.graph = json!({
                "meta": { "version": 1, "dateRange": { "start": "2026-11-28", "end": "2026-11-28" } },
                "contributions": []
            });
            next.graph_failed = graph_failed;
            match step {
                0..=2 => {
                    let report = match step {
                        0 => &mut next.today,
                        1 => &mut next.month,
                        _ => &mut next.all_time,
                    };
                    report["totalTokens"] = json!(2);
                }
                3 => next.today["warnings"] = json!(["unpriced model"]),
                4 => next.graph["contributions"] = json!([{ "date": "2025-01-01", "clients": [] }]),
                5 => next.graph["meta"]["version"] = json!(2),
                6 => {
                    next.graph["meta"]["dateRange"] =
                        json!({ "start": "2025-01-01", "end": "2026-11-28" })
                }
                7 => next.graph_failed = true,
                8 => next.graph_failed = false,
                9 => requested.day = String::from("2026-11-29"),
                10 => requested.pricing = String::from("pricing-v2"),
                11 => requested.calendar = String::from("Asia/Hong_Kong|-480"),
                _ => {}
            }
            let before = snapshot.revision;
            snapshot.request_context(requested.clone());
            let outcome = snapshot.publish_read(&requested, next);
            if step == 0 {
                assert!(matches!(
                    outcome,
                    PublishOutcome::Published { changed: true }
                ));
            } else {
                assert!(
                    matches!(outcome, PublishOutcome::Published { changed: true }),
                    "step {step}"
                );
            }
            assert_eq!(snapshot.revision, before + 1, "step {step}");
            graph_failed = snapshot.graph_failed;
        }
    }
}
