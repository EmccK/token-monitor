//! Loopback fixture tests for the codex local usage write-side observer:
//! a minimal WebSocket JSON-RPC server stands in for the app-server, and the
//! actor's handshake, discovery, subscription and token-usage recording are
//! asserted against the real sqlite store.

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use token_monitor_agent::codexlocalsource::{AuthContext, SourceDeps, hash_account_key, start};
use token_monitor_agent::codexlocalusage::LocalUsageStore;

fn tempdir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tm-codexlocalsource-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Server-side script: record every client frame, answer RPCs by method,
/// and optionally push one tokenUsage notification after the resume reply.
struct Fixture {
    received: mpsc::UnboundedSender<Value>,
    thread: Value,
    push_usage: bool,
}

async fn serve_fixture(listener: TcpListener, fixture: Fixture) {
    let Ok((tcp, _)) = listener.accept().await else {
        return;
    };
    // The real app-server echoes one subprotocol (the bearer channel depends
    // on it); tungstenite's client rightfully rejects a handshake without one.
    let callback =
        |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
         mut response: tokio_tungstenite::tungstenite::handshake::server::Response| {
            let offered = request
                .headers()
                .get("Sec-WebSocket-Protocol")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next())
                .map(|s| s.trim().to_string());
            if let Some(first) = offered {
                response.headers_mut().insert(
                    "Sec-WebSocket-Protocol",
                    first.parse().expect("subprotocol header"),
                );
            }
            Ok(response)
        };
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(tcp, callback).await else {
        return;
    };
    use futures_util::{SinkExt, StreamExt};
    while let Some(frame) = ws.next().await {
        let Ok(tokio_tungstenite::tungstenite::Message::Text(text)) = frame else {
            continue;
        };
        let Ok(message) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let is_response = message.get("id").is_some() && message.get("method").is_none();
        if is_response {
            continue;
        }
        let _ = fixture.received.send(message.clone());
        let Some(id) = message.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let result = match method {
            "initialize" => json!({}),
            "thread/list" => json!({ "data": [fixture.thread.clone()], "nextCursor": null }),
            "thread/resume" | "thread/unsubscribe" => json!({}),
            _ => json!({}),
        };
        let reply = json!({ "id": id, "result": result }).to_string();
        if ws
            .send(tokio_tungstenite::tungstenite::Message::Text(reply.into()))
            .await
            .is_err()
        {
            return;
        }
        if method == "thread/resume" && fixture.push_usage {
            // usageCounters requires the camelCase cumulative shape and
            // total == input + output; the first post-resume frame is the
            // baseline (checkpoint only, no request row), so a second frame
            // with strictly larger totals carries the attributed increment.
            for (turn, total_in, total_out, last_in, last_out) in
                [("turn-1", 100, 40, 100, 40), ("turn-1", 160, 60, 60, 20)]
            {
                let notification = json!({
                    "method": "thread/tokenUsage/updated",
                    "params": {
                        "threadId": fixture.thread.get("id").cloned().unwrap(),
                        "turnId": turn,
                        "tokenUsage": {
                            "total": {
                                "inputTokens": total_in, "cachedInputTokens": 0,
                                "outputTokens": total_out, "reasoningOutputTokens": 0,
                                "totalTokens": total_in + total_out
                            },
                            "last": {
                                "inputTokens": last_in, "cachedInputTokens": 0,
                                "outputTokens": last_out, "reasoningOutputTokens": 0,
                                "totalTokens": last_in + last_out
                            }
                        }
                    }
                })
                .to_string();
                let _ = ws
                    .send(tokio_tungstenite::tungstenite::Message::Text(
                        notification.into(),
                    ))
                    .await;
            }
        }
    }
}

fn local_thread(id: &str) -> Value {
    json!({
        "id": id,
        "originator": "codex_work_cca",
        "threadSource": "aeon_child",
        "model": "gpt-5",
        "name": "  Fixture thread  ",
        "status": { "type": "active" },
        "environments": [{ "environmentId": "env-local-1", "cwd": "/workspace/proj" }]
    })
}

fn deps(url: String, executors: BTreeSet<String>) -> (SourceDeps, Arc<Mutex<Vec<String>>>) {
    let changes = Arc::new(Mutex::new(Vec::new()));
    let _ = &changes;
    let auth = AuthContext {
        access_token: String::from("test-access-token"),
        account_id: String::from("acct-1"),
        is_fedramp_account: false,
    };
    (
        SourceDeps {
            read_auth: Box::new(move || Some(auth.clone())),
            find_executors: Box::new(move || {
                let executors = executors.clone();
                Box::pin(async move { Some(executors) })
            }),
            should_yield: Box::new(|| false),
            pid_alive: Box::new(|_| true),
            now_ms: Box::new(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64
            }),
            poll_ms: 50,
            idle_poll_ms: 50,
            request_timeout_ms: 2000,
            connect_url: url,
            app_version: String::from("9.9.9-test"),
        },
        changes,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observer_records_token_usage_through_full_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (received_tx, mut received_rx) = mpsc::unbounded_channel();
    let thread = local_thread("thread-1");
    let serve = tokio::spawn(serve_fixture(
        listener,
        Fixture {
            received: received_tx,
            thread: thread.clone(),
            push_usage: true,
        },
    ));

    let dir = tempdir("handshake");
    let store = Arc::new(Mutex::new(LocalUsageStore::new(dir.join("usage.sqlite"))));
    let (source_deps, _changes) = deps(
        format!("ws://127.0.0.1:{port}/"),
        BTreeSet::from([String::from("env-local-1")]),
    );
    let changed = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let changed_clone = changed.clone();
    let source = start(
        store.clone(),
        true,
        Arc::new(move || {
            changed_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }),
        source_deps,
    );

    // Wait for the token usage row to land in the store.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut rows_len = 0;
    while std::time::Instant::now() < deadline {
        {
            let mut guard = store.lock().unwrap();
            rows_len = guard.rows().len();
        }
        if rows_len > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(rows_len, 1, "token usage row recorded");

    let mut methods = Vec::new();
    while let Ok(message) = received_rx.try_recv() {
        if let Some(method) = message.get("method").and_then(Value::as_str) {
            methods.push(method.to_string());
        } else if message.get("method").is_none() && message.get("id").is_none() {
            methods.push(String::from("<notification>"));
        }
    }
    source.stop().await;
    serve.abort();

    assert!(
        methods.iter().any(|m| m == "initialize"),
        "initialize sent: {methods:?}"
    );
    assert!(
        methods.iter().any(|m| m == "thread/list"),
        "thread/list sent: {methods:?}"
    );
    assert!(
        methods.iter().any(|m| m == "thread/resume"),
        "thread/resume sent: {methods:?}"
    );

    let mut guard = store.lock().unwrap();
    let rows = guard.rows();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(
        row.get("threadId").and_then(Value::as_str),
        Some("thread-1")
    );
    assert_eq!(row.get("turnId").and_then(Value::as_str), Some("turn-1"));
    assert_eq!(row.get("model").and_then(Value::as_str), Some("unknown"));
    assert_eq!(
        row.get("cwd").and_then(Value::as_str),
        Some("/workspace/proj")
    );
    assert!(
        changed.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "on_change fired"
    );
}

#[test]
fn hash_account_key_matches_js_shape() {
    assert_eq!(hash_account_key(""), "");
    assert_eq!(hash_account_key("sha256:abc"), "sha256:abc");
    let hashed = hash_account_key("acct-1");
    assert!(hashed.starts_with("sha256:"), "{hashed}");
    assert_eq!(hashed.len(), 7 + 64);
}
