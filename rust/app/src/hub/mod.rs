//! The hub server shell in Rust: shared state, configuration, time and wire helpers.
//! Mirrors `src/hub/server.js` + `src/shared/http.js` byte for byte.

pub mod json;
pub mod shell;
pub mod sse;
pub mod store;
pub mod timeutil;
pub mod v8json;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use std::str::FromStr;

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;

/// Server configuration, parsed from argv and environment like `src/hub/server.js`.
pub struct Config {
    pub port: u16,
    pub host: String,
    pub secret: String,
    pub stale_after_ms: f64,
    pub persist_interval_ms: f64,
    pub data_file: PathBuf,
    pub sync_session_titles: bool,
    pub deployment: Option<String>,
}

/// The live hub. Node keeps one object per process; the mutex is the same
/// single writer, one request at a time.
pub struct Hub {
    pub config: Config,
    pub store: store::Store,
    pub shell: shell::Shell,
    pub server_titles_enabled: bool,
}

static HUB: OnceLock<Mutex<Hub>> = OnceLock::new();

pub fn init(hub: Hub) {
    if (HUB.set(Mutex::new(hub))).is_err() {
        panic!("hub initialized twice");
    }
}

pub fn with<R>(f: impl FnOnce(&mut Hub) -> R) -> R {
    let mut lock = HUB
        .get()
        .expect("hub initialized")
        .lock()
        .expect("hub lock");
    f(&mut lock)
}

/// `--name value` / `--name=value` / `--flag` parsing, mirroring `parseArgs` in config.js.
pub fn parse_args(argv: &[String]) -> HashMap<String, String> {
    let mut args = HashMap::new();
    let mut index = 0;
    while index < argv.len() {
        let token = &argv[index];
        if !token.starts_with("--") {
            index += 1;
            continue;
        }
        let stripped = &token[2..];
        if stripped.is_empty() {
            index += 1;
            continue;
        }
        if let Some(eq) = stripped.find('=') {
            args.insert(stripped[..eq].to_string(), stripped[eq + 1..].to_string());
            index += 1;
            continue;
        }
        let next = argv.get(index + 1);
        match next {
            Some(value) if !value.starts_with("--") => {
                args.insert(stripped.to_string(), value.clone());
                index += 2;
            }
            _ => {
                args.insert(stripped.to_string(), String::from("__flag__"));
                index += 1;
            }
        }
    }
    args
}

fn env_or(args: &HashMap<String, String>, key: &str, env: &str, default: &str) -> String {
    if let Some(value) = args.get(key)
        && value != "__flag__"
    {
        return value.clone();
    }
    std::env::var(env).unwrap_or_else(|_| default.to_string())
}

pub fn config_from_argv(argv: &[String]) -> Config {
    let args = parse_args(argv);
    let port = env_or(&args, "port", "TOKEN_MONITOR_PORT", "17321")
        .parse::<f64>()
        .unwrap_or(17321.0) as u16;
    let host = env_or(&args, "host", "TOKEN_MONITOR_HOST", "0.0.0.0");
    let secret = env_or(&args, "secret", "TOKEN_MONITOR_SECRET", "")
        .trim()
        .to_string();
    let stale_after_ms = env_or(
        &args,
        "staleAfterMs",
        "TOKEN_MONITOR_STALE_AFTER_MS",
        "600000",
    )
    .parse::<f64>()
    .unwrap_or(600000.0);
    let persist_interval_ms = env_or(
        &args,
        "persistIntervalMs",
        "TOKEN_MONITOR_PERSIST_INTERVAL_MS",
        "0",
    )
    .parse::<f64>()
    .unwrap_or(f64::NAN);
    // createHub throws a RangeError before touching the store; NaN parses
    // fine in Rust but is exactly what Number.isFinite rejects in the original.
    if !(0.0..=2147483647.0).contains(&persist_interval_ms) {
        eprintln!(
            "persistIntervalMs must be a finite number between 0 and 2147483647 milliseconds"
        );
        std::process::exit(1);
    }
    // ADR-010: the original's projectRoot-anchored default is not portable,
    // so the Rust binary fails fast instead of guessing at a cwd-relative one.
    let data_file = args
        .get("dataFile")
        .filter(|v| v.as_str() != "__flag__")
        .cloned()
        .or_else(|| std::env::var("TOKEN_MONITOR_DATA_FILE").ok());
    let Some(data_file) = data_file else {
        eprintln!(
            "Hub failed to start: --dataFile or TOKEN_MONITOR_DATA_FILE must name the data file"
        );
        std::process::exit(1);
    };
    let titles = args.contains_key("syncSessionTitles")
        || args.contains_key("sync-session-titles")
        || std::env::var("TOKEN_MONITOR_SYNC_SESSION_TITLES")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    // Without a secret the hub binds loopback only (resolveBindHost).
    let host = if secret.is_empty() {
        let lower = host.trim().to_lowercase();
        if lower == "127.0.0.1" || lower == "localhost" || lower == "::1" {
            host.trim().to_string()
        } else {
            String::from("127.0.0.1")
        }
    } else if host.trim().is_empty() {
        String::from("0.0.0.0")
    } else {
        host.trim().to_string()
    };
    Config {
        port,
        host,
        secret,
        stale_after_ms,
        persist_interval_ms,
        data_file: PathBuf::from(data_file),
        sync_session_titles: titles,
        deployment: Some(String::from("standalone")),
    }
}

// ---- response writing, mirroring src/shared/http.js ----------------------------------------

pub const JSON_COMPRESSION_MIN_BYTES: usize = 1024;

const CORS_METHODS: &str = "GET,POST,PUT,DELETE,OPTIONS";
const CORS_HEADERS: &str = "authorization,content-type,x-token-monitor-secret,x-token-monitor-response,x-token-monitor-stream,x-token-monitor-upload,x-token-monitor-fixed-ranges";

fn cors(map: &mut HeaderMap) {
    map.insert("access-control-allow-origin", HeaderValue::from_static("*"));
    map.insert(
        "access-control-allow-methods",
        HeaderValue::from_static(CORS_METHODS),
    );
    map.insert(
        "access-control-allow-headers",
        HeaderValue::from_static(CORS_HEADERS),
    );
}

/// Whether the request's accept-encoding allows gzip, mirroring `acceptsEncoding`
/// in hubProtocol.js (q=0 refuses, `*` matches when nothing explicit does).
pub fn accepts_gzip(headers: &HeaderMap) -> bool {
    let Some(raw) = headers.get("accept-encoding").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let mut wildcard_quality: Option<bool> = None;
    for part in raw.split(',') {
        let mut segments = part.split(';').map(str::trim);
        let encoding = segments.next().unwrap_or("").to_lowercase();
        let quality = segments
            .find(|p| p.starts_with("q="))
            .and_then(|p| p[2..].parse::<f64>().ok())
            .unwrap_or(1.0);
        let accepted = quality.is_finite() && quality > 0.0 && quality <= 1.0;
        if encoding == "gzip" {
            return accepted;
        }
        if encoding == "*" {
            wildcard_quality = Some(accepted);
        }
    }
    wildcard_quality == Some(true)
}

// The vendored Chromium zlib's one-shot gzip, byte-exact with the node hub's
// `zlib.gzipSync(body, { level: Z_BEST_SPEED })` — see zlib/gzshim.c.
unsafe extern "C" {
    fn token_monitor_gzip_bound(input_len: std::ffi::c_ulong) -> std::ffi::c_ulong;
    fn token_monitor_gzip(
        input: *const std::ffi::c_uchar,
        input_len: std::ffi::c_ulong,
        output: *mut std::ffi::c_uchar,
        output_cap: std::ffi::c_ulong,
    ) -> std::ffi::c_long;
}

/// gzip at level 1 (Z_BEST_SPEED) in one shot. Compression of an in-memory
/// buffer cannot fail short of allocation failure, which the original does
/// not survive either.
pub fn gzip_best_speed(input: &[u8]) -> Vec<u8> {
    unsafe {
        let cap = token_monitor_gzip_bound(input.len() as _);
        let mut out = Vec::with_capacity(cap as usize);
        let len = token_monitor_gzip(input.as_ptr(), input.len() as _, out.as_mut_ptr(), cap);
        assert!(len >= 0, "gzip compression of an in-memory buffer failed");
        out.set_len(len as usize);
        out
    }
}

/// `sendJson`: JSON body with exact headers; gzip at Z_BEST_SPEED over 1024 bytes.
pub fn send_json(
    status: StatusCode,
    body: &Value,
    req_headers: &HeaderMap,
    extra: &[(&str, &str)],
) -> Response {
    let text = json::stringify(body);
    let mut bytes = text.into_bytes();
    let compressed = accepts_gzip(req_headers) && bytes.len() >= JSON_COMPRESSION_MIN_BYTES;
    if compressed {
        bytes = gzip_best_speed(&bytes);
    }
    let mut map = HeaderMap::new();
    cors(&mut map);
    map.insert(
        "content-type",
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    map.insert("cache-control", HeaderValue::from_static("no-store"));
    if compressed {
        map.insert("content-encoding", HeaderValue::from_static("gzip"));
        map.insert("vary", HeaderValue::from_static("accept-encoding"));
    }
    for (name, value) in extra {
        if let (Ok(n), Ok(v)) = (
            axum::http::HeaderName::from_str(name),
            HeaderValue::from_str(value),
        ) {
            map.insert(n, v);
        }
    }
    let mut response = Response::new(axum::body::Body::from(bytes));
    *response.status_mut() = status;
    *response.headers_mut() = map;
    response
}

/// `sendText` for OPTIONS and plain-text answers.
pub fn send_text(status: StatusCode, body: &str) -> Response {
    let mut map = HeaderMap::new();
    cors(&mut map);
    map.insert(
        "content-type",
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    map.insert("cache-control", HeaderValue::from_static("no-store"));
    let mut response = Response::new(axum::body::Body::from(body.to_string()));
    *response.status_mut() = status;
    *response.headers_mut() = map;
    response
}
