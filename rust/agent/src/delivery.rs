//! Network/dry-run delivery behind the ordered publication sink. Delivery owns
//! title negotiation and the stateful SyncUploader; callers only publish
//! complete device records into the sink.

use crate::config::AgentConfig;
use crate::ordered_sink::{ErrorFn, OrderedSink, SendFn};
use crate::titlesync::AgentTitleSync;
use crate::upload::SyncUploader;
use serde_json::Value;
use std::sync::Arc;

pub fn post_log(config: &AgentConfig, summary: &Value) {
    println!(
        "posted {}: today={} month={} allTime={}",
        summary
            .get("deviceId")
            .and_then(|value| value.as_str())
            .unwrap_or(&config.device_id),
        summary
            .pointer("/today/totalTokens")
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0),
        summary
            .pointer("/month/totalTokens")
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0),
        summary
            .pointer("/allTime/totalTokens")
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0),
    );
}

pub fn print_dry_run_record(summary: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(summary).unwrap_or_else(|_| String::from("{}"))
    );
}

pub async fn post_summary(
    ctx_title_sync: &Option<Arc<AgentTitleSync>>,
    config: &AgentConfig,
    uploader: &mut SyncUploader,
    summary: Value,
) -> Result<(), String> {
    #[cfg(test)]
    crate::testprobe::record("post-summary");
    if config.dry_run {
        print_dry_run_record(&summary);
        return Ok(());
    }
    let device_id = summary
        .get("deviceId")
        .and_then(Value::as_str)
        .unwrap_or(&config.device_id)
        .to_string();
    let authorization = (!config.secret.is_empty()).then(|| format!("Bearer {}", config.secret));
    let title_options = if let Some(title_sync) = ctx_title_sync {
        title_sync
            .negotiate(
                &config.hub_url,
                &device_id,
                authorization.as_deref(),
                config.sync_session_titles,
            )
            .await
    } else {
        crate::titlenegotiator::TitleSyncOptions::disabled()
    };
    let result = uploader
        .post_usage_with_titles(&config.hub_url, &config.secret, &summary, title_options)
        .await;
    if let Err(error) = result {
        if error.hub_non_2xx
            && let Some(title_sync) = ctx_title_sync
        {
            title_sync.invalidate();
        }
        return Err(error.message);
    }
    post_log(config, &summary);
    Ok(())
}

fn report_sink_error(error: &str) {
    eprintln!(
        "[{}] (sink) {}",
        crate::runtime::iso_from_ms(crate::runtime::now_ms()),
        error
    );
}

/// Create the one publication lane shared by usage and limits. The uploader is
/// deliberately owned by the lane because its fixed-range/delta baselines are
/// valid only for a strictly serial sequence of posts.
pub fn spawn_ordered_sink(
    config: &AgentConfig,
    title_sync: Option<Arc<AgentTitleSync>>,
    on_error: Option<ErrorFn>,
) -> OrderedSink {
    let uploader = Arc::new(tokio::sync::Mutex::new(SyncUploader::default()));
    let sink_config = config.clone();
    let send: SendFn = Arc::new(move |record, _revision| {
        let config = sink_config.clone();
        let title_sync = title_sync.clone();
        let uploader = Arc::clone(&uploader);
        Box::pin(async move {
            let mut uploader = uploader.lock().await;
            post_summary(&title_sync, &config, &mut uploader, record).await
        })
    });
    OrderedSink::new(send, on_error.or_else(|| Some(Arc::new(report_sink_error))))
}
