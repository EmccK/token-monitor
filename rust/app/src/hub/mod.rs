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

/// A parseArgs value: `--k=v` / `--k v` produce strings, a bare `--flag` the
/// boolean true — mirroring `parseArgs` in config.js.
pub enum ArgValue {
    Flag,
    Text(String),
}

/// `--name value` / `--name=value` / `--flag` parsing, mirroring `parseArgs` in config.js.
pub fn parse_args(argv: &[String]) -> HashMap<String, ArgValue> {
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
            args.insert(
                stripped[..eq].to_string(),
                ArgValue::Text(stripped[eq + 1..].to_string()),
            );
            index += 1;
            continue;
        }
        let next = argv.get(index + 1);
        match next {
            Some(value) if !value.starts_with("--") => {
                args.insert(stripped.to_string(), ArgValue::Text(value.clone()));
                index += 2;
            }
            _ => {
                args.insert(stripped.to_string(), ArgValue::Flag);
                index += 1;
            }
        }
    }
    args
}

/// The JavaScript value space the startup resolution coerces through:
/// parseArgs strings and bare-flag booleans, plus the number/string literals
/// the chains use as defaults.
enum JsVal {
    Bool(bool),
    Num(f64),
    Str(String),
}

fn js_truthy(value: &JsVal) -> bool {
    match value {
        JsVal::Bool(b) => *b,
        JsVal::Num(n) => *n != 0.0 && !n.is_nan(),
        JsVal::Str(s) => !s.is_empty(),
    }
}

/// `Number(x)` coercion: strings go through StringNumericLiteral parsing,
/// booleans become 0/1.
fn js_number(value: &JsVal) -> f64 {
    match value {
        JsVal::Bool(b) => f64::from(u8::from(*b)),
        JsVal::Num(n) => *n,
        JsVal::Str(s) => jssemantics::string_to_number(s),
    }
}

/// `String(x)` coercion for the scalar cases argv/env resolution produces.
fn js_string_of(value: &JsVal) -> String {
    match value {
        JsVal::Bool(b) => String::from(if *b { "true" } else { "false" }),
        JsVal::Num(n) => jssemantics::number_to_string(*n),
        JsVal::Str(s) => s.clone(),
    }
}

fn arg_value(args: &HashMap<String, ArgValue>, key: &str) -> Option<JsVal> {
    args.get(key).map(|value| match value {
        ArgValue::Flag => JsVal::Bool(true),
        ArgValue::Text(text) => JsVal::Str(text.clone()),
    })
}

fn env_value(name: &str) -> Option<JsVal> {
    std::env::var(name).ok().map(JsVal::Str)
}

/// `a || b || default`: the first truthy candidate wins; when every candidate
/// is falsy the chain yields its final operand — the default literal here.
/// Absent candidates (missing key, unset env) are undefined — falsy — so they
/// never win and drop out before the chain is even evaluated.
fn js_or_chain(candidates: Vec<JsVal>, default: JsVal) -> JsVal {
    candidates.into_iter().find(js_truthy).unwrap_or(default)
}

/// `a ?? b ?? default`: the first *present* candidate wins — empty strings and
/// bare flags included; only absence (undefined) skips.
fn js_nullish_chain(candidates: Vec<Option<JsVal>>, default: JsVal) -> JsVal {
    candidates.into_iter().flatten().next().unwrap_or(default)
}

pub fn config_from_argv(argv: &[String]) -> Config {
    let args = parse_args(argv);
    // server.js validates the shape of --persistIntervalMs before resolving
    // anything else: a bare flag or a blank string is fatal even when the
    // environment has a valid value (CLI wins and is checked first).
    if let Some(value) = args.get("persistIntervalMs") {
        let blank = match value {
            ArgValue::Flag => true,
            ArgValue::Text(text) => jssemantics::js_trim(text).is_empty(),
        };
        if blank {
            eprintln!("Hub failed to start: --persistIntervalMs requires a numeric value");
            std::process::exit(1);
        }
    }
    let port = js_number(&js_or_chain(
        [arg_value(&args, "port"), env_value("TOKEN_MONITOR_PORT")]
            .into_iter()
            .flatten()
            .collect(),
        JsVal::Num(17321.0),
    ));
    let host = js_string_of(&js_or_chain(
        [arg_value(&args, "host"), env_value("TOKEN_MONITOR_HOST")]
            .into_iter()
            .flatten()
            .collect(),
        JsVal::Str(String::from("0.0.0.0")),
    ));
    let secret = jssemantics::js_trim(&js_string_of(&js_or_chain(
        [
            arg_value(&args, "secret"),
            env_value("TOKEN_MONITOR_SECRET"),
        ]
        .into_iter()
        .flatten()
        .collect(),
        JsVal::Str(String::new()),
    )))
    .to_string();
    let stale_after_ms = js_number(&js_or_chain(
        [
            arg_value(&args, "staleAfterMs"),
            env_value("TOKEN_MONITOR_STALE_AFTER_MS"),
        ]
        .into_iter()
        .flatten()
        .collect(),
        JsVal::Num(600000.0),
    ));
    let persist_interval_ms = js_number(&js_nullish_chain(
        vec![
            arg_value(&args, "persistIntervalMs"),
            env_value("TOKEN_MONITOR_PERSIST_INTERVAL_MS"),
        ],
        JsVal::Num(0.0),
    ));
    // createHub throws a RangeError before touching the store; the standalone
    // entry point never catches it, so the process dies with the message on
    // stderr. The original prints a stack trace — the message line is the
    // stable part (HUBSPEC 13.14).
    if !(0.0..=2147483647.0).contains(&persist_interval_ms) {
        eprintln!(
            "persistIntervalMs must be a finite number between 0 and 2147483647 milliseconds"
        );
        std::process::exit(1);
    }
    // listen() validates the port synchronously: integer within [0, 65535],
    // everything else dies with ERR_SOCKET_BAD_PORT's message.
    if !(port.fract() == 0.0 && (0.0..=65535.0).contains(&port)) {
        eprintln!(
            "Hub failed to start: options.port should be >= 0 and < 65536. Received type number ({}).",
            jssemantics::number_to_string(port)
        );
        std::process::exit(1);
    }
    let port = port as u16;
    // ADR-010: the original's projectRoot-anchored default is not portable,
    // so the Rust binary fails fast instead of guessing at a cwd-relative one.
    let data_file = js_or_chain(
        [
            arg_value(&args, "dataFile"),
            env_value("TOKEN_MONITOR_DATA_FILE"),
        ]
        .into_iter()
        .flatten()
        .collect(),
        JsVal::Str(String::new()),
    );
    let data_file = js_string_of(&data_file);
    if data_file.is_empty() {
        eprintln!(
            "Hub failed to start: --dataFile or TOKEN_MONITOR_DATA_FILE must name the data file"
        );
        std::process::exit(1);
    }
    // `args.syncSessionTitles ?? args['sync-session-titles'] ?? env` — first
    // present wins, then the unit-verified enabled predicate decides.
    let titles_value = js_nullish_chain(
        vec![
            arg_value(&args, "syncSessionTitles"),
            arg_value(&args, "sync-session-titles"),
            env_value("TOKEN_MONITOR_SYNC_SESSION_TITLES"),
        ],
        JsVal::Bool(false),
    );
    let titles_wire = match &titles_value {
        JsVal::Bool(b) => Value::Bool(*b),
        other => Value::String(js_string_of(other)),
    };
    let titles = synccontent_rs::port::sync_session_titles_enabled(titles_wire)
        .map(|v| jssemantics::truthy(&v))
        .unwrap_or(false);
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
