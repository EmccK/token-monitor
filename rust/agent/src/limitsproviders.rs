//! First ported provider fetchers behind the probe registry seam.
//!
//! The registry deliberately contains only providers whose headless contract
//! has been ported. Other catalog providers have no entry and therefore keep
//! the driver's missing-fetcher `notConfigured` behavior unchanged.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::limitsdriver::{
    LimitsFetcher, LimitsFetcherRegistry, ProbeContext, registry_from_fetchers, wall_now_ms,
};
use crate::limitsretry::parse_retry_after_header;
use crate::limitsruntime::{DispatchRequest, ProbeOutcome};

const OPENROUTER_KEY_URL: &str = "https://openrouter.ai/api/v1/key";
const OPENROUTER_CREDITS_URL: &str = "https://openrouter.ai/api/v1/credits";
const OPENROUTER_REFERER: &str = "https://github.com/Javis603/token-monitor";
const OPENROUTER_TITLE: &str = "Token Monitor";

pub fn production_registry() -> LimitsFetcherRegistry {
    registry_from_env(std::env::vars().collect())
}

pub fn registry_from_env(env: HashMap<String, String>) -> LimitsFetcherRegistry {
    openrouter_registry(
        env,
        String::from(OPENROUTER_KEY_URL),
        String::from(OPENROUTER_CREDITS_URL),
    )
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constants above; this is not a user-facing override.
pub fn openrouter_registry(
    env: HashMap<String, String>,
    key_url: String,
    credits_url: String,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::new(&env);
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let key_url = key_url.clone();
        let credits_url = credits_url.clone();
        Box::pin(async move {
            fetch_openrouter(request, context, env, http, key_url, credits_url).await
        })
    });
    registry_from_fetchers(vec![("openrouter", fetcher)])
}

fn clean_secret(value: Option<&str>) -> Option<String> {
    let mut text = value?.trim().to_string();
    if text.len() >= 2 {
        let bytes = text.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'\'' || first == b'"') && first == last {
            text = text[1..text.len() - 1].trim().to_string();
        }
    }
    (!text.is_empty()).then_some(text)
}

fn openrouter_token(env: &HashMap<String, String>, explicit: Option<&str>) -> Option<String> {
    clean_secret(explicit)
        .or_else(|| {
            clean_secret(
                env.get("TOKEN_MONITOR_OPENROUTER_API_KEY")
                    .map(String::as_str),
            )
        })
        .or_else(|| clean_secret(env.get("OPENROUTER_API_KEY").map(String::as_str)))
}

fn clean_proxy_url(value: Option<&String>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let mut text = value.trim();
    if text.len() >= 2 {
        let bytes = text.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'\'' || first == b'"') && first == last {
            text = text[1..text.len() - 1].trim();
        }
    }
    String::from(text)
}

fn proxy_value<'a>(
    env: &'a HashMap<String, String>,
    lowercase: &str,
    uppercase: &str,
) -> Option<&'a String> {
    env.get(lowercase).or_else(|| env.get(uppercase))
}

fn proxy_config(env: &HashMap<String, String>) -> (String, String, String) {
    let all = proxy_value(env, "all_proxy", "ALL_PROXY");
    let http = proxy_value(env, "http_proxy", "HTTP_PROXY").or(all);
    let https = proxy_value(env, "https_proxy", "HTTPS_PROXY").or(http);
    let no_proxy = proxy_value(env, "no_proxy", "NO_PROXY");
    (
        clean_proxy_url(http),
        clean_proxy_url(https),
        clean_proxy_url(no_proxy),
    )
}

fn build_client(env: &HashMap<String, String>) -> Result<reqwest::Client, String> {
    let (http_proxy, https_proxy, no_proxy_text) = proxy_config(env);
    let no_proxy = reqwest::NoProxy::from_string(&no_proxy_text);
    let mut builder = reqwest::Client::builder()
        // System proxies read uppercase first and are not the JS contract.
        // The explicit rules below mirror outboundFetch.js precedence instead.
        .no_proxy()
        // undici fetch follows at most 20 redirects for these GET probes.
        .redirect(reqwest::redirect::Policy::limited(20));
    if !http_proxy.is_empty() {
        let proxy = reqwest::Proxy::http(&http_proxy)
            .map_err(|error| error.to_string())?
            .no_proxy(no_proxy.clone());
        builder = builder.proxy(proxy);
    }
    if !https_proxy.is_empty() {
        let proxy = reqwest::Proxy::https(&https_proxy)
            .map_err(|error| error.to_string())?
            .no_proxy(no_proxy);
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(|error| error.to_string())
}

#[derive(Clone)]
struct ProbeHttp {
    client: Result<reqwest::Client, Arc<String>>,
}

impl ProbeHttp {
    fn new(env: &HashMap<String, String>) -> Self {
        Self {
            client: build_client(env).map_err(Arc::new),
        }
    }

    async fn get_json(
        &self,
        url: &str,
        headers: &[(&str, String)],
        context: &ProbeContext,
    ) -> Result<Value, HttpFailure> {
        let client = self
            .client
            .as_ref()
            .map_err(|error| HttpFailure::transport(error.as_str()))?
            .clone();
        let mut request = client.get(url);
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let response = tokio::select! {
            () = context.cancel.cancelled() => return Err(HttpFailure::transport("cancelled")),
            result = request.send() => result.map_err(|error| HttpFailure::transport(&error.to_string()))?,
        };
        let status = response.status().as_u16();
        if status >= 400
            && let Some(raw) = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
            && let Some(delay_ms) = parse_retry_after_header(raw, wall_now_ms())
        {
            (context.report_retry_after)(delay_ms);
        }
        if !response.status().is_success() {
            return Err(HttpFailure::Status(status));
        }
        let body = tokio::select! {
            () = context.cancel.cancelled() => return Err(HttpFailure::transport("cancelled")),
            result = response.text() => result.map_err(|error| HttpFailure::transport(&error.to_string()))?,
        };
        serde_json::from_str(&body).map_err(|_| HttpFailure::transport("invalid json"))
    }
}

#[derive(Debug)]
enum HttpFailure {
    Status(u16),
    Transport,
}

impl HttpFailure {
    fn transport(_message: &str) -> Self {
        // Transport details can contain proxy URLs or implementation-specific
        // text and are diagnostics-only in JS. The provider contract consumes
        // only the fact of failure, so the secret-bearing text never leaves
        // the probe task.
        Self::Transport
    }

    fn provider_status(&self) -> Option<&'static str> {
        match self {
            Self::Status(status) => Some(status_for_http(*status)),
            Self::Transport => None,
        }
    }
}

fn status_for_http(status: u16) -> &'static str {
    match status {
        401 | 403 => "unauthorized",
        429 => "sourceRateLimited",
        _ => "unavailable",
    }
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if value.is_null() {
        return None;
    }
    if value.as_str().is_some_and(|text| text.trim().is_empty()) {
        return None;
    }
    let number = jssemantics::to_number(value);
    number.is_finite().then_some(number)
}

fn js_string_or_empty(value: Option<&Value>) -> String {
    value
        .filter(|value| jssemantics::truthy(value))
        .map(jssemantics::string_convert)
        .unwrap_or_default()
}

fn data_field<'a>(body: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    body.and_then(|body| body.get("data"))
        .and_then(|data| data.get(key))
}

fn number_json(value: f64) -> Value {
    limitscore_rs::js::number(value)
}

fn optional_number_json(value: Option<f64>) -> Value {
    value.map_or(Value::Null, number_json)
}

fn hash_key(parts: &[&str]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(part.as_bytes());
        digest.update([0]);
    }
    format!("sha256:{:x}", digest.finalize())
}

fn key_limit_window(key_body: Option<&Value>) -> Option<Value> {
    let limit = finite_number(data_field(key_body, "limit"))?;
    if limit <= 0.0 {
        return None;
    }
    let reset = js_string_or_empty(data_field(key_body, "limit_reset"))
        .trim()
        .to_lowercase();
    let usage_field = match reset.as_str() {
        "daily" => "usage_daily",
        "weekly" => "usage_weekly",
        "monthly" => "usage_monthly",
        _ => "usage",
    };
    let byok_field = format!("byok_{usage_field}");
    let provided_used = finite_number(data_field(key_body, usage_field));
    let include_byok = data_field(key_body, "include_byok_in_limit") == Some(&Value::Bool(true));
    let provided_byok_used = if include_byok {
        finite_number(data_field(key_body, &byok_field))
    } else {
        Some(0.0)
    };
    let provided_remaining = finite_number(data_field(key_body, "limit_remaining"));
    if provided_remaining.is_none() && (provided_used.is_none() || provided_byok_used.is_none()) {
        return None;
    }
    let used = if let (Some(used), Some(byok_used)) = (provided_used, provided_byok_used) {
        used.max(0.0) + byok_used.max(0.0)
    } else {
        (limit - provided_remaining.unwrap_or(f64::NAN)).max(0.0)
    };
    let remaining = if let Some(remaining) = provided_remaining {
        remaining.max(0.0)
    } else {
        (limit - used).max(0.0)
    };
    let (kind, label) = match reset.as_str() {
        "daily" => ("session", "Daily limit"),
        "weekly" => ("weekly", "Weekly limit"),
        _ => ("billing", "Monthly limit"),
    };
    Some(json!({
        "kind": kind,
        "label": label,
        "used": number_json(used),
        "limit": number_json(limit),
        "remaining": number_json(remaining),
        "showMeter": true
    }))
}

fn credits_window(credits_body: Option<&Value>) -> Option<Value> {
    let total_credits = finite_number(data_field(credits_body, "total_credits"))?;
    let total_usage = finite_number(data_field(credits_body, "total_usage"))?;
    if total_credits < 0.0 || total_usage < 0.0 {
        return None;
    }
    let used = total_usage.max(0.0);
    let remaining = (total_credits - total_usage).max(0.0);
    let used_percent = if total_credits > 0.0 {
        (used / total_credits * 100.0).clamp(0.0, 100.0)
    } else {
        100.0
    };
    Some(json!({
        "kind": "billing",
        "metric": "credits",
        "label": "Credits",
        "used": number_json(used),
        "limit": number_json(total_credits),
        "remaining": number_json(remaining),
        "usedPercent": number_json(used_percent),
        "showMeter": true
    }))
}

fn spend_amounts(key_body: Option<&Value>) -> Value {
    let mut object = Map::new();
    for (target, source) in [
        ("todaySpend", "usage_daily"),
        ("weekSpend", "usage_weekly"),
        ("monthSpend", "usage_monthly"),
        ("allTimeSpend", "usage"),
    ] {
        let amount = finite_number(data_field(key_body, source)).filter(|amount| *amount >= 0.0);
        object.insert(String::from(target), optional_number_json(amount));
    }
    Value::Object(object)
}

fn normalized_openrouter_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed openrouter row must normalize")
}

fn finish_openrouter_row(mut row: Value) -> Value {
    // The single-credential JS adapter normalizes the generic account fetcher
    // row, then removes the empty account display fields for the headless lane.
    if let Some(object) = row.as_object_mut() {
        object.remove("accountName");
        object.remove("accountLabel");
    }
    // probeLimitProvider injects productId after provider normalization. This
    // is metadata for downstream consumers, not evidence of per-product data.
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("openrouter"));
            }
        }
    }
    row
}

fn openrouter_headers(api_key: &str) -> [(&'static str, String); 4] {
    [
        ("authorization", format!("Bearer {api_key}")),
        ("accept", String::from("application/json")),
        ("http-referer", String::from(OPENROUTER_REFERER)),
        ("x-openrouter-title", String::from(OPENROUTER_TITLE)),
    ]
}

async fn fetch_openrouter(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    key_url: String,
    credits_url: String,
) -> ProbeOutcome {
    let explicit = request
        .config
        .get("openrouterApiKey")
        .and_then(Value::as_str);
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let Some(api_key) = openrouter_token(&env, explicit) else {
        return ProbeOutcome::Rows(vec![finish_openrouter_row(normalized_openrouter_row(
            json!({
                "provider": "openrouter",
                "source": "api",
                "status": "notConfigured",
                "updatedAt": updated_at,
                "windows": []
            }),
        ))]);
    };

    let headers = openrouter_headers(&api_key);
    let key_request = http.get_json(&key_url, &headers, &context);
    let credits_request = http.get_json(&credits_url, &headers, &context);
    let (key_result, credits_result) = tokio::join!(key_request, credits_request);
    let account_key = hash_key(&["openrouter", &api_key]);

    let mut input = Map::new();
    input.insert(String::from("provider"), json!("openrouter"));
    input.insert(String::from("accountKey"), json!(account_key));
    input.insert(String::from("accountName"), json!(""));
    input.insert(String::from("accountLabel"), json!(""));
    input.insert(String::from("source"), json!("api"));
    input.insert(String::from("updatedAt"), json!(updated_at));

    let key_status = key_result
        .as_ref()
        .err()
        .and_then(|error| error.provider_status());
    let credits_status = credits_result
        .as_ref()
        .err()
        .and_then(|error| error.provider_status());
    let key_body = key_result.ok();
    let credits_body = credits_result.ok();
    if key_body.is_some() || credits_body.is_some() {
        let key_body = key_body.as_ref();
        let credits_body = credits_body.as_ref();
        let windows: Vec<Value> = [key_limit_window(key_body), credits_window(credits_body)]
            .into_iter()
            .flatten()
            .collect();
        let is_management = data_field(key_body, "is_management_key") == Some(&Value::Bool(true));
        let is_free = data_field(key_body, "is_free_tier") == Some(&Value::Bool(true));
        let plan_label = if is_management {
            "Management"
        } else if is_free {
            "Free"
        } else {
            "Pay-as-you-go"
        };
        input.insert(String::from("planLabel"), json!(plan_label));
        input.insert(String::from("status"), json!("ok"));
        input.insert(String::from("windows"), Value::Array(windows));

        let total_credits = finite_number(data_field(credits_body, "total_credits"));
        let total_usage = finite_number(data_field(credits_body, "total_usage"));
        let amount = match (total_credits, total_usage) {
            (Some(credits), Some(usage)) => Some((credits - usage).max(0.0)),
            _ => None,
        };
        let spends = spend_amounts(key_body);
        let mut balance = Map::new();
        balance.insert(String::from("amount"), optional_number_json(amount));
        balance.insert(String::from("currency"), json!("USD"));
        if let Some(spends) = spends.as_object() {
            for (key, value) in spends {
                balance.insert(key.clone(), value.clone());
            }
        }
        input.insert(String::from("balance"), Value::Object(balance));
    } else {
        let status = if key_status == Some("unauthorized") && credits_status == Some("unauthorized")
        {
            "unauthorized"
        } else if key_status == Some("sourceRateLimited")
            || credits_status == Some("sourceRateLimited")
        {
            "sourceRateLimited"
        } else {
            "unavailable"
        };
        input.insert(String::from("status"), json!(status));
        input.insert(String::from("windows"), json!([]));
    }
    ProbeOutcome::Rows(vec![finish_openrouter_row(normalized_openrouter_row(
        Value::Object(input),
    ))])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(entries: &[(&str, &str)]) -> HashMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| (String::from(*key), String::from(*value)))
            .collect()
    }

    #[test]
    fn clean_secret_trims_one_matching_quote_layer() {
        assert_eq!(
            clean_secret(Some("  'sk-test'  ")).as_deref(),
            Some("sk-test")
        );
        assert_eq!(
            clean_secret(Some("\" sk-test \"")).as_deref(),
            Some("sk-test")
        );
        assert_eq!(
            clean_secret(Some("'\"sk-test\"'")).as_deref(),
            Some("\"sk-test\"")
        );
        assert_eq!(clean_secret(Some("   ")), None);
        assert_eq!(clean_secret(None), None);
    }

    #[test]
    fn openrouter_token_prefers_monitor_env_then_generic_env() {
        let both = env(&[
            ("TOKEN_MONITOR_OPENROUTER_API_KEY", " monitor "),
            ("OPENROUTER_API_KEY", "generic"),
        ]);
        assert_eq!(openrouter_token(&both, None).as_deref(), Some("monitor"));
        assert_eq!(
            openrouter_token(&both, Some(" explicit ")).as_deref(),
            Some("explicit")
        );
        let generic = env(&[("OPENROUTER_API_KEY", "generic")]);
        assert_eq!(openrouter_token(&generic, None).as_deref(), Some("generic"));
    }

    #[test]
    fn proxy_config_uses_lowercase_first_and_http_fallback_for_https() {
        let values = env(&[
            ("http_proxy", "http://lower-http"),
            ("HTTP_PROXY", "http://upper-http"),
            ("all_proxy", "http://all"),
            ("no_proxy", "lower-no"),
            ("NO_PROXY", "upper-no"),
        ]);
        assert_eq!(
            proxy_config(&values),
            (
                String::from("http://lower-http"),
                String::from("http://lower-http"),
                String::from("lower-no")
            )
        );
        let all_only = env(&[("ALL_PROXY", "http://all")]);
        assert_eq!(
            proxy_config(&all_only),
            (
                String::from("http://all"),
                String::from("http://all"),
                String::new()
            )
        );
    }

    #[test]
    fn hash_key_matches_js_sha256_nul_separator_contract() {
        assert_eq!(
            hash_key(&["openrouter", "sk-env"]),
            "sha256:df1ef19e8c0a75cf4dd5b90b692511e3ab9d8f7d0c8d5aea41d16c82ae22e552"
        );
    }
}
