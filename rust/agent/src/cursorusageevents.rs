use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

/// Cursor cache roots follow TOKSCALE_CONFIG_DIR only. Unlike the general
/// tokscale config path, XDG_CONFIG_HOME/APPDATA do not move this cache.
pub fn cursor_cache_dir(
    env: &std::collections::HashMap<String, String>,
    home_dir: &str,
    platform: &str,
) -> PathBuf {
    if let Some(override_dir) = env.get("TOKSCALE_CONFIG_DIR")
        && !override_dir.trim().is_empty()
    {
        return PathBuf::from(override_dir).join("cursor-cache");
    }
    tokscale_home_dir(env, home_dir, platform)
        .join(".config")
        .join("tokscale")
        .join("cursor-cache")
}

fn tokscale_home_dir(
    env: &std::collections::HashMap<String, String>,
    home_dir: &str,
    platform: &str,
) -> PathBuf {
    if platform == "win32"
        && let Some(home) = env.get("HOME")
    {
        let trimmed = home.trim();
        if windows_native_absolute_path(trimmed) {
            return PathBuf::from(trimmed);
        }
    }
    PathBuf::from(home_dir)
}

fn windows_native_absolute_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\'))
        || (bytes.len() >= 5
            && (bytes[0] == b'/' || bytes[0] == b'\\')
            && (bytes[1] == b'/' || bytes[1] == b'\\')
            && bytes[2..]
                .iter()
                .position(|b| *b == b'/' || *b == b'\\')
                .is_some_and(|slash| {
                    slash > 0
                        && slash + 1 < bytes[2..].len()
                        && bytes[2 + slash + 1] != b'/'
                        && bytes[2 + slash + 1] != b'\\'
                }))
}

fn live_cache_file(name: &str) -> bool {
    if !name.starts_with("usage") || !name.ends_with(".json") || name.len() < "usage.json".len() {
        return false;
    }
    let middle = &name["usage".len()..name.len() - ".json".len()];
    middle.is_empty()
        || (middle.starts_with('.')
            && middle.len() > 1
            && !middle[1..].contains('/')
            && !middle[1..].contains('\\'))
}

fn archive_cache_file(name: &str) -> bool {
    name.starts_with("usage") && name.ends_with(".json")
}

fn account_id_for_cache_file(file_name: &str) -> String {
    if file_name == "usage.json" {
        return String::from("active");
    }
    let start = "usage.".len();
    let end = file_name.len().saturating_sub(".json".len());
    let stem = if start <= end {
        &file_name[start..end]
    } else {
        ""
    };
    let mut out = String::new();
    for unit in stem.encode_utf16() {
        let ch = char::from_u32(u32::from(unit));
        if let Some(ch) = ch
            && (ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        {
            out.push(ch);
            continue;
        }
        out.push('-');
    }
    if out.is_empty() {
        String::from("unknown")
    } else {
        out
    }
}

fn millisecond_timestamp(value: Option<&Value>) -> f64 {
    let Some(value) = value else { return 0.0 };
    if let Some(number) = jssemantics::as_number(value) {
        return if number.is_finite() {
            number.trunc()
        } else {
            0.0
        };
    }
    let converted = jssemantics::string_convert(value);
    let text = jssemantics::js_trim(&converted);
    let integer = text.len() > usize::from(text.starts_with('-'))
        && text
            .bytes()
            .enumerate()
            .all(|(index, byte)| byte.is_ascii_digit() || (index == 0 && byte == b'-'));
    if integer {
        return jssemantics::string_to_number(text);
    }
    jssemantics::parse_lenient_date_ms(text).map_or(0.0, |ms| ms as f64)
}

fn token_count(value: Option<&Value>) -> f64 {
    let number = value.map_or(f64::NAN, jssemantics::to_number);
    if number.is_finite() {
        number.trunc().max(0.0)
    } else {
        0.0
    }
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

fn utc_day_key(time_ms: f64) -> String {
    let days = (time_ms / 86_400_000.0).floor() as i64;
    let (year, month, day) = civil_from_days(days);
    let year_text = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    };
    format!("{year_text}-{month:02}-{day:02}")
}

fn nullish_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => jssemantics::string_convert(value),
    }
}

fn session_id_for(event: &Value, account_id: Option<&str>, time: f64) -> Option<String> {
    let conversation_id = nullish_string(event.get("conversationId"));
    let conversation_id = jssemantics::js_trim(&conversation_id);
    if !conversation_id.is_empty() {
        return Some(String::from(conversation_id));
    }
    account_id.map(|account| format!("cursor-{account}-{}", utc_day_key(time)))
}

#[derive(Debug)]
struct CacheFile {
    path: PathBuf,
    name: String,
    archived: bool,
    signature: String,
}

fn mtime_ms(metadata: &std::fs::Metadata) -> f64 {
    let Ok(modified) = metadata.modified() else {
        return 0.0;
    };
    match modified.duration_since(UNIX_EPOCH) {
        Ok(duration) => {
            duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1e6
        }
        Err(error) => {
            let duration = error.duration();
            -(duration.as_secs() as f64 * 1000.0 + f64::from(duration.subsec_nanos()) / 1e6)
        }
    }
}

fn add_cache_files(files: &mut Vec<CacheFile>, folder: &Path, archived: bool, live: bool) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let matches = if live {
            live_cache_file(&name)
        } else {
            archive_cache_file(&name)
        };
        if !matches {
            continue;
        }
        let path = folder.join(&name);
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let path_text = path.to_string_lossy().into_owned();
        let mtime = jssemantics::number_to_string(mtime_ms(&metadata));
        files.push(CacheFile {
            signature: format!("{path_text}:{}:{mtime}", metadata.len()),
            path,
            name,
            archived,
        });
    }
}

fn cache_files(dir: &Path) -> Vec<CacheFile> {
    let mut files = Vec::new();
    add_cache_files(&mut files, dir, false, true);
    add_cache_files(&mut files, &dir.join("archive"), true, false);
    files.sort_by(|left, right| {
        jssemantics::utf16_cmp(&left.path.to_string_lossy(), &right.path.to_string_lossy())
    });
    files
}

#[derive(Clone, Debug, PartialEq)]
struct CacheEventRef {
    session_id: String,
    total_tokens: f64,
}

/// A complete snapshot of the Cursor JSON cache. `sessions_at` intentionally
/// answers exact `(time, totalTokens)` matches only; ambiguity is the caller's
/// signal not to link a legacy row.
#[derive(Clone, Debug, PartialEq)]
pub struct CursorUsageEventSnapshot {
    signature: String,
    by_time: HashMap<u64, Vec<CacheEventRef>>,
}

impl CursorUsageEventSnapshot {
    #[cfg(test)]
    pub(crate) fn from_events_for_test(events: &[(i64, &str, i64)]) -> Self {
        let mut by_time: HashMap<u64, Vec<CacheEventRef>> = HashMap::new();
        for (time, session_id, total_tokens) in events {
            by_time
                .entry(time_key(*time as f64))
                .or_default()
                .push(CacheEventRef {
                    session_id: String::from(*session_id),
                    total_tokens: *total_tokens as f64,
                });
        }
        Self {
            signature: String::from("test"),
            by_time,
        }
    }

    pub fn signature(&self) -> &str {
        &self.signature
    }

    pub fn sessions_at(&self, time: i64, total_tokens: i64) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for event in self
            .by_time
            .get(&time_key(time as f64))
            .into_iter()
            .flatten()
        {
            if event.total_tokens != total_tokens as f64 || !seen.insert(event.session_id.clone()) {
                continue;
            }
            out.push(event.session_id.clone());
        }
        out
    }
}

fn time_key(time: f64) -> u64 {
    if time == 0.0 {
        0.0f64.to_bits()
    } else {
        time.to_bits()
    }
}

/// File-signature cached Cursor usage-event index. The busy predicate is the
/// Cursor lifecycle lane; while it owns the cache this reader retains the last
/// complete snapshot instead of observing a partial sync/logout rewrite.
pub struct CursorUsageEventIndex {
    cache_dir: PathBuf,
    busy: Box<dyn Fn() -> bool + Send>,
    cached: Option<CursorUsageEventSnapshot>,
    #[cfg(test)]
    parse_count: usize,
}

impl CursorUsageEventIndex {
    pub fn new(cache_dir: PathBuf, busy: impl Fn() -> bool + Send + 'static) -> Self {
        Self {
            cache_dir,
            busy: Box::new(busy),
            cached: None,
            #[cfg(test)]
            parse_count: 0,
        }
    }

    pub fn read(&mut self) -> Option<&CursorUsageEventSnapshot> {
        if (self.busy)() {
            return self.cached.as_ref();
        }
        let files = cache_files(&self.cache_dir);
        let signature = files
            .iter()
            .map(|file| file.signature.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if self
            .cached
            .as_ref()
            .is_some_and(|cached| cached.signature == signature)
        {
            return self.cached.as_ref();
        }

        let mut by_time: HashMap<u64, Vec<CacheEventRef>> = HashMap::new();
        for file in files {
            #[cfg(test)]
            {
                self.parse_count += 1;
            }
            let Ok(bytes) = std::fs::read(&file.path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            let Ok(json) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let Some(rows) = json.get("usageEventsDisplay").and_then(Value::as_array) else {
                continue;
            };
            let account_id = (!file.archived).then(|| account_id_for_cache_file(&file.name));
            for event in rows {
                let time = millisecond_timestamp(event.get("timestamp"));
                if time == 0.0
                    || jssemantics::js_trim(&nullish_string(event.get("model"))).is_empty()
                {
                    continue;
                }
                let Some(session_id) = session_id_for(event, account_id.as_deref(), time) else {
                    continue;
                };
                let usage = event.get("tokenUsage").cloned().unwrap_or(Value::Null);
                let total_tokens = token_count(usage.get("inputTokens"))
                    + token_count(usage.get("outputTokens"))
                    + token_count(usage.get("cacheReadTokens"))
                    + token_count(usage.get("cacheWriteTokens"));
                by_time
                    .entry(time_key(time))
                    .or_default()
                    .push(CacheEventRef {
                        session_id,
                        total_tokens,
                    });
            }
        }

        self.cached = Some(CursorUsageEventSnapshot { signature, by_time });
        self.cached.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn temp_root(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "tm-cursor-events-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn event(timestamp: &str, tokens: i64, extra: serde_json::Map<String, Value>) -> Value {
        let mut row = serde_json::json!({
            "timestamp": timestamp,
            "model": "default",
            "tokenUsage": {
                "inputTokens": tokens - 30,
                "outputTokens": 10,
                "cacheReadTokens": 15,
                "cacheWriteTokens": 5
            }
        });
        row.as_object_mut().unwrap().extend(extra);
        row
    }

    fn write_events(root: &Path, relative: &str, events: Vec<Value>) {
        let file = root.join(relative);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            file,
            serde_json::to_string(&serde_json::json!({ "usageEventsDisplay": events })).unwrap(),
        )
        .unwrap();
    }

    fn ms(text: &str) -> i64 {
        jssemantics::parse_iso_ms(text).unwrap()
    }

    #[test]
    fn cache_events_resolve_live_accounts_and_utc_fallback_days() {
        let root = temp_root("resolve");
        write_events(
            &root,
            "usage.json",
            vec![
                event("2026-08-13T23:42:39.510Z", 100, {
                    let mut extra = serde_json::Map::new();
                    extra.insert("conversationId".into(), Value::from(" conv-1 "));
                    extra
                }),
                event("2026-08-13T23:50:00.000Z", 200, serde_json::Map::new()),
            ],
        );
        write_events(
            &root,
            "usage.team-a.json",
            vec![event(
                "2026-08-14T01:00:00.000Z",
                300,
                serde_json::Map::new(),
            )],
        );
        let mut index = CursorUsageEventIndex::new(root.clone(), || false);
        let snapshot = index.read().unwrap();
        assert_eq!(
            snapshot.sessions_at(ms("2026-08-13T23:42:39.510Z"), 100),
            ["conv-1"]
        );
        assert_eq!(
            snapshot.sessions_at(ms("2026-08-13T23:50:00.000Z"), 200),
            ["cursor-active-2026-08-13"]
        );
        assert_eq!(
            snapshot.sessions_at(ms("2026-08-14T01:00:00.000Z"), 300),
            ["cursor-team-a-2026-08-14"]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn archived_cache_requires_a_conversation_and_duplicate_sessions_dedupe() {
        let root = temp_root("archive");
        write_events(
            &root,
            "archive/usage.team-b-2026-09-01T10-00-00.json",
            vec![
                event("2026-08-13T23:42:39.510Z", 100, {
                    let mut extra = serde_json::Map::new();
                    extra.insert("conversationId".into(), Value::from("conv-2"));
                    extra
                }),
                event("2026-08-13T23:50:00.000Z", 200, serde_json::Map::new()),
            ],
        );
        write_events(&root, "usage.last-sync-attempt.json.tmp", vec![]);
        write_events(
            &root,
            "usage.json",
            vec![event("2026-08-13T23:42:39.510Z", 100, {
                let mut extra = serde_json::Map::new();
                extra.insert("conversationId".into(), Value::from("conv-2"));
                extra
            })],
        );
        let mut index = CursorUsageEventIndex::new(root.clone(), || false);
        let snapshot = index.read().unwrap();
        assert_eq!(
            snapshot.sessions_at(ms("2026-08-13T23:42:39.510Z"), 100),
            ["conv-2"]
        );
        assert!(
            snapshot
                .sessions_at(ms("2026-08-13T23:50:00.000Z"), 200)
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_is_reparsed_only_after_a_file_signature_changes() {
        let root = temp_root("signature");
        write_events(
            &root,
            "usage.json",
            vec![event("2026-08-13T23:42:39.510Z", 100, {
                let mut extra = serde_json::Map::new();
                extra.insert("conversationId".into(), Value::from("s1"));
                extra
            })],
        );
        let mut index = CursorUsageEventIndex::new(root.clone(), || false);
        let first = index.read().unwrap().clone();
        assert!(index.read().unwrap().signature() == first.signature());
        assert_eq!(index.parse_count, 1);

        write_events(
            &root,
            "usage.json",
            vec![
                event("2026-08-13T23:42:39.510Z", 100, {
                    let mut extra = serde_json::Map::new();
                    extra.insert("conversationId".into(), Value::from("s1"));
                    extra
                }),
                event("2026-08-15T00:00:00.000Z", 50, {
                    let mut extra = serde_json::Map::new();
                    extra.insert("conversationId".into(), Value::from("s2"));
                    extra
                }),
            ],
        );
        let second = index.read().unwrap();
        assert_ne!(second.signature(), first.signature());
        assert_eq!(index.parse_count, 2);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_cache_is_an_empty_complete_index() {
        let root = temp_root("missing").join("absent");
        let mut index = CursorUsageEventIndex::new(root, || false);
        let snapshot = index.read().unwrap();
        assert_eq!(snapshot.signature(), "");
        assert!(snapshot.sessions_at(1000, 10).is_empty());
    }

    #[test]
    fn lifecycle_busy_retains_the_last_complete_index() {
        let root = temp_root("busy");
        write_events(
            &root,
            "usage.json",
            vec![event("2026-08-13T23:42:39.510Z", 100, {
                let mut extra = serde_json::Map::new();
                extra.insert("conversationId".into(), Value::from("s1"));
                extra
            })],
        );
        let busy = Arc::new(AtomicBool::new(false));
        let busy_flag = busy.clone();
        let mut index =
            CursorUsageEventIndex::new(root.clone(), move || busy_flag.load(Ordering::SeqCst));
        let at = ms("2026-08-13T23:42:39.510Z");
        assert_eq!(index.read().unwrap().sessions_at(at, 100), ["s1"]);

        write_events(
            &root,
            "usage.json",
            vec![event("2026-08-13T23:42:39.510Z", 100, {
                let mut extra = serde_json::Map::new();
                extra.insert("conversationId".into(), Value::from("s2"));
                extra
            })],
        );
        busy.store(true, Ordering::SeqCst);
        assert_eq!(index.read().unwrap().sessions_at(at, 100), ["s1"]);
        busy.store(false, Ordering::SeqCst);
        assert_eq!(index.read().unwrap().sessions_at(at, 100), ["s2"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_file_names_and_account_ids_follow_tokscale_rules() {
        for (name, live) in [
            ("usage.json", true),
            ("usage.a.json", true),
            ("usage..json", false),
            ("usage...json", true),
            ("usage.a.json.tmp", false),
            ("usagejson", false),
        ] {
            assert_eq!(live_cache_file(name), live, "{name}");
        }
        for name in ["usage.json", "usage..json", "usagewhatever.json"] {
            assert!(archive_cache_file(name), "{name}");
        }
        assert_eq!(account_id_for_cache_file("usage.json"), "active");
        assert_eq!(account_id_for_cache_file("usage.team-a.json"), "team-a");
        assert_eq!(account_id_for_cache_file("usage.a b.json"), "a-b");
    }

    #[tokio::test]
    async fn actual_cursor_lifecycle_busy_retains_last_complete_index() {
        let root = temp_root("lifecycle");
        write_events(
            &root,
            "usage.json",
            vec![event("2026-08-13T23:42:39.510Z", 100, {
                let mut extra = serde_json::Map::new();
                extra.insert("conversationId".into(), Value::from("s1"));
                extra
            })],
        );
        let lifecycle = crate::cursorlifecycle::CursorLifecycle::default();
        let busy_lifecycle = lifecycle.clone();
        let mut index = CursorUsageEventIndex::new(root.clone(), move || busy_lifecycle.busy());
        let at = ms("2026-08-13T23:42:39.510Z");
        assert_eq!(index.read().unwrap().sessions_at(at, 100), ["s1"]);

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let operation_lifecycle = lifecycle.clone();
        let operation = tokio::spawn(async move {
            operation_lifecycle
                .with(|| async move {
                    let _ = entered_tx.send(());
                    let _ = release_rx.await;
                })
                .await;
        });
        entered_rx.await.unwrap();
        write_events(
            &root,
            "usage.json",
            vec![event("2026-08-13T23:42:39.510Z", 100, {
                let mut extra = serde_json::Map::new();
                extra.insert("conversationId".into(), Value::from("s2"));
                extra
            })],
        );
        assert_eq!(index.read().unwrap().sessions_at(at, 100), ["s1"]);
        let _ = release_tx.send(());
        operation.await.unwrap();
        assert_eq!(index.read().unwrap().sessions_at(at, 100), ["s2"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_dir_follows_only_tokscale_config_dir() {
        let mut env = std::collections::HashMap::new();
        env.insert("TOKSCALE_CONFIG_DIR".into(), String::from("/tmp/isolated"));
        env.insert("XDG_CONFIG_HOME".into(), String::from("/tmp/xdg"));
        assert_eq!(
            cursor_cache_dir(&env, "/home/u", "linux"),
            PathBuf::from("/tmp/isolated/cursor-cache")
        );
        env.insert("TOKSCALE_CONFIG_DIR".into(), String::from("   "));
        assert_eq!(
            cursor_cache_dir(&env, "/home/u", "linux"),
            PathBuf::from("/home/u/.config/tokscale/cursor-cache")
        );
    }
}
