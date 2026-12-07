//! First ported provider fetchers behind the probe registry seam.
//!
//! The registry deliberately contains only providers whose headless contract
//! has been ported. Other catalog providers have no entry and therefore keep
//! the driver's missing-fetcher `notConfigured` behavior unchanged.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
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
const OPENDESIGN_API: &str = "https://amr-api.open-design.ai/api/v1/workspaces/";
const OPENDESIGN_FETCH_TIMEOUT_MS: u64 = 12_000;
const ZAITEAM_QUOTA_URL: &str = "https://open.bigmodel.cn/api/monitor/usage/quota/limit?type=2";
const ZAITEAM_FETCH_TIMEOUT_MS: u64 = 12_000;
const ZED_BILLING_USAGE_URL: &str = "https://zed.dev/api/billing/usage";
const ZED_BILLING_SUBSCRIPTION_URL: &str = "https://zed.dev/api/billing/subscription";
const ZED_BILLING_USAGE_TIMEOUT_MS: u64 = 12_000;
const ZED_BILLING_SUBSCRIPTION_TIMEOUT_MS: u64 = 6_000;
const NOTION_SPACES_URL: &str = "https://app.notion.com/api/v3/getSpaces";
const NOTION_ALLOWANCE_URL: &str = "https://app.notion.com/api/v3/getCreditRateLimitStatus";
const NOTION_FETCH_TIMEOUT_MS: u64 = 12_000;
const TRAE_API_ORIGIN: &str = "https://api.trae.cn";
const TRAE_ENT_USAGE_PATH: &str = "/trae/api/v2/pay/ide_user_ent_usage";
const TRAE_FETCH_TIMEOUT_MS: u64 = 12_000;
const COMMANDCODE_CREDITS_URL: &str = "https://api.commandcode.ai/internal/billing/credits";
const COMMANDCODE_SUBSCRIPTIONS_URL: &str =
    "https://api.commandcode.ai/internal/billing/subscriptions";
const COMMANDCODE_WEB_ORIGIN: &str = "https://commandcode.ai";
const COMMANDCODE_FETCH_TIMEOUT_MS: u64 = 12_000;
const COMMANDCODE_SUBSCRIPTION_TIMEOUT_MS: u64 = 6_000;
const STEPFUN_RATE_URL: &str =
    "https://platform.stepfun.com/api/step.openapi.devcenter.Dashboard/QueryStepPlanRateLimit";
const STEPFUN_PLAN_URL: &str =
    "https://platform.stepfun.com/api/step.openapi.devcenter.Dashboard/GetStepPlanStatus";
const STEPFUN_REFRESH_URL: &str =
    "https://platform.stepfun.com/passport/proto.api.passport.v1.PassportService/RefreshToken";
const STEPFUN_FETCH_TIMEOUT_MS: u64 = 15_000;
const STEPFUN_PLAN_TIMEOUT_MS: u64 = 1_500;
const STEPFUN_DEFAULT_WEBID: &str = "c8a1002d2c457e758785a9979832217c7c0b884c";
const MISTRAL_ADMIN_ORIGIN: &str = "https://admin.mistral.ai";
const MISTRAL_VIBE_URL: &str = "https://console.mistral.ai/api-ui/trpc/billing.vibeUsage?batch=1&input=%7B%220%22%3A%7B%22json%22%3Anull%2C%22meta%22%3A%7B%22values%22%3A%5B%22undefined%22%5D%2C%22v%22%3A1%7D%7D%7D";
const MISTRAL_FETCH_TIMEOUT_MS: u64 = 15_000;
const MISTRAL_REQUEST_TIMEOUT_MS: u64 = 4_000;
const QODER_GLOBAL_ORIGIN: &str = "https://qoder.com";
const QODER_CN_ORIGIN: &str = "https://qoder.com.cn";
const QODER_FETCH_TIMEOUT_MS: u64 = 12_000;
const WORKBUDDY_CN_ENDPOINT: &str = "https://copilot.tencent.com";
const WORKBUDDY_AI_ENDPOINT: &str = "https://www.workbuddy.ai";
const WORKBUDDY_PERSONAL_PATH: &str = "/v2/billing/meter/get-user-resource";
const WORKBUDDY_ENTERPRISE_PATH: &str = "/v2/billing/meter/get-enterprise-user-usage";
const WORKBUDDY_FETCH_TIMEOUT_MS: u64 = 12_000;
const KIMI_CODE_USAGES_URL: &str = "https://api.kimi.com/coding/v1/usages";
const KIMI_WEB_USAGES_URL: &str =
    "https://www.kimi.com/apiv2/kimi.gateway.billing.v1.BillingService/GetUsages";
const KIMI_MEMBERSHIP_STATS_URL: &str =
    "https://www.kimi.com/apiv2/kimi.gateway.membership.v2.MembershipService/GetSubscriptionStats";
const KIMI_FETCH_TIMEOUT_MS: u64 = 12_000;
const KIMI_MEMBERSHIP_GRACE_MS: u64 = 2_000;
const DEEPSEEK_BALANCE_URL: &str = "https://api.deepseek.com/user/balance";
const DEEPSEEK_CONSOLE_COST_URL: &str =
    "https://platform.deepseek.com/api/v0/usage/by_api_key/cost";
const DEEPSEEK_FETCH_TIMEOUT_MS: u64 = 12_000;
const OLLAMA_SETTINGS_URL: &str = "https://ollama.com/settings";
const OLLAMA_BALANCE_URL: &str = "https://ollama.com/api/balance";
const OLLAMA_ME_URL: &str = "https://ollama.com/api/me";
const OLLAMA_FETCH_TIMEOUT_MS: u64 = 12_000;
const OLLAMA_ACCOUNT_CACHE_MS: f64 = 6.0 * 60.0 * 60_000.0;
const OLLAMA_ACCOUNT_FAILURE_TTL_MS: f64 = 5.0 * 60_000.0;
const COPILOT_API_ORIGIN: &str = "https://api.github.com";
const COPILOT_FETCH_TIMEOUT_MS: u64 = 12_000;
const MUSE_ORIGIN: &str = "https://muse.ai";
const MUSE_WEB_FETCH_TIMEOUT_MS: u64 = 20_000;
const MUSE_CLI_TIMEOUT_MS: u64 = 15_000;
const KIRO_CLI_TIMEOUT_MS: u64 = 20_000;
const KIRO_DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
const GROK_WEB_BILLING_GRPC_URL: &str =
    "https://grok.com/grok_api_v2.GrokBuildBilling/GetGrokCreditsConfig";
const GROK_WEB_FETCH_TIMEOUT_MS: u64 = 12_000;
const GROK_RPC_TIMEOUT_MS: u64 = 5_000;
const WORKBUDDY_PERSONAL_RANGE_MS: i64 = 101 * 365 * 24 * 60 * 60 * 1000;
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";

pub fn production_registry() -> LimitsFetcherRegistry {
    registry_from_env(std::env::vars().collect())
}

pub fn registry_from_env(env: HashMap<String, String>) -> LimitsFetcherRegistry {
    let openrouter = openrouter_registry(
        env.clone(),
        String::from(OPENROUTER_KEY_URL),
        String::from(OPENROUTER_CREDITS_URL),
    );
    let opendesign = opendesign_registry(env.clone(), String::from(OPENDESIGN_API));
    let zaiteam = zaiteam_registry(env.clone(), String::from(ZAITEAM_QUOTA_URL));
    let zed = zed_registry(
        env.clone(),
        String::from(ZED_BILLING_USAGE_URL),
        String::from(ZED_BILLING_SUBSCRIPTION_URL),
    );
    let notion = notion_registry(
        env.clone(),
        String::from(NOTION_SPACES_URL),
        String::from(NOTION_ALLOWANCE_URL),
    );
    let trae = trae_registry(env.clone(), String::from(TRAE_API_ORIGIN));
    let commandcode = commandcode_registry(
        env.clone(),
        String::from(COMMANDCODE_CREDITS_URL),
        String::from(COMMANDCODE_SUBSCRIPTIONS_URL),
    );
    let stepfun = stepfun_registry(
        env.clone(),
        String::from(STEPFUN_RATE_URL),
        String::from(STEPFUN_PLAN_URL),
        String::from(STEPFUN_REFRESH_URL),
    );
    let mistral = mistral_registry(
        env.clone(),
        String::from(MISTRAL_ADMIN_ORIGIN),
        String::from(MISTRAL_VIBE_URL),
    );
    let qoder = qoder_registry(
        env.clone(),
        String::from(QODER_GLOBAL_ORIGIN),
        String::from(QODER_CN_ORIGIN),
    );
    let workbuddy = workbuddy_registry(
        env.clone(),
        String::from(WORKBUDDY_CN_ENDPOINT),
        String::from(WORKBUDDY_AI_ENDPOINT),
    );
    let kimi = kimi_registry(
        env.clone(),
        String::from(KIMI_CODE_USAGES_URL),
        String::from(KIMI_WEB_USAGES_URL),
        String::from(KIMI_MEMBERSHIP_STATS_URL),
    );
    let muse = muse_registry(env.clone(), String::from(MUSE_ORIGIN));
    let kiro = kiro_registry(env.clone());
    let copilot = copilot_registry(env.clone(), String::from(COPILOT_API_ORIGIN));
    let devin = devin_registry(env.clone(), String::from(DEVIN_ORIGIN));
    let ollama = ollama_registry(
        env.clone(),
        String::from(OLLAMA_SETTINGS_URL),
        String::from(OLLAMA_BALANCE_URL),
        String::from(OLLAMA_ME_URL),
    );
    let deepseek = deepseek_registry(
        env.clone(),
        String::from(DEEPSEEK_BALANCE_URL),
        String::from(DEEPSEEK_CONSOLE_COST_URL),
    );
    let factory = factory_registry(
        env.clone(),
        String::from(FACTORY_API_BASE_URL),
        String::from(FACTORY_APP_BASE_URL),
    );
    let hark = hark_registry(env.clone(), String::from(HARK_SUMMARY_URL));
    let manus = manus_registry(env.clone(), String::from(MANUS_CREDITS_URL));
    let thirdparty = thirdparty_registry(env.clone());
    let cursor = cursor_registry(env.clone(), CursorEndpoints::production());
    let volcengine = volcengine_registry(env.clone(), VolcengineEndpoints::production());
    let opencode = opencode_registry(env.clone(), String::from(OPENCODE_ORIGIN));
    let grok = grok_registry(env.clone(), String::from(GROK_WEB_BILLING_GRPC_URL));
    let cline = cline_registry(env, String::from(CLINE_API_BASE));
    Arc::new(move |provider| {
        openrouter(provider)
            .or_else(|| opendesign(provider))
            .or_else(|| zaiteam(provider))
            .or_else(|| zed(provider))
            .or_else(|| notion(provider))
            .or_else(|| trae(provider))
            .or_else(|| commandcode(provider))
            .or_else(|| stepfun(provider))
            .or_else(|| mistral(provider))
            .or_else(|| qoder(provider))
            .or_else(|| workbuddy(provider))
            .or_else(|| kimi(provider))
            .or_else(|| muse(provider))
            .or_else(|| copilot(provider))
            .or_else(|| devin(provider))
            .or_else(|| ollama(provider))
            .or_else(|| deepseek(provider))
            .or_else(|| kiro(provider))
            .or_else(|| factory(provider))
            .or_else(|| hark(provider))
            .or_else(|| manus(provider))
            .or_else(|| cline(provider))
            .or_else(|| thirdparty(provider))
            .or_else(|| cursor(provider))
            .or_else(|| volcengine(provider))
            .or_else(|| opencode(provider))
            .or_else(|| grok(provider))
    })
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

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant above; this is not a user-facing override.
pub fn opendesign_registry(
    env: HashMap<String, String>,
    api_base: String,
) -> LimitsFetcherRegistry {
    opendesign_registry_with_timeout(env, api_base, OPENDESIGN_FETCH_TIMEOUT_MS)
}

pub fn opendesign_registry_with_timeout(
    env: HashMap<String, String>,
    api_base: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let api_base = api_base.clone();
        Box::pin(async move {
            fetch_opendesign(request, context, env, http, api_base, fetch_timeout_ms).await
        })
    });
    registry_from_fetchers(vec![("opendesign", fetcher)])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant above; this is not a user-facing override.
pub fn zaiteam_registry(env: HashMap<String, String>, quota_url: String) -> LimitsFetcherRegistry {
    zaiteam_registry_with_timeout(env, quota_url, ZAITEAM_FETCH_TIMEOUT_MS)
}

pub fn zaiteam_registry_with_timeout(
    env: HashMap<String, String>,
    quota_url: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let quota_url = quota_url.clone();
        Box::pin(async move {
            fetch_zaiteam(request, context, env, http, quota_url, fetch_timeout_ms).await
        })
    });
    registry_from_fetchers(vec![("zaiteam", fetcher)])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constants above; this is not a user-facing override.
pub fn zed_registry(
    env: HashMap<String, String>,
    usage_url: String,
    subscription_url: String,
) -> LimitsFetcherRegistry {
    zed_registry_with_timeouts(
        env,
        usage_url,
        subscription_url,
        ZED_BILLING_USAGE_TIMEOUT_MS,
        ZED_BILLING_SUBSCRIPTION_TIMEOUT_MS,
    )
}

pub fn zed_registry_with_timeouts(
    env: HashMap<String, String>,
    usage_url: String,
    subscription_url: String,
    usage_timeout_ms: u64,
    subscription_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let usage_url = usage_url.clone();
        let subscription_url = subscription_url.clone();
        Box::pin(async move {
            fetch_zed(
                request,
                context,
                env,
                http,
                ZedProbeConfig {
                    usage_url,
                    subscription_url,
                    usage_timeout_ms,
                    subscription_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("zed", fetcher)])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constants above; this is not a user-facing override.
pub fn notion_registry(
    env: HashMap<String, String>,
    spaces_url: String,
    allowance_url: String,
) -> LimitsFetcherRegistry {
    notion_registry_with_timeout(env, spaces_url, allowance_url, NOTION_FETCH_TIMEOUT_MS)
}

pub fn notion_registry_with_timeout(
    env: HashMap<String, String>,
    spaces_url: String,
    allowance_url: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let spaces_url = spaces_url.clone();
        let allowance_url = allowance_url.clone();
        Box::pin(async move {
            fetch_notion(
                request,
                context,
                env,
                http,
                NotionProbeConfig {
                    spaces_url,
                    allowance_url,
                    fetch_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("notion", fetcher)])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant origin above; this is not a user-facing override.
pub fn trae_registry(env: HashMap<String, String>, api_origin: String) -> LimitsFetcherRegistry {
    trae_registry_with_timeout(env, api_origin, TRAE_FETCH_TIMEOUT_MS)
}

pub fn trae_registry_with_timeout(
    env: HashMap<String, String>,
    api_origin: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let api_origin = api_origin.clone();
        Box::pin(async move {
            fetch_trae(
                request,
                context,
                env,
                http,
                TraeProbeConfig {
                    api_origin,
                    fetch_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("trae", fetcher)])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constants above; this is not a user-facing override.
pub fn commandcode_registry(
    env: HashMap<String, String>,
    credits_url: String,
    subscriptions_url: String,
) -> LimitsFetcherRegistry {
    commandcode_registry_with_timeouts(
        env,
        credits_url,
        subscriptions_url,
        COMMANDCODE_FETCH_TIMEOUT_MS,
        COMMANDCODE_SUBSCRIPTION_TIMEOUT_MS,
    )
}

pub fn commandcode_registry_with_timeouts(
    env: HashMap<String, String>,
    credits_url: String,
    subscriptions_url: String,
    fetch_timeout_ms: u64,
    subscription_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let subscription_timeout_ms = subscription_timeout_ms.min(fetch_timeout_ms);
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let credits_url = credits_url.clone();
        let subscriptions_url = subscriptions_url.clone();
        Box::pin(async move {
            fetch_commandcode(
                request,
                context,
                env,
                http,
                CommandcodeProbeConfig {
                    credits_url,
                    subscriptions_url,
                    fetch_timeout_ms,
                    subscription_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("commandcode", fetcher)])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constants above; this is not a user-facing override.
pub fn stepfun_registry(
    env: HashMap<String, String>,
    rate_url: String,
    plan_url: String,
    refresh_url: String,
) -> LimitsFetcherRegistry {
    stepfun_registry_with_timeouts(
        env,
        rate_url,
        plan_url,
        refresh_url,
        STEPFUN_FETCH_TIMEOUT_MS,
        STEPFUN_PLAN_TIMEOUT_MS,
    )
}

pub fn stepfun_registry_with_timeouts(
    env: HashMap<String, String>,
    rate_url: String,
    plan_url: String,
    refresh_url: String,
    fetch_timeout_ms: u64,
    plan_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let rate_url = rate_url.clone();
        let plan_url = plan_url.clone();
        let refresh_url = refresh_url.clone();
        Box::pin(async move {
            fetch_stepfun(
                request,
                context,
                env,
                http,
                StepfunProbeConfig {
                    rate_url,
                    plan_url,
                    refresh_url,
                    fetch_timeout_ms,
                    plan_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("stepfun", fetcher)])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constants above; this is not a user-facing override.
pub fn mistral_registry(
    env: HashMap<String, String>,
    admin_origin: String,
    vibe_url: String,
) -> LimitsFetcherRegistry {
    mistral_registry_with_timeouts(
        env,
        admin_origin,
        vibe_url,
        MISTRAL_FETCH_TIMEOUT_MS,
        MISTRAL_REQUEST_TIMEOUT_MS,
    )
}

pub fn mistral_registry_with_timeouts(
    env: HashMap<String, String>,
    admin_origin: String,
    vibe_url: String,
    fetch_timeout_ms: u64,
    request_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let admin_origin = admin_origin.clone();
        let vibe_url = vibe_url.clone();
        Box::pin(async move {
            fetch_mistral(
                request,
                context,
                env,
                http,
                MistralProbeConfig {
                    admin_origin,
                    vibe_url,
                    fetch_timeout_ms,
                    request_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("mistral", fetcher)])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant origins above; this is not a user-facing override.
pub fn qoder_registry(
    env: HashMap<String, String>,
    global_origin: String,
    cn_origin: String,
) -> LimitsFetcherRegistry {
    qoder_registry_with_timeout(env, global_origin, cn_origin, QODER_FETCH_TIMEOUT_MS)
}

pub fn qoder_registry_with_timeout(
    env: HashMap<String, String>,
    global_origin: String,
    cn_origin: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let global_origin = global_origin.clone();
        let cn_origin = cn_origin.clone();
        Box::pin(async move {
            fetch_qoder(
                request,
                context,
                env,
                http,
                QoderProbeConfig {
                    global_origin,
                    cn_origin,
                    fetch_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("qoder", fetcher)])
}

struct QoderProbeConfig {
    global_origin: String,
    cn_origin: String,
    fetch_timeout_ms: u64,
}

struct QoderIdentity {
    account_key: String,
    portable: bool,
    aliases: Vec<String>,
}

#[derive(Clone)]
struct QoderSummary {
    used: f64,
    total: f64,
    remaining: f64,
    usage_percentage: f64,
}

struct QoderHttpResult {
    status: u16,
    body: Option<Value>,
}

fn qoder_cookie(env: &HashMap<String, String>, explicit: Option<&str>) -> Option<String> {
    clean_secret(explicit)
        .or_else(|| clean_secret(env.get("QODER_COOKIE").map(String::as_str)))
        .or_else(|| clean_secret(env.get("TOKEN_MONITOR_QODER_COOKIE").map(String::as_str)))
}

fn qoder_site(config: &Value, env: &HashMap<String, String>) -> String {
    let explicit = config.get("qoderSite").cloned();
    let site = env
        .get("QODER_SITE")
        .map(|value| Value::String(value.clone()));
    let monitored = env
        .get("TOKEN_MONITOR_QODER_SITE")
        .map(|value| Value::String(value.clone()));
    let mut selected = Value::Null;
    for candidate in [explicit, site, monitored] {
        if let Some(value) = candidate.filter(jssemantics::truthy) {
            selected = value;
            break;
        }
    }
    let value = trim_js(&jssemantics::string_convert(&selected)).to_lowercase();
    if value == "cn" || value == "china" || value.contains("qoder.com.cn") {
        String::from("cn")
    } else {
        String::from("global")
    }
}

fn qoder_origin<'a>(config: &'a QoderProbeConfig, site: &str) -> &'a str {
    if site == "cn" {
        &config.cn_origin
    } else {
        &config.global_origin
    }
}

fn qoder_read<'a>(object: Option<&'a Value>, camel: &str, snake: &str) -> Option<&'a Value> {
    let object = object?;
    let direct = object.get(camel);
    if direct.is_some_and(|value| !value.is_null()) {
        direct
    } else {
        object.get(snake)
    }
}

fn qoder_payload(body: Option<&Value>) -> Option<&Value> {
    let body = body?;
    let data = body.get("data");
    if data.is_some_and(|value| value.is_object() || value.is_array()) {
        data
    } else {
        Some(body)
    }
}

fn qoder_payload_user_id(body: Option<&Value>) -> String {
    let payload = qoder_payload(body);
    trim_js(&js_string_or_empty(qoder_read(
        payload, "userId", "user_id",
    )))
    .to_string()
}

fn qoder_decode_uri_component(text: &str) -> Option<String> {
    let input = text.as_bytes();
    let mut output = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        if input[index] != b'%' {
            output.push(input[index]);
            index += 1;
            continue;
        }
        if index + 2 >= input.len() {
            return None;
        }
        let hex = std::str::from_utf8(&input[index + 1..index + 3]).ok()?;
        let byte = u8::from_str_radix(hex, 16).ok()?;
        output.push(byte);
        index += 3;
    }
    String::from_utf8(output).ok()
}

fn qoder_cookie_user_id(cookie: &str) -> String {
    for part in cookie.split(';') {
        let Some(index) = part.find('=') else {
            continue;
        };
        if trim_js(&part[..index]) != "qoderuid" {
            continue;
        }
        let raw = trim_js(&part[index + 1..]);
        return qoder_decode_uri_component(raw).unwrap_or_else(|| String::from(raw));
    }
    String::new()
}

fn qoder_account_identity(
    body: Option<&Value>,
    shared_body: Option<&Value>,
    cookie: &str,
    site: &str,
) -> QoderIdentity {
    let cookie_key = hash_key(&["qoder", cookie]);
    let user_id = {
        let payload_id = qoder_payload_user_id(body);
        if !payload_id.is_empty() {
            payload_id
        } else {
            let shared_id = qoder_payload_user_id(shared_body);
            if !shared_id.is_empty() {
                shared_id
            } else {
                qoder_cookie_user_id(cookie)
            }
        }
    };
    if user_id.is_empty() {
        return QoderIdentity {
            account_key: cookie_key,
            portable: false,
            aliases: Vec::new(),
        };
    }
    let account_key = hash_key(&["qoder", site, &format!("user:{user_id}")]);
    let aliases = if account_key == cookie_key {
        Vec::new()
    } else {
        vec![cookie_key]
    };
    QoderIdentity {
        account_key,
        portable: true,
        aliases,
    }
}

fn replace_character_runs(text: &str, replacement: char, matches: fn(char) -> bool) -> String {
    let mut output = String::with_capacity(text.len());
    let mut in_run = false;
    for char in text.chars() {
        if matches(char) {
            if !in_run {
                output.push(replacement);
                in_run = true;
            }
        } else {
            output.push(char);
            in_run = false;
        }
    }
    output
}

fn strip_ascii_prefix_case_insensitive<'a>(text: &'a str, prefix: &str) -> &'a str {
    if text.len() >= prefix.len() && text[..prefix.len()].eq_ignore_ascii_case(prefix) {
        &text[prefix.len()..]
    } else {
        text
    }
}

fn ascii_at(text: &str, index: usize, needle: &str) -> bool {
    text.as_bytes()
        .get(index..index + needle.len())
        .is_some_and(|bytes| bytes.eq_ignore_ascii_case(needle.as_bytes()))
}

fn replace_pro_plus(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    while cursor < text.len() {
        let matched = js_ascii_boundary(bytes, cursor) && ascii_at(text, cursor, "pro") && {
            let mut end = cursor + 3;
            let mut spaces = 0;
            while let Some(char) = text.get(end..).and_then(|rest| rest.chars().next()) {
                if !js_whitespace(char) {
                    break;
                }
                spaces += 1;
                end += char.len_utf8();
            }
            spaces > 0 && ascii_at(text, end, "plus") && js_ascii_boundary(bytes, end + 4) && {
                end += 4;
                output.push_str("Pro+");
                cursor = end;
                true
            }
        };
        if matched {
            continue;
        }
        let char = text[cursor..].chars().next().expect("cursor in bounds");
        output.push(char);
        cursor += char.len_utf8();
    }
    output
}

fn qoder_plan_text(value: Option<&Value>) -> String {
    let converted = js_string_or_empty(value);
    let raw = trim_js(&converted);
    if raw.is_empty() {
        return String::new();
    }
    let without_organization = if raw.len() >= "ORGANIZATION_PLAN_TIER_".len()
        && raw[.."ORGANIZATION_PLAN_TIER_".len()].eq_ignore_ascii_case("ORGANIZATION_PLAN_TIER_")
    {
        format!("PLAN_TIER_{}", &raw["ORGANIZATION_PLAN_TIER_".len()..])
    } else {
        String::from(raw)
    };
    let without_tier = strip_ascii_prefix_case_insensitive(&without_organization, "PLAN_TIER_");
    let flattened = replace_character_runs(without_tier, ' ', |char| char == '_' || char == '-');
    let collapsed = replace_character_runs(&flattened, ' ', js_whitespace);
    let normalized = trim_js(&collapsed).to_lowercase();
    let known = match normalized.as_str() {
        "free" | "community" | "communityedition" | "community edition" => {
            Some("Community Edition")
        }
        "protrial" | "pro trial" => Some("Pro Trial"),
        "pro" => Some("Pro"),
        "proplus" | "pro plus" | "pro+" => Some("Pro+"),
        "ultra" => Some("Ultra"),
        "team" | "teams" => Some("Teams"),
        "enterprise" => Some("Enterprise"),
        _ => None,
    };
    if let Some(label) = known {
        return String::from(label);
    }
    let flattened = replace_character_runs(raw, ' ', |char| char == '_' || char == '-');
    let collapsed = replace_character_runs(&flattened, ' ', js_whitespace);
    capitalize_ascii_word_boundaries(&replace_pro_plus(&collapsed))
}

fn qoder_objectish(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| value.is_object() || value.is_array())
}

fn qoder_first_plan_label(source: Option<&Value>) -> String {
    if qoder_objectish(source).is_none() {
        return String::new();
    }
    for field in [
        "plan_tier",
        "planTier",
        "plan",
        "tier",
        "name",
        "product_name",
        "productName",
        "subscription_type",
        "subscriptionType",
    ] {
        let label = qoder_plan_text(source.and_then(|value| value.get(field)));
        if !label.is_empty() {
            return label;
        }
    }
    String::new()
}

fn qoder_first_truthy<'a>(
    values: impl IntoIterator<Item = Option<&'a Value>>,
) -> Option<&'a Value> {
    values
        .into_iter()
        .flatten()
        .find(|value| jssemantics::truthy(value))
}

fn qoder_parse_plan_label(body: Option<&Value>) -> String {
    let direct = qoder_first_plan_label(body);
    if !direct.is_empty() {
        return direct;
    }
    let data = body.and_then(|body| body.get("data"));
    let data_label = qoder_first_plan_label(data);
    if !data_label.is_empty() {
        return data_label;
    }
    let subscription = qoder_first_truthy([
        data.and_then(|data| data.get("subscription")),
        body.and_then(|body| body.get("subscription")),
    ]);
    let subscription_label = qoder_first_plan_label(subscription);
    if !subscription_label.is_empty() {
        return subscription_label;
    }
    let current = qoder_first_truthy([
        data.and_then(|data| data.get("current")),
        data.and_then(|data| data.get("currentPlan")),
        data.and_then(|data| data.get("current_plan")),
        body.and_then(|body| body.get("current")),
        body.and_then(|body| body.get("currentPlan")),
        body.and_then(|body| body.get("current_plan")),
    ]);
    qoder_first_plan_label(current)
}

fn qoder_parse_plan_reset_at(body: Option<&Value>) -> Option<String> {
    let payload = qoder_payload(body);
    zai_to_iso(qoder_read(payload, "nextRefreshDate", "next_refresh_date"))
}

fn qoder_quota_summary(container: Option<&Value>) -> Option<&Value> {
    qoder_read(container, "quotaSummary", "quota_summary")
        .filter(|value| jssemantics::truthy(value))
}

fn qoder_parse_summary(summary: Option<&Value>) -> Option<QoderSummary> {
    let summary = summary?;
    let used = zai_number_or_null(qoder_read(Some(summary), "usedValue", "used_value"))?;
    let total = zai_number_or_null(qoder_read(Some(summary), "limitValue", "limit_value"))?;
    let explicit_remaining = zai_number_or_null(qoder_read(
        Some(summary),
        "remainingValue",
        "remaining_value",
    ));
    if used < 0.0 || total < 0.0 {
        return None;
    }
    let remaining = explicit_remaining
        .map(|value| value.max(0.0))
        .unwrap_or((total - used).max(0.0));
    let explicit_percentage = zai_number_or_null(qoder_read(
        Some(summary),
        "usagePercentage",
        "usage_percentage",
    ));
    let usage_percentage = match explicit_percentage {
        None if total > 0.0 => used / total * 100.0,
        Some(value) => value,
        None => {
            if total == 0.0 {
                100.0
            } else {
                0.0
            }
        }
    }
    .clamp(0.0, 100.0);
    Some(QoderSummary {
        used,
        total,
        remaining,
        usage_percentage,
    })
}

fn qoder_reset_at_of(payload: Option<&Value>) -> Option<String> {
    let raw = qoder_read(payload, "nextResetAt", "next_reset_at");
    if raw
        .and_then(Value::as_f64)
        .is_some_and(|value| value <= 0.0)
    {
        return None;
    }
    zai_to_iso(raw)
}

fn qoder_credit_window(label: &str, summary: &QoderSummary, resets_at: Option<String>) -> Value {
    let usage_percentage = if summary.total > 0.0 {
        summary.used / summary.total * 100.0
    } else {
        summary.usage_percentage
    };
    json!({
        "kind": "billing",
        "label": label,
        "used": number_json(summary.used),
        "limit": number_json(summary.total),
        "remaining": number_json(summary.remaining),
        "usedPercent": number_json(usage_percentage),
        "remainingPercent": number_json((100.0 - usage_percentage).clamp(0.0, 100.0)),
        "resetsAt": resets_at.map_or(Value::Null, Value::String),
        "showMeter": true
    })
}

fn qoder_parse_usage_windows(
    body: Option<&Value>,
    shared_body: Option<&Value>,
    plan_resets_at: Option<String>,
    allow_inline_shared: bool,
) -> Result<Vec<Value>, ()> {
    let payload = qoder_payload(body);
    let shared_payload = qoder_payload(shared_body);
    let personal = qoder_parse_summary(qoder_quota_summary(qoder_read(
        payload,
        "totalQuota",
        "total_quota",
    )))
    .ok_or(())?;
    let shared_summary_source = if shared_body.is_none() && allow_inline_shared {
        qoder_read(payload, "sharedQuota", "shared_quota")
    } else {
        qoder_read(shared_payload, "sharedQuota", "shared_quota")
    };
    let shared = qoder_parse_summary(qoder_quota_summary(shared_summary_source));
    if shared_body.is_some() && shared.is_none() {
        return Err(());
    }
    let mut windows = Vec::new();
    if personal.total > 0.0 {
        windows.push(qoder_credit_window(
            "Credits",
            &personal,
            qoder_reset_at_of(payload),
        ));
    }
    if let Some(shared) = shared
        && shared.total > 0.0
    {
        windows.push(qoder_credit_window(
            "Team credits",
            &shared,
            qoder_reset_at_of(shared_payload).or(plan_resets_at),
        ));
    }
    Ok(windows)
}

fn qoder_headers(cookie: &str, origin: &str) -> Option<Vec<(&'static str, Vec<u8>)>> {
    Some(vec![
        ("cookie", js_byte_string(cookie)?),
        ("accept", b"application/json, text/plain, */*".to_vec()),
        ("accept-language", b"en-US,en;q=0.9".to_vec()),
        ("user-agent", BROWSER_USER_AGENT.as_bytes().to_vec()),
        ("origin", js_byte_string(origin)?),
        (
            "referer",
            js_byte_string(&format!("{origin}/account/usage"))?,
        ),
        ("x-requested-with", b"XMLHttpRequest".to_vec()),
        ("bx-v", b"2.5.35".to_vec()),
    ])
}

async fn qoder_get_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, Vec<u8>)],
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<QoderHttpResult, HttpFailure> {
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    let task = async {
        let response = http.send_get_byte_headers(url, headers, context).await?;
        let status = response.status().as_u16();
        let body = if response.status().is_success() {
            Some(ProbeHttp::read_json(response, context).await?)
        } else {
            None
        };
        Ok(QoderHttpResult { status, body })
    };
    tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| HttpFailure::transport("qoder deadline"))?
}

fn normalized_qoder_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed qoder row must normalize")
}

fn finish_qoder_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("qoder"));
            }
        }
    }
    row
}

fn qoder_region(site: &str) -> &'static str {
    if site == "cn" { "cn" } else { "global" }
}

fn qoder_error_row(status: &str, updated_at: &str, site: &str) -> Value {
    finish_qoder_row(normalized_qoder_row(json!({
        "provider": "qoder",
        "source": "web",
        "status": status,
        "updatedAt": updated_at,
        "windows": [],
        "region": qoder_region(site)
    })))
}

fn qoder_usage_error_status(status: u16) -> &'static str {
    match status {
        401 | 403 => "unauthorized",
        429 => "sourceRateLimited",
        _ => "unavailable",
    }
}

fn qoder_personal_has_credits(body: Option<&Value>) -> bool {
    let payload = qoder_payload(body);
    qoder_parse_summary(qoder_quota_summary(qoder_read(
        payload,
        "totalQuota",
        "total_quota",
    )))
    .is_some_and(|summary| summary.total > 0.0)
}

fn qoder_reports_key(row: &Value, key: &str) -> bool {
    row.get("accountKey").and_then(Value::as_str) == Some(key)
        || row
            .get("accountKeyAliases")
            .and_then(Value::as_array)
            .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(key)))
}

struct QoderScopeCheck {
    key: String,
    keyless: bool,
}

fn qoder_scope_check(config: &Value) -> Option<QoderScopeCheck> {
    let scope = config.get("limitRefreshScope")?;
    if scope.get("provider") != Some(&Value::String(String::from("qoder"))) {
        return None;
    }
    let key_value = scope.get("accountKey")?;
    if !jssemantics::truthy(key_value) {
        return None;
    }
    let key = jssemantics::string_convert(key_value);
    let keyless = config
        .get("previousLimits")
        .and_then(|previous| previous.get("providers"))
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("provider").and_then(Value::as_str) == Some("qoder")
                    && qoder_reports_key(row, &key)
            })
        });
    Some(QoderScopeCheck { key, keyless })
}

fn qoder_answers_scope(row: &Value, check: &QoderScopeCheck) -> bool {
    if row.get("accountKey").is_some_and(jssemantics::truthy) {
        qoder_reports_key(row, &check.key)
    } else {
        check.keyless
    }
}

fn qoder_apply_scope(rows: Vec<Value>, config: &Value) -> Vec<Value> {
    let Some(check) = qoder_scope_check(config) else {
        return rows;
    };
    rows.into_iter()
        .filter(|row| qoder_answers_scope(row, &check))
        .collect()
}

fn qoder_probe_row(row: Value, config: &Value) -> ProbeOutcome {
    ProbeOutcome::Rows(qoder_apply_scope(vec![row], config))
}

async fn fetch_qoder(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    config: QoderProbeConfig,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let explicit = request.config.get("qoderCookie").and_then(Value::as_str);
    let site = qoder_site(&request.config, &env);
    let Some(cookie) = qoder_cookie(&env, explicit) else {
        return qoder_probe_row(
            qoder_error_row("notConfigured", &updated_at, &site),
            &request.config,
        );
    };
    let origin = String::from(qoder_origin(&config, &site));
    let Some(headers) = qoder_headers(&cookie, &origin) else {
        return qoder_probe_row(
            qoder_error_row("unavailable", &updated_at, &site),
            &request.config,
        );
    };
    let usage_url = format!("{origin}/api/v2/me/usages/big_model_credits");
    let usage = match qoder_get_json(
        &http,
        &usage_url,
        &headers,
        &context,
        config.fetch_timeout_ms,
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            return qoder_probe_row(
                qoder_error_row("unavailable", &updated_at, &site),
                &request.config,
            );
        }
    };
    if !(200..=299).contains(&usage.status) {
        return qoder_probe_row(
            qoder_error_row(qoder_usage_error_status(usage.status), &updated_at, &site),
            &request.config,
        );
    }
    let usage_body = usage.body.as_ref();
    let shared_url = format!("{origin}/api/v1/me/organization-shared-usages/big_model_credits");
    let shared = match qoder_get_json(
        &http,
        &shared_url,
        &headers,
        &context,
        config.fetch_timeout_ms,
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            return qoder_probe_row(
                qoder_error_row("unavailable", &updated_at, &site),
                &request.config,
            );
        }
    };
    let shared_ok = (200..=299).contains(&shared.status);
    if !shared_ok && shared.status != 403 && shared.status != 404 {
        let has_personal_credits = qoder_personal_has_credits(usage_body);
        if !(shared.status == 401 && has_personal_credits) {
            return qoder_probe_row(
                qoder_error_row(
                    if shared.status == 429 {
                        "sourceRateLimited"
                    } else {
                        "unavailable"
                    },
                    &updated_at,
                    &site,
                ),
                &request.config,
            );
        }
    }

    let mut account_label = String::new();
    let mut plan_resets_at = None;
    let plan_url = format!("{origin}/api/v1/me/userplan");
    if let Ok(plan) = qoder_get_json(
        &http,
        &plan_url,
        &headers,
        &context,
        config.fetch_timeout_ms,
    )
    .await
        && (200..=299).contains(&plan.status)
        && let Some(plan_body) = plan.body.as_ref()
    {
        account_label = qoder_parse_plan_label(Some(plan_body));
        plan_resets_at = qoder_parse_plan_reset_at(Some(plan_body));
    }

    let shared_body = if shared_ok {
        shared.body.as_ref()
    } else {
        None
    };
    let Ok(windows) = qoder_parse_usage_windows(usage_body, shared_body, plan_resets_at, shared_ok)
    else {
        return qoder_probe_row(
            qoder_error_row("unavailable", &updated_at, &site),
            &request.config,
        );
    };
    let identity = qoder_account_identity(usage_body, shared_body, &cookie, &site);
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("qoder"));
    input.insert(String::from("accountKey"), json!(identity.account_key));
    if identity.portable {
        input.insert(String::from("accountKeyPortable"), json!(true));
    }
    input.insert(String::from("accountKeyAliases"), json!(identity.aliases));
    input.insert(String::from("accountLabel"), json!(account_label));
    input.insert(String::from("source"), json!("web"));
    input.insert(String::from("status"), json!("ok"));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows));
    input.insert(String::from("region"), json!(qoder_region(&site)));
    let mut row = finish_qoder_row(normalized_qoder_row(Value::Object(input)));
    if shared.status == 401
        && let Some(object) = row.as_object_mut()
    {
        object.insert(String::from("invalidateCachedWindowLabels"), json!([]));
    }
    qoder_probe_row(row, &request.config)
}

fn clean_secret(value: Option<&str>) -> Option<String> {
    let mut text = trim_js(value?).to_string();
    if !text.is_empty() {
        let bytes = text.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'\'' || first == b'"') && first == last {
            text = if text.len() == 1 {
                String::new()
            } else {
                trim_js(&text[1..text.len() - 1]).to_string()
            };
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

    fn direct_no_redirect() -> Self {
        Self {
            client: reqwest::Client::builder()
                // The headless JS lane for providers that do not opt into
                // outboundFetch uses global fetch directly: no proxy env read,
                // and redirect: 'error' means no redirect is followed.
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|error| Arc::new(error.to_string())),
        }
    }

    fn proxied_no_redirect(env: &HashMap<String, String>) -> Self {
        let proxy_value = |lowercase: &str, uppercase: &str| {
            let clean =
                |key: &str| clean_secret(env.get(key).map(String::as_str)).unwrap_or_default();
            let lower = clean(lowercase);
            if lower.is_empty() {
                clean(uppercase)
            } else {
                lower
            }
        };
        let all_proxy = proxy_value("all_proxy", "ALL_PROXY");
        let http_value = proxy_value("http_proxy", "HTTP_PROXY");
        let http_proxy = if http_value.is_empty() {
            all_proxy
        } else {
            http_value
        };
        let https_value = proxy_value("https_proxy", "HTTPS_PROXY");
        let https_proxy = if https_value.is_empty() {
            http_proxy.clone()
        } else {
            https_value
        };
        let http_proxy = (!http_proxy.is_empty()).then_some(http_proxy);
        let https_proxy = (!https_proxy.is_empty()).then_some(https_proxy);
        let no_proxy_text = proxy_value("no_proxy", "NO_PROXY");
        let no_proxy = reqwest::NoProxy::from_string(&no_proxy_text);
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .referer(false)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(http_proxy) = http_proxy {
            match reqwest::Proxy::http(&http_proxy) {
                Ok(proxy) => builder = builder.proxy(proxy.no_proxy(no_proxy.clone())),
                Err(error) => {
                    return Self {
                        client: Err(Arc::new(error.to_string())),
                    };
                }
            }
        }
        if let Some(https_proxy) = https_proxy {
            match reqwest::Proxy::https(&https_proxy) {
                Ok(proxy) => builder = builder.proxy(proxy.no_proxy(no_proxy)),
                Err(error) => {
                    return Self {
                        client: Err(Arc::new(error.to_string())),
                    };
                }
            }
        }
        Self {
            client: builder.build().map_err(|error| Arc::new(error.to_string())),
        }
    }

    fn direct_follow_redirect() -> Self {
        Self {
            client: reqwest::Client::builder()
                // Global undici fetch does not read proxy env in this headless
                // lane; its default redirect mode is follow, capped at 20. It
                // also does not synthesize or rewrite Referer while following.
                .no_proxy()
                .referer(false)
                .redirect(reqwest::redirect::Policy::limited(20))
                .build()
                .map_err(|error| Arc::new(error.to_string())),
        }
    }

    async fn send_get(
        &self,
        url: &str,
        headers: &[(&str, String)],
        context: &ProbeContext,
    ) -> Result<reqwest::Response, HttpFailure> {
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
        Ok(response)
    }

    async fn send_get_byte_headers(
        &self,
        url: &str,
        headers: &[(&str, Vec<u8>)],
        context: &ProbeContext,
    ) -> Result<reqwest::Response, HttpFailure> {
        let client = self
            .client
            .as_ref()
            .map_err(|error| HttpFailure::transport(error.as_str()))?
            .clone();
        let mut request = client.get(url);
        for (name, value) in headers {
            let value = reqwest::header::HeaderValue::from_bytes(value)
                .map_err(|error| HttpFailure::transport(&error.to_string()))?;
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
        Ok(response)
    }

    async fn read_text(
        response: reqwest::Response,
        context: &ProbeContext,
    ) -> Result<String, HttpFailure> {
        tokio::select! {
            () = context.cancel.cancelled() => Err(HttpFailure::transport("cancelled")),
            result = response.text() => result.map_err(|error| HttpFailure::transport(&error.to_string())),
        }
    }

    async fn read_json(
        response: reqwest::Response,
        context: &ProbeContext,
    ) -> Result<Value, HttpFailure> {
        let body = Self::read_text(response, context).await?;
        serde_json::from_str(&body).map_err(|_| HttpFailure::transport("invalid json"))
    }

    async fn send_post_json(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: String,
        context: &ProbeContext,
    ) -> Result<reqwest::Response, HttpFailure> {
        let client = self
            .client
            .as_ref()
            .map_err(|error| HttpFailure::transport(error.as_str()))?
            .clone();
        let mut request = client.post(url).body(body);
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
        Ok(response)
    }

    async fn send_post_json_byte_headers(
        &self,
        url: &str,
        headers: &[(&str, Vec<u8>)],
        body: String,
        context: &ProbeContext,
    ) -> Result<reqwest::Response, HttpFailure> {
        let client = self
            .client
            .as_ref()
            .map_err(|error| HttpFailure::transport(error.as_str()))?
            .clone();
        let mut request = client.post(url).body(body);
        for (name, value) in headers {
            let value = reqwest::header::HeaderValue::from_bytes(value)
                .map_err(|error| HttpFailure::transport(&error.to_string()))?;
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
        Ok(response)
    }

    async fn get_json(
        &self,
        url: &str,
        headers: &[(&str, String)],
        context: &ProbeContext,
    ) -> Result<Value, HttpFailure> {
        let response = self.send_get(url, headers, context).await?;
        if !response.status().is_success() {
            return Err(HttpFailure::Status(response.status().as_u16()));
        }
        Self::read_json(response, context).await
    }

    async fn get_json_exactly_200(
        &self,
        url: &str,
        headers: &[(&str, String)],
        context: &ProbeContext,
    ) -> Result<Value, HttpFailure> {
        let response = self.send_get(url, headers, context).await?;
        if response.status().as_u16() != 200 {
            return Err(HttpFailure::Status(response.status().as_u16()));
        }
        Self::read_json(response, context).await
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

fn zai_number_or_null(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(_)) => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        Some(Value::String(text)) if !trim_js(text).is_empty() => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        _ => None,
    }
}

fn zai_nullish(value: Option<&Value>) -> bool {
    value.is_none_or(|value| value.is_null())
}

fn zai_field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|object| object.get(key))
}

fn zai_current_value(value: &Value) -> Option<&Value> {
    let direct = zai_field(value, "currentValue");
    if zai_nullish(direct) {
        zai_field(value, "current_value")
    } else {
        direct
    }
}

fn zai_next_reset(value: &Value) -> Option<&Value> {
    let direct = zai_field(value, "nextResetTime");
    if zai_nullish(direct) {
        zai_field(value, "next_reset_time")
    } else {
        direct
    }
}

fn zai_string_or_empty(value: Option<&Value>) -> String {
    value
        .filter(|value| jssemantics::truthy(value))
        .map(jssemantics::string_convert)
        .unwrap_or_default()
}

fn js_ascii_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn js_ascii_boundary(bytes: &[u8], index: usize) -> bool {
    let before = index
        .checked_sub(1)
        .is_some_and(|previous| js_ascii_word(bytes[previous]));
    let after = index < bytes.len() && js_ascii_word(bytes[index]);
    before != after
}

fn replace_ascii_word_case_insensitive(text: &str, needle: &str, replacement: &str) -> String {
    let lowercase = text.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    let bytes = lowercase.as_bytes();
    let mut output = String::new();
    let mut cursor = 0;
    while let Some(relative) = lowercase[cursor..].find(&needle) {
        let start = cursor + relative;
        let end = start + needle.len();
        if js_ascii_boundary(bytes, start) && js_ascii_boundary(bytes, end) {
            output.push_str(&text[cursor..start]);
            output.push_str(replacement);
            cursor = end;
        } else {
            output.push_str(&text[cursor..end]);
            cursor = end;
        }
    }
    output.push_str(&text[cursor..]);
    output
}

fn replace_ascii_word(text: &str, needle: &str, replacement: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::new();
    let mut cursor = 0;
    while let Some(relative) = text[cursor..].find(needle) {
        let start = cursor + relative;
        let end = start + needle.len();
        if js_ascii_boundary(bytes, start) && js_ascii_boundary(bytes, end) {
            output.push_str(&text[cursor..start]);
            output.push_str(replacement);
        } else {
            output.push_str(&text[cursor..end]);
        }
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    output
}

fn collapse_js_whitespace(text: &str) -> String {
    text.split(js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn capitalize_ascii_word_boundaries(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    for (index, char) in text.char_indices() {
        if char.is_ascii() && js_ascii_word(bytes[index]) && js_ascii_boundary(bytes, index) {
            output.extend(char.to_uppercase());
        } else {
            output.push(char);
        }
    }
    output
}

fn zai_display_plan_text(value: Option<&Value>) -> String {
    let converted = zai_string_or_empty(value);
    let raw = trim_js(&converted);
    if raw.is_empty() {
        return String::new();
    }
    let flattened = collapse_js_whitespace(&raw.replace(['_', '-'], " "));
    let glm = replace_ascii_word_case_insensitive(&flattened, "glm", "GLM");
    let zai = replace_ascii_word_case_insensitive(&glm, "z.ai", "Z.ai");
    let zai = replace_ascii_word_case_insensitive(&zai, "zai", "Z.ai");
    replace_ascii_word(&capitalize_ascii_word_boundaries(&zai), "Z.Ai", "Z.ai")
}

fn zai_first_text_field(value: Option<&Value>, fields: &[&str]) -> String {
    let Some(object) = value.filter(|value| value.is_object()) else {
        return String::new();
    };
    for field in fields {
        let raw = zai_string_or_empty(zai_field(object, field));
        if !trim_js(&raw).is_empty() {
            return zai_display_plan_text(Some(&Value::String(raw)));
        }
    }
    String::new()
}

fn zai_plan_from_quota(quota: &Value) -> String {
    zai_first_text_field(
        zai_field(quota, "data"),
        &[
            "planName",
            "plan_name",
            "packageName",
            "package_name",
            "plan",
            "plan_type",
            "planType",
            "level",
        ],
    )
}

fn zai_window_minutes(unit: Option<&Value>, number: Option<&Value>) -> Option<f64> {
    let unit = zai_number_or_null(unit)?;
    let number = zai_number_or_null(number)?;
    if !unit.is_finite() || !number.is_finite() || number <= 0.0 {
        return None;
    }
    match unit {
        5.0 => Some(number),
        3.0 => Some(number * 60.0),
        1.0 => Some(number * 24.0 * 60.0),
        6.0 => Some(number * 7.0 * 24.0 * 60.0),
        _ => None,
    }
}

fn clamp_percent(value: Option<f64>) -> Option<f64> {
    value.map(|value| value.clamp(0.0, 100.0))
}

fn zai_used_percent(limit: &Value) -> Option<f64> {
    let total = zai_number_or_null(zai_field(limit, "usage"));
    let remaining = zai_number_or_null(zai_field(limit, "remaining"));
    let current_value = zai_number_or_null(zai_current_value(limit));
    if let Some(total) = total.filter(|total| *total > 0.0) {
        let used_raw = if let Some(remaining) = remaining {
            let from_remaining = total - remaining;
            Some(current_value.map_or(from_remaining, |current| from_remaining.max(current)))
        } else {
            current_value
        };
        if let Some(used_raw) = used_raw {
            let used = used_raw.clamp(0.0, total);
            return Some((used / total * 100.0).clamp(0.0, 100.0));
        }
    }
    clamp_percent(zai_number_or_null(
        zai_field(limit, "percentage")
            .filter(|value| !value.is_null())
            .or_else(|| zai_field(limit, "usedPercent"))
            .filter(|value| !value.is_null())
            .or_else(|| zai_field(limit, "used_percent")),
    ))
}

fn zai_to_iso(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    let milliseconds = if let Some(number) = value.as_f64().filter(|number| number.is_finite()) {
        let milliseconds = if number < 20_000_000_000.0 {
            number * 1000.0
        } else {
            number
        };
        if !milliseconds.is_finite() || milliseconds.abs() > 8_640_000_000_000_000.0 {
            return None;
        }
        milliseconds.trunc() as i64
    } else {
        let text = if let Some(text) = value.as_str() {
            String::from(text)
        } else {
            jssemantics::string_convert(value)
        };
        jssemantics::parse_lenient_date_ms(&text)?
    };
    Some(crate::runtime::iso_from_ms(milliseconds))
}

fn zai_window(
    limit: &Value,
    kind: &str,
    label: &str,
    fallback_reset_at: Option<String>,
    include_window_minutes: bool,
    reset_description: Option<&str>,
) -> Option<Value> {
    let used_percent = zai_used_percent(limit)?;
    let window_minutes = zai_window_minutes(zai_field(limit, "unit"), zai_field(limit, "number"));
    let resets_at = zai_to_iso(zai_next_reset(limit)).or(fallback_reset_at);
    let mut window = Map::new();
    window.insert(String::from("kind"), json!(kind));
    window.insert(String::from("label"), json!(label));
    window.insert(String::from("usedPercent"), number_json(used_percent));
    window.insert(
        String::from("remainingPercent"),
        number_json((100.0 - used_percent).clamp(0.0, 100.0)),
    );
    window.insert(String::from("showMeter"), json!(true));
    if include_window_minutes && let Some(minutes) = window_minutes {
        window.insert(String::from("windowMinutes"), number_json(minutes));
    }
    if let Some(resets_at) = resets_at {
        window.insert(String::from("resetsAt"), json!(resets_at));
    }
    if let Some(reset_description) = reset_description {
        window.insert(String::from("resetDescription"), json!(reset_description));
    }
    Some(Value::Object(window))
}

fn zai_limit_type(limit: &Value) -> String {
    let raw = zai_field(limit, "type")
        .filter(|value| jssemantics::truthy(value))
        .or_else(|| zai_field(limit, "limit_type"));
    trim_js(&zai_string_or_empty(raw)).to_uppercase()
}

fn parse_zai_usage(quota: &Value) -> (String, Vec<Value>) {
    let plan = zai_plan_from_quota(quota);
    let empty: Vec<Value> = Vec::new();
    let limits = zai_field(quota, "data")
        .and_then(|data| zai_field(data, "limits"))
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let mut token_limits = Vec::new();
    let mut time_limit = None;
    for limit in limits {
        if !limit.is_object() {
            continue;
        }
        let limit_type = zai_limit_type(limit);
        if (limit_type == "TOKENS_LIMIT" || limit_type == "CREDIT_LIMIT")
            && zai_used_percent(limit).is_some()
        {
            token_limits.push(limit);
        } else if limit_type == "TIME_LIMIT" && zai_used_percent(limit).is_some() {
            time_limit = Some(limit);
        }
    }
    token_limits.sort_by(|left, right| {
        let left_minutes = zai_window_minutes(zai_field(left, "unit"), zai_field(left, "number"))
            .unwrap_or(9_007_199_254_740_991.0);
        let right_minutes =
            zai_window_minutes(zai_field(right, "unit"), zai_field(right, "number"))
                .unwrap_or(9_007_199_254_740_991.0);
        left_minutes.total_cmp(&right_minutes)
    });
    let only = token_limits.first().copied();
    let session_token_limit = if token_limits.len() >= 2 {
        token_limits.first().copied()
    } else if only.is_some_and(|limit| {
        zai_window_minutes(zai_field(limit, "unit"), zai_field(limit, "number"))
            .is_some_and(|minutes| minutes <= 6.0 * 60.0)
    }) {
        only
    } else {
        None
    };
    let token_limit = if token_limits.len() >= 2 {
        token_limits.last().copied()
    } else if session_token_limit.is_some() {
        None
    } else {
        only
    };
    let mut windows = Vec::new();
    if let Some(limit) = session_token_limit
        && let Some(window) = zai_window(limit, "session", "5-hour", None, true, None)
    {
        windows.push(window);
    }
    if let Some(limit) = token_limit
        && let Some(window) = zai_window(limit, "weekly", "Weekly", None, true, None)
    {
        windows.push(window);
    }
    if let Some(limit) = time_limit
        && let Some(mut window) = zai_window(limit, "billing", "MCP", None, false, Some("Monthly"))
    {
        if let Some(remaining) = zai_number_or_null(zai_field(limit, "remaining"))
            && let Some(object) = window.as_object_mut()
        {
            object.insert(String::from("remaining"), number_json(remaining));
        }
        windows.push(window);
    }
    (plan, windows)
}

fn zaiteam_token(env: &HashMap<String, String>, explicit: Option<&str>) -> Option<String> {
    clean_secret(explicit)
        .or_else(|| clean_secret(env.get("ZAI_TEAM_API_KEY").map(String::as_str)))
        .or_else(|| clean_secret(env.get("BIGMODEL_TEAM_API_KEY").map(String::as_str)))
}

fn zaiteam_selector(
    config: &Value,
    env: &HashMap<String, String>,
    key: &str,
    env_key: &str,
) -> Option<String> {
    let configured = config.get(key).filter(|value| jssemantics::truthy(value));
    let inherited = env.get(env_key).map(|value| Value::String(value.clone()));
    let selected = configured.cloned().or(inherited);
    selected
        .as_ref()
        .and_then(Value::as_str)
        .and_then(|value| clean_secret(Some(value)))
}

fn normalized_zaiteam_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed zaiteam row must normalize")
}

fn finish_zaiteam_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("zaiteam"));
            }
        }
    }
    row
}

fn zaiteam_row(
    status: &str,
    updated_at: &str,
    account_key: Option<&str>,
    account_label: Option<&str>,
    windows: Vec<Value>,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("zaiteam"));
    if let Some(account_key) = account_key {
        input.insert(String::from("accountKey"), json!(account_key));
    }
    if let Some(account_label) = account_label {
        input.insert(String::from("accountLabel"), json!(account_label));
    }
    input.insert(String::from("source"), json!("api"));
    input.insert(String::from("status"), json!(status));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows));
    input.insert(String::from("region"), json!("bigmodel-cn"));
    finish_zaiteam_row(normalized_zaiteam_row(Value::Object(input)))
}

async fn zaiteam_get(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, String)],
    context: &ProbeContext,
    deadline: tokio::time::Instant,
) -> Result<Value, HttpFailure> {
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        return Err(HttpFailure::transport("zaiteam deadline"));
    }
    let result = tokio::time::timeout(remaining, http.get_json(url, headers, context))
        .await
        .map_err(|_| HttpFailure::transport("zaiteam deadline"))?;
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    let body = result?;
    match body.get("code").and_then(Value::as_f64) {
        Some(401.0) | Some(403.0) => Err(HttpFailure::Status(401)),
        _ => Ok(body),
    }
}

fn zaiteam_error_status(error: &HttpFailure) -> &'static str {
    match error {
        HttpFailure::Status(401) | HttpFailure::Status(403) => "unauthorized",
        HttpFailure::Status(429) => "sourceRateLimited",
        _ => "unavailable",
    }
}

async fn fetch_zaiteam(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    quota_url: String,
    fetch_timeout_ms: u64,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let key = zaiteam_token(
        &env,
        request.config.get("zaiTeamApiKey").and_then(Value::as_str),
    );
    let organization = zaiteam_selector(
        &request.config,
        &env,
        "zaiTeamOrganizationId",
        "ZAI_TEAM_ORGANIZATION_ID",
    );
    let project = zaiteam_selector(
        &request.config,
        &env,
        "zaiTeamProjectId",
        "ZAI_TEAM_PROJECT_ID",
    );
    let (Some(key), Some(organization), Some(project)) = (key, organization, project) else {
        return ProbeOutcome::Rows(vec![zaiteam_row(
            "notConfigured",
            &updated_at,
            None,
            None,
            Vec::new(),
        )]);
    };
    let headers = [
        ("authorization", format!("Bearer {key}")),
        ("bigmodel-organization", organization.clone()),
        ("bigmodel-project", project.clone()),
        ("accept", String::from("application/json")),
    ];
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(fetch_timeout_ms);
    match zaiteam_get(&http, &quota_url, &headers, &context, deadline).await {
        Ok(body) => {
            let (plan, windows) = parse_zai_usage(&body);
            let account_key = hash_key(&["zaiteam", &organization, &project]);
            ProbeOutcome::Rows(vec![zaiteam_row(
                if windows.is_empty() {
                    "unavailable"
                } else {
                    "ok"
                },
                &updated_at,
                Some(&account_key),
                Some(if plan.is_empty() { "Team" } else { &plan }),
                windows,
            )])
        }
        Err(error) => ProbeOutcome::Rows(vec![zaiteam_row(
            zaiteam_error_status(&error),
            &updated_at,
            None,
            None,
            Vec::new(),
        )]),
    }
}

fn opendesign_cookie_raw(config: &Value, env: &HashMap<String, String>) -> Option<Value> {
    let explicit = config.get("opendesignCookie").cloned();
    let monitored = env
        .get("TOKEN_MONITOR_OPENDESIGN_COOKIE")
        .map(|value| Value::String(value.clone()));
    let compatibility = env
        .get("OPENDESIGN_COOKIE")
        .map(|value| Value::String(value.clone()));
    for candidate in [explicit, monitored, compatibility] {
        if let Some(value) = candidate.filter(jssemantics::truthy) {
            return Some(value);
        }
    }
    None
}

fn cookie_name_char(char: char) -> bool {
    matches!(char, '0'..='9' | 'A'..='Z' | 'a'..='z')
        || matches!(
            char,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
                | '-'
        )
}

fn cookie_value_char(char: char) -> bool {
    matches!(char as u32,
        0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e
    )
}

fn js_whitespace(char: char) -> bool {
    matches!(
        char,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

fn trim_js(text: &str) -> &str {
    text.trim_matches(js_whitespace)
}

fn strip_cookie_prefix(text: &str) -> &str {
    if text
        .get(..6)
        .is_none_or(|prefix| !prefix.eq_ignore_ascii_case("cookie"))
    {
        return text;
    }
    let mut index = 6;
    while let Some(char) = text[index..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    if !text[index..].starts_with(':') {
        return text;
    }
    index += 1;
    while let Some(char) = text[index..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    &text[index..]
}

fn normalize_opendesign_cookie_header(value: &Value) -> String {
    let Some(text) = value.as_str() else {
        return String::new();
    };
    if text
        .chars()
        .any(|char| char <= '\u{1f}' || char == '\u{7f}')
    {
        return String::new();
    }
    let raw = strip_cookie_prefix(trim_js(text));
    if raw.is_empty() {
        return String::new();
    }
    for pair in raw.split(';') {
        let pair = trim_js(pair);
        let Some(separator) = pair.find('=') else {
            return String::new();
        };
        let name = &pair[..separator];
        let cookie_value = &pair[separator + 1..];
        if name.is_empty()
            || !name.chars().all(cookie_name_char)
            || !cookie_value.chars().all(cookie_value_char)
        {
            return String::new();
        }
    }
    String::from(raw)
}

fn valid_workspace_id(value: Option<&Value>) -> Option<&str> {
    let text = value?.as_str()?;
    if !text.is_empty()
        && text.len() <= 128
        && text
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || char == '_' || char == '-')
    {
        Some(text)
    } else {
        None
    }
}

fn decimal_string(text: &str) -> bool {
    let mut parts = text.split('.');
    let integer = parts.next().unwrap_or_default();
    let fraction = parts.next();
    if parts.next().is_some()
        || integer.is_empty()
        || !integer.chars().all(|char| char.is_ascii_digit())
    {
        return false;
    }
    match fraction {
        None => true,
        Some(fraction) => {
            !fraction.is_empty() && fraction.chars().all(|char| char.is_ascii_digit())
        }
    }
}

fn opendesign_credits(value: &Value) -> Result<f64, ()> {
    let number = if let Some(text) = value.as_str() {
        if !decimal_string(text) {
            return Err(());
        }
        text.parse::<f64>().map_err(|_| ())?
    } else if matches!(value, Value::Number(_)) {
        jssemantics::to_number(value)
    } else {
        return Err(());
    };
    if number.is_finite() && (0.0..=9_007_199_254_740_991.0).contains(&number) {
        Ok(number)
    } else {
        Err(())
    }
}

fn json_number_equals(value: &Value, expected: f64) -> bool {
    matches!(value, Value::Number(_)) && jssemantics::to_number(value) == expected
}

fn valid_reset_at(value: Option<&Value>) -> Value {
    let Some(text) = value.and_then(Value::as_str) else {
        return Value::Null;
    };
    let bytes = text.as_bytes();
    let shape = bytes.len() >= 11
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
        && bytes[10] == b'T';
    if shape && jssemantics::parse_lenient_date_ms(text).is_some() {
        json!(text)
    } else {
        Value::Null
    }
}

fn parse_opendesign_usage(usage: &Value, workspace_id: &str) -> Result<Vec<Value>, ()> {
    if usage.get("workspaceId").and_then(Value::as_str) != Some(workspace_id)
        || usage.get("eligible") != Some(&Value::Bool(true))
    {
        return Err(());
    }
    let Some(raw_windows) = usage.get("windows").and_then(Value::as_array) else {
        return Err(());
    };
    let mut windows = Vec::new();
    for (seconds, kind, label) in [
        (18_000.0, "session", "Session"),
        (604_800.0, "weekly", "Weekly"),
    ] {
        let matches: Vec<&Value> = raw_windows
            .iter()
            .filter(|window| {
                window
                    .get("durationSeconds")
                    .is_some_and(|value| json_number_equals(value, seconds))
            })
            .collect();
        if matches.is_empty() {
            continue;
        }
        if matches.len() != 1 {
            return Err(());
        }
        let raw = matches[0];
        let used = opendesign_credits(raw.get("usedCredits").unwrap_or(&Value::Null))?;
        let limit = opendesign_credits(raw.get("limitCredits").unwrap_or(&Value::Null))?;
        let used_percent = used / limit * 100.0;
        if limit <= 0.0 || !used_percent.is_finite() {
            return Err(());
        }
        windows.push(json!({
            "kind": kind,
            "label": label,
            "used": number_json(used),
            "limit": number_json(limit),
            "remaining": number_json((limit - used).max(0.0)),
            "usedPercent": number_json(used_percent),
            "windowMinutes": number_json(seconds / 60.0),
            "resetsAt": valid_reset_at(raw.get("resetsAt")),
            "showMeter": true
        }));
    }
    if windows.is_empty() {
        return Err(());
    }
    Ok(windows)
}

fn strip_plan_prefix(text: &str) -> Option<&str> {
    let lowercase = text.to_lowercase();
    for prefix in ["claude", "chatgpt", "openai"] {
        if !lowercase.starts_with(prefix) {
            continue;
        }
        let rest = &text[prefix.len()..];
        let mut delimiter_len = 0;
        for char in rest.chars() {
            if js_whitespace(char) || char == '_' || char == '-' {
                delimiter_len += char.len_utf8();
            } else {
                break;
            }
        }
        if delimiter_len > 0 {
            return Some(&rest[delimiter_len..]);
        }
    }
    None
}

fn clean_plan_text(text: &str) -> String {
    let mut clean = trim_js(text).to_string();
    if clean.is_empty() || clean.contains('@') {
        return String::new();
    }
    while let Some(rest) = strip_plan_prefix(&clean) {
        clean = String::from(rest);
    }
    let mut collapsed = String::new();
    let mut pending_space = false;
    for char in clean.chars() {
        if js_whitespace(char) || char == '_' || char == '-' {
            pending_space = !collapsed.is_empty();
        } else {
            if pending_space {
                collapsed.push(' ');
                pending_space = false;
            }
            collapsed.extend(char.to_lowercase());
        }
    }
    trim_js(&collapsed).to_string()
}

fn display_plan_word(word: &str) -> String {
    let lowercase = word.to_lowercase();
    if ["ai", "api", "cbp", "gpt", "k12"].contains(&lowercase.as_str()) {
        return lowercase.to_uppercase();
    }
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    format!("{}{}", first.to_uppercase(), chars.as_str())
}

fn plan_label_from_parts(parts: &[&str]) -> String {
    let text = parts
        .iter()
        .copied()
        .find(|part| !part.is_empty())
        .unwrap_or_default();
    let raw = clean_plan_text(text);
    if raw.is_empty() || raw.contains('@') {
        return String::new();
    }
    match raw.as_str() {
        "free" => String::from("Free"),
        "plus" => String::from("Plus"),
        "pro" => String::from("Pro"),
        "max" => String::from("Max"),
        "team" | "teams" => String::from("Team"),
        "enterprise" => String::from("Enterprise"),
        "ultra" => String::from("Ultra"),
        _ => raw
            .split(js_whitespace)
            .filter(|word| !word.is_empty())
            .take(3)
            .map(display_plan_word)
            .collect::<Vec<_>>()
            .join(" "),
    }
}

#[derive(Default)]
struct OpendesignIdentity {
    account_key: Option<String>,
    account_name: Option<Value>,
}

fn normalized_opendesign_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed opendesign row must normalize")
}

fn finish_opendesign_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("opendesign"));
            }
        }
    }
    row
}

fn opendesign_row(
    status: &str,
    updated_at: &str,
    identity: &OpendesignIdentity,
    plan_label: Option<&str>,
    windows: Vec<Value>,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("opendesign"));
    if let Some(account_key) = &identity.account_key {
        input.insert(String::from("accountKey"), json!(account_key));
    }
    if let Some(account_name) = &identity.account_name {
        input.insert(String::from("accountName"), account_name.clone());
    }
    if let Some(plan_label) = plan_label {
        input.insert(String::from("planLabel"), json!(plan_label));
    }
    input.insert(String::from("source"), json!("web"));
    input.insert(String::from("status"), json!(status));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows));
    finish_opendesign_row(normalized_opendesign_row(Value::Object(input)))
}

fn opendesign_headers(cookie: &str, workspace_id: Option<&str>) -> Vec<(&'static str, String)> {
    let mut headers = vec![
        ("accept", String::from("application/json")),
        ("cookie", String::from(cookie)),
    ];
    if let Some(workspace_id) = workspace_id {
        headers.push(("x-vela-workspace-id", String::from(workspace_id)));
    }
    headers
}

async fn opendesign_get(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, String)],
    context: &ProbeContext,
    deadline: tokio::time::Instant,
) -> Result<Value, HttpFailure> {
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        return Err(HttpFailure::transport("opendesign deadline"));
    }
    let result = tokio::time::timeout(remaining, http.get_json_exactly_200(url, headers, context))
        .await
        .map_err(|_| HttpFailure::transport("opendesign deadline"))?;
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    result
}

async fn fetch_opendesign_windows(
    context: &ProbeContext,
    http: &ProbeHttp,
    api_base: &str,
    cookie: &str,
    fetch_timeout_ms: u64,
    identity: &mut OpendesignIdentity,
) -> Result<(Vec<Value>, String), HttpFailure> {
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(fetch_timeout_ms);
    let workspace_url = format!("{api_base}current");
    let workspace = opendesign_get(
        http,
        &workspace_url,
        &opendesign_headers(cookie, None),
        context,
        deadline,
    )
    .await?;
    let Some(workspace_id) = valid_workspace_id(workspace.get("workspaceId")) else {
        return Err(HttpFailure::transport("invalid workspace"));
    };
    let workspace_id = String::from(workspace_id);
    identity.account_key = Some(hash_key(&["opendesign", &workspace_id]));
    identity.account_name = workspace.get("workspaceName").cloned();

    let usage_url = format!("{api_base}{workspace_id}/billing/coding-plan-usage");
    let usage = opendesign_get(
        http,
        &usage_url,
        &opendesign_headers(cookie, Some(&workspace_id)),
        context,
        deadline,
    )
    .await?;
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    let windows = parse_opendesign_usage(&usage, &workspace_id)
        .map_err(|_| HttpFailure::transport("invalid usage"))?;
    let tier = usage
        .get("tier")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let membership = workspace
        .get("personalMembershipTier")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let plan_label = plan_label_from_parts(&[tier, membership]);
    Ok((windows, plan_label))
}

fn opendesign_error_status(error: &HttpFailure) -> &'static str {
    match error {
        HttpFailure::Status(401) => "unauthorized",
        HttpFailure::Status(429) => "sourceRateLimited",
        _ => "unavailable",
    }
}

async fn fetch_opendesign(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    api_base: String,
    fetch_timeout_ms: u64,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let identity = OpendesignIdentity::default();
    let Some(raw_cookie) = opendesign_cookie_raw(&request.config, &env) else {
        return ProbeOutcome::Rows(vec![opendesign_row(
            "notConfigured",
            &updated_at,
            &identity,
            None,
            Vec::new(),
        )]);
    };
    let cookie = normalize_opendesign_cookie_header(&raw_cookie);
    if cookie.is_empty() {
        return ProbeOutcome::Rows(vec![opendesign_row(
            "unavailable",
            &updated_at,
            &identity,
            None,
            Vec::new(),
        )]);
    }

    let mut identity = OpendesignIdentity::default();
    match fetch_opendesign_windows(
        &context,
        &http,
        &api_base,
        &cookie,
        fetch_timeout_ms,
        &mut identity,
    )
    .await
    {
        Ok((windows, plan_label)) => ProbeOutcome::Rows(vec![opendesign_row(
            "ok",
            &updated_at,
            &identity,
            Some(&plan_label),
            windows,
        )]),
        Err(error) => ProbeOutcome::Rows(vec![opendesign_row(
            opendesign_error_status(&error),
            &updated_at,
            &identity,
            None,
            Vec::new(),
        )]),
    }
}

fn zed_cookie_control(char: char) -> bool {
    char <= '\u{1f}' || char == '\u{7f}'
}

fn zed_cookie_pairs(value: Option<&Value>) -> Vec<(String, String)> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Vec::new();
    };
    let Some(cleaned) = clean_secret(Some(text)) else {
        return Vec::new();
    };
    let header = trim_js(strip_cookie_prefix(&cleaned));
    if header.is_empty() || header.chars().any(zed_cookie_control) {
        return Vec::new();
    }
    let mut pairs = Vec::new();
    for part in header.split(';') {
        let Some(separator) = part.find('=') else {
            continue;
        };
        let name = trim_js(&part[..separator]);
        let cookie_value = trim_js(&part[separator + 1..]);
        if !name.is_empty()
            && name.chars().all(cookie_name_char)
            && !cookie_value.is_empty()
            && !cookie_value.chars().any(zed_cookie_control)
        {
            pairs.push((String::from(name), String::from(cookie_value)));
        }
    }
    pairs
}

fn normalize_zed_cookie_header(value: &Value) -> String {
    let pairs = zed_cookie_pairs(Some(value));
    if !pairs
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("zed.session"))
    {
        return String::new();
    }
    pairs
        .into_iter()
        .filter(|(name, _)| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "zed.session" | "c15t" | "__cf_bm" | "cf_clearance"
            )
        })
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn zed_cookie(env: &HashMap<String, String>, explicit: Option<&Value>) -> Option<String> {
    if let Some(value) = explicit {
        let normalized = normalize_zed_cookie_header(value);
        if !normalized.is_empty() {
            return Some(normalized);
        }
    }
    for name in ["TOKEN_MONITOR_ZED_COOKIE", "ZED_COOKIE"] {
        if let Some(raw) = env.get(name) {
            let normalized = normalize_zed_cookie_header(&Value::String(raw.clone()));
            if !normalized.is_empty() {
                return Some(normalized);
            }
        }
    }
    None
}

fn zed_number_or_null(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(_)) => {
            let number = jssemantics::to_number(value?);
            (number.is_finite() && number >= 0.0).then_some(number)
        }
        Some(Value::String(text)) if !trim_js(text).is_empty() => {
            let number = jssemantics::to_number(value?);
            (number.is_finite() && number >= 0.0).then_some(number)
        }
        _ => None,
    }
}

fn zed_to_iso(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    let milliseconds = if value.is_number() {
        let milliseconds = jssemantics::to_number(value);
        if !milliseconds.is_finite() || milliseconds.abs() > 8_640_000_000_000_000.0 {
            return None;
        }
        milliseconds.trunc() as i64
    } else {
        jssemantics::parse_lenient_date_ms(&jssemantics::string_convert(value))?
    };
    Some(crate::runtime::iso_from_ms(milliseconds))
}

fn capitalize_unicode_letters_at_ascii_word_boundaries(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    for (index, char) in text.char_indices() {
        if char.is_alphabetic() && js_ascii_boundary(bytes, index) {
            output.extend(char.to_uppercase());
        } else {
            output.push(char);
        }
    }
    output
}

fn utf16_prefix(text: &str, units: usize) -> String {
    let mut count = 0;
    let mut end = 0;
    for (index, char) in text.char_indices() {
        let width = char.len_utf16();
        if count + width > units {
            break;
        }
        count += width;
        end = index + char.len_utf8();
    }
    String::from(&text[..end])
}

fn zed_format_plan_label(value: Option<&Value>) -> String {
    let converted = js_string_or_empty(value);
    let raw = trim_js(&converted);
    if raw.is_empty() {
        return String::new();
    }
    let without_prefix = if raw
        .get(..12)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("token_based_"))
    {
        &raw[12..]
    } else {
        raw
    };
    let separated: String = without_prefix
        .chars()
        .map(|char| {
            if char == '_' || char == '-' {
                ' '
            } else {
                char
            }
        })
        .collect();
    let collapsed = collapse_js_whitespace(&separated);
    let cleaned = trim_js(&collapsed);
    utf16_prefix(
        &capitalize_unicode_letters_at_ascii_word_boundaries(cleaned),
        32,
    )
}

struct ZedSubscription {
    plan_label: String,
    resets_at: Option<String>,
}

fn parse_zed_subscription(body: Option<&Value>) -> Option<ZedSubscription> {
    let subscription = body?.as_object()?.get("subscription")?.as_object()?;
    let resets_at = subscription
        .get("period")
        .and_then(Value::as_object)
        .and_then(|period| zed_to_iso(period.get("end_at")));
    Some(ZedSubscription {
        plan_label: zed_format_plan_label(subscription.get("name")),
        resets_at,
    })
}

fn parse_zed_edit_predictions_window(current_usage: &Map<String, Value>) -> Option<Value> {
    let input = current_usage.get("edit_predictions")?.as_object()?;
    if !input.contains_key("limit") {
        return None;
    }
    if input.get("limit").is_some_and(Value::is_null) {
        return Some(json!({
            "kind": "billing",
            "limitId": "zed.edit-predictions",
            "label": "Edit Predictions",
            "resetDescription": "",
            "detail": "Unlimited",
            "showMeter": false
        }));
    }
    let used = zed_number_or_null(input.get("used"))?;
    let limit = zed_number_or_null(input.get("limit"))?;
    if limit <= 0.0 {
        return None;
    }
    let remaining =
        zed_number_or_null(input.get("remaining")).unwrap_or_else(|| (limit - used).max(0.0));
    let used_percent = (used / limit * 100.0).min(100.0);
    Some(json!({
        "kind": "billing",
        "limitId": "zed.edit-predictions",
        "label": "Edit Predictions",
        "used": number_json(used),
        "limit": number_json(limit),
        "remaining": number_json(remaining),
        "usedPercent": number_json(used_percent),
        "remainingPercent": number_json(100.0 - used_percent),
        "resetDescription": "",
        "showMeter": true
    }))
}

fn parse_zed_billing_usage(
    body: &Value,
    subscription_body: Option<&Value>,
) -> Result<(String, Vec<Value>), ()> {
    let current_usage = body
        .as_object()
        .and_then(|object| object.get("current_usage"))
        .and_then(Value::as_object)
        .ok_or(())?;
    let subscription = parse_zed_subscription(subscription_body);
    let token_spend = current_usage.get("token_spend").and_then(Value::as_object);
    let spend_cents = zed_number_or_null(current_usage.get("token_spend_in_cents"))
        .or_else(|| token_spend.and_then(|spend| zed_number_or_null(spend.get("spend_in_cents"))));
    let limit_cents = token_spend.and_then(|spend| zed_number_or_null(spend.get("limit_in_cents")));
    let mut windows = Vec::new();
    if let (Some(spend_cents), Some(limit_cents)) = (spend_cents, limit_cents)
        && limit_cents > 0.0
    {
        let used = spend_cents / 100.0;
        let limit = limit_cents / 100.0;
        let used_percent = (spend_cents / limit_cents * 100.0).min(100.0);
        let mut window = Map::new();
        window.insert(String::from("kind"), json!("billing"));
        window.insert(String::from("limitId"), json!("zed.token-spend"));
        window.insert(String::from("label"), json!("Token Spend"));
        window.insert(String::from("used"), number_json(used));
        window.insert(String::from("limit"), number_json(limit));
        window.insert(
            String::from("remaining"),
            number_json((limit - used).max(0.0)),
        );
        window.insert(String::from("usedPercent"), number_json(used_percent));
        window.insert(
            String::from("remainingPercent"),
            number_json(100.0 - used_percent),
        );
        window.insert(
            String::from("resetsAt"),
            subscription
                .as_ref()
                .and_then(|subscription| subscription.resets_at.clone())
                .map_or(Value::Null, Value::String),
        );
        window.insert(String::from("currency"), json!("USD"));
        window.insert(String::from("showMeter"), json!(true));
        windows.push(Value::Object(window));
    }
    if let Some(window) = parse_zed_edit_predictions_window(current_usage) {
        windows.push(window);
    }
    if windows.is_empty() {
        return Err(());
    }
    let plan_label = subscription
        .as_ref()
        .map(|subscription| subscription.plan_label.clone())
        .filter(|label| jssemantics::truthy(&Value::String(label.clone())))
        .unwrap_or_else(|| zed_format_plan_label(body.get("plan")));
    Ok((plan_label, windows))
}

fn zed_headers(cookie: &str) -> Vec<(&'static str, String)> {
    vec![
        ("cookie", String::from(cookie)),
        ("accept", String::from("application/json")),
        ("accept-language", String::from("en-US,en;q=0.9")),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
    ]
}

fn clone_probe_context(context: &ProbeContext) -> ProbeContext {
    ProbeContext {
        report_retry_after: context.report_retry_after.clone(),
        cancel: context.cancel.clone(),
    }
}

async fn zed_get_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, String)],
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, HttpFailure> {
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms);
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        return Err(HttpFailure::transport("zed deadline"));
    }
    let result = tokio::time::timeout(remaining, http.get_json(url, headers, context))
        .await
        .map_err(|_| HttpFailure::transport("zed deadline"))?;
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    result
}

async fn zed_get_json_owned(
    http: ProbeHttp,
    url: String,
    headers: Vec<(&'static str, String)>,
    context: ProbeContext,
    timeout_ms: u64,
) -> Result<Value, HttpFailure> {
    zed_get_json(&http, &url, &headers, &context, timeout_ms).await
}

fn normalized_zed_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed zed row must normalize")
}

fn finish_zed_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("zed"));
            }
        }
    }
    row
}

fn zed_error_row(status: &str, updated_at: &str) -> Value {
    finish_zed_row(normalized_zed_row(json!({
        "provider": "zed",
        "source": "web",
        "status": status,
        "updatedAt": updated_at,
        "windows": []
    })))
}

fn zed_error_status(error: &HttpFailure) -> &'static str {
    error.provider_status().unwrap_or("unavailable")
}

struct ZedProbeConfig {
    usage_url: String,
    subscription_url: String,
    usage_timeout_ms: u64,
    subscription_timeout_ms: u64,
}

async fn fetch_zed(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    config: ZedProbeConfig,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let Some(cookie) = zed_cookie(&env, request.config.get("zedCookie")) else {
        return ProbeOutcome::Rows(vec![zed_error_row("notConfigured", &updated_at)]);
    };

    let headers = zed_headers(&cookie);
    let subscription_task = tokio::spawn(zed_get_json_owned(
        http.clone(),
        config.subscription_url,
        headers.clone(),
        clone_probe_context(&context),
        config.subscription_timeout_ms,
    ));
    let usage_result = zed_get_json_owned(
        http,
        config.usage_url,
        headers,
        clone_probe_context(&context),
        config.usage_timeout_ms,
    )
    .await;
    let usage_body = match usage_result {
        Ok(body) => body,
        // Promise.all rejects as soon as the usage read rejects. The already
        // started subscription read is not awaited on that path in JS either.
        Err(error) => {
            drop(subscription_task);
            return ProbeOutcome::Rows(vec![zed_error_row(zed_error_status(&error), &updated_at)]);
        }
    };
    let subscription_body = match subscription_task.await {
        Ok(Ok(body)) => Some(body),
        _ => None,
    };
    if context.cancel.is_cancelled() {
        return ProbeOutcome::Rows(vec![zed_error_row("unavailable", &updated_at)]);
    }
    match parse_zed_billing_usage(&usage_body, subscription_body.as_ref()) {
        Ok((plan_label, windows)) => {
            let seed = zed_cookie_pairs(Some(&Value::String(cookie.clone())))
                .into_iter()
                .find(|(name, _)| name == "zed.session")
                .map(|(_, value)| value)
                .unwrap_or(cookie);
            let mut input = Map::new();
            input.insert(String::from("provider"), json!("zed"));
            input.insert(String::from("accountKey"), json!(hash_key(&["zed", &seed])));
            input.insert(String::from("planLabel"), json!(plan_label));
            input.insert(String::from("source"), json!("web"));
            input.insert(String::from("status"), json!("ok"));
            input.insert(String::from("updatedAt"), json!(updated_at));
            input.insert(String::from("windows"), Value::Array(windows));
            ProbeOutcome::Rows(vec![finish_zed_row(normalized_zed_row(Value::Object(
                input,
            )))])
        }
        Err(()) => ProbeOutcome::Rows(vec![zed_error_row("unavailable", &updated_at)]),
    }
}

// ---------- Notion ----------

struct NotionProbeConfig {
    spaces_url: String,
    allowance_url: String,
    fetch_timeout_ms: u64,
}

#[derive(Clone)]
struct NotionIdentity {
    account_key: String,
    plan_label: String,
}

#[derive(Debug)]
enum NotionFailure {
    Http(u16, bool),
    Transport,
}

fn canonical_uuid_text(value: &str) -> String {
    if value
        .chars()
        .any(|char| char <= '\u{1f}' || char == '\u{7f}')
    {
        return String::new();
    }
    let raw = trim_js(value).to_lowercase();
    let hex = |text: &str| text.bytes().all(|byte| byte.is_ascii_hexdigit());
    if raw.len() == 36
        && raw.as_bytes()[8] == b'-'
        && raw.as_bytes()[13] == b'-'
        && raw.as_bytes()[18] == b'-'
        && raw.as_bytes()[23] == b'-'
        && raw.bytes().filter(|byte| *byte != b'-').count() == 32
        && hex(&raw.replace('-', ""))
    {
        return raw;
    }
    if raw.len() == 32 && hex(&raw) {
        return format!(
            "{}-{}-{}-{}-{}",
            &raw[..8],
            &raw[8..12],
            &raw[12..16],
            &raw[16..20],
            &raw[20..]
        );
    }
    String::new()
}

fn canonical_uuid_value(value: &Value) -> String {
    value.as_str().map(canonical_uuid_text).unwrap_or_default()
}

fn notion_cookie_prefix_len(text: &str) -> Option<usize> {
    if !text.get(..6)?.eq_ignore_ascii_case("cookie") {
        return None;
    }
    let mut index = 6;
    while let Some(char) = text[index..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    if !text[index..].starts_with(':') {
        return None;
    }
    Some(index + 1)
}

fn notion_starts_like_curl(text: &str) -> bool {
    if !text
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("curl"))
    {
        return false;
    }
    text[4..].chars().next().is_none_or(js_whitespace)
}

fn notion_cookie_value(value: &str) -> bool {
    !value.is_empty() && value.chars().all(cookie_value_char)
}

fn normalize_notion_cookie_header(value: &Value) -> String {
    let Some(text) = value.as_str() else {
        return String::new();
    };
    if text
        .chars()
        .any(|char| char <= '\u{1f}' || char == '\u{7f}')
    {
        return String::new();
    }
    let trimmed = trim_js(text);
    if trimmed.is_empty() || notion_starts_like_curl(trimmed) {
        return String::new();
    }
    let prefix_len = notion_cookie_prefix_len(trimmed);
    let raw = prefix_len
        .map(|index| trim_js(&trimmed[index..]))
        .unwrap_or(trimmed);
    if raw.is_empty() {
        return String::new();
    }
    if prefix_len.is_none() && !raw.contains(';') && !raw.starts_with("token_v2=") {
        let has_cookie_assignment = raw
            .find('=')
            .is_some_and(|index| raw[index + 1..].chars().any(|char| char != '='));
        if !has_cookie_assignment {
            return if notion_cookie_value(raw) {
                format!("token_v2={raw}")
            } else {
                String::new()
            };
        }
    }
    let mut token = "";
    for part in raw.split(';') {
        let pair = trim_js(part);
        let Some(separator) = pair.find('=').filter(|separator| *separator > 0) else {
            return String::new();
        };
        let name = &pair[..separator];
        let cookie_value = &pair[separator + 1..];
        if !name.chars().all(cookie_name_char) || !notion_cookie_value(cookie_value) {
            return String::new();
        }
        if name == "token_v2" {
            if !token.is_empty() {
                return String::new();
            }
            token = cookie_value;
        }
    }
    if token.is_empty() {
        String::new()
    } else {
        format!("token_v2={token}")
    }
}

fn notion_configured_value(
    config: &Value,
    env: &HashMap<String, String>,
    key: &str,
    env_names: &[&str],
) -> Value {
    if let Some(explicit) = config.get(key)
        && !explicit.is_null()
        && explicit.as_str() != Some("")
    {
        return explicit.clone();
    }
    for name in env_names {
        if let Some(value) = env.get(*name)
            && !value.is_empty()
        {
            return Value::String(value.clone());
        }
    }
    Value::Null
}

fn notion_cookie(config: &Value, env: &HashMap<String, String>) -> (Value, String) {
    let raw = notion_configured_value(
        config,
        env,
        "notionCookie",
        &["TOKEN_MONITOR_NOTION_COOKIE", "NOTION_COOKIE"],
    );
    let normalized = normalize_notion_cookie_header(&raw);
    (raw, normalized)
}

fn notion_workspace_id(config: &Value, env: &HashMap<String, String>) -> String {
    canonical_uuid_value(&notion_configured_value(
        config,
        env,
        "notionWorkspaceId",
        &["TOKEN_MONITOR_NOTION_WORKSPACE_ID", "NOTION_WORKSPACE_ID"],
    ))
}

fn notion_record_value(mut value: &Value) -> Option<&Value> {
    for _ in 0..2 {
        if !value.is_object() || !value.as_object()?.contains_key("value") {
            break;
        }
        value = value.get("value")?;
    }
    value.is_object().then_some(value)
}

fn parse_notion_spaces(body: &Value, workspace_id: &str) -> Result<NotionIdentity, ()> {
    let workspace_id = canonical_uuid_text(workspace_id);
    let object = body
        .as_object()
        .filter(|_| !workspace_id.is_empty())
        .ok_or(())?;
    if object.len() != 1 {
        return Err(());
    }
    let (user_key, container) = object.iter().next().ok_or(())?;
    let user_id = canonical_uuid_text(user_key);
    let container = container
        .as_object()
        .filter(|_| !user_id.is_empty())
        .ok_or(())?;
    let users = container
        .get("notion_user")
        .and_then(Value::as_object)
        .ok_or(())?;
    let spaces = container
        .get("space")
        .and_then(Value::as_object)
        .ok_or(())?;
    let matching_users: Vec<_> = users
        .iter()
        .filter(|(key, _)| canonical_uuid_text(key) == user_id)
        .collect();
    if matching_users.len() != 1 {
        return Err(());
    }
    let user = notion_record_value(matching_users[0].1).ok_or(())?;
    if canonical_uuid_value(user.get("id").unwrap_or(&Value::Null)) != user_id {
        return Err(());
    }
    let matching_spaces: Vec<_> = spaces
        .iter()
        .filter(|(key, _)| canonical_uuid_text(key) == workspace_id)
        .collect();
    if matching_spaces.len() != 1 {
        return Err(());
    }
    let workspace = notion_record_value(matching_spaces[0].1).ok_or(())?;
    if canonical_uuid_value(workspace.get("id").unwrap_or(&Value::Null)) != workspace_id {
        return Err(());
    }
    let tier = workspace
        .get("subscription_tier")
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .unwrap_or_default();
    Ok(NotionIdentity {
        account_key: hash_key(&["notion", &format!("{user_id}{workspace_id}")]),
        plan_label: match tier.as_str() {
            "business" => String::from("Business"),
            "enterprise" => String::from("Enterprise"),
            _ => String::new(),
        },
    })
}

fn notion_reset_iso(milliseconds: f64) -> Result<String, ()> {
    if !milliseconds.is_finite() || milliseconds.abs() > 8_640_000_000_000_000.0 {
        return Err(());
    }
    let milliseconds = milliseconds as i64;
    let days = milliseconds.div_euclid(86_400_000);
    let time = milliseconds.rem_euclid(86_400_000);
    let hour = time / 3_600_000;
    let minute = time % 3_600_000 / 60_000;
    let second = time % 60_000 / 1_000;
    let millisecond = time % 1_000;

    // Howard Hinnant's civil-from-days conversion. ECMAScript Dates use the
    // proleptic Gregorian calendar over the full +/-100,000,000 day range;
    // jiff's smaller timestamp range would silently reject valid edge years.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    let year_text = if (0..=9_999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{}{:06}", if year < 0 { '-' } else { '+' }, year.abs())
    };
    Ok(format!(
        "{year_text}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millisecond:03}Z"
    ))
}

struct NotionQuotaAmounts {
    used: f64,
    limit: f64,
    used_percent: f64,
    remaining: f64,
}

fn parse_notion_quota_amounts(raw: &Value) -> Option<NotionQuotaAmounts> {
    let object = raw.as_object()?;
    let used = object.get("used")?.as_f64()?;
    let limit = object.get("limit")?.as_f64()?;
    if !used.is_finite() || used < 0.0 || !limit.is_finite() || limit <= 0.0 {
        return None;
    }
    let used_percent = used / limit * 100.0;
    if !used_percent.is_finite() {
        return None;
    }
    Some(NotionQuotaAmounts {
        used,
        limit,
        used_percent,
        remaining: (limit - used).max(0.0),
    })
}

fn notion_optional_reset(
    object: &serde_json::Map<String, Value>,
    key: &str,
    minimum: f64,
) -> Result<Option<f64>, ()> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    let Some(number) = value.as_f64().filter(|number| number.is_finite()) else {
        return Err(());
    };
    if number < minimum {
        return Err(());
    }
    Ok(Some(number))
}

fn notion_amount_window(
    kind: &str,
    label: &str,
    amounts: NotionQuotaAmounts,
) -> Map<String, Value> {
    let mut window = Map::new();
    window.insert(String::from("kind"), json!(kind));
    window.insert(String::from("label"), json!(label));
    window.insert(String::from("used"), number_json(amounts.used));
    window.insert(String::from("limit"), number_json(amounts.limit));
    window.insert(
        String::from("usedPercent"),
        number_json(amounts.used_percent),
    );
    window.insert(String::from("remaining"), number_json(amounts.remaining));
    window.insert(String::from("showMeter"), json!(true));
    window
}

fn parse_notion_allowance_window(
    raw: Option<&Value>,
    rolling: bool,
    resets: Option<f64>,
    now_ms: f64,
) -> Result<Option<Value>, ()> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let object = raw.as_object().ok_or(())?;
    let amounts = parse_notion_quota_amounts(raw).ok_or(())?;
    if object.get("creditType") != Some(&json!("basic_ai_credits"))
        || object.get("scope") != Some(&json!("per_user"))
        || (rolling && object.get("window") != Some(&json!("6h")))
        || (!rolling && object.get("cadence") != Some(&json!("billing_period")))
    {
        return Err(());
    }
    let end = notion_optional_reset(object, "periodEndMs", f64::from_bits(1))?;
    let mut window = notion_amount_window(
        if rolling { "session" } else { "billing" },
        if rolling { "Rolling" } else { "Monthly" },
        amounts,
    );
    if rolling {
        if object.contains_key("cadence") || end.is_some() {
            return Err(());
        }
        window.insert(String::from("windowMinutes"), number_json(360.0));
        if let Some(resets) = resets {
            window.insert(
                String::from("resetsAt"),
                json!(notion_reset_iso(now_ms + resets * 1000.0)?),
            );
        }
    } else {
        if object.contains_key("window") {
            return Err(());
        }
        window.insert(String::from("resetDescription"), json!("Monthly"));
        if let Some(end) = end {
            window.insert(String::from("resetsAt"), json!(notion_reset_iso(end)?));
        }
    }
    Ok(Some(Value::Object(window)))
}

fn parse_notion_personal_allowance(
    allowances: &[Value],
    bucket_id: &str,
    label: &str,
) -> Option<Value> {
    let matching: Vec<_> = allowances
        .iter()
        .filter(|entry| {
            entry.is_object()
                && entry.get("bucketId") == Some(&json!(bucket_id))
                && entry.get("cadence") == Some(&json!("billing_period"))
        })
        .collect();
    if matching.len() != 1 || matching[0].get("state") != Some(&json!("resolved")) {
        return None;
    }
    let entry = matching[0];
    let amounts = parse_notion_quota_amounts(entry.get("credits")?)?;
    let mut window = notion_amount_window("billing", label, amounts);
    window.insert(String::from("resetDescription"), json!("Monthly"));
    if let Some(end) = entry.get("periodEndMs") {
        let end = end
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0)?;
        window.insert(String::from("resetsAt"), json!(notion_reset_iso(end).ok()?));
    }
    Some(Value::Object(window))
}

fn parse_notion_allowance(body: &Value, now_ms: f64) -> Result<Vec<Value>, ()> {
    let object = body.as_object().ok_or(())?;
    let status = object.get("status").and_then(Value::as_str).ok_or(())?;
    if !["within_limit", "not_applicable"].contains(&status) {
        return Err(());
    }
    if object.contains_key("enforcement")
        && !object.get("enforcement").is_some_and(Value::is_string)
    {
        return Err(());
    }
    if let Some(allowances) = object.get("allowances").and_then(Value::as_array) {
        let windows: Vec<Value> = [
            parse_notion_personal_allowance(allowances, "auto", "Standard"),
            parse_notion_personal_allowance(allowances, "flex", "Select"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !windows.is_empty() {
            return Ok(windows);
        }
    }
    if status == "not_applicable" {
        return Err(());
    }
    let resets = notion_optional_reset(object, "resetsInSeconds", 0.0)?;
    if let Some(resets) = resets {
        notion_reset_iso(now_ms + resets * 1000.0)?;
    }
    let windows: Vec<Value> = [
        parse_notion_allowance_window(object.get("window"), true, resets, now_ms)?,
        parse_notion_allowance_window(object.get("billingPeriodWindow"), false, None, now_ms)?,
    ]
    .into_iter()
    .flatten()
    .collect();
    if windows.is_empty() {
        return Err(());
    }
    Ok(windows)
}

fn notion_headers(cookie: &str) -> [(&'static str, String); 3] {
    [
        ("cookie", String::from(cookie)),
        ("accept", String::from("application/json")),
        ("content-type", String::from("application/json")),
    ]
}

async fn notion_post_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, String)],
    body: String,
    context: &ProbeContext,
    deadline: tokio::time::Instant,
) -> Result<Value, NotionFailure> {
    if context.cancel.is_cancelled() {
        return Err(NotionFailure::Transport);
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        return Err(NotionFailure::Transport);
    }
    let result = tokio::time::timeout(remaining, async {
        let response = http
            .send_post_json(url, headers, body, context)
            .await
            .map_err(|_| NotionFailure::Transport)?;
        let status = response.status().as_u16();
        if status != 200 {
            let challenge = status == 403
                && response
                    .headers()
                    .get("cf-mitigated")
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| value.eq_ignore_ascii_case("challenge"));
            return Err(NotionFailure::Http(status, challenge));
        }
        ProbeHttp::read_json(response, context)
            .await
            .map_err(|_| NotionFailure::Transport)
    })
    .await
    .map_err(|_| NotionFailure::Transport)?;
    if context.cancel.is_cancelled() {
        return Err(NotionFailure::Transport);
    }
    result
}

fn notion_failure_status(error: &NotionFailure) -> &'static str {
    match error {
        NotionFailure::Http(401, _) => "unauthorized",
        NotionFailure::Http(403, false) => "unauthorized",
        NotionFailure::Http(429, _) => "sourceRateLimited",
        _ => "unavailable",
    }
}

fn normalized_notion_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed notion row must normalize")
}

fn finish_notion_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("notion"));
            }
        }
    }
    row
}

fn notion_row(
    status: &str,
    updated_at: &str,
    identity: Option<&NotionIdentity>,
    windows: Vec<Value>,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("notion"));
    if let Some(identity) = identity {
        input.insert(String::from("accountKey"), json!(identity.account_key));
        input.insert(String::from("planLabel"), json!(identity.plan_label));
    }
    input.insert(String::from("source"), json!("web"));
    input.insert(String::from("status"), json!(status));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows));
    finish_notion_row(normalized_notion_row(Value::Object(input)))
}

async fn fetch_notion(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    config: NotionProbeConfig,
) -> ProbeOutcome {
    let now_ms = wall_now_ms();
    let updated_at = crate::runtime::iso_from_ms(now_ms as i64);
    let (raw_cookie, cookie) = notion_cookie(&request.config, &env);
    if !jssemantics::truthy(&raw_cookie) {
        return ProbeOutcome::Rows(vec![notion_row(
            "notConfigured",
            &updated_at,
            None,
            Vec::new(),
        )]);
    }
    let workspace_id = notion_workspace_id(&request.config, &env);
    if cookie.is_empty() || workspace_id.is_empty() {
        return ProbeOutcome::Rows(vec![notion_row(
            "unavailable",
            &updated_at,
            None,
            Vec::new(),
        )]);
    }

    let headers = notion_headers(&cookie);
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(config.fetch_timeout_ms);
    let spaces_body = match notion_post_json(
        &http,
        &config.spaces_url,
        &headers,
        String::from("{}"),
        &context,
        deadline,
    )
    .await
    {
        Ok(body) => body,
        Err(error) => {
            return ProbeOutcome::Rows(vec![notion_row(
                notion_failure_status(&error),
                &updated_at,
                None,
                Vec::new(),
            )]);
        }
    };
    let identity = match parse_notion_spaces(&spaces_body, &workspace_id) {
        Ok(identity) => identity,
        Err(()) => {
            return ProbeOutcome::Rows(vec![notion_row(
                "unavailable",
                &updated_at,
                None,
                Vec::new(),
            )]);
        }
    };
    if context.cancel.is_cancelled() {
        return ProbeOutcome::Rows(vec![notion_row(
            "unavailable",
            &updated_at,
            Some(&identity),
            Vec::new(),
        )]);
    }
    let allowance_body = match notion_post_json(
        &http,
        &config.allowance_url,
        &headers,
        json!({ "spaceId": workspace_id }).to_string(),
        &context,
        deadline,
    )
    .await
    {
        Ok(body) => body,
        Err(error) => {
            return ProbeOutcome::Rows(vec![notion_row(
                notion_failure_status(&error),
                &updated_at,
                Some(&identity),
                Vec::new(),
            )]);
        }
    };
    if context.cancel.is_cancelled() {
        return ProbeOutcome::Rows(vec![notion_row(
            "unavailable",
            &updated_at,
            Some(&identity),
            Vec::new(),
        )]);
    }
    match parse_notion_allowance(&allowance_body, now_ms) {
        Ok(windows) => ProbeOutcome::Rows(vec![notion_row(
            "ok",
            &updated_at,
            Some(&identity),
            windows,
        )]),
        Err(()) => ProbeOutcome::Rows(vec![notion_row(
            "unavailable",
            &updated_at,
            Some(&identity),
            Vec::new(),
        )]),
    }
}

fn trae_clean_secret_str(text: &str) -> String {
    let mut raw = trim_js(text).to_string();
    if !raw.is_empty() {
        let bytes = raw.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'\'' || first == b'"') && first == last {
            raw = if raw.len() == 1 {
                String::new()
            } else {
                trim_js(&raw[1..raw.len() - 1]).to_string()
            };
        }
    }
    if raw.contains(['\r', '\n']) {
        String::new()
    } else {
        raw
    }
}

fn trae_clean_secret(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(trae_clean_secret_str)
        .unwrap_or_default()
}

fn trae_first_setting(
    config: &Value,
    env: &HashMap<String, String>,
    setting_name: &str,
    env_names: &[&str],
) -> String {
    let explicit = trae_clean_secret(config.get(setting_name));
    if !explicit.is_empty() {
        return explicit;
    }
    for name in env_names {
        let value = env
            .get(*name)
            .map(|value| trae_clean_secret_str(value))
            .unwrap_or_default();
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

fn ascii_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

fn consume_js_whitespace(text: &str) -> &str {
    let mut index = 0;
    while let Some(char) = text[index..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    &text[index..]
}

fn strip_authorization_prefix(text: &str) -> &str {
    let Some(after_auth) = ascii_prefix(text, "authorization") else {
        return text;
    };
    let after_space = consume_js_whitespace(after_auth);
    let Some(after_colon) = after_space.strip_prefix(':') else {
        return text;
    };
    consume_js_whitespace(after_colon)
}

fn strip_cloud_ide_jwt_prefix(text: &str) -> &str {
    let Some(after_scheme) = ascii_prefix(text, "cloud-ide-jwt") else {
        return text;
    };
    let after_space = consume_js_whitespace(after_scheme);
    if after_space.len() == after_scheme.len() {
        text
    } else {
        after_space
    }
}

fn trae_access_token(env: &HashMap<String, String>, config: &Value) -> String {
    let selected = trae_first_setting(
        config,
        env,
        "traeAccessToken",
        &["TOKEN_MONITOR_TRAE_ACCESS_TOKEN", "TRAE_ACCESS_TOKEN"],
    );
    trim_js(strip_cloud_ide_jwt_prefix(strip_authorization_prefix(
        &selected,
    )))
    .to_string()
}

fn trae_device_id(env: &HashMap<String, String>, config: &Value) -> String {
    trae_first_setting(
        config,
        env,
        "traeDeviceId",
        &["TOKEN_MONITOR_TRAE_DEVICE_ID", "TRAE_DEVICE_ID"],
    )
}

fn trae_cookie(env: &HashMap<String, String>, config: &Value) -> String {
    let selected = trae_first_setting(
        config,
        env,
        "traeCookie",
        &["TOKEN_MONITOR_TRAE_COOKIE", "TRAE_COOKIE"],
    );
    trim_js(strip_cookie_prefix(&selected)).to_string()
}

fn trae_number_or_null(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(_)) => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        Some(Value::String(text)) if !trim_js(text).is_empty() => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        _ => None,
    }
}

fn nullish_coalesce<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    match first {
        Some(value) if !value.is_null() => Some(value),
        _ => second.filter(|value| !value.is_null()),
    }
}

fn nested<'a>(value: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    let mut current = value?;
    for key in keys {
        current = current.as_object()?.get(*key)?;
    }
    Some(current)
}

fn parse_trae_ent_usage(body: &Value) -> Result<(usize, Value), ()> {
    let packs = match body
        .get("user_entitlement_pack_list")
        .and_then(Value::as_array)
    {
        Some(packs) => packs,
        None => match body
            .get("userEntitlementPackList")
            .and_then(Value::as_array)
        {
            Some(packs) => packs,
            None => return Err(()),
        },
    };
    let mut limit = 0.0;
    let mut used = 0.0;
    let mut active_pack_count = 0usize;
    for pack in packs {
        let quota = nullish_coalesce(
            nested(pack.get("entitlement_base_info"), &["quota"]),
            nested(pack.get("entitlementBaseInfo"), &["quota"]),
        );
        let raw_limit = nullish_coalesce(
            nested(
                pack.get("entitlement_base_info"),
                &["quota", "credits_limit"],
            ),
            nested(pack.get("entitlementBaseInfo"), &["quota", "creditsLimit"]),
        );
        let raw_used = nullish_coalesce(
            nested(pack.get("usage"), &["credits_amount"]),
            nested(pack.get("usage"), &["creditsAmount"]),
        );
        let pack_limit = trae_number_or_null(raw_limit);
        let pack_used = trae_number_or_null(raw_used);
        let Some(pack_limit) = pack_limit else {
            if quota.is_some_and(jssemantics::truthy) && pack_used.is_none() {
                continue;
            }
            return Err(());
        };
        let consumed = pack_used.unwrap_or(0.0);
        if pack_limit == 0.0 && consumed == 0.0 {
            continue;
        }
        active_pack_count += 1;
        if pack_limit <= 0.0 || consumed < 0.0 {
            return Err(());
        }
        limit += pack_limit;
        used += consumed;
    }
    if active_pack_count == 0 {
        return Err(());
    }
    let remaining = (limit - used).max(0.0);
    let used_percent = (used / limit * 100.0).min(100.0);
    Ok((
        active_pack_count,
        json!({
            "kind": "billing",
            "label": "Credits",
            "metric": "credits",
            "currency": "CREDITS",
            "used": number_json(used),
            "limit": number_json(limit),
            "remaining": number_json(remaining),
            "usedPercent": number_json(used_percent),
            "remainingPercent": number_json(100.0 - used_percent),
            "resetsAt": Value::Null,
            "showMeter": true
        }),
    ))
}

fn strict_json_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

fn parse_trae_web_summary(body: &Value) -> Result<Value, ()> {
    if body.get("is_credits_billing") != Some(&Value::Bool(true)) {
        return Err(());
    }
    let summary = body
        .get("usage_summary")
        .and_then(Value::as_object)
        .ok_or(())?;
    let limit = strict_json_number(summary.get("total_amount")).ok_or(())?;
    let used = strict_json_number(summary.get("consumed_amount")).ok_or(())?;
    if limit < 0.0 || used < 0.0 {
        return Err(());
    }
    let used_percent = (limit > 0.0).then(|| (used / limit * 100.0).min(100.0));
    Ok(json!({
        "kind": "billing",
        "label": "Credits",
        "metric": "credits",
        "currency": "CREDITS",
        "used": number_json(used),
        "limit": number_json(limit),
        "remaining": number_json((limit - used).max(0.0)),
        "usedPercent": optional_number_json(used_percent),
        "remainingPercent": optional_number_json(used_percent.map(|percent| 100.0 - percent)),
        "resetsAt": Value::Null,
        "showMeter": limit > 0.0
    }))
}

fn trae_error_status(error: &HttpFailure) -> &'static str {
    match error {
        HttpFailure::Status(401) | HttpFailure::Status(403) => "unauthorized",
        HttpFailure::Status(429) => "sourceRateLimited",
        _ => "unavailable",
    }
}

async fn trae_post_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, String)],
    body: String,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, HttpFailure> {
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    let request = async {
        let response = http.send_post_json(url, headers, body, context).await?;
        if !response.status().is_success() {
            return Err(HttpFailure::Status(response.status().as_u16()));
        }
        ProbeHttp::read_json(response, context).await
    };
    let result = tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), request)
        .await
        .map_err(|_| HttpFailure::transport("trae deadline"))?;
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    result
}

fn trae_web_headers(cookie: &str, token: Option<&str>) -> Vec<(&'static str, String)> {
    let mut headers = vec![
        ("accept", String::from("application/json")),
        ("content-type", String::from("application/json")),
        ("cookie", String::from(cookie)),
        ("origin", String::from("https://www.trae.cn")),
        ("referer", String::from("https://www.trae.cn/")),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
    ];
    if let Some(token) = token {
        headers.push(("authorization", format!("Cloud-IDE-JWT {token}")));
    }
    headers
}

fn trae_body_level_unauthorized(body: &Value) -> bool {
    body.get("code").and_then(Value::as_f64) == Some(1001.0)
}

async fn fetch_trae_web_window(
    http: &ProbeHttp,
    api_origin: &str,
    cookie: &str,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, HttpFailure> {
    let token_url = format!("{api_origin}/cloudide/api/v3/common/GetUserToken");
    let token_body = trae_post_json(
        http,
        &token_url,
        &trae_web_headers(cookie, None),
        String::from("{}"),
        context,
        timeout_ms,
    )
    .await?;
    if trae_body_level_unauthorized(&token_body) {
        return Err(HttpFailure::Status(401));
    }
    let token = trae_clean_secret(
        token_body
            .get("Result")
            .and_then(|result| result.get("Token")),
    );
    if token.is_empty() {
        return Err(HttpFailure::transport("missing exchanged token"));
    }
    let usage_url = format!("{api_origin}/trae/api/v2/pay/user_current_entitlement_list");
    let usage_body = trae_post_json(
        http,
        &usage_url,
        &trae_web_headers(cookie, Some(&token)),
        String::from(r#"{"require_usage":true,"full_data":true}"#),
        context,
        timeout_ms,
    )
    .await?;
    if trae_body_level_unauthorized(&usage_body) {
        return Err(HttpFailure::Status(401));
    }
    parse_trae_web_summary(&usage_body).map_err(|_| HttpFailure::transport("invalid web summary"))
}

fn trae_ide_headers(access_token: &str, device_id: &str) -> Vec<(&'static str, String)> {
    let mut headers = vec![
        ("accept", String::from("application/json")),
        ("content-type", String::from("application/json")),
        ("authorization", format!("Cloud-IDE-JWT {access_token}")),
        ("x-user-region", String::from("CN")),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
    ];
    if !device_id.is_empty() {
        headers.push(("x-device-id", String::from(device_id)));
    }
    headers
}

fn normalized_trae_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed trae row must normalize")
}

fn finish_trae_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("trae"));
            }
        }
    }
    row
}

fn trae_row(
    status: &str,
    updated_at: &str,
    source: &str,
    source_detail: Option<&str>,
    account_key: Option<&str>,
    window: Option<Value>,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("trae"));
    if let Some(account_key) = account_key {
        input.insert(String::from("accountKey"), json!(account_key));
    }
    if let Some(source_detail) = source_detail {
        input.insert(String::from("sourceDetail"), json!(source_detail));
    }
    input.insert(String::from("source"), json!(source));
    input.insert(String::from("status"), json!(status));
    input.insert(String::from("updatedAt"), json!(updated_at));
    let windows = window.map(|window| vec![window]).unwrap_or_default();
    input.insert(String::from("windows"), Value::Array(windows));
    if status == "ok"
        && let Some(window) = input
            .get("windows")
            .and_then(Value::as_array)
            .and_then(|windows| windows.first())
    {
        input.insert(
            String::from("balance"),
            json!({
                "amount": window.get("remaining").cloned().unwrap_or(Value::Null),
                "currency": "CREDITS"
            }),
        );
    }
    input.insert(String::from("region"), json!("cn"));
    finish_trae_row(normalized_trae_row(Value::Object(input)))
}

struct TraeProbeConfig {
    api_origin: String,
    fetch_timeout_ms: u64,
}

async fn fetch_trae(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    config: TraeProbeConfig,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let access_token = trae_access_token(&env, &request.config);
    let cookie = trae_cookie(&env, &request.config);
    if access_token.is_empty() && cookie.is_empty() {
        return ProbeOutcome::Rows(vec![trae_row(
            "notConfigured",
            &updated_at,
            "api",
            None,
            None,
            None,
        )]);
    }
    let using_cookie = !cookie.is_empty();
    let credential = if using_cookie { &cookie } else { &access_token };
    let account_key = hash_key(&["trae", credential]);
    let result = if using_cookie {
        fetch_trae_web_window(
            &http,
            &config.api_origin,
            &cookie,
            &context,
            config.fetch_timeout_ms,
        )
        .await
    } else {
        let device_id = trae_device_id(&env, &request.config);
        let url = format!("{}{}", config.api_origin, TRAE_ENT_USAGE_PATH);
        trae_post_json(
            &http,
            &url,
            &trae_ide_headers(&access_token, &device_id),
            String::from("{}"),
            &context,
            config.fetch_timeout_ms,
        )
        .await
        .and_then(|body| {
            parse_trae_ent_usage(&body)
                .map(|(_, window)| window)
                .map_err(|_| HttpFailure::transport("invalid entitlement packs"))
        })
    };
    let (source, source_detail) = if using_cookie {
        ("web", "managed")
    } else {
        ("api", "ide")
    };
    match result {
        Ok(window) => ProbeOutcome::Rows(vec![trae_row(
            "ok",
            &updated_at,
            source,
            Some(source_detail),
            Some(&account_key),
            Some(window),
        )]),
        Err(error) => ProbeOutcome::Rows(vec![trae_row(
            trae_error_status(&error),
            &updated_at,
            source,
            Some(source_detail),
            None,
            None,
        )]),
    }
}

// ----- Command Code -----

fn commandcode_session_cookie_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "__secure-commandcode_prod_.session_token"
            | "__host-commandcode_prod_.session_token"
            | "commandcode_prod_.session_token"
    )
}

fn commandcode_forwarded_cookie_name(name: &str) -> bool {
    commandcode_session_cookie_name(name)
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "__secure-commandcode_prod_.session_data"
                | "__host-commandcode_prod_.session_data"
                | "commandcode_prod_.session_data"
        )
}

fn commandcode_control_character(text: &str) -> bool {
    text.chars()
        .any(|char| (char as u32) < 0x20 || char as u32 == 0x7f)
}

fn commandcode_clean_secret(value: Option<&Value>) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let mut raw = trim_js(text).to_string();
    if !raw.is_empty() {
        let bytes = raw.as_bytes();
        let first = bytes[0];
        if (first == b'\'' || first == b'"') && first == bytes[bytes.len() - 1] {
            raw = if raw.len() == 1 {
                String::new()
            } else {
                trim_js(&raw[1..raw.len() - 1]).to_string()
            };
        }
    }
    raw
}

fn strip_commandcode_cookie_prefix(text: &str) -> &str {
    if !text
        .get(..6)
        .is_some_and(|head| head.eq_ignore_ascii_case("cookie"))
    {
        return text;
    }
    let mut index = 6;
    while let Some(char) = text[index..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    if text[index..].starts_with(':') {
        &text[index + 1..]
    } else {
        text
    }
}

fn commandcode_cookie_pairs(value: &str) -> Vec<(String, String)> {
    let header = trim_js(strip_commandcode_cookie_prefix(trim_js(value)));
    if header.is_empty() {
        return Vec::new();
    }
    header
        .split(';')
        .filter_map(|part| {
            let separator = part.find('=')?;
            if separator == 0 {
                return None;
            }
            let name = trim_js(&part[..separator]);
            let cookie_value = trim_js(&part[separator + 1..]);
            if name.is_empty()
                || !name.chars().all(cookie_name_char)
                || cookie_value.is_empty()
                || commandcode_control_character(cookie_value)
            {
                return None;
            }
            Some((String::from(name), String::from(cookie_value)))
        })
        .collect()
}

fn commandcode_looks_like_curl(raw: &str) -> bool {
    let text = raw.trim_start_matches(js_whitespace);
    let lower = text.to_ascii_lowercase();
    ["curl.exe", "curl"].iter().any(|command| {
        lower
            .strip_prefix(command)
            .and_then(|rest| rest.chars().next())
            .is_some_and(js_whitespace)
    })
}

fn commandcode_curl_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < raw.len() {
        while let Some(char) = raw[index..].chars().next() {
            if !js_whitespace(char) {
                break;
            }
            index += char.len_utf8();
        }
        if index >= raw.len() {
            break;
        }
        match raw.as_bytes()[index] {
            b'\'' => {
                let start = index + 1;
                let end = raw[start..].find('\'').map_or(raw.len(), |at| start + at);
                tokens.push(String::from(&raw[start..end]));
                index = end + usize::from(end < raw.len());
            }
            b'"' => {
                let start = index + 1;
                let mut end = start;
                let mut escaped = false;
                while end < raw.len() {
                    let byte = raw.as_bytes()[end];
                    if escaped {
                        escaped = false;
                    } else if byte == b'\\' {
                        escaped = true;
                    } else if byte == b'"' {
                        break;
                    }
                    end += raw[end..].chars().next().expect("in bounds").len_utf8();
                }
                tokens.push(String::from(&raw[start..end]));
                index = end + usize::from(end < raw.len());
            }
            _ => {
                let end = raw[index..]
                    .find(js_whitespace)
                    .map_or(raw.len(), |at| index + at);
                tokens.push(String::from(&raw[index..end]));
                index = end;
            }
        }
    }
    tokens
}

fn commandcode_curl_host(raw: &str) -> Option<String> {
    for token in commandcode_curl_tokens(raw) {
        let scheme = token
            .get(..8)
            .is_some_and(|head| head.eq_ignore_ascii_case("https://"))
            || token
                .get(..7)
                .is_some_and(|head| head.eq_ignore_ascii_case("http://"));
        if !scheme {
            continue;
        }
        let url = reqwest::Url::parse(&token).ok()?;
        return url.host_str().map(str::to_ascii_lowercase);
    }
    None
}

fn commandcode_shell_word(raw: &str, start: usize) -> Option<(String, usize)> {
    if start >= raw.len() {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes[start] == b'\'' {
        let content_start = start + 1;
        let end = raw[content_start..]
            .find('\'')
            .map(|at| content_start + at)?;
        return Some((String::from(&raw[content_start..end]), end + 1));
    }
    if bytes[start] == b'"' {
        let mut value = String::new();
        let mut index = start + 1;
        while index < raw.len() {
            match bytes[index] {
                b'"' => return Some((value, index + 1)),
                b'\\' if index + 1 < raw.len() => {
                    index += 1;
                    let char = raw[index..].chars().next()?;
                    value.push(char);
                    index += char.len_utf8();
                }
                _ => {
                    let char = raw[index..].chars().next()?;
                    value.push(char);
                    index += char.len_utf8();
                }
            }
        }
        return None;
    }
    let end = raw[start..]
        .find(js_whitespace)
        .map_or(raw.len(), |at| start + at);
    (end > start).then(|| (String::from(&raw[start..end]), end))
}

fn commandcode_curl_header_match_at(raw: &str, index: usize) -> Option<(String, String, usize)> {
    let boundary = index == 0 || raw[..index].chars().next_back().is_some_and(js_whitespace);
    if !boundary {
        return None;
    }
    let (flag, mut cursor) = ["--header", "--cookie", "-H", "-b"]
        .iter()
        .find_map(|flag| {
            raw[index..]
                .strip_prefix(flag)
                .map(|_| (*flag, index + flag.len()))
        })?;
    if raw[cursor..].starts_with('=') {
        cursor += 1;
    } else {
        let before = cursor;
        while let Some(char) = raw[cursor..].chars().next() {
            if !js_whitespace(char) {
                break;
            }
            cursor += char.len_utf8();
        }
        if cursor == before {
            return None;
        }
    }
    if raw.as_bytes().get(cursor) == Some(&b'$') {
        cursor += 1;
    }
    let (value, end) = commandcode_shell_word(raw, cursor)?;
    Some((String::from(flag), value, end))
}

fn commandcode_curl_header_arguments(raw: &str) -> Vec<(String, String)> {
    let mut arguments = Vec::new();
    let mut search = 0;
    while search < raw.len() {
        let mut index = search;
        let mut found = None;
        while index < raw.len() {
            if let Some(result) = commandcode_curl_header_match_at(raw, index) {
                found = Some(result);
                break;
            }
            index += raw[index..].chars().next().expect("in bounds").len_utf8();
        }
        let Some((flag, value, end)) = found else {
            break;
        };
        arguments.push((flag, value));
        search = end.max(index + 1);
    }
    arguments
}

fn commandcode_cookie_header_from_curl(raw: &str) -> String {
    let Some(host) = commandcode_curl_host(raw) else {
        return String::new();
    };
    if !matches!(
        host.as_str(),
        "commandcode.ai" | "www.commandcode.ai" | "api.commandcode.ai"
    ) {
        return String::new();
    }
    for (flag, value) in commandcode_curl_header_arguments(raw) {
        if value.is_empty() {
            continue;
        }
        if flag == "-b" || flag == "--cookie" {
            return trim_js(&value).to_string();
        }
        let Some(separator) = value.find(':') else {
            continue;
        };
        if separator == 0 || !trim_js(&value[..separator]).eq_ignore_ascii_case("cookie") {
            continue;
        }
        let header = trim_js(&value[separator + 1..]);
        if !header.is_empty() {
            return String::from(header);
        }
    }
    String::new()
}

fn normalize_commandcode_cookie_header(value: Option<&Value>) -> String {
    let raw = commandcode_clean_secret(value);
    if raw.is_empty() {
        return String::new();
    }
    let source = if commandcode_looks_like_curl(&raw) {
        commandcode_cookie_header_from_curl(&raw)
    } else {
        raw
    };
    let pairs = commandcode_cookie_pairs(&source);
    if !pairs
        .iter()
        .any(|(name, _)| commandcode_session_cookie_name(name))
    {
        return String::new();
    }
    pairs
        .into_iter()
        .filter(|(name, _)| commandcode_forwarded_cookie_name(name))
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn commandcode_cookie(env: &HashMap<String, String>, config: &Value) -> String {
    let explicit = normalize_commandcode_cookie_header(config.get("commandcodeCookie"));
    if !explicit.is_empty() {
        return explicit;
    }
    for name in ["COMMANDCODE_COOKIE", "TOKEN_MONITOR_COMMANDCODE_COOKIE"] {
        let value = env.get(name).map(|text| Value::String(text.clone()));
        let header = normalize_commandcode_cookie_header(value.as_ref());
        if !header.is_empty() {
            return header;
        }
    }
    String::new()
}

fn commandcode_account_seed(cookie_header: &str) -> String {
    commandcode_cookie_pairs(cookie_header)
        .into_iter()
        .find(|(name, _)| commandcode_session_cookie_name(name))
        .map(|(_, value)| value)
        .unwrap_or_else(|| String::from(cookie_header))
}

fn commandcode_number_or_null(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(_) => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        Value::String(text) if !trim_js(text).is_empty() => {
            let number = jssemantics::string_to_number(text);
            number.is_finite().then_some(number)
        }
        _ => None,
    }
}

fn commandcode_to_iso(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(numeric) = commandcode_number_or_null(Some(value)) {
        if numeric <= 0.0 {
            return None;
        }
        let milliseconds = if numeric > 20_000_000_000.0 {
            numeric
        } else {
            numeric * 1000.0
        };
        return notion_reset_iso(milliseconds.trunc()).ok();
    }
    if !jssemantics::truthy(value) {
        return None;
    }
    let converted = jssemantics::string_convert(value);
    let raw = trim_js(&converted);
    if raw.is_empty() {
        return None;
    }
    let milliseconds = jssemantics::parse_lenient_date_ms(raw)?;
    notion_reset_iso(milliseconds as f64).ok()
}

fn commandcode_nullish_field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|item| !item.is_null())
}

fn commandcode_nullish2<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    commandcode_nullish_field(value, camel).or_else(|| commandcode_nullish_field(value, snake))
}

fn commandcode_rolling_window(kind: &str, raw: Option<&Value>, minutes: f64) -> Option<Value> {
    let raw = raw.filter(|value| value.is_object())?;
    let cap =
        commandcode_nullish_field(raw, "cap").or_else(|| commandcode_nullish_field(raw, "limit"));
    let limit = commandcode_number_or_null(cap)?;
    if limit <= 0.0 {
        return None;
    }
    let used = commandcode_number_or_null(commandcode_nullish_field(raw, "used"))
        .unwrap_or(0.0)
        .max(0.0);
    let reset_at = commandcode_to_iso(
        commandcode_nullish_field(raw, "resetAt")
            .or_else(|| commandcode_nullish_field(raw, "reset_at")),
    );
    Some(json!({
        "kind": kind,
        "used": number_json(used),
        "limit": number_json(limit),
        "remaining": number_json((limit - used).max(0.0)),
        "usedPercent": number_json((used / limit * 100.0).clamp(0.0, 100.0)),
        "resetsAt": reset_at.map_or(Value::Null, Value::String),
        "windowMinutes": number_json(minutes),
        "showMeter": true
    }))
}

struct CommandcodeCredits {
    monthly_remaining: f64,
    purchased_credits: f64,
    five_hour: Option<Value>,
    weekly: Option<Value>,
}

fn parse_commandcode_credits(body: &Value) -> Result<CommandcodeCredits, ()> {
    let credits = body
        .get("credits")
        .filter(|value| value.is_object())
        .ok_or(())?;
    let monthly_remaining = commandcode_number_or_null(commandcode_nullish2(
        credits,
        "monthlyCredits",
        "monthly_credits",
    ))
    .ok_or(())?;
    let nested = commandcode_nullish2(credits, "windowLimits", "window_limits");
    let root = commandcode_nullish2(body, "windowLimits", "window_limits");
    let window_limits = if nested.is_some_and(jssemantics::truthy) {
        nested
    } else if root.is_some_and(jssemantics::truthy) {
        root
    } else {
        None
    };
    let purchased = commandcode_number_or_null(commandcode_nullish2(
        credits,
        "purchasedCredits",
        "purchased_credits",
    ))
    .unwrap_or(0.0)
    .max(0.0);
    Ok(CommandcodeCredits {
        monthly_remaining,
        purchased_credits: purchased,
        five_hour: commandcode_rolling_window(
            "session",
            window_limits.and_then(|value| commandcode_nullish2(value, "fiveHour", "five_hour")),
            300.0,
        ),
        weekly: commandcode_rolling_window(
            "weekly",
            window_limits.and_then(|value| commandcode_nullish_field(value, "weekly")),
            10_080.0,
        ),
    })
}

struct CommandcodeSubscription {
    plan_id: String,
    account_id: String,
    period_start: Option<String>,
    period_end: Option<String>,
}

fn commandcode_text(value: Option<&Value>) -> String {
    value.map(jssemantics::string_convert).unwrap_or_default()
}

fn parse_commandcode_subscription(body: &Value) -> Result<Option<CommandcodeSubscription>, ()> {
    let object = body.as_object().ok_or(())?;
    if body.get("success") != Some(&Value::Bool(true)) || !object.contains_key("data") {
        return Err(());
    }
    let data_value = &object["data"];
    if data_value.is_null() {
        return Ok(None);
    }
    let data = data_value.as_object().ok_or(())?;
    let plan_id = trim_js(&commandcode_text(commandcode_nullish2(
        data_value, "planId", "plan_id",
    )))
    .to_string();
    if plan_id.is_empty() {
        return Err(());
    }
    let metadata_id = data
        .get("metadata")
        .and_then(|metadata| metadata.get("commandCodeUserId"))
        .filter(|value| !value.is_null());
    let account_id = trim_js(&commandcode_text(
        commandcode_nullish2(data_value, "userId", "user_id")
            .or(metadata_id)
            .or_else(|| data_value.get("id").filter(|value| !value.is_null())),
    ))
    .to_string();
    Ok(Some(CommandcodeSubscription {
        plan_id,
        account_id,
        period_start: commandcode_to_iso(commandcode_nullish2(
            data_value,
            "currentPeriodStart",
            "current_period_start",
        )),
        period_end: commandcode_to_iso(commandcode_nullish2(
            data_value,
            "currentPeriodEnd",
            "current_period_end",
        )),
    }))
}

fn commandcode_plan(plan_id: &str) -> Option<(&'static str, f64, f64, f64)> {
    match trim_js(plan_id).to_ascii_lowercase().as_str() {
        "individual-go" => Some(("Go", 10.0, 3.0, 6.0)),
        "individual-goat" => Some(("GOAT", 70.0, 14.0, 35.0)),
        "individual-pro" => Some(("Pro", 80.0, 16.0, 40.0)),
        "individual-max" => Some(("Max 10x", 150.0, 45.0, 90.0)),
        "individual-ultra" => Some(("Max 20x", 300.0, 90.0, 180.0)),
        _ => None,
    }
}

fn commandcode_trusted_allowance(
    plan: Option<(&'static str, f64, f64, f64)>,
    monthly_remaining: f64,
    five_hour_cap: Option<f64>,
    weekly_cap: Option<f64>,
) -> Option<f64> {
    let (_, allowance, plan_five_hour, plan_weekly) = plan?;
    (allowance > 0.0
        && monthly_remaining <= allowance
        && five_hour_cap == Some(plan_five_hour)
        && weekly_cap == Some(plan_weekly))
    .then_some(allowance)
}

fn commandcode_billing_windows(
    monthly_remaining: f64,
    purchased_credits: f64,
    limit: Option<f64>,
    period_start: Option<&str>,
    period_end: Option<&str>,
) -> Vec<Value> {
    let start = period_start.and_then(jssemantics::parse_lenient_date_ms);
    let end = period_end.and_then(jssemantics::parse_lenient_date_ms);
    let duration = match (start, end) {
        (Some(start), Some(end)) if end > start => Some((end - start) as f64 / 60_000.0),
        _ => None,
    };
    let mut monthly = Map::new();
    monthly.insert(String::from("kind"), json!("billing"));
    monthly.insert(String::from("metric"), json!("credits"));
    monthly.insert(String::from("label"), json!("Monthly"));
    monthly.insert(String::from("remaining"), number_json(monthly_remaining));
    if let Some(limit) = limit {
        monthly.insert(String::from("limit"), number_json(limit));
        monthly.insert(
            String::from("used"),
            number_json((limit - monthly_remaining).clamp(0.0, limit)),
        );
    }
    monthly.insert(String::from("currency"), json!("USD"));
    monthly.insert(
        String::from("resetsAt"),
        period_end.map_or(Value::Null, |value| json!(value)),
    );
    if let Some(minutes) = duration {
        monthly.insert(String::from("windowMinutes"), number_json(minutes));
    }
    monthly.insert(String::from("showMeter"), json!(limit.is_some()));
    let mut windows = vec![Value::Object(monthly)];
    if purchased_credits > 0.0 {
        windows.push(json!({
            "kind":"billing","metric":"credits","label":"Top-up",
            "remaining":number_json(purchased_credits),"currency":"USD","showMeter":false
        }));
    }
    windows
}

struct CommandcodeProbeConfig {
    credits_url: String,
    subscriptions_url: String,
    fetch_timeout_ms: u64,
    subscription_timeout_ms: u64,
}

fn commandcode_headers(cookie: &str) -> Vec<(&'static str, String)> {
    vec![
        ("cookie", String::from(cookie)),
        ("accept", String::from("application/json, text/plain, */*")),
        ("accept-language", String::from("en-US,en;q=0.9")),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
        ("origin", String::from(COMMANDCODE_WEB_ORIGIN)),
        ("referer", format!("{COMMANDCODE_WEB_ORIGIN}/")),
    ]
}

async fn commandcode_get_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, String)],
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, HttpFailure> {
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    let result = tokio::time::timeout(
        tokio::time::Duration::from_millis(timeout_ms),
        http.get_json(url, headers, context),
    )
    .await
    .map_err(|_| HttpFailure::transport("commandcode deadline"))?;
    if context.cancel.is_cancelled() {
        return Err(HttpFailure::transport("cancelled"));
    }
    result
}

fn finish_commandcode_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("commandcode"));
            }
        }
    }
    row
}

fn commandcode_row(
    status: &str,
    updated_at: &str,
    account_key: Option<String>,
    account_label: Option<String>,
    windows: Vec<Value>,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("commandcode"));
    if let Some(account_key) = account_key {
        input.insert(String::from("accountKey"), json!(account_key));
    }
    if let Some(account_label) = account_label {
        input.insert(String::from("accountLabel"), json!(account_label));
    }
    input.insert(String::from("source"), json!("web"));
    input.insert(String::from("status"), json!(status));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows));
    let normalized = limitscore_rs::port::normalize_limit_provider(Value::Object(input))
        .expect("internally constructed commandcode row must normalize");
    finish_commandcode_row(normalized)
}

fn commandcode_error_row(status: &str, updated_at: &str) -> Value {
    commandcode_row(status, updated_at, None, None, Vec::new())
}

fn commandcode_error_status(error: &HttpFailure) -> &'static str {
    match error {
        HttpFailure::Status(401) | HttpFailure::Status(403) => "unauthorized",
        HttpFailure::Status(429) => "sourceRateLimited",
        _ => "unavailable",
    }
}

async fn fetch_commandcode(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    config: CommandcodeProbeConfig,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let cookie = commandcode_cookie(&env, &request.config);
    if cookie.is_empty() {
        return ProbeOutcome::Rows(vec![commandcode_error_row("notConfigured", &updated_at)]);
    }
    let headers = commandcode_headers(&cookie);

    let subscription_cancel = context.cancel.linked_child();
    let subscription_context = ProbeContext {
        report_retry_after: context.report_retry_after.clone(),
        cancel: subscription_cancel.clone(),
    };
    let subscription_http = http.clone();
    let subscription_url = config.subscriptions_url.clone();
    let subscription_headers = headers.clone();
    let subscription_timeout_ms = config.subscription_timeout_ms;
    let subscription_task = tokio::spawn(async move {
        match commandcode_get_json(
            &subscription_http,
            &subscription_url,
            &subscription_headers,
            &subscription_context,
            subscription_timeout_ms,
        )
        .await
        {
            Ok(body) => parse_commandcode_subscription(&body).ok().flatten(),
            Err(_) => None,
        }
    });

    let credits_result = commandcode_get_json(
        &http,
        &config.credits_url,
        &headers,
        &context,
        config.fetch_timeout_ms,
    )
    .await;
    let credits_body = match credits_result {
        Ok(body) => body,
        Err(error) => {
            subscription_cancel.cancel();
            return ProbeOutcome::Rows(vec![commandcode_error_row(
                commandcode_error_status(&error),
                &updated_at,
            )]);
        }
    };
    let subscription = subscription_task.await.unwrap_or(None);
    let credits = match parse_commandcode_credits(&credits_body) {
        Ok(credits) => credits,
        Err(()) => {
            subscription_cancel.cancel();
            return ProbeOutcome::Rows(vec![commandcode_error_row("unavailable", &updated_at)]);
        }
    };
    let plan = subscription
        .as_ref()
        .and_then(|subscription| commandcode_plan(&subscription.plan_id));
    let allowance = commandcode_trusted_allowance(
        plan,
        credits.monthly_remaining,
        credits
            .five_hour
            .as_ref()
            .and_then(|window| window.get("limit"))
            .and_then(Value::as_f64),
        credits
            .weekly
            .as_ref()
            .and_then(|window| window.get("limit"))
            .and_then(Value::as_f64),
    );
    let mut windows = Vec::new();
    if let Some(window) = credits.five_hour {
        windows.push(window);
    }
    if let Some(window) = credits.weekly {
        windows.push(window);
    }
    windows.extend(commandcode_billing_windows(
        credits.monthly_remaining,
        credits.purchased_credits,
        allowance,
        subscription
            .as_ref()
            .and_then(|value| value.period_start.as_deref()),
        subscription
            .as_ref()
            .and_then(|value| value.period_end.as_deref()),
    ));
    let seed = subscription
        .as_ref()
        .map(|value| value.account_id.clone())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| commandcode_account_seed(&cookie));
    ProbeOutcome::Rows(vec![commandcode_row(
        "ok",
        &updated_at,
        Some(hash_key(&["commandcode", &seed])),
        Some(
            plan.map(|(label, _, _, _)| String::from(label))
                .unwrap_or_default(),
        ),
        windows,
    )])
}

struct StepfunProbeConfig {
    rate_url: String,
    plan_url: String,
    refresh_url: String,
    fetch_timeout_ms: u64,
    plan_timeout_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepfunFailure {
    Unauthorized,
    SourceRateLimited,
    Unavailable,
}

impl StepfunFailure {
    fn status(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::SourceRateLimited => "sourceRateLimited",
            Self::Unavailable => "unavailable",
        }
    }
}

fn stepfun_status_for_http(status: u16) -> StepfunFailure {
    match status {
        401 | 403 => StepfunFailure::Unauthorized,
        429 => StepfunFailure::SourceRateLimited,
        _ => StepfunFailure::Unavailable,
    }
}

fn stepfun_cookie_value(input: &str) -> Option<&str> {
    let mut starts = vec![0usize];
    starts.extend(
        input
            .char_indices()
            .filter_map(|(index, char)| (char == ';').then_some(index + 1)),
    );
    for start in starts {
        let mut cursor = start;
        while let Some(char) = input[cursor..].chars().next() {
            if !js_whitespace(char) {
                break;
            }
            cursor += char.len_utf8();
        }
        let rest = &input[cursor..];
        if rest
            .get(.."Oasis-Token=".len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("Oasis-Token="))
        {
            let value_start = cursor + "Oasis-Token=".len();
            let value_end = input[value_start..]
                .find(';')
                .map(|offset| value_start + offset)
                .unwrap_or(input.len());
            if value_end > value_start {
                return Some(&input[value_start..value_end]);
            }
        }
    }
    None
}

fn strip_stepfun_token_prefix(text: &str) -> &str {
    const PREFIX: &str = "Oasis-Token";
    if !text
        .get(..PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
    {
        return text;
    }
    let mut cursor = PREFIX.len();
    while let Some(char) = text[cursor..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        cursor += char.len_utf8();
    }
    if !text[cursor..].starts_with(':') {
        return text;
    }
    cursor += 1;
    while let Some(char) = text[cursor..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        cursor += char.len_utf8();
    }
    &text[cursor..]
}

fn stepfun_token(env: &HashMap<String, String>, config: &Value) -> String {
    let input = if let Some(value) = config
        .get("stepfunToken")
        .filter(|value| jssemantics::truthy(value))
    {
        trim_js(&jssemantics::string_convert(value)).to_string()
    } else if let Some(value) = env
        .get("TOKEN_MONITOR_STEPFUN_TOKEN")
        .filter(|value| !value.is_empty())
    {
        trim_js(value).to_string()
    } else if let Some(value) = env.get("STEPFUN_TOKEN").filter(|value| !value.is_empty()) {
        trim_js(value).to_string()
    } else {
        String::new()
    };
    let selected = stepfun_cookie_value(&input).unwrap_or(input.as_str());
    let raw = trim_js(strip_stepfun_token_prefix(selected));
    if raw.is_empty()
        || raw
            .chars()
            .any(|char| char == ';' || matches!(char as u32, 0x0..=0x1f | 0x7f))
    {
        return String::new();
    }
    String::from(raw)
}

fn stepfun_base64url_value(char: u8) -> Option<u32> {
    match char {
        b'A'..=b'Z' => Some(u32::from(char - b'A')),
        b'a'..=b'z' => Some(u32::from(char - b'a' + 26)),
        b'0'..=b'9' => Some(u32::from(char - b'0' + 52)),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

fn stepfun_base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut accumulator = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = stepfun_base64url_value(byte)?;
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
            accumulator &= (1u32 << bits) - 1;
        }
    }
    Some(output)
}

fn stepfun_device_id(token: &str) -> String {
    let parts: Vec<&str> = token.split("...").collect();
    for jwt in parts.iter().rev() {
        let Some(part) = jwt.split('.').nth(1) else {
            continue;
        };
        if part.is_empty()
            || !part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            continue;
        }
        let Some(decoded) = stepfun_base64url_decode(part) else {
            continue;
        };
        let text = String::from_utf8_lossy(&decoded);
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(id) = value.get("device_id").and_then(Value::as_str) else {
            continue;
        };
        if (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return String::from(id);
        }
    }
    String::from(STEPFUN_DEFAULT_WEBID)
}

fn stepfun_number_or_null(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(_) => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        Value::String(text) if !trim_js(text).is_empty() => {
            let number = jssemantics::string_to_number(text);
            number.is_finite().then_some(number)
        }
        _ => None,
    }
}

fn stepfun_fraction(value: Option<&Value>) -> Option<f64> {
    stepfun_number_or_null(value).filter(|number| *number >= 0.0 && *number <= 1.0)
}

fn stepfun_used_percent(left: f64) -> f64 {
    ((1.0 - left) * 100_000.0).round() / 1_000.0
}

fn stepfun_reset_at(value: Option<&Value>) -> Option<String> {
    let seconds = stepfun_number_or_null(value)?;
    if seconds <= 0.0 || seconds.fract() != 0.0 || seconds.abs() > 9_007_199_254_740_991.0 {
        return None;
    }
    notion_reset_iso(seconds * 1000.0).ok()
}

fn stepfun_template_field(body: &Value, key: &str) -> String {
    body.get(key)
        .filter(|value| jssemantics::truthy(value))
        .map(jssemantics::string_convert)
        .unwrap_or_default()
}

fn stepfun_invalid_body_status(body: &Value) -> StepfunFailure {
    let message = format!(
        "{} {}",
        stepfun_template_field(body, "message"),
        stepfun_template_field(body, "desc")
    )
    .to_lowercase();
    if body.get("status").and_then(Value::as_f64) == Some(0.0)
        && (message.contains("auth")
            || message.contains("token")
            || message.contains("login")
            || message.contains("登录"))
    {
        StepfunFailure::Unauthorized
    } else {
        StepfunFailure::Unavailable
    }
}

fn stepfun_credit_field<'a>(credit: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    credit.and_then(|credit| credit.get(key))
}

fn stepfun_window(
    kind: &str,
    label: &str,
    used_percent: f64,
    resets_at: Option<String>,
    window_minutes: Option<f64>,
) -> Value {
    let mut window = Map::new();
    window.insert(String::from("kind"), json!(kind));
    window.insert(String::from("label"), json!(label));
    window.insert(String::from("usedPercent"), number_json(used_percent));
    if let Some(resets_at) = resets_at {
        window.insert(String::from("resetsAt"), json!(resets_at));
    }
    if let Some(window_minutes) = window_minutes {
        window.insert(String::from("windowMinutes"), number_json(window_minutes));
    }
    Value::Object(window)
}

fn parse_stepfun_usage(body: &Value) -> Result<Vec<Value>, StepfunFailure> {
    if body.get("status").and_then(Value::as_f64) != Some(1.0) {
        return Err(stepfun_invalid_body_status(body));
    }
    let credit = body.get("plan_credit_rate_limit");
    let session_reset = stepfun_reset_at(body.get("five_hour_usage_reset_time"));
    let weekly_reset = stepfun_reset_at(body.get("weekly_usage_reset_time"));
    let credit_left_present = ["subscription_credit_left_rate", "topup_credit_left_rate"]
        .iter()
        .any(|key| stepfun_credit_field(credit, key).is_some_and(|value| !value.is_null()));
    let has_buckets = stepfun_credit_field(credit, "credit_buckets")
        .and_then(Value::as_array)
        .is_some_and(|buckets| !buckets.is_empty());
    let is_credit = session_reset.is_none()
        && weekly_reset.is_none()
        && (credit_left_present
            || has_buckets
            || stepfun_number_or_null(body.get("plan_family")) == Some(2.0));
    if is_credit {
        let mut left = None;
        if let Some(buckets) = stepfun_credit_field(credit, "credit_buckets")
            .and_then(Value::as_array)
            .filter(|buckets| !buckets.is_empty())
        {
            let mut total = 0.0;
            let mut remaining = 0.0;
            let mut valid = true;
            for bucket in buckets {
                let limit = stepfun_number_or_null(bucket.get("credit_total"));
                let residual = stepfun_number_or_null(bucket.get("credit_residual"));
                let valid_bucket = match (limit, residual) {
                    (Some(limit), Some(residual)) => {
                        limit > 0.0 && residual >= 0.0 && residual <= limit
                    }
                    _ => false,
                };
                if !valid_bucket {
                    valid = false;
                    break;
                }
                total += limit.unwrap_or(0.0);
                remaining += residual.unwrap_or(0.0);
            }
            if !valid || !total.is_finite() || !remaining.is_finite() {
                return Err(StepfunFailure::Unavailable);
            }
            left = Some(remaining / total);
        }
        if left.is_none() {
            left = stepfun_fraction(stepfun_credit_field(
                credit,
                "subscription_credit_left_rate",
            ))
            .or_else(|| stepfun_fraction(stepfun_credit_field(credit, "topup_credit_left_rate")));
        }
        let Some(left) = left else {
            return Err(StepfunFailure::Unavailable);
        };
        let reset = stepfun_reset_at(stepfun_credit_field(
            credit,
            "subscription_credit_reset_time",
        ));
        return Ok(vec![stepfun_window(
            "billing",
            "Credit",
            stepfun_used_percent(left),
            reset.clone(),
            reset.map(|_| 30.0 * 24.0 * 60.0),
        )]);
    }
    let session_left = stepfun_fraction(body.get("five_hour_usage_left_rate"));
    let weekly_left = stepfun_fraction(body.get("weekly_usage_left_rate"));
    let (Some(session_left), Some(weekly_left), Some(session_reset), Some(weekly_reset)) =
        (session_left, weekly_left, session_reset, weekly_reset)
    else {
        return Err(StepfunFailure::Unavailable);
    };
    Ok(vec![
        stepfun_window(
            "session",
            "5-hour",
            stepfun_used_percent(session_left),
            Some(session_reset),
            Some(300.0),
        ),
        stepfun_window(
            "weekly",
            "Weekly",
            stepfun_used_percent(weekly_left),
            Some(weekly_reset),
            Some(10_080.0),
        ),
    ])
}

fn stepfun_account_token_identity(token: &str) -> String {
    let parts: Vec<&str> = token.split("...").collect();
    if parts.len() > 1 {
        parts[1..].join("...")
    } else {
        String::from(token)
    }
}

fn stepfun_truthy_trimmed_string(value: Option<&Value>) -> String {
    value
        .filter(|value| jssemantics::truthy(value))
        .map(|value| trim_js(&jssemantics::string_convert(value)).to_string())
        .unwrap_or_default()
}

fn combine_stepfun_token(
    access_token_raw: Option<&Value>,
    refresh_token_raw: Option<&Value>,
    previous_token: &str,
) -> String {
    let access = stepfun_truthy_trimmed_string(access_token_raw);
    if access.is_empty() || access.contains(';') {
        return String::new();
    }
    let mut refresh = stepfun_truthy_trimmed_string(refresh_token_raw);
    if refresh.is_empty() {
        let parts: Vec<&str> = previous_token.split("...").collect();
        refresh = if parts.len() > 1 {
            parts[1..].join("...")
        } else {
            String::new()
        };
    }
    if refresh.is_empty() {
        access
    } else {
        format!("{access}...{refresh}")
    }
}

fn js_byte_string(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len());
    for char in text.chars() {
        let code = char as u32;
        if code > 0xff {
            return None;
        }
        bytes.push(code as u8);
    }
    Some(bytes)
}

fn stepfun_headers(token: &str, webid: &str) -> Option<Vec<(&'static str, Vec<u8>)>> {
    let cookie = js_byte_string(&format!("Oasis-Token={token}; Oasis-Webid={webid}"))?;
    let webid = js_byte_string(webid)?;
    Some(vec![
        ("content-type", b"application/json".to_vec()),
        ("accept", b"application/json".to_vec()),
        ("user-agent", BROWSER_USER_AGENT.as_bytes().to_vec()),
        ("oasis-appid", b"10300".to_vec()),
        ("oasis-platform", b"web".to_vec()),
        ("oasis-webid", webid),
        ("cookie", cookie),
    ])
}

async fn stepfun_post_json(
    http: &ProbeHttp,
    url: &str,
    token: &str,
    context: &ProbeContext,
) -> Result<Value, StepfunFailure> {
    let webid = stepfun_device_id(token);
    let Some(headers) = stepfun_headers(token, &webid) else {
        return Err(StepfunFailure::Unavailable);
    };
    let response = http
        .send_post_json_byte_headers(url, &headers, String::from("{}"), context)
        .await
        .map_err(|_| StepfunFailure::Unavailable)?;
    if !response.status().is_success() {
        return Err(stepfun_status_for_http(response.status().as_u16()));
    }
    ProbeHttp::read_json(response, context)
        .await
        .map_err(|_| StepfunFailure::Unavailable)
}

async fn refresh_stepfun_token(
    http: &ProbeHttp,
    refresh_url: &str,
    token: &str,
    context: &ProbeContext,
) -> Result<Option<String>, StepfunFailure> {
    let body = match stepfun_post_json(http, refresh_url, token, context).await {
        Ok(body) => body,
        Err(StepfunFailure::Unauthorized) => return Ok(None),
        Err(error) => return Err(error),
    };
    let renewed = combine_stepfun_token(
        body.get("accessToken").and_then(|value| value.get("raw")),
        body.get("refreshToken").and_then(|value| value.get("raw")),
        token,
    );
    if renewed.is_empty() {
        return Err(StepfunFailure::Unavailable);
    }
    Ok(Some(renewed))
}

async fn query_stepfun_rate_limit(
    http: &ProbeHttp,
    rate_url: &str,
    refresh_url: &str,
    token: &str,
    context: &ProbeContext,
) -> Result<(Vec<Value>, String), StepfunFailure> {
    let attempt = async |token_value: &str| {
        let body = stepfun_post_json(http, rate_url, token_value, context).await?;
        parse_stepfun_usage(&body)
    };
    match attempt(token).await {
        Ok(windows) => Ok((windows, String::from(token))),
        Err(first_error) => {
            if first_error != StepfunFailure::Unauthorized {
                return Err(first_error);
            }
            let Some(renewed) = refresh_stepfun_token(http, refresh_url, token, context).await?
            else {
                return Err(first_error);
            };
            let windows = attempt(&renewed).await?;
            Ok((windows, renewed))
        }
    }
}

fn finish_stepfun_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("stepfun"));
            }
        }
    }
    row
}

fn stepfun_row(
    status: &str,
    updated_at: &str,
    account_key: Option<String>,
    account_label: Option<String>,
    windows: Vec<Value>,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("stepfun"));
    if let Some(account_key) = account_key {
        input.insert(String::from("accountKey"), json!(account_key));
    }
    input.insert(String::from("source"), json!("web"));
    input.insert(String::from("status"), json!(status));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows));
    if let Some(account_label) = account_label {
        input.insert(String::from("accountLabel"), json!(account_label));
    }
    let normalized = limitscore_rs::port::normalize_limit_provider(Value::Object(input))
        .expect("internally constructed stepfun row must normalize");
    finish_stepfun_row(normalized)
}

fn stepfun_error_row(status: &str, updated_at: &str) -> Value {
    stepfun_row(status, updated_at, None, None, Vec::new())
}

async fn fetch_stepfun(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    config: StepfunProbeConfig,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let token = stepfun_token(&env, &request.config);
    if token.is_empty() {
        return ProbeOutcome::Rows(vec![stepfun_error_row("notConfigured", &updated_at)]);
    }

    let query = query_stepfun_rate_limit(
        &http,
        &config.rate_url,
        &config.refresh_url,
        &token,
        &context,
    );
    let query = tokio::time::timeout(
        tokio::time::Duration::from_millis(config.fetch_timeout_ms),
        query,
    )
    .await;
    let (windows, effective_token) = match query {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => {
            return ProbeOutcome::Rows(vec![stepfun_error_row(error.status(), &updated_at)]);
        }
        Err(_) => {
            return ProbeOutcome::Rows(vec![stepfun_error_row("unavailable", &updated_at)]);
        }
    };

    let mut account_label = String::new();
    let plan = tokio::time::timeout(
        tokio::time::Duration::from_millis(config.plan_timeout_ms),
        stepfun_post_json(&http, &config.plan_url, &effective_token, &context),
    )
    .await;
    match plan {
        Ok(Ok(plan)) => {
            let status_missing_or_one = match plan.get("status") {
                None => true,
                Some(Value::Null) => true,
                Some(value) => value.as_f64() == Some(1.0),
            };
            if status_missing_or_one
                && let Some(name) = plan
                    .get("subscription")
                    .and_then(|subscription| subscription.get("name"))
                    .and_then(Value::as_str)
            {
                account_label = String::from(name);
            }
        }
        _ if context.cancel.is_cancelled() => {
            return ProbeOutcome::Rows(vec![stepfun_error_row("unavailable", &updated_at)]);
        }
        _ => {}
    }

    ProbeOutcome::Rows(vec![stepfun_row(
        "ok",
        &updated_at,
        Some(hash_key(&[
            "stepfun",
            &stepfun_account_token_identity(&effective_token),
        ])),
        Some(account_label),
        windows,
    )])
}

struct MistralProbeConfig {
    admin_origin: String,
    vibe_url: String,
    fetch_timeout_ms: u64,
    request_timeout_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MistralFailure(&'static str);

impl MistralFailure {
    fn unavailable() -> Self {
        Self("unavailable")
    }

    fn status(self) -> &'static str {
        self.0
    }
}

fn mistral_cookie_raw(config: &Value, env: &HashMap<String, String>) -> Option<Value> {
    for candidate in [
        config.get("mistralCookie").cloned(),
        env.get("TOKEN_MONITOR_MISTRAL_COOKIE")
            .map(|value| Value::String(value.clone())),
        env.get("MISTRAL_COOKIE")
            .map(|value| Value::String(value.clone())),
    ] {
        if let Some(value) = candidate.filter(jssemantics::truthy) {
            return Some(value);
        }
    }
    None
}

fn valid_mistral_cookie_pair(pair: &str) -> bool {
    let Some(separator) = pair.find('=') else {
        return false;
    };
    let name = &pair[..separator];
    let value = &pair[separator + 1..];
    !name.is_empty() && name.chars().all(cookie_name_char) && value.chars().all(cookie_value_char)
}

fn mistral_cookie_letter(char: char, expected: char) -> bool {
    char.eq_ignore_ascii_case(&expected) || (expected == 'k' && char == '\u{212a}')
}

fn strip_mistral_cookie_prefix(text: &str) -> &str {
    let expected = ['c', 'o', 'o', 'k', 'i', 'e'];
    let mut chars = text.char_indices();
    let mut index = 0usize;
    for letter in expected {
        let Some((offset, char)) = chars.next() else {
            return text;
        };
        if offset != index || !mistral_cookie_letter(char, letter) {
            return text;
        }
        index += char.len_utf8();
    }
    while let Some(char) = text[index..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    if !text[index..].starts_with(':') {
        return text;
    }
    index += 1;
    while let Some(char) = text[index..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    &text[index..]
}

fn normalize_mistral_cookie_header(value: &Value) -> String {
    let Some(text) = value.as_str() else {
        return String::new();
    };
    if text
        .chars()
        .any(|char| char <= '\u{1f}' || char == '\u{7f}')
    {
        return String::new();
    }
    let trimmed = trim_js(text);
    let stripped = strip_mistral_cookie_prefix(trimmed);
    let pairs = stripped.split(';').map(trim_js).collect::<Vec<_>>();
    if pairs.iter().any(|pair| !valid_mistral_cookie_pair(pair)) {
        return String::new();
    }
    let has_session = pairs.iter().any(|pair| {
        let Some((name, value)) = pair.split_once('=') else {
            return false;
        };
        name.len() > "ory_session_".len() && name.starts_with("ory_session_") && !value.is_empty()
    });
    if !has_session {
        return String::new();
    }
    pairs.join("; ")
}

fn mistral_cookie(env: &HashMap<String, String>, config: &Value) -> String {
    mistral_cookie_raw(config, env)
        .map(|value| normalize_mistral_cookie_header(&value))
        .unwrap_or_default()
}

fn mistral_cookie_parts(cookie: &str) -> (String, String) {
    let mut csrf = String::new();
    let mut csrf_seen = false;
    let mut console = Vec::new();
    for pair in cookie.split("; ") {
        if let Some((name, value)) = pair.split_once('=') {
            if name == "csrftoken" {
                if !csrf_seen {
                    csrf = String::from(value);
                    csrf_seen = true;
                }
                console.push(pair);
            } else if name.len() > "ory_session_".len() && name.starts_with("ory_session_") {
                console.push(pair);
            }
        }
    }
    (csrf, console.join("; "))
}

fn mistral_reset_time(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_str)
        .and_then(jssemantics::parse_lenient_date_ms)
        .map(|ms| json!(crate::runtime::iso_from_ms(ms)))
        .unwrap_or(Value::Null)
}

fn mistral_budget_window(raw: Option<&Value>, label: &str) -> Option<Value> {
    let raw = raw?.as_object()?;
    let percentage = strict_json_number(raw.get("usage_percentage"))?;
    if percentage < 0.0 {
        return None;
    }
    let initial_budget = strict_json_number(raw.get("initial_budget"))?;
    if initial_budget <= 0.0 {
        return None;
    }
    let currency = raw.get("currency")?.as_str()?;
    let currency = trim_js(currency).to_uppercase();
    if currency.chars().count() != 3 || !currency.chars().all(|char| char.is_ascii_uppercase()) {
        return None;
    }
    let used = initial_budget * percentage / 100.0;
    if !used.is_finite() {
        return None;
    }
    Some(json!({
        "kind":"monthly",
        "label":label,
        "usedPercent":number_json(percentage),
        "used":number_json(used),
        "limit":number_json(initial_budget),
        "remaining":number_json((initial_budget-used).max(0.0)),
        "currency":currency,
        "resetsAt":mistral_reset_time(raw.get("reset_at")),
    }))
}

fn mistral_json_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if start >= bytes.len() || !matches!(bytes[start], b'[' | b'{') {
        return None;
    }
    let mut stack = vec![bytes[start]];
    let mut quoted = false;
    let mut escaped = false;
    let mut index = start + 1;
    while index < bytes.len() {
        let byte = bytes[index];
        if escaped {
            escaped = false;
        } else if quoted && byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            quoted = !quoted;
        } else if !quoted {
            if matches!(byte, b'[' | b'{') {
                stack.push(byte);
            } else if matches!(byte, b']' | b'}') {
                let opening = stack.pop()?;
                if (opening == b'[') != (byte == b']') {
                    return None;
                }
                if stack.is_empty() {
                    return Some(index + 1);
                }
            }
        }
        index += 1;
    }
    None
}

fn mistral_visit_flight_value(value: &Value, matches: &mut HashMap<String, Vec<Value>>) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        if let Some(object) = value.as_object() {
            if let Some(budget) = object
                .get("budget")
                .filter(|value| jssemantics::truthy(value))
            {
                let windows = [
                    mistral_budget_window(budget.get("api_budget"), "Included API"),
                    mistral_budget_window(budget.get("vibe_budget"), "Included Vibe Code"),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
                if !windows.is_empty() {
                    matches.insert(jssemantics::stringify(&json!(windows)), windows);
                }
            }
            pending.extend(object.values());
        } else if let Some(array) = value.as_array() {
            pending.extend(array.iter());
        }
    }
}

fn hex_digit_count(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .take_while(|byte| byte.is_ascii_hexdigit())
        .count()
}

fn mistral_binary_record_length(line: &str) -> Option<Option<usize>> {
    let id_len = hex_digit_count(line.as_bytes());
    if id_len == 0 || line.as_bytes().get(id_len) != Some(&b':') {
        return None;
    }
    let payload = &line[id_len + 1..];
    let first = payload.as_bytes().first().copied()?;
    if !matches!(
        first,
        b'T' | b'A'
            | b'O'
            | b'o'
            | b'U'
            | b'S'
            | b's'
            | b'L'
            | b'l'
            | b'G'
            | b'g'
            | b'M'
            | b'm'
            | b'V'
    ) {
        return None;
    }
    let size_start = id_len + 2;
    let rest = &line.as_bytes()[size_start..];
    let size_digits = rest
        .iter()
        .take_while(|byte| byte.is_ascii_hexdigit())
        .count();
    if size_digits == 0 || rest.get(size_digits) != Some(&b',') {
        return Some(None);
    }
    let size_text = std::str::from_utf8(&rest[..size_digits]).ok()?;
    let Ok(size) = usize::from_str_radix(size_text, 16) else {
        return Some(None);
    };
    if size >= (1usize << 53) {
        return Some(None);
    }
    Some(Some(id_len + 2 + size_digits + 1 + size))
}

fn parse_mistral_subscription(html: &str) -> Result<Vec<Value>, ()> {
    const MARKER: &str = "self.__next_f.push(";
    let mut chunks = Vec::new();
    let mut search_from = 0usize;
    while let Some(relative) = html.get(search_from..).and_then(|tail| tail.find(MARKER)) {
        let mut start = search_from + relative + MARKER.len();
        while let Some(char) = html.get(start..).and_then(|tail| tail.chars().next()) {
            if !js_whitespace(char) {
                break;
            }
            start += char.len_utf8();
        }
        if html.as_bytes().get(start) != Some(&b'[') {
            search_from = start;
            continue;
        }
        let Some(end) = mistral_json_end(html, start) else {
            search_from = start + 1;
            continue;
        };
        let chunk = serde_json::from_str::<Value>(&html[start..end]).map_err(|_| ())?;
        if let Some(array) = chunk.as_array()
            && array.first().and_then(Value::as_f64) == Some(1.0)
            && let Some(text) = array.get(1).and_then(Value::as_str)
        {
            chunks.push(String::from(text));
        }
        search_from = end;
    }
    let stream = chunks.join("");
    let stream_bytes = stream.as_bytes();
    let mut matches = HashMap::new();
    let mut cursor = 0usize;
    while cursor < stream_bytes.len() {
        let end = stream_bytes[cursor..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|offset| cursor + offset)
            .unwrap_or(stream_bytes.len());
        let line = std::str::from_utf8(&stream_bytes[cursor..end]).map_err(|_| ())?;
        match mistral_binary_record_length(line) {
            Some(Some(length)) => {
                let next = cursor.checked_add(length).ok_or(())?;
                if next > stream_bytes.len() {
                    return Err(());
                }
                cursor = next;
                continue;
            }
            Some(None) => return Err(()),
            None => {}
        }
        let id_len = hex_digit_count(line.as_bytes());
        if id_len > 0 && line.as_bytes().get(id_len) == Some(&b':') {
            let payload = &line[id_len + 1..];
            if payload.starts_with('{') || payload.starts_with('[') {
                let value = serde_json::from_str::<Value>(payload).map_err(|_| ())?;
                mistral_visit_flight_value(&value, &mut matches);
            }
        }
        cursor = end + 1;
    }
    if matches.len() != 1 {
        return Err(());
    }
    Ok(matches.into_values().next().unwrap_or_default())
}

fn parse_mistral_credits(data: &Value) -> Result<Value, ()> {
    let object = data.as_object().ok_or(())?;
    let wallet = strict_json_number(object.get("wallet_amount")).ok_or(())?;
    let mut credit_notes = 0.0;
    if let Some(value) = object.get("credit_notes_amount")
        && !value.is_null()
    {
        credit_notes = strict_json_number(Some(value)).ok_or(())?;
    }
    let mut ongoing = 0.0;
    if let Some(value) = object.get("ongoing_usage_balance")
        && !value.is_null()
    {
        ongoing = strict_json_number(Some(value)).ok_or(())?;
    }
    let currency = object
        .get("currency")
        .and_then(Value::as_str)
        .map(trim_js)
        .filter(|currency| {
            currency.chars().count() == 3
                && currency.chars().all(|char| {
                    char.is_ascii_alphabetic() || matches!(char, '\u{17f}' | '\u{212a}')
                })
        })
        .ok_or(())?
        .to_uppercase();
    let remaining = wallet + credit_notes - ongoing;
    if !remaining.is_finite() {
        return Err(());
    }
    Ok(json!({
        "kind":"billing",
        "metric":"credits",
        "label":"Balance",
        "remaining":number_json(remaining),
        "currency":currency,
        "showMeter":false
    }))
}

fn parse_mistral_vibe(data: &Value) -> Result<Value, ()> {
    let json_data = data
        .as_array()
        .and_then(|array| array.first())
        .and_then(|entry| entry.get("result"))
        .and_then(|result| result.get("data"))
        .and_then(|data| data.get("json"))
        .ok_or(())?;
    let percentage = strict_json_number(json_data.get("usage_percentage")).ok_or(())?;
    if !(0.0..=100.0).contains(&percentage) {
        return Err(());
    }
    Ok(json!({
        "kind":"monthly",
        "label":"Included Vibe Code",
        "usedPercent":number_json(percentage),
        "resetsAt":mistral_reset_time(json_data.get("reset_at")),
    }))
}

enum MistralBody {
    Subscription(String),
    Json(Value),
}

#[derive(Clone, Copy)]
struct MistralCredentialLanes<'a> {
    cookie: &'a str,
    console_cookie: &'a str,
    csrf: &'a str,
}

async fn mistral_request(
    http: &ProbeHttp,
    url: &str,
    lanes: MistralCredentialLanes<'_>,
    console_request: bool,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<MistralBody, MistralFailure> {
    let is_subscription = url.ends_with("/subscription");
    let cookie_header = if console_request {
        lanes.console_cookie
    } else {
        lanes.cookie
    };
    let accept = if is_subscription {
        "text/html"
    } else {
        "application/json"
    };
    let mut headers = vec![
        ("accept", String::from(accept)),
        ("accept-language", String::from("en-US,en;q=0.9")),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
        ("cookie", String::from(cookie_header)),
    ];
    if !lanes.csrf.is_empty() {
        headers.push(("x-csrftoken", String::from(lanes.csrf)));
    }
    let task = async {
        if context.cancel.is_cancelled() {
            return Err(MistralFailure::unavailable());
        }
        let response = http
            .send_get(url, &headers, context)
            .await
            .map_err(|_| MistralFailure::unavailable())?;
        if context.cancel.is_cancelled() {
            return Err(MistralFailure::unavailable());
        }
        let status = response.status().as_u16();
        if !(200..=299).contains(&status) {
            let challenge = response
                .headers()
                .get("cf-mitigated")
                .and_then(|value| value.to_str().ok())
                == Some("challenge");
            let failure = if challenge {
                "unavailable"
            } else if (300..=399).contains(&status) {
                "unauthorized"
            } else {
                status_for_http(status)
            };
            return Err(MistralFailure(failure));
        }
        if is_subscription {
            let body = tokio::select! {
                () = context.cancel.cancelled() => return Err(MistralFailure::unavailable()),
                result = response.text() => result.map_err(|_| MistralFailure::unavailable())?,
            };
            Ok(MistralBody::Subscription(body))
        } else {
            ProbeHttp::read_json(response, context)
                .await
                .map(MistralBody::Json)
                .map_err(|_| MistralFailure::unavailable())
        }
    };
    tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| MistralFailure::unavailable())?
}

fn finish_mistral_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("mistral"));
            }
        }
    }
    row
}

fn mistral_row(status: &str, updated_at: &str, windows: Vec<Value>) -> Value {
    let normalized = limitscore_rs::port::normalize_limit_provider(json!({
        "provider":"mistral",
        "source":"web",
        "status":status,
        "updatedAt":updated_at,
        "windows":windows,
    }))
    .expect("internally constructed mistral row must normalize");
    finish_mistral_row(normalized)
}

async fn fetch_mistral(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    config: MistralProbeConfig,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let cookie = mistral_cookie(&env, &request.config);
    if cookie.is_empty() {
        return ProbeOutcome::Rows(vec![mistral_row("notConfigured", &updated_at, Vec::new())]);
    }
    let (csrf, console_cookie) = mistral_cookie_parts(&cookie);
    let subscription_url = format!("{}/subscription", config.admin_origin);
    let credits_url = format!("{}/api/billing/credits", config.admin_origin);
    let probe = async {
        let lanes = MistralCredentialLanes {
            cookie: &cookie,
            console_cookie: &console_cookie,
            csrf: &csrf,
        };
        let subscription = mistral_request(
            &http,
            &subscription_url,
            lanes,
            false,
            &context,
            config.request_timeout_ms,
        );
        let credits = mistral_request(
            &http,
            &credits_url,
            lanes,
            false,
            &context,
            config.request_timeout_ms,
        );
        let (subscription, credits) = tokio::join!(subscription, credits);
        let mut windows = Vec::new();
        let mut failures = Vec::new();
        match subscription.and_then(|body| match body {
            MistralBody::Subscription(text) => {
                parse_mistral_subscription(&text).map_err(|_| MistralFailure::unavailable())
            }
            MistralBody::Json(_) => Err(MistralFailure::unavailable()),
        }) {
            Ok(parsed) => windows.extend(parsed),
            Err(error) => failures.push(error),
        }
        match credits.and_then(|body| match body {
            MistralBody::Json(value) => {
                parse_mistral_credits(&value).map_err(|_| MistralFailure::unavailable())
            }
            MistralBody::Subscription(_) => Err(MistralFailure::unavailable()),
        }) {
            Ok(parsed) => windows.push(parsed),
            Err(error) => failures.push(error),
        }

        if !csrf.is_empty()
            && !windows.iter().any(|window| {
                window.get("label").and_then(Value::as_str) == Some("Included Vibe Code")
            })
        {
            match mistral_request(
                &http,
                &config.vibe_url,
                lanes,
                true,
                &context,
                config.request_timeout_ms,
            )
            .await
            .and_then(|body| match body {
                MistralBody::Json(value) => {
                    parse_mistral_vibe(&value).map_err(|_| MistralFailure::unavailable())
                }
                MistralBody::Subscription(_) => Err(MistralFailure::unavailable()),
            }) {
                Ok(window) => windows.push(window),
                Err(error) => failures.push(error),
            }
        }
        if context.cancel.is_cancelled() {
            return Err(MistralFailure::unavailable());
        }
        if windows.is_empty() {
            let failure = failures
                .iter()
                .copied()
                .find(|failure| failure.status() == "unauthorized")
                .or_else(|| {
                    failures
                        .iter()
                        .copied()
                        .find(|failure| failure.status() == "sourceRateLimited")
                })
                .or_else(|| failures.first().copied())
                .unwrap_or_else(MistralFailure::unavailable);
            return Err(failure);
        }
        Ok(windows)
    };
    let probe = tokio::time::timeout(
        tokio::time::Duration::from_millis(config.fetch_timeout_ms),
        probe,
    )
    .await;
    match probe {
        Ok(Ok(windows)) => ProbeOutcome::Rows(vec![mistral_row("ok", &updated_at, windows)]),
        Ok(Err(error)) => {
            ProbeOutcome::Rows(vec![mistral_row(error.status(), &updated_at, Vec::new())])
        }
        Err(_) => ProbeOutcome::Rows(vec![mistral_row("unavailable", &updated_at, Vec::new())]),
    }
}

// ----- WorkBuddy -----

pub fn workbuddy_registry(
    env: HashMap<String, String>,
    cn_endpoint: String,
    ai_endpoint: String,
) -> LimitsFetcherRegistry {
    workbuddy_registry_with_timeout(env, cn_endpoint, ai_endpoint, WORKBUDDY_FETCH_TIMEOUT_MS)
}

pub fn workbuddy_registry_with_timeout(
    env: HashMap<String, String>,
    cn_endpoint: String,
    ai_endpoint: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let cn_endpoint = cn_endpoint.clone();
        let ai_endpoint = ai_endpoint.clone();
        Box::pin(async move {
            fetch_workbuddy(
                request,
                context,
                env,
                http,
                WorkbuddyProbeConfig {
                    cn_endpoint,
                    ai_endpoint,
                    fetch_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("workbuddy", fetcher)])
}

struct WorkbuddyProbeConfig {
    cn_endpoint: String,
    ai_endpoint: String,
    fetch_timeout_ms: u64,
}

#[derive(Clone, Copy)]
enum WorkbuddyFailure {
    Unauthorized,
    SourceRateLimited,
    Unavailable,
    Error,
    NotFound,
}

impl WorkbuddyFailure {
    fn status(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::SourceRateLimited => "sourceRateLimited",
            Self::Unavailable => "unavailable",
            Self::Error | Self::NotFound => "error",
        }
    }
}

fn workbuddy_clean_str(text: &str) -> String {
    clean_secret(Some(text)).unwrap_or_default()
}

fn workbuddy_clean(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(workbuddy_clean_str)
        .unwrap_or_default()
}

fn workbuddy_first_setting(
    config: &Value,
    env: &HashMap<String, String>,
    key: &str,
    env_names: &[&str],
) -> String {
    let explicit = workbuddy_clean(config.get(key));
    if !explicit.is_empty() {
        return explicit;
    }
    for name in env_names {
        let value = env
            .get(*name)
            .map(String::as_str)
            .map(workbuddy_clean_str)
            .unwrap_or_default();
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

fn strip_workbuddy_auth_prefixes(text: &str) -> String {
    let mut rest = text;
    let lower = rest.to_lowercase();
    if lower.starts_with("authorization") {
        let mut index = "authorization".len();
        while rest[index..].chars().next().is_some_and(js_whitespace) {
            index += rest[index..].chars().next().expect("char").len_utf8();
        }
        if rest[index..].starts_with(':') {
            index += 1;
            while rest[index..].chars().next().is_some_and(js_whitespace) {
                index += rest[index..].chars().next().expect("char").len_utf8();
            }
            rest = &rest[index..];
        }
    }
    let lower = rest.to_lowercase();
    if lower.starts_with("bearer") {
        let mut index = "bearer".len();
        let mut count = 0usize;
        while rest[index..].chars().next().is_some_and(js_whitespace) {
            count += 1;
            index += rest[index..].chars().next().expect("char").len_utf8();
        }
        if count > 0 {
            rest = &rest[index..];
        }
    }
    trim_js(rest).to_string()
}

fn workbuddy_token(config: &Value, env: &HashMap<String, String>) -> String {
    strip_workbuddy_auth_prefixes(&workbuddy_first_setting(
        config,
        env,
        "workbuddyAccessToken",
        &[
            "TOKEN_MONITOR_WORKBUDDY_ACCESS_TOKEN",
            "WORKBUDDY_ACCESS_TOKEN",
        ],
    ))
}

fn workbuddy_user_id(config: &Value, env: &HashMap<String, String>) -> String {
    workbuddy_first_setting(
        config,
        env,
        "workbuddyUserId",
        &["TOKEN_MONITOR_WORKBUDDY_USER_ID", "WORKBUDDY_USER_ID"],
    )
}

fn workbuddy_enterprise_id(config: &Value, env: &HashMap<String, String>) -> String {
    workbuddy_first_setting(
        config,
        env,
        "workbuddyEnterpriseId",
        &[
            "TOKEN_MONITOR_WORKBUDDY_ENTERPRISE_ID",
            "WORKBUDDY_ENTERPRISE_ID",
        ],
    )
}

fn workbuddy_domain(config: &Value, env: &HashMap<String, String>) -> String {
    workbuddy_first_setting(
        config,
        env,
        "workbuddyDomain",
        &["TOKEN_MONITOR_WORKBUDDY_DOMAIN", "WORKBUDDY_DOMAIN"],
    )
}

fn workbuddy_department_info(config: &Value, env: &HashMap<String, String>) -> String {
    workbuddy_first_setting(
        config,
        env,
        "workbuddyDepartmentInfo",
        &[
            "TOKEN_MONITOR_WORKBUDDY_DEPARTMENT_INFO",
            "WORKBUDDY_DEPARTMENT_INFO",
        ],
    )
}

fn workbuddy_locale(config: &Value, env: &HashMap<String, String>) -> String {
    let value = workbuddy_first_setting(
        config,
        env,
        "workbuddyLocale",
        &["TOKEN_MONITOR_WORKBUDDY_LOCALE", "WORKBUDDY_LOCALE"],
    )
    .to_lowercase();
    if value.starts_with("en") {
        String::from("en")
    } else if value.starts_with("zh") {
        String::from("zh")
    } else {
        String::new()
    }
}

fn workbuddy_realm(config: &Value) -> String {
    let Some(value) = config.get("workbuddyRealm") else {
        return String::from("cn");
    };
    if !jssemantics::truthy(value) {
        return String::from("cn");
    }
    value.as_str().unwrap_or("\0invalid").to_string()
}

fn workbuddy_domain_matches_realm(domain: &str, realm: &str) -> bool {
    let value = workbuddy_clean_str(domain).to_lowercase();
    if value.is_empty() {
        return true;
    }
    let ai = value == "www.workbuddy.ai" || value == "workbuddy.ai";
    let international = ai
        || value.ends_with(".workbuddy.ai")
        || value == "codebuddy.ai"
        || value.ends_with(".codebuddy.ai");
    if realm == "ai" {
        ai
    } else {
        realm == "cn" && !international
    }
}

fn workbuddy_account_key(
    token: &str,
    user_id: &str,
    enterprise_id: &str,
    identity: &str,
    realm: &str,
) -> String {
    let prefix = if realm == "ai" { "ai:" } else { "" };
    if !enterprise_id.is_empty() && !user_id.is_empty() {
        hash_key(&[
            "workbuddy",
            &format!("{prefix}enterprise:{enterprise_id}:{user_id}"),
        ])
    } else if !user_id.is_empty() {
        hash_key(&["workbuddy", &format!("{prefix}user:{user_id}")])
    } else if !identity.is_empty() {
        hash_key(&["workbuddy", &format!("{prefix}account:{identity}")])
    } else {
        hash_key(&[
            "workbuddy",
            &format!(
                "{prefix}{}",
                if token.is_empty() {
                    String::from("local-app")
                } else {
                    format!("token:{token}")
                }
            ),
        ])
    }
}

fn workbuddy_number_or_null(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if let Some(number) = value.as_f64() {
        return number.is_finite().then_some(number);
    }
    let text = value.as_str()?;
    if text.trim().is_empty() {
        return None;
    }
    let parsed = jssemantics::to_number(value);
    parsed.is_finite().then_some(parsed)
}

fn workbuddy_pick_value<'a>(source: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    let source = source.filter(|value| value.is_object())?;
    for key in keys {
        if let Some(value) = source.get(*key)
            && !value.is_null()
            && !value.as_str().is_some_and(str::is_empty)
        {
            return Some(value);
        }
    }
    None
}

fn workbuddy_account_identity(source: Option<&Value>) -> String {
    trim_js(
        &workbuddy_pick_value(
            source,
            &[
                "AccountId",
                "accountId",
                "UserId",
                "userId",
                "Uid",
                "uid",
                "TenantId",
                "tenantId",
            ],
        )
        .map(jssemantics::string_convert)
        .unwrap_or_default(),
    )
    .to_string()
}

fn workbuddy_pick_array<'a>(source: &'a Value, paths: &[&[&str]]) -> Option<&'a [Value]> {
    for path in paths {
        let mut value = source;
        for key in *path {
            value = value.get(*key)?;
        }
        if let Some(array) = value.as_array() {
            return Some(array);
        }
    }
    None
}

struct WorkbuddyUsage {
    remaining: Option<f64>,
    account_id: String,
    window: Option<Value>,
}

fn parse_workbuddy_personal_usage(body: &Value) -> Result<WorkbuddyUsage, ()> {
    let resources = workbuddy_pick_array(
        body,
        &[
            &["data", "Accounts"],
            &["data", "data", "Accounts"],
            &["Accounts"],
            &["data", "Response", "Data", "Accounts"],
            &["data", "data", "Response", "Data", "Accounts"],
            &["Response", "Data", "Accounts"],
            &["data", "response", "data", "accounts"],
            &["response", "data", "accounts"],
        ],
    )
    .ok_or(())?;
    let account_id = resources
        .iter()
        .map(|resource| workbuddy_account_identity(Some(resource)))
        .find(|identity| !identity.is_empty())
        .unwrap_or_default();
    let (mut used, mut limit, mut remaining) = (0.0, 0.0, 0.0);
    let (mut valid, mut candidate) = (0usize, 0usize);
    for resource in resources {
        if !resource.is_object() {
            candidate += 1;
            continue;
        }
        let status =
            workbuddy_number_or_null(workbuddy_pick_value(Some(resource), &["Status", "status"]));
        if status.is_some_and(|value| value != 0.0) {
            continue;
        }
        candidate += 1;
        let total = workbuddy_number_or_null(workbuddy_pick_value(
            Some(resource),
            &["CycleCapacitySizePrecise", "cycleCapacitySizePrecise"],
        ));
        let left = workbuddy_number_or_null(workbuddy_pick_value(
            Some(resource),
            &["CycleCapacityRemainPrecise", "cycleCapacityRemainPrecise"],
        ));
        let (Some(total), Some(left)) = (total, left) else {
            continue;
        };
        if total < 0.0 || left < 0.0 {
            continue;
        }
        let safe_remaining = total.min(left);
        let reported = workbuddy_number_or_null(workbuddy_pick_value(
            Some(resource),
            &["CycleCapacityUsedPrecise", "cycleCapacityUsedPrecise"],
        ));
        let safe_used = reported.map_or((total - safe_remaining).max(0.0), |value| {
            value.max(0.0).min(total)
        });
        limit += total;
        remaining += safe_remaining;
        used += safe_used;
        valid += 1;
    }
    if candidate > valid {
        return Err(());
    }
    if valid == 0 {
        return Ok(WorkbuddyUsage {
            remaining: Some(0.0),
            account_id,
            window: None,
        });
    }
    let used_percent = (limit > 0.0).then_some(used / limit * 100.0);
    Ok(WorkbuddyUsage {
        remaining: Some(remaining),
        account_id,
        window: Some(json!({
            "kind":"billing",
            "label":"Credits",
            "metric":"credits",
            "currency":"CREDITS",
            "used":number_json(used),
            "limit":number_json(limit),
            "remaining":number_json(remaining),
            "usedPercent":optional_number_json(used_percent),
            "resetsAt":null,
            "showMeter":used_percent.is_some()
        })),
    })
}

fn workbuddy_to_iso(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if value.is_null() || value.as_str().is_some_and(str::is_empty) {
        return None;
    }
    let milliseconds = if value.is_number()
        || value.as_str().is_some_and(|text| {
            text.trim().chars().all(|char| char.is_ascii_digit()) && !text.trim().is_empty()
        }) {
        jssemantics::to_number(value)
    } else {
        let text = jssemantics::string_convert(value);
        jssemantics::parse_lenient_date_ms(&text)? as f64
    };
    milliseconds
        .is_finite()
        .then(|| notion_reset_iso(milliseconds).ok())?
}

fn parse_workbuddy_enterprise_usage(body: &Value) -> Result<WorkbuddyUsage, ()> {
    let usage = [
        body.get("data").and_then(|data| data.get("data")),
        body.get("data"),
        body.get("Data"),
        Some(body),
    ]
    .into_iter()
    .flatten()
    .find(|value| value.is_object())
    .ok_or(())?;
    let limit = workbuddy_number_or_null(workbuddy_pick_value(
        Some(usage),
        &["limitNum", "limit_num"],
    ))
    .ok_or(())?;
    if limit < 0.0 && limit != -1.0 {
        return Err(());
    }
    let used = workbuddy_number_or_null(workbuddy_pick_value(
        Some(usage),
        &["credit", "used", "usedNum", "used_num"],
    ))
    .ok_or(())?;
    if used < 0.0 {
        return Err(());
    }
    let resets_at = workbuddy_to_iso(workbuddy_pick_value(
        Some(usage),
        &["cycleResetTime", "cycle_reset_time"],
    ));
    let account_id = workbuddy_account_identity(Some(usage));
    if limit == -1.0 {
        return Ok(WorkbuddyUsage {
            remaining: None,
            account_id,
            window: Some(json!({
                "kind":"billing","label":"Credits","metric":"credits","currency":"CREDITS",
                "used":number_json(used),"detail":"unlimited","resetsAt":resets_at.map_or(Value::Null,Value::String),"showMeter":false
            })),
        });
    }
    let safe_limit = limit.max(0.0);
    let remaining = (safe_limit - used).max(0.0);
    Ok(WorkbuddyUsage {
        remaining: Some(remaining),
        account_id,
        window: Some(json!({
            "kind":"billing","label":"Credits","metric":"credits","currency":"CREDITS",
            "used":number_json(used),"limit":number_json(safe_limit),"remaining":number_json(remaining),
            "usedPercent":if safe_limit > 0.0 { number_json(used / safe_limit * 100.0) } else { Value::Null },
            "resetsAt":resets_at.map_or(Value::Null,Value::String),"showMeter":safe_limit > 0.0
        })),
    })
}

fn workbuddy_http_status(status: u16) -> WorkbuddyFailure {
    match status {
        401 | 403 => WorkbuddyFailure::Unauthorized,
        429 => WorkbuddyFailure::SourceRateLimited,
        408 | 500..=599 => WorkbuddyFailure::Unavailable,
        404 => WorkbuddyFailure::NotFound,
        _ => WorkbuddyFailure::Error,
    }
}

fn workbuddy_application_status(code: Option<f64>) -> WorkbuddyFailure {
    match code {
        Some(401.0) | Some(403.0) => WorkbuddyFailure::Unauthorized,
        Some(429.0) => WorkbuddyFailure::SourceRateLimited,
        Some(value) if value == 408.0 || value >= 500.0 => WorkbuddyFailure::Unavailable,
        _ => WorkbuddyFailure::Error,
    }
}

fn workbuddy_format_datetime(ms: i64) -> String {
    let zoned = jiff::Timestamp::from_millisecond(ms)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_zoned(jiff::tz::TimeZone::system());
    let datetime = zoned.datetime();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        datetime.year(),
        datetime.month(),
        datetime.day(),
        datetime.hour(),
        datetime.minute(),
        datetime.second()
    )
}

fn workbuddy_headers(
    token: &str,
    user_id: &str,
    enterprise_id: &str,
    locale: &str,
    domain: &str,
    department_info: &str,
) -> Option<Vec<(&'static str, Vec<u8>)>> {
    let mut headers = vec![
        ("accept", b"application/json".to_vec()),
        ("content-type", b"application/json".to_vec()),
    ];
    if !token.is_empty() {
        headers.push(("authorization", js_byte_string(&format!("Bearer {token}"))?));
    }
    if !user_id.is_empty() {
        headers.push(("x-user-id", js_byte_string(user_id)?));
    }
    if !enterprise_id.is_empty() {
        headers.push(("x-enterprise-id", js_byte_string(enterprise_id)?));
        headers.push(("x-tenant-id", js_byte_string(enterprise_id)?));
    }
    if !domain.is_empty() {
        headers.push(("x-domain", js_byte_string(domain)?));
    }
    if !department_info.is_empty()
        && department_info
            .bytes()
            .all(|byte| (0x20..=0x7e).contains(&byte))
    {
        headers.push(("x-department-info", department_info.as_bytes().to_vec()));
    }
    if !locale.is_empty() {
        headers.push(("accept-language", locale.as_bytes().to_vec()));
    }
    Some(headers)
}

async fn workbuddy_fetch_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, Vec<u8>)],
    body: String,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, WorkbuddyFailure> {
    if context.cancel.is_cancelled() {
        return Err(WorkbuddyFailure::Unavailable);
    }
    let task = async {
        let response = http
            .send_post_json_byte_headers(url, headers, body, context)
            .await
            .map_err(|_| WorkbuddyFailure::Unavailable)?;
        let status = response.status().as_u16();
        let text = tokio::select! {
            () = context.cancel.cancelled() => return Err(WorkbuddyFailure::Unavailable),
            result = response.text() => result.map_err(|_| WorkbuddyFailure::Unavailable)?,
        };
        let body = serde_json::from_str::<Value>(&text).ok();
        if !(200..=299).contains(&status) {
            return Err(if (300..=399).contains(&status) {
                WorkbuddyFailure::Unavailable
            } else {
                workbuddy_http_status(status)
            });
        }
        if let Some(object) = body.as_ref().and_then(Value::as_object)
            && object.contains_key("code")
        {
            let code = workbuddy_number_or_null(object.get("code"));
            if code != Some(0.0) && code != Some(200.0) {
                return Err(workbuddy_application_status(code));
            }
        }
        Ok(body.unwrap_or(Value::Null))
    };
    if context.cancel.is_cancelled() {
        return Err(WorkbuddyFailure::Unavailable);
    }
    tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| WorkbuddyFailure::Unavailable)?
}

fn workbuddy_row(
    status: &str,
    updated_at: &str,
    realm: &str,
    account_key: &str,
    enterprise: bool,
    windows: Vec<Value>,
    balance: Option<Value>,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("workbuddy"));
    input.insert(String::from("region"), json!(realm));
    input.insert(String::from("source"), json!("api"));
    input.insert(String::from("sourceDetail"), json!("unknown"));
    input.insert(String::from("accountKey"), json!(account_key));
    input.insert(String::from("accountName"), json!(""));
    input.insert(String::from("accountEmail"), json!(""));
    input.insert(
        String::from("accountLabel"),
        json!(if enterprise { "Enterprise" } else { "Personal" }),
    );
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows));
    input.insert(String::from("status"), json!(status));
    if let Some(balance) = balance {
        input.insert(String::from("balance"), balance);
    }
    let normalized = limitscore_rs::port::normalize_limit_provider(Value::Object(input))
        .expect("internally constructed workbuddy row must normalize");
    finish_workbuddy_row(normalized)
}

fn finish_workbuddy_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("workbuddy"));
            }
        }
    }
    row
}

fn workbuddy_paths(realm: &str, enterprise: bool) -> Vec<String> {
    let path = if enterprise {
        WORKBUDDY_ENTERPRISE_PATH
    } else {
        WORKBUDDY_PERSONAL_PATH
    };
    if realm == "ai" {
        vec![String::from(&path[3..]), String::from(path)]
    } else {
        vec![String::from(path)]
    }
}

fn workbuddy_scope_matches(config: &Value, key: &str) -> bool {
    let Some(scope) = config
        .get("limitRefreshScope")
        .filter(|scope| scope.get("provider").and_then(Value::as_str) == Some("workbuddy"))
    else {
        return true;
    };
    let targeted = scope.get("accountId").is_some_and(jssemantics::truthy)
        || scope.get("accountKey").is_some_and(jssemantics::truthy);
    let names_only = [
        "accountName",
        "accountEmail",
        "accountLabel",
        "name",
        "email",
        "managedAccountId",
        "id",
    ]
    .iter()
    .any(|field| scope.get(*field).is_some_and(jssemantics::truthy));
    if !targeted && !names_only {
        return true;
    }
    let account_id = workbuddy_clean(scope.get("accountId"));
    let account_key = workbuddy_clean(scope.get("accountKey"));
    if account_id.is_empty() && account_key.is_empty() {
        return false;
    }
    (!scope.get("accountId").is_some_and(jssemantics::truthy) || account_id.is_empty())
        && (!scope.get("accountKey").is_some_and(jssemantics::truthy) || account_key == key)
}

fn workbuddy_removals(rows: &[Value], config: &Value, scoped: bool) -> Vec<Value> {
    if scoped
        || config
            .get("workbuddyDesktopSessionEnabled")
            .is_some_and(jssemantics::truthy)
    {
        return Vec::new();
    }
    let represented: std::collections::HashSet<&str> = rows
        .iter()
        .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
        .collect();
    config
        .get("previousLimits")
        .and_then(|previous| previous.get("providers"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|previous| {
            previous.get("provider").and_then(Value::as_str) == Some("workbuddy")
                && previous.get("accountKey").is_some_and(jssemantics::truthy)
                && !represented.contains(
                    previous
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                )
                && previous.get("sourceDetail").and_then(Value::as_str) == Some("unknown")
        })
        .map(|previous| {
            json!({
                "provider":"workbuddy",
                "accountKey":previous.get("accountKey").cloned().unwrap_or(Value::Null),
                "removed":true
            })
        })
        .collect()
}

async fn fetch_workbuddy(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    config: WorkbuddyProbeConfig,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let token = workbuddy_token(&request.config, &env);
    let user_id = workbuddy_user_id(&request.config, &env);
    let enterprise_id = workbuddy_enterprise_id(&request.config, &env);
    let domain = workbuddy_domain(&request.config, &env);
    let department_info = workbuddy_department_info(&request.config, &env);
    let locale = workbuddy_locale(&request.config, &env);
    let realm = workbuddy_realm(&request.config);
    let enterprise = !enterprise_id.is_empty();
    let initial_key = workbuddy_account_key(&token, &user_id, &enterprise_id, "", &realm);
    let scoped = request
        .config
        .get("limitRefreshScope")
        .is_some_and(|scope| {
            scope.get("provider").and_then(Value::as_str) == Some("workbuddy")
                && (scope.get("accountId").is_some_and(jssemantics::truthy)
                    || scope.get("accountKey").is_some_and(jssemantics::truthy)
                    || [
                        "accountName",
                        "accountEmail",
                        "accountLabel",
                        "name",
                        "email",
                        "managedAccountId",
                        "id",
                    ]
                    .iter()
                    .any(|field| scope.get(*field).is_some_and(jssemantics::truthy)))
        });
    if !workbuddy_scope_matches(&request.config, &initial_key) {
        return ProbeOutcome::Rows(Vec::new());
    }
    let make_error = |status: &str| {
        workbuddy_row(
            status,
            &updated_at,
            &realm,
            &initial_key,
            enterprise,
            Vec::new(),
            None,
        )
    };
    let finish_rows = |row: Value| {
        let rows = vec![row];
        let mut out = rows.clone();
        out.extend(workbuddy_removals(&rows, &request.config, scoped));
        ProbeOutcome::Rows(out)
    };
    if context.cancel.is_cancelled() {
        return finish_rows(make_error("unavailable"));
    }
    if token.is_empty() {
        return finish_rows(make_error("notConfigured"));
    }
    if !matches!(realm.as_str(), "cn" | "ai") || !workbuddy_domain_matches_realm(&domain, &realm) {
        return finish_rows(make_error("unavailable"));
    }
    let Some(headers) = workbuddy_headers(
        &workbuddy_clean_str(&token),
        &user_id,
        &enterprise_id,
        &locale,
        &domain,
        &department_info,
    ) else {
        return finish_rows(make_error("unavailable"));
    };
    let body = if enterprise {
        String::from("{}")
    } else {
        let now_ms = wall_now_ms() as i64;
        json!({
            "PageNumber":1,
            "PageSize":100,
            "ProductCode":"p_tcaca",
            "Status":[0,3],
            "PackageEndTimeRangeBegin":workbuddy_format_datetime(now_ms),
            "PackageEndTimeRangeEnd":workbuddy_format_datetime(now_ms + WORKBUDDY_PERSONAL_RANGE_MS)
        })
        .to_string()
    };
    let endpoint = if realm == "ai" {
        &config.ai_endpoint
    } else {
        &config.cn_endpoint
    };
    let paths = workbuddy_paths(&realm, enterprise);
    let mut result = Err(WorkbuddyFailure::Unavailable);
    for (index, path) in paths.iter().enumerate() {
        result = workbuddy_fetch_json(
            &http,
            &format!("{endpoint}{path}"),
            &headers,
            body.clone(),
            &context,
            config.fetch_timeout_ms,
        )
        .await;
        if !matches!(result, Err(WorkbuddyFailure::NotFound)) || index + 1 == paths.len() {
            break;
        }
    }
    let body = match result {
        Ok(body) => body,
        Err(error) => return finish_rows(make_error(error.status())),
    };
    let usage = if enterprise {
        parse_workbuddy_enterprise_usage(&body)
    } else {
        parse_workbuddy_personal_usage(&body)
    };
    let Ok(usage) = usage else {
        return finish_rows(make_error("unavailable"));
    };
    let final_key = if user_id.is_empty() {
        workbuddy_account_key(&token, &user_id, &enterprise_id, &usage.account_id, &realm)
    } else {
        initial_key.clone()
    };
    let has_window = usage.window.is_some();
    let windows = usage.window.into_iter().collect::<Vec<_>>();
    let balance = has_window.then(
        || json!({"amount":usage.remaining.map_or(Value::Null,number_json),"currency":"CREDITS"}),
    );
    finish_rows(workbuddy_row(
        "ok",
        &updated_at,
        &realm,
        &final_key,
        enterprise,
        windows,
        balance,
    ))
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constants above; this is not a user-facing override.
pub fn kimi_registry(
    env: HashMap<String, String>,
    code_usages_url: String,
    web_usages_url: String,
    membership_stats_url: String,
) -> LimitsFetcherRegistry {
    kimi_registry_with_timeouts(
        env,
        code_usages_url,
        web_usages_url,
        membership_stats_url,
        KIMI_FETCH_TIMEOUT_MS,
        KIMI_MEMBERSHIP_GRACE_MS,
    )
}

pub fn kimi_registry_with_timeouts(
    env: HashMap<String, String>,
    code_usages_url: String,
    web_usages_url: String,
    membership_stats_url: String,
    fetch_timeout_ms: u64,
    membership_grace_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let code_usages_url = code_usages_url.clone();
        let web_usages_url = web_usages_url.clone();
        let membership_stats_url = membership_stats_url.clone();
        Box::pin(async move {
            fetch_kimi(
                request,
                context,
                env,
                http,
                KimiProbeConfig {
                    code_usages_url,
                    web_usages_url,
                    membership_stats_url,
                    fetch_timeout_ms,
                    membership_grace_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("kimi", fetcher)])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constants above; this is not a user-facing override.
pub fn deepseek_registry(
    env: HashMap<String, String>,
    balance_url: String,
    console_cost_url: String,
) -> LimitsFetcherRegistry {
    deepseek_registry_with_timeout(
        env,
        balance_url,
        console_cost_url,
        DEEPSEEK_FETCH_TIMEOUT_MS,
    )
}

pub fn deepseek_registry_with_timeout(
    env: HashMap<String, String>,
    balance_url: String,
    console_cost_url: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let console_cache = Arc::new(std::sync::Mutex::new(
        HashMap::<String, DeepseekConsoleCache>::new(),
    ));
    let history_lock = Arc::new(std::sync::Mutex::new(()));
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let console_cache = console_cache.clone();
        let history_lock = history_lock.clone();
        let balance_url = balance_url.clone();
        let console_cost_url = console_cost_url.clone();
        Box::pin(async move {
            fetch_deepseek(
                request,
                context,
                env,
                http,
                console_cache,
                history_lock,
                DeepseekProbeConfig {
                    balance_url,
                    console_cost_url,
                    fetch_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("deepseek", fetcher)])
}

struct DeepseekProbeConfig {
    balance_url: String,
    console_cost_url: String,
    fetch_timeout_ms: u64,
}

struct KimiProbeConfig {
    code_usages_url: String,
    web_usages_url: String,
    membership_stats_url: String,
    fetch_timeout_ms: u64,
    membership_grace_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KimiFailure {
    status: &'static str,
}

impl KimiFailure {
    fn unavailable() -> Self {
        Self {
            status: "unavailable",
        }
    }
    fn http(status: u16) -> Self {
        Self {
            status: match status {
                401 | 403 => "unauthorized",
                429 => "sourceRateLimited",
                _ => "unavailable",
            },
        }
    }
}

fn kimi_secret(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .and_then(|text| clean_secret(Some(text)))
        .unwrap_or_default()
}

fn kimi_token(env: &HashMap<String, String>, config: &Value) -> String {
    let explicit = kimi_secret(config.get("kimiApiKey"));
    if !explicit.is_empty() {
        return explicit;
    }
    clean_secret(env.get("KIMI_CODE_API_KEY").map(String::as_str)).unwrap_or_default()
}

fn kimi_simple_fold_eq(char: char, ascii: char) -> bool {
    char == ascii
        || char.to_lowercase().to_string() == ascii.to_string()
        || (ascii == 'k' && char == '\u{212a}')
        || (ascii == 's' && char == '\u{17f}')
}

fn kimi_starts_with_word(text: &str, word: &str) -> Option<usize> {
    let mut index = 0usize;
    for expected in word.chars() {
        let char = text.get(index..)?.chars().next()?;
        if !kimi_simple_fold_eq(char, expected) {
            return None;
        }
        index += char.len_utf8();
    }
    Some(index)
}

fn consume_kimi_regex_whitespace(text: &str, start: usize) -> usize {
    let mut index = start;
    while let Some(char) = text.get(index..).and_then(|rest| rest.chars().next()) {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    index
}

fn strip_kimi_authorization_prefix(text: &str) -> &str {
    let Some(mut index) = kimi_starts_with_word(text, "authorization") else {
        return text;
    };
    index = consume_kimi_regex_whitespace(text, index);
    if text.get(index..).is_none_or(|rest| !rest.starts_with(':')) {
        return text;
    }
    index += 1;
    index = consume_kimi_regex_whitespace(text, index);
    &text[index..]
}

fn strip_kimi_bearer_prefix(text: &str) -> &str {
    let Some(mut index) = kimi_starts_with_word(text, "bearer") else {
        return text;
    };
    let whitespace_start = index;
    index = consume_kimi_regex_whitespace(text, index);
    if index == whitespace_start {
        text
    } else {
        &text[index..]
    }
}

fn kimi_cookie_prefix_or_curl(text: &str) -> bool {
    if let Some(mut index) = kimi_starts_with_word(text, "cookie") {
        index = consume_kimi_regex_whitespace(text, index);
        if text.get(index..).is_some_and(|rest| rest.starts_with(':')) {
            return true;
        }
    }
    if let Some(mut index) = kimi_starts_with_word(text, "curl") {
        index = consume_kimi_regex_whitespace(text, index);
        return index != "curl".len();
    }
    false
}

fn kimi_storage_token(text: &str) -> Option<String> {
    let mut index = kimi_starts_with_word(text, "access_token")?;
    index = consume_kimi_regex_whitespace(text, index);
    if !text.get(index..)?.starts_with('=') {
        return None;
    }
    index += 1;
    index = consume_kimi_regex_whitespace(text, index);
    let token = &text[index..];
    if token.is_empty()
        || token
            .chars()
            .any(|char| char == ';' || char == '\'' || char == '"' || js_whitespace(char))
    {
        return None;
    }
    Some(trim_js(token).to_string())
}

fn kimi_auth_cookie_token(text: &str) -> Option<String> {
    let mut candidates = vec![0usize];
    for (index, char) in text.char_indices() {
        if char == ';' || js_whitespace(char) {
            candidates.push(index + char.len_utf8());
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    for start in candidates {
        let Some(mut index) = kimi_starts_with_word(&text[start..], "kimi-auth") else {
            continue;
        };
        index += start;
        if !text.get(index..).is_some_and(|rest| rest.starts_with('=')) {
            continue;
        }
        index += 1;
        let tail = &text[index..];
        let mut end = tail.len();
        for (relative, char) in tail.char_indices() {
            if char == ';' || char == '\'' || char == '"' || js_whitespace(char) {
                end = relative;
                break;
            }
        }
        let token = &tail[..end];
        if !token.is_empty() {
            return Some(trim_js(token).to_string());
        }
    }
    None
}

fn normalize_kimi_web_token_value(value: Option<&Value>) -> String {
    let Some(raw) = value
        .and_then(Value::as_str)
        .and_then(|text| clean_secret(Some(text)))
    else {
        return String::new();
    };
    let stripped = trim_js(strip_kimi_bearer_prefix(strip_kimi_authorization_prefix(
        &raw,
    )));
    if stripped.is_empty() {
        return String::new();
    }
    if let Some(token) = kimi_storage_token(stripped) {
        return trim_js(&token).to_string();
    }
    if let Some(token) = kimi_auth_cookie_token(stripped) {
        return trim_js(&token).to_string();
    }
    if kimi_cookie_prefix_or_curl(stripped) || stripped.contains(';') {
        return String::new();
    }
    String::from(stripped)
}

fn kimi_web_token(env: &HashMap<String, String>, config: &Value) -> String {
    let explicit = normalize_kimi_web_token_value(config.get("kimiWebAccessToken"));
    if !explicit.is_empty() {
        return explicit;
    }
    for name in ["KIMI_AUTH_TOKEN", "KIMI_MANUAL_COOKIE"] {
        let token = normalize_kimi_web_token_value(
            env.get(name)
                .map(|value| Value::String(value.clone()))
                .as_ref(),
        );
        if !token.is_empty() {
            return token;
        }
    }
    String::new()
}

fn kimi_number_or_null(value: Option<&Value>) -> Option<f64> {
    zai_number_or_null(value)
}

fn kimi_pick_number(object: Option<&Value>, keys: &[&str]) -> Option<f64> {
    let object = object?;
    for key in keys {
        if let Some(number) = kimi_number_or_null(object.get(*key)) {
            return Some(number);
        }
    }
    None
}

fn kimi_pick_string<'a>(object: Option<&'a Value>, keys: &[&str]) -> Option<&'a str> {
    let object = object?;
    for key in keys {
        if let Some(text) = object.get(*key).and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            return Some(text);
        }
    }
    None
}

fn kimi_pick_raw<'a>(object: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    let object = object?;
    for key in keys {
        let value = object.get(*key);
        if value.is_some_and(|value| !value.is_null() && value.as_str() != Some("")) {
            return value;
        }
    }
    None
}

fn kimi_first_array<'a>(body: Option<&'a Value>, keys: &[&str]) -> Option<&'a [Value]> {
    for key in keys {
        if let Some(array) = body
            .and_then(|body| body.get(*key))
            .and_then(Value::as_array)
        {
            return Some(array);
        }
    }
    None
}

fn kimi_first_object<'a>(entry: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    for key in keys {
        if let Some(value) = entry.and_then(|entry| entry.get(*key))
            && (value.is_object() || value.is_array())
        {
            return Some(value);
        }
    }
    entry
}

fn kimi_object_at<'a>(body: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    for key in keys {
        if let Some(value) = body.and_then(|body| body.get(*key))
            && value.is_object()
        {
            return Some(value);
        }
    }
    None
}

fn kimi_clamp_percent(value: f64) -> f64 {
    value.clamp(0.0, 100.0)
}

fn kimi_used_percent_from_detail(detail: Option<&Value>) -> Option<f64> {
    const USED: [&str; 9] = [
        "used",
        "usedValue",
        "used_value",
        "usedAmount",
        "used_amount",
        "currentValue",
        "current_value",
        "consumed",
        "consumedValue",
    ];
    const LIMIT: [&str; 10] = [
        "limit",
        "limitValue",
        "limit_value",
        "total",
        "totalValue",
        "total_value",
        "quota",
        "quotaValue",
        "quota_value",
        "max",
    ];
    const REMAINING: [&str; 3] = ["remaining", "remainingValue", "remaining_value"];
    const PERCENT: [&str; 6] = [
        "percent",
        "percentage",
        "usedPercent",
        "used_percent",
        "usagePercentage",
        "usage_percentage",
    ];
    // The JS list has two more limit aliases after max; keeping the complete
    // key order matters when several spellings coexist.
    const LIMIT_EXTRA: [&str; 2] = ["maxValue", "max_value"];
    const CONSUMED_EXTRA: [&str; 1] = ["consumed_value"];
    let mut used_keys = Vec::from(USED);
    used_keys.extend(CONSUMED_EXTRA);
    let mut limit_keys = Vec::from(LIMIT);
    limit_keys.extend(LIMIT_EXTRA);
    let used = kimi_pick_number(detail, &used_keys);
    let limit = kimi_pick_number(detail, &limit_keys);
    if let (Some(used), Some(limit)) = (used, limit)
        && limit > 0.0
    {
        return Some(kimi_clamp_percent(used / limit * 100.0));
    }
    let remaining = kimi_pick_number(detail, &REMAINING);
    if let (Some(limit), Some(remaining)) = (limit, remaining)
        && limit > 0.0
    {
        return Some(kimi_clamp_percent((limit - remaining) / limit * 100.0));
    }
    kimi_pick_number(detail, &PERCENT).map(kimi_clamp_percent)
}

fn kimi_window_minutes(duration: Option<f64>, time_unit: Option<&str>) -> Option<f64> {
    let amount = duration.filter(|amount| *amount > 0.0)?;
    let unit = time_unit.unwrap_or_default().trim().to_uppercase();
    if unit.contains("MIN") {
        Some(amount)
    } else if unit.contains("HOUR") {
        Some(amount * 60.0)
    } else if unit.contains("DAY") {
        Some(amount * 24.0 * 60.0)
    } else if unit.contains("WEEK") {
        Some(amount * 7.0 * 24.0 * 60.0)
    } else if unit.contains("MONTH") {
        Some(amount * 30.0 * 24.0 * 60.0)
    } else {
        None
    }
}

fn kimi_classify_window(minutes: Option<f64>) -> &'static str {
    if minutes.is_some_and(|minutes| minutes <= 6.0 * 60.0) {
        "session"
    } else {
        "weekly"
    }
}

fn kimi_classify_usage_name(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if lower.contains("hour")
        || lower.contains("小时")
        || lower.contains("時間")
        || lower.contains("시간")
    {
        "session"
    } else {
        "weekly"
    }
}

fn kimi_kind_label(kind: &str) -> &'static str {
    if kind == "session" {
        "5-hour"
    } else {
        "Weekly"
    }
}

#[derive(Clone)]
struct KimiWindowDraft {
    kind: &'static str,
    label: String,
    used_percent: f64,
    window_minutes: Option<f64>,
    resets_at: Option<String>,
    detail: String,
}

impl KimiWindowDraft {
    fn as_value(&self) -> Value {
        let mut object = Map::new();
        object.insert(String::from("kind"), json!(self.kind));
        object.insert(String::from("label"), json!(self.label));
        object.insert(String::from("usedPercent"), number_json(self.used_percent));
        object.insert(
            String::from("remainingPercent"),
            number_json(kimi_clamp_percent(100.0 - self.used_percent)),
        );
        if let Some(minutes) = self.window_minutes {
            object.insert(String::from("windowMinutes"), number_json(minutes));
        }
        if let Some(resets_at) = &self.resets_at {
            object.insert(String::from("resetsAt"), json!(resets_at));
        }
        if !self.detail.is_empty() {
            object.insert(String::from("detail"), json!(self.detail));
        }
        object.insert(String::from("showMeter"), json!(true));
        Value::Object(object)
    }
}

fn kimi_entry_draft(entry: &Value) -> Option<KimiWindowDraft> {
    const DETAIL: [&str; 3] = ["detail", "usage", "quota"];
    const WINDOW: [&str; 6] = [
        "window",
        "period",
        "rateLimit",
        "rate_limit",
        "timeWindow",
        "time_window",
    ];
    const DURATION: [&str; 6] = [
        "duration",
        "windowDuration",
        "window_duration",
        "size",
        "value",
        "length",
    ];
    const UNIT: [&str; 5] = ["timeUnit", "time_unit", "unit", "windowUnit", "window_unit"];
    const RESET: [&str; 4] = ["resetTime", "reset_time", "resetAt", "reset_at"];
    let detail = kimi_first_object(Some(entry), &DETAIL);
    let used_percent = kimi_used_percent_from_detail(detail)?;
    let window = kimi_first_object(Some(entry), &WINDOW);
    let duration = kimi_pick_number(window, &DURATION);
    let time_unit = kimi_pick_string(window, &UNIT);
    let reset = kimi_pick_raw(detail, &RESET).or_else(|| kimi_pick_raw(window, &RESET));
    Some(KimiWindowDraft {
        kind: "weekly",
        label: String::new(),
        used_percent,
        window_minutes: kimi_window_minutes(duration, time_unit),
        resets_at: zai_to_iso(reset),
        detail: String::new(),
    })
}

fn kimi_classify_pair(entries: Vec<KimiWindowDraft>) -> Vec<KimiWindowDraft> {
    let mut entries = entries;
    let first_minutes = entries[0].window_minutes;
    let second_minutes = entries[1].window_minutes;
    if first_minutes.is_some()
        && second_minutes.is_some()
        && kimi_classify_window(first_minutes) != kimi_classify_window(second_minutes)
    {
        entries[0].kind = kimi_classify_window(first_minutes);
        entries[1].kind = kimi_classify_window(second_minutes);
        return entries;
    }
    if first_minutes.is_some() || second_minutes.is_some() {
        let swap = second_minutes.is_none()
            || first_minutes
                .is_some_and(|first| second_minutes.is_some_and(|second| first <= second));
        if !swap {
            entries.swap(0, 1);
        }
    }
    entries[0].kind = "session";
    entries[1].kind = "weekly";
    entries
}

fn kimi_raw_ratio_percent(value: Option<&Value>) -> Option<f64> {
    let ratio = kimi_number_or_null(value)?;
    (ratio >= 0.0).then_some(ratio * 100.0)
}

fn kimi_ratio_percent(value: Option<&Value>) -> Option<f64> {
    kimi_raw_ratio_percent(value).map(kimi_clamp_percent)
}

fn kimi_nullish_or<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    if first.is_some_and(|value| !value.is_null()) {
        first
    } else {
        second
    }
}

fn kimi_ratio_label(value: f64) -> String {
    // Number(value.toFixed(2)).toString(): nearest centesimal, then ECMAScript
    // shortest-round-trip spelling rather than a fixed two-decimal string.
    let scaled = (value * 100.0).round() / 100.0;
    jssemantics::number_to_string(if scaled == 0.0 { 0.0 } else { scaled })
}

fn kimi_monthly_draft(
    total: Option<&Value>,
    code: Option<&Value>,
    resets_key_camel_first: bool,
) -> Option<KimiWindowDraft> {
    let ratio = kimi_nullish_or(
        total.and_then(|value| value.get("used_ratio")),
        total.and_then(|value| value.get("usedRatio")),
    );
    let raw_used = kimi_raw_ratio_percent(ratio)?;
    let code_ratio = kimi_nullish_or(
        code.and_then(|value| value.get("used_ratio")),
        code.and_then(|value| value.get("usedRatio")),
    );
    let raw_code = kimi_raw_ratio_percent(code_ratio);
    let safe_code = raw_code.map(|code| code.min(raw_used));
    let detail = safe_code.map_or(String::new(), |code| {
        format!(
            "Kimi {}% · Code {}%",
            kimi_ratio_label((raw_used - code).max(0.0)),
            kimi_ratio_label(code)
        )
    });
    let reset = if resets_key_camel_first {
        kimi_nullish_or(
            total.and_then(|value| value.get("resetTime")),
            total.and_then(|value| value.get("reset_time")),
        )
    } else {
        kimi_nullish_or(
            total.and_then(|value| value.get("reset_time")),
            total.and_then(|value| value.get("resetTime")),
        )
    };
    Some(KimiWindowDraft {
        kind: "billing",
        label: String::from("Monthly"),
        used_percent: kimi_clamp_percent(raw_used),
        window_minutes: None,
        resets_at: zai_to_iso(reset),
        detail,
    })
}

fn parse_kimi_usage(raw_body: &Value) -> Vec<KimiWindowDraft> {
    let body = if raw_body.get("data").is_some_and(Value::is_object) {
        raw_body.get("data").expect("data")
    } else {
        raw_body
    };
    let mut windows = Vec::<KimiWindowDraft>::new();
    let mut seen = HashSet::new();
    if let Some(usage) = body.get("usage").filter(|value| value.is_object())
        && let Some(used_percent) = kimi_used_percent_from_detail(Some(usage))
    {
        let name = kimi_pick_string(Some(usage), &["name", "label", "title"]).unwrap_or_default();
        let kind = kimi_classify_usage_name(name);
        windows.push(KimiWindowDraft {
            kind,
            label: if trim_js(name).is_empty() {
                String::from(kimi_kind_label(kind))
            } else {
                trim_js(name).to_string()
            },
            used_percent,
            window_minutes: (kind == "weekly").then_some(7.0 * 24.0 * 60.0),
            resets_at: zai_to_iso(kimi_pick_raw(
                Some(usage),
                &["reset_at", "resetAt", "resetTime", "reset_time"],
            )),
            detail: String::new(),
        });
        seen.insert(kind);
    }

    const ARRAYS: [&str; 6] = [
        "limits",
        "limitInfos",
        "limit_infos",
        "rateLimits",
        "rate_limits",
        "windows",
    ];
    let entries = kimi_first_array(Some(body), &ARRAYS)
        .unwrap_or(&[])
        .iter()
        .filter_map(kimi_entry_draft)
        .collect::<Vec<_>>();
    let classified = if entries.len() == 2 {
        kimi_classify_pair(entries)
    } else {
        entries
            .into_iter()
            .map(|mut entry| {
                entry.kind = kimi_classify_window(entry.window_minutes);
                entry
            })
            .collect()
    };
    for mut entry in classified {
        if seen.contains(entry.kind) {
            continue;
        }
        seen.insert(entry.kind);
        entry.label = String::from(kimi_kind_label(entry.kind));
        windows.push(entry);
    }

    let pools = kimi_object_at(Some(body), &["usages"]);
    if !seen.contains("session")
        && let Some(source) = kimi_object_at(pools, &["limit_5h"])
    {
        let ratio = kimi_nullish_or(source.get("used_ratio"), source.get("usedRatio"));
        if let Some(used_percent) = kimi_ratio_percent(ratio) {
            windows.push(KimiWindowDraft {
                kind: "session",
                label: String::from("5-hour"),
                used_percent,
                window_minutes: Some(300.0),
                resets_at: zai_to_iso(kimi_nullish_or(
                    source.get("reset_time"),
                    source.get("resetTime"),
                )),
                detail: String::new(),
            });
            seen.insert("session");
        }
    }
    if !seen.contains("billing")
        && let Some(monthly) = kimi_monthly_draft(
            kimi_object_at(pools, &["limit_month_total"]),
            kimi_object_at(pools, &["limit_month_code"]),
            false,
        )
    {
        windows.push(monthly);
    }
    windows
}

fn kimi_membership_rate_window(
    body: Option<&Value>,
    keys: &[&str],
    kind: &'static str,
    label: &str,
    minutes: f64,
) -> Option<KimiWindowDraft> {
    let source = kimi_object_at(body, keys)?;
    if source.get("enabled") == Some(&Value::Bool(false)) {
        return None;
    }
    let ratio = kimi_nullish_or(
        source.get("ratio"),
        kimi_nullish_or(source.get("usedRatio"), source.get("used_ratio")),
    );
    let used_percent = kimi_ratio_percent(ratio)?;
    let reset = kimi_nullish_or(
        source.get("resetTime"),
        kimi_nullish_or(
            source.get("reset_time"),
            kimi_nullish_or(source.get("resetAt"), source.get("reset_at")),
        ),
    );
    Some(KimiWindowDraft {
        kind,
        label: String::from(label),
        used_percent,
        window_minutes: Some(minutes),
        resets_at: zai_to_iso(reset),
        detail: String::new(),
    })
}

fn parse_kimi_membership_stats(raw_body: &Value) -> Vec<KimiWindowDraft> {
    let body = if raw_body.get("data").is_some_and(Value::is_object) {
        raw_body.get("data").expect("data")
    } else {
        raw_body
    };
    let mut windows = Vec::new();
    if let Some(session) = kimi_membership_rate_window(
        Some(body),
        &[
            "ratelimitCode5h",
            "ratelimit_code_5h",
            "ratelimit5h",
            "ratelimit_5h",
        ],
        "session",
        "5-hour",
        300.0,
    ) {
        windows.push(session);
    }
    if let Some(weekly) = kimi_membership_rate_window(
        Some(body),
        &[
            "ratelimitCode7d",
            "ratelimit_code_7d",
            "ratelimit7d",
            "ratelimit_7d",
        ],
        "weekly",
        "Weekly",
        7.0 * 24.0 * 60.0,
    ) {
        windows.push(weekly);
    }
    let balance = kimi_object_at(Some(body), &["subscriptionBalance", "subscription_balance"]);
    if let Some(balance) = balance {
        let feature = balance
            .get("feature")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let kind = balance
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if (feature.is_empty() || feature == "FEATURE_OMNI")
            && (kind.is_empty() || kind == "SUBSCRIPTION")
        {
            let ratio = kimi_nullish_or(
                balance.get("amountUsedRatio"),
                balance.get("amount_used_ratio"),
            );
            if let Some(raw_used) = kimi_raw_ratio_percent(ratio) {
                let code_ratio = kimi_nullish_or(
                    balance.get("kimiCodeUsedRatio"),
                    balance.get("kimi_code_used_ratio"),
                );
                let raw_code = kimi_raw_ratio_percent(code_ratio);
                let safe_code = raw_code.map(|code| code.min(raw_used));
                let detail = safe_code.map_or(String::new(), |code| {
                    format!(
                        "Kimi {}% · Code {}%",
                        kimi_ratio_label((raw_used - code).max(0.0)),
                        kimi_ratio_label(code)
                    )
                });
                windows.push(KimiWindowDraft {
                    kind: "billing",
                    label: String::from("Monthly"),
                    used_percent: kimi_clamp_percent(raw_used),
                    window_minutes: None,
                    resets_at: zai_to_iso(kimi_nullish_or(
                        balance.get("expireTime"),
                        balance.get("expire_time"),
                    )),
                    detail,
                });
            }
        }
    }
    windows
}

fn parse_kimi_web_usage(raw_body: &Value) -> Vec<KimiWindowDraft> {
    let body = if raw_body.get("data").is_some_and(Value::is_object) {
        raw_body.get("data").expect("data")
    } else {
        raw_body
    };
    let Some(coding) = body
        .get("usages")
        .and_then(Value::as_array)
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("scope") == Some(&json!("FEATURE_CODING")))
        })
    else {
        return Vec::new();
    };
    let mut input = Map::new();
    input.insert(
        String::from("usage"),
        coding.get("detail").cloned().unwrap_or(Value::Null),
    );
    input.insert(
        String::from("limits"),
        coding.get("limits").cloned().unwrap_or(Value::Null),
    );
    parse_kimi_usage(&Value::Object(input))
}

fn merge_kimi_windows(groups: &[Vec<KimiWindowDraft>]) -> Vec<KimiWindowDraft> {
    let mut by_kind: HashMap<&'static str, KimiWindowDraft> = HashMap::new();
    for group in groups {
        for window in group {
            by_kind.entry(window.kind).or_insert_with(|| window.clone());
        }
    }
    ["session", "weekly", "billing"]
        .into_iter()
        .filter_map(|kind| by_kind.get(kind).cloned())
        .collect()
}

fn kimi_base64url_value(byte: u8) -> Option<u32> {
    stepfun_base64url_value(byte)
}

fn kimi_base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut accumulator = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = kimi_base64url_value(byte)?;
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
            accumulator &= (1u32 << bits) - 1;
        }
    }
    Some(output)
}

fn kimi_jwt_session_headers(token: &str) -> Vec<(&'static str, String)> {
    let parts = token.split('.').collect::<Vec<_>>();
    if parts.len() != 3 {
        return Vec::new();
    }
    let Some(decoded) = kimi_base64url_decode(parts[1]) else {
        return Vec::new();
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&decoded) else {
        return Vec::new();
    };
    let mut headers = Vec::new();
    for (key, header) in [
        ("device_id", "x-msh-device-id"),
        ("ssid", "x-msh-session-id"),
        ("sub", "x-traffic-id"),
    ] {
        if let Some(value) = payload.get(key).filter(|value| jssemantics::truthy(value)) {
            headers.push((header, jssemantics::string_convert(value)));
        }
    }
    headers
}

fn kimi_web_headers(token: &str) -> Option<Vec<(&'static str, Vec<u8>)>> {
    let timezone = crate::scan::system_time_zone();
    let mut values: Vec<(&'static str, String)> = vec![
        ("authorization", format!("Bearer {token}")),
        ("cookie", format!("kimi-auth={token}")),
        ("content-type", String::from("application/json")),
        ("accept", String::from("application/json")),
        ("origin", String::from("https://www.kimi.com")),
        ("referer", String::from("https://www.kimi.com/code/console")),
        ("connect-protocol-version", String::from("1")),
        ("x-language", String::from("en-US")),
        ("x-msh-platform", String::from("web")),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
    ];
    if !timezone.is_empty() {
        values.push(("r-timezone", timezone));
    }
    values.extend(kimi_jwt_session_headers(token));
    let mut headers = Vec::new();
    for (name, value) in values {
        headers.push((name, js_byte_string(&value)?));
    }
    Some(headers)
}

fn kimi_code_headers(key: &str) -> Option<Vec<(&'static str, Vec<u8>)>> {
    Some(vec![
        ("authorization", js_byte_string(&format!("Bearer {key}"))?),
        ("accept", b"application/json".to_vec()),
    ])
}

async fn kimi_get_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, Vec<u8>)],
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, KimiFailure> {
    if context.cancel.is_cancelled() {
        return Err(KimiFailure::unavailable());
    }
    let task = async {
        let response = http
            .send_get_byte_headers(url, headers, context)
            .await
            .map_err(|_| KimiFailure::unavailable())?;
        if !response.status().is_success() {
            return Err(KimiFailure::http(response.status().as_u16()));
        }
        ProbeHttp::read_json(response, context)
            .await
            .map_err(|_| KimiFailure::unavailable())
    };
    tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| KimiFailure::unavailable())?
}

async fn kimi_post_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, Vec<u8>)],
    body: String,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, KimiFailure> {
    if context.cancel.is_cancelled() {
        return Err(KimiFailure::unavailable());
    }
    let task = async {
        let response = http
            .send_post_json_byte_headers(url, headers, body, context)
            .await
            .map_err(|_| KimiFailure::unavailable())?;
        if !response.status().is_success() {
            return Err(KimiFailure::http(response.status().as_u16()));
        }
        ProbeHttp::read_json(response, context)
            .await
            .map_err(|_| KimiFailure::unavailable())
    };
    tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| KimiFailure::unavailable())?
}

async fn fetch_kimi_code_windows(
    http: &ProbeHttp,
    key: &str,
    config: &KimiProbeConfig,
    context: &ProbeContext,
) -> Result<Vec<KimiWindowDraft>, KimiFailure> {
    let Some(headers) = kimi_code_headers(key) else {
        return Err(KimiFailure::unavailable());
    };
    let body = kimi_get_json(
        http,
        &config.code_usages_url,
        &headers,
        context,
        config.fetch_timeout_ms,
    )
    .await?;
    Ok(parse_kimi_usage(&body))
}

async fn fetch_kimi_web_windows(
    http: &ProbeHttp,
    token: &str,
    config: &KimiProbeConfig,
    context: &ProbeContext,
) -> (Vec<KimiWindowDraft>, Vec<KimiFailure>) {
    let Some(headers) = kimi_web_headers(token) else {
        return (
            Vec::new(),
            vec![KimiFailure::unavailable(), KimiFailure::unavailable()],
        );
    };
    let membership_cancel = context.cancel.linked_child();
    let membership_context = ProbeContext {
        report_retry_after: context.report_retry_after.clone(),
        cancel: membership_cancel.clone(),
    };
    let usage_context = ProbeContext {
        report_retry_after: context.report_retry_after.clone(),
        cancel: context.cancel.clone(),
    };
    let membership_http = http.clone();
    let membership_url = config.membership_stats_url.clone();
    let membership_headers = headers.clone();
    let timeout = config.fetch_timeout_ms;
    let membership_task = tokio::spawn(async move {
        kimi_post_json(
            &membership_http,
            &membership_url,
            &membership_headers,
            String::from("{}"),
            &membership_context,
            timeout,
        )
        .await
    });
    let usage_http = http.clone();
    let usage_url = config.web_usages_url.clone();
    let usage_headers = headers;
    let usage_task = tokio::spawn(async move {
        kimi_post_json(
            &usage_http,
            &usage_url,
            &usage_headers,
            String::from("{\"scope\":[\"FEATURE_CODING\"]}"),
            &usage_context,
            timeout,
        )
        .await
    });

    let membership = tokio::select! {
        result = membership_task => Some(result.unwrap_or(Err(KimiFailure::unavailable()))),
        () = tokio::time::sleep(tokio::time::Duration::from_millis(config.membership_grace_ms)) => {
            membership_cancel.cancel();
            None
        }
    };
    let usage = usage_task.await.unwrap_or(Err(KimiFailure::unavailable()));

    let membership_windows = match membership {
        Some(Ok(ref body)) => parse_kimi_membership_stats(body),
        _ => Vec::new(),
    };
    let usage_windows = match usage {
        Ok(ref body) => parse_kimi_web_usage(body),
        Err(_) => Vec::new(),
    };
    let mut errors = Vec::new();
    if let Some(Err(error)) = membership {
        errors.push(error);
    }
    if let Err(error) = usage {
        errors.push(error);
    }
    (
        merge_kimi_windows(&[usage_windows, membership_windows]),
        errors,
    )
}

fn kimi_failure_status(errors: &[KimiFailure]) -> &'static str {
    if errors.iter().any(|error| error.status == "unauthorized") {
        "unauthorized"
    } else if errors
        .iter()
        .any(|error| error.status == "sourceRateLimited")
    {
        "sourceRateLimited"
    } else {
        "unavailable"
    }
}

fn normalized_kimi_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed kimi row must normalize")
}

fn finish_kimi_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("kimi"));
            }
        }
    }
    row
}

fn kimi_row(
    status: &str,
    updated_at: &str,
    source: &str,
    account_key: &str,
    windows: Vec<KimiWindowDraft>,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("kimi"));
    if !account_key.is_empty() {
        input.insert(String::from("accountKey"), json!(account_key));
    }
    input.insert(String::from("source"), json!(source));
    input.insert(String::from("status"), json!(status));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(
        String::from("windows"),
        Value::Array(windows.iter().map(KimiWindowDraft::as_value).collect()),
    );
    finish_kimi_row(normalized_kimi_row(Value::Object(input)))
}

async fn fetch_kimi(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    config: KimiProbeConfig,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let key = kimi_token(&env, &request.config);
    let web_token = kimi_web_token(&env, &request.config);
    if key.is_empty() && web_token.is_empty() {
        return ProbeOutcome::Rows(vec![kimi_row(
            "notConfigured",
            &updated_at,
            "api",
            "",
            Vec::new(),
        )]);
    }

    let mut errors = Vec::new();
    let mut code_windows = Vec::new();
    if !key.is_empty() {
        match fetch_kimi_code_windows(&http, &key, &config, &context).await {
            Ok(windows) => code_windows = windows,
            Err(error) => errors.push(error),
        }
    }
    let code_kinds = code_windows
        .iter()
        .map(|window| window.kind)
        .collect::<HashSet<_>>();
    let missing_code_window = ["session", "weekly", "billing"]
        .into_iter()
        .any(|kind| !code_kinds.contains(kind));
    let mut web_windows = Vec::new();
    if !web_token.is_empty() && (key.is_empty() || missing_code_window) {
        let (windows, web_errors) =
            fetch_kimi_web_windows(&http, &web_token, &config, &context).await;
        web_windows = windows;
        errors.extend(web_errors);
    }
    let windows = merge_kimi_windows(&[code_windows.clone(), web_windows]);
    let source = if code_windows.is_empty() {
        "web"
    } else {
        "api"
    };
    let account_secret = if !key.is_empty() { &key } else { &web_token };
    let account_key = hash_key(&["kimi", account_secret]);
    let status = if windows.is_empty() {
        kimi_failure_status(&errors)
    } else {
        "ok"
    };
    ProbeOutcome::Rows(vec![kimi_row(
        status,
        &updated_at,
        source,
        &account_key,
        windows,
    )])
}

// ----- Devin -----

const DEVIN_ORIGIN: &str = "https://app.devin.ai";
const DEVIN_FETCH_TIMEOUT_MS: u64 = 15_000;
const DEVIN_MEMBERSHIP_TIMEOUT_MS: u64 = 3_000;
const DEVIN_EMAIL_TTL_MS: f64 = 3_600_000.0;
const DEVIN_EMAIL_RETRY_MS: f64 = 300_000.0;

#[derive(Clone)]
struct DevinEmailCacheEntry {
    email: String,
    expires_at: f64,
}
type DevinEmailCache = Arc<std::sync::Mutex<HashMap<String, DevinEmailCacheEntry>>>;

/// Endpoint-injectable construction used by local fixture tests; production uses DEVIN_ORIGIN.
pub fn devin_registry(env: HashMap<String, String>, origin: String) -> LimitsFetcherRegistry {
    devin_registry_with_timeout(env, origin, DEVIN_FETCH_TIMEOUT_MS)
}

pub fn devin_registry_with_timeout(
    env: HashMap<String, String>,
    origin: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let email_cache: DevinEmailCache = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let email_cache = email_cache.clone();
        let origin = origin.clone();
        Box::pin(async move {
            fetch_devin(
                request,
                context,
                env,
                http,
                email_cache,
                origin,
                fetch_timeout_ms,
            )
            .await
        })
    });
    registry_from_fetchers(vec![("devin", fetcher)])
}

#[derive(Clone)]
struct DevinQuotaWindow {
    used_percent: f64,
    resets_at: Option<String>,
}
struct DevinUsage {
    daily: Option<DevinQuotaWindow>,
    weekly: Option<DevinQuotaWindow>,
    plan_name: String,
    organization: String,
    overage_balance: Option<f64>,
}

fn devin_bearer_token(env: &HashMap<String, String>, config: &Value) -> String {
    let explicit = config
        .get("devinBearerToken")
        .and_then(Value::as_str)
        .and_then(|v| clean_secret(Some(v)))
        .unwrap_or_default();
    let candidates = [
        explicit,
        clean_secret(
            env.get("TOKEN_MONITOR_DEVIN_BEARER_TOKEN")
                .map(String::as_str),
        )
        .unwrap_or_default(),
        clean_secret(env.get("DEVIN_BEARER_TOKEN").map(String::as_str)).unwrap_or_default(),
        clean_secret(env.get("DEVIN_AUTHORIZATION").map(String::as_str)).unwrap_or_default(),
    ];
    for candidate in candidates {
        if candidate.is_empty() {
            continue;
        }
        let token = trim_js(strip_kimi_bearer_prefix(strip_kimi_authorization_prefix(
            &candidate,
        )));
        if !token.is_empty() {
            return token.to_string();
        }
    }
    String::new()
}

fn devin_internal_organization_id(value: &str) -> String {
    let trimmed = trim_js(value);
    let id = if trimmed
        .get(..14)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("organizations/"))
    {
        &trimmed[14..]
    } else {
        trimmed
    };
    let valid = id.len() > 4
        && id.starts_with("org")
        && matches!(id.as_bytes().get(3), Some(b'-' | b'_'))
        && id[4..].chars().all(|c| c.is_ascii_alphanumeric());
    if valid { id.to_string() } else { String::new() }
}

fn normalize_devin_organization(input: &str) -> String {
    let mut raw = trim_js(input).to_string();
    if raw.is_empty() {
        return raw;
    }
    if let Ok(url) = reqwest::Url::parse(&raw) {
        let host = url.host_str().unwrap_or_default();
        if host == "devin.ai" || host.ends_with(".devin.ai") {
            let parts: Vec<_> = url.path().split('/').filter(|p| !p.is_empty()).collect();
            raw = if parts.len() >= 2 && (parts[0] == "org" || parts[0] == "organizations") {
                format!("{}/{}", parts[0], parts[1])
            } else {
                url.path().to_string()
            };
        }
    }
    raw = raw.trim_matches('/').to_string();
    if raw.starts_with("org/") || raw.starts_with("organizations/") {
        return raw;
    }
    let internal = devin_internal_organization_id(&raw);
    if internal.is_empty() {
        format!("org/{raw}")
    } else {
        format!("organizations/{internal}")
    }
}

fn devin_organization(env: &HashMap<String, String>, config: &Value) -> String {
    let mut selected = config
        .get("devinOrganization")
        .filter(|v| jssemantics::truthy(v))
        .cloned();
    if selected.is_none() {
        for name in [
            "TOKEN_MONITOR_DEVIN_ORGANIZATION",
            "DEVIN_ORGANIZATION",
            "DEVIN_ORG",
        ] {
            if let Some(value) = env.get(name).filter(|v| !v.is_empty()) {
                selected = Some(Value::String(value.clone()));
                break;
            }
        }
    }
    selected
        .as_ref()
        .map(|v| normalize_devin_organization(&jssemantics::string_convert(v)))
        .unwrap_or_default()
}

fn devin_dedupe(paths: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

fn devin_quota_urls(origin: &str, organization: &str) -> Vec<String> {
    let normalized = normalize_devin_organization(organization);
    if normalized.is_empty() {
        return Vec::new();
    }
    let internal = devin_internal_organization_id(&normalized);
    let mut paths = Vec::new();
    if !internal.is_empty() {
        paths.push(internal.clone());
    }
    paths.push(normalized.clone());
    if let Some(rest) = normalized.strip_prefix("org/") {
        paths.push(rest.to_string());
    }
    if !normalized.starts_with("org/") && !normalized.starts_with("organizations/") {
        paths.push(format!("org/{normalized}"));
    }
    if !internal.is_empty() {
        paths.push(format!("organizations/{internal}"));
    }
    devin_dedupe(paths)
        .into_iter()
        .map(|path| format!("{origin}/api/{path}/billing/quota/usage"))
        .collect()
}

fn devin_subscription_urls(origin: &str, organization: &str) -> Vec<String> {
    let normalized = normalize_devin_organization(organization);
    if normalized.is_empty() {
        return Vec::new();
    }
    let internal = devin_internal_organization_id(&normalized);
    let mut paths = Vec::new();
    if !internal.is_empty() {
        paths.push("billing/subscription".to_string());
    }
    paths.push(format!("{normalized}/billing/subscription"));
    if !internal.is_empty() {
        paths.push(format!("{internal}/billing/subscription"));
        paths.push(format!("organizations/{internal}/billing/subscription"));
    }
    if let Some(rest) = normalized.strip_prefix("org/") {
        paths.push(format!("{rest}/billing/subscription"));
    }
    devin_dedupe(paths)
        .into_iter()
        .map(|path| format!("{origin}/api/{path}"))
        .collect()
}

fn devin_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(_) => value?.as_f64().filter(|n| n.is_finite()),
        Value::String(text) => {
            let trimmed = jssemantics::js_trim(text);
            if trimmed.is_empty() {
                None
            } else {
                let n = jssemantics::string_to_number(trimmed);
                n.is_finite().then_some(n)
            }
        }
        _ => None,
    }
}
fn devin_percent(value: Option<&Value>, current: bool) -> Option<f64> {
    devin_number(value).map(|n| {
        let scaled = if current { n < 1.0 } else { n <= 1.0 };
        (if scaled { n * 100.0 } else { n }).clamp(0.0, 100.0)
    })
}
fn devin_quota_percent(value: Option<&Value>) -> Option<f64> {
    if let Some(direct) = devin_percent(value, false) {
        return Some(direct);
    }
    let value = value?;
    if !value.is_object() && !value.is_array() {
        return None;
    }
    for key in [
        "used_percent",
        "usedPercent",
        "usage_percent",
        "usagePercent",
        "percent_used",
        "percentUsed",
        "percent",
    ] {
        if let Some(v) = devin_percent(value.get(key), false) {
            return Some(v);
        }
    }
    for key in [
        "remaining_percent",
        "remainingPercent",
        "percent_remaining",
        "percentRemaining",
    ] {
        if let Some(v) = devin_percent(value.get(key), false) {
            return Some((100.0 - v).max(0.0));
        }
    }
    let pick = |keys: &[&str]| {
        keys.iter()
            .filter_map(|k| value.get(k))
            .find(|v| !v.is_null())
    };
    let used = devin_number(pick(&[
        "used",
        "usage",
        "used_count",
        "usedCount",
        "consumed",
    ]));
    let limit = devin_number(pick(&["limit", "quota", "total", "max", "available"]));
    if let (Some(used), Some(limit)) = (used, limit)
        && limit > 0.0
    {
        return Some((used / limit * 100.0).clamp(0.0, 100.0));
    }
    let remaining = devin_number(pick(&["remaining", "left", "available"]));
    if let (Some(remaining), Some(limit)) = (remaining, limit)
        && limit > 0.0
    {
        return Some(((limit - remaining) / limit * 100.0).clamp(0.0, 100.0));
    }
    None
}

fn devin_to_iso(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    let ms = if let Some(n) = value.as_f64().filter(|n| n.is_finite()) {
        let ms = if n < 20_000_000_000.0 { n * 1000.0 } else { n };
        if !ms.is_finite() || ms.abs() > 8_640_000_000_000_000.0 {
            return None;
        }
        ms.trunc() as i64
    } else {
        jssemantics::parse_lenient_date_ms(&jssemantics::string_convert(value))?
    };
    Some(crate::runtime::iso_from_ms(ms))
}
fn devin_reset_at(value: &Value) -> Option<String> {
    for (key, candidate) in value.as_object()? {
        if key.to_lowercase().contains("reset")
            && let Some(iso) = devin_to_iso(Some(candidate))
        {
            return Some(iso);
        }
    }
    None
}
fn devin_key_matches(key: &str, daily: bool, candidate: &Value) -> bool {
    let lower = key.to_lowercase();
    if lower.contains("hide")
        || lower.contains("reset")
        || lower.contains("time")
        || lower.contains("date")
    {
        return false;
    }
    let kind = if daily {
        lower.contains("daily") || lower.contains("day")
    } else {
        lower.contains("weekly") || lower.contains("week")
    };
    kind && (candidate.is_object()
        || candidate.is_array()
        || !(lower.contains("limit")
            || lower.contains("total")
            || lower.contains("max")
            || lower.contains("capacity")
            || lower.contains("allocation"))
        || lower.contains("used")
        || lower.contains("usage")
        || lower.contains("consumed")
        || lower.contains("remaining")
        || lower.contains("percent"))
}
fn devin_find_quota_window(value: &Value, daily: bool) -> Option<DevinQuotaWindow> {
    if value.is_array() {
        return value
            .as_array()?
            .iter()
            .find_map(|v| devin_find_quota_window(v, daily));
    }
    let object = value.as_object()?;
    for (key, candidate) in object {
        if devin_key_matches(key, daily, candidate)
            && let Some(used_percent) = devin_quota_percent(Some(candidate))
        {
            return Some(DevinQuotaWindow {
                used_percent,
                resets_at: if candidate.is_object() {
                    devin_reset_at(candidate)
                } else {
                    None
                },
            });
        }
    }
    object.values().find_map(|v| {
        if v.is_object() || v.is_array() {
            devin_find_quota_window(v, daily)
        } else {
            None
        }
    })
}
fn devin_clean_plan_name(value: Option<&Value>) -> String {
    let Some(raw) = value
        .and_then(Value::as_str)
        .map(trim_js)
        .filter(|s| !s.is_empty())
    else {
        return String::new();
    };
    let mut spaced = String::new();
    let mut separated = true;
    for c in raw.chars() {
        if c == '_' || c == '-' || js_whitespace(c) {
            if !separated {
                spaced.push(' ');
                separated = true;
            }
        } else {
            spaced.push(c);
            separated = false;
        }
    }
    let mut out = String::new();
    let mut start = true;
    for c in trim_js(&spaced).chars() {
        if start && c.is_ascii_alphanumeric() {
            out.extend(c.to_uppercase());
            start = false;
        } else {
            out.push(c);
            start = !(c.is_ascii_alphanumeric() || c == '_' || c == '$');
        }
    }
    out
}
fn devin_find_plan_name(value: &Value) -> String {
    if value.is_array() {
        return value
            .as_array()
            .into_iter()
            .flatten()
            .map(devin_find_plan_name)
            .find(|s| !s.is_empty())
            .unwrap_or_default();
    }
    let Some(object) = value.as_object() else {
        return String::new();
    };
    for key in [
        "plan_name",
        "planName",
        "plan",
        "tier",
        "subscription_tier",
        "subscriptionTier",
    ] {
        let found = devin_clean_plan_name(object.get(key));
        if !found.is_empty() {
            return found;
        }
    }
    object
        .values()
        .filter(|v| v.is_object() || v.is_array())
        .map(devin_find_plan_name)
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}
fn parse_devin_subscription_plan(body: &Value) -> String {
    let Some(object) = body.as_object() else {
        return String::new();
    };
    let candidates = [
        object.get("plan_name"),
        object.get("planName"),
        object.get("slug"),
        object.get("plan_slug"),
        object.get("plan").and_then(|v| v.get("slug")),
        object.get("plan").and_then(|v| v.get("name")),
        object.get("subscription").and_then(|v| v.get("slug")),
        object.get("subscription").and_then(|v| v.get("name")),
        object.get("name"),
    ];
    for candidate in candidates.into_iter().flatten() {
        let Some(raw) = candidate.as_str().map(trim_js).filter(|s| !s.is_empty()) else {
            continue;
        };
        let known = match raw.to_lowercase().as_str() {
            "free" => "Free",
            "trial" => "Trial",
            "core" => "Core",
            "pro" => "Pro",
            "pro-trial" => "Pro Trial",
            "team" => "Team",
            "teams-v2" => "Teams",
            "enterprise" => "Enterprise",
            _ => "",
        };
        if !known.is_empty() {
            return known.to_string();
        }
        let cleaned = devin_clean_plan_name(Some(&Value::String(raw.to_string())));
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    String::new()
}
fn devin_display_organization(value: &str) -> String {
    let normalized = normalize_devin_organization(value);
    normalized
        .strip_prefix("organizations/")
        .or_else(|| normalized.strip_prefix("org/"))
        .unwrap_or(&normalized)
        .to_string()
}
fn parse_devin_usage(body: &Value, organization: &str) -> Result<DevinUsage, ()> {
    let object = body.as_object().ok_or(())?;
    let balance = devin_number(object.get("overage_balance"));
    let cents = devin_number(object.get("overage_balance_cents"));
    let overage_balance = if balance.is_some_and(|v| v >= 0.0) {
        balance
    } else if cents.is_some_and(|v| v >= 0.0) {
        cents.map(|v| v / 100.0)
    } else {
        None
    };
    let current = |kind: &str| {
        devin_percent(object.get(&format!("{kind}_percentage")), true).map(|used_percent| {
            DevinQuotaWindow {
                used_percent,
                resets_at: devin_to_iso(object.get(&format!("{kind}_reset_at"))),
            }
        })
    };
    let has_quota = object.get("has_quota_allocation") != Some(&Value::Bool(false));
    let daily = if !has_quota || object.get("hide_daily_quota") == Some(&Value::Bool(true)) {
        None
    } else {
        current("daily").or_else(|| devin_find_quota_window(body, true))
    };
    let weekly = if !has_quota || object.get("hide_weekly_quota") == Some(&Value::Bool(true)) {
        None
    } else {
        current("weekly").or_else(|| devin_find_quota_window(body, false))
    };
    if daily.is_none() && weekly.is_none() && has_quota && overage_balance.is_none() {
        return Err(());
    }
    Ok(DevinUsage {
        daily,
        weekly,
        plan_name: devin_find_plan_name(body),
        organization: devin_display_organization(organization),
        overage_balance,
    })
}
fn devin_headers(token: &str, internal_id: &str) -> Option<Vec<(&'static str, Vec<u8>)>> {
    let mut headers = vec![
        ("accept", b"application/json".to_vec()),
        ("accept-language", b"en-US,en;q=0.9".to_vec()),
        ("authorization", js_byte_string(&format!("Bearer {token}"))?),
        ("user-agent", BROWSER_USER_AGENT.as_bytes().to_vec()),
    ];
    if !internal_id.is_empty() {
        headers.push(("x-cog-org-id", js_byte_string(internal_id)?));
    }
    Some(headers)
}
async fn devin_fetch_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, Vec<u8>)],
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<(u16, Value), ()> {
    let task = async {
        let response = http
            .send_get_byte_headers(url, headers, context)
            .await
            .map_err(|_| ())?;
        let status = response.status().as_u16();
        let body = ProbeHttp::read_text(response, context)
            .await
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null);
        Ok((status, body))
    };
    tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| ())?
}
async fn fetch_devin_plan_name(
    http: &ProbeHttp,
    origin: &str,
    headers: &[(&str, Vec<u8>)],
    organization: &str,
    context: &ProbeContext,
    timeout_ms: u64,
) -> String {
    let started = std::time::Instant::now();
    for url in devin_subscription_urls(origin, organization) {
        let elapsed = started.elapsed().as_millis() as u64;
        if elapsed >= timeout_ms {
            break;
        }
        if let Ok((status, body)) =
            devin_fetch_json(http, &url, headers, context, timeout_ms - elapsed).await
            && (200..300).contains(&status)
        {
            let plan = parse_devin_subscription_plan(&body);
            if !plan.is_empty() {
                return plan;
            }
        }
    }
    String::new()
}
async fn fetch_devin_account_email(
    http: &ProbeHttp,
    origin: &str,
    headers: &[(&str, Vec<u8>)],
    internal_id: &str,
    account_key: &str,
    context: &ProbeContext,
    cache: &DevinEmailCache,
) -> String {
    if internal_id.is_empty() {
        return String::new();
    }
    let key = format!("devin-email:{account_key}");
    if let Some(cached) = cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .filter(|c| c.expires_at > wall_now_ms())
        .cloned()
    {
        return cached.email;
    }
    let url = format!("{origin}/api/users/current-membership");
    let mut email = String::new();
    if let Ok((status, body)) =
        devin_fetch_json(http, &url, headers, context, DEVIN_MEMBERSHIP_TIMEOUT_MS).await
        && (200..300).contains(&status)
        && body
            .get("org")
            .and_then(|v| v.get("org_id"))
            .and_then(Value::as_str)
            == Some(internal_id)
        && let Some(raw) = body
            .get("user")
            .and_then(|v| v.get("email"))
            .and_then(Value::as_str)
    {
        email = trim_js(raw).to_string();
    }
    if !context.cancel.is_cancelled() {
        cache.lock().unwrap_or_else(|p| p.into_inner()).insert(
            key,
            DevinEmailCacheEntry {
                email: email.clone(),
                expires_at: wall_now_ms()
                    + if email.is_empty() {
                        DEVIN_EMAIL_RETRY_MS
                    } else {
                        DEVIN_EMAIL_TTL_MS
                    },
            },
        );
    }
    email
}
fn devin_window(
    kind: &str,
    label: &str,
    window: Option<DevinQuotaWindow>,
    minutes: f64,
) -> Option<Value> {
    window.map(|w| json!({"kind":kind,"label":label,"usedPercent":number_json(w.used_percent),"resetsAt":w.resets_at,"windowMinutes":number_json(minutes),"showMeter":true}))
}
fn normalized_devin_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed devin row must normalize")
}
fn finish_devin_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut() {
                object.entry("productId").or_insert(json!("devin"));
            }
        }
    }
    row
}
fn devin_row(status: &str, updated_at: &str) -> Value {
    finish_devin_row(normalized_devin_row(
        json!({"provider":"devin","source":"web","status":status,"updatedAt":updated_at,"windows":[]}),
    ))
}
async fn fetch_devin(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    email_cache: DevinEmailCache,
    origin: String,
    timeout_ms: u64,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let token = devin_bearer_token(&env, &request.config);
    let organization = devin_organization(&env, &request.config);
    if token.is_empty() || organization.is_empty() {
        return ProbeOutcome::Rows(vec![devin_row("notConfigured", &updated_at)]);
    }
    let internal_id = devin_internal_organization_id(&organization);
    let account_key = hash_key(&["devin", &token, &organization]);
    let Some(headers) = devin_headers(&token, &internal_id) else {
        return ProbeOutcome::Rows(vec![devin_row("unavailable", &updated_at)]);
    };
    let mut last_status = "unavailable";
    let mut success = None;
    for url in devin_quota_urls(&origin, &organization) {
        match devin_fetch_json(&http, &url, &headers, &context, timeout_ms).await {
            Ok((status, body)) if (200..300).contains(&status) => {
                success = Some(body);
                break;
            }
            Ok((status, body)) => {
                if status == 401 || status == 403 {
                    let status = if body.get("detail").and_then(Value::as_str)
                        == Some("No organizations found for auth1 user")
                    {
                        "notConfigured"
                    } else {
                        "unauthorized"
                    };
                    return ProbeOutcome::Rows(vec![devin_row(status, &updated_at)]);
                }
                last_status = status_for_http(status);
            }
            Err(()) => return ProbeOutcome::Rows(vec![devin_row("unavailable", &updated_at)]),
        }
    }
    let Some(body) = success else {
        return ProbeOutcome::Rows(vec![devin_row(last_status, &updated_at)]);
    };
    let Ok(usage) = parse_devin_usage(&body, &organization) else {
        return ProbeOutcome::Rows(vec![devin_row("unavailable", &updated_at)]);
    };
    let plan_name = usage.plan_name.clone();
    let plan_future = async {
        if plan_name.is_empty() {
            fetch_devin_plan_name(
                &http,
                &origin,
                &headers,
                &organization,
                &context,
                timeout_ms,
            )
            .await
        } else {
            plan_name
        }
    };
    let email_future = fetch_devin_account_email(
        &http,
        &origin,
        &headers,
        &internal_id,
        &account_key,
        &context,
        &email_cache,
    );
    let (plan_name, account_email) = tokio::join!(plan_future, email_future);
    let mut windows = Vec::new();
    if let Some(w) = devin_window("daily", "Daily", usage.daily, 1440.0) {
        windows.push(w);
    }
    if let Some(w) = devin_window("weekly", "Weekly", usage.weekly, 10080.0) {
        windows.push(w);
    }
    if let Some(balance) = usage.overage_balance {
        windows.push(json!({"kind":"billing","metric":"credits","label":"Extra usage balance","remaining":number_json(balance),"currency":"USD","showMeter":false}));
    }
    let mut input = Map::new();
    input.insert("provider".into(), json!("devin"));
    input.insert("accountKey".into(), json!(account_key));
    input.insert("accountLabel".into(), json!(plan_name));
    input.insert("planLabel".into(), json!(plan_name));
    input.insert("accountName".into(), json!(usage.organization));
    input.insert("accountEmail".into(), json!(account_email));
    input.insert("source".into(), json!("web"));
    input.insert("status".into(), json!("ok"));
    input.insert("updatedAt".into(), json!(updated_at));
    input.insert("windows".into(), Value::Array(windows));
    if let Some(balance) = usage.overage_balance {
        input.insert(
            "balance".into(),
            json!({"amount":number_json(balance),"currency":"USD"}),
        );
    }
    ProbeOutcome::Rows(vec![finish_devin_row(normalized_devin_row(Value::Object(
        input,
    )))])
}

// ----- Copilot -----

const COPILOT_DEFAULT_HOST: &str = "github.com";
const COPILOT_USER_AGENT: &str = "GitHubCopilotChat/0.26.7";

#[derive(Clone)]
struct CopilotRememberedIdentity {
    fingerprint: String,
    account_key: String,
    account_name: String,
}

type CopilotIdentityCache = Arc<std::sync::Mutex<HashMap<String, CopilotRememberedIdentity>>>;

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant API origin above; this is not a user-facing override.
pub fn copilot_registry(env: HashMap<String, String>, api_origin: String) -> LimitsFetcherRegistry {
    copilot_registry_with_timeout(env, api_origin, COPILOT_FETCH_TIMEOUT_MS)
}

pub fn copilot_registry_with_timeout(
    env: HashMap<String, String>,
    api_origin: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let identity_cache: CopilotIdentityCache = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let identity_cache = identity_cache.clone();
        let api_origin = api_origin.clone();
        Box::pin(async move {
            fetch_copilot(
                request,
                context,
                env,
                http,
                identity_cache,
                CopilotProbeConfig {
                    api_origin,
                    fetch_timeout_ms,
                },
            )
            .await
        })
    });
    registry_from_fetchers(vec![("copilot", fetcher)])
}

struct CopilotProbeConfig {
    api_origin: String,
    fetch_timeout_ms: u64,
}

#[derive(Clone, Debug)]
struct CopilotQuota {
    entitlement: f64,
    remaining: f64,
    percent_remaining: f64,
    has_percent_remaining: bool,
    unlimited: bool,
    entitlement_was_decoded: bool,
    remaining_was_decoded: bool,
}

#[derive(Clone)]
struct CopilotUsage {
    premium: Option<CopilotQuota>,
    chat: Option<CopilotQuota>,
    copilot_plan: String,
    token_based_billing: bool,
    quota_reset_date: Option<Value>,
}

#[derive(Clone, Copy)]
enum CopilotFailure {
    Unauthorized,
    SourceRateLimited,
    Unavailable,
}

impl CopilotFailure {
    fn status(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::SourceRateLimited => "sourceRateLimited",
            Self::Unavailable => "unavailable",
        }
    }

    fn http(status: u16) -> Self {
        match status {
            401 | 403 => Self::Unauthorized,
            429 => Self::SourceRateLimited,
            _ => Self::Unavailable,
        }
    }
}

fn copilot_config_value(config: &Value, key: &str) -> Option<Value> {
    config
        .get(key)
        .filter(|value| jssemantics::truthy(value))
        .cloned()
}

fn copilot_token(env: &HashMap<String, String>, config: &Value) -> String {
    let explicit = copilot_config_value(config, "copilotApiToken")
        .or_else(|| copilot_config_value(config, "copilotToken"))
        .unwrap_or_else(|| Value::String(String::new()));
    if let Some(cleaned) = clean_secret(explicit.as_str()) {
        return cleaned;
    }
    for name in ["COPILOT_API_TOKEN", "GITHUB_COPILOT_TOKEN"] {
        if let Some(value) = clean_secret(env.get(name).map(String::as_str)) {
            return value;
        }
    }
    String::new()
}

fn copilot_enterprise_host_input(env: &HashMap<String, String>, config: &Value) -> String {
    let mut selected = copilot_config_value(config, "copilotEnterpriseHost");
    if selected.is_none() {
        for name in ["COPILOT_ENTERPRISE_HOST", "GITHUB_ENTERPRISE_HOST"] {
            if let Some(value) = env.get(name).filter(|value| !value.is_empty()) {
                selected = Some(Value::String(value.clone()));
                break;
            }
        }
    }
    selected
        .as_ref()
        .map(jssemantics::string_convert)
        .unwrap_or_default()
}

fn copilot_normalized_enterprise_host(raw: &str) -> String {
    let host = trim_js(raw);
    if host.is_empty() {
        return String::from(COPILOT_DEFAULT_HOST);
    }
    let with_scheme = if host.contains("://") {
        String::from(host)
    } else {
        format!("https://{host}")
    };
    if let Ok(url) = reqwest::Url::parse(&with_scheme)
        && let Some(hostname) = url.host_str()
        && !hostname.is_empty()
    {
        return if let Some(port) = url.port() {
            format!("{hostname}:{port}")
        } else {
            String::from(hostname)
        };
    }
    let without_scheme = if host
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        &host[7..]
    } else if host
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        &host[8..]
    } else {
        host
    };
    let first = without_scheme.split('/').next().unwrap_or_default();
    let candidate = if first.is_empty() { host } else { first };
    let cleaned = candidate.trim_matches('.').to_lowercase();
    if cleaned.is_empty() {
        String::from(COPILOT_DEFAULT_HOST)
    } else {
        cleaned
    }
}

fn copilot_api_host(enterprise_host: &str) -> String {
    let host = copilot_normalized_enterprise_host(enterprise_host);
    if host == COPILOT_DEFAULT_HOST {
        String::from("api.github.com")
    } else if host.starts_with("api.") {
        host
    } else {
        format!("api.{host}")
    }
}

fn copilot_decode_number(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if value.is_null() || value.as_str().is_some_and(str::is_empty) {
        return None;
    }
    match value {
        Value::Number(_) => jssemantics::as_number(value).filter(|number| number.is_finite()),
        Value::String(text) => {
            if jssemantics::js_trim(text).is_empty() {
                return None;
            }
            let number = jssemantics::string_to_number(text);
            number.is_finite().then_some(number)
        }
        _ => None,
    }
}

fn copilot_parse_quota_snapshot(raw: Option<&Value>) -> Option<CopilotQuota> {
    let raw = raw?.as_object()?;
    let decoded_entitlement = copilot_decode_number(raw.get("entitlement"));
    let decoded_remaining = copilot_decode_number(raw.get("remaining"));
    let entitlement = decoded_entitlement.unwrap_or(0.0);
    let remaining = decoded_remaining.unwrap_or(0.0);
    let unlimited = raw.get("unlimited") == Some(&Value::Bool(true));
    let mut percent_remaining = 0.0;
    let mut has_percent_remaining = false;
    let percent_raw = match raw.get("percent_remaining") {
        Some(value) if !value.is_null() => Some(value),
        _ => raw.get("percentRemaining"),
    };
    let decoded_percent = copilot_decode_number(percent_raw);
    if unlimited {
        percent_remaining = 100.0;
        has_percent_remaining = true;
    } else if let Some(percent) = decoded_percent {
        percent_remaining = percent;
        has_percent_remaining = true;
    } else if decoded_entitlement.is_some_and(|value| value > 0.0) && decoded_remaining.is_some() {
        percent_remaining = remaining / entitlement * 100.0;
        has_percent_remaining = true;
    }
    Some(CopilotQuota {
        entitlement,
        remaining,
        percent_remaining,
        has_percent_remaining,
        unlimited,
        entitlement_was_decoded: decoded_entitlement.is_some(),
        remaining_was_decoded: decoded_remaining.is_some(),
    })
}

fn copilot_is_placeholder(snapshot: &CopilotQuota) -> bool {
    if snapshot.unlimited {
        return false;
    }
    if snapshot.entitlement == 0.0
        && snapshot.remaining == 0.0
        && snapshot.percent_remaining == 0.0
        && !snapshot.has_percent_remaining
    {
        return true;
    }
    snapshot.entitlement_was_decoded
        && snapshot.remaining_was_decoded
        && snapshot.entitlement == 0.0
        && snapshot.remaining == 0.0
}

fn copilot_usable_quota(snapshot: Option<CopilotQuota>) -> Option<CopilotQuota> {
    snapshot.filter(|snapshot| !copilot_is_placeholder(snapshot) && snapshot.has_percent_remaining)
}

fn copilot_decode_count(raw: Option<&Value>, key: &str) -> Option<f64> {
    copilot_decode_number(raw.and_then(|value| value.get(key)))
}

fn copilot_quota_from_counts(monthly: Option<f64>, limited: Option<f64>) -> Option<CopilotQuota> {
    let entitlement = monthly?.max(0.0);
    if entitlement <= 0.0 {
        return None;
    }
    let remaining = limited?.max(0.0);
    copilot_parse_quota_snapshot(Some(&json!({
        "entitlement": number_json(entitlement),
        "remaining": number_json(remaining),
        "percent_remaining": number_json((remaining / entitlement * 100.0).clamp(0.0, 100.0))
    })))
}

fn copilot_dynamic_kind(key: &str) -> &'static str {
    let name = key.to_lowercase();
    if name.contains("chat") {
        "chat"
    } else if name.contains("premium") || name.contains("completion") || name.contains("code") {
        "premium"
    } else {
        "other"
    }
}

fn copilot_parse_direct_quota(raw: Option<&Value>) -> (Option<CopilotQuota>, Option<CopilotQuota>) {
    let object = raw.and_then(Value::as_object);
    if object.is_none() && !raw.is_some_and(Value::is_array) {
        return (None, None);
    }
    let mut premium = copilot_usable_quota(copilot_parse_quota_snapshot(
        object.and_then(|object| object.get("premium_interactions")),
    ));
    let mut chat = copilot_usable_quota(copilot_parse_quota_snapshot(
        object.and_then(|object| object.get("chat")),
    ));
    if premium.is_some() || chat.is_some() {
        return (premium, chat);
    }
    let mut fallback_premium = None;
    let mut fallback_chat = None;
    let mut first_usable = None;
    let entries: Vec<(String, Value)> = match raw {
        Some(Value::Object(object)) => jssemantics::key_order(object.keys().cloned())
            .into_iter()
            .map(|key| {
                let value = object.get(&key).cloned().unwrap_or(Value::Null);
                (key, value)
            })
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value.clone()))
            .collect(),
        _ => Vec::new(),
    };
    for (key, value) in entries {
        let snapshot = copilot_usable_quota(copilot_parse_quota_snapshot(Some(&value)));
        let Some(snapshot) = snapshot else { continue };
        if first_usable.is_none() {
            first_usable = Some(snapshot.clone());
        }
        match copilot_dynamic_kind(&key) {
            "chat" if fallback_chat.is_none() => fallback_chat = Some(snapshot),
            "premium" if fallback_premium.is_none() => fallback_premium = Some(snapshot),
            _ => {}
        }
    }
    let use_first_usable = premium.is_none()
        && fallback_premium.is_none()
        && chat.is_none()
        && fallback_chat.is_none();
    let chat_fallback = fallback_chat.or(if use_first_usable { first_usable } else { None });
    premium = premium.or(fallback_premium);
    chat = chat.or(chat_fallback);
    (premium, chat)
}

fn copilot_truthy_field<'a>(
    object: &'a Map<String, Value>,
    snake: &str,
    camel: &str,
) -> Option<&'a Value> {
    object
        .get(snake)
        .filter(|value| jssemantics::truthy(value))
        .or_else(|| object.get(camel).filter(|value| jssemantics::truthy(value)))
}

fn copilot_parse_usage_response(data: &Value) -> CopilotUsage {
    let empty = Map::new();
    let source = data.as_object().unwrap_or(&empty);
    let quota_source = copilot_truthy_field(source, "quota_snapshots", "quotaSnapshots");
    let (direct_premium, direct_chat) = copilot_parse_direct_quota(quota_source);
    let monthly_source = copilot_truthy_field(source, "monthly_quotas", "monthlyQuotas");
    let limited_source = copilot_truthy_field(source, "limited_user_quotas", "limitedUserQuotas");
    let monthly_chat = copilot_decode_count(monthly_source, "chat");
    let monthly_completions = copilot_decode_count(monthly_source, "completions");
    let limited_chat = copilot_decode_count(limited_source, "chat");
    let limited_completions = copilot_decode_count(limited_source, "completions");
    let plan = copilot_truthy_field(source, "copilot_plan", "copilotPlan")
        .map(jssemantics::string_convert)
        .unwrap_or_else(|| String::from("unknown"));
    let plan = trim_js(&plan);
    CopilotUsage {
        premium: direct_premium.or_else(|| {
            copilot_usable_quota(copilot_quota_from_counts(
                monthly_completions,
                limited_completions,
            ))
        }),
        chat: direct_chat.or_else(|| {
            copilot_usable_quota(copilot_quota_from_counts(monthly_chat, limited_chat))
        }),
        copilot_plan: if plan.is_empty() {
            String::from("unknown")
        } else {
            String::from(plan)
        },
        token_based_billing: source.get("token_based_billing") == Some(&Value::Bool(true))
            || source.get("tokenBasedBilling") == Some(&Value::Bool(true)),
        quota_reset_date: copilot_truthy_field(source, "quota_reset_date", "quotaResetDate")
            .cloned(),
    }
}

fn copilot_days_from_civil_lenient(year: i64, month: i64, day: i64) -> i64 {
    let total_months = year * 12 + (month - 1);
    let normalized_year = total_months.div_euclid(12);
    let normalized_month = total_months.rem_euclid(12) + 1;
    let y = if normalized_month <= 2 {
        normalized_year - 1
    } else {
        normalized_year
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if normalized_month > 2 {
        normalized_month - 3
    } else {
        normalized_month + 9
    };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn copilot_parse_quota_reset_date(value: Option<&Value>) -> Result<Option<String>, ()> {
    let Some(value) = value.filter(|value| jssemantics::truthy(value)) else {
        return Ok(None);
    };
    let converted = jssemantics::string_convert(value);
    let raw = trim_js(&converted);
    if raw.is_empty() {
        return Ok(None);
    }
    if let Some(ms) = jssemantics::parse_lenient_date_ms(raw) {
        // `new Date(parsed).toISOString()` throws outside the ECMAScript Date
        // range; inside `mapCopilotUsageToProvider` that becomes a probe failure,
        // not a missing reset.
        return notion_reset_iso(ms as f64).map(Some);
    }
    let bytes = raw.as_bytes();
    if bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        let parsed_year = raw[0..4].parse::<i64>().map_err(|_| ())?;
        // Date.UTC applies the legacy 0..99 -> 1900..1999 year mapping.
        let year = if (0..=99).contains(&parsed_year) {
            parsed_year + 1900
        } else {
            parsed_year
        };
        let month = raw[5..7].parse::<i64>().map_err(|_| ())?;
        let day = raw[8..10].parse::<i64>().map_err(|_| ())?;
        let ms = copilot_days_from_civil_lenient(year, month, day) * 86_400_000;
        return notion_reset_iso(ms as f64).map(Some);
    }
    Ok(None)
}

fn copilot_display_plan_label(plan: &str) -> String {
    let raw = trim_js(plan).to_lowercase();
    if raw.is_empty() || raw == "unknown" {
        return String::new();
    }
    let mut chars = raw.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    // `charAt(0).toUpperCase()` operates on one UTF-16 code unit. A non-BMP
    // leading scalar is only a lone surrogate there and therefore survives
    // unchanged, even when Unicode defines an uppercase mapping for the scalar.
    if first.len_utf16() != 1 {
        return raw;
    }
    format!("{}{}", first.to_uppercase(), chars.as_str())
}

fn copilot_make_rate_window(snapshot: &CopilotQuota, resets_at: Option<&str>) -> Value {
    let used_percent = (100.0 - snapshot.percent_remaining).max(0.0);
    json!({
        "usedPercent": number_json(used_percent),
        "remainingPercent": number_json(snapshot.percent_remaining.clamp(0.0, 100.0)),
        "resetsAt": if snapshot.unlimited { Value::Null } else { resets_at.map_or(Value::Null, |value| json!(value)) },
        "resetDescription": if used_percent > 100.0 { format!("{}% used", jssemantics::number_to_string(used_percent.round())) } else { String::new() },
        "showMeter": true
    })
}

fn copilot_map_usage(usage: &CopilotUsage, meta: Value) -> Result<Value, ()> {
    let resets_at = copilot_parse_quota_reset_date(usage.quota_reset_date.as_ref())?;
    let mut windows = Vec::new();
    if let Some(premium) = &usage.premium {
        let mut window = copilot_make_rate_window(premium, resets_at.as_deref());
        let object = window.as_object_mut().expect("window object");
        object.insert(String::from("kind"), json!("billing"));
        object.insert(String::from("label"), json!("Premium"));
        windows.push(window);
    }
    if let Some(chat) = &usage.chat {
        let mut window = copilot_make_rate_window(chat, resets_at.as_deref());
        let object = window.as_object_mut().expect("window object");
        object.insert(String::from("kind"), json!("billing"));
        object.insert(String::from("label"), json!("Chat"));
        windows.push(window);
    }
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("copilot"));
    for key in [
        "accountKey",
        "accountName",
        "accountEmail",
        "source",
        "sourceDetail",
        "updatedAt",
    ] {
        if let Some(value) = meta.get(key) {
            input.insert(String::from(key), value.clone());
        }
    }
    input.insert(
        String::from("accountLabel"),
        json!(copilot_display_plan_label(&usage.copilot_plan)),
    );
    input.insert(
        String::from("status"),
        json!(if windows.is_empty() {
            "unavailable"
        } else {
            "ok"
        }),
    );
    input.insert(String::from("windows"), Value::Array(windows));
    Ok(normalized_copilot_row(Value::Object(input)))
}

fn copilot_request_headers(token: &str) -> Option<Vec<(&'static str, Vec<u8>)>> {
    Some(vec![
        ("accept", b"application/json".to_vec()),
        ("authorization", js_byte_string(&format!("token {token}"))?),
        ("editor-version", b"vscode/1.96.2".to_vec()),
        ("editor-plugin-version", b"copilot-chat/0.26.7".to_vec()),
        ("user-agent", COPILOT_USER_AGENT.as_bytes().to_vec()),
        ("x-github-api-version", b"2025-04-01".to_vec()),
    ])
}

fn copilot_identity_headers(token: &str) -> Option<Vec<(&'static str, Vec<u8>)>> {
    Some(vec![
        ("accept", b"application/json".to_vec()),
        ("authorization", js_byte_string(&format!("token {token}"))?),
    ])
}

async fn copilot_fetch_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, Vec<u8>)],
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, CopilotFailure> {
    if context.cancel.is_cancelled() {
        return Err(CopilotFailure::Unavailable);
    }
    let task = async {
        let response = http
            .send_get_byte_headers(url, headers, context)
            .await
            .map_err(|_| CopilotFailure::Unavailable)?;
        if !response.status().is_success() {
            return Err(CopilotFailure::http(response.status().as_u16()));
        }
        ProbeHttp::read_json(response, context)
            .await
            .map_err(|_| CopilotFailure::Unavailable)
    };
    tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| CopilotFailure::Unavailable)?
}

fn copilot_usage_url(api_origin: &str, enterprise_host: &str) -> String {
    if copilot_normalized_enterprise_host(enterprise_host) == COPILOT_DEFAULT_HOST {
        format!("{api_origin}/copilot_internal/user")
    } else {
        format!(
            "https://{}/copilot_internal/user",
            copilot_api_host(enterprise_host)
        )
    }
}

fn copilot_identity_url(api_origin: &str, enterprise_host: &str) -> String {
    if copilot_normalized_enterprise_host(enterprise_host) == COPILOT_DEFAULT_HOST {
        format!("{api_origin}/user")
    } else {
        format!("https://{}/user", copilot_api_host(enterprise_host))
    }
}

fn normalized_copilot_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed copilot row must normalize")
}

fn finish_copilot_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("copilot"));
            }
        }
    }
    row
}

fn copilot_error_row(
    status: &str,
    updated_at: &str,
    account_key: Value,
    account_name: Value,
    source_detail: Value,
) -> Value {
    finish_copilot_row(normalized_copilot_row(json!({
        "provider": "copilot",
        "accountKey": account_key,
        "accountName": account_name,
        "source": "api",
        "sourceDetail": source_detail,
        "status": status,
        "updatedAt": updated_at,
        "windows": []
    })))
}

fn copilot_scope(config: &Value) -> Option<Value> {
    let scope = config.get("limitRefreshScope")?;
    (scope.get("provider") == Some(&Value::String(String::from("copilot"))))
        .then(|| scope.get("accountKey").cloned().unwrap_or(Value::Null))
}

fn copilot_account_key(seed: &str, host: &str) -> String {
    let normalized = copilot_normalized_enterprise_host(host);
    if normalized == COPILOT_DEFAULT_HOST {
        hash_key(&["copilot", seed])
    } else {
        hash_key(&["copilot", &normalized, seed])
    }
}

fn copilot_fallback_key(token: &str, host: &str) -> String {
    copilot_account_key(token, host)
}

fn copilot_retire_fallbacks(rows: Vec<Value>, fallback_key: &str, config: &Value) -> Vec<Value> {
    if copilot_scope(config)
        .as_ref()
        .is_some_and(jssemantics::truthy)
    {
        return rows;
    }
    let current: HashSet<&str> = rows
        .iter()
        .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
        .collect();
    if current.contains(fallback_key) {
        return rows;
    }
    let previous_has_key = config
        .get("previousLimits")
        .and_then(|previous| previous.get("providers"))
        .and_then(Value::as_array)
        .is_some_and(|providers| {
            providers
                .iter()
                .any(|row| row.get("accountKey").and_then(Value::as_str) == Some(fallback_key))
        });
    if !previous_has_key {
        return rows;
    }
    let mut out = rows;
    out.push(json!({
        "provider": "copilot",
        "accountKey": fallback_key,
        "removed": true
    }));
    out
}

fn copilot_context_clone(context: &ProbeContext) -> ProbeContext {
    ProbeContext {
        report_retry_after: context.report_retry_after.clone(),
        cancel: context.cancel.clone(),
    }
}

async fn fetch_copilot(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    identity_cache: CopilotIdentityCache,
    config: CopilotProbeConfig,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let token = copilot_token(&env, &request.config);
    if token.is_empty() {
        let row = finish_copilot_row(normalized_copilot_row(json!({
            "provider": "copilot",
            "source": "api",
            "status": "notConfigured",
            "updatedAt": updated_at,
            "windows": []
        })));
        return ProbeOutcome::Rows(copilot_apply_scope(vec![row], &request.config));
    }
    let enterprise_host_input = copilot_enterprise_host_input(&env, &request.config);
    let enterprise_host = copilot_normalized_enterprise_host(&enterprise_host_input);
    let fallback_key = copilot_fallback_key(&token, &enterprise_host);
    let scope_key = copilot_scope(&request.config);
    let injected_key = scope_key
        .as_ref()
        .filter(|key| key.as_str() == Some(fallback_key.as_str()))
        .and_then(|key| key.as_str().map(String::from));
    let explicit_key = request
        .config
        .get("accountKey")
        .filter(|value| jssemantics::truthy(value))
        .cloned()
        .or_else(|| injected_key.map(Value::String));
    let source_detail = request
        .config
        .get("sourceDetail")
        .cloned()
        .unwrap_or(Value::Null);
    let fingerprint = hash_key(&["copilot-credential", &enterprise_host, &token]);
    let remembered = identity_cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&fingerprint)
        .filter(|identity| identity.fingerprint == fingerprint)
        .cloned();

    let usage_headers = match copilot_request_headers(&token) {
        Some(headers) => headers,
        None => {
            let row = copilot_error_row(
                "unavailable",
                &updated_at,
                explicit_key.clone().unwrap_or_else(|| {
                    json!(
                        remembered
                            .as_ref()
                            .map_or(fallback_key.clone(), |identity| identity
                                .account_key
                                .clone())
                    )
                }),
                request
                    .config
                    .get("accountName")
                    .filter(|value| jssemantics::truthy(value))
                    .cloned()
                    .unwrap_or_else(|| {
                        json!(
                            remembered
                                .as_ref()
                                .map_or(String::new(), |identity| identity.account_name.clone())
                        )
                    }),
                source_detail.clone(),
            );
            return ProbeOutcome::Rows(copilot_apply_scope(
                copilot_retire_fallbacks(vec![row], &fallback_key, &request.config),
                &request.config,
            ));
        }
    };
    let identity_headers = match copilot_identity_headers(&token) {
        Some(headers) => headers,
        None => {
            let row = copilot_error_row(
                "unavailable",
                &updated_at,
                explicit_key.clone().unwrap_or_else(|| {
                    json!(
                        remembered
                            .as_ref()
                            .map_or(fallback_key.clone(), |identity| identity
                                .account_key
                                .clone())
                    )
                }),
                request
                    .config
                    .get("accountName")
                    .filter(|value| jssemantics::truthy(value))
                    .cloned()
                    .unwrap_or_else(|| {
                        json!(
                            remembered
                                .as_ref()
                                .map_or(String::new(), |identity| identity.account_name.clone())
                        )
                    }),
                source_detail.clone(),
            );
            return ProbeOutcome::Rows(copilot_apply_scope(
                copilot_retire_fallbacks(vec![row], &fallback_key, &request.config),
                &request.config,
            ));
        }
    };
    let usage_url = copilot_usage_url(&config.api_origin, &enterprise_host);
    let identity_url = copilot_identity_url(&config.api_origin, &enterprise_host);
    let usage_http = http.clone();
    let usage_context = copilot_context_clone(&context);
    let usage_handle = tokio::spawn(async move {
        copilot_fetch_json(
            &usage_http,
            &usage_url,
            &usage_headers,
            &usage_context,
            config.fetch_timeout_ms,
        )
        .await
    });
    let identity_http = http.clone();
    let identity_context = copilot_context_clone(&context);
    let identity_timeout = config.fetch_timeout_ms;
    let identity_handle = tokio::spawn(async move {
        copilot_fetch_json(
            &identity_http,
            &identity_url,
            &identity_headers,
            &identity_context,
            identity_timeout,
        )
        .await
        .ok()
    });
    // Promise.all is fail-fast: a usage rejection completes the provider while
    // the already-started identity promise is left to finish unobserved.
    let usage_result = usage_handle
        .await
        .unwrap_or(Err(CopilotFailure::Unavailable));
    let usage_body = match usage_result {
        Ok(body) => body,
        Err(error) => {
            let account_key = explicit_key.clone().unwrap_or_else(|| {
                json!(
                    remembered
                        .as_ref()
                        .map_or(fallback_key.clone(), |identity| identity
                            .account_key
                            .clone())
                )
            });
            let account_name = request
                .config
                .get("accountName")
                .filter(|value| jssemantics::truthy(value))
                .cloned()
                .unwrap_or_else(|| {
                    json!(
                        remembered
                            .as_ref()
                            .map_or(String::new(), |identity| identity.account_name.clone())
                    )
                });
            let row = copilot_error_row(
                error.status(),
                &updated_at,
                account_key,
                account_name,
                source_detail.clone(),
            );
            let rows = copilot_retire_fallbacks(vec![row], &fallback_key, &request.config);
            return ProbeOutcome::Rows(copilot_apply_scope(rows, &request.config));
        }
    };
    let usage = copilot_parse_usage_response(&usage_body);
    if usage.premium.is_none() && usage.chat.is_none() && !usage.token_based_billing {
        let account_key = explicit_key.clone().unwrap_or_else(|| {
            json!(
                remembered
                    .as_ref()
                    .map_or(fallback_key.clone(), |identity| identity
                        .account_key
                        .clone())
            )
        });
        let account_name = request
            .config
            .get("accountName")
            .filter(|value| jssemantics::truthy(value))
            .cloned()
            .unwrap_or_else(|| {
                json!(
                    remembered
                        .as_ref()
                        .map_or(String::new(), |identity| identity.account_name.clone())
                )
            });
        let row = copilot_error_row(
            "unavailable",
            &updated_at,
            account_key,
            account_name,
            source_detail.clone(),
        );
        let rows = copilot_retire_fallbacks(vec![row], &fallback_key, &request.config);
        return ProbeOutcome::Rows(copilot_apply_scope(rows, &request.config));
    }

    let identity_body = identity_handle.await.unwrap_or(None);
    let empty_identity = Map::new();
    let identity_object = identity_body
        .as_ref()
        .and_then(Value::as_object)
        .unwrap_or(&empty_identity);
    let login_raw = identity_object
        .get("login")
        .filter(|value| jssemantics::truthy(value))
        .map(jssemantics::string_convert)
        .unwrap_or_default();
    let login = trim_js(&login_raw).to_string();
    let id = identity_object.get("id");
    let account_seed = if !login.is_empty() {
        login.clone()
    } else if let Some(id) = id.filter(|value| !value.is_null()) {
        jssemantics::string_convert(id)
    } else {
        String::new()
    };
    if explicit_key.is_none() && !account_seed.is_empty() {
        let identity = CopilotRememberedIdentity {
            fingerprint: fingerprint.clone(),
            account_key: copilot_account_key(&account_seed, &enterprise_host),
            account_name: login.clone(),
        };
        identity_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(fingerprint.clone(), identity);
    }
    let resolved_key = explicit_key.clone().unwrap_or_else(|| {
        if !account_seed.is_empty() {
            json!(copilot_account_key(&account_seed, &enterprise_host))
        } else if let Some(identity) = &remembered {
            json!(identity.account_key.clone())
        } else {
            json!(fallback_key.clone())
        }
    });
    let account_name = if !login.is_empty() {
        json!(login)
    } else if let Some(value) = request
        .config
        .get("accountName")
        .filter(|value| jssemantics::truthy(value))
    {
        value.clone()
    } else if let Some(identity) = &remembered {
        json!(identity.account_name.clone())
    } else {
        json!("")
    };
    let mapped = copilot_map_usage(
        &usage,
        json!({
            "accountKey": resolved_key,
            "accountName": account_name,
            "accountEmail": "",
            "source": "api",
            "sourceDetail": source_detail.clone(),
            "updatedAt": updated_at
        }),
    );
    let row = match mapped {
        Ok(row) => finish_copilot_row(row),
        Err(()) => {
            let error_key = explicit_key.clone().unwrap_or_else(|| {
                json!(
                    remembered
                        .as_ref()
                        .map_or(fallback_key.clone(), |identity| identity
                            .account_key
                            .clone())
                )
            });
            let error_name = request
                .config
                .get("accountName")
                .filter(|value| jssemantics::truthy(value))
                .cloned()
                .unwrap_or_else(|| {
                    json!(
                        remembered
                            .as_ref()
                            .map_or(String::new(), |identity| identity.account_name.clone())
                    )
                });
            copilot_error_row(
                "unavailable",
                &updated_at,
                error_key,
                error_name,
                source_detail.clone(),
            )
        }
    };
    let rows = copilot_retire_fallbacks(vec![row], &fallback_key, &request.config);
    ProbeOutcome::Rows(copilot_apply_scope(rows, &request.config))
}

fn copilot_apply_scope(rows: Vec<Value>, config: &Value) -> Vec<Value> {
    let Some(scope_key) = copilot_scope(config).filter(jssemantics::truthy) else {
        return rows;
    };
    rows.into_iter()
        .filter(|row| {
            row.get("removed") == Some(&Value::Bool(true))
                || row.get("accountKey").is_some_and(|key| key == &scope_key)
        })
        .collect()
}

// ----- DeepSeek -----

#[derive(Clone)]
struct DeepseekConsoleCache {
    start: f64,
    expires_at: f64,
    tool_spends: Vec<(String, f64)>,
}

#[derive(Clone)]
struct DeepseekFundedRow {
    currency: String,
    amount: f64,
    paid: f64,
}

#[derive(Clone)]
struct DeepseekHistoryEntry {
    tracking_since: f64,
    last_paid: Option<f64>,
    all_time_spend: f64,
    daily_spend: Vec<(String, f64)>,
}

struct DeepseekConsumption {
    today_spend: f64,
    week_spend: f64,
    month_spend: f64,
    all_time_spend: f64,
    tracking_since: String,
    month_since_tracking: bool,
}

fn deepseek_clean_config_secret(value: Option<&Value>) -> Option<String> {
    clean_secret(value.and_then(Value::as_str))
}

fn deepseek_token(env: &HashMap<String, String>, config: &Value) -> String {
    if let Some(explicit) = deepseek_clean_config_secret(config.get("deepseekApiKey")) {
        return explicit;
    }
    for name in ["DEEPSEEK_API_KEY", "DEEPSEEK_KEY"] {
        if let Some(value) = clean_secret(env.get(name).map(String::as_str)) {
            return value;
        }
    }
    String::new()
}

fn deepseek_skip_whitespace(text: &str) -> &str {
    text.trim_start_matches(jssemantics::is_js_whitespace)
}

fn deepseek_strip_ascii_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let head = text.get(..word.len())?;
    head.eq_ignore_ascii_case(word)
        .then_some(&text[word.len()..])
}

fn normalize_deepseek_web_token(value: Option<&Value>) -> String {
    let Some(cleaned) = deepseek_clean_config_secret(value) else {
        return String::new();
    };
    let mut raw = cleaned.as_str();
    if let Some(rest) = deepseek_strip_ascii_word(raw, "authorization") {
        let rest = deepseek_skip_whitespace(rest);
        if let Some(after_colon) = rest.strip_prefix(':') {
            raw = deepseek_skip_whitespace(after_colon);
        }
    }
    if let Some(rest) = deepseek_strip_ascii_word(raw, "bearer") {
        let skipped = deepseek_skip_whitespace(rest);
        if skipped.len() != rest.len() {
            raw = skipped;
        }
    }
    let raw = jssemantics::js_trim(raw);
    if raw.chars().any(|char| {
        char <= '\u{1f}' || char == '\u{7f}' || char == ';' || jssemantics::is_js_whitespace(char)
    }) {
        String::new()
    } else {
        String::from(raw)
    }
}

fn deepseek_number_or_null(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if let Value::Number(_) = value {
        let number = jssemantics::as_number(value)?;
        return number.is_finite().then_some(number);
    }
    if let Value::String(text) = value {
        if jssemantics::js_trim(text).is_empty() {
            return None;
        }
        let number = jssemantics::string_to_number(text);
        return number.is_finite().then_some(number);
    }
    None
}

fn deepseek_js_string(value: Option<&Value>) -> String {
    value
        .filter(|value| jssemantics::truthy(value))
        .map(jssemantics::string_convert)
        .unwrap_or_default()
}

fn select_deepseek_funded_row(rows: &[Value]) -> Result<DeepseekFundedRow, ()> {
    let mut parsed = Vec::new();
    for row in rows {
        let field = |key: &str| {
            if !jssemantics::truthy(row) {
                return row.clone();
            }
            row.get(key)
                .cloned()
                .unwrap_or_else(limitscore_rs::js::undefined)
        };
        let amount = jssemantics::to_number(&field("total_balance"));
        let paid = jssemantics::to_number(&field("topped_up_balance"));
        let currency_value = field("currency");
        let currency =
            jssemantics::js_trim(&deepseek_js_string(Some(&currency_value))).to_uppercase();
        if amount.is_finite() && paid.is_finite() && !currency.is_empty() {
            parsed.push(DeepseekFundedRow {
                currency,
                amount,
                paid,
            });
        }
    }
    if parsed.is_empty() {
        return Err(());
    }
    let mut funded: Vec<DeepseekFundedRow> = parsed
        .iter()
        .filter(|row| row.amount > 0.0)
        .cloned()
        .collect();
    limitscore_rs::js::sort(&mut funded, |a, b| {
        let by_amount = b.amount - a.amount;
        if by_amount != 0.0 {
            by_amount
        } else if a.currency == "USD" {
            -1.0
        } else if b.currency == "USD" {
            1.0
        } else {
            0.0
        }
    });
    if let Some(row) = funded.first() {
        return Ok(row.clone());
    }
    Ok(parsed
        .iter()
        .find(|row| row.currency == "USD")
        .unwrap_or(&parsed[0])
        .clone())
}

fn deepseek_zoned(ms: f64, timezone: &jiff::tz::TimeZone) -> Option<jiff::Zoned> {
    if !ms.is_finite() {
        return None;
    }
    let ms = ms as i64 as f64;
    let seconds = (ms / 1000.0).floor();
    let fraction_ms = ms - seconds * 1000.0;
    let nanoseconds = (fraction_ms * 1_000_000.0).round() as i32;
    jiff::Timestamp::new(seconds as i64, nanoseconds)
        .ok()
        .map(|timestamp| timestamp.to_zoned(timezone.clone()))
}

fn deepseek_timezone(env: &HashMap<String, String>) -> jiff::tz::TimeZone {
    if let Some(name) = env
        .get("TZ")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        && let Ok(timezone) = jiff::tz::TimeZone::get(name)
    {
        return timezone;
    }
    jiff::tz::TimeZone::system()
}

fn deepseek_local_day_key(ms: f64, timezone: &jiff::tz::TimeZone) -> String {
    let Some(zoned) = deepseek_zoned(ms, timezone) else {
        return String::new();
    };
    let date = zoned.date();
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

fn deepseek_midnight_ms(date: jiff::civil::Date, timezone: &jiff::tz::TimeZone) -> Option<f64> {
    Some(
        date.at(0, 0, 0, 0)
            .to_zoned(timezone.clone())
            .ok()?
            .timestamp()
            .as_millisecond() as f64,
    )
}

fn deepseek_start_of_local_day(ms: f64, timezone: &jiff::tz::TimeZone) -> Option<f64> {
    deepseek_midnight_ms(deepseek_zoned(ms, timezone)?.date(), timezone)
}

fn deepseek_start_of_local_month(ms: f64, timezone: &jiff::tz::TimeZone) -> Option<f64> {
    let date = deepseek_zoned(ms, timezone)?.date();
    deepseek_midnight_ms(jiff::civil::date(date.year(), date.month(), 1), timezone)
}

fn deepseek_local_day_start_from_key(key: &str, timezone: &jiff::tz::TimeZone) -> Option<f64> {
    let bytes = key.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if !bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        return None;
    }
    let year = key[0..4].parse::<i16>().ok()?;
    let month = key[5..7].parse::<i8>().ok()?;
    let day = key[8..10].parse::<i8>().ok()?;
    let date = jiff::civil::date(year, month, day);
    let start = deepseek_midnight_ms(date, timezone)?;
    (deepseek_local_day_key(start, timezone) == key).then_some(start)
}

fn deepseek_round2(value: f64) -> f64 {
    ((value + f64::EPSILON) * 100.0).round() / 100.0
}

fn deepseek_valid_date_ms(value: Option<&Value>) -> Option<f64> {
    let milliseconds = value.map_or(f64::NAN, jssemantics::to_number);
    if milliseconds.is_finite() && (milliseconds as i64).abs() <= 8_640_000_000_000_000_i64 {
        Some(milliseconds)
    } else {
        None
    }
}

fn deepseek_add_daily_spend(
    daily_spend: &mut Vec<(String, f64)>,
    timestamp: f64,
    amount: f64,
    timezone: &jiff::tz::TimeZone,
) {
    if amount <= 0.0 || amount.is_nan() {
        return;
    }
    let key = deepseek_local_day_key(timestamp, timezone);
    let current = daily_spend
        .iter()
        .find(|(day, _)| day == &key)
        .map(|(_, amount)| *amount)
        .unwrap_or(0.0);
    let rounded = deepseek_round2(current + amount);
    if let Some(existing) = daily_spend.iter_mut().find(|(day, _)| day == &key) {
        existing.1 = rounded;
    } else {
        daily_spend.push((key, rounded));
    }
}

fn compact_deepseek_legacy_entry(
    entry: &Value,
    _currency: &str,
    now: f64,
    timezone: &jiff::tz::TimeZone,
) -> DeepseekHistoryEntry {
    let mut snapshots = entry
        .get("snapshots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|snapshot| {
            let ts = deepseek_valid_date_ms(snapshot.get("ts"));
            let paid = jssemantics::to_number(snapshot.get("paid").unwrap_or(&Value::Null));
            (ts.is_some() && paid.is_finite()).then_some((ts.unwrap_or(0.0), paid))
        })
        .collect::<Vec<_>>();
    limitscore_rs::js::sort(&mut snapshots, |a, b| a.0 - b.0);
    let mut daily_spend = Vec::new();
    for index in 1..snapshots.len() {
        deepseek_add_daily_spend(
            &mut daily_spend,
            snapshots[index].0,
            (snapshots[index - 1].1 - snapshots[index].1).max(0.0),
            timezone,
        );
    }
    let all_time_spend = deepseek_round2(
        daily_spend
            .iter()
            .fold(0.0, |sum, (_, amount)| sum + amount),
    );
    DeepseekHistoryEntry {
        tracking_since: snapshots.first().map(|(ts, _)| *ts).unwrap_or(now),
        last_paid: snapshots.last().map(|(_, paid)| *paid),
        all_time_spend,
        daily_spend,
    }
}

fn deepseek_entry_json(entry: &DeepseekHistoryEntry, currency: &str) -> Value {
    let mut daily = Map::new();
    for (key, amount) in &entry.daily_spend {
        daily.insert(key.clone(), number_json(*amount));
    }
    json!({
        "version": 2,
        "currency": currency,
        "trackingSince": number_json(entry.tracking_since),
        "lastPaid": entry.last_paid.map_or(Value::Null, number_json),
        "allTimeSpend": number_json(entry.all_time_spend),
        "dailySpend": Value::Object(daily)
    })
}

fn deepseek_entry_from_json(entry: &DeepseekHistoryEntry, currency: &str) -> Value {
    deepseek_entry_json(entry, currency)
}

fn deepseek_js_json_string(value: &Value) -> String {
    match value {
        Value::Null => String::from("null"),
        Value::Bool(value) => value.to_string(),
        Value::Number(_) => {
            jssemantics::number_to_string(jssemantics::as_number(value).unwrap_or(f64::NAN))
        }
        Value::String(text) => serde_json::to_string(text).unwrap_or_else(|_| String::from("\"\"")),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(deepseek_js_json_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Object(object) => format!(
            "{{{}}}",
            object
                .iter()
                .map(|(key, item)| format!(
                    "{}:{}",
                    serde_json::to_string(key).unwrap_or_else(|_| String::from("\"\"")),
                    deepseek_js_json_string(item)
                ))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

fn normalized_deepseek_entry(
    entry: Option<&Value>,
    currency: &str,
    now: f64,
    timezone: &jiff::tz::TimeZone,
) -> (DeepseekHistoryEntry, bool) {
    let strict_version_two = entry
        .and_then(|entry| entry.get("version"))
        .is_some_and(|version| version.as_f64() == Some(2.0));
    let exact_currency = entry
        .and_then(|entry| entry.get("currency"))
        .and_then(Value::as_str)
        == Some(currency);
    if !strict_version_two || !exact_currency {
        if exact_currency
            && entry
                .and_then(|entry| entry.get("snapshots"))
                .is_some_and(Value::is_array)
            && let Some(raw) = entry
        {
            return (
                compact_deepseek_legacy_entry(raw, currency, now, timezone),
                true,
            );
        }
        return (
            DeepseekHistoryEntry {
                tracking_since: now,
                last_paid: None,
                all_time_spend: 0.0,
                daily_spend: Vec::new(),
            },
            true,
        );
    }

    let tracking_since =
        deepseek_valid_date_ms(entry.and_then(|entry| entry.get("trackingSince"))).unwrap_or(now);
    let last_paid_value = entry.and_then(|entry| entry.get("lastPaid"));
    let absent_last_paid = last_paid_value.is_none_or(|value| {
        value.is_null() || jssemantics::is_undefined(value) || value.as_str() == Some("")
    });
    let last_paid_number = if absent_last_paid {
        f64::NAN
    } else {
        last_paid_value.map_or(f64::NAN, jssemantics::to_number)
    };
    let last_paid = last_paid_number.is_finite().then_some(last_paid_number);
    let mut daily_spend = entry
        .and_then(|entry| entry.get("dailySpend"))
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let amount = jssemantics::to_number(value);
            (deepseek_local_day_start_from_key(key, timezone).is_some()
                && amount.is_finite()
                && amount > 0.0)
                .then(|| (key.clone(), deepseek_round2(amount)))
        })
        .collect::<Vec<_>>();
    daily_spend.sort_by(|a, b| a.0.cmp(&b.0));
    let stored_all_time = entry
        .and_then(|entry| entry.get("allTimeSpend"))
        .map_or(f64::NAN, jssemantics::to_number);
    let all_time_spend = if stored_all_time.is_finite() && stored_all_time >= 0.0 {
        deepseek_round2(stored_all_time)
    } else {
        deepseek_round2(
            daily_spend
                .iter()
                .fold(0.0, |sum, (_, amount)| sum + amount),
        )
    };
    let normalized = DeepseekHistoryEntry {
        tracking_since,
        last_paid,
        all_time_spend,
        daily_spend,
    };
    let changed = entry.is_none_or(|raw| {
        deepseek_js_json_string(&deepseek_entry_from_json(&normalized, currency))
            != deepseek_js_json_string(raw)
    });
    (normalized, changed)
}

fn deepseek_prune_daily_spend(
    daily_spend: &[(String, f64)],
    now: f64,
    timezone: &jiff::tz::TimeZone,
) -> Vec<(String, f64)> {
    let cutoff = deepseek_start_of_local_day(now - 40.0 * 24.0 * 60.0 * 60.0 * 1000.0, timezone)
        .unwrap_or(f64::NEG_INFINITY);
    let mut pruned = daily_spend
        .iter()
        .filter(|(key, _)| {
            deepseek_local_day_start_from_key(key, timezone).is_some_and(|start| start >= cutoff)
        })
        .cloned()
        .collect::<Vec<_>>();
    pruned.sort_by(|a, b| a.0.cmp(&b.0));
    pruned
}

fn compact_deepseek_legacy_entries(
    store: &mut Map<String, Value>,
    now: f64,
    timezone: &jiff::tz::TimeZone,
) -> bool {
    let mut changed = false;
    let keys = store.keys().cloned().collect::<Vec<_>>();
    for key in keys {
        let Some(entry) = store.get(&key).cloned() else {
            continue;
        };
        let currency_value = entry.get("currency");
        let currency_text = deepseek_js_string(currency_value);
        let currency = jssemantics::js_trim(&currency_text);
        if currency.is_empty() || !entry.get("snapshots").is_some_and(Value::is_array) {
            continue;
        }
        let mut compacted = compact_deepseek_legacy_entry(&entry, currency, now, timezone);
        compacted.daily_spend = deepseek_prune_daily_spend(&compacted.daily_spend, now, timezone);
        store.insert(key, deepseek_entry_json(&compacted, currency));
        changed = true;
    }
    changed
}

fn deepseek_read_json(path: &std::path::Path) -> Value {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Value::Null;
    };
    if jssemantics::js_trim(&content).is_empty() {
        return Value::Null;
    }
    serde_json::from_str(&content).unwrap_or(Value::Null)
}

fn deepseek_write_json_atomic(path: &std::path::Path, value: &Value) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temp_path = path.with_file_name(format!(
        "{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    ));
    let mut serialized = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    serialized.push('\n');
    std::fs::write(&temp_path, serialized).map_err(|error| error.to_string())?;
    std::fs::rename(&temp_path, path).map_err(|error| error.to_string())
}

fn deepseek_shared_data_dir(env: &HashMap<String, String>) -> std::path::PathBuf {
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .cloned()
        .unwrap_or_default();
    let platform = if std::env::consts::OS == "macos" {
        "darwin"
    } else if std::env::consts::OS == "windows" {
        "win32"
    } else {
        std::env::consts::OS
    };
    crate::paths::shared_data_dir(env, platform, &home)
}

fn compute_deepseek_consumption(
    entry: &DeepseekHistoryEntry,
    now: f64,
    timezone: &jiff::tz::TimeZone,
) -> DeepseekConsumption {
    let today_key = deepseek_local_day_key(now, timezone);
    let today = deepseek_zoned(now, timezone).map(|zoned| zoned.date());
    let week_start_key = today
        .and_then(|date| date.checked_sub(jiff::Span::new().days(6)).ok())
        .map(|date| format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day()))
        .unwrap_or_default();
    let month_key = today_key.get(..7).unwrap_or("").to_string();
    let mut week_spend = 0.0;
    let mut month_spend = 0.0;
    for (key, amount) in &entry.daily_spend {
        if key.as_str() >= week_start_key.as_str() && key.as_str() <= today_key.as_str() {
            week_spend += amount;
        }
        if key.starts_with(&month_key) {
            month_spend += amount;
        }
    }
    DeepseekConsumption {
        today_spend: deepseek_round2(
            entry
                .daily_spend
                .iter()
                .find(|(key, _)| key == &today_key)
                .map(|(_, amount)| *amount)
                .unwrap_or(0.0),
        ),
        week_spend: deepseek_round2(week_spend),
        month_spend: deepseek_round2(month_spend),
        all_time_spend: deepseek_round2(entry.all_time_spend),
        tracking_since: notion_reset_iso(entry.tracking_since)
            .expect("validated DeepSeek tracking timestamp must format"),
        month_since_tracking: deepseek_start_of_local_month(now, timezone)
            .is_some_and(|start| entry.tracking_since > start),
    }
}

fn record_deepseek_consumption(
    account_key: &str,
    currency: &str,
    paid: f64,
    now: f64,
    env: &HashMap<String, String>,
) -> Result<DeepseekConsumption, String> {
    if account_key.is_empty() || currency.is_empty() || !paid.is_finite() {
        return Err(String::from("invalid DeepSeek balance observation"));
    }
    let timezone = deepseek_timezone(env);
    let data_dir = deepseek_shared_data_dir(env);
    let store_path = data_dir.join("deepseek-balance-v2.json");
    let legacy_store_path = data_dir.join("deepseek-balance.json");
    let current = deepseek_read_json(&store_path);
    let (mut store, migrated) = if current.is_object() {
        (current.as_object().cloned().unwrap_or_default(), false)
    } else {
        let legacy = deepseek_read_json(&legacy_store_path);
        if legacy.is_object() && legacy_store_path != store_path {
            (legacy.as_object().cloned().unwrap_or_default(), true)
        } else {
            (Map::new(), false)
        }
    };
    let mut changed = migrated | compact_deepseek_legacy_entries(&mut store, now, &timezone);
    let raw_entry = store.get(account_key).cloned();
    let (mut entry, normalized_changed) =
        normalized_deepseek_entry(raw_entry.as_ref(), currency, now, &timezone);
    changed |= normalized_changed;

    if entry.last_paid.is_none() {
        entry.last_paid = Some(paid);
        changed = true;
    } else if entry.last_paid != Some(paid) {
        let drop = (entry.last_paid.unwrap_or(0.0) - paid).max(0.0);
        deepseek_add_daily_spend(&mut entry.daily_spend, now, drop, &timezone);
        entry.all_time_spend = deepseek_round2(entry.all_time_spend + drop);
        entry.last_paid = Some(paid);
        changed = true;
    }

    let pruned = deepseek_prune_daily_spend(&entry.daily_spend, now, &timezone);
    if pruned != entry.daily_spend {
        changed = true;
    }
    entry.daily_spend = pruned;

    if changed {
        store.insert(
            String::from(account_key),
            deepseek_entry_json(&entry, currency),
        );
        deepseek_write_json_atomic(&store_path, &Value::Object(store))?;
    }
    Ok(compute_deepseek_consumption(&entry, now, &timezone))
}

fn deepseek_fetch_status(status: u16) -> &'static str {
    match status {
        401 => "unauthorized",
        429 => "sourceRateLimited",
        _ => "unavailable",
    }
}

async fn deepseek_get_json(
    http: &ProbeHttp,
    url: &str,
    headers: &[(&str, Vec<u8>)],
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, &'static str> {
    let task = async {
        let response = http
            .send_get_byte_headers(url, headers, context)
            .await
            .map_err(|_| "unavailable")?;
        if !response.status().is_success() {
            return Err(deepseek_fetch_status(response.status().as_u16()));
        }
        ProbeHttp::read_json(response, context)
            .await
            .map_err(|_| "unavailable")
    };
    tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| "unavailable")?
}

fn deepseek_console_cache_key(account_key: &str, token: &str, currency: &str) -> String {
    hash_key(&["deepseek-console", account_key, token, currency])
}

fn deepseek_strict_zero(value: Option<&Value>) -> bool {
    value
        .and_then(jssemantics::as_number)
        .is_some_and(|number| number == 0.0)
}

fn deepseek_strict_number_eq(value: Option<&Value>, expected: f64) -> bool {
    value
        .and_then(jssemantics::as_number)
        .is_some_and(|number| number == expected)
}

struct DeepseekConsoleAccount<'a> {
    token: &'a str,
    account_key: &'a str,
    currency: &'a str,
    now: f64,
    timezone: &'a jiff::tz::TimeZone,
}

async fn fetch_deepseek_tool_spends(
    http: &ProbeHttp,
    config: &DeepseekProbeConfig,
    context: &ProbeContext,
    cache: &Arc<std::sync::Mutex<HashMap<String, DeepseekConsoleCache>>>,
    account: DeepseekConsoleAccount<'_>,
) -> Vec<(String, f64)> {
    let token = account.token;
    let account_key = account.account_key;
    let currency = account.currency;
    let now = account.now;
    let timezone = account.timezone;
    if token.is_empty() {
        return Vec::new();
    }
    let Some(zoned) = deepseek_zoned(now, timezone) else {
        return Vec::new();
    };
    let date = zoned.date();
    let tz = f64::from(zoned.offset().seconds());
    let month_start_utc = jiff::civil::date(date.year(), date.month(), 1)
        .at(0, 0, 0, 0)
        .to_zoned(jiff::tz::TimeZone::UTC)
        .map(|zoned| zoned.timestamp().as_millisecond() as f64)
        .unwrap_or(f64::NAN);
    let Some(tomorrow) = date.checked_add(jiff::Span::new().days(1)).ok() else {
        return Vec::new();
    };
    let month_end_utc = tomorrow
        .at(0, 0, 0, 0)
        .to_zoned(jiff::tz::TimeZone::UTC)
        .map(|zoned| zoned.timestamp().as_millisecond() as f64)
        .unwrap_or(f64::NAN);
    let start = month_start_utc / 1000.0 - tz;
    let end = month_end_utc / 1000.0 - tz;
    let cache_key = deepseek_console_cache_key(account_key, token, currency);
    if let Some(cached) = cache.lock().ok().and_then(|cache| {
        cache.get(&cache_key).and_then(|cached| {
            (cached.start == start && cached.expires_at > now).then(|| cached.tool_spends.clone())
        })
    }) {
        return cached;
    }

    let query = format!(
        "start={}&end={}&tz={}",
        jssemantics::number_to_string(start),
        jssemantics::number_to_string(end),
        jssemantics::number_to_string(tz)
    );
    let url = format!("{}?{}", config.console_cost_url, query);
    let Some(authorization) = js_byte_string(&format!("Bearer {token}")) else {
        return Vec::new();
    };
    let headers = [("authorization", authorization)];
    let Ok(body) = deepseek_get_json(http, &url, &headers, context, config.fetch_timeout_ms).await
    else {
        return Vec::new();
    };
    let data = body.get("data").and_then(|data| data.get("biz_data"));
    if !deepseek_strict_zero(body.get("code"))
        || !deepseek_strict_zero(body.get("data").and_then(|data| data.get("biz_code")))
        || !deepseek_strict_number_eq(data.and_then(|data| data.get("start")), start)
        || !deepseek_strict_number_eq(data.and_then(|data| data.get("end")), end)
    {
        return Vec::new();
    }
    let rows = data
        .and_then(|data| data.get("data"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let Some(row) = rows
        .iter()
        .find(|item| deepseek_js_string(item.get("currency")).to_uppercase() == currency)
    else {
        return Vec::new();
    };
    let mut list = Vec::new();
    for key in ["series", "function_series"] {
        if let Some(series) = row.get(key).and_then(Value::as_array) {
            list.extend(series.iter().cloned());
        }
    }
    if list.is_empty() {
        return Vec::new();
    }
    let mut malformed = false;
    let mut spends = Vec::new();
    for (key, names) in [
        ("searchSpend", ["server-tool-search", "tool-search"]),
        ("fetchSpend", ["server-tool-fetch", "tool-fetch"]),
    ] {
        let mut total = 0.0;
        for item in list.iter().filter(|item| {
            item.get("model")
                .and_then(Value::as_str)
                .is_some_and(|model| names.contains(&model))
        }) {
            let Some(buckets) = item.get("buckets").and_then(Value::as_array) else {
                malformed = true;
                break;
            };
            for bucket in buckets {
                let Some(cost) = deepseek_number_or_null(bucket.get("cost")) else {
                    malformed = true;
                    break;
                };
                total += cost;
            }
            if malformed {
                break;
            }
        }
        if malformed {
            break;
        }
        if total > 0.0 {
            spends.push((String::from(key), total));
        }
    }
    if malformed {
        return Vec::new();
    }
    if let Ok(mut cache) = cache.lock() {
        cache.insert(
            cache_key,
            DeepseekConsoleCache {
                start,
                expires_at: now + 60.0 * 60_000.0,
                tool_spends: spends.clone(),
            },
        );
    }
    spends
}

fn deepseek_reports_key(row: &Value, key: &str) -> bool {
    row.get("accountKey").and_then(Value::as_str) == Some(key)
        || row
            .get("accountKeyAliases")
            .and_then(Value::as_array)
            .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(key)))
}

struct DeepseekScopeCheck {
    key: String,
    keyless: bool,
}

fn deepseek_scope_check(config: &Value) -> Option<DeepseekScopeCheck> {
    let scope = config.get("limitRefreshScope")?;
    if scope.get("provider") != Some(&Value::String(String::from("deepseek"))) {
        return None;
    }
    let key_value = scope.get("accountKey")?;
    if !jssemantics::truthy(key_value) {
        return None;
    }
    let key = jssemantics::string_convert(key_value);
    let keyless = config
        .get("previousLimits")
        .and_then(|previous| previous.get("providers"))
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("provider").and_then(Value::as_str) == Some("deepseek")
                    && deepseek_reports_key(row, &key)
            })
        });
    Some(DeepseekScopeCheck { key, keyless })
}

fn deepseek_answers_scope(row: &Value, check: &DeepseekScopeCheck) -> bool {
    if row.get("accountKey").is_some_and(jssemantics::truthy) {
        deepseek_reports_key(row, &check.key)
    } else {
        check.keyless
    }
}

fn deepseek_probe_row(row: Value, config: &Value) -> ProbeOutcome {
    let rows = if let Some(check) = deepseek_scope_check(config) {
        if deepseek_answers_scope(&row, &check) {
            vec![row]
        } else {
            Vec::new()
        }
    } else {
        vec![row]
    };
    ProbeOutcome::Rows(rows)
}

fn normalized_deepseek_row(input: Value) -> Value {
    let mut row = limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed deepseek row must normalize");
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("deepseek"));
            }
        }
    }
    row
}

fn deepseek_error_row(status: &str, account_key: &str, updated_at: &str) -> Value {
    normalized_deepseek_row(json!({
        "provider": "deepseek",
        "source": "api",
        "accountKey": account_key,
        "status": status,
        "updatedAt": updated_at,
        "windows": []
    }))
}

async fn fetch_deepseek(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    console_cache: Arc<std::sync::Mutex<HashMap<String, DeepseekConsoleCache>>>,
    history_lock: Arc<std::sync::Mutex<()>>,
    config: DeepseekProbeConfig,
) -> ProbeOutcome {
    let now = wall_now_ms().floor();
    let updated_at = crate::runtime::iso_from_ms(now as i64);
    let key = deepseek_token(&env, &request.config);
    if key.is_empty() {
        return deepseek_probe_row(
            normalized_deepseek_row(json!({
                "provider": "deepseek",
                "source": "api",
                "status": "notConfigured",
                "updatedAt": updated_at,
                "windows": []
            })),
            &request.config,
        );
    }
    let account_key = hash_key(&["deepseek", &key]);
    let Some(authorization) = js_byte_string(&format!("Bearer {key}")) else {
        return deepseek_probe_row(
            deepseek_error_row("unavailable", &account_key, &updated_at),
            &request.config,
        );
    };
    let headers = [
        ("authorization", authorization),
        ("accept", b"application/json".to_vec()),
    ];
    let body = match deepseek_get_json(
        &http,
        &config.balance_url,
        &headers,
        &context,
        config.fetch_timeout_ms,
    )
    .await
    {
        Ok(body) => body,
        Err(status) => {
            return deepseek_probe_row(
                deepseek_error_row(status, &account_key, &updated_at),
                &request.config,
            );
        }
    };
    let row = body
        .get("balance_infos")
        .and_then(Value::as_array)
        .and_then(|rows| select_deepseek_funded_row(rows).ok());
    let Some(balance_row) = row else {
        return deepseek_probe_row(
            deepseek_error_row("unavailable", &account_key, &updated_at),
            &request.config,
        );
    };
    let spend_result = {
        let _guard = history_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        record_deepseek_consumption(
            &account_key,
            &balance_row.currency,
            balance_row.paid,
            now,
            &env,
        )
    };
    let spend = match spend_result {
        Ok(spend) => spend,
        Err(_) => {
            return deepseek_probe_row(
                deepseek_error_row("unavailable", &account_key, &updated_at),
                &request.config,
            );
        }
    };
    let web_token = normalize_deepseek_web_token(request.config.get("deepseekWebToken"));
    let timezone = deepseek_timezone(&env);
    let tool_spends = fetch_deepseek_tool_spends(
        &http,
        &config,
        &context,
        &console_cache,
        DeepseekConsoleAccount {
            token: &web_token,
            account_key: &account_key,
            currency: &balance_row.currency,
            now,
            timezone: &timezone,
        },
    )
    .await;
    let mut balance = Map::new();
    balance.insert(String::from("amount"), number_json(balance_row.amount));
    balance.insert(String::from("currency"), json!(balance_row.currency));
    balance.insert(String::from("todaySpend"), number_json(spend.today_spend));
    balance.insert(String::from("weekSpend"), number_json(spend.week_spend));
    balance.insert(String::from("monthSpend"), number_json(spend.month_spend));
    balance.insert(
        String::from("allTimeSpend"),
        number_json(spend.all_time_spend),
    );
    balance.insert(String::from("trackingSince"), json!(spend.tracking_since));
    balance.insert(
        String::from("monthSinceTracking"),
        json!(spend.month_since_tracking),
    );
    for (key, value) in tool_spends {
        balance.insert(key, number_json(value));
    }
    let row = normalized_deepseek_row(json!({
        "provider": "deepseek",
        "accountKey": account_key,
        "accountLabel": "Pay-as-you-go",
        "source": "api",
        "status": "ok",
        "updatedAt": updated_at,
        "windows": [{
            "kind": "billing",
            "metric": "credits",
            "label": "Balance",
            "remaining": number_json(balance_row.amount),
            "currency": balance_row.currency
        }],
        "balance": Value::Object(balance)
    }));
    deepseek_probe_row(row, &request.config)
}

// ----- Ollama -----

#[derive(Clone)]
struct OllamaValidationEntry {
    key: String,
    expires_at: f64,
    row: Value,
}

#[derive(Clone)]
struct OllamaAccountIdentity {
    account_key: String,
    email: String,
    label: String,
    expires_at: f64,
}

#[derive(Default)]
struct OllamaCaches {
    validation: Option<OllamaValidationEntry>,
    accounts: HashMap<String, OllamaAccountIdentity>,
    account_order: Vec<String>,
    failures: HashMap<String, f64>,
    failure_order: Vec<String>,
}

type OllamaCacheState = Arc<std::sync::Mutex<OllamaCaches>>;

struct OllamaProbeConfig {
    settings_url: String,
    balance_url: String,
    me_url: String,
    timeout_ms: u64,
}

pub fn ollama_registry(
    env: HashMap<String, String>,
    settings_url: String,
    balance_url: String,
    me_url: String,
) -> LimitsFetcherRegistry {
    ollama_registry_with_timeout(
        env,
        settings_url,
        balance_url,
        me_url,
        OLLAMA_FETCH_TIMEOUT_MS,
    )
}

pub fn ollama_registry_with_timeout(
    env: HashMap<String, String>,
    settings_url: String,
    balance_url: String,
    me_url: String,
    timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    // Both lanes pass redirect: 'manual' to the headless global fetch. Redirect
    // handling for the settings page is the provider loop below, never reqwest's.
    let http = ProbeHttp::direct_no_redirect();
    let caches: OllamaCacheState = Arc::new(std::sync::Mutex::new(OllamaCaches::default()));
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let caches = caches.clone();
        let config = OllamaProbeConfig {
            settings_url: settings_url.clone(),
            balance_url: balance_url.clone(),
            me_url: me_url.clone(),
            timeout_ms,
        };
        Box::pin(async move { fetch_ollama(request, context, env, http, caches, config).await })
    });
    registry_from_fetchers(vec![("ollama", fetcher)])
}

fn ollama_control(char: char) -> bool {
    (char as u32) <= 0x1f || char as u32 == 0x7f
}

fn ollama_cookie_pairs(value: &str) -> Vec<(String, String)> {
    let mut header = clean_secret(Some(value)).unwrap_or_default();
    if let Some(mut index) = kimi_starts_with_word(&header, "cookie") {
        index = consume_kimi_regex_whitespace(&header, index);
        if header[index..].starts_with(':') {
            header = trim_js(&header[index + 1..]).to_string();
        }
    }
    if header.is_empty() {
        return Vec::new();
    }
    header
        .split(';')
        .filter_map(|part| {
            let separator = part.find('=')?;
            if separator == 0 {
                return None;
            }
            let name = trim_js(&part[..separator]).to_string();
            let value = trim_js(&part[separator + 1..]).to_string();
            let valid_name = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+.^_`|~-".contains(c));
            (valid_name && !value.is_empty() && !value.chars().any(ollama_control))
                .then_some((name, value))
        })
        .collect()
}

fn ollama_session_cookie_name(name: &str) -> bool {
    matches!(
        name,
        "session"
            | "__Secure-session"
            | "ollama_session"
            | "__Host-ollama_session"
            | "wos-session"
            | "__Secure-next-auth.session-token"
            | "next-auth.session-token"
    ) || name.starts_with("__Secure-next-auth.session-token.")
        || name.starts_with("next-auth.session-token.")
}

fn normalize_ollama_cookie_header_value(value: Option<&Value>) -> String {
    let Some(raw) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let pairs = ollama_cookie_pairs(raw);
    if !pairs
        .iter()
        .any(|(name, _)| ollama_session_cookie_name(name))
    {
        return String::new();
    }
    pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn ollama_session_cookie(env: &HashMap<String, String>, config: &Value) -> String {
    let explicit = normalize_ollama_cookie_header_value(config.get("ollamaCookie"));
    if !explicit.is_empty() {
        return explicit;
    }
    for name in ["OLLAMA_COOKIE", "TOKEN_MONITOR_OLLAMA_COOKIE"] {
        let value = normalize_ollama_cookie_header_value(
            env.get(name).map(|v| Value::String(v.clone())).as_ref(),
        );
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

fn ollama_api_key(env: &HashMap<String, String>, config: &Value) -> String {
    let explicit = config
        .get("ollamaApiKey")
        .and_then(Value::as_str)
        .and_then(|v| clean_secret(Some(v)))
        .unwrap_or_default();
    if !explicit.is_empty() {
        return explicit;
    }
    for name in ["TOKEN_MONITOR_OLLAMA_API_KEY", "OLLAMA_API_KEY"] {
        if let Some(value) = clean_secret(env.get(name).map(String::as_str)) {
            return value;
        }
    }
    String::new()
}

fn ollama_to_iso(value: &str) -> Option<String> {
    let raw = trim_js(value);
    if raw.is_empty() {
        return None;
    }
    // These are website datetime strings, normally already ISO. Rust's strict
    // parser covers the production shape; non-ISO lenient Date input is absent.
    if let Ok(ms) = raw.parse::<f64>() {
        return Some(crate::runtime::iso_from_ms((ms * 1000.0) as i64));
    }
    if raw.len() >= 10 {
        let zoned = if raw.ends_with('Z') || raw.contains('+') || raw.matches('-').count() > 2 {
            jiff::Timestamp::from_str(raw)
                .ok()
                .map(|t| t.as_millisecond())
        } else {
            jiff::civil::DateTime::from_str(raw)
                .ok()
                .and_then(|dt| dt.to_zoned(jiff::tz::TimeZone::system()).ok())
                .map(|z| z.timestamp().as_millisecond())
        };
        if let Some(ms) = zoned {
            return Some(crate::runtime::iso_from_ms(ms));
        }
    }
    None
}

fn capture_after_pattern(text: &str, prefix: &str, terminator: char) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let start = lower.find(&prefix.to_ascii_lowercase())? + prefix.len();
    let tail = &text[start..];
    let end = tail.find(terminator).unwrap_or(tail.len());
    Some(tail[..end].to_string())
}

fn dollar_amount(text: &str) -> Option<f64> {
    let n = text.replace(',', "").parse::<f64>().ok()?;
    n.is_finite().then_some(n)
}

fn scan_dollar_pair(block: &str) -> Option<(f64, f64)> {
    // Shape extracted from the JS regex: `>$x of $y used<`, allowing whitespace.
    for (index, _) in block.match_indices('$') {
        let tail = &block[index + 1..];
        let end_a = tail
            .find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.'))
            .unwrap_or(tail.len());
        if end_a == 0 {
            continue;
        }
        let used = dollar_amount(&tail[..end_a]);
        let rest = trim_js(&tail[end_a..]);
        if !rest.to_ascii_lowercase().starts_with("of") {
            continue;
        }
        let rest = trim_js(&rest[2..]);
        let Some(rest) = rest.strip_prefix('$') else {
            continue;
        };
        let end_b = rest
            .find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.'))
            .unwrap_or(rest.len());
        if end_b == 0 {
            continue;
        }
        let limit = dollar_amount(&rest[..end_b]);
        let after = trim_js(&rest[end_b..]);
        if after.to_ascii_lowercase().starts_with("used")
            && let (Some(used), Some(limit)) = (used, limit)
            && limit > 0.0
        {
            return Some((used, limit));
        }
    }
    None
}

fn strip_html_noise(html: &str) -> String {
    let mut text = String::from(html);
    while let Some(start) = text.find("<!--") {
        let Some(end) = text[start + 4..].find("-->") else {
            break;
        };
        text.replace_range(start..start + 4 + end + 3, " ");
    }
    for tag in ["script", "style"] {
        loop {
            let lower = text.to_ascii_lowercase();
            let open = format!("<{tag}");
            let Some(start) = lower.find(&open) else {
                break;
            };
            let close = format!("</{tag}");
            let Some(close_at) = lower[start..].find(&close).map(|i| start + i) else {
                break;
            };
            let Some(gt) = lower[close_at..].find('>').map(|i| close_at + i + 1) else {
                break;
            };
            text.replace_range(start..gt, " ");
        }
    }
    text.replace("&nbsp;", " ").replace("&#160;", " ")
}

fn number_before_percent(text: &str, width_only: bool) -> Option<f64> {
    let lower = text.to_ascii_lowercase();
    if width_only && !lower.contains("width") {
        return None;
    }
    let mut best = None;
    for (idx, _) in text.match_indices('%') {
        let before = &text[..idx];
        let mut pos = before.len();
        while pos > 0
            && before[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace())
        {
            pos -= 1;
        }
        let mut start = pos;
        while start > 0
            && before[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_digit() || c == '.')
        {
            start -= 1;
        }
        if start == pos {
            continue;
        }
        if width_only {
            let prefix = before[..start].to_ascii_lowercase();
            if !prefix.trim_end().ends_with("width:") && !prefix.trim_end().ends_with("width") {
                continue;
            }
        } else {
            let after = lower[idx + 1..].trim_start().to_string();
            if !after.starts_with("used") {
                continue;
            }
        }
        if let Ok(n) = before[start..pos].parse::<f64>() {
            best = Some(n);
            break;
        }
    }
    best
}

fn html_data_time(block: &str) -> Option<String> {
    let lower = block.to_ascii_lowercase();
    let at = lower.find("data-time")?;
    let tail = &block[at..];
    let quote_at = tail.find(['"', '\''])? + 1;
    let quote = tail.as_bytes()[quote_at - 1] as char;
    let rest = &tail[quote_at..];
    let end = rest.find(quote)?;
    ollama_to_iso(&rest[..end])
}

fn parse_monthly_dollars(block: &str) -> Option<(f64, f64, f64)> {
    let (used, limit) = scan_dollar_pair(block)?;
    let remaining = (limit - used).max(0.0);
    Some((used, limit, remaining))
}

fn credit_wallet_windows(text: &str) -> Vec<Value> {
    let lower = text.to_ascii_lowercase();
    let Some(heading) = lower.find("usage credits") else {
        return Vec::new();
    };
    let tail = &text[heading..];
    let end = tail
        .to_ascii_lowercase()
        .find("</section")
        .unwrap_or(tail.len().min(4000));
    let wallet = &tail[..end.min(4000)];
    let refill = capture_after_pattern(wallet, "refills", '<')
        .map(|s| trim_js(&s).to_string())
        .unwrap_or_default();
    let mut windows = Vec::new();
    if let Some(pos) = wallet.find('$') {
        let tail = &wallet[pos + 1..];
        let end = tail
            .find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.'))
            .unwrap_or(tail.len());
        if end > 0
            && let Some(amount) = dollar_amount(&tail[..end])
        {
            windows.push(json!({"kind":"billing","metric":"credits","label":"Credit balance","remaining":number_json(amount),"currency":"USD","showMeter":false,"resetDescription":refill.clone()}));
        }
    }
    let lower_wallet = wallet.to_ascii_lowercase();
    if let Some(label_at) = lower_wallet.find("monthly credits used")
        && let Some(pos) = wallet[label_at..].find('$')
    {
        let tail = &wallet[label_at + pos + 1..];
        let end = tail
            .find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.'))
            .unwrap_or(tail.len());
        if end > 0
            && let Some(amount) = dollar_amount(&tail[..end])
        {
            windows.push(json!({"kind":"billing","metric":"spend","label":"Monthly credits used","used":number_json(amount),"currency":"USD","showMeter":false}));
        }
    }
    windows
}

fn ollama_kind_rank(kind: &str) -> usize {
    match kind {
        "session" => 0,
        "weekly" => 1,
        _ => 2,
    }
}

fn parse_ollama_usage_html(html: &str) -> (Vec<Value>, String, String) {
    let text = strip_html_noise(html);
    let lower = text.to_ascii_lowercase();
    let mut labels = Vec::<(usize, String)>::new();
    for needle in [
        "session usage",
        "hourly usage",
        "weekly usage",
        "monthly usage",
        "free usage",
    ] {
        let mut start = 0;
        while let Some(relative) = lower[start..].find(needle) {
            let index = start + relative;
            let monthly = needle == "monthly usage" || needle == "free usage";
            let complete_element = !monthly || {
                let before = text[..index].chars().rev().find(|c| !c.is_whitespace());
                let after = text[index + needle.len()..]
                    .chars()
                    .find(|c| !c.is_whitespace());
                before == Some('>') && after == Some('<')
            };
            if complete_element {
                labels.push((index, String::from(needle)));
            }
            start = index + needle.len();
        }
    }
    labels.sort_by_key(|(index, _)| *index);
    let mut windows = Vec::new();
    let mut seen = HashSet::new();
    for (position, (index, label)) in labels.iter().enumerate() {
        let kind = if label.starts_with("weekly") {
            "weekly"
        } else if label.starts_with("monthly") || label.starts_with("free") {
            "billing"
        } else {
            "session"
        };
        if !seen.insert(kind) {
            continue;
        }
        let next = labels[position + 1..]
            .iter()
            .find(|(_, other)| other != label)
            .map(|(i, _)| *i)
            .unwrap_or(text.len().min(index + 4000));
        let raw_end = next.min(index + 4000);
        let mut block = &text[*index..raw_end];
        if let Some(cut) = block.to_ascii_lowercase().find("usage credits")
            && cut > 0
        {
            block = &block[..cut];
        }
        let dollars = if kind == "billing" {
            parse_monthly_dollars(block)
        } else {
            None
        };
        let percent_text =
            number_before_percent(block, false).or_else(|| number_before_percent(block, true));
        let used_percent = if let Some((used, limit, _)) = dollars {
            Some((used / limit * 100.0).clamp(0.0, 100.0))
        } else {
            percent_text.map(|v| v.clamp(0.0, 100.0))
        };
        let Some(used_percent) = used_percent else {
            continue;
        };
        let resets_at = html_data_time(block);
        let mut window = Map::new();
        window.insert("kind".into(), json!(kind));
        if let Some((used, limit, remaining)) = dollars {
            window.insert("metric".into(), json!("credits"));
            window.insert("label".into(), json!("Included credits"));
            window.insert("used".into(), number_json(used));
            window.insert("limit".into(), number_json(limit));
            window.insert("remaining".into(), number_json(remaining));
            window.insert("currency".into(), json!("USD"));
        } else if kind == "billing" {
            window.insert("label".into(), json!("Monthly"));
        }
        window.insert("usedPercent".into(), number_json(used_percent));
        window.insert(
            "resetsAt".into(),
            resets_at.map_or(Value::Null, Value::String),
        );
        if kind != "billing" {
            let minutes = if kind == "weekly" {
                10080.0
            } else if label.starts_with("hourly") {
                60.0
            } else {
                300.0
            };
            window.insert("windowMinutes".into(), number_json(minutes));
        }
        window.insert("showMeter".into(), json!(true));
        windows.push(Value::Object(window));
    }
    windows.sort_by_key(|window| {
        ollama_kind_rank(
            window
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("billing"),
        )
    });
    windows.extend(credit_wallet_windows(&text));
    let plan = capture_after_pattern(&text, "included usage</span>", '<')
        .or_else(|| capture_after_pattern(&text, "cloud usage</span>", '<'))
        .or_else(|| capture_after_pattern(&text, "usage credits", '<'))
        .map(|v| {
            trim_js(v.trim_start_matches(|c| c != '>'))
                .trim_start_matches('>')
                .trim()
                .to_string()
        })
        .unwrap_or_default();
    let email = capture_after_pattern(&text, "id=\"header-email\"", '<')
        .or_else(|| capture_after_pattern(&text, "id='header-email'", '<'))
        .map(|v| {
            trim_js(v.trim_start_matches(|c| c != '>'))
                .trim_start_matches('>')
                .trim()
                .to_lowercase()
        })
        .filter(|v| v.contains('@'))
        .unwrap_or_default();
    (windows, plan, email)
}

fn looks_signed_out_ollama(html: &str) -> bool {
    let lower = html.to_lowercase();
    let auth = lower.contains("/api/auth/signin")
        || lower.contains("/auth/signin")
        || lower.contains("href=\"/signin\"")
        || lower.contains("href='/signin'")
        || lower.contains("action=\"/signin\"")
        || lower.contains("action='/signin'")
        || lower.contains("href=\"/login\"")
        || lower.contains("href='/login'")
        || lower.contains("action=\"/login\"")
        || lower.contains("action='/login'");
    let email = lower.contains("type=\"email\"")
        || lower.contains("type='email'")
        || lower.contains("name=\"email\"")
        || lower.contains("name='email'");
    let password = lower.contains("type=\"password\"")
        || lower.contains("type='password'")
        || lower.contains("name=\"password\"")
        || lower.contains("name='password'");
    lower.contains("<form") && (auth || lower.contains("sign in to ollama") || (email && password))
}

fn ollama_auth_url(url: &reqwest::Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let path = url.path().to_ascii_lowercase();
    ((host == "ollama.com" || host == "www.ollama.com") && path == "/signin")
        || host == "signin.ollama.com"
        || (host.ends_with(".workos.com") && path.starts_with("/user_management/authorize"))
}

fn ollama_cookie_url_allowed(url: &reqwest::Url, fixture_origin: Option<&reqwest::Url>) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let production = url.scheme() == "https" && (host == "ollama.com" || host == "www.ollama.com");
    if production {
        return true;
    }
    fixture_origin.is_some_and(|base| {
        base.scheme() == url.scheme()
            && base.host_str() == url.host_str()
            && base.port_or_known_default() == url.port_or_known_default()
    })
}

async fn ollama_read_json_response(
    response: reqwest::Response,
    context: &ProbeContext,
) -> Result<Value, &'static str> {
    let status = response.status().as_u16();
    if !response.status().is_success() {
        return Err(match status {
            401 | 403 => "unauthorized",
            429 => "sourceRateLimited",
            _ => "unavailable",
        });
    }
    ProbeHttp::read_json(response, context)
        .await
        .map_err(|_| "unavailable")
}

async fn ollama_request_json(
    http: &ProbeHttp,
    method: &str,
    url: &str,
    token: &str,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, &'static str> {
    let task = async {
        let Some(authorization) = js_byte_string(&format!("Bearer {token}")) else {
            return Err("unavailable");
        };
        let headers = if method == "POST" {
            vec![
                ("authorization", authorization),
                ("accept", b"application/json".to_vec()),
                ("content-type", b"application/json".to_vec()),
            ]
        } else {
            vec![
                ("authorization", authorization),
                ("accept", b"application/json".to_vec()),
            ]
        };
        let response = if method == "POST" {
            http.send_post_json_byte_headers(url, &headers, String::from("{}"), context)
                .await
                .map_err(|_| "unavailable")?
        } else {
            http.send_get_byte_headers(url, &headers, context)
                .await
                .map_err(|_| "unavailable")?
        };
        ollama_read_json_response(response, context).await
    };
    tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| "unavailable")?
}

fn finite_ollama_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) if regexless_decimal(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn regexless_decimal(s: &str) -> bool {
    let t = s.trim();
    let rest = t.strip_prefix('-').unwrap_or(t);
    !rest.is_empty()
        && rest.chars().filter(|c| *c == '.').count() <= 1
        && rest.chars().all(|c| c.is_ascii_digit() || c == '.')
        && rest.chars().any(|c| c.is_ascii_digit())
}

fn usage_percent_from_remaining(value: Option<&Value>) -> Option<f64> {
    finite_ollama_number(value).map(|n| ((100.0 - n).clamp(0.0, 100.0) * 1000.0).round() / 1000.0)
}

fn parse_ollama_balance(body: &Value) -> Option<Vec<Value>> {
    let included = body.get("included").filter(|v| v.is_object());
    let mut windows = Vec::new();
    if let Some(included) = included {
        let session = included.get("session").filter(|v| v.is_object());
        let weekly = included.get("weekly").filter(|v| v.is_object());
        if session.is_some() || weekly.is_some() {
            for (obj, kind, minutes) in [(session, "session", 300.0), (weekly, "weekly", 10080.0)] {
                if let Some(obj) = obj
                    && let Some(percent) =
                        usage_percent_from_remaining(obj.get("remaining_percent"))
                {
                    windows.push(json!({"kind":kind,"usedPercent":number_json(percent),"resetsAt":obj.get("resets_at").and_then(Value::as_str).and_then(ollama_to_iso),"windowMinutes":number_json(minutes),"showMeter":true}));
                }
            }
        } else {
            let allowance = finite_ollama_number(included.get("allowance_usd"));
            let balance = finite_ollama_number(included.get("balance_usd"));
            if let (Some(allowance), Some(balance)) = (allowance, balance)
                && allowance > 0.0
            {
                let remaining = balance.max(0.0);
                let used = (allowance - remaining).clamp(0.0, allowance);
                let reset = included
                    .get("period")
                    .and_then(|p| p.get("until"))
                    .and_then(Value::as_str)
                    .and_then(ollama_to_iso);
                windows.push(json!({"kind":"billing","metric":"credits","label":"Included credits","used":number_json(used),"limit":number_json(allowance),"remaining":number_json(remaining),"currency":"USD","resetsAt":reset,"showMeter":true}));
            }
        }
    }
    if windows.is_empty() {
        return None;
    }
    if let Some(balance) =
        finite_ollama_number(body.get("purchased").and_then(|p| p.get("balance_usd")))
    {
        windows.push(json!({"kind":"billing","metric":"credits","label":"Credit balance","remaining":number_json(balance),"currency":"USD","showMeter":false}));
    }
    if let (Some(allowance), Some(included_balance)) = (
        finite_ollama_number(body.get("included").and_then(|i| i.get("allowance_usd"))),
        finite_ollama_number(body.get("included").and_then(|i| i.get("balance_usd"))),
    ) {
        let spent = (allowance - included_balance).max(0.0);
        windows.push(json!({"kind":"billing","metric":"spend","label":"Monthly credits used","used":number_json(spent),"currency":"USD","showMeter":false}));
    }
    Some(windows)
}

fn normalized_ollama_row(input: Value) -> Value {
    let mut row = limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed ollama row must normalize");
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert("productId".into(), json!("ollama"));
            }
        }
    }
    row
}

fn ollama_row(source: &str, status: &str, updated_at: &str) -> Value {
    normalized_ollama_row(
        json!({"provider":"ollama","source":source,"status":status,"updatedAt":updated_at,"windows":[]}),
    )
}

fn ollama_fallback_account_key(key: &str) -> String {
    hash_key(&["ollama", &format!("api-key:{key}")])
}
fn ollama_cookie_account_key(cookie: &str) -> String {
    let identity = ollama_cookie_pairs(cookie)
        .into_iter()
        .filter(|(name, _)| ollama_session_cookie_name(name))
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join(";");
    hash_key(&["ollama", &identity])
}

fn ollama_cache_get_account(
    caches: &OllamaCacheState,
    key_hash: &str,
) -> Option<OllamaAccountIdentity> {
    let mut state = caches.lock().ok()?;
    let now = wall_now_ms();
    if state
        .accounts
        .get(key_hash)
        .is_some_and(|v| v.expires_at <= now)
    {
        state.accounts.remove(key_hash);
        state.account_order.retain(|k| k != key_hash);
    }
    let value = state.accounts.get(key_hash).cloned();
    if value.is_some() {
        state.account_order.retain(|k| k != key_hash);
        state.account_order.push(key_hash.to_string());
    }
    value
}

async fn resolve_ollama_api_identity(
    http: &ProbeHttp,
    config: &OllamaProbeConfig,
    key: &str,
    context: &ProbeContext,
    caches: &OllamaCacheState,
) -> Option<OllamaAccountIdentity> {
    let key_hash = hash_key(&["ollama-api-key", key]);
    if let Some(cached) = ollama_cache_get_account(caches, &key_hash) {
        return Some(cached);
    }
    let now = wall_now_ms();
    if caches
        .lock()
        .ok()
        .and_then(|s| s.failures.get(&key_hash).copied())
        .is_some_and(|until| until > now)
    {
        return None;
    }
    let body = ollama_request_json(
        http,
        "POST",
        &config.me_url,
        key,
        context,
        config.timeout_ms,
    )
    .await
    .ok();
    let email = body
        .as_ref()
        .and_then(|b| b.get("Email").or_else(|| b.get("email")))
        .and_then(Value::as_str)
        .map(trim_js)
        .unwrap_or("")
        .to_lowercase();
    let mut state = caches.lock().ok()?;
    if email.is_empty() || !email.contains('@') {
        state
            .failures
            .insert(key_hash.clone(), now + OLLAMA_ACCOUNT_FAILURE_TTL_MS);
        state.failure_order.retain(|k| k != &key_hash);
        state.failure_order.push(key_hash.clone());
        while state.failures.len() > 4 {
            let oldest = state.failure_order.first().cloned().unwrap_or_default();
            state.failure_order.remove(0);
            state.failures.remove(&oldest);
        }
        return None;
    }
    let label = body
        .as_ref()
        .and_then(|b| b.get("Plan").or_else(|| b.get("plan")))
        .and_then(Value::as_str)
        .map(|v| trim_js(v).to_string())
        .unwrap_or_default();
    let identity = OllamaAccountIdentity {
        account_key: hash_key(&["ollama", &email]),
        email,
        label,
        expires_at: now + OLLAMA_ACCOUNT_CACHE_MS,
    };
    state.accounts.insert(key_hash.clone(), identity.clone());
    state.failures.remove(&key_hash);
    state.failure_order.retain(|k| k != &key_hash);
    state.account_order.retain(|k| k != &key_hash);
    state.account_order.push(key_hash);
    while state.accounts.len() > 4 {
        let oldest = state.account_order.first().cloned().unwrap_or_default();
        state.account_order.remove(0);
        state.accounts.remove(&oldest);
    }
    Some(identity)
}

async fn fetch_ollama_settings(
    http: &ProbeHttp,
    config: &OllamaProbeConfig,
    cookie: &str,
    context: &ProbeContext,
) -> Result<String, &'static str> {
    let fixture_base = reqwest::Url::parse(&config.settings_url).ok();
    let mut url = fixture_base.clone().ok_or("unavailable")?;
    let task = async {
        for _ in 0..=4 {
            let mut headers = vec![
                (
                    "accept",
                    b"text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_vec(),
                ),
                ("accept-language", b"en-US,en;q=0.9".to_vec()),
                ("user-agent", BROWSER_USER_AGENT.as_bytes().to_vec()),
            ];
            if ollama_cookie_url_allowed(&url, fixture_base.as_ref()) {
                headers.insert(0, ("cookie", js_byte_string(cookie).ok_or("unavailable")?));
            }
            let response = http
                .send_get_byte_headers(url.as_str(), &headers, context)
                .await
                .map_err(|_| "unavailable")?;
            let status = response.status().as_u16();
            if !(300..400).contains(&status) {
                if status == 401 || status == 403 {
                    return Err("unauthorized");
                }
                if status == 429 {
                    return Err("sourceRateLimited");
                }
                if !response.status().is_success() {
                    return Err("unavailable");
                }
                return ProbeHttp::read_text(response, context)
                    .await
                    .map_err(|_| "unavailable");
            }
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("unavailable")?;
            let next = url.join(location).map_err(|_| "unavailable")?;
            if ollama_auth_url(&next) {
                return Err("unauthorized");
            }
            if !ollama_cookie_url_allowed(&next, fixture_base.as_ref()) {
                return Err("unavailable");
            }
            url = next;
        }
        Err("unavailable")
    };
    tokio::time::timeout(std::time::Duration::from_millis(config.timeout_ms), task)
        .await
        .map_err(|_| "unavailable")?
}

fn ollama_reports_key(row: &Value, key: &str) -> bool {
    row.get("accountKey").and_then(Value::as_str) == Some(key)
        || row
            .get("accountKeyAliases")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(key)))
}

fn ollama_scope_filter(rows: Vec<Value>, config: &Value) -> Vec<Value> {
    let Some(scope) = config.get("limitRefreshScope") else {
        return rows;
    };
    if scope.get("provider").and_then(Value::as_str) != Some("ollama") {
        return rows;
    }
    let Some(key_value) = scope.get("accountKey").filter(|v| jssemantics::truthy(v)) else {
        return rows;
    };
    let key = jssemantics::string_convert(key_value);
    let keyless = config
        .get("previousLimits")
        .and_then(|p| p.get("providers"))
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("provider").and_then(Value::as_str) == Some("ollama")
                    && ollama_reports_key(row, &key)
            })
        });
    rows.into_iter()
        .filter(|row| {
            row.get("removed") != Some(&Value::Bool(true))
                && if row.get("accountKey").is_some_and(jssemantics::truthy) {
                    ollama_reports_key(row, &key)
                } else {
                    keyless
                }
        })
        .collect()
}

async fn fetch_ollama(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    caches: OllamaCacheState,
    config: OllamaProbeConfig,
) -> ProbeOutcome {
    let now = wall_now_ms().floor();
    let updated_at = crate::runtime::iso_from_ms(now as i64);
    let api_key = ollama_api_key(&env, &request.config);
    let mut rows = Vec::new();
    if !api_key.is_empty() {
        let fallback = ollama_fallback_account_key(&api_key);
        let body = match ollama_request_json(
            &http,
            "GET",
            &config.balance_url,
            &api_key,
            &context,
            config.timeout_ms,
        )
        .await
        {
            Ok(body) => body,
            Err(status) => {
                return ProbeOutcome::Rows(ollama_scope_filter(
                    vec![ollama_row("api", status, &updated_at)],
                    &request.config,
                ));
            }
        };
        let Some(windows) = parse_ollama_balance(&body) else {
            return ProbeOutcome::Rows(ollama_scope_filter(
                vec![ollama_row("api", "unavailable", &updated_at)],
                &request.config,
            ));
        };
        let identity =
            resolve_ollama_api_identity(&http, &config, &api_key, &context, &caches).await;
        let account_key = identity
            .as_ref()
            .map(|i| i.account_key.clone())
            .unwrap_or_else(|| fallback.clone());
        let mut input = Map::new();
        input.insert("provider".into(), json!("ollama"));
        input.insert("accountKey".into(), json!(account_key.clone()));
        if let Some(identity) = &identity {
            input.insert("accountKeyAliases".into(), json!([fallback.clone()]));
            if !identity.email.is_empty() {
                input.insert("accountEmail".into(), json!(identity.email));
            }
            if !identity.label.is_empty() {
                input.insert("accountLabel".into(), json!(identity.label));
            }
        }
        input.insert("source".into(), json!("api"));
        input.insert("status".into(), json!("ok"));
        input.insert("updatedAt".into(), json!(updated_at));
        input.insert("windows".into(), Value::Array(windows));
        rows.push(normalized_ollama_row(Value::Object(input)));
        if let Some(previous) = request
            .config
            .get("previousLimits")
            .and_then(|p| p.get("providers"))
            .and_then(Value::as_array)
        {
            for old in previous.iter().filter(|row| {
                row.get("provider").and_then(Value::as_str) == Some("ollama")
                    && row
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .is_some_and(|k| !k.is_empty() && k != account_key)
            }) {
                if let Some(key) = old.get("accountKey").and_then(Value::as_str) {
                    rows.push(json!({"provider":"ollama","accountKey":key,"removed":true}));
                }
            }
        }
    } else {
        let cookie = ollama_session_cookie(&env, &request.config);
        if cookie.is_empty() {
            rows.push(ollama_row("web", "notConfigured", &updated_at));
        } else {
            let validation_key = hash_key(&["ollama-validation", &cookie]);
            let cached = caches.lock().ok().and_then(|mut state| {
                let cached = state.validation.clone()?;
                if cached.expires_at < now {
                    state.validation = None;
                    return None;
                }
                if cached.key != validation_key {
                    return None;
                }
                state.validation = None;
                Some(cached.row)
            });
            if let Some(cached) = cached {
                rows.push(cached);
            } else {
                match fetch_ollama_settings(&http, &config, &cookie, &context).await {
                    Ok(html) => {
                        let (windows, plan, email) = parse_ollama_usage_html(&html);
                        if windows.is_empty() {
                            rows.push(ollama_row(
                                "web",
                                if looks_signed_out_ollama(&html) {
                                    "unauthorized"
                                } else {
                                    "unavailable"
                                },
                                &updated_at,
                            ));
                        } else {
                            let fallback_key = ollama_cookie_account_key(&cookie);
                            let mut input = Map::new();
                            input.insert("provider".into(), json!("ollama"));
                            input.insert(
                                "accountKey".into(),
                                json!(if email.is_empty() {
                                    fallback_key.clone()
                                } else {
                                    hash_key(&["ollama", &email])
                                }),
                            );
                            if !email.is_empty() {
                                input.insert("accountKeyAliases".into(), json!([fallback_key]));
                            }
                            input.insert("accountEmail".into(), json!(email));
                            input.insert("accountLabel".into(), json!(plan));
                            input.insert("source".into(), json!("web"));
                            input.insert("status".into(), json!("ok"));
                            input.insert("updatedAt".into(), json!(updated_at));
                            input.insert("windows".into(), Value::Array(windows));
                            rows.push(normalized_ollama_row(Value::Object(input)));
                        }
                    }
                    Err(status) => rows.push(ollama_row("web", status, &updated_at)),
                }
            }
        }
    }
    ProbeOutcome::Rows(ollama_scope_filter(rows, &request.config))
}

// --- Muse -----------------------------------------------------------------

#[derive(Clone)]
struct MuseProbeConfig {
    origin: String,
    web_timeout_ms: u64,
    cli_timeout_ms: u64,
}

type MuseActionCache = Arc<std::sync::Mutex<Option<String>>>;

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant origin above; this is not a user-facing override.
pub fn muse_registry(env: HashMap<String, String>, origin: String) -> LimitsFetcherRegistry {
    muse_registry_with_timeouts(env, origin, MUSE_WEB_FETCH_TIMEOUT_MS, MUSE_CLI_TIMEOUT_MS)
}

pub fn muse_registry_with_timeouts(
    env: HashMap<String, String>,
    origin: String,
    web_timeout_ms: u64,
    cli_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let action_cache: MuseActionCache = Arc::new(std::sync::Mutex::new(None));
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let action_cache = action_cache.clone();
        let config = MuseProbeConfig {
            origin: origin.clone(),
            web_timeout_ms,
            cli_timeout_ms,
        };
        Box::pin(async move { fetch_muse(request, context, env, http, action_cache, config).await })
    });
    registry_from_fetchers(vec![("muse", fetcher)])
}

fn normalize_muse_web_cookie_header(value: &Value) -> String {
    let Some(text) = value.as_str() else {
        return String::new();
    };
    if text.chars().any(|ch| ch <= '\u{1f}' || ch == '\u{7f}') {
        return String::new();
    }
    let raw = trim_js(strip_cookie_prefix(trim_js(text)));
    if raw.is_empty() {
        return String::new();
    }
    let mut pairs = Vec::new();
    for part in raw.split(';') {
        let part = trim_js(part);
        let Some((name, cookie_value)) = part.split_once('=') else {
            return String::new();
        };
        if name.is_empty()
            || !name.bytes().all(|b| {
                matches!(b,
                b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'.' | b'^'
                | b'_' | b'`' | b'|' | b'~' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'-')
            })
            || !cookie_value.bytes().all(|b| {
                matches!(b,
                0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e)
            })
        {
            return String::new();
        }
        pairs.push(format!("{name}={cookie_value}"));
    }
    if pairs.is_empty() {
        String::new()
    } else {
        pairs.join("; ")
    }
}

fn muse_web_cookie(env: &HashMap<String, String>, config: &Value) -> String {
    let selected = config
        .get("museWebCookie")
        .filter(|value| jssemantics::truthy(value))
        .cloned()
        .or_else(|| {
            env.get("TOKEN_MONITOR_MUSE_WEB_COOKIE")
                .filter(|v| !v.is_empty())
                .map(|v| Value::String(v.clone()))
        })
        .or_else(|| {
            env.get("MUSE_WEB_COOKIE")
                .filter(|v| !v.is_empty())
                .map(|v| Value::String(v.clone()))
        });
    selected
        .as_ref()
        .map_or_else(String::new, normalize_muse_web_cookie_header)
}

fn normalized_muse_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed muse row must normalize")
}

fn muse_base_row(source: &str, status: &str, updated_at: &str) -> Value {
    normalized_muse_row(
        json!({"provider":"muse","source":source,"status":status,"updatedAt":updated_at,"windows":[]}),
    )
}

fn muse_cli_path_join(dir: &str, name: &str, windows: bool) -> String {
    if windows {
        if dir.ends_with('\\') || dir.ends_with('/') {
            format!("{dir}{name}")
        } else {
            format!("{dir}\\{name}")
        }
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn muse_cli_absolute(path: &str, windows: bool) -> bool {
    if windows {
        let b = path.as_bytes();
        (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
            || path.starts_with("\\\\")
    } else {
        path.starts_with('/')
    }
}

fn existing_muse_cli(env: &HashMap<String, String>, windows: bool) -> Option<String> {
    let name = if windows { "muse.exe" } else { "muse" };
    let delimiter = if windows { ';' } else { ':' };
    let path_value = env
        .get("PATH")
        .filter(|v| !v.is_empty())
        .or_else(|| env.get("Path"))
        .cloned()
        .unwrap_or_default();
    let mut directories: Vec<String> = path_value
        .split(delimiter)
        .filter(|part| !part.is_empty())
        .map(String::from)
        .collect();
    if let Some(home) = env
        .get("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| env.get("USERPROFILE"))
    {
        directories.push(muse_cli_path_join(
            &muse_cli_path_join(home, ".local", windows),
            "bin",
            windows,
        ));
    }
    if !windows {
        directories.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]
                .into_iter()
                .map(String::from),
        );
    }
    directories
        .into_iter()
        .map(|dir| muse_cli_path_join(&dir, name, windows))
        .find(|file| muse_cli_absolute(file, windows) && std::path::Path::new(file).exists())
}

#[derive(Debug)]
enum MuseCliFailure {
    NotConfigured,
    Unauthorized,
    Unavailable,
    Cancelled,
}

async fn run_muse_usage_cli(
    command: &str,
    env: &HashMap<String, String>,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<String, MuseCliFailure> {
    use tokio::io::AsyncReadExt;
    if context.cancel.is_cancelled() {
        return Err(MuseCliFailure::Cancelled);
    }
    let mut builder = tokio::process::Command::new(command);
    builder
        .args(["usage", "--json"])
        .current_dir(std::env::temp_dir())
        .envs(env.iter())
        .env("MUSE_NO_AUTO_UPDATE", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = match builder.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(MuseCliFailure::NotConfigured);
        }
        Err(_) => return Err(MuseCliFailure::Unavailable),
    };
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let read_stdout = tokio::spawn(async move {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match stdout.read(&mut buf).await {
                Ok(0) => return Ok::<Vec<u8>, std::io::Error>(out),
                Ok(n) => {
                    if out.len() + n > 256 * 1024 {
                        return Err(std::io::Error::other("maxBuffer"));
                    }
                    out.extend_from_slice(&buf[..n]);
                }
                Err(error) => return Err(error),
            }
        }
    });
    let read_stderr = tokio::spawn(async move {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match stderr.read(&mut buf).await {
                Ok(0) => return Ok::<Vec<u8>, std::io::Error>(out),
                Ok(n) => {
                    if out.len() + n > 256 * 1024 {
                        return Err(std::io::Error::other("maxBuffer"));
                    }
                    out.extend_from_slice(&buf[..n]);
                }
                Err(error) => return Err(error),
            }
        }
    });
    enum Exit {
        Finished(std::io::Result<std::process::ExitStatus>),
        Timeout,
        Cancelled,
    }
    let timeout = tokio::time::sleep(std::time::Duration::from_millis(timeout_ms));
    tokio::pin!(timeout);
    let exit = tokio::select! {
        result = child.wait() => Exit::Finished(result),
        _ = &mut timeout => Exit::Timeout,
        () = context.cancel.cancelled() => Exit::Cancelled,
    };
    let cancelled = matches!(exit, Exit::Cancelled) || context.cancel.is_cancelled();
    if cancelled || matches!(exit, Exit::Timeout) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    let stdout = read_stdout
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("join")));
    let stderr = read_stderr
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("join")));
    if cancelled {
        return Err(MuseCliFailure::Cancelled);
    }
    if matches!(exit, Exit::Timeout) {
        return Err(MuseCliFailure::Unavailable);
    }
    let stdout = stdout.map_err(|_| MuseCliFailure::Unavailable)?;
    let stderr = stderr.map_err(|_| MuseCliFailure::Unavailable)?;
    match exit {
        Exit::Finished(Ok(status)) if status.success() => {
            String::from_utf8(stdout).map_err(|_| MuseCliFailure::Unavailable)
        }
        _ => {
            let stderr = String::from_utf8_lossy(&stderr).to_lowercase();
            if stderr.contains("not logged in: run `muse login")
                || stderr.contains("not logged in: run 'muse login")
                || stderr.contains("not logged in: run muse login")
            {
                Err(MuseCliFailure::Unauthorized)
            } else {
                Err(MuseCliFailure::Unavailable)
            }
        }
    }
}

fn muse_cli_window(period: Option<&Value>, kind: &str) -> Result<Option<Value>, ()> {
    let Some(period) = period else {
        return Ok(None);
    };
    if period.is_null() {
        return Ok(None);
    }
    if !period.is_object() {
        return Err(());
    }
    let Some(used_percent) = period
        .get("usedPercent")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 100.0)
    else {
        return Err(());
    };
    let reset = match period.get("resetsAtMs") {
        None | Some(Value::Null) => None,
        Some(value) => Some(notion_reset_iso(
            value
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .ok_or(())?,
        )?),
    };
    let duration = match period.get("windowDurationMins") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .ok_or(())?,
        ),
    };
    let mut window = Map::new();
    window.insert("kind".into(), json!(kind));
    window.insert("productId".into(), json!("code"));
    window.insert(
        "label".into(),
        json!(if kind == "weekly" {
            "Weekly"
        } else {
            "Session"
        }),
    );
    window.insert("usedPercent".into(), number_json(used_percent));
    if let Some(reset) = reset {
        window.insert("resetsAt".into(), json!(reset));
        window.insert("boundaryKind".into(), json!("reset"));
    }
    if let Some(duration) = duration {
        window.insert("windowMinutes".into(), number_json(duration));
    }
    Ok(Some(Value::Object(window)))
}

fn parse_muse_usage(text: &str) -> Result<(Vec<Value>, String, Option<f64>), ()> {
    let data: Value = serde_json::from_str(text).map_err(|_| ())?;
    if !data.is_object()
        || data.get("schemaVersion").and_then(Value::as_f64) != Some(1.0)
        || !data
            .as_object()
            .is_some_and(|object| object.contains_key("allowance"))
    {
        return Err(());
    }
    let allowance = data.get("allowance").expect("checked");
    if allowance.is_null() {
        return Ok((Vec::new(), String::new(), None));
    }
    if !allowance.is_object() {
        return Err(());
    }
    let windows = [
        muse_cli_window(allowance.get("window"), "session")?,
        muse_cli_window(allowance.get("weekly"), "weekly")?,
    ]
    .into_iter()
    .flatten()
    .collect();
    let plan_label = allowance
        .get("tier")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let as_of = match allowance.get("asOfMs") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .ok_or(())?,
        ),
    };
    Ok((windows, plan_label, as_of))
}

async fn fetch_muse_code(
    context: &ProbeContext,
    env: Arc<HashMap<String, String>>,
    timeout_ms: u64,
) -> Value {
    let now = wall_now_ms().floor();
    let base_updated = crate::runtime::iso_from_ms(now as i64);
    let Some(command) = existing_muse_cli(&env, cfg!(windows)) else {
        return muse_base_row("cli", "notConfigured", &base_updated);
    };
    let output = match run_muse_usage_cli(&command, &env, context, timeout_ms).await {
        Ok(output) => output,
        Err(MuseCliFailure::NotConfigured) => {
            return muse_base_row("cli", "notConfigured", &base_updated);
        }
        Err(MuseCliFailure::Unauthorized) => {
            return muse_base_row("cli", "unauthorized", &base_updated);
        }
        Err(_) => return muse_base_row("cli", "unavailable", &base_updated),
    };
    let Ok((windows, plan_label, as_of)) = parse_muse_usage(&output) else {
        return muse_base_row("cli", "unavailable", &base_updated);
    };
    let updated_ms = as_of.map_or(now, |value| value.min(now));
    let count = windows.len();
    normalized_muse_row(json!({
        "provider":"muse","source":"cli","updatedAt":crate::runtime::iso_from_ms(updated_ms as i64),
        "windows":windows,"planLabel":plan_label,"status":if count > 0 { "ok" } else { "unavailable" }
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MuseWebFailure {
    Unauthorized,
    RateLimited,
    Unavailable,
    Cancelled,
}

struct MuseWebResponse {
    status: u16,
    text: String,
}

fn muse_context_copy(context: &ProbeContext) -> ProbeContext {
    ProbeContext {
        report_retry_after: context.report_retry_after.clone(),
        cancel: context.cancel.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn muse_web_request_owned(
    http: ProbeHttp,
    origin: String,
    method: &'static str,
    path: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    context: ProbeContext,
    remaining: std::time::Duration,
) -> Result<MuseWebResponse, MuseWebFailure> {
    if context.cancel.is_cancelled() {
        return Err(MuseWebFailure::Cancelled);
    }
    let task = async {
        let mut wire = vec![(String::from("user-agent"), BROWSER_USER_AGENT.to_string())];
        wire.extend(headers);
        let cookie_present = wire
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("cookie"));
        let borrowed: Vec<(&str, String)> =
            wire.iter().map(|(n, v)| (n.as_str(), v.clone())).collect();
        let response = if method == "POST" {
            http.send_post_json(
                &format!("{origin}{path}"),
                &borrowed,
                body.unwrap_or_default(),
                &context,
            )
            .await
        } else {
            http.send_get(&format!("{origin}{path}"), &borrowed, &context)
                .await
        }
        .map_err(|_| {
            if context.cancel.is_cancelled() {
                MuseWebFailure::Cancelled
            } else {
                MuseWebFailure::Unavailable
            }
        })?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let cf_mitigated = response
            .headers()
            .get("cf-mitigated")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if cookie_present
            && (status == 401 || status == 403 || location.starts_with("https://auth.muse.ai/"))
        {
            return Err(if cf_mitigated == "challenge" {
                MuseWebFailure::Unavailable
            } else {
                MuseWebFailure::Unauthorized
            });
        }
        let text = ProbeHttp::read_text(response, &context)
            .await
            .map_err(|_| {
                if context.cancel.is_cancelled() {
                    MuseWebFailure::Cancelled
                } else {
                    MuseWebFailure::Unavailable
                }
            })?;
        Ok(MuseWebResponse { status, text })
    };
    tokio::time::timeout(remaining, task)
        .await
        .map_err(|_| MuseWebFailure::Unavailable)?
}

fn muse_status_for_http(status: u16) -> MuseWebFailure {
    match status {
        401 | 403 => MuseWebFailure::Unauthorized,
        429 => MuseWebFailure::RateLimited,
        _ => MuseWebFailure::Unavailable,
    }
}

fn muse_chunk_paths(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for index in 0..bytes.len() {
        if !bytes[index..].starts_with(b"static/") {
            continue;
        }
        let mut pos = index + "static/".len();
        if bytes[pos..].starts_with(b"immutable/") {
            pos += "immutable/".len();
        }
        if !bytes[pos..].starts_with(b"chunks/") {
            continue;
        }
        pos += "chunks/".len();
        let start = pos;
        while pos < bytes.len()
            && matches!(bytes[pos], b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'~' | b'.' | b'-')
        {
            pos += 1;
        }
        if pos == start || !bytes[start..pos].ends_with(b".js") {
            continue;
        }
        let path = format!("/_next/{}", &text[index..pos]);
        if seen.insert(path.clone()) {
            out.push(path);
        }
    }
    out
}

fn muse_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn muse_settings_module_id(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index + 3 < bytes.len() {
        let pos = text[index..].find(".A(").map(|p| index + p)?;
        let mut cursor = pos + 3;
        let start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor == start || !bytes[cursor..].starts_with(b").then(({") {
            index = cursor.max(pos + 1);
            continue;
        }
        let id = text[start..cursor].to_string();
        cursor += ").then(({".len();
        let end = text[cursor..]
            .find('}')
            .map(|p| cursor + p)
            .unwrap_or(text.len());
        if text[cursor..end].contains("Settings") {
            return Some(id);
        }
        index = cursor;
    }
    None
}

fn muse_loader_capture(text: &str, module_id: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let needle = format!("{module_id},");
    let mut search = 0;
    while let Some(relative) = text[search..].find(&needle) {
        let pos = search + relative;
        if pos == 0 || !matches!(bytes[pos - 1], b',' | b'{' | b'[') {
            search = pos + 1;
            continue;
        }
        let mut cursor = pos + needle.len();
        let ident_start = cursor;
        while cursor < bytes.len() && muse_ascii_word_byte(bytes[cursor]) {
            cursor += 1;
        }
        if cursor == ident_start || !bytes[cursor..].starts_with(b"=>{") {
            search = pos + 1;
            continue;
        }
        cursor += 3;
        let second_start = cursor;
        while cursor < bytes.len() && muse_ascii_word_byte(bytes[cursor]) {
            cursor += 1;
        }
        if cursor == second_start || !bytes[cursor..].starts_with(b".v(") {
            search = pos + 1;
            continue;
        }
        cursor += 3;
        let third_start = cursor;
        while cursor < bytes.len() && muse_ascii_word_byte(bytes[cursor]) {
            cursor += 1;
        }
        if cursor == third_start || !bytes[cursor..].starts_with(b"=>Promise.all([") {
            search = pos + 1;
            continue;
        }
        cursor += "=>Promise.all([".len();
        let end = text[cursor..].find(']').map(|p| cursor + p)?;
        return Some(text[cursor..end].to_string());
    }
    None
}

fn muse_action_id(chunk: &str) -> Option<String> {
    let bytes = chunk.as_bytes();
    for pos in 0..bytes.len() {
        if bytes[pos] != b'"' {
            continue;
        }
        let start = pos + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
            end += 1;
        }
        if end - start < 40
            || end >= bytes.len()
            || bytes[end] != b'"'
            || bytes.get(end + 1) != Some(&b',')
        {
            continue;
        }
        let mut cursor = end + 2;
        let mut scanned = 0;
        while cursor < bytes.len() && scanned <= 200 && bytes[cursor] != b'"' {
            cursor += 1;
            scanned += 1;
        }
        if chunk[cursor..].starts_with("\"fetchSubscriptionAction\"") {
            return Some(chunk[start..end].to_string());
        }
    }
    None
}

async fn muse_chunks(
    http: &ProbeHttp,
    origin: &str,
    paths: &[String],
    context: &ProbeContext,
    remaining: std::time::Duration,
) -> Result<Vec<String>, MuseWebFailure> {
    let mut set = tokio::task::JoinSet::new();
    for (index, path) in paths.iter().cloned().enumerate() {
        let http = http.clone();
        let origin = origin.to_string();
        let child_context = muse_context_copy(context);
        set.spawn(async move {
            let result = muse_web_request_owned(
                http,
                origin,
                "GET",
                path,
                vec![(String::from("accept"), String::from("*/*"))],
                None,
                child_context,
                remaining,
            )
            .await;
            (index, result)
        });
    }
    let mut results = Vec::new();
    while let Some(joined) = set.join_next().await {
        if let Ok((index, result)) = joined {
            results.push((index, result));
        }
    }
    results.sort_by_key(|(index, _)| *index);
    let mut bodies = Vec::new();
    for (_, result) in results {
        match result {
            Ok(response) if response.status == 200 => bodies.push(response.text),
            Err(MuseWebFailure::Cancelled) => return Err(MuseWebFailure::Cancelled),
            _ => bodies.push(String::new()),
        }
    }
    Ok(bodies)
}

async fn muse_discover_action(
    http: &ProbeHttp,
    config: &MuseProbeConfig,
    cookie: &str,
    context: &ProbeContext,
    deadline: tokio::time::Instant,
) -> Result<String, MuseWebFailure> {
    let remaining = || deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining().is_zero() {
        return Err(MuseWebFailure::Unavailable);
    }
    let page = muse_web_request_owned(
        http.clone(),
        config.origin.clone(),
        "GET",
        String::from("/"),
        vec![
            (String::from("cookie"), cookie.to_string()),
            (String::from("accept"), String::from("text/html")),
        ],
        None,
        muse_context_copy(context),
        remaining(),
    )
    .await?;
    if page.status != 200 {
        return Err(muse_status_for_http(page.status));
    }
    let paths = muse_chunk_paths(&page.text)
        .into_iter()
        .take(96)
        .collect::<Vec<_>>();
    let mut text = String::new();
    let mut index = 0;
    while index < paths.len() {
        if remaining().is_zero() {
            return Err(MuseWebFailure::Unavailable);
        }
        let batch = &paths[index..(index + 8).min(paths.len())];
        let bodies = muse_chunks(http, &config.origin, batch, context, remaining()).await?;
        text.push('\n');
        text.push_str(&bodies.join("\n"));
        if text.len() > 8 * 1024 * 1024 {
            return Err(MuseWebFailure::Unavailable);
        }
        if let Some(module_id) = muse_settings_module_id(&text)
            && let Some(capture) = muse_loader_capture(&text, &module_id)
        {
            let settings_paths = muse_chunk_paths(&capture)
                .into_iter()
                .take(32)
                .collect::<Vec<_>>();
            let mut settings_index = 0;
            while settings_index < settings_paths.len() {
                let settings_batch =
                    &settings_paths[settings_index..(settings_index + 8).min(settings_paths.len())];
                for body in
                    muse_chunks(http, &config.origin, settings_batch, context, remaining()).await?
                {
                    if let Some(id) = muse_action_id(&body) {
                        return Ok(id);
                    }
                }
                settings_index += 8;
            }
            break;
        }
        index += 8;
    }
    Err(MuseWebFailure::Unavailable)
}

fn muse_tokens_left(label: Option<&Value>) -> String {
    let Some(text) = label.and_then(Value::as_str) else {
        return String::new();
    };
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'(' {
            continue;
        }
        let mut end = index + 1;
        while end < bytes.len() && bytes[end] != b')' && bytes[end] != b'(' {
            end += 1;
        }
        if end < bytes.len() && bytes[end] == b')' {
            let capture = &text[index + 1..end];
            if capture.ends_with(" tokens left") {
                return capture.to_string();
            }
        }
    }
    String::new()
}

fn parse_muse_web_subscription(text: &str) -> Result<(Vec<Value>, String), ()> {
    let mut subscription: Option<Value> = None;
    for line in text.split('\n') {
        let trimmed = line.trim_end_matches(js_whitespace);
        let Some(colon) = trimmed.find(':') else {
            continue;
        };
        if colon == 0 || !trimmed[..colon].bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let payload = &trimmed[colon + 1..];
        if !payload.starts_with('{') || !payload.ends_with('}') {
            continue;
        }
        if let Ok(row) = serde_json::from_str::<Value>(payload)
            && row.get("success") == Some(&Value::Bool(true))
        {
            subscription = row.get("subscription").cloned();
        }
    }
    let subscription = subscription.ok_or(())?;
    let usage = subscription.get("usage").ok_or(())?;
    let percent = usage
        .get("percentUsed")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or(())?;
    let reset_seconds = usage
        .get("resetsAt")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or(())?;
    let resets_at = notion_reset_iso(reset_seconds * 1000.0)?;
    let mut windows = vec![json!({
        "productId":"web","kind":"weekly","label":"Weekly","usedPercent":number_json(percent),
        "windowMinutes":10080,"resetsAt":resets_at,"resetDescription":muse_tokens_left(subscription.get("usageRowValueLabel"))
    })];
    let topup_balance = subscription.get("topupBalance").and_then(Value::as_f64);
    let topup_total = subscription.get("topupTotal").and_then(Value::as_f64);
    if topup_balance.is_some_and(|v| v.is_finite() && v >= 0.0)
        && topup_total.is_some_and(|v| v.is_finite() && v > 0.0)
    {
        windows.push(json!({
            "productId":"web","kind":"billing","metric":"credits","label":"Additional balance",
            "remaining":number_json(topup_balance.expect("checked") / 1e6),"currency":"USD","showMeter":false,
            "resetDescription":muse_tokens_left(subscription.get("topupRowValueLabel"))
        }));
    }
    let plan = subscription
        .get("tier")
        .and_then(|tier| tier.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok((windows, plan))
}

async fn fetch_muse_web(
    context: &ProbeContext,
    http: ProbeHttp,
    action_cache: MuseActionCache,
    config: MuseProbeConfig,
    cookie: String,
) -> Value {
    let now = wall_now_ms().floor();
    let updated_at = crate::runtime::iso_from_ms(now as i64);
    if cookie.is_empty() {
        return muse_base_row("web", "notConfigured", &updated_at);
    }
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(config.web_timeout_ms);
    let result: Result<(Vec<Value>, String), MuseWebFailure> = async {
        let cached = action_cache.lock().ok().and_then(|state| state.clone());
        let post = |action_id: String| {
            let http = http.clone();
            let origin = config.origin.clone();
            let cookie = cookie.clone();
            let context = muse_context_copy(context);
            async move {
                muse_web_request_owned(
                    http,
                    origin,
                    "POST",
                    String::from("/"),
                    vec![
                        (String::from("cookie"), cookie),
                        (String::from("accept"), String::from("text/x-component")),
                        (
                            String::from("content-type"),
                            String::from("text/plain;charset=UTF-8"),
                        ),
                        (String::from("next-action"), action_id),
                        (String::from("origin"), String::from(MUSE_ORIGIN)),
                        (String::from("sec-fetch-site"), String::from("same-origin")),
                        (String::from("sec-fetch-mode"), String::from("cors")),
                        (String::from("sec-fetch-dest"), String::from("empty")),
                    ],
                    Some(String::from("[{\"includeAgreement\":true}]")),
                    context,
                    deadline.saturating_duration_since(tokio::time::Instant::now()),
                )
                .await
            }
        };
        let mut action_id = cached.unwrap_or_default();
        let mut response = if action_id.is_empty() {
            None
        } else {
            Some(post(action_id.clone()).await?)
        };
        let stale = |response: &MuseWebResponse| matches!(response.status, 400 | 404 | 409);
        if response.as_ref().is_none_or(stale) {
            if let Ok(mut state) = action_cache.lock() {
                *state = None;
            }
            action_id = muse_discover_action(&http, &config, &cookie, context, deadline).await?;
            let discovered = post(action_id.clone()).await?;
            if stale(&discovered) {
                return Err(MuseWebFailure::Unavailable);
            }
            response = Some(discovered);
        }
        let response = response.expect("response present");
        if response.status != 200 {
            return Err(muse_status_for_http(response.status));
        }
        let parsed =
            parse_muse_web_subscription(&response.text).map_err(|_| MuseWebFailure::Unavailable)?;
        if context.cancel.is_cancelled() {
            return Err(MuseWebFailure::Cancelled);
        }
        if let Ok(mut state) = action_cache.lock() {
            *state = Some(action_id);
        }
        Ok(parsed)
    }
    .await;
    match result {
        Ok((windows, plan_label)) => normalized_muse_row(json!({
            "provider":"muse","source":"web","accountLabel":"Muse (Meta)","updatedAt":updated_at,
            "windows":windows,"planLabel":plan_label,"status":"ok"
        })),
        Err(status) => muse_base_row(
            "web",
            match status {
                MuseWebFailure::Unauthorized => "unauthorized",
                MuseWebFailure::RateLimited => "sourceRateLimited",
                MuseWebFailure::Unavailable | MuseWebFailure::Cancelled => "unavailable",
            },
            &updated_at,
        ),
    }
}

fn muse_reports_key(row: &Value, key: &str) -> bool {
    row.get("accountKey").and_then(Value::as_str) == Some(key)
        || row
            .get("accountKeyAliases")
            .and_then(Value::as_array)
            .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(key)))
}

fn muse_scope_filter(rows: Vec<Value>, config: &Value) -> Vec<Value> {
    let Some(scope) = config.get("limitRefreshScope") else {
        return rows;
    };
    if scope.get("provider").and_then(Value::as_str) != Some("muse") {
        return rows;
    }
    let Some(key_value) = scope
        .get("accountKey")
        .filter(|value| jssemantics::truthy(value))
    else {
        return rows;
    };
    let key = jssemantics::string_convert(key_value);
    let keyless = config
        .get("previousLimits")
        .and_then(|p| p.get("providers"))
        .and_then(Value::as_array)
        .is_some_and(|previous| {
            previous.iter().any(|row| {
                row.get("provider").and_then(Value::as_str) == Some("muse")
                    && muse_reports_key(row, &key)
            })
        });
    rows.into_iter()
        .filter(|row| {
            row.get("removed") != Some(&Value::Bool(true))
                && if row.get("accountKey").is_some_and(jssemantics::truthy) {
                    muse_reports_key(row, &key)
                } else {
                    keyless
                }
        })
        .collect()
}

async fn fetch_muse(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    action_cache: MuseActionCache,
    config: MuseProbeConfig,
) -> ProbeOutcome {
    let cookie = muse_web_cookie(&env, &request.config);
    let scoped_web_only = request
        .config
        .get("limitRefreshScope")
        .and_then(|scope| scope.get("accountKey"))
        .is_some_and(jssemantics::truthy);
    let cli_timeout_ms = config.cli_timeout_ms;
    let web_cookie = cookie.clone();
    let web_config = config.clone();
    let web_context = muse_context_copy(&context);
    let web_future = async move {
        if web_cookie.is_empty() {
            json!({"provider":"muse","source":"web","removed":true})
        } else {
            fetch_muse_web(
                &web_context,
                http.clone(),
                action_cache.clone(),
                web_config,
                web_cookie,
            )
            .await
        }
    };
    let mut rows = Vec::new();
    if scoped_web_only {
        rows.push(web_future.await);
    } else {
        let cli_future = fetch_muse_code(&context, env.clone(), cli_timeout_ms);
        let (cli, web) = tokio::join!(cli_future, web_future);
        if cli.get("status").and_then(Value::as_str) == Some("notConfigured") && !cookie.is_empty()
        {
            rows.push(json!({"provider":"muse","source":"cli","removed":true}));
        } else {
            rows.push(cli);
        }
        rows.push(web);
    }
    if !scoped_web_only
        && !context.cancel.is_cancelled()
        && let Some(previous) = request
            .config
            .get("previousLimits")
            .and_then(|p| p.get("providers"))
            .and_then(Value::as_array)
    {
        let default_key = hash_key(&["muse", "account-slot", "default"]);
        let current_ok = rows.iter().any(|row| {
            row.get("source").and_then(Value::as_str) == Some("web")
                && row.get("status").and_then(Value::as_str) == Some("ok")
        });
        let current_removed = rows.iter().any(|row| {
            row.get("source").and_then(Value::as_str) == Some("web")
                && row.get("removed") == Some(&Value::Bool(true))
        });
        for old in previous.iter().filter(|row| {
            row.get("provider").and_then(Value::as_str) == Some("muse")
                && row.get("source").and_then(Value::as_str) == Some("web")
                && row
                    .get("accountKey")
                    .and_then(Value::as_str)
                    .is_some_and(|key| !key.is_empty())
        }) {
            let Some(key) = old.get("accountKey").and_then(Value::as_str) else {
                continue;
            };
            if key == default_key && !current_ok && !current_removed {
                if let Some(web) = rows
                    .iter_mut()
                    .find(|row| row.get("source").and_then(Value::as_str) == Some("web"))
                    && let Some(object) = web.as_object_mut()
                {
                    object.insert("accountKey".into(), json!(key));
                }
            } else {
                let mut removal =
                    json!({"provider":"muse","source":"web","accountKey":key,"removed":true});
                if key == default_key
                    && current_ok
                    && let Some(object) = removal.as_object_mut()
                {
                    object.insert("replacementAccount".into(), json!({"source":"web"}));
                }
                rows.push(removal);
            }
        }
    }
    ProbeOutcome::Rows(muse_scope_filter(rows, &request.config))
}

// ---------------------------------------------------------------------------
// Kiro

pub fn kiro_registry(env: HashMap<String, String>) -> LimitsFetcherRegistry {
    kiro_registry_with_timeout(env, KIRO_CLI_TIMEOUT_MS)
}

pub fn kiro_registry_with_timeout(
    env: HashMap<String, String>,
    cli_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        Box::pin(async move { fetch_kiro(request, context, env, cli_timeout_ms).await })
    });
    registry_from_fetchers(vec![("kiro", fetcher)])
}

fn normalized_kiro_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed kiro row must normalize")
}

fn kiro_status_row(status: &str, updated_at: &str) -> Value {
    normalized_kiro_row(json!({
        "provider":"kiro","accountKey":"","accountLabel":"","source":"cli","status":status,
        "updatedAt":updated_at,"windows":[]
    }))
}

fn kiro_char_upper(ch: char) -> char {
    ch.to_uppercase().next().unwrap_or(ch)
}

fn kiro_ascii_ci_at(text: &str, index: usize, needle: &str) -> bool {
    let mut rest = text.get(index..).unwrap_or("").chars();
    for expected in needle.chars() {
        let Some(actual) = rest.next() else {
            return false;
        };
        if kiro_char_upper(actual) != kiro_char_upper(expected) {
            return false;
        }
    }
    true
}

fn kiro_find_ci(text: &str, needle: &str) -> Option<usize> {
    text.char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(text.len()))
        .find(|index| kiro_ascii_ci_at(text, *index, needle))
}

fn kiro_skip_ws(text: &str, mut index: usize) -> usize {
    while let Some(ch) = text.get(index..).and_then(|tail| tail.chars().next()) {
        if !js_whitespace(ch) {
            break;
        }
        index += ch.len_utf8();
    }
    index
}

fn kiro_decimal_at(text: &str, index: usize) -> Option<(f64, usize)> {
    let tail = text.get(index..)?;
    let mut end = index;
    let mut digits = 0usize;
    for ch in tail.chars() {
        if ch.is_ascii_digit() {
            digits += 1;
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    if digits == 0 {
        return None;
    }
    if text.get(end..).is_some_and(|tail| tail.starts_with('.')) {
        let fraction_start = end + 1;
        let mut fraction_end = fraction_start;
        for ch in text.get(fraction_start..).unwrap_or("").chars() {
            if ch.is_ascii_digit() {
                fraction_end += ch.len_utf8();
            } else {
                break;
            }
        }
        end = fraction_end;
    }
    let parsed = text.get(index..end)?.parse::<f64>().ok()?;
    parsed.is_finite().then_some((parsed, end))
}

fn kiro_number_after_prefix(text: &str, prefix: &str) -> Option<f64> {
    let at = kiro_find_ci(text, prefix)?;
    let start = kiro_skip_ws(text, at + prefix.len());
    kiro_decimal_at(text, start).map(|(number, _)| number)
}

fn kiro_block_percent(text: &str) -> Option<f64> {
    for (start, ch) in text.char_indices() {
        if ch != '█' {
            continue;
        }
        let mut index = start;
        while text.get(index..).is_some_and(|tail| tail.starts_with('█')) {
            index += '█'.len_utf8();
        }
        index = kiro_skip_ws(text, index);
        let Some((number, end)) = kiro_decimal_at(text, index) else {
            continue;
        };
        if text.get(end..).is_some_and(|tail| tail.starts_with('%')) {
            return Some(number);
        }
    }
    None
}

fn kiro_covered_pair(text: &str, insensitive: bool) -> Option<(f64, f64)> {
    for (start, ch) in text.char_indices() {
        if ch != '(' {
            continue;
        }
        let Some((used, mut index)) = kiro_decimal_at(text, start + 1) else {
            continue;
        };
        index = kiro_skip_ws(text, index);
        let of_matches = if insensitive {
            kiro_ascii_ci_at(text, index, "of")
        } else {
            text.get(index..).is_some_and(|tail| tail.starts_with("of"))
        };
        if !of_matches {
            continue;
        }
        index = kiro_skip_ws(text, index + 2);
        let Some((total, end)) = kiro_decimal_at(text, index) else {
            continue;
        };
        if !text
            .get(end..)
            .is_some_and(|tail| tail.chars().next().is_some_and(js_whitespace))
        {
            continue;
        }
        index = kiro_skip_ws(text, end);
        let covered_matches = if insensitive {
            kiro_ascii_ci_at(text, index, "covered")
        } else {
            text.get(index..)
                .is_some_and(|tail| tail.starts_with("covered"))
        };
        if covered_matches {
            return Some((used, total));
        }
    }
    None
}

fn kiro_bonus_pair(text: &str) -> Option<(f64, f64)> {
    for (start, ch) in text.char_indices() {
        if !ch.is_ascii_digit() {
            continue;
        }
        let Some((used, mut index)) = kiro_decimal_at(text, start) else {
            continue;
        };
        index = kiro_skip_ws(text, index);
        if !text.get(index..).is_some_and(|tail| tail.starts_with('/')) {
            continue;
        }
        index = kiro_skip_ws(text, index + 1);
        let Some((total, end)) = kiro_decimal_at(text, index) else {
            continue;
        };
        if !text
            .get(end..)
            .is_some_and(|tail| tail.chars().next().is_some_and(js_whitespace))
        {
            continue;
        }
        index = kiro_skip_ws(text, end);
        if kiro_ascii_ci_at(text, index, "credits used") {
            return Some((used, total));
        }
    }
    None
}

fn strip_kiro_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut index = 0usize;
    while index < text.len() {
        let rest = &text[index..];
        if !rest.starts_with('\u{1b}') {
            let ch = rest.chars().next().expect("non-empty");
            out.push(ch);
            index += ch.len_utf8();
            continue;
        }
        if rest.len() >= 2 && rest.as_bytes().get(1) == Some(&b'[') {
            let mut cursor = index + 2;
            while let Some(b) = text.as_bytes().get(cursor) {
                if matches!(b, b'0'..=b'9' | b';' | b'?') {
                    cursor += 1;
                } else {
                    break;
                }
            }
            while let Some(b) = text.as_bytes().get(cursor) {
                if (b' '..=b'/').contains(b) {
                    cursor += 1;
                } else {
                    break;
                }
            }
            if let Some(b) = text.as_bytes().get(cursor)
                && (b'@'..=b'~').contains(b)
            {
                index = cursor + 1;
                continue;
            }
        } else if rest.len() >= 2 && rest.as_bytes().get(1) == Some(&b']') {
            let mut cursor = index + 2;
            let mut newline = false;
            let mut end = None;
            while cursor < text.len() {
                let tail = &text[cursor..];
                let ch = tail.chars().next().expect("in range");
                if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                    newline = true;
                    break;
                }
                if ch == '\u{7}' {
                    end = Some(cursor + ch.len_utf8());
                    break;
                }
                if ch == '\u{1b}' && tail.as_bytes().get(1) == Some(&b'\\') {
                    end = Some(cursor + 2);
                    break;
                }
                cursor += ch.len_utf8();
            }
            if !newline && let Some(after) = end {
                index = after;
                continue;
            }
        }
        out.push('\u{1b}');
        index += 1;
    }
    out
}

fn kiro_parse_reset_date(raw: &str, now_ms: i64) -> Option<String> {
    let value = trim_js(raw);
    if value.is_empty() {
        return None;
    }
    let local_midnight_ms = |year: i16, month: i8, day: i8| {
        jiff::civil::date(year, month, day)
            .at(0, 0, 0, 0)
            .to_zoned(jiff::tz::TimeZone::system())
            .ok()
            .map(|zoned| zoned.timestamp().as_millisecond())
    };
    if value.contains('-') {
        let parts: Vec<_> = value.split('-').collect();
        if parts.len() != 3 {
            return None;
        }
        let year = parts[0].parse::<i16>().ok()?;
        let month = parts[1].parse::<i8>().ok()?;
        let day = parts[2].parse::<i8>().ok()?;
        if jiff::civil::Date::new(year, month, day).is_err() {
            return None;
        }
        return local_midnight_ms(year, month, day).map(crate::runtime::iso_from_ms);
    }
    let parts: Vec<_> = value.split('/').collect();
    if parts.len() != 2 {
        return None;
    }
    let month = parts[0].parse::<i32>().ok()?;
    let day = parts[1].parse::<i32>().ok()?;
    let stamp = jiff::Timestamp::from_millisecond(now_ms).ok()?;
    let zoned_now = stamp.to_zoned(jiff::tz::TimeZone::system());
    let mut year = zoned_now.date().year() as i32;
    let constructor_ms = |year: i32, month_one_based: i32, day: i32| {
        let zero_based = month_one_based - 1;
        let normalized_year = year + zero_based.div_euclid(12);
        let normalized_month = zero_based.rem_euclid(12) + 1;
        if !(0..=9999).contains(&normalized_year) || !(1..=12).contains(&normalized_month) {
            return None;
        }
        let first = jiff::civil::date(normalized_year as i16, normalized_month as i8, 1);
        let date = first
            .checked_add(jiff::Span::new().days((day - 1) as i64))
            .ok()?;
        date.at(0, 0, 0, 0)
            .to_zoned(jiff::tz::TimeZone::system())
            .ok()
            .map(|zoned| zoned.timestamp().as_millisecond())
    };
    let mut candidate = constructor_ms(year, month, day)?;
    if candidate <= now_ms {
        year += 1;
        candidate = constructor_ms(year, month, day)?;
    }
    Some(crate::runtime::iso_from_ms(candidate))
}

fn kiro_display_plan_name(plan_name: &str) -> String {
    let collapsed =
        replace_character_runs(&trim_js(plan_name).replace(js_whitespace, " "), ' ', |ch| {
            ch == ' '
        });
    let cleaned = trim_js(&collapsed);
    if kiro_find_ci(cleaned, "kiro").is_none() {
        return cleaned.to_string();
    }
    cleaned
        .split(' ')
        .map(|word| {
            if word.chars().map(kiro_char_upper).collect::<String>() == "KIRO" {
                String::from("Kiro")
            } else {
                let mut chars = word.chars();
                let first = chars
                    .next()
                    .map(|ch| ch.to_uppercase().collect::<String>())
                    .unwrap_or_default();
                format!("{}{}", first, chars.as_str().to_lowercase())
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn kiro_plan_tier_label(display_name: &str) -> String {
    let text = trim_js(display_name);
    if kiro_ascii_ci_at(text, 0, "kiro") {
        let mut index = 4;
        while text
            .get(index..)
            .and_then(|tail| tail.chars().next())
            .is_some_and(js_whitespace)
        {
            index += text[index..].chars().next().expect("peeked").len_utf8();
        }
        if index > 4 {
            let stripped = trim_js(&text[index..]);
            if !stripped.is_empty() {
                return stripped.to_string();
            }
        }
    }
    String::from(display_name)
}

fn kiro_parse_plan_name(text: &str) -> (String, bool) {
    for line in text.split('\n') {
        if let Some(index) = line.find("Plan:") {
            return (trim_js(&line[index + 5..]).to_string(), true);
        }
    }
    if let Some(usage) = text.find("Estimated Usage") {
        let after = &text[usage + "Estimated Usage".len()..];
        let after_ws = kiro_skip_ws_after_horizontal(after);
        if after
            .get(after_ws..)
            .is_some_and(|tail| tail.starts_with('|'))
            && let Some(second) = after[after_ws + 1..].find('|')
        {
            let rest = &after[after_ws + 1 + second + 1..];
            let horizontal = kiro_skip_ws_after_horizontal(rest);
            let tail = &rest[horizontal..];
            let mut chars = tail.chars();
            if chars.next().is_some_and(|ch| ch.is_ascii_uppercase()) {
                let mut end = 1;
                while let Some(ch) = tail.get(end..).and_then(|tail| tail.chars().next()) {
                    if ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == ' ' {
                        end += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                return (trim_js(&tail[..end]).to_string(), false);
            }
        }
    }
    for (start, ch) in text.char_indices() {
        if ch != '|' {
            continue;
        }
        let mut index = start + 1;
        while text
            .get(index..)
            .and_then(|tail| tail.chars().next())
            .is_some_and(|ch| ch == ' ' || ch == '\t')
        {
            index += text[index..].chars().next().expect("peeked").len_utf8();
        }
        if text
            .get(index..)
            .is_some_and(|tail| tail.starts_with("KIRO"))
        {
            let mut end = index + 4;
            while text
                .get(end..)
                .and_then(|tail| tail.chars().next())
                .is_some_and(|ch| ch == ' ' || ch == '\t')
            {
                end += text[end..].chars().next().expect("peeked").len_utf8();
            }
            let word_start = end;
            while text
                .get(end..)
                .and_then(|tail| tail.chars().next())
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            {
                end += text[end..].chars().next().expect("peeked").len_utf8();
            }
            if end > word_start {
                return (text[index..end].to_string(), false);
            }
        }
    }
    (String::from("Kiro"), false)
}

fn kiro_skip_ws_after_horizontal(text: &str) -> usize {
    let mut index = 0usize;
    while text
        .get(index..)
        .and_then(|tail| tail.chars().next())
        .is_some_and(|ch| ch == ' ' || ch == '\t')
    {
        index += text[index..].chars().next().expect("peeked").len_utf8();
    }
    index
}

fn kiro_parse_bonus(text: &str) -> Option<(f64, f64, Option<f64>)> {
    kiro_find_ci(text, "bonus credits")?;
    let pair = kiro_bonus_pair(text).or_else(|| {
        let at = kiro_find_ci(text, "Bonus credits:")?;
        let start = kiro_skip_ws(text, at + "Bonus credits:".len());
        let (used, mut index) = kiro_decimal_at(text, start)?;
        index = kiro_skip_ws(text, index);
        if !text.get(index..).is_some_and(|tail| tail.starts_with('/')) {
            return None;
        }
        index = kiro_skip_ws(text, index + 1);
        let (total, _) = kiro_decimal_at(text, index)?;
        Some((used, total))
    })?;
    let (used, total) = pair;
    if !(used.is_finite() && total.is_finite() && total > 0.0) {
        return None;
    }
    let expiry = kiro_find_ci(text, "expires in").and_then(|at| {
        let start = kiro_skip_ws(text, at + "expires in".len());
        let (number, end) = kiro_decimal_at(text, start)?;
        let tail = text.get(end..)?;
        let after_ws = kiro_skip_ws(text, end);
        let day_start = tail
            .as_bytes()
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .unwrap_or(tail.len());
        let _ = after_ws;
        let rest = &tail[day_start..];
        (rest.len() >= 3
            && rest[..3].eq_ignore_ascii_case("day")
            && (rest.len() == 3
                || rest.as_bytes()[3].is_ascii_whitespace()
                || rest[..].chars().nth(3) == Some('s')))
        .then_some(number)
    });
    Some((used, total, expiry))
}

fn kiro_est_cost(text: &str) -> Option<f64> {
    text.char_indices().find_map(|(at, _)| {
        if !kiro_ascii_ci_at(text, at, "Est") {
            return None;
        }
        let mut index = at + 3;
        if text.get(index..).is_some_and(|tail| tail.starts_with('.')) {
            index += 1;
        }
        index = kiro_skip_ws(text, index);
        if !kiro_ascii_ci_at(text, index, "cost:") {
            return None;
        }
        index = kiro_skip_ws(text, index + 5);
        if text.get(index..).is_some_and(|tail| tail.starts_with('$')) {
            index += 1;
        }
        kiro_decimal_at(text, index).map(|(number, _)| number)
    })
}

fn kiro_parse_overages(text: &str) -> Option<(Option<f64>, Option<f64>)> {
    let at = kiro_find_ci(text, "Overages:")?;
    let line_end = text[at..]
        .find('\n')
        .map(|offset| at + offset)
        .unwrap_or(text.len());
    let status = trim_js(&text[at + "Overages:".len()..line_end]).to_lowercase();
    if !status.starts_with("enabled") {
        return None;
    }
    Some((
        kiro_number_after_prefix(text, "Credits used:"),
        kiro_est_cost(text),
    ))
}

fn kiro_parse_reset_marker(text: &str) -> Option<String> {
    let marker = "resets on ";
    let at = text.find(marker)?;
    let tail = &text[at + marker.len()..];
    if tail.len() >= 10 {
        let candidate = &tail[..10];
        let bytes = candidate.as_bytes();
        if bytes.iter().enumerate().all(|(index, b)| {
            if index == 4 || index == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        }) {
            return Some(candidate.to_string());
        }
    }
    if tail.len() >= 5 {
        let candidate = &tail[..5];
        let bytes = candidate.as_bytes();
        if bytes[0].is_ascii_digit()
            && bytes[1].is_ascii_digit()
            && bytes[2] == b'/'
            && bytes[3].is_ascii_digit()
            && bytes[4].is_ascii_digit()
        {
            return Some(candidate.to_string());
        }
    }
    None
}

#[derive(Debug)]
struct KiroParsedUsage {
    display_plan_name: String,
    has_metrics: bool,
    credits_percent: f64,
    credits_used: f64,
    credits_total: f64,
    resets_at: Option<String>,
    bonus: Option<(f64, f64, Option<f64>)>,
    overage: Option<(Option<f64>, Option<f64>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KiroFailure {
    NotConfigured,
    Unavailable,
    Cancelled,
}

fn parse_kiro_usage(raw_output: &str, now_ms: i64) -> Result<KiroParsedUsage, KiroFailure> {
    let stripped = strip_kiro_ansi(raw_output);
    let trimmed = trim_js(&stripped);
    let lowered = stripped.to_lowercase();
    if [
        "not logged in",
        "login required",
        "failed to initialize auth portal",
        "kiro-cli login",
        "oauth error",
    ]
    .iter()
    .any(|marker| lowered.contains(marker))
    {
        return Err(KiroFailure::NotConfigured);
    }
    if trimmed.is_empty() || lowered.contains("could not retrieve usage information") {
        return Err(KiroFailure::Unavailable);
    }
    let (plan_name, matched_new_format) = kiro_parse_plan_name(&stripped);
    let managed =
        lowered.contains("managed by admin") || lowered.contains("managed by organization");
    let percent = kiro_block_percent(&stripped);
    let mut credits_percent = percent.unwrap_or(f64::NAN);
    let mut credits_used = 0.0;
    let mut credits_total = 50.0;
    let credits = kiro_covered_pair(&stripped, false);
    if let Some((used, total)) = credits {
        credits_used = used;
        credits_total = total;
    }
    if percent.is_none() && credits.is_some() && credits_total > 0.0 {
        credits_percent = credits_used / credits_total * 100.0;
    }
    let has_metric = percent.is_some() || credits.is_some();
    if matched_new_format && managed && !has_metric {
        return Ok(KiroParsedUsage {
            display_plan_name: kiro_display_plan_name(&plan_name),
            has_metrics: false,
            credits_percent: 0.0,
            credits_used: 0.0,
            credits_total: 0.0,
            resets_at: None,
            bonus: None,
            overage: None,
        });
    }
    if !has_metric {
        return Err(KiroFailure::Unavailable);
    }
    let resets_at =
        kiro_parse_reset_marker(&stripped).and_then(|raw| kiro_parse_reset_date(&raw, now_ms));
    Ok(KiroParsedUsage {
        display_plan_name: kiro_display_plan_name(&plan_name),
        has_metrics: true,
        credits_percent: if credits_percent.is_finite() {
            credits_percent.clamp(0.0, 100.0)
        } else {
            0.0
        },
        credits_used,
        credits_total,
        resets_at,
        bonus: kiro_parse_bonus(&stripped),
        overage: kiro_parse_overages(&stripped),
    })
}

fn kiro_path_join(dir: &str, name: &str, windows: bool) -> String {
    muse_cli_path_join(dir, name, windows)
}

fn kiro_existing_cli(env: &HashMap<String, String>, windows: bool) -> Option<String> {
    if let Some(command) = env
        .get("TOKEN_MONITOR_KIRO_COMMAND")
        .filter(|value| !value.is_empty())
    {
        return Some(command.clone());
    }
    let names: &[&str] = if windows {
        &["kiro-cli.exe", "kiro-cli.cmd", "kiro-cli"]
    } else {
        &["kiro-cli"]
    };
    let delimiter = if windows { ';' } else { ':' };
    let path_value = env
        .get("PATH")
        .filter(|value| !value.is_empty())
        .or_else(|| env.get("Path"));
    if let Some(path_value) = path_value {
        for dir in path_value.split(delimiter).filter(|part| !part.is_empty()) {
            for name in names {
                let full = kiro_path_join(dir, name, windows);
                if std::path::Path::new(&full).exists() {
                    return Some(full);
                }
            }
        }
    }
    let mut candidates = Vec::new();
    if windows {
        if let Some(local) = env.get("LOCALAPPDATA").filter(|value| !value.is_empty()) {
            candidates.push(kiro_path_join(
                &kiro_path_join(&kiro_path_join(local, "Programs", windows), "Kiro", windows),
                "kiro-cli.exe",
                windows,
            ));
        }
        candidates.push(String::from("C:\\Program Files\\Kiro\\kiro-cli.exe"));
    } else {
        if let Some(home) = env.get("HOME").filter(|value| !value.is_empty()) {
            candidates.push(kiro_path_join(
                &kiro_path_join(&kiro_path_join(home, ".local", windows), "bin", windows),
                "kiro-cli",
                windows,
            ));
        }
        candidates.extend(
            [
                "/opt/homebrew/bin/kiro-cli",
                "/usr/local/bin/kiro-cli",
                "/usr/bin/kiro-cli",
            ]
            .into_iter()
            .map(String::from),
        );
    }
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|candidate| seen.insert(candidate.clone()))
        .find(|candidate| std::path::Path::new(candidate).exists())
}

struct KiroCliOutput {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
}

async fn spawn_kiro_usage_cli(
    binary: &str,
    args: &[&str],
    env: &HashMap<String, String>,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<KiroCliOutput, KiroFailure> {
    use tokio::io::AsyncReadExt;
    if context.cancel.is_cancelled() {
        return Err(KiroFailure::Cancelled);
    }
    let mut command = tokio::process::Command::new(binary);
    command
        .args(args)
        .env_clear()
        .envs(env.iter())
        .env("TERM", "xterm-256color")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(KiroFailure::NotConfigured);
        }
        Err(_) => return Err(KiroFailure::Unavailable),
    };
    let child_pid = child.id().unwrap_or(0);
    let mut stdout_pipe = child.stdout.take().expect("piped stdout");
    let mut stderr_pipe = child.stderr.take().expect("piped stderr");
    let stdout_task = tokio::spawn(async move {
        let mut out = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut out).await;
        out
    });
    let stderr_task = tokio::spawn(async move {
        let mut out = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut out).await;
        out
    });
    enum Exit {
        Finished(Option<std::process::ExitStatus>),
        Timeout,
        Cancelled,
    }
    let timeout = tokio::time::sleep(std::time::Duration::from_millis(timeout_ms));
    tokio::pin!(timeout);
    let exit = tokio::select! {
        result = child.wait() => Exit::Finished(result.ok()),
        _ = &mut timeout => Exit::Timeout,
        () = context.cancel.cancelled() => Exit::Cancelled,
    };
    if let Exit::Finished(status) = exit {
        let stdout = stdout_task.await.unwrap_or_default();
        let stderr = stderr_task.await.unwrap_or_default();
        return Ok(KiroCliOutput {
            stdout: String::from_utf8_lossy(&stdout).to_string(),
            stderr: String::from_utf8_lossy(&stderr).to_string(),
            exit_code: status.and_then(|status| status.code()),
        });
    }
    #[cfg(unix)]
    if child_pid > 0 {
        unsafe {
            libc::kill(child_pid as i32, libc::SIGTERM);
        }
    }
    #[cfg(windows)]
    let _ = child.start_kill();
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Err(if matches!(exit, Exit::Cancelled) {
        KiroFailure::Cancelled
    } else {
        KiroFailure::Unavailable
    })
}

fn kiro_output_text(output: &KiroCliOutput) -> String {
    if !trim_js(&output.stdout).is_empty() {
        output.stdout.clone()
    } else {
        output.stderr.clone()
    }
}

fn kiro_should_retry_without_engine(output: &KiroCliOutput) -> bool {
    if output.exit_code.unwrap_or(0) == 0 {
        return false;
    }
    let text = strip_kiro_ansi(&format!("{}\n{}", output.stdout, output.stderr));
    text.lines().any(|line| {
        if let Some(rest) = line.strip_prefix("error: ") {
            let mut matched = false;
            for prefix in [
                "unexpected argument",
                "unrecognized option",
                "unknown option",
            ] {
                if let Some(mut tail) = rest.strip_prefix(prefix) {
                    tail = tail.trim_start();
                    let tail = tail.strip_prefix(['\'', '"']).unwrap_or(tail);
                    if let Some(after) = tail.strip_prefix("--agent-engine") {
                        let after = after.strip_prefix("=v2").unwrap_or(after);
                        matched = after.is_empty()
                            || after
                                .chars()
                                .next()
                                .is_some_and(|ch| ch == '\'' || ch == '"' || ch.is_whitespace());
                    }
                }
            }
            if matched {
                return true;
            }
        }
        let mut rest = line.strip_prefix("error: ").unwrap_or(line);
        rest = rest.strip_prefix("Conflicting options: ").unwrap_or(rest);
        if let Some(after) = rest.strip_prefix("--legacy-ui cannot be used with --agent-engine=v2")
        {
            return after.is_empty()
                || after
                    .chars()
                    .next()
                    .is_some_and(|ch| ch == '.' || ch.is_whitespace());
        }
        false
    })
}

fn kiro_is_v2_usage_summary(text: &str) -> bool {
    let stripped = strip_kiro_ansi(text);
    let summary = stripped.lines().any(|line| {
        let lower = line.to_lowercase();
        if !lower.starts_with("plan:") {
            return false;
        }
        let Some(pipe) = lower.find('|') else {
            return false;
        };
        let mut rest = lower[pipe + 1..].trim_start();
        let digits = rest.chars().take_while(|ch| ch.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        rest = rest[digits..].trim_start();
        if let Some(after) = rest.strip_prefix("usage breakdown") {
            let after = after.strip_prefix('s').unwrap_or(after);
            return after.trim().is_empty();
        }
        false
    });
    summary
        && kiro_block_percent(&stripped).is_none()
        && kiro_covered_pair(&stripped, true).is_none()
}

async fn run_kiro_usage_cli(
    binary: &str,
    env: &HashMap<String, String>,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<String, KiroFailure> {
    let pinned = spawn_kiro_usage_cli(
        binary,
        &["chat", "--no-interactive", "--agent-engine=v2", "/usage"],
        env,
        context,
        timeout_ms,
    )
    .await?;
    let mut output = kiro_output_text(&pinned);
    if kiro_should_retry_without_engine(&pinned) {
        output = kiro_output_text(
            &spawn_kiro_usage_cli(
                binary,
                &["chat", "--no-interactive", "/usage"],
                env,
                context,
                timeout_ms,
            )
            .await?,
        );
    }
    if !kiro_is_v2_usage_summary(&output) {
        return Ok(output);
    }
    Ok(kiro_output_text(
        &spawn_kiro_usage_cli(
            binary,
            &[
                "chat",
                "--no-interactive",
                "--agent-engine=v1",
                "--legacy-ui",
                "/usage",
            ],
            env,
            context,
            timeout_ms,
        )
        .await?,
    ))
}

async fn fetch_kiro(
    _request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    timeout_ms: u64,
) -> ProbeOutcome {
    let now_ms = wall_now_ms() as i64;
    let updated_at = crate::runtime::iso_from_ms(now_ms);
    let Some(binary) = kiro_existing_cli(&env, cfg!(windows)) else {
        return ProbeOutcome::Rows(vec![kiro_status_row("notConfigured", &updated_at)]);
    };
    let text = match run_kiro_usage_cli(&binary, &env, &context, timeout_ms).await {
        Ok(text) => text,
        Err(KiroFailure::NotConfigured) => {
            return ProbeOutcome::Rows(vec![kiro_status_row("notConfigured", &updated_at)]);
        }
        Err(KiroFailure::Cancelled) => {
            return ProbeOutcome::Rows(vec![kiro_status_row("unavailable", &updated_at)]);
        }
        Err(KiroFailure::Unavailable) => {
            return ProbeOutcome::Rows(vec![kiro_status_row("unavailable", &updated_at)]);
        }
    };
    let parsed = match parse_kiro_usage(&text, now_ms) {
        Ok(parsed) => parsed,
        Err(KiroFailure::NotConfigured) => {
            return ProbeOutcome::Rows(vec![kiro_status_row("notConfigured", &updated_at)]);
        }
        Err(_) => return ProbeOutcome::Rows(vec![kiro_status_row("unavailable", &updated_at)]),
    };
    let mut windows = Vec::new();
    if parsed.has_metrics {
        let mut window = json!({
            "productId":"kiro","kind":"billing","label":"Credits","usedPercent":number_json(parsed.credits_percent),
            "used":number_json(parsed.credits_used),"limit":number_json(parsed.credits_total)
        });
        if let Some(resets) = &parsed.resets_at {
            window["resetsAt"] = json!(resets);
            window["boundaryKind"] = json!("reset");
        }
        windows.push(window);
    }
    if let Some((used, total, expiry_days)) = parsed.bonus {
        let expiry_iso = expiry_days
            .map(|days| crate::runtime::iso_from_ms((now_ms as f64 + days * KIRO_DAY_MS) as i64));
        let mut window = json!({
            "productId":"kiro","kind":"billing","label":"Bonus","usedPercent":number_json((used / total * 100.0).clamp(0.0, 100.0)),
            "used":number_json(used),"limit":number_json(total)
        });
        if let Some(iso) = expiry_iso {
            window["resetsAt"] = json!(iso);
            window["boundaryKind"] = json!("expiry");
        }
        windows.push(window);
    }
    if let Some((credits, cost)) = parsed.overage
        && (credits.is_some() || cost.is_some())
    {
        windows.push(json!({
            "productId":"kiro","kind":"billing","label":"Overage","showMeter":false,
            "used":optional_number_json(credits),"remaining":optional_number_json(cost)
        }));
    }
    ProbeOutcome::Rows(vec![normalized_kiro_row(json!({
        "provider":"kiro","accountKey":hash_key(&["kiro","default"]),
        "accountLabel":kiro_plan_tier_label(&parsed.display_plan_name),"source":"cli","status":"ok",
        "updatedAt":updated_at,"windows":windows
    }))])
}

// ---------------------------------------------------------------------------
// Factory

const FACTORY_API_BASE_URL: &str = "https://api.factory.ai";
const FACTORY_APP_BASE_URL: &str = "https://app.factory.ai";
const FACTORY_FETCH_TIMEOUT_MS: u64 = 12_000;
const FACTORY_ENV_FILE_MAX_BYTES: u64 = 256 * 1024;

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constants above; this is not a user-facing override.
pub fn factory_registry(
    env: HashMap<String, String>,
    api_base: String,
    app_base: String,
) -> LimitsFetcherRegistry {
    factory_registry_with_timeout(env, api_base, app_base, FACTORY_FETCH_TIMEOUT_MS)
}

pub fn factory_registry_with_timeout(
    env: HashMap<String, String>,
    api_base: String,
    app_base: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let state = Arc::new(std::sync::Mutex::new(
        HashMap::<String, FactoryIdentity>::new(),
    ));
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let state = state.clone();
        let api_base = api_base.clone();
        let app_base = app_base.clone();
        Box::pin(async move {
            fetch_factory(
                request,
                context,
                env,
                http,
                api_base,
                app_base,
                fetch_timeout_ms,
                state,
            )
            .await
        })
    });
    registry_from_fetchers(vec![("factory", fetcher)])
}

#[derive(Clone, Default)]
struct FactoryIdentity {
    account_key: String,
    aliases: Vec<String>,
}

#[derive(Clone)]
struct FactoryFailure {
    http_status: Option<u16>,
}

fn factory_failure_status(error: &FactoryFailure) -> &'static str {
    match error.http_status {
        Some(401 | 403) => "unauthorized",
        Some(429) => "sourceRateLimited",
        _ => "unavailable",
    }
}

fn factory_home_dir(config: &Value, env: &HashMap<String, String>) -> std::path::PathBuf {
    if let Some(home) = config
        .get("homeDir")
        .and_then(Value::as_str)
        .filter(|home| !home.is_empty())
    {
        return std::path::PathBuf::from(home);
    }
    for key in ["HOME", "USERPROFILE"] {
        if let Some(value) = env.get(key).filter(|value| !value.is_empty()) {
            return std::path::PathBuf::from(value);
        }
    }
    #[cfg(windows)]
    {
        if let Some(value) = std::env::var_os("USERPROFILE") {
            return std::path::PathBuf::from(value);
        }
    }
    if let Some(value) = std::env::var_os("HOME") {
        return std::path::PathBuf::from(value);
    }
    std::path::PathBuf::new()
}

enum FactoryFileRead {
    Missing,
    Unavailable,
    Contents(String),
}

fn read_factory_env_file(home: &std::path::Path) -> FactoryFileRead {
    let path = home.join(".factory").join(".env");
    let open = || {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        options.open(&path)
    };
    let mut file = match open() {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return FactoryFileRead::Missing;
        }
        Err(_) => return FactoryFileRead::Unavailable,
    };
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(_) => return FactoryFileRead::Unavailable,
    };
    if !metadata.is_file() || metadata.len() > FACTORY_ENV_FILE_MAX_BYTES {
        return FactoryFileRead::Unavailable;
    }
    #[cfg(not(unix))]
    {
        match std::fs::symlink_metadata(&path) {
            Ok(link_metadata) if link_metadata.file_type().is_symlink() => {
                return FactoryFileRead::Unavailable;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return FactoryFileRead::Missing;
            }
            Err(_) => return FactoryFileRead::Unavailable,
            _ => {}
        }
    }
    let mut bytes = Vec::new();
    let read = std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut file, FACTORY_ENV_FILE_MAX_BYTES + 1),
        &mut bytes,
    );
    match read {
        Ok(_) if bytes.len() <= FACTORY_ENV_FILE_MAX_BYTES as usize => {
            FactoryFileRead::Contents(String::from_utf8_lossy(&bytes).into_owned())
        }
        _ => FactoryFileRead::Unavailable,
    }
}

fn factory_strip_inline_comment(value: &str) -> &str {
    let mut start = None;
    let mut previous_whitespace = false;
    for (index, char) in value.char_indices() {
        if char == '#' && previous_whitespace {
            // The whitespace belongs to the replaced `\s+#.*` run in JS.
            start = Some(value[..index].trim_end_matches(js_whitespace).len());
            break;
        }
        previous_whitespace = js_whitespace(char);
    }
    start.map_or(value, |end| &value[..end])
}

fn parse_factory_api_key(source: &str) -> Option<String> {
    for line in source.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut rest = line.trim_start_matches(js_whitespace);
        if let Some(after_export) = rest.strip_prefix("export") {
            let whitespace =
                after_export.len() - after_export.trim_start_matches(js_whitespace).len();
            if whitespace > 0 {
                rest = after_export.trim_start_matches(js_whitespace);
            }
        }
        let Some(after_name) = rest.strip_prefix("FACTORY_API_KEY") else {
            continue;
        };
        let after_space = after_name.trim_start_matches(js_whitespace);
        let Some(after_equals) = after_space.strip_prefix('=') else {
            continue;
        };
        let value = after_equals
            .trim_start_matches(js_whitespace)
            .trim_end_matches(js_whitespace);
        let value = clean_secret(Some(factory_strip_inline_comment(value)));
        if value.is_some() {
            return value;
        }
    }
    None
}

fn resolve_factory_automatic_api_key(
    env: &HashMap<String, String>,
    home: &std::path::Path,
) -> (String, &'static str) {
    if let Some(key) = clean_secret(env.get("FACTORY_API_KEY").map(String::as_str)) {
        return (key, "env");
    }
    if let FactoryFileRead::Contents(contents) = read_factory_env_file(home)
        && let Some(key) = parse_factory_api_key(&contents)
    {
        return (key, "droid-env");
    }
    (String::new(), "")
}

fn factory_env_api_key(
    config: &Value,
    env: &HashMap<String, String>,
    home: &std::path::Path,
) -> String {
    if let Some(key) = clean_secret(config.get("factoryApiKey").and_then(Value::as_str)) {
        return key;
    }
    resolve_factory_automatic_api_key(env, home).0
}

fn factory_number_or_null(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(_) => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        Value::String(text) if !trim_js(text).is_empty() => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        _ => None,
    }
}

fn factory_to_iso(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    let milliseconds = if value.is_number() {
        let number = jssemantics::to_number(value);
        if !number.is_finite() {
            return None;
        }
        let milliseconds = if number < 20_000_000_000.0 {
            number * 1000.0
        } else {
            number
        };
        if milliseconds.abs() > 8_640_000_000_000_000.0 {
            return None;
        }
        milliseconds.trunc() as i64
    } else {
        jssemantics::parse_lenient_date_ms(&jssemantics::string_convert(value))?
    };
    Some(crate::runtime::iso_from_ms(milliseconds))
}

fn factory_window(
    window: Option<&Value>,
    kind: &str,
    label: &str,
    window_minutes: Option<f64>,
    now_ms: f64,
    additional: bool,
    limit_id: &str,
) -> Option<Value> {
    let used_percent = factory_number_or_null(window.and_then(|window| window.get("usedPercent")))?;
    let seconds_remaining =
        factory_number_or_null(window.and_then(|window| window.get("secondsRemaining")));
    let raw_end = window.and_then(|window| window.get("windowEnd"));
    let numeric_end = raw_end.and_then(Value::as_str).and_then(|text| {
        let trimmed = trim_js(text);
        (!trimmed.is_empty()
            && trimmed
                .chars()
                .all(|char| char.is_ascii_digit() || char == '.')
            && trimmed.chars().filter(|char| *char == '.').count() <= 1
            && trimmed
                .chars()
                .next()
                .is_some_and(|char| char.is_ascii_digit())
            && trimmed
                .split('.')
                .all(|part| !part.is_empty() && part.chars().all(|char| char.is_ascii_digit())))
        .then(|| trimmed.parse::<f64>().ok())
        .flatten()
    });
    let window_end = if let Some(number) = numeric_end {
        factory_to_iso(Some(&number_json(number)))
    } else {
        factory_to_iso(raw_end)
    };
    let reset_from_remaining =
        seconds_remaining
            .filter(|seconds| *seconds > 0.0)
            .and_then(|seconds| {
                let milliseconds = now_ms + seconds * 1000.0;
                (milliseconds.is_finite() && milliseconds.abs() <= 8_640_000_000_000_000.0)
                    .then(|| crate::runtime::iso_from_ms(milliseconds.trunc() as i64))
            });
    let end_ms = window_end
        .as_deref()
        .and_then(jssemantics::parse_lenient_date_ms);
    let resets_at = reset_from_remaining.clone().or_else(|| {
        window_end
            .clone()
            .filter(|_| end_ms.is_some_and(|milliseconds| (milliseconds as f64) > now_ms))
    });
    let stale_expired = window_end.is_some()
        && reset_from_remaining.is_none()
        && seconds_remaining.is_none()
        && end_ms.is_some_and(|milliseconds| (milliseconds as f64) <= now_ms);
    let mut object = Map::new();
    object.insert(String::from("kind"), json!(kind));
    object.insert(String::from("label"), json!(label));
    object.insert(
        String::from("usedPercent"),
        number_json(if stale_expired {
            0.0
        } else {
            used_percent.clamp(0.0, 100.0)
        }),
    );
    if let Some(minutes) = window_minutes {
        object.insert(String::from("windowMinutes"), number_json(minutes));
    }
    if let Some(resets_at) = resets_at {
        object.insert(String::from("resetsAt"), json!(resets_at));
    }
    if additional {
        object.insert(String::from("additional"), json!(true));
    }
    if !limit_id.is_empty() {
        object.insert(String::from("limitId"), json!(limit_id));
    }
    Some(Value::Object(object))
}

fn append_factory_pool(
    windows: &mut Vec<Value>,
    pool: Option<&Value>,
    prefix: &str,
    additional: bool,
    now_ms: f64,
) {
    let Some(pool) = pool.filter(|pool| pool.is_object()) else {
        return;
    };
    if additional {
        let present = ["fiveHour", "weekly", "monthly"].iter().any(|field| {
            let entry = pool.get(*field);
            factory_number_or_null(entry.and_then(|entry| entry.get("usedPercent")))
                .is_some_and(|value| value > 0.0)
                || entry
                    .and_then(|entry| entry.get("windowEnd"))
                    .is_some_and(|v| !v.is_null())
                || entry
                    .and_then(|entry| entry.get("secondsRemaining"))
                    .is_some_and(|v| !v.is_null())
        });
        if !present {
            return;
        }
    }
    for (field, kind, plain_label, minutes, suffix) in [
        ("fiveHour", "session", "5-hour", Some(300.0), "5h"),
        ("weekly", "weekly", "Weekly", Some(10_080.0), "weekly"),
        ("monthly", "billing", "Monthly", None, "monthly"),
    ] {
        let label = if prefix.is_empty() {
            String::from(plain_label)
        } else {
            format!("{prefix} {plain_label}")
        };
        let limit_id = format!(
            "factory-{}{}",
            if prefix.is_empty() {
                String::new()
            } else {
                format!("{}-", prefix.to_lowercase())
            },
            suffix
        );
        if let Some(window) = factory_window(
            pool.get(field),
            kind,
            &label,
            minutes,
            now_ms,
            additional,
            &limit_id,
        ) {
            windows.push(window);
        }
    }
}

fn parse_factory_token_rate_limits(
    body: &Value,
    now_ms: f64,
) -> Option<(Vec<Value>, Option<Value>)> {
    if body.get("usesTokenRateLimitsBilling") != Some(&Value::Bool(true)) {
        return None;
    }
    let standard = body.get("limits").and_then(|limits| limits.get("standard"));
    if standard.is_none_or(|standard| !jssemantics::truthy(standard)) {
        return None;
    }
    let mut windows = Vec::new();
    append_factory_pool(&mut windows, standard, "", false, now_ms);
    append_factory_pool(
        &mut windows,
        body.get("limits").and_then(|limits| limits.get("core")),
        "Core",
        true,
        now_ms,
    );
    let balance = factory_number_or_null(body.get("extraUsageBalanceCents")).map(|cents| {
        json!({
            "amount": number_json((cents / 100.0).max(0.0)),
            "currency": "USD"
        })
    });
    Some((windows, balance))
}

fn factory_legacy_percent(bucket: Option<&Value>) -> Option<f64> {
    let used = factory_number_or_null(bucket.and_then(|bucket| bucket.get("userTokens")));
    let allowance = factory_number_or_null(bucket.and_then(|bucket| bucket.get("totalAllowance")));
    let ratio = factory_number_or_null(bucket.and_then(|bucket| bucket.get("usedRatio")));
    let allowance_reliable =
        allowance.is_some_and(|value| value > 0.0 && value <= 1_000_000_000_000.0);
    if ratio.is_some_and(|value| (-0.001..=1.001).contains(&value))
        && !(ratio == Some(0.0) && used.is_some_and(|value| value > 0.0) && allowance_reliable)
    {
        return Some((ratio? * 100.0).clamp(0.0, 100.0));
    }
    if allowance_reliable && let Some(used) = used {
        return Some((used / allowance? * 100.0).clamp(0.0, 100.0));
    }
    if !allowance_reliable && ratio.is_some_and(|value| (-0.1..=100.1).contains(&value)) {
        return Some((ratio?).clamp(0.0, 100.0));
    }
    None
}

fn parse_factory_legacy_usage(body: &Value) -> (Vec<Value>, Option<Value>) {
    let Some(usage) = body.get("usage").filter(|usage| usage.is_object()) else {
        return (Vec::new(), None);
    };
    let resets_at = factory_to_iso(usage.get("endDate"));
    let mut windows = Vec::new();
    for (field, label, limit_id) in [
        ("standard", "Standard", "factory-standard"),
        ("premium", "Premium", "factory-premium"),
    ] {
        let bucket = usage.get(field);
        let Some(used_percent) = factory_legacy_percent(bucket) else {
            continue;
        };
        let used = factory_number_or_null(bucket.and_then(|bucket| bucket.get("userTokens")));
        let limit = factory_number_or_null(bucket.and_then(|bucket| bucket.get("totalAllowance")));
        let mut object = Map::new();
        object.insert(String::from("kind"), json!("billing"));
        object.insert(String::from("label"), json!(label));
        object.insert(String::from("limitId"), json!(limit_id));
        object.insert(String::from("usedPercent"), number_json(used_percent));
        if let Some(used) = used {
            object.insert(String::from("used"), number_json(used.max(0.0)));
        }
        if limit.is_some_and(|value| value > 0.0 && value <= 1_000_000_000_000.0) {
            object.insert(String::from("limit"), number_json(limit.unwrap_or(0.0)));
        }
        if let Some(resets_at) = &resets_at {
            object.insert(String::from("resetsAt"), json!(resets_at));
        }
        windows.push(Value::Object(object));
    }
    (windows, None)
}

fn factory_js_string(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if !jssemantics::truthy(value) {
        return String::new();
    }
    jssemantics::string_convert(value)
}

fn factory_trimmed_js_string(value: Option<&Value>) -> String {
    trim_js(&factory_js_string(value)).to_string()
}

fn factory_user_id(auth_body: &Value) -> String {
    let profile = auth_body.get("userProfile");
    let direct = factory_trimmed_js_string(profile.and_then(|profile| profile.get("id")));
    if !direct.is_empty() {
        return direct;
    }
    factory_trimmed_js_string(
        profile
            .and_then(|profile| profile.get("workosUser"))
            .and_then(|user| user.get("id")),
    )
}

fn factory_identity(
    auth_body: &Value,
    api_key: &str,
    fallback_user_id: &str,
) -> Map<String, Value> {
    let profile = auth_body.get("userProfile");
    let direct_id = factory_trimmed_js_string(profile.and_then(|profile| profile.get("id")));
    let workos_id = factory_trimmed_js_string(
        profile
            .and_then(|profile| profile.get("workosUser"))
            .and_then(|user| user.get("id")),
    );
    let user_id = if !direct_id.is_empty() {
        direct_id
    } else if !workos_id.is_empty() {
        workos_id
    } else {
        String::from(fallback_user_id)
    };
    let organization = auth_body.get("organization");
    let plan = organization
        .and_then(|organization| organization.get("subscription"))
        .and_then(|subscription| subscription.get("orbSubscription"))
        .and_then(|subscription| subscription.get("plan"))
        .and_then(|plan| plan.get("name"))
        .map(|value| factory_js_string(Some(value)))
        .unwrap_or_default();
    let tier = organization
        .and_then(|organization| organization.get("subscription"))
        .and_then(|subscription| subscription.get("factoryTier"))
        .map(|value| factory_js_string(Some(value)))
        .unwrap_or_default();
    let plan_label = plan_label_from_parts(&[&plan, &tier]);
    let mut identity = Map::new();
    identity.insert(
        String::from("accountKey"),
        json!(hash_key(&[
            "factory",
            if user_id.is_empty() {
                api_key
            } else {
                &user_id
            }
        ])),
    );
    identity.insert(
        String::from("accountEmail"),
        json!(
            profile
                .and_then(|profile| profile.get("email"))
                .or_else(|| {
                    profile
                        .and_then(|profile| profile.get("workosUser"))
                        .and_then(|user| user.get("email"))
                })
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
        ),
    );
    identity.insert(
        String::from("accountName"),
        json!(
            organization
                .and_then(|organization| organization.get("name"))
                .or_else(|| organization.and_then(|organization| organization.get("fullName")))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
        ),
    );
    identity.insert(String::from("planLabel"), json!(plan_label.clone()));
    identity.insert(String::from("accountLabel"), json!(plan_label));
    identity
}

fn encode_uri_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        let char = *byte as char;
        if char.is_ascii_alphanumeric() || "-_.!~*'()".contains(char) {
            out.push(char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

async fn factory_get_json(
    http: &ProbeHttp,
    url: &str,
    token: &str,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, FactoryFailure> {
    if context.cancel.is_cancelled() {
        return Err(FactoryFailure { http_status: None });
    }
    let headers = [
        ("authorization", format!("Bearer {token}")),
        ("accept", String::from("application/json")),
        ("content-type", String::from("application/json")),
        ("origin", String::from(FACTORY_APP_BASE_URL)),
        ("referer", format!("{FACTORY_APP_BASE_URL}/")),
        ("x-factory-client", String::from("web-app")),
    ];
    let result = tokio::time::timeout(
        tokio::time::Duration::from_millis(timeout_ms),
        http.get_json(url, &headers, context),
    )
    .await;
    match result {
        Ok(Ok(body)) => Ok(body),
        Ok(Err(HttpFailure::Status(status))) => Err(FactoryFailure {
            http_status: Some(status),
        }),
        Ok(Err(HttpFailure::Transport)) | Err(_) => Err(FactoryFailure { http_status: None }),
    }
}

fn remember_factory_error(
    error: &FactoryFailure,
    auth_error: &mut Option<FactoryFailure>,
    rate_limit_error: &mut Option<FactoryFailure>,
) {
    match error.http_status {
        Some(429) if rate_limit_error.is_none() => *rate_limit_error = Some(error.clone()),
        Some(401 | 403) if auth_error.is_none() => *auth_error = Some(error.clone()),
        _ => {}
    }
}

fn normalized_factory_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed factory row must normalize")
}

fn finish_factory_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("factory"));
            }
        }
    }
    row
}

fn factory_error_row(status: &str, updated_at: &str, account_key: &str) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("factory"));
    if !account_key.is_empty() {
        input.insert(String::from("accountKey"), json!(account_key));
    }
    input.insert(String::from("status"), json!(status));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), json!([]));
    finish_factory_row(normalized_factory_row(Value::Object(input)))
}

async fn fetch_factory_with_token(
    token: &str,
    context: &ProbeContext,
    http: &ProbeHttp,
    api_base: &str,
    app_base: &str,
    timeout_ms: u64,
    updated_at: &str,
) -> Result<Value, FactoryFailure> {
    let now_ms = wall_now_ms();
    let mut last_error = None;
    let mut auth_error = None;
    let mut rate_limit_error = None;
    for base_url in [api_base, app_base] {
        let auth_url = format!("{base_url}/api/app/auth/me");
        let auth_body = match factory_get_json(http, &auth_url, token, context, timeout_ms).await {
            Ok(body) => body,
            Err(error) => {
                remember_factory_error(&error, &mut auth_error, &mut rate_limit_error);
                last_error = Some(error);
                continue;
            }
        };
        let limits_url = format!("{api_base}/api/billing/limits");
        let limits_body =
            match factory_get_json(http, &limits_url, token, context, timeout_ms).await {
                Ok(body) => Some(body),
                Err(error) => {
                    remember_factory_error(&error, &mut auth_error, &mut rate_limit_error);
                    let _ = error;
                    None
                }
            };
        let mut usage = limits_body
            .as_ref()
            .and_then(|body| parse_factory_token_rate_limits(body, now_ms));
        let mut usage_user_id = String::new();
        if usage.is_none() {
            let user_id = factory_user_id(&auth_body);
            let legacy_url = format!(
                "{base_url}/api/organization/subscription/usage?useCache=true{}",
                if user_id.is_empty() {
                    String::new()
                } else {
                    format!("&userId={}", encode_uri_component(&user_id))
                }
            );
            let legacy_body =
                match factory_get_json(http, &legacy_url, token, context, timeout_ms).await {
                    Ok(body) => body,
                    Err(error) => {
                        remember_factory_error(&error, &mut auth_error, &mut rate_limit_error);
                        last_error = Some(error);
                        continue;
                    }
                };
            usage = Some(parse_factory_legacy_usage(&legacy_body));
            usage_user_id = legacy_body
                .get("userId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_string();
        }
        let Some((windows, balance)) = usage else {
            continue;
        };
        if windows.is_empty() && balance.is_none() && rate_limit_error.is_some() {
            last_error = rate_limit_error.clone();
            continue;
        }
        let mut input = factory_identity(&auth_body, token, &usage_user_id);
        input.insert(String::from("provider"), json!("factory"));
        input.insert(String::from("source"), json!("api"));
        input.insert(
            String::from("status"),
            json!(if !windows.is_empty() || balance.is_some() {
                "ok"
            } else {
                "unavailable"
            }),
        );
        input.insert(String::from("updatedAt"), json!(updated_at));
        input.insert(String::from("windows"), Value::Array(windows));
        if let Some(balance) = balance {
            input.insert(String::from("balance"), balance);
        }
        return Ok(finish_factory_row(normalized_factory_row(Value::Object(
            input,
        ))));
    }
    Err(rate_limit_error
        .or(auth_error)
        .or(last_error)
        .unwrap_or(FactoryFailure { http_status: None }))
}

fn factory_values_fingerprint(values: &[(String, String)]) -> String {
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    let serialized = serde_json::to_string(&sorted).unwrap_or_else(|_| String::from("[]"));
    hash_key(&[&serialized])
}

fn factory_state_key(namespace: &str, fingerprint: &str) -> String {
    format!("account-slot:factory:{namespace}:{fingerprint}")
}

struct FactoryAccount {
    id: String,
    values: Option<HashMap<String, String>>,
    provisional: String,
    account_key: String,
    aliases: Vec<String>,
    known: bool,
    discovered: bool,
    discovery_status: Option<&'static str>,
    fingerprint: String,
}

#[allow(clippy::too_many_arguments)]
fn describe_factory_account(
    id: String,
    values: Option<HashMap<String, String>>,
    stored_key: String,
    fingerprint_values: Vec<(String, String)>,
    state: &std::sync::Mutex<HashMap<String, FactoryIdentity>>,
    previous_keys: &HashSet<String>,
    discovered: bool,
    discovery_status: Option<&'static str>,
) -> FactoryAccount {
    let namespace = if values.is_some() {
        format!("slot:{id}")
    } else {
        String::from("default")
    };
    let provisional = hash_key(&["factory", "account-slot", &namespace]);
    let fingerprint = factory_values_fingerprint(&fingerprint_values);
    let state_key = factory_state_key(&namespace, &fingerprint);
    let remembered = state.lock().unwrap().get(&state_key).cloned();
    let (account_key, aliases, known) = if let Some(identity) = remembered {
        (identity.account_key, identity.aliases, true)
    } else if !stored_key.is_empty() {
        (stored_key, Vec::new(), true)
    } else if previous_keys.contains(&provisional) {
        (provisional.clone(), Vec::new(), true)
    } else {
        (provisional.clone(), Vec::new(), false)
    };
    FactoryAccount {
        id,
        values,
        provisional,
        account_key,
        aliases,
        known,
        discovered,
        discovery_status,
        fingerprint,
    }
}

fn factory_default_value(config: &Value, env: &HashMap<String, String>) -> String {
    if let Some(value) = config.get("factoryApiKey").and_then(Value::as_str)
        && !value.is_empty()
    {
        return String::from(value);
    }
    clean_secret(env.get("FACTORY_API_KEY").map(String::as_str)).unwrap_or_default()
}

fn factory_reports_key(row: &Value, key: &str) -> bool {
    row.get("accountKey").and_then(Value::as_str) == Some(key)
        || row
            .get("accountKeyAliases")
            .and_then(Value::as_array)
            .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(key)))
}

fn factory_scope_check(config: &Value, scope_key: &str) -> (bool, bool) {
    let held = config
        .get("previousLimits")
        .and_then(|limits| limits.get("providers"))
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("provider").and_then(Value::as_str) == Some("factory")
                    && factory_reports_key(row, scope_key)
            })
        });
    (true, held)
}

fn factory_answers_scope(row: &Value, scope_key: &str, keyless: bool) -> bool {
    let account_key = row
        .get("accountKey")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if account_key.is_empty() {
        keyless
    } else {
        factory_reports_key(row, scope_key)
    }
}

fn factory_accounts(
    config: &Value,
    env: &HashMap<String, String>,
    home: &std::path::Path,
    state: &std::sync::Mutex<HashMap<String, FactoryIdentity>>,
) -> (Vec<FactoryAccount>, bool) {
    let previous_keys: HashSet<String> = config
        .get("previousLimits")
        .and_then(|limits| limits.get("providers"))
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|row| row.get("provider").and_then(Value::as_str) == Some("factory"))
                .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
                .filter(|key| !key.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let mut accounts = Vec::new();
    let mut discovery_failed = false;
    match read_factory_env_file(home) {
        FactoryFileRead::Missing => {}
        FactoryFileRead::Unavailable => discovery_failed = true,
        FactoryFileRead::Contents(contents) => {
            if let Some(key) = parse_factory_api_key(&contents) {
                let mut values = HashMap::new();
                values.insert(String::from("factoryApiKey"), key.clone());
                let pairs = vec![(String::from("factoryApiKey"), key.clone())];
                let fingerprint = factory_values_fingerprint(&pairs);
                let stored = hash_key(&["factory", &key]);
                accounts.push(describe_factory_account(
                    format!("discovered-{fingerprint}"),
                    Some(values),
                    stored,
                    pairs,
                    state,
                    &previous_keys,
                    true,
                    None,
                ));
            }
        }
    }
    let default_value = factory_default_value(config, env);
    if !default_value.is_empty() {
        accounts.push(describe_factory_account(
            String::from("environment"),
            None,
            String::new(),
            vec![(String::from("factoryApiKey"), default_value.clone())],
            state,
            &previous_keys,
            false,
            None,
        ));
    }
    if discovery_failed {
        // Headless collection has no persisted ambient metadata. The flag still
        // suppresses retirement of previously accepted app rows below.
    }
    (accounts, discovery_failed)
}

fn factory_scoped_accounts(
    accounts: Vec<FactoryAccount>,
    scope_key: &str,
    check_keyless: bool,
) -> (Vec<FactoryAccount>, bool, bool) {
    if let Some(index) = accounts
        .iter()
        .position(|account| account.provisional == scope_key)
    {
        return (
            vec![accounts[index].clone_account()],
            check_keyless,
            check_keyless,
        );
    }
    if let Some(index) = accounts
        .iter()
        .position(|account| account.account_key == scope_key)
    {
        return (vec![accounts[index].clone_account()], check_keyless, false);
    }
    if let Some(index) = accounts
        .iter()
        .position(|account| account.aliases.iter().any(|alias| alias == scope_key))
    {
        return (vec![accounts[index].clone_account()], false, false);
    }
    (
        accounts
            .into_iter()
            .filter(|account| account.values.is_none() && !account.known)
            .collect(),
        check_keyless,
        false,
    )
}

impl FactoryAccount {
    fn clone_account(&self) -> Self {
        Self {
            id: self.id.clone(),
            values: self.values.clone(),
            provisional: self.provisional.clone(),
            account_key: self.account_key.clone(),
            aliases: self.aliases.clone(),
            known: self.known,
            discovered: self.discovered,
            discovery_status: self.discovery_status,
            fingerprint: self.fingerprint.clone(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_factory_account(
    account: &FactoryAccount,
    config: &Value,
    env: &HashMap<String, String>,
    context: &ProbeContext,
    http: &ProbeHttp,
    api_base: &str,
    app_base: &str,
    timeout_ms: u64,
    updated_at: &str,
    home: &std::path::Path,
) -> Result<Vec<Value>, FactoryFailure> {
    if let Some(status) = account.discovery_status {
        return Ok(vec![factory_error_row(
            status,
            updated_at,
            &account.account_key,
        )]);
    }
    let mut account_config = config.clone();
    if let Some(object) = account_config.as_object_mut() {
        object.remove("factoryAmbientAccounts");
        object.remove("factoryAccountSlots");
        if let Some(values) = &account.values {
            object.insert(String::from("factoryApiKey"), Value::Null);
            for (key, value) in values {
                object.insert(key.clone(), json!(value));
            }
        }
    }
    let key = factory_env_api_key(&account_config, env, home);
    if key.is_empty() {
        return Ok(vec![factory_error_row("notConfigured", updated_at, "")]);
    }
    fetch_factory_with_token(
        &key, context, http, api_base, app_base, timeout_ms, updated_at,
    )
    .await
    .map(|row| vec![row])
}

#[allow(clippy::too_many_arguments)]
async fn fetch_factory(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    api_base: String,
    app_base: String,
    timeout_ms: u64,
    state: Arc<std::sync::Mutex<HashMap<String, FactoryIdentity>>>,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let home = factory_home_dir(&request.config, &env);
    let (accounts, discovery_failed) = factory_accounts(&request.config, &env, &home, &state);
    let scope = request.config.get("limitRefreshScope");
    let scope_key = scope
        .filter(|scope| {
            scope.get("provider").and_then(Value::as_str) == Some("factory")
                && scope
                    .get("accountKey")
                    .and_then(Value::as_str)
                    .is_some_and(|key| !key.is_empty())
        })
        .and_then(|scope| scope.get("accountKey"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let (_has_scope, keyless) = if scope_key.is_empty() {
        (false, false)
    } else {
        factory_scope_check(&request.config, &scope_key)
    };
    let (accounts, scope_keyless, scope_filter_disabled) = if scope_key.is_empty() {
        (accounts, false, false)
    } else {
        factory_scoped_accounts(accounts, &scope_key, keyless)
    };

    let mut answered = Vec::new();
    let mut successful: HashMap<String, Vec<Value>> = HashMap::new();
    let mut complete = true;
    for account in &accounts {
        if context.cancel.is_cancelled() {
            complete = false;
            break;
        }
        let key = if account.values.is_some() {
            account
                .values
                .as_ref()
                .and_then(|values| values.get("factoryApiKey"))
                .cloned()
                .unwrap_or_default()
        } else {
            factory_default_value(&request.config, &env)
        };
        let fingerprint = if account.values.is_some() {
            account.fingerprint.clone()
        } else {
            factory_values_fingerprint(&[(String::from("factoryApiKey"), key)])
        };
        let mut answers = if let Some(cached) = successful.get(&fingerprint) {
            cached.clone()
        } else {
            match fetch_factory_account(
                account,
                &request.config,
                &env,
                &context,
                &http,
                &api_base,
                &app_base,
                timeout_ms,
                &updated_at,
                &home,
            )
            .await
            {
                Ok(rows) => rows,
                Err(error) => vec![factory_error_row(
                    factory_failure_status(&error),
                    &updated_at,
                    "",
                )],
            }
        };
        if !scope_key.is_empty() && !scope_filter_disabled {
            answers.retain(|row| factory_answers_scope(row, &scope_key, scope_keyless));
        }
        if answers
            .iter()
            .any(|row| row.get("status").and_then(Value::as_str) == Some("ok"))
        {
            successful.insert(fingerprint, answers.clone());
        }
        if answers.is_empty() && !scope_key.is_empty() && !scope_keyless {
            continue;
        }
        if answers.is_empty() {
            answers.push(factory_error_row("unavailable", &updated_at, ""));
        }
        for row in answers {
            let mut row = row;
            if account.discovered
                && let Some(object) = row.as_object_mut()
            {
                object.insert(String::from("sourceDetail"), json!("app"));
            }
            let account_key = if !scope_key.is_empty() {
                scope_key.clone()
            } else {
                row.get("accountKey")
                    .and_then(Value::as_str)
                    .filter(|key| !key.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| account.account_key.clone())
            };
            let moved = account.known && account_key != account.account_key;
            answered.push((account.clone_account(), row, account_key, moved));
        }
    }
    if context.cancel.is_cancelled() {
        complete = false;
    }

    let live: HashSet<String> = answered
        .iter()
        .map(|(_, _, account_key, _)| account_key.clone())
        .collect();
    let mut rows: Vec<Value> = Vec::new();
    let mut emitted: HashMap<String, usize> = HashMap::new();
    for (account, row, account_key, moved) in &answered {
        let mut aliases = account.aliases.clone();
        if *moved && !aliases.contains(&account.account_key) {
            aliases.push(account.account_key.clone());
        }
        aliases = aliases
            .into_iter()
            .filter(|alias| !live.contains(alias))
            .fold(Vec::new(), |mut out, alias| {
                if !out.contains(&alias) {
                    out.push(alias);
                }
                out
            });
        if aliases.len() > 8 {
            aliases = aliases.split_off(aliases.len() - 8);
        }
        if scope_key.is_empty() && complete {
            let namespace = if account.values.is_some() {
                format!("slot:{}", account.id)
            } else {
                String::from("default")
            };
            let value_pairs: Vec<(String, String)> = account
                .values
                .as_ref()
                .map(|values| {
                    values
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect()
                })
                .unwrap_or_else(|| {
                    vec![(
                        String::from("factoryApiKey"),
                        factory_default_value(&request.config, &env),
                    )]
                });
            let fingerprint = factory_values_fingerprint(&value_pairs);
            state.lock().unwrap().insert(
                factory_state_key(&namespace, &fingerprint),
                FactoryIdentity {
                    account_key: account_key.clone(),
                    aliases: aliases.clone(),
                },
            );
        }
        let mut emit = row.clone();
        if let Some(object) = emit.as_object_mut() {
            object.insert(String::from("accountKey"), json!(account_key));
            object.remove("accountKeyAliases");
            if !aliases.is_empty() {
                object.insert(
                    String::from("accountKeyAliases"),
                    Value::Array(aliases.iter().map(|alias| json!(alias)).collect()),
                );
            }
        }
        emit = finish_factory_row(normalized_factory_row(emit));
        let row_key = account_key.clone();
        if let Some(index) = emitted.get(&row_key).copied().or_else(|| {
            rows.iter().position(|existing| {
                factory_reports_key(existing, &row_key)
                    || existing
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .is_some_and(|existing_key| factory_reports_key(&emit, existing_key))
            })
        }) {
            let keep_new = rows[index].get("status").and_then(Value::as_str) != Some("ok")
                && emit.get("status").and_then(Value::as_str) == Some("ok");
            let (kept, dropped) = if keep_new {
                (emit.clone(), rows[index].clone())
            } else {
                (rows[index].clone(), emit.clone())
            };
            let mut kept_aliases: Vec<String> = kept
                .get("accountKeyAliases")
                .and_then(Value::as_array)
                .map(|aliases| {
                    aliases
                        .iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(dropped_key) = dropped.get("accountKey").and_then(Value::as_str)
                && dropped_key
                    != kept
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                && !kept_aliases.iter().any(|alias| alias == dropped_key)
            {
                kept_aliases.push(String::from(dropped_key));
            }
            if let Some(dropped_aliases) =
                dropped.get("accountKeyAliases").and_then(Value::as_array)
            {
                for alias in dropped_aliases.iter().filter_map(Value::as_str) {
                    if !kept_aliases.iter().any(|seen| seen == alias) {
                        kept_aliases.push(String::from(alias));
                    }
                }
            }
            let kept_key = kept
                .get("accountKey")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            kept_aliases.retain(|alias| alias != &kept_key);
            if kept_aliases.len() > 8 {
                kept_aliases = kept_aliases.split_off(kept_aliases.len() - 8);
            }
            let mut replacement = kept;
            if let Some(object) = replacement.as_object_mut() {
                object.remove("accountKeyAliases");
                if !kept_aliases.is_empty() {
                    object.insert(
                        String::from("accountKeyAliases"),
                        Value::Array(kept_aliases.iter().map(|alias| json!(alias)).collect()),
                    );
                }
            }
            rows[index] = finish_factory_row(normalized_factory_row(replacement));
        } else {
            emitted.insert(row_key, rows.len());
            rows.push(emit);
        }
    }

    if scope_key.is_empty() && complete {
        let previous_rows: Vec<Value> = request
            .config
            .get("previousLimits")
            .and_then(|limits| limits.get("providers"))
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter(|row| {
                        row.get("provider").and_then(Value::as_str) == Some("factory")
                            && row
                                .get("accountKey")
                                .and_then(Value::as_str)
                                .is_some_and(|key| !key.is_empty())
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let emitted_keys: HashSet<String> = rows
            .iter()
            .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
            .map(String::from)
            .collect();
        let previous_app_keys: HashSet<String> = previous_rows
            .iter()
            .filter(|row| row.get("sourceDetail").and_then(Value::as_str) == Some("app"))
            .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
            .map(String::from)
            .collect();
        let unresolved_discovery = answered.iter().any(|(account, row, account_key, _)| {
            account.discovered
                && row.get("status").and_then(Value::as_str) != Some("ok")
                && !previous_rows.iter().any(|previous| {
                    previous.get("accountKey").and_then(Value::as_str) == Some(account_key.as_str())
                        && (previous.get("status").and_then(Value::as_str) == Some("ok")
                            || previous
                                .get("windows")
                                .and_then(Value::as_array)
                                .is_some_and(|windows| !windows.is_empty()))
                })
        });
        for previous in previous_rows {
            let Some(key) = previous.get("accountKey").and_then(Value::as_str) else {
                continue;
            };
            let app_reading = previous_app_keys.contains(key);
            if !emitted_keys.contains(key)
                && !(app_reading && (discovery_failed || unresolved_discovery))
            {
                rows.push(json!({
                    "provider": "factory",
                    "accountKey": key,
                    "removed": true
                }));
            }
        }
    }
    ProbeOutcome::Rows(rows)
}

const HARK_SUMMARY_URL: &str = "https://hark.com/api/billing/summary";
const HARK_FETCH_TIMEOUT_MS: u64 = 12_000;
const HARK_COOKIE_NAME: &str = "__Secure-hark.session_token";

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant above; this is not a user-facing override.
pub fn hark_registry(env: HashMap<String, String>, summary_url: String) -> LimitsFetcherRegistry {
    hark_registry_with_timeout(env, summary_url, HARK_FETCH_TIMEOUT_MS)
}

pub fn hark_registry_with_timeout(
    env: HashMap<String, String>,
    summary_url: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let state = Arc::new(std::sync::Mutex::new(HashMap::<String, HarkIdentity>::new()));
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let state = state.clone();
        let summary_url = summary_url.clone();
        Box::pin(async move {
            fetch_hark(
                request,
                context,
                env,
                http,
                summary_url,
                fetch_timeout_ms,
                state,
            )
            .await
        })
    });
    registry_from_fetchers(vec![("hark", fetcher)])
}

fn hark_decode_uri_component(text: &str) -> Option<String> {
    let input = text.as_bytes();
    let mut output = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        if input[index] != b'%' {
            output.push(input[index]);
            index += 1;
            continue;
        }
        if index + 2 >= input.len() {
            return None;
        }
        let hex = std::str::from_utf8(&input[index + 1..index + 3]).ok()?;
        let byte = u8::from_str_radix(hex, 16).ok()?;
        output.push(byte);
        index += 3;
    }
    String::from_utf8(output).ok()
}

fn hark_has_cookie_control(text: &str) -> bool {
    text.chars()
        .any(|char| char <= '\u{1f}' || char == '\u{7f}')
}

fn hark_has_session_control(text: &str) -> bool {
    hark_has_cookie_control(text) || text.contains(';')
}

fn hark_valid_session_shape(decoded: &str) -> bool {
    let Some((first, second)) = decoded.split_once('.') else {
        return false;
    };
    if !(16..=128).contains(&first.len()) || !first.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return false;
    }
    let padding = second
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'=')
        .count();
    if padding > 2 || second[..second.len() - padding].contains('=') {
        return false;
    }
    let body = &second[..second.len() - padding];
    (16..=256).contains(&body.len())
        && body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'_' | b'-'))
}

fn accept_hark_session_token(token: &str) -> String {
    let value = trim_js(token);
    if value.is_empty() || hark_has_session_control(value) {
        return String::new();
    }
    let Some(decoded) = hark_decode_uri_component(value) else {
        return String::new();
    };
    if decoded.is_empty()
        || hark_has_session_control(&decoded)
        || !hark_valid_session_shape(&decoded)
    {
        return String::new();
    }
    String::from(value)
}

fn hark_cookie_pair_value(segment: &str) -> Option<&str> {
    let segment = segment.trim_start_matches(js_whitespace);
    if !segment
        .get(..HARK_COOKIE_NAME.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(HARK_COOKIE_NAME))
    {
        return None;
    }
    let mut index = HARK_COOKIE_NAME.len();
    while let Some(char) = segment[index..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    if !segment[index..].starts_with('=') {
        return None;
    }
    index += 1;
    while let Some(char) = segment[index..].chars().next() {
        if !js_whitespace(char) {
            break;
        }
        index += char.len_utf8();
    }
    Some(&segment[index..])
}

fn normalize_hark_session_token_value(value: &Value) -> String {
    let raw = clean_secret(value.as_str()).unwrap_or_default();
    let raw = strip_cookie_prefix(&raw);
    if raw.is_empty() || hark_has_cookie_control(raw) {
        return String::new();
    }
    for segment in raw.split(';') {
        if let Some(candidate) = hark_cookie_pair_value(segment) {
            return accept_hark_session_token(candidate);
        }
    }
    if raw.contains(';') {
        return String::new();
    }
    accept_hark_session_token(raw)
}

fn hark_env_value<'a>(env: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    if let Some(value) = env.get(name) {
        return Some(value);
    }
    let mut keys: Vec<&String> = env
        .keys()
        .filter(|key| key.eq_ignore_ascii_case(name))
        .collect();
    keys.sort();
    keys.first()
        .and_then(|key| env.get(*key).map(String::as_str))
}

fn hark_env_cookie(env: &HashMap<String, String>) -> Option<String> {
    for name in ["TOKEN_MONITOR_HARK_COOKIE", "HARK_COOKIE"] {
        if let Some(value) = hark_env_value(env, name).filter(|value| !value.is_empty()) {
            return Some(String::from(value));
        }
    }
    None
}

fn hark_raw_cookie(config: &Value, env: &HashMap<String, String>) -> Option<Value> {
    if let Some(value) = config
        .get("harkCookie")
        .filter(|value| jssemantics::truthy(value))
    {
        return Some(value.clone());
    }
    hark_env_cookie(env).map(Value::String)
}

fn hark_cookie(config: &Value, env: &HashMap<String, String>) -> String {
    hark_raw_cookie(config, env)
        .map(|value| normalize_hark_session_token_value(&value))
        .unwrap_or_default()
}

fn hark_home_dir(config: &Value, env: &HashMap<String, String>) -> std::path::PathBuf {
    if let Some(home) = config
        .get("homeDir")
        .and_then(Value::as_str)
        .filter(|home| !home.is_empty())
    {
        return std::path::PathBuf::from(home);
    }
    for key in ["HOME", "USERPROFILE"] {
        if let Some(value) = env.get(key).filter(|value| !value.is_empty()) {
            return std::path::PathBuf::from(value);
        }
    }
    if let Some(value) = std::env::var_os("HOME") {
        return std::path::PathBuf::from(value);
    }
    std::path::PathBuf::new()
}

fn hark_read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn hark_read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

struct HarkBinaryCookie {
    domain: String,
    name: String,
    value: String,
}

fn hark_cookie_cstring(record: &[u8], offset: usize) -> Result<String, ()> {
    if offset < 32 || offset >= record.len() {
        return Err(());
    }
    let Some(end) = record[offset..].iter().position(|byte| *byte == 0) else {
        return Err(());
    };
    Ok(String::from_utf8_lossy(&record[offset..offset + end]).into_owned())
}

fn read_hark_binary_cookies(bytes: &[u8]) -> Result<Vec<HarkBinaryCookie>, ()> {
    if bytes.len() < 8 || &bytes[..4] != b"cook" {
        return Err(());
    }
    let page_count = hark_read_u32_be(bytes, 4).ok_or(())? as usize;
    let header_bytes = 8usize
        .checked_add(page_count.checked_mul(4).ok_or(())?)
        .ok_or(())?;
    if page_count == 0 || header_bytes > bytes.len() {
        return Err(());
    }
    let mut cookies = Vec::new();
    let mut page_offset = header_bytes;
    for page_index in 0..page_count {
        let page_size = hark_read_u32_be(bytes, 8 + page_index * 4).ok_or(())? as usize;
        if page_size < 8 || page_offset.checked_add(page_size).ok_or(())? > bytes.len() {
            return Err(());
        }
        let page = &bytes[page_offset..page_offset + page_size];
        page_offset += page_size;
        let count = hark_read_u32_le(page, 4).ok_or(())? as usize;
        if 8usize
            .checked_add(count.checked_mul(4).ok_or(())?)
            .ok_or(())?
            > page.len()
        {
            return Err(());
        }
        for cookie_index in 0..count {
            let record_offset = hark_read_u32_le(page, 8 + cookie_index * 4).ok_or(())? as usize;
            if record_offset < 8 + count * 4
                || record_offset.checked_add(32).ok_or(())? > page.len()
            {
                return Err(());
            }
            let record_size = hark_read_u32_le(page, record_offset).ok_or(())? as usize;
            if record_size < 32 || record_offset.checked_add(record_size).ok_or(())? > page.len() {
                return Err(());
            }
            let record = &page[record_offset..record_offset + record_size];
            let domain_offset = hark_read_u32_le(record, 16).ok_or(())? as usize;
            let name_offset = hark_read_u32_le(record, 20).ok_or(())? as usize;
            let path_offset = hark_read_u32_le(record, 24).ok_or(())? as usize;
            let value_offset = hark_read_u32_le(record, 28).ok_or(())? as usize;
            let _path = hark_cookie_cstring(record, path_offset)?;
            cookies.push(HarkBinaryCookie {
                domain: hark_cookie_cstring(record, domain_offset)?,
                name: hark_cookie_cstring(record, name_offset)?,
                value: hark_cookie_cstring(record, value_offset)?,
            });
        }
    }
    Ok(cookies)
}
struct HarkDesktopDiscovery {
    tokens: Vec<String>,
    failed: bool,
}

fn read_hark_desktop_sessions(home: &std::path::Path) -> HarkDesktopDiscovery {
    if !cfg!(target_os = "macos") {
        return HarkDesktopDiscovery {
            tokens: Vec::new(),
            failed: false,
        };
    }
    let path = home
        .join("Library")
        .join("HTTPStorages")
        .join("com.harklabs.hark.mac.binarycookies");
    let is_file = match std::fs::metadata(&path) {
        Ok(metadata) => metadata.is_file(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return HarkDesktopDiscovery {
                tokens: Vec::new(),
                failed: false,
            };
        }
        Err(_) => {
            return HarkDesktopDiscovery {
                tokens: Vec::new(),
                failed: true,
            };
        }
    };
    if !is_file {
        return HarkDesktopDiscovery {
            tokens: Vec::new(),
            failed: false,
        };
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => {
            return HarkDesktopDiscovery {
                tokens: Vec::new(),
                failed: true,
            };
        }
    };
    match read_hark_binary_cookies(&bytes) {
        Ok(cookies) => HarkDesktopDiscovery {
            tokens: cookies
                .into_iter()
                .filter(|cookie| {
                    cookie.name == HARK_COOKIE_NAME
                        && (cookie.domain == "hark.com" || cookie.domain == ".hark.com")
                })
                .map(|cookie| cookie.value)
                .take(1)
                .collect(),
            failed: false,
        },
        Err(()) => HarkDesktopDiscovery {
            tokens: Vec::new(),
            failed: true,
        },
    }
}
fn hark_number_or_null(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(_)) => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        Some(Value::String(text)) if !trim_js(text).is_empty() => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        _ => None,
    }
}

fn hark_to_iso(value: Option<&Value>) -> Option<String> {
    zai_to_iso(value)
}

fn hark_window(
    kind: &str,
    label: &str,
    used: Option<&Value>,
    limit: Option<&Value>,
    resets_at: Option<&Value>,
) -> Result<Option<Value>, ()> {
    let Some(ceiling) = hark_number_or_null(limit) else {
        return Ok(None);
    };
    if ceiling <= 0.0 {
        return Ok(None);
    }
    let Some(spent) = hark_number_or_null(used) else {
        return Err(());
    };
    if spent < 0.0 {
        return Err(());
    }
    let mut window = Map::new();
    window.insert(String::from("kind"), json!(kind));
    window.insert(String::from("label"), json!(label));
    window.insert(String::from("used"), number_json(spent));
    window.insert(String::from("limit"), number_json(ceiling));
    window.insert(
        String::from("remaining"),
        number_json((ceiling - spent).max(0.0)),
    );
    if let Some(resets_at) = hark_to_iso(resets_at) {
        window.insert(String::from("resetsAt"), json!(resets_at));
    }
    Ok(Some(Value::Object(window)))
}

fn hark_feature_label(feature: Option<&Value>, period: &str, suffix: Option<&str>) -> String {
    let name = if feature.is_some_and(|feature| feature.as_str() == Some("message")) {
        String::from("Messages")
    } else {
        trim_js(
            &feature
                .filter(|feature| jssemantics::truthy(feature))
                .map(jssemantics::string_convert)
                .unwrap_or_default(),
        )
        .to_string()
    };
    let when = match period {
        "day" => "Daily",
        "month" => "Monthly",
        _ => "",
    };
    [when, name.as_str(), suffix.unwrap_or("")]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn windows_from_hark_summary(body: &Value) -> Result<(String, Vec<Value>), ()> {
    let plan = body
        .get("plan")
        .filter(|plan| jssemantics::truthy(plan) && (plan.is_object() || plan.is_array()))
        .ok_or(())?;
    let meters = body
        .get("meters")
        .filter(|meters| jssemantics::truthy(meters) && (meters.is_object() || meters.is_array()))
        .ok_or(())?;
    let mut windows = Vec::new();
    let limited = plan.get("unlimited") != Some(&Value::Bool(true));
    if limited {
        let tokens = meters.get("harkTokens");
        if tokens.is_none_or(|tokens| !jssemantics::truthy(tokens))
            || hark_number_or_null(tokens.and_then(|tokens| tokens.get("dailyLimit"))).is_none()
            || hark_number_or_null(tokens.and_then(|tokens| tokens.get("poolLimit"))).is_none()
        {
            return Err(());
        }
        if let Some(window) = hark_window(
            "daily",
            "Daily",
            tokens.and_then(|tokens| tokens.get("dailyUsed")),
            tokens.and_then(|tokens| tokens.get("dailyLimit")),
            tokens.and_then(|tokens| tokens.get("dailyResetsAt")),
        )? {
            windows.push(window);
        }
        if let Some(window) = hark_window(
            "billing",
            "Monthly",
            tokens.and_then(|tokens| tokens.get("poolUsed")),
            tokens.and_then(|tokens| tokens.get("poolLimit")),
            tokens.and_then(|tokens| tokens.get("poolResetsAt")),
        )? {
            windows.push(window);
        }
    }
    if limited && let Some(rows) = meters.get("perFeature").and_then(Value::as_array) {
        for row in rows {
            let Some(row) = row.as_object() else {
                continue;
            };
            if row.get("meter").and_then(Value::as_str) == Some("instances") {
                continue;
            }
            let period = row
                .get("period")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if period != "day" && period != "month" {
                continue;
            }
            let kind = if period == "day" { "daily" } else { "billing" };
            let count_label = hark_feature_label(row.get("feature"), period, None);
            let token_label = hark_feature_label(row.get("feature"), period, Some("tokens"));
            if let Some(window) = hark_window(
                kind,
                &count_label,
                row.get("countUsed"),
                row.get("countLimit"),
                row.get("resetsAt"),
            )? {
                windows.push(window);
            }
            if let Some(window) = hark_window(
                kind,
                &token_label,
                row.get("harkUsed"),
                row.get("harkLimit"),
                row.get("resetsAt"),
            )? {
                windows.push(window);
            }
        }
    }
    let topup = body.get("autoTopup");
    let spent_minor =
        hark_number_or_null(topup.and_then(|topup| topup.get("spentThisPeriodMinor")));
    if topup.and_then(|topup| topup.get("enabled")) == Some(&Value::Bool(true))
        && spent_minor.is_some_and(|spent| spent > 0.0)
    {
        windows.push(json!({
            "kind": "billing",
            "metric": "spend",
            "label": "Top-up",
            "used": spent_minor.unwrap_or(0.0) / 100.0,
            "currency": "USD",
            "showMeter": false
        }));
    }
    Ok((hark_plan_label(body.get("plan")), windows))
}

fn hark_plan_label(plan: Option<&Value>) -> String {
    let Some(plan) = plan.filter(|plan| plan.is_object()) else {
        return String::new();
    };
    let id = plan.get("id").and_then(Value::as_str).unwrap_or_default();
    let mapped = match id {
        "free" => "Hark Pro",
        "pro" => "Hark Pro 2",
        "scale" => "Hark Pro 3",
        "pro4" => "Hark Pro 4",
        _ => "",
    };
    if !mapped.is_empty() {
        return String::from(mapped);
    }
    plan.get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

fn normalized_hark_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed hark row must normalize")
}

fn hark_error_row(status: &str, updated_at: &str, account_key: &str, source_detail: &str) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("hark"));
    input.insert(
        String::from("source"),
        json!(if source_detail == "app" {
            "local"
        } else {
            "web"
        }),
    );
    input.insert(String::from("sourceDetail"), json!(source_detail));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), json!([]));
    if !account_key.is_empty() {
        input.insert(String::from("accountKey"), json!(account_key));
    }
    input.insert(String::from("status"), json!(status));
    normalized_hark_row(Value::Object(input))
}

async fn fetch_hark_with_token(
    token: &str,
    source_detail: &str,
    context: &ProbeContext,
    http: &ProbeHttp,
    summary_url: &str,
    timeout_ms: u64,
    updated_at: &str,
) -> Vec<Value> {
    let decoded = hark_decode_uri_component(token).unwrap_or_default();
    let account_key = hash_key(&["hark", &decoded]);
    if token.is_empty() {
        return vec![hark_error_row(
            "unauthorized",
            updated_at,
            "",
            source_detail,
        )];
    }
    let headers = [
        ("accept", String::from("application/json")),
        ("cookie", format!("{HARK_COOKIE_NAME}={token}")),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
    ];
    let result = tokio::time::timeout(
        tokio::time::Duration::from_millis(timeout_ms),
        http.get_json(summary_url, &headers, context),
    )
    .await;
    let body = match result {
        Ok(Ok(body)) => body,
        Ok(Err(HttpFailure::Status(status))) => {
            return vec![hark_error_row(
                status_for_http(status),
                updated_at,
                &account_key,
                source_detail,
            )];
        }
        Ok(Err(HttpFailure::Transport)) | Err(_) => {
            return vec![hark_error_row(
                "unavailable",
                updated_at,
                &account_key,
                source_detail,
            )];
        }
    };
    if !body.is_object() {
        return vec![hark_error_row(
            "unavailable",
            updated_at,
            &account_key,
            source_detail,
        )];
    }
    let (plan_label, windows) = match windows_from_hark_summary(&body) {
        Ok(parsed) => parsed,
        Err(()) => {
            return vec![hark_error_row(
                "unavailable",
                updated_at,
                &account_key,
                source_detail,
            )];
        }
    };
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("hark"));
    input.insert(
        String::from("source"),
        json!(if source_detail == "app" {
            "local"
        } else {
            "web"
        }),
    );
    input.insert(String::from("sourceDetail"), json!(source_detail));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows.clone()));
    input.insert(String::from("accountKey"), json!(account_key));
    input.insert(String::from("planLabel"), json!(plan_label));
    input.insert(String::from("status"), json!("ok"));
    vec![normalized_hark_row(Value::Object(input))]
}
fn hark_values_fingerprint(values: &[(String, Value)]) -> String {
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    let serialized = serde_json::to_string(&sorted).unwrap_or_else(|_| String::from("[]"));
    hash_key(&[&serialized])
}

fn hark_state_key(namespace: &str, fingerprint: &str) -> String {
    format!("account-slot:hark:{namespace}:{fingerprint}")
}

#[derive(Clone, Default)]
struct HarkIdentity {
    account_key: String,
    aliases: Vec<String>,
}

struct HarkAccount {
    id: String,
    values: Option<HashMap<String, Value>>,
    provisional: String,
    account_key: String,
    aliases: Vec<String>,
    known: bool,
    discovered: bool,
    discovery_status: Option<&'static str>,
    fingerprint: String,
}

#[allow(clippy::too_many_arguments)]
fn describe_hark_account(
    id: String,
    values: Option<HashMap<String, Value>>,
    stored_key: String,
    fingerprint_values: Vec<(String, Value)>,
    state: &std::sync::Mutex<HashMap<String, HarkIdentity>>,
    previous_keys: &HashSet<String>,
    discovered: bool,
    discovery_status: Option<&'static str>,
) -> HarkAccount {
    let namespace = if values.is_some() {
        format!("slot:{id}")
    } else {
        String::from("default")
    };
    let provisional = hash_key(&["hark", "account-slot", &namespace]);
    let fingerprint = hark_values_fingerprint(&fingerprint_values);
    let state_key = hark_state_key(&namespace, &fingerprint);
    let remembered = state.lock().unwrap().get(&state_key).cloned();
    let (account_key, aliases, known) = if let Some(identity) = remembered {
        (identity.account_key, identity.aliases, true)
    } else if !stored_key.is_empty() {
        (stored_key, Vec::new(), true)
    } else if previous_keys.contains(&provisional) {
        (provisional.clone(), Vec::new(), true)
    } else {
        (provisional.clone(), Vec::new(), false)
    };
    HarkAccount {
        id,
        values,
        provisional,
        account_key,
        aliases,
        known,
        discovered,
        discovery_status,
        fingerprint,
    }
}

fn hark_default_pairs(config: &Value, env: &HashMap<String, String>) -> Vec<(String, Value)> {
    vec![(
        String::from("harkCookie"),
        hark_raw_cookie(config, env).unwrap_or(Value::Null),
    )]
}
fn hark_reports_key(row: &Value, key: &str) -> bool {
    row.get("accountKey").and_then(Value::as_str) == Some(key)
        || row
            .get("accountKeyAliases")
            .and_then(Value::as_array)
            .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(key)))
}

fn hark_scope_check(config: &Value, scope_key: &str) -> (bool, bool) {
    let held = config
        .get("previousLimits")
        .and_then(|limits| limits.get("providers"))
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("provider").and_then(Value::as_str) == Some("hark")
                    && hark_reports_key(row, scope_key)
            })
        });
    (true, held)
}

fn hark_answers_scope(row: &Value, scope_key: &str, keyless: bool) -> bool {
    let account_key = row
        .get("accountKey")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if account_key.is_empty() {
        keyless
    } else {
        hark_reports_key(row, scope_key)
    }
}

fn hark_accounts(
    config: &Value,
    env: &HashMap<String, String>,
    home: &std::path::Path,
    state: &std::sync::Mutex<HashMap<String, HarkIdentity>>,
) -> (Vec<HarkAccount>, bool) {
    let previous_keys: HashSet<String> = config
        .get("previousLimits")
        .and_then(|limits| limits.get("providers"))
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|row| row.get("provider").and_then(Value::as_str) == Some("hark"))
                .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
                .filter(|key| !key.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let mut accounts = Vec::new();
    let desktop = read_hark_desktop_sessions(home);
    let environment_token = hark_env_cookie(env);
    for token in desktop.tokens {
        let accepted = normalize_hark_session_token_value(&Value::String(token));
        if accepted.is_empty() {
            continue;
        }
        let decoded = hark_decode_uri_component(&accepted).unwrap_or_default();
        if decoded.is_empty() {
            continue;
        }
        let stored = hash_key(&["hark", &decoded]);
        let mut alias_values = vec![accepted.clone()];
        let environment_accepted = environment_token
            .as_deref()
            .map(|value| normalize_hark_session_token_value(&Value::String(String::from(value))))
            .unwrap_or_default();
        if !environment_accepted.is_empty()
            && hark_decode_uri_component(&environment_accepted)
                .is_some_and(|environment_decoded| environment_decoded == decoded)
            && let Some(supplied) = &environment_token
        {
            alias_values.push(supplied.clone());
        }
        let mut aliases = Vec::new();
        for value in alias_values {
            if value == decoded {
                continue;
            }
            let alias = hash_key(&["hark", &value]);
            if !aliases.contains(&alias) {
                aliases.push(alias);
            }
        }
        let mut values = HashMap::new();
        values.insert(String::from("harkCookie"), Value::String(accepted.clone()));
        let pairs = vec![(String::from("harkCookie"), Value::String(accepted))];
        let fingerprint = hark_values_fingerprint(&pairs);
        let mut account = describe_hark_account(
            format!("discovered-{fingerprint}"),
            Some(values),
            stored.clone(),
            pairs,
            state,
            &previous_keys,
            true,
            None,
        );
        if account.account_key == stored {
            for alias in aliases {
                if !account.aliases.contains(&alias) {
                    account.aliases.push(alias);
                }
            }
        }
        accounts.push(account);
    }
    if hark_raw_cookie(config, env).is_some() {
        accounts.push(describe_hark_account(
            String::from("environment"),
            None,
            String::new(),
            hark_default_pairs(config, env),
            state,
            &previous_keys,
            false,
            None,
        ));
    }
    // A key one account moved away from may be another account's key now; it is
    // that account's identity, not an alias of this one.
    let current: HashSet<String> = accounts
        .iter()
        .map(|account| account.account_key.clone())
        .collect();
    for account in &mut accounts {
        account.aliases.retain(|alias| !current.contains(alias));
    }
    (accounts, desktop.failed)
}
fn hark_scoped_accounts(
    accounts: Vec<HarkAccount>,
    scope_key: &str,
    check_keyless: bool,
) -> (Vec<HarkAccount>, bool, bool) {
    if let Some(index) = accounts
        .iter()
        .position(|account| account.provisional == scope_key)
    {
        return (
            vec![accounts[index].clone_account()],
            check_keyless,
            check_keyless,
        );
    }
    if let Some(index) = accounts
        .iter()
        .position(|account| account.account_key == scope_key)
    {
        return (vec![accounts[index].clone_account()], check_keyless, false);
    }
    if let Some(index) = accounts
        .iter()
        .position(|account| account.aliases.iter().any(|alias| alias == scope_key))
    {
        return (vec![accounts[index].clone_account()], false, false);
    }
    (
        accounts
            .into_iter()
            .filter(|account| account.values.is_none() && !account.known)
            .collect(),
        check_keyless,
        false,
    )
}

impl HarkAccount {
    fn clone_account(&self) -> Self {
        Self {
            id: self.id.clone(),
            values: self.values.clone(),
            provisional: self.provisional.clone(),
            account_key: self.account_key.clone(),
            aliases: self.aliases.clone(),
            known: self.known,
            discovered: self.discovered,
            discovery_status: self.discovery_status,
            fingerprint: self.fingerprint.clone(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_hark_account(
    account: &HarkAccount,
    config: &Value,
    env: &HashMap<String, String>,
    context: &ProbeContext,
    http: &ProbeHttp,
    summary_url: &str,
    timeout_ms: u64,
    updated_at: &str,
) -> Vec<Value> {
    if let Some(status) = account.discovery_status {
        return vec![hark_error_row(
            status,
            updated_at,
            &account.account_key,
            if account.discovered { "app" } else { "managed" },
        )];
    }
    let mut account_config = config.clone();
    if let Some(object) = account_config.as_object_mut() {
        object.remove("harkAmbientAccounts");
        object.remove("harkAccountSlots");
        if let Some(values) = &account.values {
            object.insert(String::from("harkCookie"), Value::Null);
            for (key, value) in values {
                object.insert(key.clone(), value.clone());
            }
        }
    }
    let key = hark_cookie(&account_config, env);
    let supplied = hark_raw_cookie(&account_config, env).is_some();
    let source_detail = if account.discovered { "app" } else { "managed" };
    if key.is_empty() && supplied {
        return fetch_hark_with_token(
            "",
            source_detail,
            context,
            http,
            summary_url,
            timeout_ms,
            updated_at,
        )
        .await;
    }
    if key.is_empty() {
        return vec![hark_error_row(
            "notConfigured",
            updated_at,
            "",
            source_detail,
        )];
    }
    fetch_hark_with_token(
        &key,
        source_detail,
        context,
        http,
        summary_url,
        timeout_ms,
        updated_at,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fetch_hark(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    summary_url: String,
    timeout_ms: u64,
    state: Arc<std::sync::Mutex<HashMap<String, HarkIdentity>>>,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let home = hark_home_dir(&request.config, &env);
    let (accounts, discovery_failed) = hark_accounts(&request.config, &env, &home, &state);
    let scope = request.config.get("limitRefreshScope");
    let scope_key = scope
        .filter(|scope| {
            scope.get("provider").and_then(Value::as_str) == Some("hark")
                && scope
                    .get("accountKey")
                    .and_then(Value::as_str)
                    .is_some_and(|key| !key.is_empty())
        })
        .and_then(|scope| scope.get("accountKey"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let (_has_scope, keyless) = if scope_key.is_empty() {
        (false, false)
    } else {
        hark_scope_check(&request.config, &scope_key)
    };
    let (accounts, scope_keyless, scope_filter_disabled) = if scope_key.is_empty() {
        (accounts, false, false)
    } else {
        hark_scoped_accounts(accounts, &scope_key, keyless)
    };

    let mut answered = Vec::new();
    let mut successful: HashMap<String, Vec<Value>> = HashMap::new();
    let mut complete = true;
    for account in &accounts {
        if context.cancel.is_cancelled() {
            complete = false;
            break;
        }
        let fingerprint = if account.values.is_some() {
            account.fingerprint.clone()
        } else {
            hark_values_fingerprint(&hark_default_pairs(&request.config, &env))
        };
        let mut answers = if let Some(cached) = successful.get(&fingerprint) {
            cached.clone()
        } else {
            fetch_hark_account(
                account,
                &request.config,
                &env,
                &context,
                &http,
                &summary_url,
                timeout_ms,
                &updated_at,
            )
            .await
        };
        if !scope_key.is_empty() && !scope_filter_disabled {
            answers.retain(|row| hark_answers_scope(row, &scope_key, scope_keyless));
        }
        if answers
            .iter()
            .any(|row| row.get("status").and_then(Value::as_str) == Some("ok"))
        {
            successful.insert(fingerprint, answers.clone());
        }
        if answers.is_empty() && !scope_key.is_empty() && !scope_keyless {
            continue;
        }
        if answers.is_empty() {
            answers.push(hark_error_row("unavailable", &updated_at, "", "managed"));
        }
        for row in answers {
            let mut row = row;
            if account.discovered
                && let Some(object) = row.as_object_mut()
            {
                object.insert(String::from("sourceDetail"), json!("app"));
            }
            let account_key = if !scope_key.is_empty() {
                scope_key.clone()
            } else {
                row.get("accountKey")
                    .and_then(Value::as_str)
                    .filter(|key| !key.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| account.account_key.clone())
            };
            let moved = account.known && account_key != account.account_key;
            answered.push((account.clone_account(), row, account_key, moved));
        }
    }
    if context.cancel.is_cancelled() {
        complete = false;
    }

    let live: HashSet<String> = answered
        .iter()
        .map(|(_, _, account_key, _)| account_key.clone())
        .collect();
    let mut rows: Vec<Value> = Vec::new();
    let mut emitted: HashMap<String, usize> = HashMap::new();
    for (account, row, account_key, moved) in &answered {
        let mut aliases = account.aliases.clone();
        if *moved && !aliases.contains(&account.account_key) {
            aliases.push(account.account_key.clone());
        }
        aliases = aliases
            .into_iter()
            .filter(|alias| !live.contains(alias))
            .fold(Vec::new(), |mut out, alias| {
                if !out.contains(&alias) {
                    out.push(alias);
                }
                out
            });
        if aliases.len() > 8 {
            aliases = aliases.split_off(aliases.len() - 8);
        }
        if scope_key.is_empty() && complete {
            let namespace = if account.values.is_some() {
                format!("slot:{}", account.id)
            } else {
                String::from("default")
            };
            let value_pairs: Vec<(String, Value)> = account
                .values
                .as_ref()
                .map(|values| {
                    values
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect()
                })
                .unwrap_or_else(|| hark_default_pairs(&request.config, &env));
            let fingerprint = hark_values_fingerprint(&value_pairs);
            state.lock().unwrap().insert(
                hark_state_key(&namespace, &fingerprint),
                HarkIdentity {
                    account_key: account_key.clone(),
                    aliases: aliases.clone(),
                },
            );
        }
        let mut emit = row.clone();
        if let Some(object) = emit.as_object_mut() {
            object.insert(String::from("accountKey"), json!(account_key));
            object.remove("accountKeyAliases");
            if !aliases.is_empty() {
                object.insert(
                    String::from("accountKeyAliases"),
                    Value::Array(aliases.iter().map(|alias| json!(alias)).collect()),
                );
            }
        }
        emit = normalized_hark_row(emit);
        let row_key = account_key.clone();
        if let Some(index) = emitted.get(&row_key).copied().or_else(|| {
            rows.iter().position(|existing| {
                hark_reports_key(existing, &row_key)
                    || existing
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .is_some_and(|existing_key| hark_reports_key(&emit, existing_key))
            })
        }) {
            let keep_new = rows[index].get("status").and_then(Value::as_str) != Some("ok")
                && emit.get("status").and_then(Value::as_str) == Some("ok");
            let (kept, dropped) = if keep_new {
                (emit.clone(), rows[index].clone())
            } else {
                (rows[index].clone(), emit.clone())
            };
            let mut kept_aliases: Vec<String> = kept
                .get("accountKeyAliases")
                .and_then(Value::as_array)
                .map(|aliases| {
                    aliases
                        .iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(dropped_key) = dropped.get("accountKey").and_then(Value::as_str)
                && dropped_key
                    != kept
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                && !kept_aliases.iter().any(|alias| alias == dropped_key)
            {
                kept_aliases.push(String::from(dropped_key));
            }
            if let Some(dropped_aliases) =
                dropped.get("accountKeyAliases").and_then(Value::as_array)
            {
                for alias in dropped_aliases.iter().filter_map(Value::as_str) {
                    if !kept_aliases.iter().any(|seen| seen == alias) {
                        kept_aliases.push(String::from(alias));
                    }
                }
            }
            let kept_key = kept
                .get("accountKey")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            kept_aliases.retain(|alias| alias != &kept_key);
            if kept_aliases.len() > 8 {
                kept_aliases = kept_aliases.split_off(kept_aliases.len() - 8);
            }
            let mut replacement = kept;
            if let Some(object) = replacement.as_object_mut() {
                object.remove("accountKeyAliases");
                if !kept_aliases.is_empty() {
                    object.insert(
                        String::from("accountKeyAliases"),
                        Value::Array(kept_aliases.iter().map(|alias| json!(alias)).collect()),
                    );
                }
            }
            rows[index] = normalized_hark_row(replacement);
        } else {
            emitted.insert(row_key, rows.len());
            rows.push(emit);
        }
    }

    if scope_key.is_empty() && complete {
        let previous_rows: Vec<Value> = request
            .config
            .get("previousLimits")
            .and_then(|limits| limits.get("providers"))
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter(|row| {
                        row.get("provider").and_then(Value::as_str) == Some("hark")
                            && row
                                .get("accountKey")
                                .and_then(Value::as_str)
                                .is_some_and(|key| !key.is_empty())
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let emitted_keys: HashSet<String> = rows
            .iter()
            .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
            .map(String::from)
            .collect();
        let previous_app_keys: HashSet<String> = previous_rows
            .iter()
            .filter(|row| row.get("sourceDetail").and_then(Value::as_str) == Some("app"))
            .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
            .map(String::from)
            .collect();
        let unresolved_discovery = answered.iter().any(|(account, row, account_key, _)| {
            account.discovered
                && row.get("status").and_then(Value::as_str) != Some("ok")
                && !previous_rows
                    .iter()
                    .filter(|previous| {
                        previous.get("sourceDetail").and_then(Value::as_str) == Some("app")
                    })
                    .any(|previous| {
                        previous.get("accountKey").and_then(Value::as_str)
                            == Some(account_key.as_str())
                            && (previous.get("status").and_then(Value::as_str) == Some("ok")
                                || previous
                                    .get("windows")
                                    .and_then(Value::as_array)
                                    .is_some_and(|windows| !windows.is_empty()))
                    })
        });
        let mut retired_keys = HashSet::new();
        for previous in previous_rows {
            let Some(key) = previous.get("accountKey").and_then(Value::as_str) else {
                continue;
            };
            if !retired_keys.insert(String::from(key)) {
                continue;
            }
            let app_reading = previous_app_keys.contains(key);
            if !emitted_keys.contains(key)
                && !(app_reading && (discovery_failed || unresolved_discovery))
            {
                rows.push(json!({
                    "provider": "hark",
                    "accountKey": key,
                    "removed": true
                }));
            }
        }
    }
    ProbeOutcome::Rows(rows)
}

const MANUS_CREDITS_URL: &str = "https://api.manus.im/user.v1.UserService/GetAvailableCredits";
const MANUS_FETCH_TIMEOUT_MS: u64 = 12_000;
const MANUS_SESSION_COOKIE_HOST: &str = "api.manus.im";
const MANUS_SESSION_COOKIE_NAME: &str = "session_id";

pub fn manus_registry(env: HashMap<String, String>, credits_url: String) -> LimitsFetcherRegistry {
    manus_registry_with_timeout(env, credits_url, MANUS_FETCH_TIMEOUT_MS)
}

pub fn manus_registry_with_timeout(
    env: HashMap<String, String>,
    credits_url: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let state = Arc::new(std::sync::Mutex::new(
        HashMap::<String, ManusIdentity>::new(),
    ));
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let state = state.clone();
        let credits_url = credits_url.clone();
        Box::pin(async move {
            fetch_manus(
                request,
                context,
                env,
                http,
                credits_url,
                fetch_timeout_ms,
                state,
            )
            .await
        })
    });
    registry_from_fetchers(vec![("manus", fetcher)])
}

fn manus_control(text: &str) -> bool {
    text.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')
}

fn manus_valid_token(token: &str) -> bool {
    let parts: Vec<&str> = token.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

fn manus_pair_value(segment: &str) -> Option<&str> {
    let segment = segment.trim_start_matches(js_whitespace);
    if !segment.starts_with(MANUS_SESSION_COOKIE_NAME) {
        return None;
    }
    let mut index = MANUS_SESSION_COOKIE_NAME.len();
    while segment[index..].chars().next().is_some_and(js_whitespace) {
        index += segment[index..].chars().next().unwrap().len_utf8();
    }
    if !segment[index..].starts_with('=') {
        return None;
    }
    index += 1;
    while segment[index..].chars().next().is_some_and(js_whitespace) {
        index += segment[index..].chars().next().unwrap().len_utf8();
    }
    Some(&segment[index..])
}

fn normalize_manus_session_token_value(value: &Value) -> String {
    let converted = jssemantics::string_convert(value);
    let raw = trim_js(&converted);
    if manus_control(raw) {
        return String::new();
    }
    let header = strip_cookie_prefix(raw);
    let mut token = None;
    for segment in header.split(';') {
        if let Some(candidate) = manus_pair_value(segment) {
            token = Some(trim_js(candidate));
            break;
        }
    }
    let token = token.unwrap_or(header);
    if manus_valid_token(token) {
        String::from(token)
    } else {
        String::new()
    }
}

fn manus_session_value(config: &Value, env: &HashMap<String, String>) -> Option<Value> {
    if let Some(value) = config
        .get("manusSessionToken")
        .filter(|v| jssemantics::truthy(v))
    {
        return Some(value.clone());
    }
    for name in [
        "TOKEN_MONITOR_MANUS_SESSION_TOKEN",
        "MANUS_SESSION_TOKEN",
        "MANUS_COOKIE",
    ] {
        if let Some(value) = env.get(name).filter(|value| !value.is_empty()) {
            return Some(Value::String(value.clone()));
        }
    }
    None
}

fn manus_base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut accumulator = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = stepfun_base64url_value(byte)?;
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
            accumulator &= (1u32 << bits) - 1;
        }
    }
    Some(output)
}

#[derive(Clone, Default)]
struct ManusSession {
    token: String,
    user_id: String,
    email: String,
}

fn manus_session_claims(token: &str) -> (String, String) {
    let Some(payload) = token.split('.').nth(1) else {
        return Default::default();
    };
    let Some(decoded) = manus_base64url_decode(payload) else {
        return Default::default();
    };
    let Ok(text) = String::from_utf8(decoded) else {
        return Default::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Default::default();
    };
    if !value.is_object() {
        return Default::default();
    }
    let user_id = match value.get("user_id") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => {
            jssemantics::number_to_string(number.as_f64().unwrap_or(f64::NAN))
        }
        _ => String::new(),
    };
    let email = value
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    (user_id, email)
}

fn manus_home_dir(config: &Value, env: &HashMap<String, String>) -> std::path::PathBuf {
    if let Some(home) = config
        .get("homeDir")
        .and_then(Value::as_str)
        .filter(|home| !home.is_empty())
    {
        return std::path::PathBuf::from(home);
    }
    for key in ["HOME", "USERPROFILE"] {
        if let Some(value) = env.get(key).filter(|value| !value.is_empty()) {
            return std::path::PathBuf::from(value);
        }
    }
    std::path::PathBuf::new()
}

fn manus_cookie_candidates(
    home: &std::path::Path,
    env: &HashMap<String, String>,
) -> Vec<std::path::PathBuf> {
    if cfg!(target_os = "macos") {
        return vec![
            home.join("Library")
                .join("Application Support")
                .join("Manus")
                .join("Cookies"),
        ];
    }
    if cfg!(target_os = "windows") {
        let app_data = env
            .get("APPDATA")
            .map(|v| trim_js(v).to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                home.join("AppData")
                    .join("Roaming")
                    .to_string_lossy()
                    .into_owned()
            });
        let local_data = env
            .get("LOCALAPPDATA")
            .map(|v| trim_js(v).to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                home.join("AppData")
                    .join("Local")
                    .to_string_lossy()
                    .into_owned()
            });
        return vec![
            std::path::PathBuf::from(local_data)
                .join("Packages")
                .join("ManusAI.Manus_vajzd2mq3s8wj")
                .join("LocalCache")
                .join("Roaming")
                .join("Manus")
                .join("Network")
                .join("Cookies"),
            std::path::PathBuf::from(app_data)
                .join("Manus")
                .join("Network")
                .join("Cookies"),
        ];
    }
    Vec::new()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ManusDiscoveryStatus {
    NotConfigured,
    Unauthorized,
    Unavailable,
}

fn read_manus_cookie_row(db_path: &std::path::Path) -> Result<Option<(String, Vec<u8>)>, ()> {
    use rusqlite::OptionalExtension;
    let db =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| ())?;
    let mut statement = db
        .prepare(
            "SELECT value, encrypted_value FROM cookies WHERE host_key = ? AND name = ? LIMIT 1",
        )
        .map_err(|_| ())?;
    let row = statement
        .query_row(
            rusqlite::params![MANUS_SESSION_COOKIE_HOST, MANUS_SESSION_COOKIE_NAME],
            |row| {
                Ok((
                    row.get::<_, rusqlite::types::Value>(0)?,
                    row.get::<_, rusqlite::types::Value>(1)?,
                ))
            },
        )
        .optional()
        .map_err(|_| ())?;
    Ok(row.map(|(value, encrypted)| {
        let value = if let rusqlite::types::Value::Text(text) = value {
            text
        } else {
            String::new()
        };
        let encrypted = match encrypted {
            rusqlite::types::Value::Blob(bytes) => bytes,
            rusqlite::types::Value::Text(text) => text.into_bytes(),
            _ => Vec::new(),
        };
        (value, encrypted)
    }))
}

#[cfg(target_os = "windows")]
fn read_manus_cookie_row_snapshot(
    db_path: &std::path::Path,
) -> Result<Option<(String, Vec<u8>)>, ()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
    let scratch = std::env::temp_dir().join(format!(
        "tm-manus-cookies-{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir(&scratch).map_err(|_| ())?;
    let result = (|| {
        let copy = scratch.join("Cookies");
        std::fs::copy(db_path, &copy).map_err(|_| ())?;
        let wal_source = db_path.with_file_name("Cookies-wal");
        match std::fs::copy(&wal_source, copy.with_file_name("Cookies-wal")) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(()),
        }
        read_manus_cookie_row(&copy)
    })();
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

fn read_manus_desktop_session(
    home: &std::path::Path,
    env: &HashMap<String, String>,
) -> Result<ManusSession, ManusDiscoveryStatus> {
    let candidates = manus_cookie_candidates(home, env);
    if candidates.is_empty() {
        return Err(ManusDiscoveryStatus::NotConfigured);
    }
    let mut stat_failure = false;
    let mut selected = None;
    for candidate in candidates {
        match std::fs::metadata(&candidate) {
            Ok(metadata) if metadata.is_file() => {
                selected = Some(candidate);
                break;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => stat_failure = true,
        }
    }
    let Some(db_path) = selected else {
        return Err(if stat_failure {
            ManusDiscoveryStatus::Unavailable
        } else {
            ManusDiscoveryStatus::NotConfigured
        });
    };
    #[cfg(target_os = "windows")]
    let row =
        read_manus_cookie_row_snapshot(&db_path).map_err(|_| ManusDiscoveryStatus::Unavailable)?;
    #[cfg(not(target_os = "windows"))]
    let row = read_manus_cookie_row(&db_path).map_err(|_| ManusDiscoveryStatus::Unavailable)?;
    let value = row
        .as_ref()
        .map(|(value, _)| trim_js(value).to_string())
        .unwrap_or_default();
    if value.is_empty() {
        if row
            .as_ref()
            .is_some_and(|(_, encrypted)| !encrypted.is_empty())
        {
            return Err(ManusDiscoveryStatus::Unavailable);
        }
        return Err(ManusDiscoveryStatus::NotConfigured);
    }
    if !manus_valid_token(&value) {
        return Err(ManusDiscoveryStatus::Unauthorized);
    }
    let (user_id, email) = manus_session_claims(&value);
    Ok(ManusSession {
        token: value,
        user_id,
        email,
    })
}

fn manus_number_or_null(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(_)) => {
            let n = jssemantics::to_number(value?);
            n.is_finite().then_some(n)
        }
        Some(Value::String(text)) if !trim_js(text).is_empty() => {
            let n = jssemantics::to_number(value?);
            n.is_finite().then_some(n)
        }
        _ => None,
    }
}

fn manus_credit_count(body: &Value, key: &str) -> Result<f64, ()> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(0.0),
        value => manus_number_or_null(value).ok_or(()),
    }
}

fn parse_manus_credits(body: &Value) -> Result<(f64, Vec<Value>), ()> {
    if !body.is_object() {
        return Err(());
    }
    const FIELDS: [&str; 6] = [
        "totalCredits",
        "freeCredits",
        "refreshCredits",
        "maxRefreshCredits",
        "proMonthlyCredits",
        "periodicCredits",
    ];
    if !FIELDS
        .iter()
        .any(|key| body.get(key).is_some_and(|value| !value.is_null()))
    {
        return Err(());
    }
    let total = manus_credit_count(body, "totalCredits")?;
    manus_credit_count(body, "freeCredits")?;
    let refresh = manus_credit_count(body, "refreshCredits")?;
    let max_refresh = manus_credit_count(body, "maxRefreshCredits")?;
    let interval = body
        .get("refreshInterval")
        .and_then(Value::as_str)
        .map(|v| trim_js(v).to_lowercase())
        .unwrap_or_default();
    let mut windows = Vec::new();
    if max_refresh > 0.0 {
        let remaining = refresh.clamp(0.0, max_refresh);
        let used = max_refresh - remaining;
        let used_percent = used / max_refresh * 100.0;
        let daily = interval == "daily";
        let mut window = Map::new();
        window.insert(
            String::from("kind"),
            json!(if daily { "daily" } else { "billing" }),
        );
        window.insert(
            String::from("label"),
            json!(if daily { "Daily" } else { "Refresh" }),
        );
        window.insert(String::from("used"), number_json(used));
        window.insert(String::from("limit"), number_json(max_refresh));
        window.insert(String::from("remaining"), number_json(remaining));
        window.insert(String::from("usedPercent"), number_json(used_percent));
        window.insert(
            String::from("remainingPercent"),
            number_json(100.0 - used_percent),
        );
        window.insert(
            String::from("resetsAt"),
            zai_to_iso(body.get("nextRefreshTime")).map_or(Value::Null, Value::String),
        );
        if daily {
            window.insert(String::from("windowMinutes"), number_json(1440.0));
        }
        windows.push(Value::Object(window));
    }
    let monthly_limit = manus_credit_count(body, "proMonthlyCredits")?;
    let monthly_remaining = manus_credit_count(body, "periodicCredits")?;
    if monthly_limit > 0.0 {
        let remaining = monthly_remaining.clamp(0.0, monthly_limit);
        let used = monthly_limit - remaining;
        let mut window = Map::new();
        window.insert(String::from("kind"), json!("billing"));
        window.insert(String::from("label"), json!("Monthly"));
        window.insert(String::from("used"), number_json(used));
        window.insert(String::from("limit"), number_json(monthly_limit));
        window.insert(String::from("remaining"), number_json(remaining));
        window.insert(
            String::from("usedPercent"),
            number_json(used / monthly_limit * 100.0),
        );
        window.insert(
            String::from("remainingPercent"),
            number_json(remaining / monthly_limit * 100.0),
        );
        window.insert(String::from("resetsAt"), Value::Null);
        windows.push(Value::Object(window));
    }
    let mut credits = Map::new();
    credits.insert(String::from("kind"), json!("billing"));
    credits.insert(String::from("label"), json!("Credits"));
    credits.insert(String::from("metric"), json!("credits"));
    credits.insert(String::from("currency"), json!("CREDITS"));
    credits.insert(String::from("remaining"), number_json(total));
    credits.insert(String::from("resetsAt"), Value::Null);
    credits.insert(String::from("showMeter"), json!(false));
    windows.push(Value::Object(credits));
    Ok((total, windows))
}

fn normalized_manus_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed manus row must normalize")
}

fn manus_error_row(
    status: &str,
    updated_at: &str,
    account_key: &str,
    email: &str,
    source_detail: &str,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("manus"));
    input.insert(
        String::from("source"),
        json!(if source_detail == "app" {
            "local"
        } else {
            "web"
        }),
    );
    input.insert(String::from("sourceDetail"), json!(source_detail));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), json!([]));
    if !account_key.is_empty() {
        input.insert(String::from("accountKey"), json!(account_key));
    }
    if !email.is_empty() {
        input.insert(String::from("accountEmail"), json!(email));
    }
    input.insert(String::from("status"), json!(status));
    normalized_manus_row(Value::Object(input))
}

#[allow(clippy::too_many_arguments)]
async fn fetch_manus_with_token(
    session: &ManusSession,
    invalid_explicit: bool,
    source_detail: &str,
    context: &ProbeContext,
    http: &ProbeHttp,
    credits_url: &str,
    timeout_ms: u64,
    updated_at: &str,
) -> Vec<Value> {
    if invalid_explicit {
        return vec![manus_error_row(
            "unauthorized",
            updated_at,
            "",
            "",
            source_detail,
        )];
    }
    if session.token.is_empty() {
        return vec![manus_error_row(
            "notConfigured",
            updated_at,
            "",
            "",
            source_detail,
        )];
    }
    let seed = if session.user_id.is_empty() {
        session.token.as_str()
    } else {
        session.user_id.as_str()
    };
    let account_key = hash_key(&["manus", seed]);
    let headers = [
        ("accept", String::from("application/json")),
        ("content-type", String::from("application/json")),
        ("connect-protocol-version", String::from("1")),
        ("authorization", format!("Bearer {}", session.token)),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
    ];
    let result = tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), async {
        let response = http
            .send_post_json(credits_url, &headers, String::from("{}"), context)
            .await?;
        if !response.status().is_success() {
            return Err(HttpFailure::Status(response.status().as_u16()));
        }
        ProbeHttp::read_json(response, context).await
    })
    .await;
    let body = match result {
        Ok(Ok(body)) => body,
        Ok(Err(HttpFailure::Status(status))) => {
            return vec![manus_error_row(
                status_for_http(status),
                updated_at,
                &account_key,
                &session.email,
                source_detail,
            )];
        }
        Ok(Err(HttpFailure::Transport)) | Err(_) => {
            return vec![manus_error_row(
                "unavailable",
                updated_at,
                &account_key,
                &session.email,
                source_detail,
            )];
        }
    };
    let Ok((total, windows)) = parse_manus_credits(&body) else {
        return vec![manus_error_row(
            "unavailable",
            updated_at,
            &account_key,
            &session.email,
            source_detail,
        )];
    };
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("manus"));
    input.insert(
        String::from("source"),
        json!(if source_detail == "app" {
            "local"
        } else {
            "web"
        }),
    );
    input.insert(String::from("sourceDetail"), json!(source_detail));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), Value::Array(windows));
    input.insert(String::from("accountKey"), json!(account_key));
    if !session.email.is_empty() {
        input.insert(String::from("accountEmail"), json!(session.email));
    }
    input.insert(String::from("status"), json!("ok"));
    input.insert(
        String::from("balance"),
        json!({"amount": number_json(total), "currency": "CREDITS"}),
    );
    vec![normalized_manus_row(Value::Object(input))]
}

pub fn cline_registry(env: HashMap<String, String>, api_base: String) -> LimitsFetcherRegistry {
    cline_registry_with_timeout(env, api_base, CLINE_FETCH_TIMEOUT_MS)
}

pub fn cline_registry_with_timeout(
    env: HashMap<String, String>,
    api_base: String,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let state = Arc::new(std::sync::Mutex::new(
        HashMap::<String, ClineIdentity>::new(),
    ));
    let api_base = api_base.trim_end_matches('/').to_string();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let state = state.clone();
        let api_base = api_base.clone();
        Box::pin(async move {
            fetch_cline(
                request,
                context,
                env,
                http,
                api_base,
                fetch_timeout_ms,
                state,
            )
            .await
        })
    });
    registry_from_fetchers(vec![("cline", fetcher)])
}

const CLINE_API_BASE: &str = "https://api.cline.bot";
const CLINE_USAGE_LIMITS_PATH: &str = "/api/v1/users/me/plan/usage-limits";
const CLINE_USERS_ME_PATH: &str = "/api/v1/users/me";
const CLINE_FETCH_TIMEOUT_MS: u64 = 12_000;

fn cline_env_value<'a>(env: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    if let Some(value) = env.get(name) {
        return Some(value.as_str());
    }
    env.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn cline_api_key(config: &Value, env: &HashMap<String, String>) -> String {
    if let Some(key) = clean_secret(config.get("clineApiKey").and_then(Value::as_str)) {
        return key;
    }
    for name in ["CLINE_API_KEY", "CLINEPASS_API_KEY"] {
        if let Some(key) = cline_env_value(env, name).and_then(|value| clean_secret(Some(value))) {
            return key;
        }
    }
    String::new()
}

fn cline_home_dir(config: &Value, env: &HashMap<String, String>) -> std::path::PathBuf {
    if let Some(dir) = clean_secret(config.get("homeDir").and_then(Value::as_str)) {
        return std::path::PathBuf::from(dir);
    }
    if let Some(dir) = clean_secret(config.get("configDir").and_then(Value::as_str)) {
        return std::path::PathBuf::from(dir).join("home");
    }
    if let Some(dir) = cline_env_value(env, "HOME") {
        return std::path::PathBuf::from(dir);
    }
    if let Some(dir) = cline_env_value(env, "USERPROFILE") {
        return std::path::PathBuf::from(dir);
    }
    std::path::PathBuf::from(".")
}

fn cline_providers_path(
    env: &HashMap<String, String>,
    home: &std::path::Path,
) -> std::path::PathBuf {
    if let Some(dir) =
        cline_env_value(env, "CLINE_SESSION_DATA_DIR").and_then(|v| clean_secret(Some(v)))
    {
        return std::path::PathBuf::from(dir)
            .parent()
            .unwrap_or_else(|| std::path::Path::new(""))
            .join("settings")
            .join("providers.json");
    }
    if let Some(dir) = cline_env_value(env, "CLINE_DATA_DIR").and_then(|v| clean_secret(Some(v))) {
        return std::path::PathBuf::from(dir)
            .join("settings")
            .join("providers.json");
    }
    if let Some(dir) = cline_env_value(env, "CLINE_DIR").and_then(|v| clean_secret(Some(v))) {
        return std::path::PathBuf::from(dir)
            .join("data")
            .join("settings")
            .join("providers.json");
    }
    home.join(".cline")
        .join("data")
        .join("settings")
        .join("providers.json")
}

#[derive(Clone, Default)]
struct ClineCredential {
    access_token: String,
    account_seed: String,
    account_id: String,
    email: String,
    source: String,
}

fn cline_auth_from_root(root: &Value) -> Result<(String, String, String), &'static str> {
    let Some(providers) = root.get("providers").filter(|value| value.is_object()) else {
        return Err("unauthorized");
    };
    for section in ["cline", "cline-pass"] {
        let auth = providers
            .get(section)
            .and_then(|provider| provider.get("settings"))
            .and_then(|settings| settings.get("auth"));
        let Some(auth) = auth else { continue };
        if let Some(token) = clean_secret(auth.get("accessToken").and_then(Value::as_str)) {
            let user_info = auth
                .get("metadata")
                .and_then(|metadata| metadata.get("userInfo"));
            let account_id = clean_secret(auth.get("accountId").and_then(Value::as_str))
                .or_else(|| {
                    clean_secret(
                        user_info
                            .and_then(|info| info.get("clineUserId"))
                            .and_then(Value::as_str),
                    )
                })
                .unwrap_or_default();
            let email = clean_secret(
                user_info
                    .and_then(|info| info.get("email"))
                    .and_then(Value::as_str),
            )
            .unwrap_or_default();
            return Ok((token, account_id, email));
        }
    }
    Err("unauthorized")
}

fn read_cline_session(
    env: &HashMap<String, String>,
    home: &std::path::Path,
) -> Result<(String, String, String), &'static str> {
    let path = cline_providers_path(env, home);
    let bytes = std::fs::read(path).map_err(|_| "notConfigured")?;
    let raw = String::from_utf8_lossy(&bytes);
    let root: Value = serde_json::from_str(&raw).map_err(|_| "notConfigured")?;
    if !root.is_object() {
        return Err("unauthorized");
    }
    cline_auth_from_root(&root)
}

fn discover_cline_session(
    env: &HashMap<String, String>,
    home: &std::path::Path,
) -> Result<Option<ClineCredential>, &'static str> {
    let path = cline_providers_path(env, home);
    let raw = match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("unavailable"),
    };
    let root: Value = match serde_json::from_str(&raw) {
        Ok(root) => root,
        Err(_) => return Err("unavailable"),
    };
    match cline_auth_from_root(&root) {
        Ok((token, account_id, email)) => {
            let access_token = format_cline_access_token(&token);
            Ok(Some(ClineCredential {
                access_token,
                account_seed: account_id.clone(),
                account_id,
                email,
                source: String::from("oauth"),
            }))
        }
        Err(_) => Ok(None),
    }
}

fn format_cline_access_token(token: &str) -> String {
    let Some(clean) = clean_secret(Some(token)) else {
        return String::new();
    };
    if clean.to_lowercase().starts_with("workos:") {
        clean
    } else {
        format!("workos:{clean}")
    }
}

fn resolve_cline_credential(
    config: &Value,
    env: &HashMap<String, String>,
    home: &std::path::Path,
) -> Result<ClineCredential, &'static str> {
    let key = cline_api_key(config, env);
    if !key.is_empty() {
        return Ok(ClineCredential {
            access_token: key.clone(),
            account_seed: key,
            account_id: String::new(),
            email: String::new(),
            source: String::from("api"),
        });
    }
    let (token, account_id, email) = read_cline_session(env, home)?;
    Ok(ClineCredential {
        access_token: format_cline_access_token(&token),
        account_seed: account_id.clone(),
        account_id,
        email,
        source: String::from("oauth"),
    })
}

fn cline_nullish<'a>(object: &'a Value, first: &str, second: &str) -> Option<&'a Value> {
    object
        .get(first)
        .filter(|value| !value.is_null())
        .or_else(|| object.get(second).filter(|value| !value.is_null()))
}

fn cline_percent(value: Option<&Value>) -> Option<f64> {
    zai_number_or_null(value).map(|number| number.clamp(0.0, 100.0))
}

fn cline_reset_iso(value: Option<&Value>) -> Result<Option<String>, ()> {
    match value {
        None => Ok(None),
        Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if trim_js(text).is_empty() => Ok(None),
        Some(value) => zai_to_iso(Some(value)).map(Some).ok_or(()),
    }
}

fn parse_cline_limits(payload: &Value) -> Option<Vec<Value>> {
    if payload.get("success") != Some(&Value::Bool(true)) {
        return None;
    }
    let limits = payload
        .get("data")
        .and_then(|data| data.get("limits"))
        .and_then(Value::as_array)?;
    let mut by_kind: HashMap<&'static str, Value> = HashMap::new();
    for raw in limits {
        if !(raw.is_object() || raw.is_array()) {
            return None;
        }
        let raw_type = raw.as_object().and_then(|object| object.get("type"));
        if raw_type.is_some_and(|value| !value.is_null() && !value.is_string()) {
            return None;
        }
        let window_type = raw_type
            .and_then(Value::as_str)
            .map(|value| trim_js(value).to_lowercase())
            .unwrap_or_default();
        let Some(kind) = (match window_type.as_str() {
            "five_hour" => Some("session"),
            "weekly" => Some("weekly"),
            "monthly" => Some("billing"),
            _ => None,
        }) else {
            continue;
        };
        let percent_raw = cline_nullish(raw, "percentUsed", "percent_used");
        let percent_missing = percent_raw.is_none()
            || percent_raw
                .and_then(Value::as_str)
                .is_some_and(|text| trim_js(text).is_empty());
        let Some(percent) = (if percent_missing {
            None
        } else {
            cline_percent(percent_raw)
        }) else {
            if !percent_missing {
                return None;
            }
            continue;
        };
        let reset_raw = cline_nullish(raw, "resetsAt", "resets_at");
        let Ok(resets_at) = cline_reset_iso(reset_raw) else {
            return None;
        };
        by_kind.insert(kind, json!({
            "kind": kind,
            "windowMinutes": match kind { "session" => json!(300), "weekly" => json!(10080), _ => Value::Null },
            "usedPercent": number_json(percent),
            "resetsAt": resets_at.map(Value::String).unwrap_or(Value::Null),
            "label": if kind == "billing" { json!("Monthly") } else { Value::Null },
            "showMeter": true
        }));
    }
    Some(
        ["session", "weekly", "billing"]
            .iter()
            .filter_map(|kind| by_kind.remove(kind))
            .collect(),
    )
}

#[derive(Clone, Copy)]
enum ClineHttpFailure {
    Status(u16),
    Transport,
}

async fn cline_fetch_json(
    http: &ProbeHttp,
    url: &str,
    token: &str,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, ClineHttpFailure> {
    let headers = [
        ("accept", String::from("application/json")),
        ("authorization", format!("Bearer {token}")),
    ];
    tokio::time::timeout(tokio::time::Duration::from_millis(timeout_ms), async {
        let response = http
            .send_get(url, &headers, context)
            .await
            .map_err(|_| ClineHttpFailure::Transport)?;
        let status = response.status().as_u16();
        if !(200..=299).contains(&status) {
            return Err(ClineHttpFailure::Status(status));
        }
        ProbeHttp::read_json(response, context)
            .await
            .map_err(|_| ClineHttpFailure::Transport)
    })
    .await
    .map_err(|_| ClineHttpFailure::Transport)?
}

fn cline_status_for_http(status: u16) -> &'static str {
    if status == 401 {
        "unauthorized"
    } else if status == 429 {
        "sourceRateLimited"
    } else {
        "unavailable"
    }
}

fn normalized_cline_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed cline row must normalize")
}

fn finish_cline_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut() {
                object.entry("productId").or_insert(json!("cline"));
            }
        }
    }
    row
}

fn cline_error_row(status: &str, updated_at: &str, source: &str) -> Value {
    finish_cline_row(normalized_cline_row(json!({
        "provider":"cline","source":source,"status":status,"updatedAt":updated_at,"windows":[]
    })))
}

fn cline_provider_result(
    credential: &ClineCredential,
    account_id: &str,
    email: &str,
    status: &str,
    updated_at: &str,
    windows: Vec<Value>,
) -> Value {
    let seed = if credential.account_seed.is_empty() {
        account_id
    } else {
        credential.account_seed.as_str()
    };
    let account_key = if seed.is_empty() {
        String::new()
    } else {
        hash_key(&["cline", seed])
    };
    let aliases = if !account_id.is_empty() && seed != account_id {
        vec![hash_key(&["cline", account_id])]
    } else {
        Vec::new()
    };
    finish_cline_row(normalized_cline_row(json!({
        "provider":"cline",
        "accountKey": account_key,
        "accountKeyAliases": aliases,
        "accountLabel":"",
        "accountEmail": trim_js(email).to_lowercase(),
        "source": credential.source,
        "status": status,
        "updatedAt": updated_at,
        "windows": windows
    })))
}

fn cline_local_dates(now_ms: f64) -> (String, String) {
    let zoned = jiff::Timestamp::from_millisecond(now_ms as i64)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_zoned(jiff::tz::TimeZone::system());
    let date = zoned.date();
    let start = jiff::civil::date(date.year(), date.month(), 1);
    (format!("{start}"), format!("{date}"))
}

fn cline_is_free_item(item: &Value) -> bool {
    ["aiModelName", "aiModelTypeName"].iter().any(|key| {
        let value = item
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_lowercase();
        value == "cline-free" || value.starts_with("cline-free/")
    })
}

async fn fetch_cline_with_credential(
    credential: &ClineCredential,
    context: &ProbeContext,
    http: &ProbeHttp,
    api_base: &str,
    timeout_ms: u64,
    updated_at: &str,
    now_ms: f64,
) -> Vec<Value> {
    if credential.access_token.is_empty() {
        return vec![cline_error_row(
            "unauthorized",
            updated_at,
            &credential.source,
        )];
    }
    if context.cancel.is_cancelled() {
        return vec![cline_error_row(
            "unavailable",
            updated_at,
            &credential.source,
        )];
    }
    let usage_url = format!("{api_base}{CLINE_USAGE_LIMITS_PATH}");
    let usage_result = cline_fetch_json(
        http,
        &usage_url,
        &credential.access_token,
        context,
        timeout_ms,
    )
    .await;
    let (plan_payload, plan_status) = match usage_result {
        Ok(payload) => (Some(payload), None),
        Err(ClineHttpFailure::Status(401)) => {
            return vec![cline_error_row(
                "unauthorized",
                updated_at,
                &credential.source,
            )];
        }
        Err(ClineHttpFailure::Status(404)) => (None, None),
        Err(ClineHttpFailure::Status(status)) => (None, Some(cline_status_for_http(status))),
        Err(ClineHttpFailure::Transport) => (None, Some("unavailable")),
    };
    let (plan_windows, plan_status) = if let Some(payload) = plan_payload.as_ref() {
        match parse_cline_limits(payload) {
            Some(windows) => (windows, plan_status),
            None => (Vec::new(), Some("unavailable")),
        }
    } else {
        (Vec::new(), plan_status)
    };
    if context.cancel.is_cancelled() {
        return vec![cline_error_row(
            "unavailable",
            updated_at,
            &credential.source,
        )];
    }

    let mut account_id = credential.account_id.clone();
    let mut email = credential.email.clone();
    if account_id.is_empty() {
        let me_url = format!("{api_base}{CLINE_USERS_ME_PATH}");
        if let Ok(payload) =
            cline_fetch_json(http, &me_url, &credential.access_token, context, timeout_ms).await
            && let Some(data) = payload.get("data").filter(|value| value.is_object())
        {
            account_id = clean_secret(data.get("id").and_then(Value::as_str)).unwrap_or_default();
            if email.is_empty() {
                email = clean_secret(data.get("email").and_then(Value::as_str)).unwrap_or_default();
            }
        }
    }
    if context.cancel.is_cancelled() {
        return vec![cline_error_row(
            "unavailable",
            updated_at,
            &credential.source,
        )];
    }

    let mut credit_window = None;
    let mut spend_window = None;
    if !account_id.is_empty() {
        let balance_url = format!(
            "{api_base}/api/v1/users/{}/balance",
            encode_uri_component(&account_id)
        );
        if let Ok(payload) = cline_fetch_json(
            http,
            &balance_url,
            &credential.access_token,
            context,
            timeout_ms,
        )
        .await
            && payload.get("success") == Some(&Value::Bool(true))
            && let Some(data) = payload.get("data").filter(|value| value.is_object())
            && let Some(balance) =
                factory_number_or_null(data.get("balance")).filter(|value| *value >= 0.0)
        {
            credit_window = Some(json!({
                "kind":"billing","metric":"credits","label":"Credits",
                "remaining": number_json(balance / 1_000_000.0),
                "currency":"CREDITS","showMeter":false
            }));
        }
        if context.cancel.is_cancelled() {
            return vec![cline_error_row(
                "unavailable",
                updated_at,
                &credential.source,
            )];
        }
        let (start, end) = cline_local_dates(now_ms);
        let usages_url = format!(
            "{api_base}/api/v1/users/{}/usages/daily?startDate={start}&endDate={end}",
            encode_uri_component(&account_id)
        );
        if let Ok(payload) = cline_fetch_json(
            http,
            &usages_url,
            &credential.access_token,
            context,
            timeout_ms,
        )
        .await
            && payload.get("success") == Some(&Value::Bool(true))
            && let Some(items) = payload
                .get("data")
                .and_then(|data| data.get("items"))
                .and_then(Value::as_array)
        {
            let spend = items
                .iter()
                .filter(|item| !cline_is_free_item(item))
                .filter_map(|item| factory_number_or_null(item.get("costUsd")))
                .filter(|cost| *cost > 0.0)
                .sum::<f64>()
                / 100_000_000.0;
            if spend > 0.0 {
                spend_window = Some(json!({
                    "kind":"billing","metric":"spend","label":"Usage credits",
                    "used": number_json(spend),"limit":null,
                    "currency":"USD","showMeter":false
                }));
            }
        }
    }

    let mut readings = plan_windows;
    if let Some(window) = credit_window {
        readings.push(window)
    }
    if let Some(window) = spend_window {
        readings.push(window)
    }
    let status = plan_status.unwrap_or(if readings.is_empty() {
        "unavailable"
    } else {
        "ok"
    });
    if readings.is_empty() && plan_status.is_none() {
        return vec![cline_error_row(status, updated_at, &credential.source)];
    }
    vec![cline_provider_result(
        credential,
        &account_id,
        &email,
        status,
        updated_at,
        readings,
    )]
}

fn manus_values_fingerprint(values: &[(String, Value)]) -> String {
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    hash_key(&[&serde_json::to_string(&sorted).unwrap_or_else(|_| String::from("[]"))])
}

fn manus_state_key(namespace: &str, fingerprint: &str) -> String {
    format!("account-slot:manus:{namespace}:{fingerprint}")
}

#[derive(Clone, Default)]
struct ManusIdentity {
    account_key: String,
    aliases: Vec<String>,
}

#[derive(Clone)]
struct ManusAccount {
    id: String,
    values: Option<HashMap<String, Value>>,
    provisional: String,
    account_key: String,
    aliases: Vec<String>,
    known: bool,
    discovered: bool,
    fingerprint: String,
}

fn describe_manus_account(
    id: String,
    values: Option<HashMap<String, Value>>,
    stored_key: String,
    fingerprint_values: Vec<(String, Value)>,
    state: &std::sync::Mutex<HashMap<String, ManusIdentity>>,
    previous_keys: &HashSet<String>,
    discovered: bool,
) -> ManusAccount {
    let namespace = if values.is_some() {
        format!("slot:{id}")
    } else {
        String::from("default")
    };
    let provisional = hash_key(&["manus", "account-slot", &namespace]);
    let fingerprint = manus_values_fingerprint(&fingerprint_values);
    let remembered = state
        .lock()
        .unwrap()
        .get(&manus_state_key(&namespace, &fingerprint))
        .cloned();
    let (account_key, aliases, known) = if let Some(identity) = remembered {
        (identity.account_key, identity.aliases, true)
    } else if !stored_key.is_empty() {
        (stored_key, Vec::new(), true)
    } else if previous_keys.contains(&provisional) {
        (provisional.clone(), Vec::new(), true)
    } else {
        (provisional.clone(), Vec::new(), false)
    };
    ManusAccount {
        id,
        values,
        provisional,
        account_key,
        aliases,
        known,
        discovered,
        fingerprint,
    }
}

fn manus_default_pairs(config: &Value, env: &HashMap<String, String>) -> Vec<(String, Value)> {
    let value = if let Some(value) = config
        .get("manusSessionToken")
        .filter(|value| jssemantics::truthy(value))
    {
        value.clone()
    } else {
        let mut resolved = Value::String(String::new());
        for name in [
            "TOKEN_MONITOR_MANUS_SESSION_TOKEN",
            "MANUS_SESSION_TOKEN",
            "MANUS_COOKIE",
        ] {
            if let Some(raw) = env.get(name).filter(|value| !value.is_empty()) {
                let normalized = normalize_manus_session_token_value(&Value::String(raw.clone()));
                resolved = Value::String(if normalized.is_empty() {
                    raw.clone()
                } else {
                    normalized
                });
                break;
            }
        }
        resolved
    };
    vec![(String::from("manusSessionToken"), value)]
}

fn manus_reports_key(row: &Value, key: &str) -> bool {
    row.get("accountKey").and_then(Value::as_str) == Some(key)
        || row
            .get("accountKeyAliases")
            .and_then(Value::as_array)
            .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(key)))
}

fn manus_scope_keyless(config: &Value, scope_key: &str) -> bool {
    config
        .get("previousLimits")
        .and_then(|limits| limits.get("providers"))
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("provider").and_then(Value::as_str) == Some("manus")
                    && manus_reports_key(row, scope_key)
            })
        })
}

fn manus_answers_scope(row: &Value, scope_key: &str, keyless: bool) -> bool {
    let key = row
        .get("accountKey")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if key.is_empty() {
        keyless
    } else {
        manus_reports_key(row, scope_key)
    }
}

fn manus_accounts(
    config: &Value,
    env: &HashMap<String, String>,
    home: &std::path::Path,
    state: &std::sync::Mutex<HashMap<String, ManusIdentity>>,
) -> (Vec<ManusAccount>, bool) {
    let previous_keys: HashSet<String> = config
        .get("previousLimits")
        .and_then(|limits| limits.get("providers"))
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|row| row.get("provider").and_then(Value::as_str) == Some("manus"))
                .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
                .filter(|key| !key.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let mut accounts = Vec::new();
    let mut discovery_failed = false;
    match read_manus_desktop_session(home, env) {
        Ok(session) => {
            let seed = if session.user_id.is_empty() {
                session.token.as_str()
            } else {
                session.user_id.as_str()
            };
            let stored = hash_key(&["manus", seed]);
            let mut values = HashMap::new();
            values.insert(
                String::from("manusSessionToken"),
                Value::String(session.token.clone()),
            );
            let pairs = vec![(
                String::from("manusSessionToken"),
                Value::String(session.token),
            )];
            let fingerprint = manus_values_fingerprint(&pairs);
            accounts.push(describe_manus_account(
                format!("discovered-{fingerprint}"),
                Some(values),
                stored,
                pairs,
                state,
                &previous_keys,
                true,
            ));
        }
        Err(ManusDiscoveryStatus::NotConfigured) => {}
        Err(_) => discovery_failed = true,
    }
    if manus_session_value(config, env).is_some() {
        accounts.push(describe_manus_account(
            String::from("environment"),
            None,
            String::new(),
            manus_default_pairs(config, env),
            state,
            &previous_keys,
            false,
        ));
    }
    let current: HashSet<String> = accounts
        .iter()
        .map(|account| account.account_key.clone())
        .collect();
    for account in &mut accounts {
        account.aliases.retain(|alias| !current.contains(alias));
    }
    (accounts, discovery_failed)
}

fn manus_scoped_accounts(
    accounts: Vec<ManusAccount>,
    scope_key: &str,
    keyless: bool,
) -> (Vec<ManusAccount>, bool, bool) {
    if let Some(index) = accounts
        .iter()
        .position(|account| account.provisional == scope_key)
    {
        return (vec![accounts[index].clone()], keyless, keyless);
    }
    if let Some(index) = accounts
        .iter()
        .position(|account| account.account_key == scope_key)
    {
        return (vec![accounts[index].clone()], keyless, false);
    }
    if let Some(index) = accounts
        .iter()
        .position(|account| account.aliases.iter().any(|alias| alias == scope_key))
    {
        return (vec![accounts[index].clone()], false, false);
    }
    (
        accounts
            .into_iter()
            .filter(|account| account.values.is_none() && !account.known)
            .collect(),
        keyless,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
async fn fetch_manus_account(
    account: &ManusAccount,
    config: &Value,
    env: &HashMap<String, String>,
    context: &ProbeContext,
    http: &ProbeHttp,
    credits_url: &str,
    timeout_ms: u64,
    updated_at: &str,
) -> Vec<Value> {
    let mut account_config = config.clone();
    if let Some(object) = account_config.as_object_mut() {
        object.remove("manusAmbientAccounts");
        object.remove("manusAccountSlots");
        if let Some(values) = &account.values {
            object.insert(String::from("manusSessionToken"), Value::Null);
            for (key, value) in values {
                object.insert(key.clone(), value.clone());
            }
        }
    }
    let supplied = manus_session_value(&account_config, env);
    let normalized = supplied
        .as_ref()
        .map(normalize_manus_session_token_value)
        .unwrap_or_default();
    let source_detail = if account.discovered { "app" } else { "managed" };
    if supplied.is_some() && normalized.is_empty() {
        return fetch_manus_with_token(
            &ManusSession::default(),
            true,
            source_detail,
            context,
            http,
            credits_url,
            timeout_ms,
            updated_at,
        )
        .await;
    }
    if normalized.is_empty() {
        return vec![manus_error_row(
            "notConfigured",
            updated_at,
            "",
            "",
            source_detail,
        )];
    }
    let (user_id, email) = manus_session_claims(&normalized);
    let session = ManusSession {
        token: normalized,
        user_id,
        email,
    };
    fetch_manus_with_token(
        &session,
        false,
        source_detail,
        context,
        http,
        credits_url,
        timeout_ms,
        updated_at,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fetch_manus(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    credits_url: String,
    timeout_ms: u64,
    state: Arc<std::sync::Mutex<HashMap<String, ManusIdentity>>>,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let home = manus_home_dir(&request.config, &env);
    let (accounts, discovery_failed) = manus_accounts(&request.config, &env, &home, &state);
    let scope = request.config.get("limitRefreshScope");
    let scope_key = scope
        .filter(|scope| {
            scope.get("provider").and_then(Value::as_str) == Some("manus")
                && scope
                    .get("accountKey")
                    .and_then(Value::as_str)
                    .is_some_and(|key| !key.is_empty())
        })
        .and_then(|scope| scope.get("accountKey"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let keyless = if scope_key.is_empty() {
        false
    } else {
        manus_scope_keyless(&request.config, &scope_key)
    };
    let (accounts, scope_keyless, scope_filter_disabled) = if scope_key.is_empty() {
        (accounts, false, false)
    } else {
        manus_scoped_accounts(accounts, &scope_key, keyless)
    };
    let mut answered = Vec::new();
    let mut successful: HashMap<String, Vec<Value>> = HashMap::new();
    let mut complete = true;
    for account in &accounts {
        if context.cancel.is_cancelled() {
            complete = false;
            break;
        }
        let fingerprint = if account.values.is_some() {
            account.fingerprint.clone()
        } else {
            manus_values_fingerprint(&manus_default_pairs(&request.config, &env))
        };
        let mut answers = if let Some(cached) = successful.get(&fingerprint) {
            cached.clone()
        } else {
            fetch_manus_account(
                account,
                &request.config,
                &env,
                &context,
                &http,
                &credits_url,
                timeout_ms,
                &updated_at,
            )
            .await
        };
        if !scope_key.is_empty() && !scope_filter_disabled {
            answers.retain(|row| manus_answers_scope(row, &scope_key, scope_keyless));
        }
        if answers
            .iter()
            .any(|row| row.get("status").and_then(Value::as_str) == Some("ok"))
        {
            successful.insert(fingerprint, answers.clone());
        }
        if answers.is_empty() && !scope_key.is_empty() && !scope_keyless {
            continue;
        }
        if answers.is_empty() {
            answers.push(manus_error_row(
                "unavailable",
                &updated_at,
                "",
                "",
                "managed",
            ));
        }
        for row in answers {
            let mut row = row;
            if account.discovered
                && let Some(object) = row.as_object_mut()
            {
                object.insert(String::from("sourceDetail"), json!("app"));
            }
            let account_key = if !scope_key.is_empty() {
                scope_key.clone()
            } else {
                row.get("accountKey")
                    .and_then(Value::as_str)
                    .filter(|key| !key.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| account.account_key.clone())
            };
            let moved = account.known && account_key != account.account_key;
            answered.push((account.clone(), row, account_key, moved));
        }
    }
    if context.cancel.is_cancelled() {
        complete = false;
    }
    let live: HashSet<String> = answered.iter().map(|(_, _, key, _)| key.clone()).collect();
    let mut rows: Vec<Value> = Vec::new();
    let mut emitted: HashMap<String, usize> = HashMap::new();
    for (account, row, account_key, moved) in &answered {
        let mut aliases = account.aliases.clone();
        if *moved && !aliases.contains(&account.account_key) {
            aliases.push(account.account_key.clone());
        }
        aliases = aliases
            .into_iter()
            .filter(|alias| !live.contains(alias))
            .fold(Vec::new(), |mut out, alias| {
                if !out.contains(&alias) {
                    out.push(alias);
                }
                out
            });
        if aliases.len() > 8 {
            aliases = aliases.split_off(aliases.len() - 8);
        }
        if scope_key.is_empty() && complete {
            let namespace = if account.values.is_some() {
                format!("slot:{}", account.id)
            } else {
                String::from("default")
            };
            let pairs: Vec<(String, Value)> = account
                .values
                .as_ref()
                .map(|values| {
                    values
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect()
                })
                .unwrap_or_else(|| manus_default_pairs(&request.config, &env));
            state.lock().unwrap().insert(
                manus_state_key(&namespace, &manus_values_fingerprint(&pairs)),
                ManusIdentity {
                    account_key: account_key.clone(),
                    aliases: aliases.clone(),
                },
            );
        }
        let mut emit = row.clone();
        if let Some(object) = emit.as_object_mut() {
            object.insert(String::from("accountKey"), json!(account_key));
            object.remove("accountKeyAliases");
            if !aliases.is_empty() {
                object.insert(
                    String::from("accountKeyAliases"),
                    Value::Array(aliases.iter().map(|alias| json!(alias)).collect()),
                );
            }
        }
        emit = normalized_manus_row(emit);
        if let Some(index) = emitted.get(account_key).copied().or_else(|| {
            rows.iter().position(|existing| {
                manus_reports_key(existing, account_key)
                    || existing
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .is_some_and(|existing_key| manus_reports_key(&emit, existing_key))
            })
        }) {
            let keep_new = rows[index].get("status").and_then(Value::as_str) != Some("ok")
                && emit.get("status").and_then(Value::as_str) == Some("ok");
            let (kept, dropped) = if keep_new {
                (emit.clone(), rows[index].clone())
            } else {
                (rows[index].clone(), emit.clone())
            };
            let mut kept_aliases: Vec<String> = kept
                .get("accountKeyAliases")
                .and_then(Value::as_array)
                .map(|aliases| {
                    aliases
                        .iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(dropped_key) = dropped.get("accountKey").and_then(Value::as_str)
                && dropped_key
                    != kept
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                && !kept_aliases.iter().any(|alias| alias == dropped_key)
            {
                kept_aliases.push(String::from(dropped_key));
            }
            if let Some(dropped_aliases) =
                dropped.get("accountKeyAliases").and_then(Value::as_array)
            {
                for alias in dropped_aliases.iter().filter_map(Value::as_str) {
                    if !kept_aliases.iter().any(|seen| seen == alias) {
                        kept_aliases.push(String::from(alias));
                    }
                }
            }
            let kept_key = kept
                .get("accountKey")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            kept_aliases.retain(|alias| alias != &kept_key);
            if kept_aliases.len() > 8 {
                kept_aliases = kept_aliases.split_off(kept_aliases.len() - 8);
            }
            let mut replacement = kept;
            if let Some(object) = replacement.as_object_mut() {
                object.remove("accountKeyAliases");
                if !kept_aliases.is_empty() {
                    object.insert(
                        String::from("accountKeyAliases"),
                        Value::Array(kept_aliases.iter().map(|alias| json!(alias)).collect()),
                    );
                }
            }
            rows[index] = normalized_manus_row(replacement);
        } else {
            emitted.insert(account_key.clone(), rows.len());
            rows.push(emit);
        }
    }
    if scope_key.is_empty() && complete {
        let previous_rows: Vec<Value> = request
            .config
            .get("previousLimits")
            .and_then(|limits| limits.get("providers"))
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter(|row| {
                        row.get("provider").and_then(Value::as_str) == Some("manus")
                            && row
                                .get("accountKey")
                                .and_then(Value::as_str)
                                .is_some_and(|key| !key.is_empty())
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let emitted_keys: HashSet<String> = rows
            .iter()
            .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
            .map(String::from)
            .collect();
        let previous_app_keys: HashSet<String> = previous_rows
            .iter()
            .filter(|row| row.get("sourceDetail").and_then(Value::as_str) == Some("app"))
            .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
            .map(String::from)
            .collect();
        let unresolved_discovery = answered.iter().any(|(account, row, account_key, _)| {
            account.discovered
                && row.get("status").and_then(Value::as_str) != Some("ok")
                && !previous_rows
                    .iter()
                    .filter(|previous| {
                        previous.get("sourceDetail").and_then(Value::as_str) == Some("app")
                    })
                    .any(|previous| {
                        previous.get("accountKey").and_then(Value::as_str)
                            == Some(account_key.as_str())
                            && (previous.get("status").and_then(Value::as_str) == Some("ok")
                                || previous
                                    .get("windows")
                                    .and_then(Value::as_array)
                                    .is_some_and(|windows| !windows.is_empty()))
                    })
        });
        let mut retired_keys = HashSet::new();
        for previous in previous_rows {
            let Some(key) = previous.get("accountKey").and_then(Value::as_str) else {
                continue;
            };
            if !retired_keys.insert(String::from(key)) {
                continue;
            }
            let app_reading = previous_app_keys.contains(key);
            if !emitted_keys.contains(key)
                && !(app_reading && (discovery_failed || unresolved_discovery))
            {
                rows.push(json!({"provider": "manus", "accountKey": key, "removed": true}));
            }
        }
    }
    ProbeOutcome::Rows(rows)
}

fn cline_values_fingerprint(values: &[(String, Value)]) -> String {
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    hash_key(&[&serde_json::to_string(&sorted).unwrap_or_else(|_| String::from("[]"))])
}

fn cline_state_key(namespace: &str, fingerprint: &str) -> String {
    format!("account-slot:cline:{namespace}:{fingerprint}")
}

#[derive(Clone, Default)]
struct ClineIdentity {
    account_key: String,
    aliases: Vec<String>,
}

#[derive(Clone)]
struct ClineAccount {
    credential_override: Option<ClineCredential>,
    id: String,
    values: Option<HashMap<String, Value>>,
    provisional: String,
    account_key: String,
    aliases: Vec<String>,
    known: bool,
    discovered: bool,
    fingerprint: String,
}

#[allow(clippy::too_many_arguments)]
fn describe_cline_account(
    id: String,
    values: Option<HashMap<String, Value>>,
    stored_key: String,
    fingerprint_values: Vec<(String, Value)>,
    state: &std::sync::Mutex<HashMap<String, ClineIdentity>>,
    previous_keys: &HashSet<String>,
    discovered: bool,
    credential_override: Option<ClineCredential>,
) -> ClineAccount {
    let namespace = if values.is_some() {
        format!("slot:{id}")
    } else {
        String::from("default")
    };
    let provisional = hash_key(&["cline", "account-slot", &namespace]);
    let fingerprint = cline_values_fingerprint(&fingerprint_values);
    let remembered = state
        .lock()
        .unwrap()
        .get(&cline_state_key(&namespace, &fingerprint))
        .cloned();
    let (account_key, aliases, known) = if let Some(identity) = remembered {
        (identity.account_key, identity.aliases, true)
    } else if !stored_key.is_empty() {
        (stored_key, Vec::new(), true)
    } else if previous_keys.contains(&provisional) {
        (provisional.clone(), Vec::new(), true)
    } else {
        (provisional.clone(), Vec::new(), false)
    };
    ClineAccount {
        credential_override,
        id,
        values,
        provisional,
        account_key,
        aliases,
        known,
        discovered,
        fingerprint,
    }
}

fn cline_default_pairs(config: &Value, env: &HashMap<String, String>) -> Vec<(String, Value)> {
    let value = if let Some(value) = config
        .get("clineApiKey")
        .filter(|value| jssemantics::truthy(value))
    {
        value.clone()
    } else {
        Value::String(cline_api_key(&Value::Object(Map::new()), env))
    };
    vec![(String::from("clineApiKey"), value)]
}

fn cline_reports_key(row: &Value, key: &str) -> bool {
    row.get("accountKey").and_then(Value::as_str) == Some(key)
        || row
            .get("accountKeyAliases")
            .and_then(Value::as_array)
            .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(key)))
}

fn cline_scope_keyless(config: &Value, scope_key: &str) -> bool {
    config
        .get("previousLimits")
        .and_then(|limits| limits.get("providers"))
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("provider").and_then(Value::as_str) == Some("cline")
                    && cline_reports_key(row, scope_key)
            })
        })
}

fn cline_answers_scope(row: &Value, scope_key: &str, keyless: bool) -> bool {
    let key = row
        .get("accountKey")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if key.is_empty() {
        keyless
    } else {
        cline_reports_key(row, scope_key)
    }
}

fn cline_accounts(
    config: &Value,
    env: &HashMap<String, String>,
    home: &std::path::Path,
    state: &std::sync::Mutex<HashMap<String, ClineIdentity>>,
) -> (Vec<ClineAccount>, bool) {
    let previous_keys: HashSet<String> = config
        .get("previousLimits")
        .and_then(|limits| limits.get("providers"))
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|row| row.get("provider").and_then(Value::as_str) == Some("cline"))
                .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
                .filter(|key| !key.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let mut accounts = Vec::new();
    let mut discovery_failed = false;
    match discover_cline_session(env, home) {
        Ok(Some(session)) => {
            let stored = if session.account_seed.is_empty() {
                String::new()
            } else {
                hash_key(&["cline", &session.account_seed])
            };
            let mut values = HashMap::new();
            values.insert(
                String::from("clineApiKey"),
                Value::String(session.access_token.clone()),
            );
            let pairs = vec![(
                String::from("clineApiKey"),
                Value::String(session.access_token.clone()),
            )];
            let fingerprint = cline_values_fingerprint(&pairs);
            accounts.push(describe_cline_account(
                format!("discovered-{fingerprint}"),
                Some(values),
                stored,
                pairs,
                state,
                &previous_keys,
                true,
                Some(session),
            ));
        }
        Ok(None) => {}
        Err(_) => discovery_failed = true,
    }
    if cline_default_pairs(config, env)
        .iter()
        .any(|(_, value)| jssemantics::truthy(value))
    {
        accounts.push(describe_cline_account(
            String::from("environment"),
            None,
            String::new(),
            cline_default_pairs(config, env),
            state,
            &previous_keys,
            false,
            None,
        ));
    }
    let current: HashSet<String> = accounts
        .iter()
        .map(|account| account.account_key.clone())
        .collect();
    for account in &mut accounts {
        account.aliases.retain(|alias| !current.contains(alias));
    }
    (accounts, discovery_failed)
}

fn cline_scoped_accounts(
    accounts: Vec<ClineAccount>,
    scope_key: &str,
    keyless: bool,
) -> (Vec<ClineAccount>, bool, bool) {
    if let Some(index) = accounts
        .iter()
        .position(|account| account.provisional == scope_key)
    {
        return (vec![accounts[index].clone()], keyless, keyless);
    }
    if let Some(index) = accounts
        .iter()
        .position(|account| account.account_key == scope_key)
    {
        return (vec![accounts[index].clone()], keyless, false);
    }
    if let Some(index) = accounts
        .iter()
        .position(|account| account.aliases.iter().any(|alias| alias == scope_key))
    {
        return (vec![accounts[index].clone()], false, false);
    }
    (
        accounts
            .into_iter()
            .filter(|account| account.values.is_none() && !account.known)
            .collect(),
        keyless,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
async fn fetch_cline_account(
    account: &ClineAccount,
    config: &Value,
    env: &HashMap<String, String>,
    context: &ProbeContext,
    http: &ProbeHttp,
    api_base: &str,
    timeout_ms: u64,
    updated_at: &str,
) -> Vec<Value> {
    let mut account_config = config.clone();
    if let Some(object) = account_config.as_object_mut() {
        object.remove("clineAmbientAccounts");
        object.remove("clineAccountSlots");
        if let Some(values) = &account.values {
            object.insert(String::from("clineApiKey"), Value::Null);
            for (key, value) in values {
                object.insert(key.clone(), value.clone());
            }
        }
    }
    let home = cline_home_dir(&account_config, env);
    let credential = if let Some(credential) = &account.credential_override {
        credential.clone()
    } else {
        if cline_api_key(&account_config, env).is_empty() {
            return vec![cline_error_row("notConfigured", updated_at, "oauth")];
        }
        match resolve_cline_credential(&account_config, env, &home) {
            Ok(credential) => credential,
            Err(status) => return vec![cline_error_row(status, updated_at, "oauth")],
        }
    };
    fetch_cline_with_credential(
        &credential,
        context,
        http,
        api_base,
        timeout_ms,
        updated_at,
        wall_now_ms(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fetch_cline(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    api_base: String,
    timeout_ms: u64,
    state: Arc<std::sync::Mutex<HashMap<String, ClineIdentity>>>,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let home = cline_home_dir(&request.config, &env);
    let (accounts, discovery_failed) = cline_accounts(&request.config, &env, &home, &state);
    let scope = request.config.get("limitRefreshScope");
    let scope_key = scope
        .filter(|scope| {
            scope.get("provider").and_then(Value::as_str) == Some("cline")
                && scope
                    .get("accountKey")
                    .and_then(Value::as_str)
                    .is_some_and(|key| !key.is_empty())
        })
        .and_then(|scope| scope.get("accountKey"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let keyless = if scope_key.is_empty() {
        false
    } else {
        cline_scope_keyless(&request.config, &scope_key)
    };
    let (accounts, scope_keyless, scope_filter_disabled) = if scope_key.is_empty() {
        (accounts, false, false)
    } else {
        cline_scoped_accounts(accounts, &scope_key, keyless)
    };
    let mut answered = Vec::new();
    let mut successful: HashMap<String, Vec<Value>> = HashMap::new();
    let mut complete = true;
    for account in &accounts {
        if context.cancel.is_cancelled() {
            complete = false;
            break;
        }
        let fingerprint = if account.values.is_some() {
            account.fingerprint.clone()
        } else {
            cline_values_fingerprint(&cline_default_pairs(&request.config, &env))
        };
        let mut answers = if let Some(cached) = successful.get(&fingerprint) {
            cached.clone()
        } else {
            fetch_cline_account(
                account,
                &request.config,
                &env,
                &context,
                &http,
                &api_base,
                timeout_ms,
                &updated_at,
            )
            .await
        };
        if !scope_key.is_empty() && !scope_filter_disabled {
            answers.retain(|row| cline_answers_scope(row, &scope_key, scope_keyless));
        }
        if answers
            .iter()
            .any(|row| row.get("status").and_then(Value::as_str) == Some("ok"))
        {
            successful.insert(fingerprint, answers.clone());
        }
        if answers.is_empty() && !scope_key.is_empty() && !scope_keyless {
            continue;
        }
        if answers.is_empty() {
            answers.push(cline_error_row("unavailable", &updated_at, "oauth"));
        }
        for row in answers {
            let mut row = row;
            if account.discovered
                && let Some(object) = row.as_object_mut()
            {
                object.insert(String::from("sourceDetail"), json!("app"));
            }
            let account_key = if !scope_key.is_empty() {
                scope_key.clone()
            } else {
                row.get("accountKey")
                    .and_then(Value::as_str)
                    .filter(|key| !key.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| account.account_key.clone())
            };
            let moved = account.known && account_key != account.account_key;
            answered.push((account.clone(), row, account_key, moved));
        }
    }
    if context.cancel.is_cancelled() {
        complete = false;
    }
    let live: HashSet<String> = answered.iter().map(|(_, _, key, _)| key.clone()).collect();
    let mut rows: Vec<Value> = Vec::new();
    let mut emitted: HashMap<String, usize> = HashMap::new();
    for (account, row, account_key, moved) in &answered {
        let reported_aliases: Vec<String> = row
            .get("accountKeyAliases")
            .and_then(Value::as_array)
            .map(|aliases| {
                aliases
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let mut aliases = account.aliases.clone();
        for alias in &reported_aliases {
            if !aliases.contains(alias) {
                aliases.push(alias.clone());
            }
        }
        if *moved && !aliases.contains(&account.account_key) {
            aliases.push(account.account_key.clone());
        }
        aliases = aliases
            .into_iter()
            .filter(|alias| !live.contains(alias))
            .fold(Vec::new(), |mut out, alias| {
                if !out.contains(&alias) {
                    out.push(alias);
                }
                out
            });
        if aliases.len() > 8 {
            aliases = aliases.split_off(aliases.len() - 8);
        }
        if scope_key.is_empty() && complete {
            let namespace = if account.values.is_some() {
                format!("slot:{}", account.id)
            } else {
                String::from("default")
            };
            let pairs: Vec<(String, Value)> = account
                .values
                .as_ref()
                .map(|values| {
                    values
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect()
                })
                .unwrap_or_else(|| cline_default_pairs(&request.config, &env));
            let mut state_aliases = aliases.clone();
            for alias in &reported_aliases {
                let ambient_live = answered
                    .iter()
                    .any(|(other, _, key, _)| other.discovered && key == alias);
                if ambient_live && !state_aliases.contains(alias) {
                    state_aliases.push(alias.clone());
                }
            }
            state.lock().unwrap().insert(
                cline_state_key(&namespace, &cline_values_fingerprint(&pairs)),
                ClineIdentity {
                    account_key: account_key.clone(),
                    aliases: state_aliases,
                },
            );
        }
        let mut emit = row.clone();
        if let Some(object) = emit.as_object_mut() {
            object.insert(String::from("accountKey"), json!(account_key));
            object.remove("accountKeyAliases");
            if !aliases.is_empty() {
                object.insert(
                    String::from("accountKeyAliases"),
                    Value::Array(aliases.iter().map(|alias| json!(alias)).collect()),
                );
            }
        }
        emit = normalized_cline_row(emit);
        if let Some(index) = emitted.get(account_key).copied().or_else(|| {
            rows.iter().position(|existing| {
                cline_reports_key(existing, account_key)
                    || existing
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .is_some_and(|existing_key| cline_reports_key(row, existing_key))
            })
        }) {
            let keep_new = rows[index].get("status").and_then(Value::as_str) != Some("ok")
                && emit.get("status").and_then(Value::as_str) == Some("ok");
            let (kept, dropped) = if keep_new {
                (emit.clone(), rows[index].clone())
            } else {
                (rows[index].clone(), emit.clone())
            };
            let mut kept_aliases: Vec<String> = kept
                .get("accountKeyAliases")
                .and_then(Value::as_array)
                .map(|aliases| {
                    aliases
                        .iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(dropped_key) = dropped.get("accountKey").and_then(Value::as_str)
                && dropped_key
                    != kept
                        .get("accountKey")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                && !kept_aliases.iter().any(|alias| alias == dropped_key)
            {
                kept_aliases.push(String::from(dropped_key));
            }
            if let Some(dropped_aliases) =
                dropped.get("accountKeyAliases").and_then(Value::as_array)
            {
                for alias in dropped_aliases.iter().filter_map(Value::as_str) {
                    if !kept_aliases.iter().any(|seen| seen == alias) {
                        kept_aliases.push(String::from(alias));
                    }
                }
            }
            let kept_key = kept
                .get("accountKey")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            kept_aliases.retain(|alias| alias != &kept_key);
            if kept_aliases.len() > 8 {
                kept_aliases = kept_aliases.split_off(kept_aliases.len() - 8);
            }
            let mut replacement = kept;
            if let Some(object) = replacement.as_object_mut() {
                object.remove("accountKeyAliases");
                if !kept_aliases.is_empty() {
                    object.insert(
                        String::from("accountKeyAliases"),
                        Value::Array(kept_aliases.iter().map(|alias| json!(alias)).collect()),
                    );
                }
            }
            rows[index] = normalized_cline_row(replacement);
        } else {
            emitted.insert(account_key.clone(), rows.len());
            rows.push(emit);
        }
    }
    if scope_key.is_empty() && complete {
        let previous_rows: Vec<Value> = request
            .config
            .get("previousLimits")
            .and_then(|limits| limits.get("providers"))
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter(|row| {
                        row.get("provider").and_then(Value::as_str) == Some("cline")
                            && row
                                .get("accountKey")
                                .and_then(Value::as_str)
                                .is_some_and(|key| !key.is_empty())
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let emitted_keys: HashSet<String> = rows
            .iter()
            .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
            .map(String::from)
            .collect();
        let previous_app_keys: HashSet<String> = previous_rows
            .iter()
            .filter(|row| row.get("sourceDetail").and_then(Value::as_str) == Some("app"))
            .filter_map(|row| row.get("accountKey").and_then(Value::as_str))
            .map(String::from)
            .collect();
        let unresolved_discovery = answered.iter().any(|(account, row, account_key, _)| {
            account.discovered
                && row.get("status").and_then(Value::as_str) != Some("ok")
                && !previous_rows
                    .iter()
                    .filter(|previous| {
                        previous.get("sourceDetail").and_then(Value::as_str) == Some("app")
                    })
                    .any(|previous| {
                        previous.get("accountKey").and_then(Value::as_str)
                            == Some(account_key.as_str())
                            && (previous.get("status").and_then(Value::as_str) == Some("ok")
                                || previous
                                    .get("windows")
                                    .and_then(Value::as_array)
                                    .is_some_and(|windows| !windows.is_empty()))
                    })
        });
        let mut retired_keys = HashSet::new();
        for previous in previous_rows {
            let Some(key) = previous.get("accountKey").and_then(Value::as_str) else {
                continue;
            };
            if !retired_keys.insert(String::from(key)) {
                continue;
            }
            let app_reading = previous_app_keys.contains(key);
            if !emitted_keys.contains(key)
                && !(app_reading && (discovery_failed || unresolved_discovery))
            {
                rows.push(json!({"provider": "cline", "accountKey": key, "removed": true}));
            }
        }
    }
    ProbeOutcome::Rows(rows)
}

const THIRD_PARTY_PROVIDER_ID: &str = "thirdparty";
const THIRD_PARTY_ENV_ACCOUNT_NAME: &str = "environment";
const NEWAPI_STATUS_PATH: &str = "/api/status";
const NEWAPI_ACCOUNT_PATH: &str = "/api/user/self";
const NEWAPI_TOKEN_USAGE_PATH: &str = "/api/usage/token/";
const NEWAPI_ENRICHMENT_DEADLINE_MS: u64 = 3_000;
const THIRD_PARTY_DEFAULT_QUOTA_PER_UNIT: f64 = 500_000.0;

/// Endpoint selection is itself the provider contract: NewAPI-compatible
/// instances are configured through TOKEN_MONITOR_NEWAPI_BASE_URL.
pub fn thirdparty_registry(env: HashMap<String, String>) -> LimitsFetcherRegistry {
    thirdparty_registry_with_enrichment_timeout(env, NEWAPI_ENRICHMENT_DEADLINE_MS)
}

pub fn thirdparty_registry_with_enrichment_timeout(
    env: HashMap<String, String>,
    enrichment_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::proxied_no_redirect(&env);
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        Box::pin(async move {
            fetch_thirdparty(request, context, env, http, enrichment_timeout_ms).await
        })
    });
    registry_from_fetchers(vec![("thirdparty", fetcher)])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThirdpartyAdapter {
    NewapiAccount,
    NewapiToken,
}

impl ThirdpartyAdapter {
    fn id(self) -> &'static str {
        match self {
            Self::NewapiAccount => "newapi-account",
            Self::NewapiToken => "newapi-token",
        }
    }

    fn plan_label(self) -> &'static str {
        match self {
            Self::NewapiAccount => "Account",
            Self::NewapiToken => "API key",
        }
    }
}

#[derive(Clone)]
struct ThirdpartyAccount {
    adapter: ThirdpartyAdapter,
    base_url: String,
    access_token: String,
    user_id: String,
    api_key: String,
}

#[derive(Clone, Copy, Debug)]
enum ThirdpartyRequestFailure {
    Status(u16),
    Transport,
}

impl ThirdpartyRequestFailure {
    fn provider_status(self) -> &'static str {
        match self {
            Self::Status(status) => status_for_http(status),
            Self::Transport => "unavailable",
        }
    }
}

fn thirdparty_base_url(raw: Option<&String>) -> Option<String> {
    let raw = clean_secret(raw.map(String::as_str))?;
    let mut url = reqwest::Url::parse(&raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some_and(|query| !query.is_empty())
        || url.fragment().is_some_and(|fragment| !fragment.is_empty())
    {
        return None;
    }
    let mut path = url.path().trim_end_matches('/').to_string();
    if path.len() >= 3 && path.as_bytes()[path.len() - 3..].eq_ignore_ascii_case(b"/v1") {
        path.truncate(path.len() - 3);
    }
    if path.is_empty() {
        path.push('/');
    }
    url.set_path(&path);
    let mut text = url.to_string();
    if text.ends_with('/') {
        text.pop();
    }
    Some(text)
}

fn thirdparty_configured_account(env: &HashMap<String, String>) -> Option<ThirdpartyAccount> {
    let base_url = thirdparty_base_url(env.get("TOKEN_MONITOR_NEWAPI_BASE_URL"));
    let access_token = clean_secret(
        env.get("TOKEN_MONITOR_NEWAPI_ACCESS_TOKEN")
            .map(String::as_str),
    );
    if access_token.is_some() {
        let access_token = access_token?;
        return base_url.map(|base_url| ThirdpartyAccount {
            adapter: ThirdpartyAdapter::NewapiAccount,
            base_url,
            access_token,
            user_id: clean_secret(env.get("TOKEN_MONITOR_NEWAPI_USER_ID").map(String::as_str))
                .unwrap_or_default(),
            api_key: String::new(),
        });
    }
    let api_key = clean_secret(env.get("TOKEN_MONITOR_NEWAPI_API_KEY").map(String::as_str))?;
    base_url.map(|base_url| ThirdpartyAccount {
        adapter: ThirdpartyAdapter::NewapiToken,
        base_url,
        access_token: String::new(),
        user_id: String::new(),
        api_key,
    })
}

fn thirdparty_response_data(payload: &Value) -> Option<&Value> {
    if payload.get("code") == Some(&Value::Bool(false))
        || payload.get("success") == Some(&Value::Bool(false))
    {
        return None;
    }
    payload
        .get("data")
        .filter(|data| data.is_object() || data.is_array())
}

fn thirdparty_quota_per_unit(status_payload: Option<&Value>) -> f64 {
    finite_number(
        status_payload
            .and_then(|payload| thirdparty_response_data(payload))
            .and_then(|data| data.get("quota_per_unit")),
    )
    .filter(|value| *value > 0.0)
    .unwrap_or(THIRD_PARTY_DEFAULT_QUOTA_PER_UNIT)
}

fn thirdparty_unix_iso(value: Option<&Value>) -> Option<String> {
    let seconds = finite_number(value).filter(|value| *value > 0.0)?;
    let ms = seconds * 1000.0;
    ms.is_finite()
        .then(|| crate::runtime::iso_from_ms(ms as i64))
}

struct ThirdpartyQuota {
    window: Value,
    balance: Map<String, Value>,
}

struct ThirdpartyQuotaSpec<'a> {
    label: &'a str,
    remaining: Option<f64>,
    used: Option<f64>,
    unlimited: bool,
    request_count: Option<&'a Value>,
    quota_group: Option<&'a Value>,
    expires_at: Option<&'a Value>,
}

fn thirdparty_quota_result(spec: ThirdpartyQuotaSpec<'_>) -> Option<ThirdpartyQuota> {
    let ThirdpartyQuotaSpec {
        label,
        remaining,
        used,
        unlimited,
        request_count,
        quota_group,
        expires_at,
    } = spec;
    let remaining_amount = remaining;
    let used_amount = used;
    let explicit_total_amount = None;
    let request_count = finite_number(request_count).map(|value| value.trunc().max(0.0));
    let quota_group = quota_group
        .and_then(|value| clean_secret(value.as_str()))
        .map(|value| utf16_prefix(&value, 64))
        .unwrap_or_default();
    let mut balance = Map::new();
    balance.insert(
        "amount".into(),
        if unlimited {
            Value::Null
        } else {
            optional_number_json(remaining_amount)
        },
    );
    balance.insert("currency".into(), json!("USD"));
    balance.insert("allTimeSpend".into(), optional_number_json(used_amount));
    balance.insert("requestCount".into(), optional_number_json(request_count));
    balance.insert("quotaGroup".into(), json!(quota_group));
    balance.insert(
        "expiresAt".into(),
        thirdparty_unix_iso(expires_at).map_or(Value::Null, Value::String),
    );
    if unlimited {
        return Some(ThirdpartyQuota {
            window: json!({
                "kind":"billing",
                "metric":"credits",
                "label":label,
                "detail":"Unlimited",
                "showMeter":false
            }),
            balance,
        });
    }
    let remaining_amount = remaining_amount?;
    if explicit_total_amount.is_some_and(|total| total < remaining_amount) {
        return None;
    }
    let total_amount = explicit_total_amount.or(used_amount.map(|used| remaining_amount + used));
    let meter_used_amount =
        used_amount.or(total_amount.map(|total| (total - remaining_amount).max(0.0)));
    let mut window = Map::new();
    window.insert("kind".into(), json!("billing"));
    window.insert("metric".into(), json!("credits"));
    window.insert("label".into(), json!(label));
    if let Some(used) = meter_used_amount {
        window.insert("used".into(), number_json(used));
    }
    if let Some(total) = total_amount {
        window.insert("limit".into(), number_json(total));
    }
    window.insert("remaining".into(), number_json(remaining_amount));
    if let Some(total) = total_amount {
        let used = meter_used_amount.unwrap_or(0.0);
        window.insert(
            "usedPercent".into(),
            number_json(if total > 0.0 {
                (used / total * 100.0).clamp(0.0, 100.0)
            } else {
                100.0
            }),
        );
    }
    window.insert("showMeter".into(), json!(total_amount.is_some()));
    Some(ThirdpartyQuota {
        window: Value::Object(window),
        balance,
    })
}

fn thirdparty_usage_spend(payload: Option<&Value>, unit: f64) -> Option<f64> {
    let rows = payload.and_then(thirdparty_response_data)?.as_array()?;
    let mut quota = 0.0;
    for row in rows {
        let value = finite_number(row.get("quota")).filter(|value| *value >= 0.0)?;
        quota += value;
        if !quota.is_finite() {
            return None;
        }
    }
    let spend = quota / unit;
    spend.is_finite().then_some(spend)
}

fn thirdparty_account_quota(
    data: &Value,
    unit: f64,
    enrichments: Option<&HashMap<String, Value>>,
) -> Option<ThirdpartyQuota> {
    let raw_quota = finite_number(data.get("quota"));
    let unlimited =
        data.get("unlimited_quota") == Some(&Value::Bool(true)) || raw_quota == Some(-1.0);
    let mut quota = thirdparty_quota_result(ThirdpartyQuotaSpec {
        label: "Balance",
        remaining: if unlimited {
            None
        } else {
            raw_quota.map(|value| value.max(0.0) / unit)
        },
        used: finite_number(data.get("used_quota")).map(|value| value.max(0.0) / unit),
        unlimited,
        request_count: data.get("request_count"),
        quota_group: data.get("group"),
        expires_at: None,
    })?;
    if let Some(enrichments) = enrichments {
        for (key, field) in [
            ("today", "todaySpend"),
            ("week", "weekSpend"),
            ("month", "monthSpend"),
        ] {
            if let Some(spend) = thirdparty_usage_spend(enrichments.get(key), unit) {
                quota.balance.insert(field.into(), number_json(spend));
            }
        }
    }
    Some(quota)
}

fn thirdparty_token_quota(data: &Value, unit: f64) -> Option<ThirdpartyQuota> {
    thirdparty_quota_result(ThirdpartyQuotaSpec {
        label: "Token quota",
        remaining: finite_number(data.get("total_available")).map(|value| value.max(0.0) / unit),
        used: finite_number(data.get("total_used")).map(|value| value.max(0.0) / unit),
        unlimited: data.get("unlimited_quota") == Some(&Value::Bool(true)),
        request_count: None,
        quota_group: None,
        expires_at: data.get("expires_at"),
    })
}

fn thirdparty_account_key(account: &ThirdpartyAccount) -> String {
    let identity = match account.adapter {
        ThirdpartyAdapter::NewapiAccount => format!(
            "{}\0{}\0{}\0{}",
            account.adapter.id(),
            account.base_url,
            account.user_id,
            account.access_token
        ),
        ThirdpartyAdapter::NewapiToken => format!(
            "{}\0{}\0{}",
            account.adapter.id(),
            account.base_url,
            account.api_key
        ),
    };
    hash_key(&["thirdparty", &identity])
}

fn normalized_thirdparty_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed thirdparty row must normalize")
}

fn finish_thirdparty_row(mut row: Value) -> Value {
    if let Some(object) = row.as_object_mut()
        && let Some(Value::Array(windows)) = object.get_mut("windows")
    {
        for window in windows {
            if let Some(window_object) = window.as_object_mut() {
                window_object
                    .entry("productId")
                    .or_insert(json!("thirdparty"));
            }
        }
    }
    row
}

fn thirdparty_row(
    account: &ThirdpartyAccount,
    status: &str,
    updated_at: &str,
    windows: Vec<Value>,
    balance: Option<Value>,
) -> Value {
    finish_thirdparty_row(normalized_thirdparty_row(json!({
        "provider":"thirdparty",
        "adapterId":account.adapter.id(),
        "accountKey":thirdparty_account_key(account),
        "accountName":THIRD_PARTY_ENV_ACCOUNT_NAME,
        "accountLabel":THIRD_PARTY_ENV_ACCOUNT_NAME,
        "source":"api",
        "updatedAt":updated_at,
        "status":status,
        "windows":windows,
        "balance":balance.unwrap_or(Value::Null)
    })))
}

fn thirdparty_success_row(
    account: &ThirdpartyAccount,
    updated_at: &str,
    windows: Vec<Value>,
    balance: Value,
) -> Value {
    finish_thirdparty_row(normalized_thirdparty_row(json!({
        "provider":"thirdparty",
        "adapterId":account.adapter.id(),
        "accountKey":thirdparty_account_key(account),
        "accountName":THIRD_PARTY_ENV_ACCOUNT_NAME,
        "accountLabel":THIRD_PARTY_ENV_ACCOUNT_NAME,
        "planLabel":account.adapter.plan_label(),
        "source":"api",
        "updatedAt":updated_at,
        "status":"ok",
        "windows":windows,
        "balance":balance
    })))
}

fn thirdparty_error_row(account: &ThirdpartyAccount, status: &str, updated_at: &str) -> Value {
    thirdparty_row(account, status, updated_at, Vec::new(), None)
}

fn thirdparty_not_configured_row(updated_at: &str) -> Value {
    finish_thirdparty_row(normalized_thirdparty_row(json!({
        "provider":"thirdparty",
        "source":"api",
        "status":"notConfigured",
        "updatedAt":updated_at,
        "windows":[]
    })))
}

async fn thirdparty_get_json(
    http: ProbeHttp,
    url: String,
    headers: Vec<(String, String)>,
    context: ProbeContext,
) -> Result<Value, ThirdpartyRequestFailure> {
    let borrowed = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.clone()))
        .collect::<Vec<_>>();
    let response = http
        .send_get(&url, &borrowed, &context)
        .await
        .map_err(|error| match error {
            HttpFailure::Status(status) => ThirdpartyRequestFailure::Status(status),
            HttpFailure::Transport => ThirdpartyRequestFailure::Transport,
        })?;
    if !response.status().is_success() {
        return Err(ThirdpartyRequestFailure::Status(response.status().as_u16()));
    }
    ProbeHttp::read_json(response, &context)
        .await
        .map_err(|_| ThirdpartyRequestFailure::Transport)
}

fn thirdparty_headers(account: &ThirdpartyAccount) -> Vec<(String, String)> {
    let mut headers = vec![(String::from("accept"), String::from("application/json"))];
    match account.adapter {
        ThirdpartyAdapter::NewapiAccount => {
            headers.push((
                String::from("authorization"),
                format!("Bearer {}", account.access_token),
            ));
            if !account.user_id.is_empty() {
                headers.push((String::from("new-api-user"), account.user_id.clone()));
            }
        }
        ThirdpartyAdapter::NewapiToken => {
            headers.push((
                String::from("authorization"),
                format!("Bearer {}", account.api_key),
            ));
        }
    }
    headers
}

fn thirdparty_midnight(date: jiff::civil::Date, timezone: &jiff::tz::TimeZone) -> Option<f64> {
    Some(
        date.at(0, 0, 0, 0)
            .to_zoned(timezone.clone())
            .ok()?
            .timestamp()
            .as_millisecond() as f64,
    )
}

fn thirdparty_local_starts(now_ms: f64, timezone: &jiff::tz::TimeZone) -> Vec<(&'static str, f64)> {
    let Some(zoned) = deepseek_zoned(now_ms, timezone) else {
        return Vec::new();
    };
    let date = zoned.date();
    let mut out = Vec::new();
    if let Some(start) = thirdparty_midnight(date, timezone) {
        out.push(("today", start));
    }
    if let Some(week_date) = date.checked_sub(jiff::Span::new().days(6)).ok()
        && let Some(start) = thirdparty_midnight(week_date, timezone)
    {
        out.push(("week", start));
    }
    if let Some(start) =
        thirdparty_midnight(jiff::civil::date(date.year(), date.month(), 1), timezone)
    {
        out.push(("month", start));
    }
    out.into_iter()
        .filter(|(_, start)| *start % 3_600_000.0 == 0.0)
        .collect()
}

fn thirdparty_usage_path(start_ms: f64, end_ms: f64) -> String {
    let start = (start_ms / 1000.0).floor() as i64;
    let end = ((end_ms / 1000.0).floor() as i64).max(start);
    format!("/api/data/self?start_timestamp={start}&end_timestamp={end}&default_time=day")
}

async fn thirdparty_fetch_enrichments(
    account: ThirdpartyAccount,
    http: ProbeHttp,
    context: ProbeContext,
    env: HashMap<String, String>,
    timeout_ms: u64,
    now_ms: f64,
) -> HashMap<String, Value> {
    let timezone = deepseek_timezone(&env);
    let mut set = tokio::task::JoinSet::new();
    for (key, start) in thirdparty_local_starts(now_ms, &timezone) {
        let url = format!(
            "{}{}",
            account.base_url,
            thirdparty_usage_path(start, now_ms)
        );
        let headers = thirdparty_headers(&account);
        let http = http.clone();
        let context = clone_probe_context(&context);
        let key = String::from(key);
        set.spawn(async move {
            let result = tokio::time::timeout(
                std::time::Duration::from_millis(timeout_ms),
                thirdparty_get_json(http, url, headers, context),
            )
            .await;
            let value = match result {
                Ok(Ok(value)) => Some(value),
                _ => None,
            };
            (key, value)
        });
    }
    let mut out = HashMap::new();
    while let Some(joined) = set.join_next().await {
        if let Ok((key, Some(value))) = joined {
            out.insert(key, value);
        }
    }
    out
}

async fn fetch_thirdparty_account(
    account: ThirdpartyAccount,
    http: ProbeHttp,
    context: ProbeContext,
    env: HashMap<String, String>,
    enrichment_timeout_ms: u64,
) -> Value {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let status_url = format!("{}{}", account.base_url, NEWAPI_STATUS_PATH);
    let status_headers = vec![(String::from("accept"), String::from("application/json"))];
    let status_handle = {
        let http = http.clone();
        let context = clone_probe_context(&context);
        tokio::spawn(
            async move { thirdparty_get_json(http, status_url, status_headers, context).await },
        )
    };
    let enrichment_now_ms = wall_now_ms();
    let enrichment_handle = {
        let account = account.clone();
        let http = http.clone();
        let context = clone_probe_context(&context);
        let env = env.clone();
        tokio::spawn(async move {
            if account.adapter == ThirdpartyAdapter::NewapiAccount {
                thirdparty_fetch_enrichments(
                    account,
                    http,
                    context,
                    env,
                    enrichment_timeout_ms,
                    enrichment_now_ms,
                )
                .await
            } else {
                HashMap::new()
            }
        })
    };
    let quota_path = match account.adapter {
        ThirdpartyAdapter::NewapiAccount => NEWAPI_ACCOUNT_PATH,
        ThirdpartyAdapter::NewapiToken => NEWAPI_TOKEN_USAGE_PATH,
    };
    let quota_url = format!("{}{}", account.base_url, quota_path);
    let quota_result = thirdparty_get_json(
        http.clone(),
        quota_url,
        thirdparty_headers(&account),
        clone_probe_context(&context),
    )
    .await;
    let quota_payload = match quota_result {
        Ok(payload) => payload,
        Err(error) => return thirdparty_error_row(&account, error.provider_status(), &updated_at),
    };
    let status_payload = match status_handle.await {
        Ok(Ok(payload)) => Some(payload),
        Ok(Err(_)) => None,
        Err(_) => None,
    };
    let enrichments = enrichment_handle.await.unwrap_or_default();
    if status_payload.is_none() {
        return thirdparty_error_row(&account, "unavailable", &updated_at);
    }
    let status_payload = status_payload.as_ref();
    let export_enabled = status_payload
        .and_then(thirdparty_response_data)
        .and_then(|data| data.get("enable_data_export"))
        != Some(&Value::Bool(false));
    let unit = thirdparty_quota_per_unit(status_payload);
    let data = thirdparty_response_data(&quota_payload);
    let quota = data.and_then(|data| match account.adapter {
        ThirdpartyAdapter::NewapiAccount => {
            thirdparty_account_quota(data, unit, export_enabled.then_some(&enrichments))
        }
        ThirdpartyAdapter::NewapiToken => thirdparty_token_quota(data, unit),
    });
    let Some(quota) = quota else {
        return thirdparty_error_row(&account, "unavailable", &updated_at);
    };
    thirdparty_success_row(
        &account,
        &updated_at,
        vec![quota.window],
        Value::Object(quota.balance),
    )
}

async fn fetch_thirdparty(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    enrichment_timeout_ms: u64,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let Some(account) = thirdparty_configured_account(&env) else {
        return ProbeOutcome::Rows(vec![thirdparty_not_configured_row(&updated_at)]);
    };
    if let Some(scope) = request.config.get("limitRefreshScope")
        && scope.get("provider").and_then(Value::as_str) == Some(THIRD_PARTY_PROVIDER_ID)
    {
        let raw_name = [scope.get("accountName"), scope.get("accountLabel")]
            .into_iter()
            .flatten()
            .find(|value| jssemantics::truthy(value));
        let converted_name = raw_name
            .map(jssemantics::string_convert)
            .unwrap_or_default();
        let name = trim_js(&converted_name);
        if name != THIRD_PARTY_ENV_ACCOUNT_NAME {
            return ProbeOutcome::Rows(vec![thirdparty_not_configured_row(&updated_at)]);
        }
    }
    ProbeOutcome::Rows(vec![
        fetch_thirdparty_account(
            account,
            http,
            context,
            (*env).clone(),
            enrichment_timeout_ms,
        )
        .await,
    ])
}

const CURSOR_USAGE_SUMMARY_URL: &str = "https://cursor.com/api/usage-summary";
const CURSOR_AUTH_ME_URL: &str = "https://cursor.com/api/auth/me";
const CURSOR_REQUEST_USAGE_URL: &str = "https://cursor.com/api/usage";
const CURSOR_SAND_USAGE_URL: &str = "https://cursor.com/api/dashboard/get-sand-usage-status";
const CURSOR_PLAN_INFO_URL: &str = "https://cursor.com/api/dashboard/get-plan-info";
const CURSOR_PREPAID_BILLING_URL: &str =
    "https://cursor.com/api/dashboard/get-user-prepaid-billing";
const CURSOR_CURRENT_PERIOD_USAGE_URL: &str =
    "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage";
const CURSOR_FETCH_TIMEOUT_MS: u64 = 15_000;
const CURSOR_DASHBOARD_TIMEOUT_MS: u64 = 5_000;
const CURSOR_USER_INFO_TTL_MS: f64 = 60.0 * 60_000.0;

/// Endpoint-injectable shape used by the local fixture tests. Production uses
/// [`CursorEndpoints::production`]; these are not user-facing overrides.
#[derive(Clone)]
pub struct CursorEndpoints {
    pub usage_summary: String,
    pub auth_me: String,
    pub request_usage: String,
    pub sand_usage: String,
    pub plan_info: String,
    pub prepaid_billing: String,
    pub current_period_usage: String,
}

impl CursorEndpoints {
    fn production() -> Self {
        Self {
            usage_summary: String::from(CURSOR_USAGE_SUMMARY_URL),
            auth_me: String::from(CURSOR_AUTH_ME_URL),
            request_usage: String::from(CURSOR_REQUEST_USAGE_URL),
            sand_usage: String::from(CURSOR_SAND_USAGE_URL),
            plan_info: String::from(CURSOR_PLAN_INFO_URL),
            prepaid_billing: String::from(CURSOR_PREPAID_BILLING_URL),
            current_period_usage: String::from(CURSOR_CURRENT_PERIOD_USAGE_URL),
        }
    }
}

pub fn cursor_registry(
    env: HashMap<String, String>,
    endpoints: CursorEndpoints,
) -> LimitsFetcherRegistry {
    cursor_registry_with_timeouts(
        env,
        endpoints,
        CURSOR_FETCH_TIMEOUT_MS,
        CURSOR_DASHBOARD_TIMEOUT_MS,
    )
}

pub fn cursor_registry_with_timeouts(
    env: HashMap<String, String>,
    endpoints: CursorEndpoints,
    fetch_timeout_ms: u64,
    dashboard_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_no_redirect();
    let user_cache: CursorUserInfoCache = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let endpoints = endpoints.clone();
        let user_cache = user_cache.clone();
        Box::pin(async move {
            fetch_cursor(
                request,
                context,
                env,
                http,
                endpoints,
                user_cache,
                fetch_timeout_ms,
                dashboard_timeout_ms,
            )
            .await
        })
    });
    registry_from_fetchers(vec![("cursor", fetcher)])
}

#[derive(Clone)]
struct CursorAccount {
    id: String,
    session_token: String,
    user_id: Option<String>,
    label: Option<String>,
}

#[derive(Clone, Default)]
struct CursorUserInfo {
    email: Option<String>,
    sub: Option<String>,
}

#[derive(Clone)]
struct CursorUserInfoCacheEntry {
    user: CursorUserInfo,
    expires_at: f64,
}

type CursorUserInfoCache = Arc<std::sync::Mutex<HashMap<String, CursorUserInfoCacheEntry>>>;

fn cursor_home_dir(config: &Value, env: &HashMap<String, String>) -> std::path::PathBuf {
    if let Some(home) = config
        .get("homeDir")
        .and_then(Value::as_str)
        .filter(|home| !home.is_empty())
    {
        return std::path::PathBuf::from(home);
    }
    for key in ["HOME", "USERPROFILE"] {
        if let Some(value) = env.get(key).filter(|value| !value.is_empty()) {
            return std::path::PathBuf::from(value);
        }
    }
    if let Some(value) = std::env::var_os("HOME") {
        return std::path::PathBuf::from(value);
    }
    std::path::PathBuf::new()
}

fn cursor_credentials_path(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".config")
        .join("tokscale")
        .join("cursor-credentials.json")
}

fn cursor_json_key_is_array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    let value = key.parse::<u64>().ok()?;
    (value < u64::from(u32::MAX)).then_some(value as u32)
}

fn cursor_entries_js_order(object: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut indexed = Vec::new();
    let mut ordinary = Vec::new();
    for (key, value) in object {
        if let Some(index) = cursor_json_key_is_array_index(key) {
            indexed.push((index, key, value));
        } else {
            ordinary.push((key, value));
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    indexed
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(ordinary)
        .collect()
}

fn normalize_cursor_account(id: &str, value: &Value) -> Option<CursorAccount> {
    if id.is_empty() || !value.is_object() {
        return None;
    }
    let session_token = value.get("sessionToken")?.as_str()?;
    if session_token.is_empty() {
        return None;
    }
    Some(CursorAccount {
        id: String::from(id),
        session_token: String::from(session_token),
        user_id: value
            .get("userId")
            .and_then(Value::as_str)
            .map(String::from),
        label: value.get("label").and_then(Value::as_str).map(String::from),
    })
}

fn cursor_collation_rank(char: char) -> (u8, u32) {
    const PUNCTUATION: &str = " _-,;:!?.\'\"()[]{}@*/\\&#%`^+<=>|~$";
    if let Some(index) = PUNCTUATION.find(char) {
        return (0, index as u32);
    }
    if char.is_ascii_digit() {
        return (1, char as u32);
    }
    if char.is_ascii_alphabetic() {
        return (2, char as u32);
    }
    (3, char as u32)
}

fn cursor_locale_compare(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left_chars = left.chars();
    let mut right_chars = right.chars();
    loop {
        match (left_chars.next(), right_chars.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(left), Some(right)) => {
                let ordering = cursor_collation_rank(left).cmp(&cursor_collation_rank(right));
                if ordering != std::cmp::Ordering::Equal {
                    return ordering;
                }
            }
        }
    }
}

fn read_cursor_accounts(home: &std::path::Path) -> Vec<CursorAccount> {
    let Ok(raw) = std::fs::read(cursor_credentials_path(home)) else {
        return Vec::new();
    };
    let raw = String::from_utf8_lossy(&raw);
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    if !parsed.is_object() {
        return Vec::new();
    }
    let Some(accounts_value) = parsed.get("accounts") else {
        return Vec::new();
    };
    let entries: Vec<(String, &Value)> = match accounts_value {
        Value::Object(accounts) => cursor_entries_js_order(accounts)
            .into_iter()
            .map(|(id, value)| (id.clone(), value))
            .collect(),
        Value::Array(accounts) => accounts
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
        _ => return Vec::new(),
    };
    let active = parsed
        .get("activeAccountId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut out: Vec<CursorAccount> = entries
        .into_iter()
        .filter_map(|(id, value)| normalize_cursor_account(&id, value))
        .collect();
    out.sort_by(|left, right| {
        let left_rank = u8::from(left.id != active);
        let right_rank = u8::from(right.id != active);
        left_rank.cmp(&right_rank).then_with(|| {
            let left_name = (left
                .label
                .as_deref()
                .filter(|label| !label.is_empty())
                .or_else(|| left.user_id.as_deref().filter(|user| !user.is_empty()))
                .unwrap_or(&left.id))
            .to_lowercase();
            let right_name = (right
                .label
                .as_deref()
                .filter(|label| !label.is_empty())
                .or_else(|| right.user_id.as_deref().filter(|user| !user.is_empty()))
                .unwrap_or(&right.id))
            .to_lowercase();
            cursor_locale_compare(&left_name, &right_name)
        })
    });
    out
}

fn canonical_cursor_user_id(value: &str) -> String {
    let bytes = value.as_bytes();
    for start in 0..bytes.len() {
        if !bytes[start..].starts_with(b"user_") {
            continue;
        }
        let mut end = start + 5;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        if end > start + 5 {
            return String::from(&value[start..end]);
        }
    }
    String::new()
}

fn hash_cursor_account_key(account: &CursorAccount, resolved_user_id: Option<&str>) -> String {
    let canonical = [
        resolved_user_id.unwrap_or(""),
        account.user_id.as_deref().unwrap_or(""),
        &account.id,
    ]
    .into_iter()
    .map(canonical_cursor_user_id)
    .find(|value| !value.is_empty());
    if let Some(canonical) = canonical {
        hash_key(&["cursor", &canonical])
    } else {
        hash_key(&["cursor-local", &account.id])
    }
}

fn cursor_display_plan_word(word: &str) -> String {
    let lower = word.to_lowercase();
    if ["ai", "api", "cbp", "gpt", "k12"].contains(&lower.as_str()) {
        return lower.to_uppercase();
    }
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().collect::<String>() + chars.as_str()
}

fn cursor_format_membership(value: Option<&str>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let raw = trim_js(value).to_lowercase();
    if raw.is_empty() {
        return String::new();
    }
    if raw == "pro+" || raw == "pro_plus" {
        return String::from("Pro+");
    }
    if raw == "unified_ultra" {
        return String::from("Ultra");
    }
    if raw.contains('@') {
        return String::new();
    }
    let cleaned = raw
        .chars()
        .map(|char| {
            if char == '_' || char == '-' {
                ' '
            } else {
                char
            }
        })
        .collect::<String>()
        .split(js_whitespace)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    cleaned
        .split(js_whitespace)
        .filter(|word| !word.is_empty())
        .map(cursor_display_plan_word)
        .collect::<Vec<_>>()
        .join(" ")
}

fn cursor_number_or_null(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64().filter(|value| value.is_finite()),
        _ => None,
    }
}

fn cursor_clamp_percent(value: Option<f64>) -> Option<f64> {
    value.map(|value| value.clamp(0.0, 100.0))
}

fn cursor_percent_from_used_limit(used: Option<f64>, limit: Option<f64>) -> Option<f64> {
    let used = used?;
    let limit = limit?;
    if limit <= 0.0 {
        return None;
    }
    cursor_clamp_percent(Some((used / limit) * 100.0))
}

fn cursor_cents_to_usd(value: Option<f64>) -> f64 {
    limitscore_rs::js::math_round(value.unwrap_or(0.0)) / 100.0
}

fn cursor_date_ms(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    jssemantics::date_constructor_ms(value)
}

fn cursor_iso_timestamp(value: Option<&Value>) -> Option<String> {
    Some(crate::archivehelpers::iso_string(cursor_date_ms(value)?))
}

#[derive(Clone, Default)]
struct CursorGrokBotUsage {
    used_percent: Option<f64>,
    resets_at: Option<String>,
    window_minutes: Option<f64>,
    has_nonzero_included_limit: bool,
    is_unified: bool,
}

fn parse_cursor_grok_bot(input: Option<&Value>) -> CursorGrokBotUsage {
    let empty = Value::Object(Map::new());
    let usage = input.unwrap_or(&empty);
    let resets_at = cursor_iso_timestamp(usage.get("nextResetTimestampUtc"));
    let start_ms = cursor_date_ms(usage.get("currentPeriodStart"));
    let reset_ms = cursor_date_ms(usage.get("nextResetTimestampUtc"));
    let window_minutes = match (start_ms, reset_ms) {
        (Some(start), Some(reset)) if reset > start => {
            Some(((reset - start) as f64 / 60_000.0).round())
        }
        _ => None,
    };
    CursorGrokBotUsage {
        used_percent: cursor_clamp_percent(cursor_number_or_null(usage.get("usagePercent"))),
        resets_at,
        window_minutes,
        has_nonzero_included_limit: usage.get("hasNonZeroIncludedLimit")
            == Some(&Value::Bool(true)),
        is_unified: usage.get("isUnified") == Some(&Value::Bool(true)),
    }
}

fn cursor_int64_or_null(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64().filter(|number| number.is_finite()),
        Some(Value::String(text)) => {
            let trimmed = trim_js(text);
            if trimmed.is_empty()
                || !trimmed
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'-')
                || trimmed.bytes().filter(|byte| *byte == b'-').count() > 1
                || trimmed.starts_with('-') && trimmed.len() == 1
                || trimmed[1..].bytes().any(|byte| !byte.is_ascii_digit())
            {
                return None;
            }
            let parsed = jssemantics::string_to_number(text);
            (parsed.is_finite() && parsed.fract() == 0.0 && parsed.abs() <= 9_007_199_254_740_991.0)
                .then_some(parsed)
        }
        _ => None,
    }
}

fn cursor_epoch_ms_to_iso(value: Option<&Value>) -> Option<String> {
    let ms = cursor_int64_or_null(value)?;
    if ms <= 0.0 || ms > 8_640_000_000_000_000.0 {
        return None;
    }
    Some(crate::archivehelpers::iso_string(ms.trunc() as i64))
}

#[derive(Clone, Default)]
struct CursorPlanInfo {
    is_merged: bool,
    plan_name: Option<String>,
    included_usage_period: Option<String>,
    included_usage_resets_at: Option<String>,
    billing_cycle_end: Option<String>,
}

fn parse_cursor_plan_info(input: Option<&Value>) -> CursorPlanInfo {
    let empty = Value::Object(Map::new());
    let response = input.unwrap_or(&empty);
    let info = response.get("planInfo").filter(|value| value.is_object());
    let period = info
        .and_then(|info| info.get("includedUsagePeriod"))
        .and_then(Value::as_str);
    CursorPlanInfo {
        is_merged: response.get("isMerged") == Some(&Value::Bool(true)),
        plan_name: info
            .and_then(|info| info.get("planName"))
            .and_then(Value::as_str)
            .map(String::from),
        included_usage_period: match period {
            Some("INCLUDED_USAGE_PERIOD_WEEKLY") => Some(String::from("weekly")),
            Some("INCLUDED_USAGE_PERIOD_MONTHLY") => Some(String::from("monthly")),
            _ => None,
        },
        included_usage_resets_at: cursor_epoch_ms_to_iso(
            info.and_then(|info| info.get("includedUsageResetsAt")),
        ),
        billing_cycle_end: cursor_epoch_ms_to_iso(
            info.and_then(|info| info.get("billingCycleEnd")),
        ),
    }
}

#[derive(Clone)]
struct CursorPrepaidBilling {
    available_usd: Option<f64>,
}

fn parse_cursor_prepaid_billing(input: Option<&Value>) -> CursorPrepaidBilling {
    let empty = Value::Object(Map::new());
    let response = input.unwrap_or(&empty);
    let available = match response.get("availableCents") {
        None => Some(0.0),
        value => cursor_int64_or_null(value),
    };
    CursorPrepaidBilling {
        available_usd: available.map(|value| value.max(0.0) / 100.0),
    }
}

fn cursor_decimal_or_null(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64().filter(|number| number.is_finite()),
        Some(Value::String(text)) if !trim_js(text).is_empty() => {
            let parsed = jssemantics::string_to_number(text);
            parsed.is_finite().then_some(parsed)
        }
        _ => None,
    }
}

fn parse_cursor_current_period(input: Option<&Value>) -> Option<f64> {
    let plan = input
        .and_then(|response| response.get("planUsage"))
        .filter(|value| value.is_object());
    cursor_clamp_percent(cursor_decimal_or_null(
        plan.and_then(|plan| plan.get("totalPercentUsed")),
    ))
}

fn parse_cursor_user_info(input: Option<&Value>) -> CursorUserInfo {
    let empty = Value::Object(Map::new());
    let info = input.unwrap_or(&empty);
    CursorUserInfo {
        email: info.get("email").and_then(Value::as_str).map(String::from),
        sub: info.get("sub").and_then(Value::as_str).map(String::from),
    }
}

fn cursor_parse_request_usage(input: Option<&Value>) -> (Option<f64>, Option<f64>) {
    let empty = Value::Object(Map::new());
    let usage = input.unwrap_or(&empty);
    let gpt4 = usage
        .get("gpt-4")
        .filter(|value| jssemantics::truthy(value))
        .or_else(|| usage.get("gpt4").filter(|value| jssemantics::truthy(value)));
    (
        cursor_number_or_null(gpt4.and_then(|gpt4| gpt4.get("numRequestsTotal")))
            .or_else(|| cursor_number_or_null(gpt4.and_then(|gpt4| gpt4.get("numRequests")))),
        cursor_number_or_null(gpt4.and_then(|gpt4| gpt4.get("maxRequestUsage"))),
    )
}

fn cursor_has_any_number(values: &[Option<&Value>]) -> bool {
    values.iter().flatten().any(|value| {
        matches!(value, Value::Number(number) if number.as_f64().is_some_and(|number| number.is_finite()))
    })
}

#[derive(Clone, Default)]
struct CursorUsageSummary {
    plan_percent: Option<f64>,
    auto_percent: Option<f64>,
    api_percent: Option<f64>,
    plan_used_usd: f64,
    plan_limit_usd: f64,
    plan_remaining_usd: Option<f64>,
    on_demand_used_usd: f64,
    on_demand_limit_usd: Option<f64>,
    on_demand_remaining_usd: Option<f64>,
    team_on_demand_used_usd: Option<f64>,
    team_on_demand_limit_usd: Option<f64>,
    team_on_demand_remaining_usd: Option<f64>,
    team_pooled_percent: Option<f64>,
    team_pooled_used_usd: Option<f64>,
    team_pooled_limit_usd: Option<f64>,
    team_pooled_remaining_usd: Option<f64>,
    billing_cycle_end: Option<String>,
    membership_type: Option<String>,
    has_overall_usage: bool,
    has_team_pooled_usage: bool,
    requests_used: Option<f64>,
    requests_limit: Option<f64>,
    grok_bot: Option<CursorGrokBotUsage>,
    plan_info: Option<CursorPlanInfo>,
    prepaid: Option<CursorPrepaidBilling>,
}

fn parse_cursor_usage_summary(
    input: Option<&Value>,
    request_usage: Option<&Value>,
    unified_plan: bool,
) -> CursorUsageSummary {
    let empty = Value::Object(Map::new());
    let summary = input.unwrap_or(&empty);
    let individual = summary
        .get("individualUsage")
        .filter(|value| value.is_object());
    let plan = individual
        .and_then(|value| value.get("plan"))
        .filter(|value| value.is_object());
    let on_demand = individual
        .and_then(|value| value.get("onDemand"))
        .filter(|value| value.is_object());
    let overall = individual
        .and_then(|value| value.get("overall"))
        .filter(|value| value.is_object());
    let team = summary.get("teamUsage").filter(|value| value.is_object());
    let team_on_demand = team
        .and_then(|value| value.get("onDemand"))
        .filter(|value| value.is_object());
    let team_pooled = team
        .and_then(|value| value.get("pooled"))
        .filter(|value| value.is_object());

    let plan_used = cursor_number_or_null(plan.and_then(|value| value.get("used"))).unwrap_or(0.0);
    let plan_limit =
        cursor_number_or_null(plan.and_then(|value| value.get("limit"))).unwrap_or(0.0);
    let overall_used = cursor_number_or_null(overall.and_then(|value| value.get("used")));
    let overall_limit = cursor_number_or_null(overall.and_then(|value| value.get("limit")));
    let overall_remaining = cursor_number_or_null(overall.and_then(|value| value.get("remaining")));
    let team_pooled_used = cursor_number_or_null(team_pooled.and_then(|value| value.get("used")));
    let team_pooled_limit = cursor_number_or_null(team_pooled.and_then(|value| value.get("limit")));
    let team_pooled_remaining =
        cursor_number_or_null(team_pooled.and_then(|value| value.get("remaining")));

    let mut plan_percent = cursor_clamp_percent(cursor_number_or_null(
        plan.and_then(|value| value.get("totalPercentUsed")),
    ));
    if plan_percent.is_none() {
        if plan_limit > 0.0 {
            plan_percent = cursor_percent_from_used_limit(
                cursor_number_or_null(plan.and_then(|value| value.get("used"))),
                Some(plan_limit),
            );
        } else if !unified_plan && overall_limit.is_some_and(|limit| limit > 0.0) {
            plan_percent = cursor_percent_from_used_limit(overall_used, overall_limit);
        } else if !unified_plan && team_pooled_limit.is_some_and(|limit| limit > 0.0) {
            plan_percent = cursor_percent_from_used_limit(team_pooled_used, team_pooled_limit);
        }
    }

    let mut resolved_plan_used = plan_used;
    let mut resolved_plan_limit = plan_limit;
    let mut resolved_plan_remaining =
        cursor_number_or_null(plan.and_then(|value| value.get("remaining")));
    if resolved_plan_limit <= 0.0 && resolved_plan_used <= 0.0 {
        if overall_used.is_some() && overall_limit.is_some() {
            resolved_plan_used = overall_used.unwrap_or(0.0);
            resolved_plan_limit = overall_limit.unwrap_or(0.0);
            resolved_plan_remaining = overall_remaining;
        } else if team_pooled_used.is_some() && team_pooled_limit.is_some() {
            resolved_plan_used = team_pooled_used.unwrap_or(0.0);
            resolved_plan_limit = team_pooled_limit.unwrap_or(0.0);
            resolved_plan_remaining = team_pooled_remaining;
        }
    }

    let (requests_used, requests_limit) = cursor_parse_request_usage(request_usage);
    let on_demand_used =
        cursor_number_or_null(on_demand.and_then(|value| value.get("used"))).unwrap_or(0.0);
    let on_demand_limit = cursor_number_or_null(on_demand.and_then(|value| value.get("limit")));
    let on_demand_remaining =
        cursor_number_or_null(on_demand.and_then(|value| value.get("remaining")));
    let team_on_demand_used =
        cursor_number_or_null(team_on_demand.and_then(|value| value.get("used")));
    let team_on_demand_limit =
        cursor_number_or_null(team_on_demand.and_then(|value| value.get("limit")));
    let team_on_demand_remaining =
        cursor_number_or_null(team_on_demand.and_then(|value| value.get("remaining")));

    CursorUsageSummary {
        plan_percent,
        auto_percent: cursor_clamp_percent(cursor_number_or_null(
            plan.and_then(|value| value.get("autoPercentUsed")),
        )),
        api_percent: cursor_clamp_percent(cursor_number_or_null(
            plan.and_then(|value| value.get("apiPercentUsed")),
        )),
        plan_used_usd: cursor_cents_to_usd(Some(resolved_plan_used)),
        plan_limit_usd: cursor_cents_to_usd(Some(resolved_plan_limit)),
        plan_remaining_usd: resolved_plan_remaining.map(|value| cursor_cents_to_usd(Some(value))),
        on_demand_used_usd: cursor_cents_to_usd(Some(on_demand_used)),
        on_demand_limit_usd: on_demand_limit.map(|value| cursor_cents_to_usd(Some(value))),
        on_demand_remaining_usd: on_demand_remaining.map(|value| cursor_cents_to_usd(Some(value))),
        team_on_demand_used_usd: team_on_demand_used.map(|value| cursor_cents_to_usd(Some(value))),
        team_on_demand_limit_usd: team_on_demand_limit
            .map(|value| cursor_cents_to_usd(Some(value))),
        team_on_demand_remaining_usd: team_on_demand_remaining
            .map(|value| cursor_cents_to_usd(Some(value))),
        team_pooled_percent: cursor_percent_from_used_limit(team_pooled_used, team_pooled_limit),
        team_pooled_used_usd: team_pooled_used.map(|value| cursor_cents_to_usd(Some(value))),
        team_pooled_limit_usd: team_pooled_limit.map(|value| cursor_cents_to_usd(Some(value))),
        team_pooled_remaining_usd: team_pooled_remaining
            .map(|value| cursor_cents_to_usd(Some(value))),
        billing_cycle_end: summary
            .get("billingCycleEnd")
            .and_then(Value::as_str)
            .map(String::from),
        membership_type: summary
            .get("membershipType")
            .and_then(Value::as_str)
            .map(String::from),
        has_overall_usage: cursor_has_any_number(&[
            overall.and_then(|value| value.get("used")),
            overall.and_then(|value| value.get("limit")),
            overall.and_then(|value| value.get("remaining")),
        ]),
        has_team_pooled_usage: cursor_has_any_number(&[
            team_pooled.and_then(|value| value.get("used")),
            team_pooled.and_then(|value| value.get("limit")),
            team_pooled.and_then(|value| value.get("remaining")),
        ]),
        requests_used,
        requests_limit,
        ..CursorUsageSummary::default()
    }
}

fn cursor_decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        if index + 2 >= bytes.len() {
            return None;
        }
        let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
        let value = u8::from_str_radix(hex, 16).ok()?;
        out.push(value);
        index += 3;
    }
    String::from_utf8(out).ok()
}

fn cursor_session_access_token(session_token: &str) -> String {
    let Some(decoded) = cursor_decode_uri_component(session_token) else {
        return String::new();
    };
    let Some(separator) = decoded.find("::") else {
        return String::new();
    };
    let access = trim_js(&decoded[separator + 2..]);
    if access.split('.').count() == 3 {
        String::from(access)
    } else {
        String::new()
    }
}

#[derive(Debug)]
enum CursorRequestFailure {
    Unauthorized,
    Network,
}

#[allow(clippy::too_many_arguments)]
async fn cursor_request_json(
    http: ProbeHttp,
    url: String,
    session_token: String,
    method: &str,
    extra_headers: Vec<(&'static str, String)>,
    body: Option<String>,
    bearer_token: String,
    timeout_ms: u64,
    context: ProbeContext,
) -> Result<Value, CursorRequestFailure> {
    if context.cancel.is_cancelled() {
        return Err(CursorRequestFailure::Network);
    }
    let task = async move {
        let client = http
            .client
            .as_ref()
            .map_err(|_| CursorRequestFailure::Network)?
            .clone();
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|_| CursorRequestFailure::Network)?;
        let mut request = client.request(method, &url);
        let defaults = [
            ("accept", "*/*".to_string()),
            ("accept-language", "en-US,en;q=0.9".to_string()),
            ("referer", "https://cursor.com/dashboard".to_string()),
            ("user-agent", BROWSER_USER_AGENT.to_string()),
        ];
        for (name, value) in defaults {
            if !extra_headers
                .iter()
                .any(|(extra, _)| extra.eq_ignore_ascii_case(name))
            {
                request = request.header(name, value);
            }
        }
        for (name, value) in extra_headers {
            request = request.header(name, value);
        }
        if bearer_token.is_empty() {
            request = request.header(
                "cookie",
                format!("WorkosCursorSessionToken={session_token}"),
            );
        } else {
            request = request.header("authorization", format!("Bearer {bearer_token}"));
        }
        if let Some(body) = body {
            request = request.body(body);
        }
        let response = tokio::select! {
            () = context.cancel.cancelled() => return Err(CursorRequestFailure::Network),
            result = request.send() => result.map_err(|_| CursorRequestFailure::Network)?,
        };
        let status = response.status().as_u16();
        if status == 401 || status == 403 {
            return Err(CursorRequestFailure::Unauthorized);
        }
        if !(200..300).contains(&status) {
            return Err(CursorRequestFailure::Network);
        }
        let text = tokio::select! {
            () = context.cancel.cancelled() => return Err(CursorRequestFailure::Network),
            result = response.text() => result.map_err(|_| CursorRequestFailure::Network)?,
        };
        serde_json::from_str(&text).map_err(|_| CursorRequestFailure::Network)
    };
    tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), task)
        .await
        .map_err(|_| CursorRequestFailure::Network)?
}

async fn cursor_dashboard_rpc(
    http: ProbeHttp,
    url: String,
    session_token: String,
    timeout_ms: u64,
    context: ProbeContext,
) -> Result<Value, CursorRequestFailure> {
    cursor_request_json(
        http,
        url,
        session_token,
        "POST",
        vec![
            ("accept", String::from("application/json")),
            ("content-type", String::from("application/json")),
            ("origin", String::from("https://cursor.com")),
        ],
        Some(String::from("{}")),
        String::new(),
        timeout_ms.min(CURSOR_DASHBOARD_TIMEOUT_MS),
        context,
    )
    .await
}

struct CursorProbeSuccess {
    usage: CursorUsageSummary,
    user: CursorUserInfo,
}

async fn probe_cursor(
    session_token: &str,
    http: ProbeHttp,
    endpoints: CursorEndpoints,
    context: ProbeContext,
    cache: CursorUserInfoCache,
    fetch_timeout_ms: u64,
    dashboard_timeout_ms: u64,
) -> Result<CursorProbeSuccess, CursorRequestFailure> {
    if session_token.is_empty() {
        return Err(CursorRequestFailure::Unauthorized);
    }
    let cache_key = hash_key(&[session_token]);
    let now = wall_now_ms();
    let cached_user = {
        let mut cache = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.retain(|_, entry| entry.expires_at > now);
        cache.get(&cache_key).map(|entry| entry.user.clone())
    };

    let grok_task = tokio::spawn(cursor_dashboard_rpc(
        http.clone(),
        endpoints.sand_usage.clone(),
        String::from(session_token),
        dashboard_timeout_ms,
        clone_probe_context(&context),
    ));
    let plan_task = tokio::spawn(cursor_dashboard_rpc(
        http.clone(),
        endpoints.plan_info.clone(),
        String::from(session_token),
        dashboard_timeout_ms,
        clone_probe_context(&context),
    ));
    let usage_task = tokio::spawn(cursor_request_json(
        http.clone(),
        endpoints.usage_summary.clone(),
        String::from(session_token),
        "GET",
        Vec::new(),
        None,
        String::new(),
        fetch_timeout_ms,
        clone_probe_context(&context),
    ));
    let user_task = cached_user.is_none().then(|| {
        tokio::spawn(cursor_request_json(
            http.clone(),
            endpoints.auth_me.clone(),
            String::from(session_token),
            "GET",
            Vec::new(),
            None,
            String::new(),
            fetch_timeout_ms,
            clone_probe_context(&context),
        ))
    });

    let usage_result = usage_task
        .await
        .unwrap_or(Err(CursorRequestFailure::Network));
    let usage_body = match usage_result {
        Ok(body) => body,
        Err(error) => {
            if matches!(error, CursorRequestFailure::Unauthorized)
                && let Ok(mut cache) = cache.lock()
            {
                cache.remove(&cache_key);
            }
            return Err(error);
        }
    };
    let user_result = match user_task {
        Some(task) => task.await.unwrap_or(Err(CursorRequestFailure::Network)),
        None => Err(CursorRequestFailure::Network),
    };
    let used_cached_user = cached_user.is_some();
    let user = cached_user.unwrap_or_else(|| {
        user_result
            .ok()
            .as_ref()
            .map(|body| parse_cursor_user_info(Some(body)))
            .unwrap_or_default()
    });
    if !used_cached_user
        && user.sub.as_deref().is_some_and(|sub| !sub.is_empty())
        && !context.cancel.is_cancelled()
        && let Ok(mut cache) = cache.lock()
    {
        cache.insert(
            cache_key.clone(),
            CursorUserInfoCacheEntry {
                user: user.clone(),
                expires_at: wall_now_ms() + CURSOR_USER_INFO_TTL_MS,
            },
        );
    }

    let mut request_usage = None;
    if let Some(sub) = user.sub.as_deref().filter(|sub| !sub.is_empty()) {
        let url = format!(
            "{}?user={}",
            endpoints.request_usage,
            encode_uri_component(sub)
        );
        if let Ok(body) = cursor_request_json(
            http.clone(),
            url,
            String::from(session_token),
            "GET",
            Vec::new(),
            None,
            String::new(),
            fetch_timeout_ms,
            clone_probe_context(&context),
        )
        .await
        {
            request_usage = Some(body);
        }
    }

    let grok_body = grok_task.await.ok().and_then(Result::ok);
    let plan_body = plan_task.await.ok().and_then(Result::ok);
    let grok_bot = grok_body
        .as_ref()
        .map(|body| parse_cursor_grok_bot(Some(body)));
    let plan_info = plan_body
        .as_ref()
        .map(|body| parse_cursor_plan_info(Some(body)));
    let unified_plan = plan_info
        .as_ref()
        .map(|info| info.is_merged)
        .unwrap_or_else(|| grok_bot.as_ref().is_some_and(|grok| grok.is_unified));

    let mut prepaid = None;
    let mut period_percent = None;
    if unified_plan {
        let access_token = cursor_session_access_token(session_token);
        let prepaid_task = tokio::spawn(cursor_dashboard_rpc(
            http.clone(),
            endpoints.prepaid_billing.clone(),
            String::from(session_token),
            dashboard_timeout_ms,
            clone_probe_context(&context),
        ));
        let period_task = (!access_token.is_empty()).then(|| {
            tokio::spawn(cursor_request_json(
                http.clone(),
                endpoints.current_period_usage.clone(),
                String::from(session_token),
                "POST",
                vec![
                    ("accept", String::from("application/json")),
                    ("content-type", String::from("application/json")),
                    ("connect-protocol-version", String::from("1")),
                ],
                Some(String::from("{}")),
                access_token,
                dashboard_timeout_ms.min(CURSOR_DASHBOARD_TIMEOUT_MS),
                clone_probe_context(&context),
            ))
        });
        let prepaid_result = prepaid_task
            .await
            .unwrap_or(Err(CursorRequestFailure::Network));
        if let Ok(body) = prepaid_result {
            prepaid = Some(parse_cursor_prepaid_billing(Some(&body)));
        }
        if let Some(task) = period_task
            && let Ok(Ok(body)) = task.await
        {
            period_percent = parse_cursor_current_period(Some(&body));
        }
    }

    let mut usage =
        parse_cursor_usage_summary(Some(&usage_body), request_usage.as_ref(), unified_plan);
    usage.grok_bot = grok_bot;
    usage.plan_info = plan_info;
    usage.prepaid = prepaid;
    if unified_plan {
        let sand_percent = usage
            .grok_bot
            .as_ref()
            .filter(|grok| grok.is_unified)
            .and_then(|grok| grok.used_percent);
        let summary_fallback = usage
            .plan_info
            .as_ref()
            .filter(|info| info.included_usage_period.as_deref() == Some("monthly"))
            .and(usage.plan_percent);
        usage.plan_percent = period_percent.or(sand_percent).or(summary_fallback);
    }
    Ok(CursorProbeSuccess { usage, user })
}

fn cursor_reset_iso(usage: &CursorUsageSummary) -> Option<String> {
    usage
        .billing_cycle_end
        .as_deref()
        .and_then(|value| cursor_iso_timestamp(Some(&Value::String(String::from(value)))))
}

fn cursor_billing_window(label: &str, fields: Map<String, Value>) -> Map<String, Value> {
    let mut window = Map::new();
    window.insert(String::from("kind"), json!("billing"));
    window.insert(String::from("label"), json!(label));
    for (key, value) in fields {
        window.insert(key, value);
    }
    window
}

fn cursor_included_window(
    usage: &CursorUsageSummary,
    billing_resets_at: Option<&str>,
) -> Option<Map<String, Value>> {
    let percent = usage.plan_percent?;
    let weekly = usage
        .plan_info
        .as_ref()
        .and_then(|info| info.included_usage_period.as_deref())
        != Some("monthly");
    let mut window = Map::new();
    window.insert(
        String::from("kind"),
        json!(if weekly { "weekly" } else { "billing" }),
    );
    window.insert(String::from("label"), json!("Included usage"));
    window.insert(String::from("usedPercent"), number_json(percent));
    window.insert(
        String::from("resetsAt"),
        if weekly {
            usage
                .plan_info
                .as_ref()
                .and_then(|info| info.included_usage_resets_at.clone())
                .map_or(Value::Null, Value::String)
        } else {
            billing_resets_at.map_or(Value::Null, |value| Value::String(String::from(value)))
        },
    );
    window.insert(
        String::from("windowMinutes"),
        if weekly {
            number_json(7.0 * 24.0 * 60.0)
        } else {
            Value::Null
        },
    );
    window.insert(String::from("resetDescription"), json!(""));
    window.insert(String::from("showMeter"), json!(true));
    Some(window)
}

fn cursor_prepaid_window(usage: &CursorUsageSummary) -> Option<Map<String, Value>> {
    let available = usage.prepaid.as_ref()?.available_usd?;
    if available <= 0.0 {
        return None;
    }
    let mut fields = Map::new();
    fields.insert(String::from("metric"), json!("credits"));
    fields.insert(String::from("currency"), json!("USD"));
    fields.insert(String::from("remaining"), number_json(available));
    fields.insert(String::from("resetsAt"), Value::Null);
    fields.insert(String::from("windowMinutes"), Value::Null);
    fields.insert(String::from("resetDescription"), json!(""));
    fields.insert(String::from("showMeter"), json!(false));
    Some(cursor_billing_window("Prepaid balance", fields))
}

fn cursor_on_demand_window(
    usage: &CursorUsageSummary,
    resets_at: Option<&str>,
) -> Option<Map<String, Value>> {
    let personal_used = usage.on_demand_used_usd;
    let personal_limit = usage.on_demand_limit_usd;
    let team_used = usage.team_on_demand_used_usd.unwrap_or(0.0);
    let team_limit = usage.team_on_demand_limit_usd;
    let (used, limit, explicit_remaining) = if personal_limit.is_some_and(|limit| limit > 0.0) {
        (personal_used, personal_limit, usage.on_demand_remaining_usd)
    } else if team_limit.is_some_and(|limit| limit > 0.0) {
        (team_used, team_limit, usage.team_on_demand_remaining_usd)
    } else if personal_used > 0.0 {
        (personal_used, None, None)
    } else if team_used > 0.0 {
        (team_used, None, None)
    } else {
        return None;
    };
    let remaining = explicit_remaining.or_else(|| limit.map(|limit| (limit - used).max(0.0)));
    let mut fields = Map::new();
    fields.insert(String::from("metric"), json!("spend"));
    fields.insert(String::from("currency"), json!("USD"));
    fields.insert(
        String::from("usedPercent"),
        optional_number_json(cursor_percent_from_used_limit(Some(used), limit)),
    );
    fields.insert(String::from("used"), number_json(used));
    fields.insert(String::from("limit"), optional_number_json(limit));
    fields.insert(String::from("remaining"), optional_number_json(remaining));
    fields.insert(
        String::from("resetsAt"),
        resets_at.map_or(Value::Null, |value| Value::String(String::from(value))),
    );
    fields.insert(String::from("windowMinutes"), Value::Null);
    fields.insert(String::from("resetDescription"), json!(""));
    fields.insert(String::from("showMeter"), json!(false));
    Some(cursor_billing_window("On-demand spend", fields))
}

fn finish_cursor_row(mut row: Value, invalidate_legacy: bool) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("cursor"));
            }
        }
    }
    if invalidate_legacy && let Some(object) = row.as_object_mut() {
        object.insert(
            String::from("invalidateCachedWindowLabels"),
            json!(["Requests", "Cursor Models", "Other Models", "Overall"]),
        );
    }
    row
}

fn normalized_cursor_row(input: Value, invalidate_legacy: bool) -> Value {
    let row = limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed cursor row must normalize");
    finish_cursor_row(row, invalidate_legacy)
}

fn cursor_not_configured_row(updated_at: &str) -> Value {
    normalized_cursor_row(
        json!({
            "provider": "cursor",
            "accountKey": "",
            "accountLabel": "",
            "status": "notConfigured",
            "source": "web",
            "updatedAt": updated_at,
            "windows": []
        }),
        false,
    )
}

fn cursor_error_row(account: &CursorAccount, status: &str, updated_at: &str) -> Value {
    normalized_cursor_row(
        json!({
            "provider": "cursor",
            "accountKey": hash_cursor_account_key(account, None),
            "accountLabel": account.label.clone().unwrap_or_default(),
            "status": status,
            "source": "web",
            "updatedAt": updated_at,
            "windows": []
        }),
        false,
    )
}

fn cursor_success_row(
    account: &CursorAccount,
    probe: CursorProbeSuccess,
    updated_at: &str,
) -> Value {
    let usage = probe.usage;
    let resets_at = cursor_reset_iso(&usage).or_else(|| {
        usage
            .plan_info
            .as_ref()
            .and_then(|info| info.billing_cycle_end.clone())
    });
    let plan_type = if let Some(info) = &usage.plan_info {
        if info.is_merged { "unified" } else { "legacy" }
    } else if let Some(grok) = &usage.grok_bot {
        if grok.is_unified { "unified" } else { "legacy" }
    } else {
        "unknown"
    };
    let unified = plan_type == "unified";
    let legacy = plan_type == "legacy";
    let has_request_usage =
        usage.requests_used.is_some() && usage.requests_limit.is_some_and(|limit| limit > 0.0);
    let mut windows = Vec::new();

    if unified {
        if let Some(window) = cursor_included_window(&usage, resets_at.as_deref()) {
            windows.push(Value::Object(window));
        }
    } else if legacy && has_request_usage {
        let used = usage.requests_used.unwrap_or(0.0);
        let limit = usage.requests_limit.unwrap_or(0.0);
        let mut fields = Map::new();
        fields.insert(
            String::from("usedPercent"),
            optional_number_json(cursor_percent_from_used_limit(Some(used), Some(limit))),
        );
        fields.insert(String::from("used"), number_json(used));
        fields.insert(String::from("limit"), number_json(limit));
        fields.insert(
            String::from("remaining"),
            number_json((limit - used).max(0.0)),
        );
        fields.insert(
            String::from("resetsAt"),
            resets_at
                .as_deref()
                .map_or(Value::Null, |value| Value::String(String::from(value))),
        );
        fields.insert(String::from("windowMinutes"), Value::Null);
        fields.insert(
            String::from("resetDescription"),
            json!(
                usage
                    .membership_type
                    .as_ref()
                    .map(|membership| format!("Cursor {membership}"))
                    .unwrap_or_default()
            ),
        );
        windows.push(Value::Object(cursor_billing_window("Requests", fields)));
    } else if legacy && (usage.auto_percent.is_some() || usage.api_percent.is_some()) {
        if let Some(percent) = usage.auto_percent {
            let mut fields = Map::new();
            fields.insert(String::from("usedPercent"), number_json(percent));
            fields.insert(
                String::from("resetsAt"),
                resets_at
                    .as_deref()
                    .map_or(Value::Null, |value| Value::String(String::from(value))),
            );
            fields.insert(String::from("windowMinutes"), Value::Null);
            windows.push(Value::Object(cursor_billing_window(
                "Cursor Models",
                fields,
            )));
        }
        if let Some(percent) = usage.api_percent {
            let mut fields = Map::new();
            fields.insert(String::from("usedPercent"), number_json(percent));
            fields.insert(
                String::from("resetsAt"),
                resets_at
                    .as_deref()
                    .map_or(Value::Null, |value| Value::String(String::from(value))),
            );
            fields.insert(String::from("windowMinutes"), Value::Null);
            windows.push(Value::Object(cursor_billing_window("Other Models", fields)));
        }
    } else if legacy && usage.has_overall_usage && usage.plan_percent.is_some() {
        let mut fields = Map::new();
        fields.insert(
            String::from("usedPercent"),
            number_json(usage.plan_percent.unwrap_or(0.0)),
        );
        fields.insert(String::from("used"), number_json(usage.plan_used_usd));
        fields.insert(String::from("limit"), number_json(usage.plan_limit_usd));
        fields.insert(
            String::from("remaining"),
            optional_number_json(usage.plan_remaining_usd),
        );
        fields.insert(
            String::from("resetsAt"),
            resets_at
                .as_deref()
                .map_or(Value::Null, |value| Value::String(String::from(value))),
        );
        fields.insert(String::from("windowMinutes"), Value::Null);
        windows.push(Value::Object(cursor_billing_window("Overall", fields)));
    }

    if !unified
        && usage
            .grok_bot
            .as_ref()
            .is_some_and(|grok| grok.has_nonzero_included_limit && grok.used_percent.is_some())
    {
        let grok = usage.grok_bot.as_ref().expect("checked");
        windows.push(json!({
            "kind": "weekly",
            "label": "Grok Bot",
            "usedPercent": number_json(grok.used_percent.unwrap_or(0.0)),
            "resetsAt": grok.resets_at.as_deref().map_or(Value::Null, |value| Value::String(String::from(value))),
            "windowMinutes": optional_number_json(grok.window_minutes),
            "resetDescription": "",
            "showMeter": true
        }));
    }

    if usage.has_team_pooled_usage
        || usage.team_pooled_limit_usd.is_some()
        || usage.team_pooled_used_usd.is_some_and(|used| used > 0.0)
    {
        let remaining = usage.team_pooled_remaining_usd.or_else(|| {
            usage
                .team_pooled_limit_usd
                .map(|limit| (limit - usage.team_pooled_used_usd.unwrap_or(0.0)).max(0.0))
        });
        let mut fields = Map::new();
        fields.insert(
            String::from("usedPercent"),
            optional_number_json(usage.team_pooled_percent.or_else(|| {
                cursor_percent_from_used_limit(
                    usage.team_pooled_used_usd,
                    usage.team_pooled_limit_usd,
                )
            })),
        );
        fields.insert(
            String::from("used"),
            optional_number_json(usage.team_pooled_used_usd),
        );
        fields.insert(
            String::from("limit"),
            optional_number_json(usage.team_pooled_limit_usd),
        );
        fields.insert(String::from("remaining"), optional_number_json(remaining));
        fields.insert(
            String::from("resetsAt"),
            resets_at
                .as_deref()
                .map_or(Value::Null, |value| Value::String(String::from(value))),
        );
        fields.insert(String::from("windowMinutes"), Value::Null);
        fields.insert(
            String::from("resetDescription"),
            json!("Shared team usage pool."),
        );
        windows.push(Value::Object(cursor_billing_window("Team pool", fields)));
    }

    if unified && let Some(window) = cursor_prepaid_window(&usage) {
        windows.push(Value::Object(window));
    }
    if !unified && let Some(window) = cursor_on_demand_window(&usage, resets_at.as_deref()) {
        windows.push(Value::Object(window));
    }

    let membership = cursor_format_membership(usage.membership_type.as_deref());
    let plan_label = if !membership.is_empty() {
        membership
    } else if unified {
        usage
            .plan_info
            .as_ref()
            .and_then(|info| info.plan_name.clone())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let status = if plan_type == "unknown" && windows.is_empty() {
        "unavailable"
    } else {
        "ok"
    };
    normalized_cursor_row(
        json!({
            "provider": "cursor",
            "accountKey": hash_cursor_account_key(account, probe.user.sub.as_deref()),
            "accountLabel": probe
                .user
                .email
                .clone()
                .filter(|email| !email.is_empty())
                .or_else(|| account.label.clone())
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| cursor_format_membership(usage.membership_type.as_deref())),
            "accountEmail": probe.user.email.unwrap_or_default(),
            "planLabel": plan_label,
            "status": status,
            "source": "web",
            "updatedAt": updated_at,
            "windows": windows
        }),
        plan_type == "unknown",
    )
}

async fn fetch_cursor_account(
    account: CursorAccount,
    http: ProbeHttp,
    endpoints: CursorEndpoints,
    context: ProbeContext,
    cache: CursorUserInfoCache,
    fetch_timeout_ms: u64,
    dashboard_timeout_ms: u64,
) -> Value {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    match probe_cursor(
        &account.session_token,
        http,
        endpoints,
        context,
        cache,
        fetch_timeout_ms,
        dashboard_timeout_ms,
    )
    .await
    {
        Ok(probe) => cursor_success_row(&account, probe, &updated_at),
        Err(CursorRequestFailure::Unauthorized) => {
            cursor_error_row(&account, "unauthorized", &updated_at)
        }
        Err(CursorRequestFailure::Network) => {
            cursor_error_row(&account, "unavailable", &updated_at)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_cursor(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    endpoints: CursorEndpoints,
    cache: CursorUserInfoCache,
    fetch_timeout_ms: u64,
    dashboard_timeout_ms: u64,
) -> ProbeOutcome {
    let accounts = read_cursor_accounts(&cursor_home_dir(&request.config, &env));
    let disabled: HashSet<String> = request
        .config
        .get("cursorDisabledAccountIds")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .map(|id| {
                    if jssemantics::truthy(id) {
                        trim_js(&jssemantics::string_convert(id)).to_string()
                    } else {
                        String::new()
                    }
                })
                .filter(|id| !id.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let accounts: Vec<CursorAccount> = accounts
        .into_iter()
        .filter(|account| !disabled.contains(&account.id))
        .collect();
    if accounts.is_empty() {
        let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
        return ProbeOutcome::Rows(vec![cursor_not_configured_row(&updated_at)]);
    }
    let mut set = tokio::task::JoinSet::new();
    for (index, account) in accounts.into_iter().enumerate() {
        let http = http.clone();
        let endpoints = endpoints.clone();
        let context = clone_probe_context(&context);
        let cache = cache.clone();
        set.spawn(async move {
            (
                index,
                fetch_cursor_account(
                    account,
                    http,
                    endpoints,
                    context,
                    cache,
                    fetch_timeout_ms,
                    dashboard_timeout_ms,
                )
                .await,
            )
        });
    }
    let mut rows = Vec::new();
    while let Some(joined) = set.join_next().await {
        if let Ok(row) = joined {
            rows.push(row);
        }
    }
    rows.sort_by_key(|(index, _)| *index);
    ProbeOutcome::Rows(rows.into_iter().map(|(_, row)| row).collect())
}

const VOLCENGINE_FETCH_TIMEOUT_MS: u64 = 12_000;
const VOLCENGINE_CODING_PLAN_URL: &str =
    "https://open.volcengineapi.com/?Action=GetCodingPlanUsage&Version=2024-01-01";
const VOLCENGINE_AGENT_PLAN_URL: &str =
    "https://open.volcengineapi.com/?Action=GetAFPUsage&Version=2024-01-01";
const VOLCENGINE_ARK_CHAT_COMPLETIONS_URL: &str =
    "https://ark.cn-beijing.volces.com/api/coding/v3/chat/completions";
const VOLCENGINE_DEFAULT_REGION: &str = "cn-beijing";
const VOLCENGINE_SERVICE: &str = "ark";
const VOLCENGINE_SIGNED_HEADERS: &str = "content-type;host;x-content-sha256;x-date";
const VOLCENGINE_ARK_PROBE_MODELS: [&str; 3] = [
    "doubao-seed-2.0-code",
    "doubao-1.5-pro-32k",
    "doubao-lite-32k",
];

#[derive(Clone)]
pub struct VolcengineEndpoints {
    pub coding_plan_url: String,
    pub agent_plan_url: String,
    pub ark_chat_completions_url: String,
}

impl VolcengineEndpoints {
    fn production() -> Self {
        Self {
            coding_plan_url: String::from(VOLCENGINE_CODING_PLAN_URL),
            agent_plan_url: String::from(VOLCENGINE_AGENT_PLAN_URL),
            ark_chat_completions_url: String::from(VOLCENGINE_ARK_CHAT_COMPLETIONS_URL),
        }
    }
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant endpoints above; this is not a user-facing override.
pub fn volcengine_registry(
    env: HashMap<String, String>,
    endpoints: VolcengineEndpoints,
) -> LimitsFetcherRegistry {
    volcengine_registry_with_timeout(env, endpoints, VOLCENGINE_FETCH_TIMEOUT_MS)
}

pub fn volcengine_registry_with_timeout(
    env: HashMap<String, String>,
    endpoints: VolcengineEndpoints,
    fetch_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::direct_follow_redirect();
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let endpoints = endpoints.clone();
        Box::pin(async move {
            fetch_volcengine(request, context, env, http, endpoints, fetch_timeout_ms).await
        })
    });
    registry_from_fetchers(vec![("volcengine", fetcher)])
}

#[derive(Clone)]
struct VolcengineCredentials {
    signed: bool,
    access_key_id: String,
    secret_access_key: String,
    api_key: String,
    region: String,
    explicit: bool,
    unusable: bool,
}

fn volcengine_pick_first(env: &HashMap<String, String>, names: &[&str]) -> String {
    names
        .iter()
        .find_map(|name| clean_secret(env.get(*name).map(String::as_str)))
        .unwrap_or_default()
}

fn volcengine_config_secret(config: &Value, key: &str) -> Option<String> {
    clean_secret(config.get(key).and_then(Value::as_str))
}

fn volcengine_is_access_key_id(value: &str) -> bool {
    let bytes = value.trim().as_bytes();
    bytes.len() >= 4 && bytes[..4].eq_ignore_ascii_case(b"AKLT")
}

fn volcengine_credentials(
    env: &HashMap<String, String>,
    config: &Value,
) -> Option<VolcengineCredentials> {
    let input_key = volcengine_config_secret(config, "volcengineAccessKeyId").unwrap_or_default();
    let secret_access_key = volcengine_config_secret(config, "volcengineSecretAccessKey")
        .unwrap_or_else(|| {
            volcengine_pick_first(
                env,
                &[
                    "VOLCENGINE_SECRET_ACCESS_KEY",
                    "VOLCENGINE_SECRET_KEY",
                    "VOLCENGINE_ACCESS_KEY_SECRET",
                    "VOLC_SECRETKEY",
                    "VOLC_SECRET_ACCESS_KEY",
                    "DOUBAO_SECRET_ACCESS_KEY",
                ],
            )
        });
    let region = volcengine_config_secret(config, "volcengineRegion").unwrap_or_else(|| {
        volcengine_pick_first(
            env,
            &[
                "VOLCENGINE_REGION",
                "VOLCENGINE_REGION_ID",
                "VOLC_REGION",
                "DOUBAO_REGION",
            ],
        )
    });
    let region = if region.is_empty() {
        String::from(VOLCENGINE_DEFAULT_REGION)
    } else {
        region
    };
    let env_access_key_id = volcengine_pick_first(
        env,
        &[
            "VOLCENGINE_ACCESS_KEY_ID",
            "VOLCENGINE_ACCESS_KEY",
            "VOLC_ACCESSKEY",
            "VOLC_ACCESS_KEY_ID",
            "DOUBAO_ACCESS_KEY_ID",
        ],
    );
    let env_api_key = volcengine_config_secret(config, "volcengineApiKey").unwrap_or_else(|| {
        volcengine_pick_first(
            env,
            &["ARK_API_KEY", "VOLCENGINE_API_KEY", "DOUBAO_API_KEY"],
        )
    });
    let combined_key = if input_key.is_empty() {
        env_access_key_id
    } else {
        input_key
    };
    if !combined_key.is_empty() && !volcengine_is_access_key_id(&combined_key) {
        return Some(VolcengineCredentials {
            signed: false,
            access_key_id: String::new(),
            secret_access_key: String::new(),
            api_key: combined_key,
            region,
            explicit: false,
            unusable: false,
        });
    }
    if !combined_key.is_empty() && !secret_access_key.is_empty() {
        return Some(VolcengineCredentials {
            signed: true,
            access_key_id: combined_key,
            secret_access_key,
            api_key: env_api_key,
            region,
            explicit: false,
            unusable: false,
        });
    }
    if !env_api_key.is_empty() {
        return Some(VolcengineCredentials {
            signed: false,
            access_key_id: String::new(),
            secret_access_key: String::new(),
            api_key: env_api_key,
            region,
            explicit: false,
            unusable: false,
        });
    }
    None
}

fn volcengine_agent_override_filled(env: &HashMap<String, String>, config: &Value) -> bool {
    volcengine_config_secret(config, "volcengineAgentAccessKeyId").is_some()
        || volcengine_config_secret(config, "volcengineAgentSecretAccessKey").is_some()
        || !volcengine_pick_first(
            env,
            &["VOLCENGINE_AGENT_ACCESS_KEY_ID", "VOLC_AGENT_ACCESS_KEY_ID"],
        )
        .is_empty()
        || !volcengine_pick_first(
            env,
            &[
                "VOLCENGINE_AGENT_SECRET_ACCESS_KEY",
                "VOLC_AGENT_SECRET_ACCESS_KEY",
            ],
        )
        .is_empty()
}

fn volcengine_agent_credentials(
    env: &HashMap<String, String>,
    config: &Value,
) -> Option<VolcengineCredentials> {
    let access_key_id = volcengine_config_secret(config, "volcengineAgentAccessKeyId")
        .unwrap_or_else(|| {
            volcengine_pick_first(
                env,
                &["VOLCENGINE_AGENT_ACCESS_KEY_ID", "VOLC_AGENT_ACCESS_KEY_ID"],
            )
        });
    let secret_access_key = volcengine_config_secret(config, "volcengineAgentSecretAccessKey")
        .unwrap_or_else(|| {
            volcengine_pick_first(
                env,
                &[
                    "VOLCENGINE_AGENT_SECRET_ACCESS_KEY",
                    "VOLC_AGENT_SECRET_ACCESS_KEY",
                ],
            )
        });
    let region = volcengine_config_secret(config, "volcengineAgentRegion")
        .unwrap_or_else(|| volcengine_pick_first(env, &["VOLCENGINE_AGENT_REGION"]));
    let region = if region.is_empty() {
        String::from(VOLCENGINE_DEFAULT_REGION)
    } else {
        region
    };
    if !access_key_id.is_empty()
        && !secret_access_key.is_empty()
        && volcengine_is_access_key_id(&access_key_id)
    {
        return Some(VolcengineCredentials {
            signed: true,
            access_key_id,
            secret_access_key,
            api_key: String::new(),
            region,
            explicit: true,
            unusable: false,
        });
    }
    if volcengine_agent_override_filled(env, config) {
        return Some(VolcengineCredentials {
            signed: false,
            access_key_id: String::new(),
            secret_access_key: String::new(),
            api_key: String::new(),
            region,
            explicit: true,
            unusable: true,
        });
    }
    volcengine_credentials(env, config).and_then(|mut shared| {
        if !shared.signed {
            return None;
        }
        shared.explicit = false;
        Some(shared)
    })
}

fn volcengine_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64().filter(|v| v.is_finite()),
        Value::String(text) if !text.trim().is_empty() => {
            let number = jssemantics::to_number(value?);
            number.is_finite().then_some(number)
        }
        _ => None,
    }
}

fn volcengine_clamp_percent(value: Option<&Value>) -> Option<f64> {
    volcengine_number(value).map(|v| v.clamp(0.0, 100.0))
}

fn volcengine_epoch_to_iso(value: Option<&Value>) -> Option<String> {
    let parsed = volcengine_number(value)?;
    if parsed <= 0.0 {
        return None;
    }
    let ms = if parsed < 20_000_000_000.0 {
        parsed * 1000.0
    } else {
        parsed
    };
    if !ms.is_finite() || !(-8_640_000_000_000_000.0..=8_640_000_000_000_000.0).contains(&ms) {
        return None;
    }
    Some(crate::runtime::iso_from_ms(ms as i64))
}

fn volcengine_parse_date_text(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(timestamp) = jiff::Timestamp::from_str(text) {
        return Some(crate::runtime::iso_from_ms(timestamp.as_millisecond()));
    }
    jiff::civil::DateTime::from_str(text)
        .ok()
        .and_then(|dt| dt.to_zoned(jiff::tz::TimeZone::system()).ok())
        .map(|z| crate::runtime::iso_from_ms(z.timestamp().as_millisecond()))
}

fn volcengine_reset_header_to_iso(raw: &str, now_ms: f64) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(parsed) = volcengine_number(Some(&json!(text))).filter(|parsed| *parsed > 0.0) {
        return volcengine_epoch_to_iso(Some(&json!(parsed)));
    }
    if let Some(iso) = volcengine_parse_date_text(text) {
        return Some(iso);
    }
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut index = 0;
    let mut seconds = 0.0;
    while index < bytes.len() {
        let start = index;
        while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.') {
            index += 1;
        }
        if start == index || index >= bytes.len() {
            index += 1;
            continue;
        }
        let amount = lower[start..index].parse::<f64>().unwrap_or(f64::NAN);
        let unit = bytes[index];
        index += 1;
        if !amount.is_finite() {
            continue;
        }
        seconds += match unit {
            b'd' => amount * 86_400.0,
            b'h' => amount * 3_600.0,
            b'm' => amount * 60.0,
            b's' => amount,
            _ => 0.0,
        };
    }
    (seconds > 0.0).then(|| crate::runtime::iso_from_ms((now_ms + seconds * 1000.0) as i64))
}

fn volcengine_quota_window(quota: &Value) -> Option<Value> {
    let level = js_string_or_empty(quota.get("Level").or_else(|| quota.get("level")))
        .trim()
        .to_ascii_lowercase();
    let used_percent =
        volcengine_clamp_percent(quota.get("Percent").or_else(|| quota.get("percent")))?;
    let resets_at = volcengine_epoch_to_iso(
        quota
            .get("ResetTimestamp")
            .or_else(|| quota.get("resetTimestamp"))
            .or_else(|| quota.get("reset_time")),
    );
    let (kind, label, minutes) = match level.as_str() {
        "session" | "5-hour" | "five_hour" | "5h" => ("session", "5-hour", 300),
        "weekly" | "week" => ("weekly", "Weekly", 10_080),
        "monthly" | "month" => ("billing", "Monthly", 43_200),
        _ => return None,
    };
    Some(json!({
        "kind": kind,
        "label": label,
        "usedPercent": number_json(used_percent),
        "remainingPercent": number_json((100.0-used_percent).clamp(0.0,100.0)),
        "resetsAt": resets_at,
        "windowMinutes": minutes,
        "showMeter": true
    }))
}

fn volcengine_display_plan_text(value: Option<&Value>) -> String {
    let mut raw = js_string_or_empty(value).trim().to_string();
    if raw.is_empty() {
        return String::new();
    }
    if raw.len() >= 10 && raw[..10].eq_ignore_ascii_case("PLAN_TIER_") {
        raw = raw[10..].to_string();
    }
    let raw = raw.replace(['_', '-'], " ");
    let mut out = String::new();
    let mut word_start = true;
    let mut last_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !last_space {
                out.push(' ');
                last_space = true;
            }
            word_start = true;
            continue;
        }
        let word_char = ch.is_ascii_alphanumeric() || ch == '_';
        out.push(if word_start && word_char {
            ch.to_ascii_uppercase()
        } else {
            ch
        });
        word_start = !word_char;
        last_space = false;
    }
    out.split_whitespace()
        .map(|word| if word == "Ai" { "AI" } else { word })
        .collect::<Vec<_>>()
        .join(" ")
}

fn volcengine_plan_label(result: &Value) -> String {
    [
        "PlanName",
        "planName",
        "PlanTier",
        "planTier",
        "ProductName",
        "productName",
        "PackageName",
        "packageName",
    ]
    .iter()
    .map(|field| volcengine_display_plan_text(result.get(*field)))
    .find(|label| !label.is_empty())
    .unwrap_or_default()
}

fn volcengine_parse_coding_plan(body: Option<&Value>) -> (String, Option<String>, Vec<Value>) {
    let empty = Value::Object(Map::new());
    let result = body
        .and_then(|body| body.get("Result").or_else(|| body.get("result")))
        .unwrap_or(&empty);
    let quotas = result
        .get("QuotaUsage")
        .or_else(|| result.get("quotaUsage"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let windows = quotas
        .iter()
        .filter_map(volcengine_quota_window)
        .collect::<Vec<_>>();
    (
        volcengine_plan_label(result),
        volcengine_epoch_to_iso(
            result
                .get("UpdateTimestamp")
                .or_else(|| result.get("updateTimestamp")),
        ),
        windows,
    )
}

fn volcengine_agent_plan_label(result: &Value) -> String {
    [
        "PlanType",
        "planType",
        "PlanName",
        "planName",
        "ProductName",
        "productName",
    ]
    .iter()
    .map(|field| volcengine_display_plan_text(result.get(*field)))
    .find(|label| !label.is_empty())
    .unwrap_or_default()
}

fn volcengine_parse_agent_plan(body: Option<&Value>) -> (String, Vec<Value>) {
    let empty = Value::Object(Map::new());
    let result = body
        .and_then(|body| body.get("Result").or_else(|| body.get("result")))
        .unwrap_or(&empty);
    let mut windows = Vec::new();
    for (field, kind, label, minutes) in [
        ("AFPFiveHour", "session", "5-hour", 300),
        ("AFPDaily", "daily", "Daily", 1_440),
        ("AFPWeekly", "weekly", "Weekly", 10_080),
        ("AFPMonthly", "billing", "Monthly", 43_200),
    ] {
        let Some(window) = result
            .get(field)
            .or_else(|| result.get(field.to_ascii_lowercase()))
        else {
            continue;
        };
        let quota = volcengine_number(window.get("Quota").or_else(|| window.get("quota")));
        let Some(quota) = quota.filter(|quota| *quota > 0.0) else {
            continue;
        };
        let used = volcengine_number(window.get("Used").or_else(|| window.get("used")));
        let used_percent = used.map(|used| ((used / quota) * 100.0).clamp(0.0, 100.0));
        windows.push(json!({
            "kind": kind,
            "label": label,
            "used": used,
            "limit": quota,
            "remaining": used.map(|used| (quota-used).max(0.0)),
            "usedPercent": used_percent,
            "resetsAt": volcengine_epoch_to_iso(window.get("ResetTime").or_else(|| window.get("resetTime")).or_else(|| window.get("resetTimestamp"))),
            "windowMinutes": minutes,
            "showMeter": used_percent.is_some()
        }));
    }
    (volcengine_agent_plan_label(result), windows)
}

fn volcengine_hmac_sha256(key: &[u8], message: &str) -> Vec<u8> {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        key_block[..32].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for index in 0..64 {
        ipad[index] ^= key_block[index];
        opad[index] ^= key_block[index];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message.as_bytes());
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner);
    outer.finalize().to_vec()
}

fn volcengine_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn volcengine_percent_encode(value: &str, encode_slash: bool) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(*byte, b'-' | b'.' | b'_' | b'~')
            || (!encode_slash && *byte == b'/');
        if keep {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn volcengine_canonical_query(url: &reqwest::Url) -> String {
    let mut pairs = url
        .query_pairs()
        .map(|(key, value)| {
            (
                volcengine_percent_encode(&key, true),
                volcengine_percent_encode(&value, true),
            )
        })
        .collect::<Vec<_>>();
    pairs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    pairs
        .into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn volcengine_utc_parts(now_ms: f64) -> (String, String) {
    let seconds = (now_ms / 1000.0).floor() as i64;
    let timestamp = jiff::Timestamp::from_second(seconds).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let zoned = timestamp.to_zoned(jiff::tz::TimeZone::UTC);
    let year = zoned.year();
    let month = zoned.month();
    let day = zoned.day();
    let date = format!("{year:04}{month:02}{day:02}");
    let datetime = format!(
        "{date}T{:02}{:02}{:02}Z",
        zoned.hour(),
        zoned.minute(),
        zoned.second()
    );
    (datetime, date)
}

fn volcengine_sign_request(
    url: &str,
    credentials: &VolcengineCredentials,
    now_ms: f64,
) -> (String, Vec<(&'static str, String)>) {
    let parsed = reqwest::Url::parse(url).expect("volcengine endpoint must be a URL");
    let payload = String::new();
    let payload_hash = volcengine_hex(&Sha256::digest(payload.as_bytes()));
    let (timestamp, date_stamp) = volcengine_utc_parts(now_ms);
    let host = parsed.host_str().unwrap_or_default().to_string();
    let host = if let Some(port) = parsed.port() {
        format!("{host}:{port}")
    } else {
        host
    };
    let content_type = "application/x-www-form-urlencoded; charset=utf-8";
    let path = if parsed.path().is_empty() {
        "/"
    } else {
        parsed.path()
    };
    let canonical_request = [
        "POST",
        &volcengine_percent_encode(path, false),
        &volcengine_canonical_query(&parsed),
        &format!("content-type:{content_type}"),
        &format!("host:{host}"),
        &format!("x-content-sha256:{payload_hash}"),
        &format!("x-date:{timestamp}"),
        "",
        VOLCENGINE_SIGNED_HEADERS,
        &payload_hash,
    ]
    .join("\n");
    let credential_scope = format!(
        "{date_stamp}/{}/{VOLCENGINE_SERVICE}/request",
        credentials.region
    );
    let string_to_sign = [
        "HMAC-SHA256",
        &timestamp,
        &credential_scope,
        &volcengine_hex(&Sha256::digest(canonical_request.as_bytes())),
    ]
    .join("\n");
    let date_key = volcengine_hmac_sha256(credentials.secret_access_key.as_bytes(), &date_stamp);
    let region_key = volcengine_hmac_sha256(&date_key, &credentials.region);
    let service_key = volcengine_hmac_sha256(&region_key, VOLCENGINE_SERVICE);
    let signing_key = volcengine_hmac_sha256(&service_key, "request");
    let signature = volcengine_hex(&volcengine_hmac_sha256(&signing_key, &string_to_sign));
    let authorization = format!(
        "HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={VOLCENGINE_SIGNED_HEADERS}, Signature={signature}",
        credentials.access_key_id
    );
    (
        payload,
        vec![
            ("Accept", String::from("application/json")),
            ("Content-Type", String::from(content_type)),
            ("X-Date", timestamp),
            ("X-Content-Sha256", payload_hash),
            ("Authorization", authorization),
        ],
    )
}

#[derive(Clone, Debug)]
struct VolcengineFailure {
    status: &'static str,
    http_status: Option<u16>,
}

impl VolcengineFailure {
    fn unavailable() -> Self {
        Self {
            status: "unavailable",
            http_status: None,
        }
    }

    fn http(status: u16) -> Self {
        Self {
            status: status_for_http(status),
            http_status: Some(status),
        }
    }
}

async fn volcengine_post_json(
    http: &ProbeHttp,
    url: &str,
    headers: Vec<(&'static str, String)>,
    body: String,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<(u16, HashMap<String, String>, Option<Value>), VolcengineFailure> {
    if context.cancel.is_cancelled() {
        return Err(VolcengineFailure::unavailable());
    }
    let work = async {
        let response = http
            .send_post_json(url, &headers, body, context)
            .await
            .map_err(|_| VolcengineFailure::unavailable())?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_ascii_lowercase(), value.to_string()))
            })
            .collect::<HashMap<_, _>>();
        let text = ProbeHttp::read_text(response, context)
            .await
            .map_err(|_| VolcengineFailure::unavailable())?;
        Ok::<_, VolcengineFailure>((status, headers, serde_json::from_str(&text).ok()))
    };
    tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), work)
        .await
        .map_err(|_| VolcengineFailure::unavailable())?
}

fn normalized_volcengine_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed volcengine row must normalize")
}

fn volcengine_status_row(status: &str, updated_at: &str, region: Option<&str>) -> Value {
    let mut row = json!({
        "provider":"volcengine",
        "source":"api",
        "status":status,
        "updatedAt":updated_at,
        "windows":[]
    });
    if let Some(region) = region.filter(|region| !region.is_empty()) {
        row["region"] = json!(region);
    }
    normalized_volcengine_row(row)
}

fn volcengine_agent_account_key(credentials: &VolcengineCredentials) -> String {
    hash_key(&[
        "volcengine",
        &credentials.access_key_id,
        &credentials.region,
        "agent-plan",
    ])
}

fn volcengine_agent_failure_row(
    credentials: &VolcengineCredentials,
    error: &VolcengineFailure,
    updated_at: &str,
) -> Value {
    normalized_volcengine_row(json!({
        "provider":"volcengine",
        "accountKey":volcengine_agent_account_key(credentials),
        "accountLabel":"Agent Plan",
        "source":"api",
        "status":error.status,
        "updatedAt":updated_at,
        "windows":[],
        "region":credentials.region
    }))
}

fn volcengine_attach_product(mut row: Value, product: &str) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut() {
                object.insert(String::from("productId"), json!(product));
            }
        }
    }
    row
}

async fn fetch_volcengine_coding_plan(
    credentials: &VolcengineCredentials,
    http: &ProbeHttp,
    endpoints: &VolcengineEndpoints,
    context: &ProbeContext,
    now_ms: f64,
    updated_at: &str,
    timeout_ms: u64,
) -> Result<Value, VolcengineFailure> {
    let (body, headers) = volcengine_sign_request(&endpoints.coding_plan_url, credentials, now_ms);
    let (status, _, body) = volcengine_post_json(
        http,
        &endpoints.coding_plan_url,
        headers,
        body,
        context,
        timeout_ms,
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(VolcengineFailure::http(status));
    }
    let (plan, response_updated_at, windows) = volcengine_parse_coding_plan(body.as_ref());
    let row = normalized_volcengine_row(json!({
        "provider":"volcengine",
        "accountKey":hash_key(&["volcengine",&credentials.access_key_id,&credentials.region]),
        "accountLabel":if plan.is_empty(){"Coding Plan"}else{&plan},
        "source":"api",
        "status":if windows.is_empty(){"unavailable"}else{"ok"},
        "updatedAt":response_updated_at.as_deref().unwrap_or(updated_at),
        "windows":windows,
        "region":credentials.region
    }));
    Ok(volcengine_attach_product(row, "coding-plan"))
}

async fn fetch_volcengine_agent_plan(
    credentials: &VolcengineCredentials,
    http: &ProbeHttp,
    endpoints: &VolcengineEndpoints,
    context: &ProbeContext,
    now_ms: f64,
    updated_at: &str,
    timeout_ms: u64,
) -> Result<Option<Value>, VolcengineFailure> {
    let (body, headers) = volcengine_sign_request(&endpoints.agent_plan_url, credentials, now_ms);
    let (status, _, body) = volcengine_post_json(
        http,
        &endpoints.agent_plan_url,
        headers,
        body,
        context,
        timeout_ms,
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(VolcengineFailure::http(status));
    }
    let (plan, windows) = volcengine_parse_agent_plan(body.as_ref());
    if windows.is_empty() {
        return Ok(None);
    }
    let row = normalized_volcengine_row(json!({
        "provider":"volcengine",
        "accountKey":volcengine_agent_account_key(credentials),
        "accountLabel":if plan.is_empty(){String::from("Agent Plan")}else{format!("Agent Plan {plan}")},
        "source":"api",
        "status":"ok",
        "updatedAt":updated_at,
        "windows":windows,
        "region":credentials.region
    }));
    Ok(Some(volcengine_attach_product(row, "agent-plan")))
}

fn volcengine_parse_ark_usage(
    headers: &HashMap<String, String>,
    body: Option<&Value>,
    now_ms: f64,
) -> (String, Vec<Value>) {
    let header = |name: &str| headers.get(name).cloned().unwrap_or_default();
    let remaining = volcengine_number(Some(&json!(header("x-ratelimit-remaining-requests"))));
    let limit = volcengine_number(Some(&json!(header("x-ratelimit-limit-requests"))));
    let reset = volcengine_reset_header_to_iso(&header("x-ratelimit-reset-requests"), now_ms);
    let updated_at = crate::runtime::iso_from_ms(now_ms as i64);
    if let (Some(remaining), Some(limit)) = (remaining, limit)
        && limit > 0.0
    {
        let remaining = remaining.max(0.0);
        return (
            updated_at,
            vec![json!({
                "kind":"session",
                "label":"Requests",
                "used":(limit-remaining).max(0.0),
                "limit":limit,
                "remaining":remaining,
                "resetsAt":reset,
                "windowMinutes":null,
                "showMeter":true
            })],
        );
    }
    let total_tokens = body.and_then(|body| {
        body.get("usage").and_then(|usage| {
            volcengine_number(
                usage
                    .get("total_tokens")
                    .or_else(|| usage.get("totalTokens")),
            )
        })
    });
    if let Some(total_tokens) = total_tokens {
        return (
            updated_at,
            vec![json!({
                "kind":"session",
                "label":"Requests",
                "used":total_tokens,
                "limit":null,
                "remaining":null,
                "resetsAt":reset,
                "windowMinutes":null,
                "showMeter":false
            })],
        );
    }
    (updated_at, Vec::new())
}

fn volcengine_ark_ambiguous_exhausted(status: u16, windows: &[Value]) -> bool {
    if status != 200 {
        return false;
    }
    let Some(window) = windows.first() else {
        return false;
    };
    window.get("showMeter") != Some(&Value::Bool(false))
        && volcengine_number(window.get("limit")).is_some_and(|limit| limit > 0.0)
        && volcengine_number(window.get("remaining")) == Some(0.0)
}

async fn probe_volcengine_ark_model(
    credentials: &VolcengineCredentials,
    http: &ProbeHttp,
    endpoints: &VolcengineEndpoints,
    context: &ProbeContext,
    now_ms: f64,
    timeout_ms: u64,
    model: &str,
) -> Result<(u16, String, Vec<Value>), VolcengineFailure> {
    let body = json!({
        "model":model,
        "max_tokens":1,
        "messages":[{"role":"user","content":"hi"}]
    })
    .to_string();
    let (status, headers, body) = volcengine_post_json(
        http,
        &endpoints.ark_chat_completions_url,
        vec![
            ("Accept", String::from("application/json")),
            ("Authorization", format!("Bearer {}", credentials.api_key)),
            ("Content-Type", String::from("application/json")),
        ],
        body,
        context,
        timeout_ms,
    )
    .await?;
    let (updated_at, windows) = volcengine_parse_ark_usage(&headers, body.as_ref(), now_ms);
    Ok((status, updated_at, windows))
}

async fn fetch_volcengine_ark_limits(
    credentials: &VolcengineCredentials,
    http: &ProbeHttp,
    endpoints: &VolcengineEndpoints,
    context: &ProbeContext,
    now_ms: f64,
    _updated_at: &str,
    timeout_ms: u64,
) -> Result<Value, VolcengineFailure> {
    if credentials.api_key.is_empty() {
        return Err(VolcengineFailure::unavailable());
    }
    let mut last_error = None;
    for model in VOLCENGINE_ARK_PROBE_MODELS {
        let (status, response_updated_at, mut windows) = probe_volcengine_ark_model(
            credentials,
            http,
            endpoints,
            context,
            now_ms,
            timeout_ms,
            model,
        )
        .await?;
        if status == 403 || status == 404 {
            last_error = Some(VolcengineFailure::unavailable());
            continue;
        }
        if status != 200 && status != 429 {
            return Err(VolcengineFailure::http(status));
        }
        let mut usage_updated_at = response_updated_at;
        if volcengine_ark_ambiguous_exhausted(status, &windows)
            && let Ok((confirm_status, confirm_updated, confirm_windows)) =
                probe_volcengine_ark_model(
                    credentials,
                    http,
                    endpoints,
                    context,
                    now_ms,
                    timeout_ms,
                    model,
                )
                .await
        {
            if confirm_status == 429 {
                if !confirm_windows.is_empty() {
                    windows = confirm_windows;
                    usage_updated_at = confirm_updated;
                }
            } else if volcengine_ark_ambiguous_exhausted(confirm_status, &confirm_windows) {
                windows = Vec::new();
                usage_updated_at = confirm_updated;
            } else {
                windows = confirm_windows;
                usage_updated_at = confirm_updated;
            }
        }
        let row = normalized_volcengine_row(json!({
            "provider":"volcengine",
            "accountKey":hash_key(&["volcengine",&credentials.api_key,&credentials.region]),
            "accountLabel":"Ark API",
            "source":"api",
            "status":if windows.is_empty(){"unavailable"}else{"ok"},
            "updatedAt":usage_updated_at,
            "windows":windows,
            "region":credentials.region
        }));
        return Ok(volcengine_attach_product(row, "ark"));
    }
    Err(last_error.unwrap_or_else(VolcengineFailure::unavailable))
}

fn volcengine_utc_now() -> (f64, String) {
    let now_ms = wall_now_ms();
    (now_ms, crate::runtime::iso_from_ms(now_ms as i64))
}

fn volcengine_has_explicit_credential(env: &HashMap<String, String>, config: &Value) -> bool {
    if let Some(object) = config.as_object() {
        for (key, value) in object {
            let lower = key.to_ascii_lowercase();
            if lower.contains("volcengine")
                && (lower.contains("key") || lower.contains("secret"))
                && value.as_str().and_then(|v| clean_secret(Some(v))).is_some()
            {
                return true;
            }
        }
    }
    env.iter().any(|(key, value)| {
        clean_secret(Some(value)).is_some()
            && (key.starts_with("VOLCENGINE_")
                || key.starts_with("VOLC_")
                || key.starts_with("DOUBAO_")
                || key.starts_with("ARK_"))
            && (key.contains("KEY") || key.contains("SECRET"))
    })
}

fn volcengine_js_string(value: Option<&Value>) -> String {
    value
        .filter(|value| jssemantics::truthy(value))
        .map(jssemantics::string_convert)
        .unwrap_or_default()
}

fn volcengine_arkcli_account_key(viewer: &Value, product: &str) -> String {
    hash_key(&[
        "volcengine",
        "arkcli",
        &volcengine_js_string(viewer.get("account_id")),
        &volcengine_js_string(viewer.get("user_id")),
        &volcengine_js_string(viewer.get("region")),
        product,
    ])
}

fn volcengine_cli_status_row(status: &str, updated_at: &str) -> Value {
    normalized_volcengine_row(json!({
        "provider":"volcengine",
        "source":"cli",
        "status":status,
        "updatedAt":updated_at,
        "windows":[]
    }))
}

fn volcengine_cli_window(period: &Value, label: &str) -> Result<Option<Value>, ()> {
    let (kind, title, minutes) = match label {
        "5h" => ("session", "5-hour", 300),
        "daily" => ("daily", "Daily", 1_440),
        "weekly" => ("weekly", "Weekly", 10_080),
        "monthly" => ("billing", "Monthly", 43_200),
        _ => return Ok(None),
    };
    let resets_at = period
        .get("reset_at")
        .and_then(Value::as_str)
        .and_then(volcengine_parse_date_text);
    let mut window = json!({
        "kind":kind,
        "label":title,
        "windowMinutes":minutes,
        "resetsAt":resets_at,
        "showMeter":true
    });
    let total_present = period.get("total").is_some();
    let used_present = period.get("used").is_some();
    if !total_present && !used_present {
        let percent = period
            .get("percent")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .ok_or(())?;
        let used_percent = percent.min(100.0);
        window["usedPercent"] = number_json(used_percent);
        window["remainingPercent"] = number_json(100.0 - used_percent);
        return Ok(Some(window));
    }
    let used = if used_present {
        period
            .get("used")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .ok_or(())?
    } else if period.get("percent").and_then(Value::as_f64) == Some(0.0) {
        0.0
    } else {
        return Err(());
    };
    let total = period
        .get("total")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or(())?;
    if total == 0.0 {
        return Ok(None);
    }
    window["used"] = number_json(used);
    window["limit"] = number_json(total);
    window["remaining"] = number_json((total - used).max(0.0));
    window["usedPercent"] = number_json((used / total * 100.0).min(100.0));
    Ok(Some(window))
}

fn volcengine_parse_arkcli_plan(
    body: &Value,
    updated_at: &str,
    product: &str,
) -> Result<Option<Value>, ()> {
    let viewer = body.get("viewer").ok_or(())?;
    if !viewer.get("account_id").is_some_and(jssemantics::truthy)
        || !body.get("items").is_some_and(Value::is_array)
        || !matches!(product, "agent-plan" | "coding-plan")
    {
        return Err(());
    }
    let item = body
        .get("items")
        .and_then(Value::as_array)
        .expect("checked")
        .iter()
        .find(|entry| entry.get("product") == Some(&json!(product)))
        .ok_or(())?;
    if item.get("error").is_some_and(jssemantics::truthy)
        || !item.get("subscribed").is_some_and(Value::is_boolean)
    {
        return Err(());
    }
    if item.get("subscribed") == Some(&Value::Bool(false)) {
        return Ok(None);
    }
    let periods = item.get("periods").and_then(Value::as_array).ok_or(())?;
    let mut windows = Vec::new();
    for label in ["5h", "daily", "weekly", "monthly"] {
        let period = periods.iter().find(|entry| {
            entry.get("label") == Some(&json!(label))
                || (label == "5h" && entry.get("label") == Some(&json!("session")))
        });
        if let Some(period) = period
            && let Some(window) = volcengine_cli_window(period, label)?
        {
            let mut window = window;
            window["productId"] = json!(product);
            windows.push(window);
        }
    }
    if windows.is_empty() {
        return Err(());
    }
    let label = if product == "agent-plan" {
        "Agent Plan"
    } else {
        "Coding Plan"
    };
    Ok(Some(normalized_volcengine_row(json!({
        "provider":"volcengine",
        "source":"cli",
        "status":"ok",
        "updatedAt":updated_at,
        "accountKey":volcengine_arkcli_account_key(viewer,product),
        "accountLabel":label,
        "planLabel":item.get("tier").and_then(Value::as_str).unwrap_or(""),
        "region":viewer.get("region").cloned().unwrap_or(Value::Null),
        "windows":windows
    }))))
}

fn volcengine_path_join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn resolve_arkcli_command(env: &HashMap<String, String>) -> String {
    let command = env
        .get("TOKEN_MONITOR_ARKCLI_COMMAND")
        .filter(|v| !v.is_empty())
        .cloned()
        .unwrap_or_else(|| String::from("arkcli"));
    if command.contains('/') || command.contains('\\') {
        return command;
    }
    let windows = cfg!(windows);
    let delimiter = if windows { ';' } else { ':' };
    let suffixes: &[&str] = if windows {
        &["", ".exe", ".cmd"]
    } else {
        &[""]
    };
    let mut directories = env
        .get("PATH")
        .or_else(|| env.get("Path"))
        .cloned()
        .unwrap_or_default()
        .split(delimiter)
        .filter(|part| !part.is_empty())
        .map(String::from)
        .collect::<Vec<_>>();
    if windows {
        for key in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(dir) = env.get(key).filter(|v| !v.is_empty()) {
                directories.push(volcengine_path_join(dir, "npm"));
            }
        }
        if let Some(dir) = env.get("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            directories.push(volcengine_path_join(dir, "pnpm"));
        }
        if let Some(dir) = env.get("USERPROFILE").filter(|v| !v.is_empty()) {
            directories.push(volcengine_path_join(dir, ".npm-global"));
        }
    } else {
        directories.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
                .into_iter()
                .map(String::from),
        );
        if let Some(home) = env.get("HOME").filter(|v| !v.is_empty()) {
            directories.push(volcengine_path_join(home, ".npm-global/bin"));
            directories.push(volcengine_path_join(home, ".bun/bin"));
            directories.push(volcengine_path_join(home, ".local/bin"));
        }
    }
    let mut seen = HashSet::new();
    directories.retain(|dir| seen.insert(dir.clone()));
    for dir in directories {
        for suffix in suffixes {
            let candidate = volcengine_path_join(&dir, &format!("{command}{suffix}"));
            let Ok(real) = std::fs::canonicalize(&candidate) else {
                continue;
            };
            let real_text = real.to_string_lossy().to_string();
            if real_text.to_ascii_lowercase().ends_with(".cmd")
                || real_text.to_ascii_lowercase().ends_with(".bat")
            {
                continue;
            }
            let platform = match std::env::consts::OS {
                "macos" => "darwin",
                "windows" => "windows",
                _ => "linux",
            };
            let arch = match std::env::consts::ARCH {
                "x86_64" => "amd64",
                "aarch64" => "arm64",
                other => other,
            };
            let extension = if windows { ".exe" } else { "" };
            let mut roots = Vec::new();
            if let Some(parent) = real.parent().and_then(|p| p.parent()) {
                roots.push(parent.to_path_buf());
            }
            roots.push(
                std::path::Path::new(&dir)
                    .join("node_modules")
                    .join("@volcengine")
                    .join("ark-cli"),
            );
            roots.dedup();
            for root in roots {
                if !root.file_name().is_some_and(|name| name == "ark-cli") {
                    continue;
                }
                let binary = root
                    .join("bin")
                    .join(format!("arkcli-{platform}-{arch}{extension}"));
                if binary.exists() {
                    return binary.to_string_lossy().to_string();
                }
            }
            return real_text;
        }
    }
    command
}

#[derive(Debug)]
enum ArkcliFailure {
    NotConfigured,
    Unavailable,
    Cancelled,
}

async fn run_arkcli(
    args: &[&str],
    env: &HashMap<String, String>,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Value, ArkcliFailure> {
    use tokio::io::AsyncReadExt;
    if context.cancel.is_cancelled() {
        return Err(ArkcliFailure::Cancelled);
    }
    let command = resolve_arkcli_command(env);
    let mut builder = tokio::process::Command::new(command);
    builder
        .args(args)
        .env_clear()
        .envs(env.iter())
        .env("ARKCLI_NO_UPDATE_NOTIFIER", "1")
        .env("ARKCLI_CALLER_TYPE", "ai_agent")
        .env("ARKCLI_CALLER_NAME", "token-monitor")
        .env("ARKCLI_SKILL_NAME", "arkcli-usage")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = match builder.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ArkcliFailure::NotConfigured);
        }
        Err(_) => return Err(ArkcliFailure::Unavailable),
    };
    let mut stdout = child.stdout.take().expect("piped stdout");
    let read_stdout = tokio::spawn(async move {
        let mut output = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match stdout.read(&mut buf).await {
                Ok(0) => return Ok::<Vec<u8>, std::io::Error>(output),
                Ok(n) => {
                    if output.len() + n > 1024 * 1024 {
                        return Err(std::io::Error::other("maxBuffer"));
                    }
                    output.extend_from_slice(&buf[..n]);
                }
                Err(error) => return Err(error),
            }
        }
    });
    enum Exit {
        Finished(std::io::Result<std::process::ExitStatus>),
        Timeout,
        Cancelled,
    }
    let timeout = tokio::time::sleep(std::time::Duration::from_millis(timeout_ms));
    tokio::pin!(timeout);
    let exit = tokio::select! {
        result = child.wait() => Exit::Finished(result),
        _ = &mut timeout => Exit::Timeout,
        () = context.cancel.cancelled() => Exit::Cancelled,
    };
    let cancelled = matches!(exit, Exit::Cancelled) || context.cancel.is_cancelled();
    if cancelled || matches!(exit, Exit::Timeout) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    let stdout = read_stdout
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("join")));
    if cancelled {
        return Err(ArkcliFailure::Cancelled);
    }
    if matches!(exit, Exit::Timeout) {
        return Err(ArkcliFailure::Unavailable);
    }
    let stdout = stdout.map_err(|_| ArkcliFailure::Unavailable)?;
    match exit {
        Exit::Finished(Ok(status)) if status.success() => {
            serde_json::from_slice(&stdout).map_err(|_| ArkcliFailure::Unavailable)
        }
        _ => Err(ArkcliFailure::Unavailable),
    }
}

fn volcengine_push_unique(items: &mut Vec<String>, value: &str) {
    if !items.iter().any(|item| item == value) {
        items.push(String::from(value));
    }
}

async fn fetch_arkcli_plan_keys(
    env: &HashMap<String, String>,
    context: &ProbeContext,
    timeout_ms: u64,
    profile: Option<&str>,
) -> Result<(HashSet<String>, Vec<String>), ArkcliFailure> {
    let mut args = vec!["plans", "get", "--format", "json"];
    if let Some(profile) = profile.filter(|v| !v.is_empty()) {
        args.push("--profile");
        args.push(profile);
    }
    let body = run_arkcli(&args, env, context, timeout_ms).await?;
    let plans = body
        .get("plans")
        .and_then(Value::as_array)
        .ok_or(ArkcliFailure::Unavailable)?;
    let mut subscribed = HashSet::new();
    let mut unknown = Vec::new();
    for plan in plans {
        let Some(key) = plan.get("key").and_then(Value::as_str) else {
            return Err(ArkcliFailure::Unavailable);
        };
        if !matches!(key, "agent-plan" | "coding-plan") {
            continue;
        }
        let status = plan.get("status").and_then(Value::as_str).unwrap_or("");
        if plan.get("scope") != Some(&json!("personal"))
            || plan.get("error").is_some()
            || status.is_empty()
        {
            volcengine_push_unique(&mut unknown, key);
        } else if matches!(status, "Effective" | "Running") {
            subscribed.insert(String::from(key));
        } else if !matches!(status, "Pending" | "Expired") {
            volcengine_push_unique(&mut unknown, key);
        }
    }
    for product in &unknown {
        subscribed.remove(product);
    }
    Ok((subscribed, unknown))
}

async fn fetch_volcengine_arkcli_limits(
    env: &HashMap<String, String>,
    context: &ProbeContext,
    updated_at: &str,
    previous_limits: Option<&Value>,
    timeout_ms: u64,
) -> Vec<Value> {
    let status_row = |status: &str| volcengine_cli_status_row(status, updated_at);
    let previous = previous_limits
        .and_then(|value| value.get("providers"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.get("provider") == Some(&json!("volcengine")))
        .collect::<Vec<_>>();
    let previous_cli_keys = previous
        .iter()
        .filter(|row| row.get("source") == Some(&json!("cli")))
        .filter_map(|row| {
            row.get("accountKey")
                .and_then(Value::as_str)
                .map(String::from)
        })
        .collect::<HashSet<_>>();
    let mut authenticated = false;
    let result: Result<Vec<Value>, ArkcliFailure> = async {
        let auth = run_arkcli(
            &["auth", "status", "--format", "json"],
            env,
            context,
            timeout_ms,
        )
        .await?;
        let Some(logged_in) = auth.get("logged_in").and_then(Value::as_bool) else {
            return Err(ArkcliFailure::Unavailable);
        };
        let method = auth
            .get("auth_method")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !logged_in || !matches!(method, "sso" | "sts" | "aksk") {
            return Ok(vec![status_row("notConfigured")]);
        }
        authenticated = true;
        let profile = auth
            .get("active_profile")
            .and_then(|profile| profile.get("name"))
            .and_then(Value::as_str)
            .map(String::from);
        let (subscribed, unknown) =
            fetch_arkcli_plan_keys(env, context, timeout_ms, profile.as_deref()).await?;
        let products = ["agent-plan", "coding-plan"]
            .into_iter()
            .filter(|product| subscribed.contains(*product))
            .collect::<Vec<_>>();
        let absent = ["agent-plan", "coding-plan"]
            .into_iter()
            .filter(|product| {
                !subscribed.contains(*product) && !unknown.iter().any(|item| item == product)
            })
            .collect::<Vec<_>>();
        let mut set = tokio::task::JoinSet::new();
        for (index, product) in products.iter().enumerate() {
            let env = env.clone();
            let context = clone_probe_context(context);
            let profile = profile.clone();
            let product = String::from(*product);
            set.spawn(async move {
                let mut args = vec![
                    "usage",
                    "plan",
                    "--product",
                    product.as_str(),
                    "--format",
                    "json",
                ];
                if let Some(profile) = profile.as_deref().filter(|v| !v.is_empty()) {
                    args.push("--profile");
                    args.push(profile);
                }
                let result = run_arkcli(&args, &env, &context, timeout_ms).await;
                (index, product, result)
            });
        }
        let mut results = Vec::new();
        while let Some(joined) = set.join_next().await {
            if let Ok(item) = joined {
                results.push(item);
            }
        }
        results.sort_by_key(|(index, _, _)| *index);
        if context.cancel.is_cancelled() {
            return Err(ArkcliFailure::Cancelled);
        }
        let mut rows = Vec::new();
        let mut fulfilled = Vec::new();
        let mut failed_products = unknown.clone();
        for (_, product, result) in results {
            match result {
                Ok(body) => {
                    let viewer = body.get("viewer").cloned().unwrap_or(Value::Null);
                    match volcengine_parse_arkcli_plan(&body, updated_at, &product) {
                        Ok(row) => fulfilled.push((product, viewer, row)),
                        Err(()) => {
                            volcengine_push_unique(&mut failed_products, &product);
                        }
                    }
                }
                Err(_) => {
                    volcengine_push_unique(&mut failed_products, &product);
                }
            }
        }
        let mut removals: Vec<(String, Value)> = Vec::new();
        let mut remove = |viewer: &Value, product: &str| {
            let key = volcengine_arkcli_account_key(viewer, product);
            if previous_cli_keys.contains(&key) && !removals.iter().any(|(seen, _)| seen == &key) {
                removals.push((
                    key.clone(),
                    json!({"provider":"volcengine","accountKey":key,"removed":true}),
                ));
            }
        };
        for (product, viewer, row) in &fulfilled {
            if row.is_none() {
                remove(viewer, product);
            }
            for absent_product in &absent {
                remove(viewer, absent_product);
            }
        }
        let mut viewer = fulfilled.first().map(|(_, viewer, _)| viewer.clone());
        if fulfilled.is_empty() && !absent.is_empty() && !previous_cli_keys.is_empty() {
            let product = absent[0];
            let mut args = vec!["usage", "plan", "--product", product, "--format", "json"];
            if let Some(profile) = profile.as_deref().filter(|v| !v.is_empty()) {
                args.push("--profile");
                args.push(profile);
            }
            let body = run_arkcli(&args, env, context, timeout_ms).await?;
            if body
                .get("viewer")
                .and_then(|v| v.get("account_id"))
                .is_none()
                || !body.get("items").is_some_and(Value::is_array)
            {
                return Err(ArkcliFailure::Unavailable);
            }
            let body_viewer = body.get("viewer").cloned().unwrap_or(Value::Null);
            for product in &absent {
                remove(&body_viewer, product);
            }
            viewer = Some(body_viewer);
        }
        if context.cancel.is_cancelled() {
            return Err(ArkcliFailure::Cancelled);
        }
        for (_, _, row) in fulfilled {
            if let Some(row) = row {
                rows.push(row);
            }
        }
        if let Some(viewer) = viewer {
            for product in failed_products {
                if !matches!(product.as_str(), "agent-plan" | "coding-plan") {
                    continue;
                }
                let label = if product == "agent-plan" {
                    "Agent Plan"
                } else {
                    "Coding Plan"
                };
                rows.push(normalized_volcengine_row(json!({
                    "provider":"volcengine",
                    "source":"cli",
                    "status":"unavailable",
                    "updatedAt":updated_at,
                    "accountKey":volcengine_arkcli_account_key(&viewer,&product),
                    "accountLabel":label,
                    "region":viewer.get("region").cloned().unwrap_or(Value::Null),
                    "windows":[]
                })));
            }
        }
        if !rows.is_empty() || !removals.is_empty() {
            rows.extend(removals.into_iter().map(|(_, row)| row));
            return Ok(rows);
        }
        let unavailable =
            !unknown.is_empty() || previous.iter().any(|row| row.get("accountKey").is_some());
        Ok(vec![status_row(if unavailable {
            "unavailable"
        } else {
            "notConfigured"
        })])
    }
    .await;
    match result {
        Ok(rows) => rows,
        Err(ArkcliFailure::NotConfigured) => vec![status_row(if authenticated {
            "unavailable"
        } else {
            "notConfigured"
        })],
        Err(_) => vec![status_row("unavailable")],
    }
}

fn volcengine_scope_filter(rows: Vec<Value>, config: &Value, updated_at: &str) -> Vec<Value> {
    let Some(scope) = config
        .get("limitRefreshScope")
        .filter(|scope| scope.get("provider") == Some(&json!("volcengine")))
    else {
        return rows;
    };
    let fields = [
        ("accountKey", scope.get("accountKey").cloned()),
        (
            "accountId",
            scope
                .get("accountId")
                .or_else(|| scope.get("managedAccountId"))
                .or_else(|| scope.get("id"))
                .cloned(),
        ),
        (
            "accountEmail",
            scope
                .get("accountEmail")
                .or_else(|| scope.get("email"))
                .cloned(),
        ),
        (
            "accountName",
            scope
                .get("accountName")
                .or_else(|| scope.get("name"))
                .cloned(),
        ),
        ("accountLabel", scope.get("accountLabel").cloned()),
    ];
    let Some((field, value)) = fields.iter().find_map(|(field, value)| {
        value
            .as_ref()
            .filter(|value| jssemantics::truthy(value))
            .map(jssemantics::string_convert)
            .filter(|v| !v.trim().is_empty())
            .map(|v| (*field, v.trim().to_ascii_lowercase()))
    }) else {
        return rows;
    };
    let selected = rows
        .iter()
        .filter(|row| {
            row.get(field)
                .filter(|row_value| jssemantics::truthy(row_value))
                .map(jssemantics::string_convert)
                .is_some_and(|row_value| row_value.trim().to_ascii_lowercase() == value)
        })
        .cloned()
        .collect::<Vec<_>>();
    if !selected.is_empty() {
        return selected;
    }
    vec![normalized_volcengine_row(json!({
        "provider":"volcengine",
        "source":"cli",
        "status":"unavailable",
        "updatedAt":updated_at,
        "windows":[]
    }))]
}

async fn fetch_volcengine(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    endpoints: VolcengineEndpoints,
    fetch_timeout_ms: u64,
) -> ProbeOutcome {
    let (now_ms, updated_at) = volcengine_utc_now();
    let config = request.config;
    let Some(credentials) = volcengine_credentials(&env, &config) else {
        if volcengine_has_explicit_credential(&env, &config)
            || env.get("TOKEN_MONITOR_VOLCENGINE_ARKCLI") == Some(&String::from("0"))
        {
            return ProbeOutcome::Rows(vec![volcengine_status_row(
                "notConfigured",
                &updated_at,
                None,
            )]);
        }
        let rows = fetch_volcengine_arkcli_limits(
            &env,
            &context,
            &updated_at,
            config.get("previousLimits"),
            5_000,
        )
        .await;
        return ProbeOutcome::Rows(volcengine_scope_filter(rows, &config, &updated_at));
    };

    let result: Result<Vec<Value>, VolcengineFailure> = async {
        if !credentials.signed {
            return fetch_volcengine_ark_limits(
                &credentials,
                &http,
                &endpoints,
                &context,
                now_ms,
                &updated_at,
                fetch_timeout_ms,
            )
            .await
            .map(|row| vec![row]);
        }
        let agent_credentials = volcengine_agent_credentials(&env, &config);
        let coding_future = fetch_volcengine_coding_plan(
            &credentials,
            &http,
            &endpoints,
            &context,
            now_ms,
            &updated_at,
            fetch_timeout_ms,
        );
        let agent_future = async {
            if let Some(agent) = agent_credentials.clone().filter(|agent| !agent.unusable) {
                fetch_volcengine_agent_plan(
                    &agent,
                    &http,
                    &endpoints,
                    &context,
                    now_ms,
                    &updated_at,
                    fetch_timeout_ms,
                )
                .await
            } else {
                Ok(None)
            }
        };
        let (coding, agent) = tokio::join!(coding_future, agent_future);
        let agent_row = if let Some(agent_credentials) = agent_credentials.as_ref() {
            if agent_credentials.unusable {
                Some(volcengine_agent_failure_row(
                    agent_credentials,
                    &VolcengineFailure {
                        status: "unauthorized",
                        http_status: None,
                    },
                    &updated_at,
                ))
            } else {
                match agent {
                    Ok(row) => row,
                    Err(error) => {
                        let unseen = matches!(error.http_status, Some(401 | 403 | 404));
                        if agent_credentials.explicit || !unseen {
                            Some(volcengine_agent_failure_row(
                                agent_credentials,
                                &error,
                                &updated_at,
                            ))
                        } else {
                            None
                        }
                    }
                }
            }
        } else {
            None
        };
        let coding_row = coding.as_ref().ok().and_then(|row| {
            row.get("windows")
                .and_then(Value::as_array)
                .is_some_and(|windows| !windows.is_empty())
                .then(|| row.clone())
        });
        if let Some(coding_row) = coding_row {
            let mut rows = vec![coding_row];
            if let Some(agent_row) = agent_row {
                rows.push(agent_row);
            }
            return Ok(rows);
        }
        if let Some(agent_row) = agent_row {
            if coding.is_err()
                && !credentials.api_key.is_empty()
                && let Ok(ark_row) = fetch_volcengine_ark_limits(
                    &credentials,
                    &http,
                    &endpoints,
                    &context,
                    now_ms,
                    &updated_at,
                    fetch_timeout_ms,
                )
                .await
            {
                return Ok(vec![ark_row, agent_row]);
            }
            let coding_key = hash_key(&[
                "volcengine",
                &credentials.access_key_id,
                &credentials.region,
            ]);
            let previous_coding = config
                .get("previousLimits")
                .and_then(|value| value.get("providers"))
                .and_then(Value::as_array)
                .is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row.get("provider") == Some(&json!("volcengine"))
                            && row.get("accountKey") == Some(&json!(coding_key.clone()))
                    })
                });
            if previous_coding {
                let status = coding
                    .as_ref()
                    .err()
                    .map_or("unavailable", |error| error.status);
                let mut failure =
                    volcengine_status_row(status, &updated_at, Some(&credentials.region));
                failure["accountKey"] = json!(coding_key);
                failure["accountLabel"] = json!("Coding Plan");
                return Ok(vec![failure, agent_row]);
            }
            return Ok(vec![agent_row]);
        }
        match coding {
            Err(error) => {
                if credentials.api_key.is_empty() {
                    return Err(error);
                }
                fetch_volcengine_ark_limits(
                    &credentials,
                    &http,
                    &endpoints,
                    &context,
                    now_ms,
                    &updated_at,
                    fetch_timeout_ms,
                )
                .await
                .map(|row| vec![row])
            }
            Ok(row) => Ok(vec![row]),
        }
    }
    .await;
    match result {
        Ok(rows) => ProbeOutcome::Rows(rows),
        Err(error) => ProbeOutcome::Rows(vec![volcengine_status_row(
            error.status,
            &updated_at,
            Some(&credentials.region),
        )]),
    }
}

// ---- OpenCode ---------------------------------------------------------------
//
// Headless port of src/shared/providers/opencode/{limits,goApi,goLimits,web,console}.js.
// The GUI profile editor is outside the headless injection surface; ambient
// auth.json / OPENCODE_AUTH_CONTENT, cookie lanes and the opt-in local SQLite
// ledger are reproduced here.

const OPENCODE_ORIGIN: &str = "https://opencode.ai";
const OPENCODE_PROFILE_TIMEOUT_MS: u64 = 15_000;
const OPENCODE_WORKSPACES_SERVER_ID: &str =
    "def39973159c7f0483d8793a822b8dbb10d067e12c65455fcb4608459ba0234f";
const OPENCODE_SUBSCRIPTION_SERVER_ID: &str =
    "7abeebee372f304e050aaaf92be863f4a86490e382f8c79db68fd94040d691b4";
const OPENCODE_SESSION_MS: f64 = 5.0 * 60.0 * 60.0 * 1000.0;
const OPENCODE_WEEK_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1000.0;

#[derive(Clone)]
struct OpenCodeEndpoints {
    origin: String,
}

impl OpenCodeEndpoints {
    fn usage(&self) -> String {
        format!("{}/zen/go/v1/usage", self.origin)
    }
    fn console(&self, path: &str) -> String {
        format!("{}/console/api/{path}", self.origin)
    }
    fn server(&self) -> String {
        format!("{}/_server", self.origin)
    }
    fn go_page(&self, workspace: &str) -> String {
        format!("{}/workspace/{workspace}/go", self.origin)
    }
    fn billing_page(&self, workspace: &str) -> String {
        format!("{}/workspace/{workspace}/billing", self.origin)
    }
}

#[derive(Clone)]
struct OpenCodeHttp {
    proxied_follow: ProbeHttp,
    direct_follow: ProbeHttp,
    direct_manual: ProbeHttp,
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant origin above; this is not a user-facing override.
pub fn opencode_registry(env: HashMap<String, String>, origin: String) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = OpenCodeHttp {
        proxied_follow: ProbeHttp::new(&env),
        direct_follow: ProbeHttp::direct_follow_redirect(),
        direct_manual: ProbeHttp::direct_no_redirect(),
    };
    let endpoints = OpenCodeEndpoints { origin };
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let endpoints = endpoints.clone();
        Box::pin(async move { fetch_opencode(request, context, env, http, endpoints).await })
    });
    registry_from_fetchers(vec![("opencode", fetcher)])
}

fn normalized_opencode_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed opencode row must normalize")
}

fn opencode_iso(ms: f64) -> String {
    crate::runtime::iso_from_ms(ms as i64)
}

fn opencode_number(value: Option<&Value>) -> Option<f64> {
    finite_number(value)
}

fn opencode_round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn opencode_window(
    kind: &str,
    used_percent: f64,
    resets_at: Option<String>,
    window_minutes: f64,
) -> Value {
    json!({
        "kind": kind,
        "usedPercent": number_json(used_percent.clamp(0.0, 100.0)),
        "used": Value::Null,
        "limit": Value::Null,
        "resetsAt": resets_at,
        "windowMinutes": number_json(window_minutes)
    })
}

fn opencode_tag_windows(windows: &[Value], source: &str, product: &str) -> Vec<Value> {
    windows
        .iter()
        .cloned()
        .map(|mut window| {
            if let Some(object) = window.as_object_mut() {
                object.insert(String::from("source"), json!(source));
                object.insert(String::from("productId"), json!(product));
            }
            window
        })
        .collect()
}

fn opencode_window_key(window: &Value) -> String {
    [
        window.get("kind").and_then(Value::as_str).unwrap_or(""),
        window.get("metric").and_then(Value::as_str).unwrap_or(""),
        window.get("label").and_then(Value::as_str).unwrap_or(""),
    ]
    .join(":")
}

fn opencode_supplemental_zen_windows(taken: &[Value], zen: &OpenCodeSourceProbe) -> Vec<Value> {
    let keys: HashSet<String> = taken.iter().map(opencode_window_key).collect();
    zen.windows
        .iter()
        .filter(|window| {
            let key = opencode_window_key(window);
            key.is_empty() || !keys.contains(&key)
        })
        .cloned()
        .collect()
}

fn opencode_balance_window(balance: Option<f64>) -> Option<Value> {
    balance.filter(|value| value.is_finite()).map(|value| {
        json!({
            "kind":"billing",
            "metric":"credits",
            "source":"web",
            "productId":"zen",
            "label":"Balance",
            "remaining":number_json(value),
            "currency":"USD",
            "showMeter":false
        })
    })
}

fn opencode_sha256_hex(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn opencode_go_identity(api_key: &str) -> String {
    format!("go-api:{}", opencode_sha256_hex(api_key))
}

fn opencode_cookie_account_key(cookie: &str) -> String {
    if cookie.is_empty() {
        return String::new();
    }
    let short = &opencode_sha256_hex(cookie)[..12];
    hash_key(&["opencode", &format!("cookie:{short}")])
}

fn opencode_data_dir(env: &HashMap<String, String>) -> String {
    if let Some(xdg) = env.get("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        return std::path::Path::new(xdg)
            .join("opencode")
            .to_string_lossy()
            .into_owned();
    }
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .cloned()
        .or_else(|| std::env::var("HOME").ok())
        .unwrap_or_default();
    std::path::Path::new(&home)
        .join(".local/share/opencode")
        .to_string_lossy()
        .into_owned()
}

fn opencode_read_go_api_key(env: &HashMap<String, String>) -> String {
    if let Some(explicit) = clean_secret(
        env.get("TOKEN_MONITOR_OPENCODE_API_KEY")
            .map(String::as_str),
    ) {
        return explicit;
    }
    let inline = env
        .get("OPENCODE_AUTH_CONTENT")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if !inline.is_empty()
        && let Ok(document) = serde_json::from_str::<Value>(&inline)
    {
        let entry = document.get("opencode-go");
        let type_text = entry
            .and_then(|entry| entry.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if entry.is_some() && (type_text.is_empty() || type_text == "api") {
            return entry
                .and_then(|entry| entry.get("key"))
                .and_then(Value::as_str)
                .and_then(|key| clean_secret(Some(key)))
                .unwrap_or_default();
        }
        return String::new();
    }
    let path = std::path::Path::new(&opencode_data_dir(env)).join("auth.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let Ok(document) = serde_json::from_str::<Value>(&raw) else {
        return String::new();
    };
    let Some(entry) = document.get("opencode-go") else {
        return String::new();
    };
    if entry.get("type").and_then(Value::as_str) != Some("api") {
        return String::new();
    }
    entry
        .get("key")
        .and_then(Value::as_str)
        .and_then(|key| clean_secret(Some(key)))
        .unwrap_or_default()
}

fn opencode_is_db_filename(name: &str) -> bool {
    if !name.ends_with(".db") {
        return false;
    }
    let stem = &name[..name.len() - 3];
    if stem == "opencode" {
        return true;
    }
    stem.strip_prefix("opencode-").is_some_and(|channel| {
        !channel.is_empty()
            && channel
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    })
}

fn opencode_db_paths(env: &HashMap<String, String>) -> Vec<String> {
    let override_path = env
        .get("OPENCODE_DB")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if !override_path.is_empty()
        && std::fs::metadata(&override_path).is_ok_and(|metadata| metadata.is_file())
    {
        return vec![override_path];
    }
    let directory = opencode_data_dir(env);
    let Ok(entries) = std::fs::read_dir(&directory) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| opencode_is_db_filename(name))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            std::path::Path::new(&directory)
                .join(name)
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[derive(Clone)]
struct OpenCodeLocalRow {
    created_ms: f64,
    cost: f64,
}

fn opencode_read_local_rows(path: &str) -> Result<Vec<OpenCodeLocalRow>, ()> {
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| ())?;
    db.execute_batch("PRAGMA busy_timeout = 250")
        .map_err(|_| ())?;
    let mut statement = db
        .prepare(
            "SELECT CAST(COALESCE(json_extract(data,'$.time.created'), time_created) AS INTEGER) AS createdMs, CAST(json_extract(data,'$.cost') AS REAL) AS cost FROM message WHERE json_valid(data) AND json_extract(data,'$.providerID') = 'opencode-go' AND json_extract(data,'$.role') = 'assistant' AND json_type(data,'$.cost') IN ('integer','real')",
        )
        .map_err(|_| ())?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, f64>(0)?, row.get::<_, f64>(1)?)))
        .map_err(|_| ())?
        .filter_map(Result::ok)
        .filter(|(created, cost)| {
            created.is_finite() && *created > 0.0 && cost.is_finite() && *cost >= 0.0
        })
        .map(|(created_ms, cost)| OpenCodeLocalRow { created_ms, cost })
        .collect();
    Ok(rows)
}

fn opencode_utc_parts(ms: f64) -> (i32, u32, u32, u32) {
    let zoned = jiff::Timestamp::from_millisecond(ms as i64)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_zoned(jiff::tz::TimeZone::UTC);
    let date = zoned.date();
    (
        date.year().into(),
        date.month() as u32,
        date.day() as u32,
        zoned.weekday().to_monday_zero_offset() as u32,
    )
}

fn opencode_utc_ms(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    milli: u32,
) -> f64 {
    jiff::civil::datetime(
        year as i16,
        month as i8,
        day as i8,
        hour as i8,
        minute as i8,
        second as i8,
        (milli * 1_000_000) as i32,
    )
    .to_zoned(jiff::tz::TimeZone::UTC)
    .map(|zoned| zoned.timestamp().as_millisecond() as f64)
    .unwrap_or(0.0)
}

fn opencode_days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

fn opencode_month_bounds(now_ms: f64, anchor_ms: Option<f64>) -> (f64, f64) {
    let (year, month, _, _) = opencode_utc_parts(now_ms);
    let Some(anchor) = anchor_ms else {
        let start = opencode_utc_ms(year, month, 1, 0, 0, 0, 0);
        let (ny, nm) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        return (start, opencode_utc_ms(ny, nm, 1, 0, 0, 0, 0));
    };
    let zoned = jiff::Timestamp::from_millisecond(anchor as i64)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_zoned(jiff::tz::TimeZone::UTC);
    let dt = zoned.datetime();
    let anchored = |year: i32, month: u32| {
        let day = (dt.day() as u32).min(opencode_days_in_month(year, month));
        opencode_utc_ms(
            year,
            month,
            day,
            dt.hour() as u32,
            dt.minute() as u32,
            dt.second() as u32,
            dt.millisecond() as u32,
        )
    };
    let mut start = anchored(year, month);
    let (mut end_year, mut end_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    if start > now_ms {
        let (py, pm) = if month == 1 {
            (year - 1, 12)
        } else {
            (year, month - 1)
        };
        start = anchored(py, pm);
        end_year = year;
        end_month = month;
    }
    (start, anchored(end_year, end_month))
}

fn opencode_collect_go_local(env: &HashMap<String, String>, now_ms: f64) -> OpenCodeSourceProbe {
    let paths = opencode_db_paths(env);
    if paths.is_empty() {
        return OpenCodeSourceProbe::empty("notConfigured");
    }
    let mut rows = Vec::new();
    let mut read = false;
    for path in &paths {
        if let Ok(mut part) = opencode_read_local_rows(path) {
            rows.append(&mut part);
            read = true;
        }
    }
    if !read {
        return OpenCodeSourceProbe::empty("unavailable");
    }
    if rows.is_empty() {
        return OpenCodeSourceProbe::empty("notConfigured");
    }
    let limits = env
        .get("TOKEN_MONITOR_OPENCODE_GO_LIMITS")
        .and_then(|raw| {
            let parts: Vec<f64> = raw
                .split(',')
                .map(|part| jssemantics::to_number(&Value::String(String::from(part))))
                .collect();
            (parts.len() == 3 && parts.iter().all(|n| n.is_finite() && *n > 0.0))
                .then_some((parts[0], parts[1], parts[2]))
        })
        .unwrap_or((12.0, 30.0, 60.0));
    let earliest = rows
        .iter()
        .map(|row| row.created_ms)
        .fold(f64::INFINITY, f64::min);
    let session_start = now_ms - OPENCODE_SESSION_MS;
    let (year, month, day, weekday) = opencode_utc_parts(now_ms);
    let _ = (year, month, day);
    let midnight = {
        let zoned = jiff::Timestamp::from_millisecond(now_ms as i64)
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
            .to_zoned(jiff::tz::TimeZone::UTC);
        let date = zoned.date();
        opencode_utc_ms(
            date.year().into(),
            date.month() as u32,
            date.day() as u32,
            0,
            0,
            0,
            0,
        )
    };
    let week_start = midnight - weekday as f64 * 86_400_000.0;
    let (month_start, month_end) =
        opencode_month_bounds(now_ms, earliest.is_finite().then_some(earliest));
    let sum = |start: f64, end: f64| {
        rows.iter()
            .filter(|row| row.created_ms >= start && row.created_ms < end)
            .map(|row| row.cost)
            .sum::<f64>()
    };
    let session_oldest = rows
        .iter()
        .filter(|row| row.created_ms >= session_start && row.created_ms < now_ms)
        .map(|row| row.created_ms)
        .fold(now_ms, f64::min);
    let make = |kind: &str, used: f64, limit: f64, reset: f64, minutes: f64| {
        json!({
            "kind": kind,
            "used": number_json(opencode_round1(used)),
            "limit": number_json(limit),
            "usedPercent": if limit > 0.0 { number_json(opencode_round1((used / limit * 100.0).clamp(0.0, 100.0))) } else { Value::Null },
            "resetsAt": opencode_iso(reset),
            "windowMinutes": number_json(minutes)
        })
    };
    let windows = vec![
        make(
            "session",
            sum(session_start, now_ms),
            limits.0,
            session_oldest + OPENCODE_SESSION_MS,
            300.0,
        ),
        make(
            "weekly",
            sum(week_start, week_start + OPENCODE_WEEK_MS),
            limits.1,
            week_start + OPENCODE_WEEK_MS,
            10080.0,
        ),
        make(
            "monthly",
            sum(month_start, month_end),
            limits.2,
            month_end,
            ((month_end - month_start) / 60_000.0).round(),
        ),
    ];
    OpenCodeSourceProbe {
        status: String::from("ok"),
        windows,
        workspace_id: String::new(),
        balance_usd: None,
        entitled: None,
        identity: format!("opencode-go:{}", paths[0]),
    }
}

#[derive(Clone)]
struct OpenCodeSourceProbe {
    status: String,
    windows: Vec<Value>,
    workspace_id: String,
    balance_usd: Option<f64>,
    entitled: Option<bool>,
    identity: String,
}

impl OpenCodeSourceProbe {
    fn empty(status: &str) -> Self {
        Self {
            status: String::from(status),
            windows: Vec::new(),
            workspace_id: String::new(),
            balance_usd: None,
            entitled: None,
            identity: String::new(),
        }
    }
}

fn opencode_parse_go_usage(body: &Value) -> Vec<Value> {
    let Some(usage) = body.get("usage").filter(|value| value.is_object()) else {
        return Vec::new();
    };
    let mut windows = Vec::new();
    for (key, kind, minutes) in [
        ("rolling", "session", 300.0),
        ("weekly", "weekly", 10080.0),
        ("monthly", "monthly", 43200.0),
    ] {
        let Some(entry) = usage.get(key) else {
            continue;
        };
        let mut percent = entry
            .get("percent")
            .map(jssemantics::to_number)
            .filter(|number| number.is_finite());
        if percent.is_none() && entry.get("status").and_then(Value::as_str) == Some("rate-limited")
        {
            percent = Some(100.0);
        }
        let Some(percent) = percent else { continue };
        let resets = entry
            .get("resetsAt")
            .and_then(Value::as_str)
            .and_then(jssemantics::parse_lenient_date_ms)
            .map(|ms| opencode_iso(ms as f64));
        windows.push(opencode_window(
            kind,
            percent.clamp(0.0, 100.0),
            resets,
            minutes,
        ));
    }
    let kinds: HashSet<&str> = windows
        .iter()
        .filter_map(|w| w.get("kind").and_then(Value::as_str))
        .collect();
    if !kinds.contains("session") || !kinds.contains("weekly") {
        Vec::new()
    } else {
        windows
    }
}

async fn opencode_fetch_go_api(
    http: &ProbeHttp,
    endpoints: &OpenCodeEndpoints,
    api_key: &str,
    context: &ProbeContext,
) -> Result<OpenCodeSourceProbe, HttpFailure> {
    if api_key.is_empty() {
        return Ok(OpenCodeSourceProbe::empty("notConfigured"));
    }
    let headers = [
        ("authorization", format!("Bearer {api_key}")),
        ("accept", String::from("application/json")),
    ];
    let usage_url = endpoints.usage();
    let send = http.send_get(&usage_url, &headers, context);
    let response = match send.await {
        Ok(response) => response,
        Err(_) => {
            return Ok(OpenCodeSourceProbe {
                status: String::from("unavailable"),
                identity: opencode_go_identity(api_key),
                ..OpenCodeSourceProbe::empty("unavailable")
            });
        }
    };
    let status = response.status().as_u16();
    let Ok(text) = ProbeHttp::read_text(response, context).await else {
        return Ok(OpenCodeSourceProbe {
            status: String::from("unavailable"),
            identity: opencode_go_identity(api_key),
            ..OpenCodeSourceProbe::empty("unavailable")
        });
    };
    let body = serde_json::from_str::<Value>(&text).ok();
    let probe = match status {
        200 => {
            let windows = body
                .as_ref()
                .map(opencode_parse_go_usage)
                .unwrap_or_default();
            if windows.is_empty() {
                OpenCodeSourceProbe::empty("unavailable")
            } else {
                OpenCodeSourceProbe {
                    status: "ok".into(),
                    windows,
                    ..OpenCodeSourceProbe::empty("ok")
                }
            }
        }
        401 => OpenCodeSourceProbe::empty("unauthorized"),
        429 => OpenCodeSourceProbe::empty("sourceRateLimited"),
        403 if body
            .as_ref()
            .and_then(|b| b.get("error"))
            .and_then(|e| e.get("type"))
            .and_then(Value::as_str)
            == Some("EntitlementError") =>
        {
            OpenCodeSourceProbe {
                status: "notConfigured".into(),
                entitled: Some(false),
                ..OpenCodeSourceProbe::empty("notConfigured")
            }
        }
        _ => OpenCodeSourceProbe::empty("unavailable"),
    };
    Ok(OpenCodeSourceProbe {
        identity: opencode_go_identity(api_key),
        ..probe
    })
}

fn opencode_sanitize_cookie(raw: &str, bare_name: &str) -> String {
    let mut text = raw.trim().to_string();
    if text.is_empty() {
        return String::new();
    }
    if text.len() >= 7 && text[..7].eq_ignore_ascii_case("cookie:") {
        text = text[7..].trim().to_string();
    }
    let cleaned = text
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    if !cleaned.is_empty() && !cleaned.contains('=') {
        format!("{bare_name}={cleaned}")
    } else {
        cleaned
    }
}

fn opencode_has_cookie(cookie: &str, names: &[&str]) -> bool {
    cookie.split(';').any(|pair| {
        let Some((name, value)) = pair.split_once('=') else {
            return false;
        };
        names.contains(&name.trim()) && !value.trim().is_empty()
    })
}

fn opencode_normalize_workspace(raw: &str, origin: &str) -> String {
    let text = raw.trim();
    if !text.is_empty()
        && (text.starts_with("wrk_") || text.starts_with("org_"))
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
    {
        return String::from(text);
    }
    if let Ok(url) = reqwest::Url::parse(text)
        && url.origin().ascii_serialization() == origin
    {
        let path = url.path();
        for prefix in ["/workspace/", "/console/"] {
            if let Some(rest) = path.strip_prefix(prefix) {
                let id = rest.split('/').next().unwrap_or("");
                if (id.starts_with("wrk_") || id.starts_with("org_"))
                    && id
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
                {
                    return String::from(id);
                }
            }
        }
    }
    String::new()
}

#[derive(Default)]
struct OpenCodeWebCache {
    workspace: Option<String>,
    console_resolution: Option<(String, String)>,
    legacy_resolution: Option<(String, String)>,
}

type OpenCodeWebContext = Arc<tokio::sync::Mutex<OpenCodeWebCache>>;

fn opencode_server_url(base: &str, id: &str, args: Option<&Value>, method: &str) -> String {
    if method != "GET" {
        return String::from(base);
    }
    let mut url = reqwest::Url::parse(base).expect("opencode server endpoint");
    url.query_pairs_mut().append_pair("id", id);
    if let Some(args) = args.filter(|args| args.as_array().is_some_and(|a| !a.is_empty())) {
        url.query_pairs_mut()
            .append_pair("args", &serde_json::to_string(args).unwrap_or_default());
    }
    url.to_string()
}

#[allow(clippy::too_many_arguments)]
async fn opencode_fetch_server_text(
    http: &ProbeHttp,
    endpoints: &OpenCodeEndpoints,
    server_id: &str,
    args: Option<&Value>,
    method: &str,
    referer: &str,
    cookie: &str,
    context: &ProbeContext,
) -> Result<(u16, String), HttpFailure> {
    let base = endpoints.server();
    let url = opencode_server_url(&base, server_id, args, method);
    let mut headers = vec![
        ("cookie", cookie.to_string()),
        ("x-server-id", server_id.to_string()),
        (
            "x-server-instance",
            format!("server-fn:{}", crate::random::uuid_v4()),
        ),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
        ("origin", endpoints.origin.clone()),
        ("referer", String::from(referer)),
        (
            "accept",
            String::from("text/javascript, application/json;q=0.9, */*;q=0.8"),
        ),
    ];
    let body = if method != "GET" && args.is_some() {
        headers.push(("content-type", String::from("application/json")));
        serde_json::to_string(args.unwrap_or(&Value::Null)).unwrap_or_default()
    } else {
        String::new()
    };
    let response = if method == "GET" {
        http.send_get(&url, &headers, context).await?
    } else {
        http.send_post_json(&url, &headers, body, context).await?
    };
    let status = response.status().as_u16();
    let text = ProbeHttp::read_text(response, context).await?;
    Ok((status, text))
}

fn opencode_parse_workspace_ids(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for (index, _) in text.match_indices("wrk_") {
        let bytes = text.as_bytes();
        if index == 0 || bytes[index - 1] != b'"' {
            continue;
        }
        let mut cursor = index - 1;
        while cursor > 0 && bytes[cursor - 1].is_ascii_whitespace() {
            cursor -= 1;
        }
        if cursor == 0 || !matches!(bytes[cursor - 1], b':' | b'=') {
            continue;
        }
        cursor -= 1;
        while cursor > 0 && bytes[cursor - 1].is_ascii_whitespace() {
            cursor -= 1;
        }
        if cursor < 2 || &text[cursor - 2..cursor] != "id" {
            continue;
        }
        let tail = &text[index..];
        let end = tail.find('"').unwrap_or(tail.len());
        let id = String::from(&tail[..end]);
        if id.len() > 4 && !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.is_empty()
        && let Ok(root) = serde_json::from_str::<Value>(text)
    {
        fn walk(value: &Value, ids: &mut Vec<String>) {
            match value {
                Value::String(text) if text.starts_with("wrk_") && !ids.contains(text) => {
                    ids.push(text.clone())
                }
                Value::Array(items) => items.iter().for_each(|item| walk(item, ids)),
                Value::Object(map) => map.values().for_each(|item| walk(item, ids)),
                _ => {}
            }
        }
        walk(&root, &mut ids);
    }
    ids
}

fn opencode_looks_signed_out(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("login")
        || lower.contains("sign in")
        || lower.contains("auth/authorize")
        || lower.contains("not associated with an account")
        || lower.contains("actor of type \"public\"")
}

async fn opencode_resolve_legacy_workspace(
    http: &ProbeHttp,
    endpoints: &OpenCodeEndpoints,
    cookie: &str,
    context: &ProbeContext,
) -> Result<(String, String), HttpFailure> {
    let (status, text) = opencode_fetch_server_text(
        http,
        endpoints,
        OPENCODE_WORKSPACES_SERVER_ID,
        None,
        "GET",
        &endpoints.origin,
        cookie,
        context,
    )
    .await?;
    if status == 401 || status == 403 || opencode_looks_signed_out(&text) {
        return Ok((String::from("unauthorized"), String::new()));
    }
    let mut ids = opencode_parse_workspace_ids(&text);
    if ids.is_empty() {
        let (_status, text) = opencode_fetch_server_text(
            http,
            endpoints,
            OPENCODE_WORKSPACES_SERVER_ID,
            Some(&json!([])),
            "POST",
            &endpoints.origin,
            cookie,
            context,
        )
        .await?;
        if opencode_looks_signed_out(&text) {
            return Ok((String::from("unauthorized"), String::new()));
        }
        ids = opencode_parse_workspace_ids(&text);
    }
    if ids.is_empty() {
        Ok((String::from("unavailable"), String::new()))
    } else {
        Ok((String::from("ok"), ids[0].clone()))
    }
}

async fn opencode_console_request(
    http: &ProbeHttp,
    endpoints: &OpenCodeEndpoints,
    path: &str,
    cookie: &str,
    workspace: &str,
    context: &ProbeContext,
) -> Result<(u16, Value), HttpFailure> {
    let mut headers = vec![
        ("cookie", cookie.to_string()),
        ("accept", String::from("application/json")),
        ("user-agent", String::from(BROWSER_USER_AGENT)),
    ];
    if !workspace.is_empty() {
        headers.push(("x-org-id", String::from(workspace)));
    }
    let response = http
        .send_get(&endpoints.console(path), &headers, context)
        .await?;
    let status = response.status().as_u16();
    let text = ProbeHttp::read_text(response, context).await?;
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

fn opencode_integer(value: Option<&Value>, signed: bool) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64().filter(|n| {
            n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && (signed || *n >= 0.0)
        }),
        Value::String(text) => {
            let digits = text.strip_prefix('-').unwrap_or(text);
            if digits.is_empty()
                || !digits.bytes().all(|byte| byte.is_ascii_digit())
                || (!signed && text.starts_with('-'))
            {
                None
            } else {
                text.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

fn opencode_timestamp(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .and_then(jssemantics::parse_lenient_date_ms)
        .map(|ms| opencode_iso(ms as f64))
}

async fn opencode_resolve_console_workspace(
    http: &ProbeHttp,
    endpoints: &OpenCodeEndpoints,
    cookie: &str,
    cache: OpenCodeWebContext,
    env: &HashMap<String, String>,
    context: &ProbeContext,
) -> Result<(String, String), HttpFailure> {
    let override_id = env
        .get("TOKEN_MONITOR_OPENCODE_WORKSPACE_ID")
        .map(|v| opencode_normalize_workspace(v, &endpoints.origin))
        .unwrap_or_default();
    if !override_id.is_empty() {
        return Ok((String::from("ok"), override_id));
    }
    let mut guard = cache.lock().await;
    if let Some(workspace) = &guard.workspace {
        return Ok((String::from("ok"), workspace.clone()));
    }
    if let Some((status, workspace)) = &guard.console_resolution {
        return Ok((status.clone(), workspace.clone()));
    }
    let (status, body) =
        opencode_console_request(http, endpoints, "orgs", cookie, "", context).await?;
    let result = if status == 401 {
        (String::from("unauthorized"), String::new())
    } else if status == 429 {
        (String::from("sourceRateLimited"), String::new())
    } else if status != 200 {
        (String::from("unavailable"), String::new())
    } else {
        let id = body
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row.get("id").and_then(Value::as_str))
            .map(|id| opencode_normalize_workspace(id, &endpoints.origin))
            .find(|id| !id.is_empty())
            .unwrap_or_default();
        if id.is_empty() {
            (String::from("unavailable"), String::new())
        } else {
            (String::from("ok"), id)
        }
    };
    if result.0 == "ok" && !result.1.is_empty() {
        guard.workspace = Some(result.1.clone());
    }
    guard.console_resolution = Some((result.0.clone(), result.1.clone()));
    drop(guard);
    Ok(result)
}

fn opencode_parse_console_go(body: &Value) -> Result<OpenCodeSourceProbe, ()> {
    if body.is_null() || body.get("access") == Some(&Value::Null) {
        return Ok(OpenCodeSourceProbe {
            status: "notConfigured".into(),
            entitled: Some(false),
            ..OpenCodeSourceProbe::empty("notConfigured")
        });
    }
    let access = body.get("access").ok_or(())?;
    let meters = access.get("meters").filter(|v| v.is_object()).ok_or(())?;
    if meters.get("fiveHour").is_none() {
        return Err(());
    }
    let mut windows = Vec::new();
    for (key, kind, minutes) in [
        ("fiveHour", "session", 300.0),
        ("week", "weekly", 10080.0),
        ("month", "monthly", 43200.0),
    ] {
        let Some(meter) = meters.get(key) else {
            if key == "fiveHour" {
                return Err(());
            };
            continue;
        };
        let used = opencode_integer(meter.get("usedMicroCents"), false).ok_or(())?;
        let limit = opencode_integer(meter.get("limitMicroCents"), false).ok_or(())?;
        if limit <= 0.0 {
            return Err(());
        }
        let reset = opencode_timestamp(meter.get("resetsAt")).or_else(|| {
            if key == "month" {
                opencode_timestamp(access.get("endsAt"))
            } else {
                None
            }
        });
        windows.push(opencode_window(
            kind,
            opencode_round1(used / limit * 100.0),
            reset,
            minutes,
        ));
    }
    Ok(OpenCodeSourceProbe {
        status: "ok".into(),
        windows,
        ..OpenCodeSourceProbe::empty("ok")
    })
}

fn opencode_parse_console_billing(body: &Value) -> Result<OpenCodeSourceProbe, ()> {
    let billing = body
        .get("billingMode")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mode = body.get("mode").and_then(Value::as_str).unwrap_or("");
    if !["prepaid", "legacy", "seat", "credit"].contains(&billing)
        || !["pay-as-you-go", "invoiceable"].contains(&mode)
    {
        return Err(());
    }
    if billing != "prepaid" || mode != "pay-as-you-go" {
        return Ok(OpenCodeSourceProbe::empty("notConfigured"));
    }
    let balance = opencode_integer(body.get("balanceMicroCents"), true).ok_or(())? / 100_000_000.0;
    Ok(OpenCodeSourceProbe {
        status: "ok".into(),
        balance_usd: Some(balance),
        ..OpenCodeSourceProbe::empty("ok")
    })
}

async fn opencode_fetch_console(
    kind: &str,
    http: &ProbeHttp,
    endpoints: &OpenCodeEndpoints,
    cookie: &str,
    cache: OpenCodeWebContext,
    env: &HashMap<String, String>,
    context: &ProbeContext,
) -> OpenCodeSourceProbe {
    let cookie = opencode_sanitize_cookie(cookie, "__Host-console_session");
    if cookie.is_empty() {
        return OpenCodeSourceProbe::empty("notConfigured");
    }
    let Ok((status, workspace)) =
        opencode_resolve_console_workspace(http, endpoints, &cookie, cache, env, context).await
    else {
        return OpenCodeSourceProbe::empty("unavailable");
    };
    if status != "ok" {
        return OpenCodeSourceProbe::empty(&status);
    }
    let path = if kind == "go" {
        "go/status"
    } else {
        "billing/status"
    };
    match opencode_console_request(http, endpoints, path, &cookie, &workspace, context).await {
        Ok((200, body)) => {
            let parsed = if kind == "go" {
                opencode_parse_console_go(&body)
            } else {
                opencode_parse_console_billing(&body)
            };
            match parsed {
                Ok(mut probe) => {
                    probe.workspace_id = workspace;
                    probe
                }
                Err(_) => OpenCodeSourceProbe {
                    status: "unavailable".into(),
                    workspace_id: workspace,
                    ..OpenCodeSourceProbe::empty("unavailable")
                },
            }
        }
        Ok((401, _)) => OpenCodeSourceProbe {
            status: "unauthorized".into(),
            workspace_id: workspace,
            ..OpenCodeSourceProbe::empty("unauthorized")
        },
        Ok((429, _)) => OpenCodeSourceProbe {
            status: "sourceRateLimited".into(),
            workspace_id: workspace,
            ..OpenCodeSourceProbe::empty("sourceRateLimited")
        },
        _ => OpenCodeSourceProbe {
            status: "unavailable".into(),
            workspace_id: workspace,
            ..OpenCodeSourceProbe::empty("unavailable")
        },
    }
}

fn opencode_parse_window_object(
    object: &Value,
    kind: &str,
    minutes: f64,
    now_ms: f64,
) -> Option<Value> {
    if !object.is_object() {
        return None;
    }
    let keys = [
        "usagePercent",
        "usedPercent",
        "percentUsed",
        "percent",
        "usage_percent",
        "used_percent",
        "utilization",
        "utilizationPercent",
        "utilization_percent",
        "usage",
    ];
    let mut percent = keys
        .iter()
        .find_map(|key| opencode_number(object.get(*key)));
    if percent.is_none() {
        let used = opencode_number(object.get("used").or_else(|| object.get("consumed")));
        let limit = opencode_number(
            object
                .get("limit")
                .or_else(|| object.get("total"))
                .or_else(|| object.get("quota"))
                .or_else(|| object.get("max"))
                .or_else(|| object.get("cap")),
        );
        if let (Some(used), Some(limit)) = (used, limit)
            && limit > 0.0
        {
            percent = Some(used / limit * 100.0)
        }
    }
    let mut percent = percent?;
    if (0.0..=1.0).contains(&percent) {
        percent *= 100.0
    }
    percent = opencode_round1(percent.clamp(0.0, 100.0));
    let reset_keys = [
        "resetInSec",
        "resetInSeconds",
        "resetSeconds",
        "reset_sec",
        "reset_in_sec",
        "resetsInSec",
        "resetsInSeconds",
        "resetIn",
        "resetSec",
    ];
    let mut reset_sec = reset_keys
        .iter()
        .find_map(|key| opencode_number(object.get(*key)));
    if reset_sec.is_none() {
        for key in [
            "resetAt",
            "resetsAt",
            "reset_at",
            "resets_at",
            "nextReset",
            "next_reset",
            "renewAt",
            "renew_at",
        ] {
            if let Some(value) = object.get(key) {
                let ms = if let Some(n) = opencode_number(Some(value)) {
                    if n > 1e12 {
                        Some(n)
                    } else if n > 1e9 {
                        Some(n * 1000.0)
                    } else {
                        None
                    }
                } else {
                    value
                        .as_str()
                        .and_then(jssemantics::parse_lenient_date_ms)
                        .map(|ms| ms as f64)
                };
                if let Some(ms) = ms {
                    reset_sec = Some(((ms - now_ms) / 1000.0).round().max(0.0));
                    break;
                }
            }
        }
    }
    Some(opencode_window(
        kind,
        percent,
        Some(opencode_iso(
            now_ms + reset_sec.unwrap_or(0.0).max(0.0) * 1000.0,
        )),
        minutes,
    ))
}

fn opencode_find_keyword<'a>(value: &'a Value, keyword: &str, depth: usize) -> Option<&'a Value> {
    if depth > 4 {
        return None;
    }
    if let Some(object) = value.as_object() {
        for (key, child) in object {
            if key.to_ascii_lowercase().contains(keyword) && child.is_object() {
                return Some(child);
            }
        }
        for child in object.values() {
            if let Some(found) = opencode_find_keyword(child, keyword, depth + 1) {
                return Some(found);
            }
        }
    } else if let Some(items) = value.as_array() {
        for child in items {
            if let Some(found) = opencode_find_keyword(child, keyword, depth + 1) {
                return Some(found);
            }
        }
    }
    None
}

fn opencode_find_balance(value: &Value, depth: usize) -> Option<f64> {
    if depth > 4 {
        return None;
    }
    if let Some(object) = value.as_object() {
        for key in [
            "balanceUSD",
            "balanceUsd",
            "currentBalance",
            "zenBalance",
            "currentBalanceUSD",
        ] {
            if let Some(number) = opencode_number(object.get(key)) {
                return Some(number);
            }
        }
        for child in object.values() {
            if let Some(found) = opencode_find_balance(child, depth + 1) {
                return Some(found);
            }
        }
    } else if let Some(items) = value.as_array() {
        for child in items {
            if let Some(found) = opencode_find_balance(child, depth + 1) {
                return Some(found);
            }
        }
    }
    None
}

fn opencode_extract_legacy_go_window(
    text: &str,
    key: &str,
    kind: &str,
    minutes: f64,
    now_ms: f64,
) -> Option<Value> {
    let at = text.find(key)?;
    let tail = text.get(at..)?;
    fn number_after(text: &str, key: &str) -> Option<f64> {
        let at = text.find(key)? + key.len();
        let object_end = text.find('}').unwrap_or(text.len());
        if at > object_end {
            return None;
        }
        let bytes = text.as_bytes();
        let mut start = at;
        while start < object_end && !bytes[start].is_ascii_digit() {
            if bytes[start] == b'}' {
                return None;
            }
            start += 1;
        }
        if start >= object_end {
            return None;
        }
        let end = bytes[start..]
            .iter()
            .position(|byte| !(byte.is_ascii_digit() || *byte == b'.'))
            .map(|pos| start + pos)
            .unwrap_or(bytes.len());
        text.get(start..end)?.parse::<f64>().ok()
    }
    let percent = number_after(tail, "usagePercent")?;
    let reset = number_after(tail, "resetInSec").unwrap_or(0.0).max(0.0);
    Some(opencode_window(
        kind,
        opencode_round1(percent),
        Some(opencode_iso(now_ms + reset * 1000.0)),
        minutes,
    ))
}

fn opencode_parse_legacy_go_usage(text: &str, now_ms: f64) -> Vec<Value> {
    if let Ok(root) = serde_json::from_str::<Value>(text)
        && root.is_object()
    {
        let rolling = opencode_find_keyword(&root, "rolling", 0)
            .and_then(|value| opencode_parse_window_object(value, "session", 300.0, now_ms));
        let weekly = opencode_find_keyword(&root, "weekly", 0)
            .or_else(|| opencode_find_keyword(&root, "week", 0))
            .and_then(|value| opencode_parse_window_object(value, "weekly", 10080.0, now_ms));
        let monthly = opencode_find_keyword(&root, "monthly", 0)
            .or_else(|| opencode_find_keyword(&root, "month", 0))
            .and_then(|value| opencode_parse_window_object(value, "monthly", 43200.0, now_ms));
        if rolling.is_some() && weekly.is_some() {
            return [rolling, weekly, monthly].into_iter().flatten().collect();
        }
    }
    let rolling = opencode_extract_legacy_go_window(text, "rollingUsage", "session", 300.0, now_ms);
    let weekly = opencode_extract_legacy_go_window(text, "weeklyUsage", "weekly", 10080.0, now_ms);
    if rolling.is_none() || weekly.is_none() {
        return Vec::new();
    }
    let monthly =
        opencode_extract_legacy_go_window(text, "monthlyUsage", "monthly", 43200.0, now_ms);
    [rolling, weekly, monthly].into_iter().flatten().collect()
}

fn opencode_parse_subscription(text: &str, now_ms: f64) -> (Vec<Value>, Option<f64>) {
    if text.trim().eq_ignore_ascii_case("null") {
        return (Vec::new(), None);
    }
    let mut windows = Vec::new();
    let mut balance = None;
    if let Ok(root) = serde_json::from_str::<Value>(text)
        && !root.is_null()
    {
        if let Some(object) = opencode_find_keyword(&root, "rolling", 0)
            .and_then(|v| opencode_parse_window_object(v, "session", 300.0, now_ms))
        {
            windows.push(object)
        }
        let weekly = opencode_find_keyword(&root, "weekly", 0)
            .or_else(|| opencode_find_keyword(&root, "week", 0));
        if let Some(object) =
            weekly.and_then(|v| opencode_parse_window_object(v, "weekly", 10080.0, now_ms))
        {
            windows.push(object)
        }
        balance = opencode_find_balance(&root, 0);
    }
    // Regex fallback for the text/javascript server-function shape.
    if windows.is_empty() {
        fn number_after(text: &str, start: usize, key: &str) -> Option<f64> {
            let tail = text.get(start..)?;
            let at = tail.find(key)? + key.len();
            let bytes = tail.as_bytes();
            let mut index = at;
            while index < bytes.len() && !bytes[index].is_ascii_digit() {
                index += 1;
            }
            let end = bytes[index..]
                .iter()
                .position(|byte| !(byte.is_ascii_digit() || *byte == b'.'))
                .map(|pos| index + pos)
                .unwrap_or(bytes.len());
            tail.get(index..end)?.parse::<f64>().ok()
        }
        for (key, kind, minutes) in [
            ("rollingUsage", "session", 300.0),
            ("weeklyUsage", "weekly", 10080.0),
        ] {
            let Some(at) = text.find(key) else { continue };
            let Some(percent) = number_after(text, at, "usagePercent") else {
                continue;
            };
            let reset = number_after(text, at, "resetInSec").unwrap_or(0.0);
            windows.push(opencode_window(
                kind,
                percent,
                Some(opencode_iso(now_ms + reset * 1000.0)),
                minutes,
            ));
        }
    }
    if balance.is_none() {
        let found = ["balanceUSD", "currentBalance", "zenBalance", "balanceUsd"]
            .iter()
            .filter_map(|key| text.find(key).map(|at| (at, key)))
            .min_by_key(|(at, _)| *at);
        if let Some((at, key)) = found {
            let tail = &text[at + key.len()..];
            let bytes = tail.as_bytes();
            let mut start = 0usize;
            while start < bytes.len() && start <= 20 && !bytes[start].is_ascii_digit() {
                start += 1;
            }
            if start <= 20 && start < bytes.len() {
                let end = bytes[start..]
                    .iter()
                    .position(|byte| !(byte.is_ascii_digit() || *byte == b'.'))
                    .map(|pos| start + pos)
                    .unwrap_or(bytes.len());
                if let Ok(number) = tail[start..end].parse::<f64>() {
                    balance = Some(number);
                }
            }
        }
    }
    (windows, balance)
}

#[allow(clippy::too_many_arguments)]
async fn opencode_fetch_legacy(
    kind: &str,
    http: &ProbeHttp,
    endpoints: &OpenCodeEndpoints,
    cookie_raw: &str,
    cache: OpenCodeWebContext,
    env: &HashMap<String, String>,
    context: &ProbeContext,
    now_ms: f64,
) -> OpenCodeSourceProbe {
    let cookie = opencode_sanitize_cookie(cookie_raw, "auth");
    if cookie.is_empty() {
        return OpenCodeSourceProbe::empty("notConfigured");
    }
    let override_id = env
        .get("TOKEN_MONITOR_OPENCODE_WORKSPACE_ID")
        .map(|v| opencode_normalize_workspace(v, &endpoints.origin))
        .unwrap_or_default();
    let (status, workspace) = if !override_id.is_empty() {
        (String::from("ok"), override_id)
    } else {
        let mut guard = cache.lock().await;
        if let Some(workspace) = guard.workspace.clone() {
            (String::from("ok"), workspace)
        } else if let Some((status, workspace)) = guard.legacy_resolution.clone() {
            (status, workspace)
        } else {
            match opencode_resolve_legacy_workspace(http, endpoints, &cookie, context).await {
                Ok((status, workspace)) => {
                    if status == "ok" && !workspace.is_empty() {
                        guard.workspace = Some(workspace.clone());
                    }
                    guard.legacy_resolution = Some((status.clone(), workspace.clone()));
                    (status, workspace)
                }
                Err(_) => (String::from("unavailable"), String::new()),
            }
        }
    };
    if status != "ok" {
        return OpenCodeSourceProbe::empty(&status);
    }
    if kind == "go" {
        let headers = [
            ("cookie", cookie.clone()),
            ("user-agent", String::from(BROWSER_USER_AGENT)),
            (
                "accept",
                String::from("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"),
            ),
        ];
        let Ok(response) = http
            .send_get(&endpoints.go_page(&workspace), &headers, context)
            .await
        else {
            return OpenCodeSourceProbe {
                status: "unavailable".into(),
                workspace_id: workspace,
                ..OpenCodeSourceProbe::empty("unavailable")
            };
        };
        let status = response.status().as_u16();
        let Ok(text) = ProbeHttp::read_text(response, context).await else {
            return OpenCodeSourceProbe {
                status: "unavailable".into(),
                workspace_id: workspace,
                ..OpenCodeSourceProbe::empty("unavailable")
            };
        };
        let fail = |status: &str| OpenCodeSourceProbe {
            status: status.into(),
            workspace_id: workspace.clone(),
            ..OpenCodeSourceProbe::empty(status)
        };
        if status == 429 {
            return fail("sourceRateLimited");
        }
        if status == 401 || status == 403 || opencode_looks_signed_out(&text) {
            return fail("unauthorized");
        }
        if status != 200 {
            return fail("unavailable");
        }
        let windows = opencode_parse_legacy_go_usage(&text, now_ms);
        if windows.is_empty() {
            fail("unavailable")
        } else {
            OpenCodeSourceProbe {
                status: "ok".into(),
                windows,
                workspace_id: workspace,
                ..OpenCodeSourceProbe::empty("ok")
            }
        }
    } else {
        let referer = endpoints.billing_page(&workspace);
        let mut result = opencode_fetch_server_text(
            http,
            endpoints,
            OPENCODE_SUBSCRIPTION_SERVER_ID,
            Some(&json!([workspace])),
            "GET",
            &referer,
            &cookie,
            context,
        )
        .await;
        if let Ok((status, text)) = &result {
            let bad = if *status == 429 {
                Some("sourceRateLimited")
            } else if *status == 401 || *status == 403 || opencode_looks_signed_out(text) {
                Some("unauthorized")
            } else {
                None
            };
            if let Some(bad) = bad {
                return OpenCodeSourceProbe {
                    status: bad.into(),
                    workspace_id: workspace,
                    ..OpenCodeSourceProbe::empty(bad)
                };
            }
            let (windows, balance) = opencode_parse_subscription(text, now_ms);
            if windows.is_empty() && balance.is_none() && !text.trim().eq_ignore_ascii_case("null")
            {
                result = opencode_fetch_server_text(
                    http,
                    endpoints,
                    OPENCODE_SUBSCRIPTION_SERVER_ID,
                    Some(&json!([workspace])),
                    "POST",
                    &referer,
                    &cookie,
                    context,
                )
                .await;
            } else {
                return OpenCodeSourceProbe {
                    status: "ok".into(),
                    windows,
                    workspace_id: workspace,
                    balance_usd: balance,
                    ..OpenCodeSourceProbe::empty("ok")
                };
            }
        }
        match result {
            Ok((status, text)) => {
                if status == 429 {
                    return OpenCodeSourceProbe {
                        status: "sourceRateLimited".into(),
                        workspace_id: workspace,
                        ..OpenCodeSourceProbe::empty("sourceRateLimited")
                    };
                }
                if status == 401 || status == 403 || opencode_looks_signed_out(&text) {
                    return OpenCodeSourceProbe {
                        status: "unauthorized".into(),
                        workspace_id: workspace,
                        ..OpenCodeSourceProbe::empty("unauthorized")
                    };
                }
                let (windows, balance) = opencode_parse_subscription(&text, now_ms);
                if windows.is_empty() && balance.is_none() {
                    OpenCodeSourceProbe {
                        status: "unavailable".into(),
                        workspace_id: workspace,
                        ..OpenCodeSourceProbe::empty("unavailable")
                    }
                } else {
                    OpenCodeSourceProbe {
                        status: "ok".into(),
                        windows,
                        workspace_id: workspace,
                        balance_usd: balance,
                        ..OpenCodeSourceProbe::empty("ok")
                    }
                }
            }
            Err(_) => OpenCodeSourceProbe {
                status: "unavailable".into(),
                workspace_id: workspace,
                ..OpenCodeSourceProbe::empty("unavailable")
            },
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn opencode_fetch_web(
    kind: &str,
    http: &OpenCodeHttp,
    endpoints: &OpenCodeEndpoints,
    cookie: &str,
    cache: OpenCodeWebContext,
    env: &HashMap<String, String>,
    context: &ProbeContext,
    now_ms: f64,
) -> OpenCodeSourceProbe {
    let sanitized = opencode_sanitize_cookie(
        cookie,
        if opencode_has_cookie(
            &opencode_sanitize_cookie(cookie, "auth"),
            &["__Host-console_session"],
        ) {
            "__Host-console_session"
        } else {
            "auth"
        },
    );
    if opencode_has_cookie(&sanitized, &["__Host-console_session"]) {
        let probe = opencode_fetch_console(
            kind,
            &http.direct_manual,
            endpoints,
            &sanitized,
            cache.clone(),
            env,
            context,
        )
        .await;
        if !["unavailable", "unauthorized", "sourceRateLimited"].contains(&probe.status.as_str()) {
            return probe;
        }
        if !opencode_has_cookie(&sanitized, &["auth", "__Host-auth"]) {
            return probe;
        }
        let fallback = opencode_fetch_legacy(
            kind,
            &http.direct_follow,
            endpoints,
            &sanitized,
            cache,
            env,
            context,
            now_ms,
        )
        .await;
        if fallback.status == "ok"
            && (!fallback.windows.is_empty() || fallback.balance_usd.is_some())
        {
            return fallback;
        }
        return if probe.status == "unauthorized" && fallback.status != "ok" {
            fallback
        } else {
            probe
        };
    }
    opencode_fetch_legacy(
        kind,
        &http.direct_follow,
        endpoints,
        &sanitized,
        cache,
        env,
        context,
        now_ms,
    )
    .await
}

struct OpenCodeWebIdentity {
    account_key: String,
    aliases: Vec<String>,
    include_zen: bool,
}

fn opencode_web_identity(
    go: Option<&OpenCodeSourceProbe>,
    zen: Option<&OpenCodeSourceProbe>,
    cookie: &str,
) -> OpenCodeWebIdentity {
    let go_ws = go
        .filter(|p| p.status == "ok")
        .map(|p| p.workspace_id.clone())
        .unwrap_or_default();
    let zen_ws = zen
        .filter(|p| p.status == "ok")
        .map(|p| p.workspace_id.clone())
        .unwrap_or_default();
    let conflict = !go_ws.is_empty() && !zen_ws.is_empty() && go_ws != zen_ws;
    let include_zen = zen.is_some_and(|p| p.status == "ok") && !conflict;
    let success = go.is_some_and(|p| p.status == "ok") || include_zen;
    let workspace = if !go_ws.is_empty() {
        go_ws
    } else if include_zen {
        zen_ws
    } else {
        String::new()
    };
    if success && !workspace.is_empty() {
        let cookie_key = opencode_cookie_account_key(cookie);
        return OpenCodeWebIdentity {
            account_key: hash_key(&["opencode", &format!("workspace:{workspace}")]),
            aliases: [
                hash_key(&["opencode", &format!("go:{workspace}")]),
                hash_key(&["opencode", &format!("zen:{workspace}")]),
                cookie_key,
            ]
            .into_iter()
            .filter(|v| !v.is_empty())
            .collect(),
            include_zen,
        };
    }
    if !cookie.is_empty() && success {
        return OpenCodeWebIdentity {
            account_key: opencode_cookie_account_key(cookie),
            aliases: vec![],
            include_zen,
        };
    }
    OpenCodeWebIdentity {
        account_key: String::new(),
        aliases: vec![],
        include_zen,
    }
}

#[derive(Clone)]
struct OpenCodeCredential {
    name: String,
    api_key: String,
    cookie: String,
    ambient: bool,
}

#[allow(clippy::too_many_arguments)]
fn opencode_row(
    account_name: &str,
    account_key: String,
    web_account_key: String,
    aliases: Vec<String>,
    account_label: &str,
    plan_label: &str,
    source: &str,
    status: &str,
    updated_at: &str,
    windows: Vec<Value>,
    balance_usd: Option<f64>,
) -> Value {
    normalized_opencode_row(json!({
        "provider":"opencode",
        "accountName":account_name,
        "accountKey":account_key,
        "webAccountKey":web_account_key,
        "accountKeyAliases":aliases,
        "accountLabel":account_label,
        "planLabel":plan_label,
        "source":source,
        "sourceDetail":"managed",
        "status":status,
        "updatedAt":updated_at,
        "windows":windows,
        "balanceUsd":balance_usd
    }))
}

#[allow(clippy::too_many_arguments)]
async fn opencode_probe_profile(
    credential: &OpenCodeCredential,
    http: &OpenCodeHttp,
    endpoints: &OpenCodeEndpoints,
    env: &HashMap<String, String>,
    context: &ProbeContext,
    now_ms: f64,
    updated_at: &str,
) -> Value {
    let cache: OpenCodeWebContext = Arc::new(tokio::sync::Mutex::new(OpenCodeWebCache::default()));
    let probe = async {
        let go_api = async {
            if credential.api_key.is_empty() {
                None
            } else {
                opencode_fetch_go_api(
                    &http.proxied_follow,
                    endpoints,
                    &credential.api_key,
                    context,
                )
                .await
                .ok()
            }
        };
        let go_web = async {
            if credential.cookie.is_empty() {
                None
            } else {
                Some(
                    opencode_fetch_web(
                        "go",
                        http,
                        endpoints,
                        &credential.cookie,
                        cache.clone(),
                        env,
                        context,
                        now_ms,
                    )
                    .await,
                )
            }
        };
        let zen_cache = cache.clone();
        let zen = async {
            if credential.cookie.is_empty() {
                None
            } else {
                Some(
                    opencode_fetch_web(
                        "zen",
                        http,
                        endpoints,
                        &credential.cookie,
                        zen_cache,
                        env,
                        context,
                        now_ms,
                    )
                    .await,
                )
            }
        };
        tokio::join!(go_api, go_web, zen)
    };
    let (go_api, go_web, zen) = match tokio::time::timeout(
        std::time::Duration::from_millis(OPENCODE_PROFILE_TIMEOUT_MS),
        probe,
    )
    .await
    {
        Ok(value) => value,
        Err(_) => {
            let key_identity = if credential.api_key.is_empty() {
                String::new()
            } else {
                hash_key(&["opencode", &opencode_go_identity(&credential.api_key)])
            };
            let account_key = if !key_identity.is_empty() {
                key_identity
            } else {
                opencode_cookie_account_key(&credential.cookie)
            };
            return opencode_row(
                &credential.name,
                account_key,
                String::new(),
                vec![],
                &credential.name,
                "",
                if !credential.api_key.is_empty() && credential.cookie.is_empty() {
                    "api"
                } else {
                    "web"
                },
                "unavailable",
                updated_at,
                vec![],
                None,
            );
        }
    };
    let mut windows = Vec::new();
    let mut status = "notConfigured";
    let mut plan_label = String::new();
    let mut source = "web";
    let mut balance_usd = None;
    if let Some(api) = go_api
        .as_ref()
        .filter(|api| api.status == "ok" && !api.windows.is_empty())
    {
        windows.extend(opencode_tag_windows(&api.windows, "web", "go"));
        status = "ok";
        plan_label = String::from("Go");
        source = "api";
    } else if let Some(web) = go_web
        .as_ref()
        .filter(|web| web.status == "ok" && !web.windows.is_empty())
    {
        windows.extend(opencode_tag_windows(&web.windows, "web", "go"));
        status = "ok";
        plan_label = String::from("Go");
    }
    let identity = opencode_web_identity(go_web.as_ref(), zen.as_ref(), &credential.cookie);
    if let Some(zen_probe) = zen.as_ref().filter(|_| identity.include_zen) {
        let supplement = opencode_supplemental_zen_windows(&windows, zen_probe);
        windows.extend(opencode_tag_windows(&supplement, "web", "zen"));
        status = "ok";
        if plan_label.is_empty() {
            plan_label = String::from("Zen")
        }
        balance_usd = zen_probe.balance_usd;
        if let Some(balance) = opencode_balance_window(balance_usd) {
            windows.push(balance)
        }
    }
    if status != "ok" {
        let failure = go_api
            .as_ref()
            .filter(|p| {
                ["unauthorized", "sourceRateLimited", "unavailable"].contains(&p.status.as_str())
            })
            .map(|p| (p.status.clone(), "api"))
            .or_else(|| {
                go_web
                    .as_ref()
                    .filter(|p| {
                        ["unauthorized", "sourceRateLimited", "unavailable"]
                            .contains(&p.status.as_str())
                    })
                    .map(|p| (p.status.clone(), "web"))
            })
            .or_else(|| {
                zen.as_ref()
                    .filter(|p| {
                        ["unauthorized", "sourceRateLimited", "unavailable"]
                            .contains(&p.status.as_str())
                    })
                    .map(|p| (p.status.clone(), "web"))
            })
            .or_else(|| go_web.as_ref().map(|p| (p.status.clone(), "web")))
            .or_else(|| zen.as_ref().map(|p| (p.status.clone(), "web")))
            .or_else(|| go_api.as_ref().map(|p| (p.status.clone(), "api")))
            .unwrap_or((
                String::from("unauthorized"),
                if !credential.api_key.is_empty() && credential.cookie.is_empty() {
                    "api"
                } else {
                    "web"
                },
            ));
        status = Box::leak(failure.0.into_boxed_str());
        source = failure.1;
    }
    let key_identity = if credential.api_key.is_empty() {
        String::new()
    } else {
        hash_key(&["opencode", &opencode_go_identity(&credential.api_key)])
    };
    let mut account_key = if !identity.account_key.is_empty() {
        identity.account_key.clone()
    } else {
        key_identity.clone()
    };
    if account_key.is_empty() && !credential.cookie.is_empty() {
        account_key = opencode_cookie_account_key(&credential.cookie)
    }
    let mut aliases = identity.aliases.clone();
    if account_key != key_identity && !key_identity.is_empty() {
        aliases.push(key_identity)
    }
    opencode_row(
        &credential.name,
        account_key,
        identity.account_key,
        aliases,
        &credential.name,
        &plan_label,
        source,
        status,
        updated_at,
        windows,
        balance_usd,
    )
}

async fn fetch_opencode(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: OpenCodeHttp,
    endpoints: OpenCodeEndpoints,
) -> ProbeOutcome {
    let now_ms = wall_now_ms();
    let updated_at = opencode_iso(now_ms);
    let config = &request.config;
    let explicit_cookie = config
        .get("opencodeCookie")
        .filter(|v| jssemantics::truthy(v))
        .map(jssemantics::string_convert)
        .unwrap_or_default();
    let env_cookie = env
        .get("TOKEN_MONITOR_OPENCODE_COOKIE")
        .cloned()
        .unwrap_or_default();
    let ambient_key = opencode_read_go_api_key(&env);
    let ambient_enabled = config.get("opencodeAmbientEnabled") != Some(&Value::Bool(false));
    let local_enabled = config.get("opencodeLocalLimitsEnabled") == Some(&Value::Bool(true));
    let mut credentials = Vec::new();
    if !explicit_cookie.is_empty() {
        credentials.push(OpenCodeCredential {
            name: "default".into(),
            api_key: String::new(),
            cookie: explicit_cookie,
            ambient: false,
        })
    }
    if !env_cookie.is_empty() && !credentials.iter().any(|entry| entry.cookie == env_cookie) {
        credentials.push(OpenCodeCredential {
            name: "default (env)".into(),
            api_key: String::new(),
            cookie: env_cookie,
            ambient: false,
        });
    }
    if !ambient_key.is_empty() && ambient_enabled {
        credentials.push(OpenCodeCredential {
            name: "Auto-detected".into(),
            api_key: ambient_key,
            cookie: String::new(),
            ambient: true,
        });
    }
    let multi_account_mode = credentials.len() > 1;
    let scope = config.get("limitRefreshScope").unwrap_or(&Value::Null);
    let has_scope = scope.get("provider").and_then(Value::as_str) == Some("opencode");
    if has_scope && multi_account_mode {
        let account_name = scope
            .get("accountName")
            .and_then(Value::as_str)
            .unwrap_or("");
        let account_label = scope
            .get("accountLabel")
            .and_then(Value::as_str)
            .unwrap_or("");
        let name = if account_name.is_empty() {
            account_label
        } else {
            account_name
        };
        credentials.retain(|entry| !entry.ambient && !name.is_empty() && entry.name == name);
    }
    if multi_account_mode {
        let mut rows = Vec::new();
        if credentials.len() == 2 {
            let first = opencode_probe_profile(
                &credentials[0],
                &http,
                &endpoints,
                &env,
                &context,
                now_ms,
                &updated_at,
            );
            let second = opencode_probe_profile(
                &credentials[1],
                &http,
                &endpoints,
                &env,
                &context,
                now_ms,
                &updated_at,
            );
            let (first, second) = tokio::join!(first, second);
            rows.push(first);
            rows.push(second);
        } else {
            for credential in &credentials {
                rows.push(
                    opencode_probe_profile(
                        credential,
                        &http,
                        &endpoints,
                        &env,
                        &context,
                        now_ms,
                        &updated_at,
                    )
                    .await,
                );
            }
        }
        if rows.is_empty() {
            rows.push(opencode_row(
                "",
                String::new(),
                String::new(),
                vec![],
                "",
                "",
                "local",
                "notConfigured",
                &updated_at,
                vec![],
                None,
            ))
        }
        return ProbeOutcome::Rows(rows);
    }

    let primary = credentials.first().cloned().unwrap_or(OpenCodeCredential {
        name: String::new(),
        api_key: String::new(),
        cookie: String::new(),
        ambient: false,
    });
    let local = if local_enabled {
        opencode_collect_go_local(&env, now_ms)
    } else {
        OpenCodeSourceProbe::empty("notConfigured")
    };
    let cache: OpenCodeWebContext = Arc::new(tokio::sync::Mutex::new(OpenCodeWebCache::default()));
    let api_future =
        opencode_fetch_go_api(&http.proxied_follow, &endpoints, &primary.api_key, &context);
    let go_web_future = async {
        if primary.cookie.is_empty() {
            None
        } else {
            Some(
                opencode_fetch_web(
                    "go",
                    &http,
                    &endpoints,
                    &primary.cookie,
                    cache.clone(),
                    &env,
                    &context,
                    now_ms,
                )
                .await,
            )
        }
    };
    let zen_cache = cache.clone();
    let zen_future = async {
        if primary.cookie.is_empty() {
            None
        } else {
            Some(
                opencode_fetch_web(
                    "zen",
                    &http,
                    &endpoints,
                    &primary.cookie,
                    zen_cache,
                    &env,
                    &context,
                    now_ms,
                )
                .await,
            )
        }
    };
    let (go_api_result, go_web, zen) = tokio::join!(api_future, go_web_future, zen_future);
    let go_api = go_api_result.ok();
    let identity = opencode_web_identity(go_web.as_ref(), zen.as_ref(), &primary.cookie);
    let mut windows = Vec::new();
    let mut status = "notConfigured";
    let mut source = "local";
    let mut account_label = String::new();
    let mut account_key = String::new();
    let mut balance_usd = None;
    if let Some(api) = go_api
        .as_ref()
        .filter(|api| api.status == "ok" && !api.windows.is_empty())
    {
        windows.extend(opencode_tag_windows(&api.windows, "web", "go"));
        status = "ok";
        source = "api";
        account_label = String::from("Go");
        account_key = hash_key(&[
            "opencode",
            if api.identity.is_empty() {
                "go-api"
            } else {
                &api.identity
            },
        ]);
    } else if let Some(web) = go_web
        .as_ref()
        .filter(|web| web.status == "ok" && !web.windows.is_empty())
    {
        windows.extend(opencode_tag_windows(&web.windows, "web", "go"));
        status = "ok";
        source = "web";
        account_label = String::from("Go");
        account_key = hash_key(&["opencode", &format!("go:{}", web.workspace_id)]);
    } else if local.status == "ok"
        && go_api.as_ref().and_then(|p| p.entitled) != Some(false)
        && go_web.as_ref().and_then(|p| p.entitled) != Some(false)
    {
        windows.extend(opencode_tag_windows(&local.windows, "local", "go"));
        status = "ok";
        account_label = String::from("Go");
        account_key = hash_key(&[
            "opencode",
            if local.identity.is_empty() {
                "go"
            } else {
                &local.identity
            },
        ]);
    } else if local.status == "unavailable"
        && go_api.as_ref().and_then(|p| p.entitled) != Some(false)
        && go_web.as_ref().and_then(|p| p.entitled) != Some(false)
    {
        status = "unavailable";
    }
    if let Some(zen_probe) = zen.as_ref().filter(|_| identity.include_zen) {
        let supplement = opencode_supplemental_zen_windows(&windows, zen_probe);
        windows.extend(opencode_tag_windows(&supplement, "web", "zen"));
        status = "ok";
        if source != "api"
            && !windows
                .iter()
                .any(|window| window.get("source") == Some(&json!("local")))
        {
            source = "web"
        }
        balance_usd = zen_probe.balance_usd;
        if let Some(balance) = opencode_balance_window(balance_usd) {
            windows.push(balance)
        }
        if account_label.is_empty() {
            account_label = String::from("Zen")
        }
        if account_key.is_empty() {
            account_key = hash_key(&["opencode", &format!("zen:{}", zen_probe.workspace_id)])
        }
    } else if status != "ok" {
        let failure = go_api
            .as_ref()
            .filter(|p| {
                ["unauthorized", "sourceRateLimited", "unavailable"].contains(&p.status.as_str())
            })
            .map(|p| (p.status.as_str(), "api"))
            .or_else(|| {
                go_web
                    .as_ref()
                    .filter(|p| {
                        ["unauthorized", "sourceRateLimited", "unavailable"]
                            .contains(&p.status.as_str())
                    })
                    .map(|p| (p.status.as_str(), "web"))
            })
            .or_else(|| {
                zen.as_ref()
                    .filter(|p| {
                        ["unauthorized", "sourceRateLimited", "unavailable"]
                            .contains(&p.status.as_str())
                    })
                    .map(|p| (p.status.as_str(), "web"))
            });
        if let Some((failure_status, failure_source)) = failure {
            status = failure_status;
            source = failure_source;
        }
    }
    if account_key.is_empty() && go_api.as_ref().is_some_and(|api| !api.identity.is_empty()) {
        account_key = hash_key(&["opencode", &go_api.as_ref().unwrap().identity]);
    }
    if !identity.account_key.is_empty() {
        account_key = identity.account_key.clone();
    }
    let mut aliases = identity.aliases.clone();
    if let Some(api) = go_api.as_ref().filter(|api| !api.identity.is_empty()) {
        aliases.push(hash_key(&["opencode", &api.identity]));
    }
    ProbeOutcome::Rows(vec![opencode_row(
        &primary.name,
        account_key,
        identity.account_key,
        aliases,
        &account_label,
        "",
        source,
        status,
        &updated_at,
        windows,
        balance_usd,
    )])
}

/// Endpoint-injectable construction used by the local HTTP fixture tests.
/// Production uses the constant above; this is not a user-facing override.
pub fn grok_registry(env: HashMap<String, String>, grpc_url: String) -> LimitsFetcherRegistry {
    grok_registry_with_timeouts(
        env,
        grpc_url,
        GROK_WEB_FETCH_TIMEOUT_MS,
        GROK_RPC_TIMEOUT_MS,
    )
}

pub fn grok_registry_with_timeouts(
    env: HashMap<String, String>,
    grpc_url: String,
    web_timeout_ms: u64,
    rpc_timeout_ms: u64,
) -> LimitsFetcherRegistry {
    let env = Arc::new(env);
    let http = ProbeHttp::new(&env);
    let fetcher: LimitsFetcher = Arc::new(move |request, context| {
        let env = env.clone();
        let http = http.clone();
        let grpc_url = grpc_url.clone();
        Box::pin(async move {
            fetch_grok(
                request,
                context,
                env,
                http,
                grpc_url,
                web_timeout_ms,
                rpc_timeout_ms,
            )
            .await
        })
    });
    registry_from_fetchers(vec![("grok", fetcher)])
}

#[derive(Clone, Debug)]
struct GrokCredential {
    token: String,
    source: String,
    email: String,
    wsl: bool,
}

fn grok_home(env: &HashMap<String, String>) -> std::path::PathBuf {
    if let Some(home) = clean_secret(env.get("GROK_HOME").map(String::as_str)) {
        let path = std::path::PathBuf::from(home);
        return if path.is_absolute() {
            path
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."))
                .join(path)
        };
    }
    let home = if cfg!(windows) {
        env.get("USERPROFILE").or_else(|| env.get("HOME"))
    } else {
        env.get("HOME")
    };
    std::path::PathBuf::from(home.map(String::as_str).unwrap_or("")).join(".grok")
}

fn read_grok_auth_json(home: &std::path::Path) -> Option<GrokCredential> {
    let raw = std::fs::read_to_string(home.join("auth.json")).ok()?;
    let root: Value = serde_json::from_str(&raw).ok()?;
    let object = root.as_object()?;
    let entries: Vec<(&String, &serde_json::Map<String, Value>)> = object
        .iter()
        .filter_map(|(scope, value)| {
            let entry = value.as_object()?;
            entry
                .get("key")
                .and_then(Value::as_str)
                .filter(|key| !key.trim().is_empty())?;
            Some((scope, entry))
        })
        .collect();
    let (_scope, entry, source) = entries
        .iter()
        .find(|(scope, _)| scope.starts_with("https://auth.x.ai::"))
        .map(|(scope, entry)| (*scope, *entry, String::from("auth.json-oidc")))
        .or_else(|| {
            entries
                .iter()
                .find(|(scope, _)| {
                    scope.as_str() == "https://accounts.x.ai/sign-in" || scope.contains("/sign-in")
                })
                .map(|(scope, entry)| (*scope, *entry, String::from("auth.json-legacy")))
        })
        .or_else(|| {
            entries
                .first()
                .map(|(scope, entry)| (*scope, *entry, format!("auth.json:{scope}")))
        })?;
    Some(GrokCredential {
        token: String::from(entry.get("key")?.as_str()?.trim()),
        source,
        email: entry
            .get("email")
            .and_then(Value::as_str)
            .map(|email| String::from(email.trim()))
            .unwrap_or_default(),
        wsl: false,
    })
}

fn explicit_grok_credential(
    env: &HashMap<String, String>,
    explicit: Option<&str>,
) -> Option<GrokCredential> {
    if let Some(token) = clean_secret(explicit) {
        return Some(GrokCredential {
            token,
            source: String::from("settings"),
            email: String::new(),
            wsl: false,
        });
    }
    clean_secret(env.get("GROK_BEARER_TOKEN").map(String::as_str)).map(|token| GrokCredential {
        token,
        source: String::from("env"),
        email: String::new(),
        wsl: false,
    })
}

#[cfg(windows)]
async fn grok_windows_output(command: &str, args: &[&str]) -> Option<Vec<u8>> {
    let run = tokio::process::Command::new(command)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output();
    tokio::time::timeout(std::time::Duration::from_millis(5_000), run)
        .await
        .ok()?
        .ok()
        .filter(|output| output.status.success())
        .map(|output| output.stdout)
}

#[cfg(windows)]
async fn grok_running_wsl_distros() -> Vec<String> {
    if grok_windows_output(
        "reg",
        &[
            "query",
            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Lxss",
        ],
    )
    .await
    .is_none()
    {
        return Vec::new();
    }
    let Some(output) = grok_windows_output("wsl.exe", &["--list", "--quiet", "--running"]).await
    else {
        return Vec::new();
    };
    let text = if output.contains(&0) || output.starts_with(&[0xff, 0xfe]) {
        let units: Vec<u16> = output
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&output).to_string()
    };
    text.lines()
        .map(|line| line.replace('\0', "").trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

async fn resolve_grok_credential(
    env: &HashMap<String, String>,
    explicit: Option<&str>,
) -> Option<GrokCredential> {
    if let Some(credential) = explicit_grok_credential(env, explicit) {
        return Some(credential);
    }
    let home = grok_home(env);
    if env.contains_key("GROK_HOME") || !cfg!(windows) {
        return read_grok_auth_json(&home);
    }
    #[cfg(windows)]
    {
        let mut candidates = vec![(home.clone(), false)];
        for distro in grok_running_wsl_distros().await {
            let root = format!("\\\\wsl$\\{distro}\\home");
            if let Ok(users) = std::fs::read_dir(&root) {
                for user in users.flatten() {
                    candidates.push((
                        std::path::PathBuf::from(format!(
                            "{}\\{}\\.grok",
                            root,
                            user.file_name().to_string_lossy()
                        )),
                        true,
                    ));
                }
            }
            candidates.push((
                std::path::PathBuf::from(format!("\\\\wsl$\\{distro}\\root\\.grok")),
                true,
            ));
        }
        let mut ranked = Vec::new();
        for (candidate, wsl) in candidates {
            if let Ok(metadata) = std::fs::metadata(candidate.join("auth.json")) {
                ranked.push((candidate, wsl, metadata.modified().ok()));
            }
        }
        ranked.sort_by(|left, right| right.2.cmp(&left.2));
        for (candidate, wsl, _) in ranked {
            if let Some(mut credential) = read_grok_auth_json(&candidate) {
                credential.wsl = wsl;
                return Some(credential);
            }
        }
        return None;
    }
    #[cfg(not(windows))]
    read_grok_auth_json(&home)
}

fn grok_number_or_null(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if value.is_null() || value.as_str() == Some("") {
        return None;
    }
    if let Some(object) = value.as_object()
        && object.contains_key("val")
    {
        return grok_number_or_null(object.get("val"));
    }
    let number = jssemantics::to_number(value);
    number.is_finite().then_some(number)
}

fn grok_iso_reset(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let ms = jssemantics::parse_lenient_date_ms(text)?;
    (ms > 0).then(|| crate::runtime::iso_from_ms(ms))
}

fn grok_date_ms(value: Option<&Value>) -> Option<f64> {
    jssemantics::parse_lenient_date_ms(&grok_iso_reset(value)?).map(|ms| ms as f64)
}

fn grok_cycle_minutes(start: Option<&Value>, end: Option<&Value>) -> Option<f64> {
    let start = grok_date_ms(start)?;
    let end = grok_date_ms(end)?;
    (end > start).then(|| ((end - start) / 60_000.0).round())
}

fn grok_window_label(minutes: Option<f64>) -> &'static str {
    let Some(minutes) = minutes.filter(|minutes| minutes.is_finite() && *minutes > 0.0) else {
        return "Monthly";
    };
    let days = (minutes / 1440.0).round();
    if (4.0..=12.0).contains(&days) {
        "Weekly"
    } else if (20.0..=45.0).contains(&days) {
        "Monthly"
    } else {
        "Billing"
    }
}

fn grok_build_window(
    label: &str,
    used: Option<f64>,
    limit: Option<f64>,
    resets_at: Option<String>,
    minutes: Option<f64>,
) -> Option<Value> {
    let (used, limit) = (used?, limit?);
    if !used.is_finite() || !limit.is_finite() || limit <= 0.0 {
        return None;
    }
    Some(json!({
        "kind": "billing",
        "label": label,
        "usedPercent": (used / limit * 100.0).clamp(0.0, 100.0),
        "resetsAt": resets_at,
        "windowMinutes": minutes,
        "showMeter": true
    }))
}

fn parse_grok_billing(body: &Value) -> Result<Vec<Value>, ()> {
    let config = body
        .get("config")
        .filter(|value| value.is_object())
        .unwrap_or(body);
    if !config.is_object() {
        return Err(());
    }
    let credit_percent = grok_number_or_null(
        config
            .get("creditUsagePercent")
            .or_else(|| config.get("credit_usage_percent")),
    );
    let period = config
        .get("currentPeriod")
        .filter(|value| value.is_object())
        .or_else(|| {
            config
                .get("current_period")
                .filter(|value| value.is_object())
        });
    if let Some(percent) = credit_percent {
        let start = period.and_then(|period| {
            period
                .get("start")
                .or_else(|| period.get("billingPeriodStart"))
        });
        let end =
            period.and_then(|period| period.get("end").or_else(|| period.get("billingPeriodEnd")));
        let minutes = grok_cycle_minutes(start, end);
        let period_type = period
            .and_then(|period| {
                period
                    .get("type")
                    .or_else(|| period.get("period_type"))
                    .or_else(|| period.get("periodType"))
            })
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_uppercase();
        let label = if period_type.contains("WEEK") {
            "Weekly"
        } else if period_type.contains("MONTH") {
            "Monthly"
        } else {
            grok_window_label(minutes)
        };
        if let Some(window) = grok_build_window(
            label,
            Some(percent),
            Some(100.0),
            grok_iso_reset(end),
            minutes,
        ) {
            return Ok(vec![window]);
        }
    }
    let usage = config.get("usage").filter(|value| value.is_object());
    let used = grok_number_or_null(
        config
            .get("used")
            .or_else(|| config.get("totalUsed"))
            .or_else(|| usage.and_then(|usage| usage.get("totalUsed")))
            .or_else(|| usage.and_then(|usage| usage.get("includedUsed"))),
    );
    let monthly_limit = grok_number_or_null(config.get("monthlyLimit"));
    let cycle = config.get("billingCycle").filter(|value| value.is_object());
    let start = config
        .get("billingPeriodStart")
        .or_else(|| cycle.and_then(|cycle| cycle.get("billingPeriodStart")));
    let end = config
        .get("billingPeriodEnd")
        .or_else(|| cycle.and_then(|cycle| cycle.get("billingPeriodEnd")));
    let minutes = grok_cycle_minutes(start, end);
    grok_build_window(
        grok_window_label(minutes),
        used,
        monthly_limit,
        grok_iso_reset(end),
        minutes,
    )
    .map(|window| vec![window])
    .ok_or(())
}

fn grok_data_frames(data: &[u8]) -> Vec<&[u8]> {
    let mut frames = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        if offset + 5 > data.len() {
            return Vec::new();
        }
        let flags = data[offset];
        let length = u32::from_be_bytes(data[offset + 1..offset + 5].try_into().unwrap()) as usize;
        let end = offset + 5 + length;
        if end > data.len() {
            return Vec::new();
        }
        if flags & 0x80 == 0 {
            frames.push(&data[offset + 5..end]);
        }
        offset = end;
    }
    frames
}

fn grok_trailer_fields(data: &[u8]) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    let mut offset = 0usize;
    while offset + 5 <= data.len() {
        let flags = data[offset];
        let length = u32::from_be_bytes(data[offset + 1..offset + 5].try_into().unwrap()) as usize;
        let end = offset + 5 + length;
        if end > data.len() {
            break;
        }
        if flags & 0x80 != 0 {
            for line in String::from_utf8_lossy(&data[offset + 5..end]).split(['\r', '\n']) {
                if let Some((name, value)) = line.split_once(':')
                    && !name.trim().is_empty()
                {
                    fields.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
                }
            }
        }
        offset = end;
    }
    fields
}

fn grok_percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut index = 0usize;
    fn hex(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            out.push(high * 16 + low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| String::from(value))
}

fn grok_grpc_status_error(fields: &HashMap<String, String>) -> Option<&'static str> {
    let raw = fields.get("grpc-status")?;
    if raw.is_empty() || raw == "0" {
        return None;
    }
    let status = raw.parse::<u32>().unwrap_or(0);
    let message = grok_percent_decode(fields.get("grpc-message").map(String::as_str).unwrap_or(""));
    let lower = message.to_ascii_lowercase();
    let auth = status == 16
        || (status == 7
            && (lower.contains("bad-credentials")
                || lower.contains("unauthenticated")
                || (lower.contains("oauth2") && lower.contains("could not be validated"))
                || (lower.contains("access token")
                    && (lower.contains("invalid")
                        || lower.contains("expired")
                        || lower.contains("could not be validated")))));
    Some(if auth { "unauthorized" } else { "unavailable" })
}

fn grok_proto_varint(bytes: &[u8], start: usize) -> Option<(u64, usize)> {
    let mut value = 0u64;
    let mut shift = 0u32;
    let mut offset = start;
    while offset < bytes.len() && shift <= 63 {
        let byte = bytes[offset];
        value |= u64::from(byte & 0x7f) << shift;
        offset += 1;
        if byte & 0x80 == 0 {
            return Some((value, offset));
        }
        shift += 7;
    }
    None
}

#[derive(Default)]
struct GrokProtoScan {
    fixed32: Vec<(Vec<u64>, f32, usize)>,
    varint: Vec<(Vec<u64>, u64, usize)>,
    order: usize,
}

fn scan_grok_proto(bytes: &[u8], depth: usize, path: &mut Vec<u64>, out: &mut GrokProtoScan) {
    if bytes.is_empty() || depth > 8 {
        return;
    }
    let mut offset = 0usize;
    while offset < bytes.len() {
        let Some((key, after_key)) = grok_proto_varint(bytes, offset) else {
            return;
        };
        offset = after_key;
        let field = key / 8;
        if field == 0 {
            return;
        }
        path.push(field);
        match key % 8 {
            0 => {
                let Some((value, after)) = grok_proto_varint(bytes, offset) else {
                    path.pop();
                    return;
                };
                out.varint.push((path.clone(), value, out.order));
                out.order += 1;
                offset = after;
            }
            1 => {
                if offset + 8 > bytes.len() {
                    path.pop();
                    return;
                }
                offset += 8;
            }
            2 => {
                let Some((length, after)) = grok_proto_varint(bytes, offset) else {
                    path.pop();
                    return;
                };
                offset = after;
                let end = offset.saturating_add(length as usize);
                if end > bytes.len() {
                    path.pop();
                    return;
                }
                scan_grok_proto(&bytes[offset..end], depth + 1, path, out);
                offset = end;
            }
            5 => {
                if offset + 4 > bytes.len() {
                    path.pop();
                    return;
                }
                out.fixed32.push((
                    path.clone(),
                    f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()),
                    out.order,
                ));
                out.order += 1;
                offset += 4;
            }
            _ => {
                path.pop();
                return;
            }
        }
        path.pop();
    }
}

fn proto_path(path: &[u64]) -> String {
    path.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

fn parse_grok_grpc_web_billing(data: &[u8], now_ms: f64) -> Result<Vec<Value>, ()> {
    let mut scan = GrokProtoScan::default();
    let frames = grok_data_frames(data);
    let payloads: Vec<&[u8]> = if frames.is_empty()
        && data
            .first()
            .is_some_and(|first| first >> 3 > 0 && matches!(first & 7, 0 | 1 | 2 | 5))
    {
        vec![data]
    } else {
        frames
    };
    if payloads.is_empty() {
        return Err(());
    }
    for payload in payloads {
        scan_grok_proto(payload, 0, &mut Vec::new(), &mut scan);
    }
    let percent_field = scan
        .fixed32
        .iter()
        .filter(|(path, value, _)| {
            path.last() == Some(&1) && value.is_finite() && *value >= 0.0 && *value <= 100.0
        })
        .min_by(|left, right| left.0.len().cmp(&right.0.len()).then(left.2.cmp(&right.2)));
    let timestamps: Vec<(Vec<u64>, f64, usize)> = scan
        .varint
        .iter()
        .filter(|(_, value, _)| (1_700_000_000..=2_100_000_000).contains(value))
        .map(|(path, value, order)| (path.clone(), *value as f64 * 1000.0, *order))
        .collect();
    let future: Vec<_> = timestamps
        .iter()
        .filter(|(_, ms, _)| *ms > now_ms)
        .collect();
    let preferred_start = timestamps
        .iter()
        .filter(|(path, _, _)| proto_path(path) == "1.4.1")
        .max_by(|left, right| left.1.total_cmp(&right.1));
    let preferred_reset = future
        .iter()
        .filter(|(path, _, _)| proto_path(path) == "1.5.1")
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .or_else(|| {
            future
                .iter()
                .min_by(|left, right| left.1.total_cmp(&right.1))
        });
    let has_usage_period = scan.varint.iter().any(|(path, value, _)| {
        let key = proto_path(path);
        key.starts_with("1.6") || (key == "1.8.1" && (*value == 1 || *value == 2))
    });
    let percent = percent_field
        .map(|(_, value, _)| f64::from(*value))
        .or_else(|| {
            (scan.fixed32.is_empty() && preferred_reset.is_some() && has_usage_period)
                .then_some(0.0)
        });
    let Some(percent) = percent else {
        return Err(());
    };
    let reset_ms = preferred_reset.map(|(_, ms, _)| *ms);
    let minutes = match (preferred_start, reset_ms) {
        (Some((_, start, _)), Some(reset)) if reset > *start => {
            Some(((reset - start) / 60_000.0).round())
        }
        _ => None,
    };
    let until_reset = reset_ms.map(|ms| ((ms - now_ms) / 60_000.0).round());
    Ok(vec![
        grok_build_window(
            grok_window_label(minutes.or(until_reset)),
            Some(percent),
            Some(100.0),
            reset_ms.map(|ms| crate::runtime::iso_from_ms(ms as i64)),
            minutes,
        )
        .ok_or(())?,
    ])
}

fn grok_base64url_decode(text: &str) -> Option<Vec<u8>> {
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            _ => 63,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

fn grok_account_key(credential: &GrokCredential) -> String {
    let parts: Vec<&str> = credential.token.split('.').collect();
    if parts.len() == 3
        && let (Some(header_raw), Some(claims_raw)) = (
            grok_base64url_decode(parts[0]),
            grok_base64url_decode(parts[1]),
        )
        && let (Ok(header), Ok(claims)) = (
            serde_json::from_slice::<Value>(&header_raw),
            serde_json::from_slice::<Value>(&claims_raw),
        )
    {
        let alg = header.get("alg").and_then(Value::as_str).unwrap_or("");
        let iss = claims.get("iss").and_then(Value::as_str).unwrap_or("");
        let sub = claims.get("sub").and_then(Value::as_str).unwrap_or("");
        if header.is_object()
            && !header.is_array()
            && !alg.trim().is_empty()
            && alg == alg.trim()
            && alg != "none"
            && iss == "https://auth.x.ai"
            && !sub.trim().is_empty()
            && sub == sub.trim()
        {
            return hash_key(&["grok", "oidc", iss, sub]);
        }
    }
    hash_key(&["grok", &credential.token])
}

#[derive(Debug)]
enum GrokRpcOutcome {
    Result(Value),
    Status(&'static str),
    Cancelled,
}

fn grok_path_env(env: &HashMap<String, String>, explicit_command: bool) -> HashMap<String, String> {
    if explicit_command {
        return env.clone();
    }
    let windows = cfg!(windows);
    let delimiter = if windows { ";" } else { ":" };
    let keys: Vec<String> = env
        .keys()
        .filter(|key| {
            if windows {
                key.eq_ignore_ascii_case("path")
            } else {
                key.as_str() == "PATH"
            }
        })
        .cloned()
        .collect();
    let key = keys
        .first()
        .cloned()
        .unwrap_or_else(|| String::from("PATH"));
    let current = keys
        .first()
        .and_then(|key| env.get(key))
        .cloned()
        .unwrap_or_else(|| {
            if windows {
                std::env::var("PATH").unwrap_or_default()
            } else {
                String::from("/usr/bin:/bin")
            }
        });
    let home = if windows {
        env.get("USERPROFILE").or_else(|| env.get("HOME"))
    } else {
        env.get("HOME")
    };
    let mut hints = Vec::new();
    if let Some(home) = home.filter(|home| !home.is_empty()) {
        hints.push(format!("{home}/.grok/bin"));
        hints.push(format!("{home}/.local/bin"));
    }
    if !windows {
        hints.push(String::from("/opt/homebrew/bin"));
        hints.push(String::from("/usr/local/bin"));
    }
    let mut child = env.clone();
    for key in keys {
        child.remove(&key);
    }
    let mut parts = vec![current];
    for hint in hints {
        if !parts.contains(&hint) {
            parts.push(hint);
        }
    }
    child.insert(key, parts.join(delimiter));
    child
}

async fn grok_write_json_line(
    stdin: &mut tokio::process::ChildStdin,
    value: Value,
) -> Result<(), ()> {
    use tokio::io::AsyncWriteExt;
    let mut raw = serde_json::to_string(&value).map_err(|_| ())?;
    raw.push('\n');
    stdin.write_all(raw.as_bytes()).await.map_err(|_| ())?;
    stdin.flush().await.map_err(|_| ())
}

fn resolve_grok_rpc_command(command: &str, env: &HashMap<String, String>) -> String {
    if command.contains('/')
        || command.contains('\\')
        || std::path::Path::new(command).is_absolute()
    {
        return String::from(command);
    }
    let windows = cfg!(windows);
    let delimiter = if windows { ';' } else { ':' };
    let path = env
        .iter()
        .find(|(key, _)| {
            if windows {
                key.eq_ignore_ascii_case("path")
            } else {
                key.as_str() == "PATH"
            }
        })
        .map(|(_, value)| value.as_str())
        .unwrap_or("");
    for directory in path.split(delimiter) {
        let root = if directory.is_empty() {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
        } else {
            std::path::PathBuf::from(directory)
        };
        let names: Vec<String> = if windows && !command.to_ascii_lowercase().ends_with(".exe") {
            vec![String::from(command), format!("{command}.exe")]
        } else {
            vec![String::from(command)]
        };
        for name in names {
            let candidate = root.join(name);
            let Ok(metadata) = std::fs::metadata(&candidate) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            return candidate.to_string_lossy().to_string();
        }
    }
    String::from(command)
}

async fn run_grok_rpc_billing(
    command: &str,
    args: &[String],
    env: &HashMap<String, String>,
    context: &ProbeContext,
    timeout_ms: u64,
) -> GrokRpcOutcome {
    use tokio::io::{AsyncBufReadExt, BufReader};
    if context.cancel.is_cancelled() {
        return GrokRpcOutcome::Cancelled;
    }
    let resolved_command = resolve_grok_rpc_command(command, env);
    let mut builder = tokio::process::Command::new(resolved_command);
    builder
        .args(args)
        .env_clear()
        .envs(env.iter())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = match builder.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return GrokRpcOutcome::Status("notConfigured");
        }
        Err(_) => return GrokRpcOutcome::Status("unavailable"),
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return GrokRpcOutcome::Status("unavailable");
    };
    let initialize = json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"1","clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}
    });
    if grok_write_json_line(&mut stdin, initialize).await.is_err() {
        let _ = child.kill().await;
        return GrokRpcOutcome::Status("unavailable");
    }
    let mut lines = BufReader::new(stdout).lines();
    let timeout = tokio::time::sleep(std::time::Duration::from_millis(timeout_ms));
    tokio::pin!(timeout);
    let mut initialized = false;
    let outcome = loop {
        tokio::select! {
            () = context.cancel.cancelled() => break GrokRpcOutcome::Cancelled,
            _ = &mut timeout => break GrokRpcOutcome::Status("unavailable"),
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break GrokRpcOutcome::Status("unavailable") };
                let trimmed = line.trim();
                if trimmed.is_empty() { continue }
                let Ok(message) = serde_json::from_str::<Value>(trimmed) else { continue };
                let id = message.get("id").and_then(Value::as_i64);
                if id != Some(1) && id != Some(2) { continue }
                if let Some(error) = message.get("error").filter(|error| error.is_object()) {
                    let text = error.get("message").and_then(Value::as_str).unwrap_or("Grok RPC request failed").to_ascii_lowercase();
                    break GrokRpcOutcome::Status(if text.contains("authentication required") || text.contains("grok login") || text.contains("not authenticated") { "unauthorized" } else { "unavailable" });
                }
                if id == Some(1) && !initialized {
                    initialized = true;
                    let billing = json!({"jsonrpc":"2.0","id":2,"method":"x.ai/billing","params":{}});
                    if grok_write_json_line(&mut stdin, billing).await.is_err() {
                        break GrokRpcOutcome::Status("unavailable");
                    }
                    continue;
                }
                if id == Some(2) {
                    if let Some(result) = message.get("result").filter(|result| result.is_object()) {
                        break GrokRpcOutcome::Result(result.clone());
                    }
                    break GrokRpcOutcome::Status("unavailable");
                }
            }
        }
    };
    let _ = child.kill().await;
    let _ = child.wait().await;
    outcome
}

#[derive(Debug)]
enum GrokWebFailure {
    Status(&'static str),
    Transport { retryable: bool },
    Timeout,
    Cancelled,
}

fn grok_retryable_reqwest_error(error: &reqwest::Error) -> bool {
    let mut source: Option<&dyn std::error::Error> = Some(error);
    while let Some(error) = source {
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            return matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::ConnectionAborted
            );
        }
        source = error.source();
    }
    let message = error.to_string().to_ascii_lowercase();
    !message.contains("refused")
        && (message.contains("connection reset")
            || message.contains("timed out")
            || message.contains("socket disconnected"))
}

async fn grok_web_once(
    http: &ProbeHttp,
    grpc_url: &str,
    token: &str,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Vec<Value>, GrokWebFailure> {
    let work = async {
        let client = http
            .client
            .as_ref()
            .map_err(|_| GrokWebFailure::Transport { retryable: false })?
            .clone();
        let response = tokio::select! {
            () = context.cancel.cancelled() => return Err(GrokWebFailure::Cancelled),
            result = client
                .post(grpc_url)
                .header("authorization", format!("Bearer {token}"))
                .header("x-xai-token-auth", "xai-grok-cli")
                .header("accept", "*/*")
                .header("content-type", "application/grpc-web+proto")
                .header("user-agent", "Grok Build")
                .header("origin", "https://grok.com")
                .header("referer", "https://grok.com/?_s=usage")
                .header("x-grpc-web", "1")
                .header("x-user-agent", "connect-es/2.1.1")
                .body(vec![0u8; 5])
                .send() => result.map_err(|error| GrokWebFailure::Transport { retryable: grok_retryable_reqwest_error(&error) })?,
        };
        if response.status().as_u16() >= 400
            && let Some(raw) = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
            && let Some(delay_ms) = parse_retry_after_header(raw, wall_now_ms())
        {
            (context.report_retry_after)(delay_ms);
        }
        let status = response.status().as_u16();
        if status == 401 || status == 403 {
            return Err(GrokWebFailure::Status("unauthorized"));
        }
        if !(200..300).contains(&status) {
            return Err(GrokWebFailure::Status("unavailable"));
        }
        let headers: HashMap<String, String> = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_ascii_lowercase(), String::from(value)))
            })
            .collect();
        if let Some(status) = grok_grpc_status_error(&headers) {
            return Err(GrokWebFailure::Status(status));
        }
        let bytes = tokio::select! {
            () = context.cancel.cancelled() => return Err(GrokWebFailure::Cancelled),
            result = response.bytes() => result.map_err(|error| GrokWebFailure::Transport { retryable: grok_retryable_reqwest_error(&error) })?,
        };
        if let Some(status) = grok_grpc_status_error(&grok_trailer_fields(&bytes)) {
            return Err(GrokWebFailure::Status(status));
        }
        parse_grok_grpc_web_billing(&bytes, wall_now_ms())
            .map_err(|_| GrokWebFailure::Status("unavailable"))
    };
    tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), work)
        .await
        .map_err(|_| GrokWebFailure::Timeout)?
}

async fn grok_web_billing(
    http: &ProbeHttp,
    grpc_url: &str,
    token: &str,
    context: &ProbeContext,
    timeout_ms: u64,
) -> Result<Vec<Value>, GrokWebFailure> {
    match grok_web_once(http, grpc_url, token, context, timeout_ms).await {
        Err(GrokWebFailure::Transport { retryable: true }) => {
            grok_web_once(http, grpc_url, token, context, timeout_ms).await
        }
        result => result,
    }
}

fn normalized_grok_row(input: Value) -> Value {
    limitscore_rs::port::normalize_limit_provider(input)
        .expect("internally constructed grok row must normalize")
}

fn finish_grok_row(mut row: Value) -> Value {
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(object) = window.as_object_mut()
                && !object.contains_key("productId")
            {
                object.insert(String::from("productId"), json!("grok"));
            }
        }
    }
    row
}

fn grok_row(
    status: &str,
    updated_at: &str,
    source: &str,
    detail: &str,
    credential: Option<&GrokCredential>,
    windows: Vec<Value>,
) -> Value {
    let mut input = Map::new();
    input.insert(String::from("provider"), json!("grok"));
    if let Some(credential) = credential.filter(|_| status == "ok") {
        input.insert(
            String::from("accountKey"),
            json!(grok_account_key(credential)),
        );
        input.insert(String::from("accountLabel"), json!("SuperGrok"));
        if !credential.email.is_empty() {
            input.insert(String::from("accountEmail"), json!(credential.email));
        }
    }
    input.insert(String::from("source"), json!(source));
    if !detail.is_empty() {
        input.insert(String::from("sourceDetail"), json!(detail));
    }
    input.insert(String::from("status"), json!(status));
    input.insert(String::from("updatedAt"), json!(updated_at));
    input.insert(String::from("windows"), json!(windows));
    finish_grok_row(normalized_grok_row(Value::Object(input)))
}

async fn fetch_grok(
    request: DispatchRequest,
    context: ProbeContext,
    env: Arc<HashMap<String, String>>,
    http: ProbeHttp,
    grpc_url: String,
    web_timeout_ms: u64,
    rpc_timeout_ms: u64,
) -> ProbeOutcome {
    let updated_at = crate::runtime::iso_from_ms(wall_now_ms() as i64);
    let explicit = request
        .config
        .get("grokBearerToken")
        .and_then(Value::as_str);
    let credential = resolve_grok_credential(&env, explicit).await;
    if context.cancel.is_cancelled() {
        return ProbeOutcome::Rows(vec![grok_row(
            "unavailable",
            &updated_at,
            "web",
            "",
            None,
            Vec::new(),
        )]);
    }
    let try_rpc = credential.as_ref().is_some_and(|credential| {
        env.get("GROK_AUTH")
            .is_none_or(|value| value.trim().is_empty())
            && !credential.wsl
            && credential.source.starts_with("auth.json")
    });
    if try_rpc {
        let explicit_command = clean_secret(
            request
                .config
                .get("grokCommand")
                .and_then(Value::as_str)
                .or_else(|| env.get("GROK_CLI_PATH").map(String::as_str)),
        );
        let command = explicit_command
            .clone()
            .unwrap_or_else(|| String::from("grok"));
        let args = request
            .config
            .get("grokRpcArgs")
            .and_then(Value::as_array)
            .filter(|args| !args.is_empty())
            .map(|args| {
                args.iter()
                    .map(jssemantics::string_convert)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| vec![String::from("agent"), String::from("stdio")]);
        let child_env = grok_path_env(&env, explicit_command.is_some());
        match run_grok_rpc_billing(&command, &args, &child_env, &context, rpc_timeout_ms).await {
            GrokRpcOutcome::Result(body) => {
                if let Ok(windows) = parse_grok_billing(&body) {
                    return ProbeOutcome::Rows(vec![grok_row(
                        "ok",
                        &updated_at,
                        "rpc",
                        "cli",
                        credential.as_ref(),
                        windows,
                    )]);
                }
            }
            GrokRpcOutcome::Cancelled => {
                return ProbeOutcome::Rows(vec![grok_row(
                    "unavailable",
                    &updated_at,
                    "rpc",
                    "cli",
                    None,
                    Vec::new(),
                )]);
            }
            GrokRpcOutcome::Status(status) => {
                if credential.is_none() || status == "unauthorized" {
                    return ProbeOutcome::Rows(vec![grok_row(
                        status,
                        &updated_at,
                        "rpc",
                        "cli",
                        None,
                        Vec::new(),
                    )]);
                }
            }
        }
    }
    let Some(credential) = credential else {
        return ProbeOutcome::Rows(vec![grok_row(
            "notConfigured",
            &updated_at,
            "web",
            "",
            None,
            Vec::new(),
        )]);
    };
    match grok_web_billing(
        &http,
        &grpc_url,
        &credential.token,
        &context,
        web_timeout_ms,
    )
    .await
    {
        Ok(windows) if !context.cancel.is_cancelled() => ProbeOutcome::Rows(vec![grok_row(
            "ok",
            &updated_at,
            "web",
            "credits-config",
            Some(&credential),
            windows,
        )]),
        Ok(_) => ProbeOutcome::Rows(vec![grok_row(
            "unavailable",
            &updated_at,
            "web",
            "",
            None,
            Vec::new(),
        )]),
        Err(GrokWebFailure::Status(status)) => ProbeOutcome::Rows(vec![grok_row(
            status,
            &updated_at,
            "web",
            "credits-config",
            None,
            Vec::new(),
        )]),
        Err(
            GrokWebFailure::Transport { .. } | GrokWebFailure::Timeout | GrokWebFailure::Cancelled,
        ) => ProbeOutcome::Rows(vec![grok_row(
            "unavailable",
            &updated_at,
            "web",
            "credits-config",
            None,
            Vec::new(),
        )]),
    }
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

    #[test]
    fn opendesign_cookie_boundary_matches_js_contract() {
        assert_eq!(
            normalize_opendesign_cookie_header(&json!("Cookie: a=one; b=two==")),
            "a=one; b=two=="
        );
        assert_eq!(normalize_opendesign_cookie_header(&json!("a=")), "a=");
        assert_eq!(
            normalize_opendesign_cookie_header(&json!("Cookie:\u{feff}a=x\u{feff}")),
            "a=x"
        );
        for value in [
            json!("bare-token"),
            json!("a =x"),
            json!("a= x"),
            json!("a=x; invalid"),
            json!("a=x;"),
            json!("cookié=x"),
            json!(1),
        ] {
            assert_eq!(normalize_opendesign_cookie_header(&value), "");
        }
    }

    #[test]
    fn opendesign_plan_label_matches_shared_js_helper() {
        for (parts, expected) in [
            (&["pro", ""][..], "Pro"),
            (&["team-plan", "fallback"][..], "Team Plan"),
            (&["", "personal-x"][..], "Personal X"),
            (&["   ", "second"][..], ""),
            (&["claude-pro", "x"][..], "Pro"),
            (&["openai_team", "x"][..], "Team"),
            (&["a@b", "x"][..], ""),
            (&["one two three four", "x"][..], "One Two Three"),
        ] {
            assert_eq!(plan_label_from_parts(parts), expected);
        }
    }

    #[test]
    fn opendesign_usage_parser_accepts_measured_zero_and_ignores_unknown_durations() {
        let usage = json!({
            "workspaceId": "workspace-a",
            "eligible": true,
            "windows": [
                {"durationSeconds": 42, "usedCredits": "invalid", "limitCredits": "invalid"},
                {"durationSeconds": 18000, "usedCredits": 0, "limitCredits": 20}
            ]
        });
        let windows = parse_opendesign_usage(&usage, "workspace-a").unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["kind"], json!("session"));
        assert_eq!(windows[0]["used"], json!(0));
        assert_eq!(windows[0]["limit"], json!(20));
        assert_eq!(windows[0]["resetsAt"], json!(null));
    }

    #[test]
    fn zed_cookie_normalization_matches_js_whitelist_and_control_rules() {
        assert_eq!(
            normalize_zed_cookie_header(&json!(
                "Cookie: analytics=drop; zed.session=abc=def; c15t=xyz; __cf_bm=cf; other=no"
            )),
            "zed.session=abc=def; c15t=xyz; __cf_bm=cf"
        );
        assert_eq!(
            normalize_zed_cookie_header(&json!("\"Cookie:\u{feff}zed.session=abc\u{feff}\"")),
            "zed.session=abc"
        );
        assert_eq!(normalize_zed_cookie_header(&json!("c15t=xyz")), "");
        assert_eq!(
            normalize_zed_cookie_header(&json!("zed.session=abc\nInjected: yes")),
            ""
        );
        assert_eq!(normalize_zed_cookie_header(&json!(42)), "");
    }

    #[test]
    fn zed_plan_label_matches_js_unicode_boundaries_and_prefix_rules() {
        for (input, expected) in [
            ("token_based_zed_student", "Zed Student"),
            ("zed-pro", "Zed Pro"),
            ("TOKEN_BASED_ZED_PRO", "ZED PRO"),
            ("  zed__--pro  ", "Zed Pro"),
            ("élan", "éLan"),
            ("a élan", "A éLan"),
            ("token_based_", ""),
        ] {
            assert_eq!(
                zed_format_plan_label(Some(&Value::String(String::from(input)))),
                expected,
                "{input}"
            );
        }
    }

    #[test]
    fn notion_reset_iso_covers_ecmascript_date_edges_and_expanded_years() {
        for (input, expected) in [
            (0.0, "1970-01-01T00:00:00.000Z"),
            (1.9, "1970-01-01T00:00:00.001Z"),
            (-1.9, "1969-12-31T23:59:59.999Z"),
            (253_402_300_799_999.0, "9999-12-31T23:59:59.999Z"),
            (253_402_300_800_000.0, "+010000-01-01T00:00:00.000Z"),
            (8_640_000_000_000_000.0, "+275760-09-13T00:00:00.000Z"),
            (-8_640_000_000_000_000.0, "-271821-04-20T00:00:00.000Z"),
            (-62_167_219_200_000.0, "0000-01-01T00:00:00.000Z"),
            (-62_167_219_200_001.0, "-000001-12-31T23:59:59.999Z"),
        ] {
            assert_eq!(notion_reset_iso(input).unwrap(), expected, "{input}");
        }
        assert!(notion_reset_iso(8_640_000_000_000_001.0).is_err());
        assert!(notion_reset_iso(f64::INFINITY).is_err());
    }

    #[test]
    fn stepfun_token_matches_js_truthiness_extraction_and_validation() {
        let env = env(&[
            ("TOKEN_MONITOR_STEPFUN_TOKEN", " monitor-secret "),
            ("STEPFUN_TOKEN", "generic-secret"),
        ]);
        assert_eq!(stepfun_token(&env, &json!({})), "monitor-secret");
        assert_eq!(
            stepfun_token(&env, &json!({"stepfunToken":"  explicit-secret\u{feff}"})),
            "explicit-secret"
        );
        assert_eq!(
            stepfun_token(&env, &json!({"stepfunToken":null})),
            "monitor-secret"
        );
        assert_eq!(stepfun_token(&env, &json!({"stepfunToken":"  "})), "");
        assert_eq!(
            stepfun_token(
                &env,
                &json!({"stepfunToken":"other=1; Oasis-Token=access...refresh; x=2"})
            ),
            "access...refresh"
        );
        assert_eq!(
            stepfun_token(
                &env,
                &json!({"stepfunToken":"Oasis-Token : access...refresh"})
            ),
            "access...refresh"
        );
        assert_eq!(
            stepfun_token(&env, &json!({"stepfunToken":"ééééééééééééé"})),
            "ééééééééééééé"
        );
        assert_eq!(
            stepfun_token(&env, &json!({"stepfunToken":"bad;token"})),
            ""
        );
        assert_eq!(
            stepfun_token(&env, &json!({"stepfunToken":"bad\ntoken"})),
            ""
        );
    }

    #[test]
    fn stepfun_device_id_reads_last_valid_jwt_payload_only() {
        assert_eq!(
            stepfun_device_id("head.eyJkZXZpY2VfaWQiOiJmaXh0dXJlLWRldmljZSJ9.sig...refresh"),
            "fixture-device"
        );
        assert_eq!(
            stepfun_device_id("bad...head.eyJkZXZpY2VfaWQiOiJmaXh0dXJlLWRldmljZSJ9.sig"),
            "fixture-device"
        );
        assert_eq!(stepfun_device_id("not-a-jwt"), STEPFUN_DEFAULT_WEBID);
    }

    #[test]
    fn stepfun_refresh_combination_preserves_previous_refresh_half() {
        assert_eq!(
            combine_stepfun_token(
                Some(&json!(" new-access ")),
                Some(&json!(" new-refresh ")),
                "old-access...old-refresh"
            ),
            "new-access...new-refresh"
        );
        assert_eq!(
            combine_stepfun_token(Some(&json!("new-access")), None, "old-access...old-refresh"),
            "new-access...old-refresh"
        );
        assert_eq!(
            combine_stepfun_token(Some(&json!("new-access")), None, "old-access"),
            "new-access"
        );
        assert_eq!(
            combine_stepfun_token(
                Some(&json!("new-access;bad")),
                None,
                "old-access...old-refresh"
            ),
            ""
        );
    }

    #[test]
    fn stepfun_usage_parser_matches_strict_status_and_bucket_failure_rules() {
        assert_eq!(
            parse_stepfun_usage(&json!({"status":"1"})).unwrap_err(),
            StepfunFailure::Unavailable
        );
        assert_eq!(
            parse_stepfun_usage(&json!({"status":0,"message":"TOKEN_EXPIRED"})).unwrap_err(),
            StepfunFailure::Unauthorized
        );
        assert_eq!(
            parse_stepfun_usage(&json!({
                "status":1,
                "plan_credit_rate_limit":{"credit_buckets":[{"credit_total":100,"credit_residual":101}]}
            }))
            .unwrap_err(),
            StepfunFailure::Unavailable
        );
        let windows = parse_stepfun_usage(&json!({
            "status":1,
            "plan_family":"2",
            "plan_credit_rate_limit":{"topup_credit_left_rate":"0.5"}
        }))
        .unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["usedPercent"], json!(50));
        assert!(windows[0].get("resetsAt").is_none());
    }

    #[test]
    fn copilot_enterprise_host_normalization_matches_js_url_and_fallback_contract() {
        for (input, expected) in [
            ("", "github.com"),
            ("https://octocorp.ghe.com/login", "octocorp.ghe.com"),
            ("OCTOCORP.GHE.COM:8443/x", "octocorp.ghe.com:8443"),
            ("http://EXAMPLE.com:80/a", "example.com"),
            ("https://EXAMPLE.com:443/a", "example.com"),
            ("https://user:pass@Example.COM:444/path", "example.com:444"),
            ("//example.com/path", "example.com"),
            ("not a host", "not a host"),
            ("example.com:abc", "example.com:abc"),
        ] {
            assert_eq!(
                copilot_normalized_enterprise_host(input),
                expected,
                "{input}"
            );
        }
        assert_eq!(copilot_api_host("octocorp.ghe.com"), "api.octocorp.ghe.com");
        assert_eq!(copilot_api_host("api.ghe.local"), "api.ghe.local");
    }

    #[test]
    fn copilot_quota_parser_matches_placeholder_dynamic_and_count_fallback_rules() {
        let zero = copilot_parse_quota_snapshot(Some(&json!({
            "entitlement": 0,
            "remaining": 0,
            "percent_remaining": 100
        })))
        .unwrap();
        assert!(copilot_is_placeholder(&zero));
        let unlimited = copilot_parse_quota_snapshot(Some(&json!({
            "entitlement": 0,
            "remaining": 0,
            "unlimited": true
        })))
        .unwrap();
        assert!(!copilot_is_placeholder(&unlimited));
        assert_eq!(unlimited.percent_remaining, 100.0);

        let usage = copilot_parse_usage_response(&json!({
            "copilot_plan": "free",
            "quota_snapshots": {
                "zz-other": {"entitlement": 50, "remaining": 25},
                "chat_messages": {"entitlement": 0, "remaining": 0, "unlimited": true}
            }
        }));
        assert!(usage.premium.is_none());
        assert!(usage.chat.is_some_and(|quota| quota.unlimited));

        let usage = copilot_parse_usage_response(&json!({
            "copilot_plan": "free",
            "monthly_quotas": {"chat": 500, "completions": 300},
            "limited_user_quotas": {"chat": 125, "completions": 60}
        }));
        assert_eq!(usage.chat.unwrap().percent_remaining, 25.0);
        assert_eq!(usage.premium.unwrap().percent_remaining, 20.0);
    }

    #[test]
    fn cline_credential_resolution_matches_js_priority_truthiness_and_workos_spelling() {
        let values = env(&[
            ("CLINE_API_KEY", " cline-env "),
            ("CLINEPASS_API_KEY", "pass-env"),
        ]);
        assert_eq!(
            cline_api_key(&json!({"clineApiKey":" explicit "}), &values),
            "explicit"
        );
        assert_eq!(
            cline_api_key(&json!({"clineApiKey":"   "}), &values),
            "cline-env"
        );
        assert_eq!(
            cline_api_key(&json!({"clineApiKey":true}), &values),
            "cline-env"
        );
        assert_eq!(
            cline_default_pairs(&json!({"clineApiKey":"   "}), &values),
            vec![(String::from("clineApiKey"), json!("   "))]
        );
        assert_eq!(
            cline_default_pairs(&json!({"clineApiKey":true}), &values),
            vec![(String::from("clineApiKey"), json!(true))]
        );
        assert_eq!(
            cline_default_pairs(&json!({}), &values),
            vec![(String::from("clineApiKey"), json!("cline-env"))]
        );
        let pass_only = env(&[("clinepass_api_key", " pass-only ")]);
        assert_eq!(cline_api_key(&json!({}), &pass_only), "pass-only");
        assert_eq!(format_cline_access_token("jwt"), "workos:jwt");
        assert_eq!(format_cline_access_token("workos:jwt"), "workos:jwt");
        assert_eq!(format_cline_access_token("WoRkOs:jwt"), "WoRkOs:jwt");
    }

    #[test]
    fn cline_session_discovery_paths_and_metadata_identity_match_js_contract() {
        assert_eq!(
            cline_providers_path(
                &env(&[("CLINE_SESSION_DATA_DIR", "/store/data/session")]),
                std::path::Path::new("/home")
            ),
            std::path::PathBuf::from("/store/data/settings/providers.json")
        );
        assert_eq!(
            cline_providers_path(
                &env(&[("CLINE_DATA_DIR", "/store/data")]),
                std::path::Path::new("/home")
            ),
            std::path::PathBuf::from("/store/data/settings/providers.json")
        );
        let home = std::env::temp_dir().join(format!(
            "cline-session-unit-{}-{}",
            std::process::id(),
            wall_now_ms() as u64
        ));
        let settings = home.join(".cline/data/settings");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(
            settings.join("providers.json"),
            json!({
                "providers": {
                    "cline": {"settings":{"auth":{"accessToken":"  "}}},
                    "cline-pass": {"settings":{"auth":{
                        "accessToken":"stored-token",
                        "metadata":{"userInfo":{"clineUserId":" usr-meta ","email":" User@Example.com "}}
                    }}}
                }
            })
            .to_string(),
        )
        .unwrap();
        let (token, account_id, email) = read_cline_session(&HashMap::new(), &home).unwrap();
        assert_eq!(token, "stored-token");
        assert_eq!(account_id, "usr-meta");
        assert_eq!(email, "User@Example.com");
        std::fs::remove_dir_all(home).ok();
    }

    #[test]
    fn cline_window_parser_matches_js_normalization_failure_and_repeat_contract() {
        let windows = parse_cline_limits(&json!({
            "success":true,
            "data":{"limits":[
                {"type":"monthly","percentUsed":75.5,"resetsAt":1_700_000_000_000i64},
                {"type":" FIVE_HOUR ","percentUsed":"120","resets_at":1_700_000_000i64},
                {"type":"unknown","percentUsed":1},
                {"type":"weekly","percentUsed":20},
                {"type":"weekly","percentUsed":30},
                [],
                {"type":"monthly"}
            ]}
        }))
        .unwrap();
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0]["kind"], json!("session"));
        assert_eq!(windows[0]["windowMinutes"], json!(300));
        assert_eq!(windows[0]["usedPercent"], json!(100));
        assert_eq!(
            windows[0]["resetsAt"],
            json!(crate::runtime::iso_from_ms(1_700_000_000_000))
        );
        assert_eq!(windows[1]["kind"], json!("weekly"));
        assert_eq!(windows[1]["windowMinutes"], json!(10080));
        assert_eq!(windows[1]["usedPercent"], json!(30));
        assert_eq!(windows[1]["resetsAt"], json!(null));
        assert_eq!(windows[2]["kind"], json!("billing"));
        assert_eq!(windows[2]["usedPercent"], json!(75.5));
        assert_eq!(windows[2]["label"], json!("Monthly"));

        let skipped_absent = parse_cline_limits(&json!({
            "success":true,
            "data":{"limits":[{"type":"weekly"},{"type":"weekly","percentUsed":""}]}
        }))
        .unwrap();
        assert!(skipped_absent.is_empty());
        for payload in [
            json!({"success":false,"data":{"limits":[]}}),
            json!({"success":true,"data":{}}),
            json!({"success":true,"data":{"limits":[null]}}),
            json!({"success":true,"data":{"limits":[1]}}),
            json!({"success":true,"data":{"limits":[{"type":1,"percentUsed":1}]}}),
            json!({"success":true,"data":{"limits":[{"type":"weekly","percentUsed":"bad"}]}}),
            json!({"success":true,"data":{"limits":[{"type":"weekly","percentUsed":1,"resetsAt":"not a date"}]}}),
        ] {
            assert!(parse_cline_limits(&payload).is_none(), "{payload}");
        }
    }

    #[test]
    fn volcengine_signature_matches_js_pinned_vector_without_host_wire_header() {
        let credentials = VolcengineCredentials {
            signed: true,
            access_key_id: String::from("ak"),
            secret_access_key: String::from("sk"),
            api_key: String::new(),
            region: String::from("cn-beijing"),
            explicit: false,
            unusable: false,
        };
        let (body, headers) = volcengine_sign_request(
            VOLCENGINE_CODING_PLAN_URL,
            &credentials,
            1_783_296_000_000.0,
        );
        assert_eq!(body, "");
        assert!(
            headers
                .iter()
                .all(|(name, _)| !name.eq_ignore_ascii_case("host"))
        );
        let x_date = headers
            .iter()
            .find(|(name, _)| *name == "X-Date")
            .map(|(_, value)| value.as_str());
        let authorization = headers
            .iter()
            .find(|(name, _)| *name == "Authorization")
            .map(|(_, value)| value.as_str())
            .unwrap_or_default();
        assert_eq!(x_date, Some("20260706T000000Z"));
        assert!(authorization.starts_with(
            "HMAC-SHA256 Credential=ak/20260706/cn-beijing/ark/request, SignedHeaders=content-type;host;x-content-sha256;x-date, Signature="
        ));
        assert_eq!(
            authorization.split("Signature=").nth(1),
            Some("68ffeb3bf30b0dc6b2bf535890a9dea4390245346b12a8035b940b83043cf7c0")
        );
    }

    #[test]
    fn production_shape_registry_dispatches_only_ported_providers() {
        let registry = registry_from_env(HashMap::new());
        assert!(registry("openrouter").is_some());
        assert!(registry("opendesign").is_some());
        assert!(registry("zaiteam").is_some());
        assert!(registry("zed").is_some());
        assert!(registry("notion").is_some());
        assert!(registry("trae").is_some());
        assert!(registry("commandcode").is_some());
        assert!(registry("stepfun").is_some());
        assert!(registry("mistral").is_some());
        assert!(registry("qoder").is_some());
        assert!(registry("workbuddy").is_some());
        assert!(registry("kimi").is_some());
        assert!(registry("deepseek").is_some());
        assert!(registry("copilot").is_some());
        assert!(registry("ollama").is_some());
        assert!(registry("muse").is_some());
        assert!(registry("kiro").is_some());
        assert!(registry("factory").is_some());
        assert!(registry("hark").is_some());
        assert!(registry("manus").is_some());
        assert!(registry("cline").is_some());
        assert!(registry("cursor").is_some());
        assert!(registry("volcengine").is_some());
        assert!(registry("opencode").is_some());
        assert!(registry("grok").is_some());
        assert!(registry("claude").is_none());
    }
}
