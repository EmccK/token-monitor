//! Port of the headless-relevant publication half of
//! `src/shared/usage/deviceState.js`: usage/limits channel merging, complete
//! baseline gating, epoch fencing and the immutable record shape. The cold
//! preview state is kept because it is part of that state machine, but the
//! headless runtime never enables progressive previews.

use serde_json::{Map, Value};

const PARTIAL_USAGE_CARRY_FIELDS: [&str; 17] = [
    "month",
    "allTime",
    "clientStatus",
    "clientHealth",
    "wslStatus",
    "periodWindows",
    "historyAvailable",
    "projectsEnabled",
    "allTimeProjectsOmitted",
    "allTimeProjectsIncomplete",
    "sessionDetailsOmitted",
    "periodProjectsOmitted",
    "nativeSessions",
    "nativeProjects",
    "nativeRanges",
    "nativeRangeWindows",
    "syncUploadIntervalMs",
];

fn has_own(value: &Value, key: &str) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.contains_key(key))
}

fn sanitize_period_container(container: &mut Map<String, Value>) -> Result<(), String> {
    for period_name in ["today", "month", "allTime"] {
        let Some(period) = container.get_mut(period_name) else {
            continue;
        };
        let Some(period_object) = period.as_object_mut() else {
            continue;
        };
        if !period_object.contains_key("sessions") {
            continue;
        }
        let sessions = period_object
            .get("sessions")
            .cloned()
            .unwrap_or(Value::Null);
        let filtered = reasonixsessionguard_rs::port::filter_reasonix_synthetic_sessions(sessions)?;
        period_object.insert(String::from("sessions"), filtered);
    }
    Ok(())
}

/// Reasonix synthetic rows are filtered at the device-state boundary, exactly
/// as in JS. Values in Rust are already JSON, so the ownership optimization
/// that mutates freshly deserialized worker summaries is unnecessary.
fn sanitize_usage_periods(mut value: Value) -> Result<Value, String> {
    let uses_periods_wrapper = value
        .get("periods")
        .is_some_and(|periods| periods.is_object());
    if uses_periods_wrapper {
        let mut periods = value
            .get("periods")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        sanitize_period_container(&mut periods)?;
        if let Some(object) = value.as_object_mut() {
            object.insert(String::from("periods"), Value::Object(periods));
        }
    } else if let Some(object) = value.as_object_mut() {
        sanitize_period_container(object)?;
    }
    Ok(value)
}

fn merge_period_windows(next: &mut Map<String, Value>, previous: &Map<String, Value>) {
    let Some(previous_windows) = previous.get("periodWindows") else {
        return;
    };
    let mut windows = previous_windows.as_object().cloned().unwrap_or_default();
    for period in ["today", "month", "allTime"] {
        if !next.contains_key(period) {
            continue;
        }
        let Some(window) = next
            .get("periodWindows")
            .and_then(|value| value.get(period))
            .filter(|value| jssemantics::truthy(value))
        else {
            continue;
        };
        windows.insert(period.to_string(), window.clone());
    }
    next.insert(String::from("periodWindows"), Value::Object(windows));
}

fn merge_usage_part(previous: Option<&Value>, incoming: Value) -> Result<Value, String> {
    let mut next = sanitize_usage_periods(incoming)?;
    if let Some(object) = next.as_object_mut() {
        object.shift_remove("limits");
    }
    let Some(previous) = previous else {
        return Ok(next);
    };
    let Some(next_object) = next.as_object_mut() else {
        return Ok(next);
    };
    if !next_object.contains_key("history")
        && let Some(history) = previous.get("history")
    {
        next_object.insert(String::from("history"), history.clone());
    }

    let partial = !next_object.contains_key("month") || !next_object.contains_key("allTime");
    if partial {
        if next_object.contains_key("periodWindows")
            && has_own(previous, "periodWindows")
            && let Some(previous_object) = previous.as_object()
        {
            merge_period_windows(next_object, previous_object);
        }
        if let Some(previous_object) = previous.as_object() {
            for field in PARTIAL_USAGE_CARRY_FIELDS {
                if !next_object.contains_key(field)
                    && let Some(value) = previous_object.get(field)
                {
                    next_object.insert(field.to_string(), value.clone());
                }
            }
        }
    }
    Ok(next)
}

fn record_from_parts(
    usage_part: &Value,
    envelope: &Map<String, Value>,
    limits: Option<&Value>,
) -> Value {
    let materialized = crate::sessionactivity::materialize_activity(usage_part);
    let mut record = materialized.as_object().cloned().unwrap_or_default();
    for (key, value) in envelope {
        // indexmap insertion retains the original position on replacement,
        // which is the same observable key order as a JS object spread.
        record.insert(key.clone(), value.clone());
    }
    if let Some(limits) = limits {
        record.shift_remove("limits");
        record.insert(String::from("limits"), limits.clone());
    }
    Value::Object(record)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordMeta {
    pub revision: u64,
    pub source: String,
    pub reason: String,
    pub epoch: u64,
}

#[derive(Clone, Debug)]
pub struct DevicePublication {
    pub record: Value,
    pub meta: RecordMeta,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColdPreviewMeta {
    pub source: String,
    pub reason: String,
    pub epoch: u64,
}

#[derive(Clone, Debug)]
pub struct ColdPreview {
    pub record: Value,
    pub meta: ColdPreviewMeta,
}

#[derive(Debug, Default)]
pub struct DeviceUpdate {
    pub publication: Option<DevicePublication>,
    pub cold_preview: Option<ColdPreview>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UpdateMeta {
    pub epoch: Option<u64>,
    pub preview: bool,
}

#[derive(Debug, Default)]
pub struct DeviceStateOptions {
    pub epoch: u64,
    pub envelope: Map<String, Value>,
    pub initial_limits: Option<Value>,
}

pub struct DeviceState {
    epoch: u64,
    envelope: Map<String, Value>,
    usage_part: Option<Value>,
    cold_usage_part: Option<Value>,
    limits_part: Option<Value>,
    published: Option<(Value, Option<Value>)>,
    has_complete_usage_baseline: bool,
    revision: u64,
    stopped: bool,
}

impl DeviceState {
    pub fn new(options: DeviceStateOptions) -> Self {
        Self {
            epoch: options.epoch,
            envelope: options.envelope,
            usage_part: None,
            cold_usage_part: None,
            limits_part: options.initial_limits,
            published: None,
            has_complete_usage_baseline: false,
            revision: 0,
            stopped: false,
        }
    }

    fn accepts(&self, meta: UpdateMeta) -> bool {
        !self.stopped && meta.epoch.is_none_or(|epoch| epoch == self.epoch)
    }

    fn record_from(&self, usage_part: &Value, limits_part: Option<&Value>) -> Value {
        record_from_parts(usage_part, &self.envelope, limits_part)
    }

    fn publish(&mut self, source: &str, reason: &str) -> Option<DevicePublication> {
        if self.usage_part.is_none() || self.stopped {
            return None;
        }
        let usage_part = self.usage_part.clone().expect("checked above");
        let limits_part = self.limits_part.clone();
        self.published = Some((usage_part.clone(), limits_part.clone()));
        let record = record_from_parts(&usage_part, &self.envelope, limits_part.as_ref());
        self.revision += 1;
        Some(DevicePublication {
            record,
            meta: RecordMeta {
                revision: self.revision,
                source: source.to_string(),
                reason: reason.to_string(),
                epoch: self.epoch,
            },
        })
    }

    pub fn update_usage(
        &mut self,
        summary: Value,
        reason: &str,
        meta: UpdateMeta,
    ) -> Result<DeviceUpdate, String> {
        if !self.accepts(meta) {
            return Ok(DeviceUpdate::default());
        }
        let cold = meta.preview && !self.has_complete_usage_baseline;
        let previous = if cold {
            self.cold_usage_part.as_ref()
        } else {
            self.usage_part.as_ref()
        };
        let next = merge_usage_part(previous, summary)?;
        if has_own(&next, "month") && has_own(&next, "allTime") {
            self.has_complete_usage_baseline = true;
        }
        if cold && !self.has_complete_usage_baseline {
            self.cold_usage_part = Some(next.clone());
            let preview = ColdPreview {
                record: self.record_from(&next, self.limits_part.as_ref()),
                meta: ColdPreviewMeta {
                    source: String::from("usage"),
                    reason: reason.to_string(),
                    epoch: self.epoch,
                },
            };
            return Ok(DeviceUpdate {
                publication: None,
                cold_preview: Some(preview),
            });
        }
        self.cold_usage_part = None;
        self.usage_part = Some(next);
        Ok(DeviceUpdate {
            publication: self.publish("usage", reason),
            cold_preview: None,
        })
    }

    pub fn update_limits(&mut self, limits: Value, reason: &str, meta: UpdateMeta) -> DeviceUpdate {
        if !self.accepts(meta) {
            return DeviceUpdate::default();
        }
        self.limits_part = Some(limits);
        let cold_preview = if !self.has_complete_usage_baseline {
            let usage = self
                .cold_usage_part
                .clone()
                .unwrap_or_else(|| Value::Object(Map::new()));
            Some(ColdPreview {
                record: self.record_from(&usage, self.limits_part.as_ref()),
                meta: ColdPreviewMeta {
                    source: String::from("limits"),
                    reason: reason.to_string(),
                    epoch: self.epoch,
                },
            })
        } else {
            None
        };
        DeviceUpdate {
            publication: self.publish("limits", reason),
            cold_preview,
        }
    }

    pub fn snapshot(&self) -> Option<Value> {
        let (usage_part, limits_part) = self.published.as_ref()?;
        Some(self.record_from(usage_part, limits_part.as_ref()))
    }

    pub fn stop(&mut self) {
        self.stopped = true;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn envelope() -> Map<String, Value> {
        let mut envelope = Map::new();
        envelope.insert(String::from("deviceId"), json!("dev"));
        envelope.insert(String::from("agentVersion"), json!("1"));
        envelope.insert(String::from("agentRuntime"), json!("headless-agent"));
        envelope
    }

    fn state(initial_limits: Option<Value>) -> DeviceState {
        DeviceState::new(DeviceStateOptions {
            epoch: 7,
            envelope: envelope(),
            initial_limits,
        })
    }

    fn complete_usage() -> Value {
        json!({
            "today": { "totalTokens": 1 },
            "month": { "totalTokens": 2 },
            "allTime": { "totalTokens": 3 }
        })
    }

    fn keys(value: &Value) -> Vec<String> {
        value.as_object().unwrap().keys().cloned().collect()
    }

    #[test]
    fn limits_are_buffered_until_complete_usage_and_record_key_order_is_stable() {
        let mut device = state(Some(json!({
            "updatedAt": null,
            "refreshMs": 300000,
            "providers": []
        })));
        let update = device
            .update_usage(complete_usage(), "startup", UpdateMeta::default())
            .unwrap();
        let publication = update.publication.expect("complete usage publishes");
        assert_eq!(
            keys(&publication.record),
            vec![
                "today",
                "month",
                "allTime",
                "deviceId",
                "agentVersion",
                "agentRuntime",
                "limits"
            ]
        );
        assert_eq!(publication.meta.revision, 1);
        assert_eq!(publication.meta.source, "usage");
        assert_eq!(publication.meta.reason, "startup");
        assert_eq!(publication.meta.epoch, 7);
    }

    #[test]
    fn usage_can_never_control_limits_and_limits_only_publish_preserves_usage_updated_at() {
        let mut device = state(Some(json!({
            "updatedAt": null,
            "refreshMs": 300000,
            "providers": []
        })));
        let mut usage = complete_usage();
        usage
            .as_object_mut()
            .unwrap()
            .insert(String::from("updatedAt"), json!("2026-07-21T00:00:00.000Z"));
        usage.as_object_mut().unwrap().insert(
            String::from("limits"),
            json!({ "providers": [{ "credential": "sk-secret-cookie-value" }] }),
        );
        let first = device
            .update_usage(usage, "startup", UpdateMeta::default())
            .unwrap()
            .publication
            .expect("usage publish");
        assert!(!first.record.to_string().contains("sk-secret-cookie-value"));
        assert_eq!(first.record["limits"]["providers"], json!([]));

        let updated_limits = json!({
            "updatedAt": "2026-07-21T00:01:00.000Z",
            "refreshMs": 300000,
            "providers": [{ "provider": "claude", "status": "ok", "windows": [] }]
        });
        let second = device
            .update_limits(
                updated_limits.clone(),
                "startup-once",
                UpdateMeta::default(),
            )
            .publication
            .expect("limits publish after baseline");
        assert_eq!(second.meta.revision, 2);
        assert_eq!(second.meta.source, "limits");
        assert_eq!(
            second.record["updatedAt"],
            json!("2026-07-21T00:00:00.000Z")
        );
        assert_eq!(second.record["limits"], updated_limits);
        assert_eq!(
            keys(&second.record).last().map(String::as_str),
            Some("limits")
        );
    }

    #[test]
    fn partial_usage_carries_only_documented_fields_and_merges_scanned_period_windows() {
        let mut device = state(None);
        let baseline = json!({
            "today": { "totalTokens": 1 },
            "month": { "totalTokens": 2 },
            "allTime": { "totalTokens": 3 },
            "periodWindows": {
                "today": { "start": "d0" },
                "month": { "start": "m0" },
                "allTime": { "start": "a0" }
            },
            "historyAvailable": true,
            "projectsEnabled": false,
            "limits": { "providerControlled": false }
        });
        device
            .update_usage(baseline, "startup", UpdateMeta::default())
            .unwrap();
        let partial = json!({
            "today": { "totalTokens": 9 },
            "periodWindows": { "today": { "start": "d1" } }
        });
        let publication = device
            .update_usage(partial, "watch", UpdateMeta::default())
            .unwrap()
            .publication
            .expect("partial baseline update publishes");
        assert_eq!(publication.record["today"]["totalTokens"], json!(9));
        assert_eq!(publication.record["month"]["totalTokens"], json!(2));
        assert_eq!(publication.record["allTime"]["totalTokens"], json!(3));
        assert_eq!(publication.record["historyAvailable"], json!(true));
        assert_eq!(publication.record["projectsEnabled"], json!(false));
        assert_eq!(
            publication.record["periodWindows"],
            json!({
                "today": { "start": "d1" },
                "month": { "start": "m0" },
                "allTime": { "start": "a0" }
            })
        );
        assert!(
            !publication.record["limits"].is_object()
                || publication.record["limits"]
                    .get("providerControlled")
                    .is_none()
        );
    }

    #[test]
    fn cold_previews_never_publish_until_a_complete_baseline() {
        let mut device = state(None);
        let preview = device
            .update_usage(
                json!({ "today": { "totalTokens": 1 } }),
                "scan",
                UpdateMeta {
                    epoch: None,
                    preview: true,
                },
            )
            .unwrap();
        assert!(preview.publication.is_none());
        assert!(preview.cold_preview.is_some());
        assert!(device.snapshot().is_none());

        let complete = device
            .update_usage(
                json!({
                    "today": { "totalTokens": 2 },
                    "month": {},
                    "allTime": {}
                }),
                "scan",
                UpdateMeta {
                    epoch: None,
                    preview: true,
                },
            )
            .unwrap();
        assert!(complete.publication.is_some());
        assert!(device.snapshot().is_some());
    }

    #[test]
    fn stale_epoch_and_stop_are_synchronous_fences() {
        let mut device = state(None);
        let stale = device
            .update_usage(
                complete_usage(),
                "startup",
                UpdateMeta {
                    epoch: Some(6),
                    preview: false,
                },
            )
            .unwrap();
        assert!(stale.publication.is_none());
        assert_eq!(device.revision(), 0);
        assert!(
            device
                .update_usage(complete_usage(), "startup", UpdateMeta::default())
                .unwrap()
                .publication
                .is_some()
        );
        device.stop();
        assert!(
            device
                .update_limits(json!({"providers": []}), "limits", UpdateMeta::default())
                .publication
                .is_none()
        );
        assert_eq!(device.revision(), 1);
    }
}
