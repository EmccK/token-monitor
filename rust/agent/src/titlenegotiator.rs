use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TitleSyncOptions {
    pub sync_session_titles: bool,
    pub session_title_sync_generation: Option<i64>,
}

impl TitleSyncOptions {
    pub fn disabled() -> Self {
        Self::default()
    }

    pub fn enabled(generation: i64) -> Self {
        Self {
            sync_session_titles: true,
            session_title_sync_generation: Some(generation),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleDestination {
    pub hub_url: String,
    pub device_id: String,
    pub authorization: Option<String>,
}

impl TitleDestination {
    pub fn new(
        hub_url: &str,
        device_id: &str,
        authorization: Option<&str>,
    ) -> Result<Self, String> {
        let url = reqwest::Url::parse(hub_url).map_err(|_| String::from("invalid_destination"))?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some_and(|query| !query.is_empty())
            || url.fragment().is_some_and(|fragment| !fragment.is_empty())
            || device_id.is_empty()
        {
            return Err(String::from("invalid_destination"));
        }
        let href = url
            .as_str()
            .strip_suffix('/')
            .unwrap_or(url.as_str())
            .to_string();
        Ok(Self {
            hub_url: href,
            device_id: device_id.to_string(),
            authorization: authorization
                .filter(|value| !value.is_empty())
                .map(str::to_string),
        })
    }

    fn headers_key(&self) -> Value {
        let mut headers = Map::new();
        if let Some(authorization) = &self.authorization {
            headers.insert(
                String::from("authorization"),
                Value::String(authorization.clone()),
            );
        }
        Value::Object(headers)
    }

    fn cache_key(&self) -> String {
        jssemantics::stringify(&serde_json::json!([
            self.hub_url,
            self.headers_key(),
            self.device_id
        ]))
    }
}

pub fn positive_safe_integer(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    if number.fract() == 0.0 && number > 0.0 && number <= MAX_SAFE_INTEGER as f64 {
        Some(number as i64)
    } else {
        None
    }
}

pub trait TitleNegotiationHooks {
    fn before_title_put(&mut self, _enabled: bool) -> Result<(), String> {
        Ok(())
    }

    fn after_title_put(&mut self, _enabled: bool, _status: u16, _body: &str) -> Result<(), String> {
        Ok(())
    }
}

struct NoHooks;
impl TitleNegotiationHooks for NoHooks {}

#[derive(Clone, Copy)]
struct CachedResult {
    enabled: bool,
    result: TitleSyncOptions,
    expires_at: i64,
}

#[derive(Default)]
struct NegotiatorControl {
    destination_key: Option<String>,
    consent: bool,
    version: u64,
}

type NowFn = Arc<dyn Fn() -> i64 + Send + Sync>;

fn system_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn redirect_error(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

pub struct TitleNegotiator {
    client: reqwest::Client,
    timeout: Duration,
    refresh_ms: i64,
    now: NowFn,
    cache: Mutex<HashMap<String, CachedResult>>,
    control: Mutex<NegotiatorControl>,
}

impl TitleNegotiator {
    pub fn new(timeout_ms: u64, refresh_ms: i64) -> Self {
        Self::with_clock(timeout_ms, refresh_ms, Arc::new(system_now_ms))
    }

    pub fn with_clock(timeout_ms: u64, refresh_ms: i64, now: NowFn) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("reqwest client");
        Self {
            client,
            timeout: Duration::from_millis(timeout_ms),
            refresh_ms,
            now,
            cache: Mutex::new(HashMap::new()),
            control: Mutex::new(NegotiatorControl::default()),
        }
    }

    pub fn invalidate(&self) {
        let mut control = self.control.lock().unwrap();
        self.cache.lock().unwrap().clear();
        control.destination_key = None;
        control.version += 1;
    }

    fn prepare(
        &self,
        destination: &TitleDestination,
        enabled: bool,
    ) -> (String, u64, Option<TitleSyncOptions>) {
        let key = destination.cache_key();
        let mut control = self.control.lock().unwrap();
        if control.destination_key.as_deref() != Some(key.as_str()) || control.consent != enabled {
            self.cache.lock().unwrap().clear();
            control.destination_key = Some(key.clone());
            control.consent = enabled;
            control.version += 1;
        }
        let version = control.version;
        let now = (self.now)();
        let cached = self.cache.lock().unwrap().get(&key).copied();
        if let Some(cached) = cached
            && cached.enabled == enabled
            && now < cached.expires_at
        {
            return (key, version, Some(cached.result));
        }
        self.cache.lock().unwrap().remove(&key);
        (key, version, None)
    }

    async fn fetch(
        &self,
        method: reqwest::Method,
        url: &str,
        destination: &TitleDestination,
        body: Option<String>,
    ) -> Result<(u16, String), String> {
        let mut request = self.client.request(method, url).timeout(self.timeout);
        if let Some(authorization) = &destination.authorization {
            request = request.header("authorization", authorization);
        }
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body);
        }
        let response = request.send().await.map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        if redirect_error(status) {
            return Err(String::from("unexpected redirect"));
        }
        let text = response.text().await.map_err(|error| error.to_string())?;
        Ok((status, text))
    }

    pub(crate) async fn put_title_policy(
        &self,
        destination: &TitleDestination,
        enabled: bool,
    ) -> Result<(u16, String), String> {
        let url = format!(
            "{}/api/sync/titles/{}",
            destination.hub_url,
            crate::upload::url_path_encode(&destination.device_id)
        );
        self.fetch(
            reqwest::Method::PUT,
            &url,
            destination,
            Some(format!("{{\"enabled\":{enabled}}}")),
        )
        .await
    }

    async fn negotiate_network(
        &self,
        destination: &TitleDestination,
        enabled: bool,
        hooks: &mut (dyn TitleNegotiationHooks + Send),
    ) -> Result<(TitleSyncOptions, bool), String> {
        let capability_url = format!("{}/api/sync/content", destination.hub_url);
        let (capability_status, capability_body) = self
            .fetch(reqwest::Method::GET, &capability_url, destination, None)
            .await?;
        let capability = if (200..300).contains(&capability_status) {
            serde_json::from_str::<Value>(&capability_body).map_err(|error| error.to_string())?
        } else {
            Value::Null
        };
        let server_enabled = capability
            .get("sessionTitles")
            .and_then(|titles| titles.get("enabled"))
            .and_then(Value::as_bool);
        let capable = capability.get("ok") == Some(&Value::Bool(true))
            && capability.get("version").and_then(Value::as_f64) == Some(1.0)
            && capability.get("sharedSettings") == Some(&Value::Bool(true))
            && server_enabled.is_some();
        if !capable {
            return Ok((TitleSyncOptions::disabled(), false));
        }
        let desired = enabled && server_enabled == Some(true);
        hooks.before_title_put(desired)?;
        let (policy_status, policy_body) = self.put_title_policy(destination, desired).await?;
        hooks.after_title_put(desired, policy_status, &policy_body)?;
        let policy = if (200..300).contains(&policy_status) {
            serde_json::from_str::<Value>(&policy_body).map_err(|error| error.to_string())?
        } else {
            Value::Null
        };
        let generation = positive_safe_integer(policy.get("generation"));
        let acknowledged = policy.get("ok") == Some(&Value::Bool(true))
            && policy.get("enabled") == Some(&Value::Bool(desired))
            && generation.is_some();
        let result = if desired && acknowledged {
            TitleSyncOptions::enabled(generation.unwrap())
        } else {
            TitleSyncOptions::disabled()
        };
        Ok((result, acknowledged))
    }

    pub async fn negotiate_with_hooks(
        &self,
        destination: &TitleDestination,
        enabled: bool,
        hooks: &mut (dyn TitleNegotiationHooks + Send),
    ) -> TitleSyncOptions {
        let (key, version, cached) = self.prepare(destination, enabled);
        if let Some(cached) = cached {
            return cached;
        }
        let disabled = TitleSyncOptions::disabled();
        let Ok((result, acknowledged)) = self.negotiate_network(destination, enabled, hooks).await
        else {
            return disabled;
        };
        let control = self.control.lock().unwrap();
        if control.version != version {
            return disabled;
        }
        if acknowledged {
            let expires_at = if !enabled {
                i64::MAX
            } else {
                (self.now)() + self.refresh_ms
            };
            self.cache.lock().unwrap().insert(
                key,
                CachedResult {
                    enabled,
                    result,
                    expires_at,
                },
            );
        }
        result
    }

    pub async fn negotiate(
        &self,
        destination: &TitleDestination,
        enabled: bool,
    ) -> TitleSyncOptions {
        let mut hooks = NoHooks;
        self.negotiate_with_hooks(destination, enabled, &mut hooks)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};

    fn read_request(stream: &mut std::net::TcpStream) -> (String, String, String) {
        let mut raw = Vec::new();
        let mut byte = [0u8; 1];
        while !raw.windows(4).any(|tail| tail == b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            raw.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&raw).into_owned();
        let length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap_or(0))
            })
            .unwrap_or(0);
        let mut body = vec![0u8; length];
        stream.read_exact(&mut body).unwrap();
        let request_line = head.lines().next().unwrap_or_default().to_string();
        (
            request_line,
            head,
            String::from_utf8_lossy(&body).into_owned(),
        )
    }

    struct MockHub {
        url: String,
        requests: Receiver<(String, String, String)>,
    }

    fn mock_hub(responses: Vec<(&str, &str)>) -> MockHub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = channel();
        let bodies: Vec<(String, String)> = responses
            .into_iter()
            .map(|(status, body)| (status.to_string(), body.to_string()))
            .collect();
        std::thread::spawn(move || {
            for (status, body) in bodies {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                sender.send(request).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        MockHub {
            url: format!("http://{address}"),
            requests: receiver,
        }
    }

    fn destination(url: &str) -> TitleDestination {
        TitleDestination::new(url, "a/b", Some("Bearer secret")).unwrap()
    }

    fn recv(hub: &MockHub) -> (String, String, String) {
        hub.requests
            .recv_timeout(Duration::from_secs(2))
            .expect("mock hub request")
    }

    #[test]
    fn destination_validation_matches_empty_query_and_fragment_truthiness() {
        for url in ["http://hub.example/?", "http://hub.example/#"] {
            assert!(TitleDestination::new(url, "device", None).is_ok());
        }
        for url in [
            "ftp://hub.example/",
            "http://user@hub.example/",
            "http://hub.example/?x=1",
            "http://hub.example/#x",
        ] {
            assert!(TitleDestination::new(url, "device", None).is_err());
        }
        assert!(TitleDestination::new("http://hub.example/", "", None).is_err());
    }

    #[tokio::test]
    async fn successful_negotiation_encodes_device_and_caches_until_refresh() {
        let capability = "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":true}}";
        let hub = mock_hub(vec![
            ("200 OK", capability),
            ("200 OK", "{\"ok\":true,\"enabled\":true,\"generation\":7}"),
        ]);
        let now = Arc::new(Mutex::new(1_000i64));
        let clock = {
            let now = now.clone();
            Arc::new(move || *now.lock().unwrap())
        };
        let negotiator = TitleNegotiator::with_clock(500, 60_000, clock);
        let result = negotiator.negotiate(&destination(&hub.url), true).await;
        assert_eq!(result, TitleSyncOptions::enabled(7));
        let get = recv(&hub);
        assert_eq!(get.0.split_whitespace().next(), Some("GET"));
        assert!(get.0.contains("/api/sync/content"));
        assert!(get.1.contains("authorization: Bearer secret"));
        let put = recv(&hub);
        assert!(
            put.0.contains("/api/sync/titles/a%2Fb"),
            "request line: {}",
            put.0
        );
        assert_eq!(put.2, "{\"enabled\":true}");
        assert!(put.1.contains("content-type: application/json"));
        assert_eq!(
            negotiator.negotiate(&destination(&hub.url), true).await,
            result
        );
        assert!(
            hub.requests
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "fresh cache must suppress a second network negotiation"
        );
    }

    #[tokio::test]
    async fn refresh_invalidate_and_fail_closed_cache_semantics() {
        let capability = "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":true}}";
        let ack = "{\"ok\":true,\"enabled\":true,\"generation\":7}";
        let hub = mock_hub(vec![
            ("200 OK", capability),
            ("200 OK", ack),
            ("200 OK", capability),
            ("200 OK", ack),
            ("200 OK", capability),
            ("200 OK", ack),
        ]);
        let now = Arc::new(Mutex::new(1_000i64));
        let clock = {
            let now = now.clone();
            Arc::new(move || *now.lock().unwrap())
        };
        let negotiator = TitleNegotiator::with_clock(500, 1_000, clock);
        assert_eq!(
            negotiator.negotiate(&destination(&hub.url), true).await,
            TitleSyncOptions::enabled(7)
        );
        recv(&hub);
        recv(&hub);
        *now.lock().unwrap() += 1_001;
        assert_eq!(
            negotiator.negotiate(&destination(&hub.url), true).await,
            TitleSyncOptions::enabled(7)
        );
        recv(&hub);
        recv(&hub);
        negotiator.invalidate();
        assert_eq!(
            negotiator.negotiate(&destination(&hub.url), true).await,
            TitleSyncOptions::enabled(7)
        );
        recv(&hub);
        recv(&hub);
    }

    #[tokio::test]
    async fn server_disabled_acknowledges_off_and_is_not_cached_forever() {
        let capability = "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":false}}";
        let ack = "{\"ok\":true,\"enabled\":false,\"generation\":3}";
        let hub = mock_hub(vec![
            ("200 OK", capability),
            ("200 OK", ack),
            ("200 OK", capability),
            ("200 OK", ack),
        ]);
        let now = Arc::new(Mutex::new(0i64));
        let clock = {
            let now = now.clone();
            Arc::new(move || *now.lock().unwrap())
        };
        let negotiator = TitleNegotiator::with_clock(500, 100, clock);
        assert_eq!(
            negotiator.negotiate(&destination(&hub.url), true).await,
            TitleSyncOptions::disabled()
        );
        recv(&hub);
        assert_eq!(recv(&hub).2, "{\"enabled\":false}");
        assert_eq!(
            negotiator.negotiate(&destination(&hub.url), true).await,
            TitleSyncOptions::disabled()
        );
        assert!(
            hub.requests
                .recv_timeout(Duration::from_millis(50))
                .is_err()
        );
        *now.lock().unwrap() += 101;
        assert_eq!(
            negotiator.negotiate(&destination(&hub.url), true).await,
            TitleSyncOptions::disabled()
        );
        recv(&hub);
        recv(&hub);
    }

    #[tokio::test]
    async fn redirects_ack_mismatch_and_failures_are_not_cached() {
        let redirect = mock_hub(vec![
            ("302 Found", ""),
            ("500 Error", "x"),
            ("200 OK", "{}"),
        ]);
        let negotiator = TitleNegotiator::new(300, 60_000);
        assert_eq!(
            negotiator
                .negotiate(&destination(&redirect.url), true)
                .await,
            TitleSyncOptions::disabled()
        );
        assert_eq!(recv(&redirect).0.split_whitespace().next(), Some("GET"));
        assert_eq!(
            negotiator
                .negotiate(&destination(&redirect.url), true)
                .await,
            TitleSyncOptions::disabled()
        );
        recv(&redirect);
        assert_eq!(
            negotiator
                .negotiate(&destination(&redirect.url), true)
                .await,
            TitleSyncOptions::disabled()
        );
        recv(&redirect);
        assert!(
            redirect
                .requests
                .recv_timeout(Duration::from_millis(50))
                .is_err()
        );

        let capability = "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":true}}";
        let mismatch = mock_hub(vec![
            ("200 OK", capability),
            ("200 OK", "{\"ok\":true,\"enabled\":false,\"generation\":2}"),
        ]);
        assert_eq!(
            negotiator
                .negotiate(&destination(&mismatch.url), true)
                .await,
            TitleSyncOptions::disabled()
        );
        recv(&mismatch);
        recv(&mismatch);
    }

    #[tokio::test]
    async fn local_off_ack_is_cached_without_a_refresh_ttl() {
        let capability = "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":true}}";
        let hub = mock_hub(vec![
            ("200 OK", capability),
            ("200 OK", "{\"ok\":true,\"enabled\":false,\"generation\":4}"),
        ]);
        let now = Arc::new(Mutex::new(0i64));
        let clock = {
            let now = now.clone();
            Arc::new(move || *now.lock().unwrap())
        };
        let negotiator = TitleNegotiator::with_clock(300, 1, clock);
        assert_eq!(
            negotiator.negotiate(&destination(&hub.url), false).await,
            TitleSyncOptions::disabled()
        );
        recv(&hub);
        recv(&hub);
        *now.lock().unwrap() += 100_000;
        assert_eq!(
            negotiator.negotiate(&destination(&hub.url), false).await,
            TitleSyncOptions::disabled()
        );
        assert!(
            hub.requests
                .recv_timeout(Duration::from_millis(50))
                .is_err()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn invalidate_during_inflight_discards_the_ack_and_refuses_to_cache_it() {
        let capability = "{\"ok\":true,\"version\":1,\"sharedSettings\":true,\"sessionTitles\":{\"enabled\":true}}";
        let ack = "{\"ok\":true,\"enabled\":true,\"generation\":7}";
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (request_sender, requests) = channel();
        let (release_sender, release) = channel::<()>();
        std::thread::spawn(move || {
            let respond = |stream: &mut std::net::TcpStream, body: &str| {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            };
            let (mut stream, _) = listener.accept().unwrap();
            request_sender.send(read_request(&mut stream)).unwrap();
            respond(&mut stream, capability);
            let (mut stream, _) = listener.accept().unwrap();
            request_sender.send(read_request(&mut stream)).unwrap();
            release.recv().unwrap();
            respond(&mut stream, ack);
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                request_sender.send(read_request(&mut stream)).unwrap();
                respond(&mut stream, if index == 0 { capability } else { ack });
            }
        });
        let negotiator = Arc::new(TitleNegotiator::new(500, 60_000));
        let inflight = {
            let negotiator = negotiator.clone();
            let url = format!("http://{address}");
            tokio::spawn(async move { negotiator.negotiate(&destination(&url), true).await })
        };
        requests.recv_timeout(Duration::from_secs(2)).unwrap();
        let in_flight_put = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(in_flight_put.0.starts_with("PUT /api/sync/titles/"));
        negotiator.invalidate();
        release_sender.send(()).unwrap();
        assert_eq!(inflight.await.unwrap(), TitleSyncOptions::disabled());
        assert_eq!(
            negotiator
                .negotiate(&destination(&format!("http://{address}")), true)
                .await,
            TitleSyncOptions::enabled(7),
            "the invalidated acknowledgement must not become a cache entry"
        );
        requests.recv_timeout(Duration::from_secs(2)).unwrap();
        requests.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[tokio::test]
    async fn timeout_fails_closed_without_caching() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = read_request(&mut stream);
                std::thread::sleep(Duration::from_millis(250));
            }
        });
        let negotiator = TitleNegotiator::new(30, 60_000);
        assert_eq!(
            negotiator
                .negotiate(&destination(&format!("http://{address}")), true)
                .await,
            TitleSyncOptions::disabled()
        );
    }
}
