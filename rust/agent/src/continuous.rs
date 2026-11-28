use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use crate::collect::{
    CollectionState, PRICING_CHANGED_DURING_SCAN, SOURCES_CHANGED_DURING_SCAN,
    WATCH_ANCHOR_UNAVAILABLE,
};
use crate::config::AgentConfig;
use crate::cursorcache::{CursorCacheReadInput, read_cursor_cache_snapshot};
use crate::cursorsnapshot::CursorSnapshotContext;
use crate::cursorusagesource::{CursorUsageSource, RefreshOptions};
use crate::runtime::{HistorySchedule, now_ms};
use crate::seed::seed_agent_clients;
use crate::selfsync::{SourceSyncQueue, maybe_sync_antigravity_source_event};
use crate::tickschedule::{
    SelfSyncSelection, TickExecution, TickRequest, TickRunScheduler, TickSubmit,
    merge_self_sync_selection, self_sync_clients, self_sync_selected,
};
use crate::upload::SyncUploader;
use crate::watchflow::{source_sync_clients_for_path, usage_clients_for_path};
use crate::watchhost::WatchHost;
use crate::watchruntime::{WatchEvent, WatchFailure};
use crate::watchschedule::{WatchFire, WatchScheduler};
use crate::watchsetup::{
    WATCH_POLLING_ENTRY_LIMIT, WatchSetup, WatchSetupOutcome, plan_watch_setup,
};
use crate::writestability::{
    WRITE_STABILITY_POLL_INTERVAL_MS, WRITE_STABILITY_THRESHOLD_MS, WriteStability,
};

const WATCH_MAX_WAIT_MS: f64 = 5000.0;
const FULL_SCAN_INTERVAL_MS: i64 = 60 * 60 * 1000;
const HISTORY_ROLLOVER_RETRY_MS: u64 = 60_000;

#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut sigint = signal(SignalKind::interrupt()).expect("installing SIGINT handler");
    let mut sigterm = signal(SignalKind::terminate()).expect("installing SIGTERM handler");
    let mut sighup = signal(SignalKind::hangup()).expect("installing SIGHUP handler");
    tokio::select! {
        _ = sigint.recv() => {}
        _ = sigterm.recv() => {}
        _ = sighup.recv() => {}
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    tokio::signal::ctrl_c()
        .await
        .expect("installing Ctrl-C handler");
}

struct ActiveWatch {
    primitive: WatchHost,
    setup: Box<WatchSetup>,
    directory_key: String,
}

enum WatchPlan {
    Ready { setup: Box<WatchSetup> },
    Disabled,
    Refused { code: &'static str, message: String },
    Failed(String),
}

struct RuntimeContext<'a> {
    config: &'a AgentConfig,
    env: &'a HashMap<String, String>,
    data_dir: &'a Path,
    hostname: &'a str,
    home: &'a str,
    platform: &'a str,
}

fn plan_watch(ctx: &RuntimeContext<'_>, preferred_polling: bool) -> WatchPlan {
    if !ctx.config.watch_enabled {
        return WatchPlan::Disabled;
    }
    let clients = match seed_agent_clients(&ctx.config.clients, ctx.data_dir, !ctx.config.dry_run) {
        Ok(clients) => clients,
        Err(error) => return WatchPlan::Failed(format!("client seeding failed: {error}")),
    };
    match plan_watch_setup(
        &clients,
        ctx.env,
        ctx.home,
        ctx.platform,
        preferred_polling,
        false,
        WATCH_POLLING_ENTRY_LIMIT,
    ) {
        Ok(WatchSetupOutcome::Ready(setup)) => WatchPlan::Ready { setup },
        Ok(WatchSetupOutcome::Refused(refusal)) => WatchPlan::Refused {
            code: refusal.code,
            message: refusal.message,
        },
        Err(error) => WatchPlan::Failed(format!("setup failed: {error}")),
    }
}

fn watch_directory_key(setup: &WatchSetup) -> String {
    format!("{:?}|polling={}", setup.dirs, setup.use_polling)
}

async fn install_watch(setup: Box<WatchSetup>) -> Result<ActiveWatch, WatchFailure> {
    let directory_key = watch_directory_key(&setup);
    let primitive = WatchHost::start(&setup).await?;
    println!(
        "Token Monitor agent watching {} root(s){}",
        setup.dirs.len(),
        if setup.use_polling {
            " using polling"
        } else {
            ""
        }
    );
    Ok(ActiveWatch {
        primitive,
        setup,
        directory_key,
    })
}

async fn close_active_watch(watch: &mut Option<ActiveWatch>) -> bool {
    let Some(active) = watch.take() else {
        return true;
    };
    active.primitive.terminate().await
}

/// Re-plan watch roots after full ticks, matching the collector's directory
/// key behavior. A process-hosted watcher generation must confirm worker exit
/// before its replacement opens, so root replacement cannot overlap descriptor
/// sets. If exit is unconfirmed, no replacement is started.
async fn refresh_watch(
    watch: &mut Option<ActiveWatch>,
    watched_directory_key: &mut Option<String>,
    preferred_polling: &mut bool,
    ctx: &RuntimeContext<'_>,
) {
    match plan_watch(ctx, *preferred_polling) {
        WatchPlan::Disabled => {
            let key = String::from("disabled");
            if watched_directory_key.as_deref() != Some(key.as_str()) {
                println!("Token Monitor agent watch disabled; using interval scans only");
            }
            if !close_active_watch(watch).await {
                eprintln!(
                    "Token Monitor agent watch worker exit was not confirmed; leaving watcher disabled"
                );
                *watched_directory_key = None;
                return;
            }
            *watched_directory_key = Some(key);
        }
        WatchPlan::Failed(error) => {
            eprintln!("Token Monitor agent watch refresh failed: {error}");
        }
        WatchPlan::Refused { code, message } => {
            let key = format!("refused:{code}");
            if watched_directory_key.as_deref() != Some(key.as_str()) {
                if watch.is_some() {
                    println!(
                        "Token Monitor agent watch stopped ({code}); using interval scans only"
                    );
                }
                eprintln!("Token Monitor agent watch refused ({code}): {message}");
            }
            if !close_active_watch(watch).await {
                eprintln!(
                    "Token Monitor agent watch worker exit was not confirmed; leaving watcher disabled"
                );
                *watched_directory_key = None;
                return;
            }
            *watched_directory_key = Some(key);
        }
        WatchPlan::Ready { setup } => {
            let directory_key = watch_directory_key(&setup);
            if watched_directory_key.as_deref() == Some(directory_key.as_str()) {
                return;
            }
            if setup.dirs.is_empty() {
                if watch.is_some() {
                    println!(
                        "No watchable client data directories remain; relying on fallback interval only"
                    );
                } else {
                    println!(
                        "No watchable client data directories found; relying on fallback interval only"
                    );
                }
                if !close_active_watch(watch).await {
                    eprintln!(
                        "Token Monitor agent watch worker exit was not confirmed; leaving watcher disabled"
                    );
                    *watched_directory_key = None;
                    return;
                }
                *watched_directory_key = Some(directory_key);
                return;
            }
            // Confirm the old worker exited before installing its replacement.
            if !close_active_watch(watch).await {
                eprintln!(
                    "Token Monitor agent watch worker exit was not confirmed; replacement deferred"
                );
                *watched_directory_key = None;
                return;
            }
            let attempted_polling = setup.use_polling;
            match install_watch(setup).await {
                Ok(active) => {
                    *watched_directory_key = Some(active.directory_key.clone());
                    *watch = Some(active);
                }
                Err(error) => {
                    let descriptor_code = error.descriptor_code;
                    let mut retried_with_polling = false;
                    if !attempted_polling
                        && descriptor_code.is_some()
                        && !crate::watchpolicy::watch_polling_forbidden(ctx.env)
                    {
                        println!(
                            "Native file events unavailable ({}); falling back to 2s polling",
                            descriptor_code.unwrap_or("ENOSPC")
                        );
                        *preferred_polling = true;
                        retried_with_polling = true;
                        Box::pin(refresh_watch(
                            watch,
                            watched_directory_key,
                            preferred_polling,
                            ctx,
                        ))
                        .await;
                    } else {
                        eprintln!(
                            "Token Monitor agent watch failed to start: {error}; using interval scans only"
                        );
                    }
                    // A failed install is not a confirmed directory key: the next
                    // full tick retries the replacement instead of sticking interval-only.
                    if watch.is_none() && !retried_with_polling {
                        *watched_directory_key = None;
                    }
                }
            }
        }
    }
}

async fn start_watch(ctx: &RuntimeContext<'_>) -> (Option<ActiveWatch>, Option<String>, bool) {
    let mut watch = None;
    let mut watched_directory_key = None;
    let mut preferred_polling = false;
    refresh_watch(
        &mut watch,
        &mut watched_directory_key,
        &mut preferred_polling,
        ctx,
    )
    .await;
    (watch, watched_directory_key, preferred_polling)
}

fn timer_at(delay_ms: u64) -> Instant {
    Instant::now() + Duration::from_millis(delay_ms.max(1))
}

async fn wait_until(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline).await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn next_watch_batch(
    watch: &mut Option<ActiveWatch>,
) -> Option<(Vec<WatchEvent>, Vec<WatchFailure>)> {
    if let Some(watch) = watch.as_mut() {
        watch.primitive.next_batch().await
    } else {
        std::future::pending().await
    }
}

fn file_size(path: &str) -> Result<Option<u64>, String> {
    match std::fs::metadata(PathBuf::from(path)) {
        Ok(metadata) => Ok(Some(metadata.len())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn post_log(config: &AgentConfig, summary: &Value) {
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

async fn post_summary(
    config: &AgentConfig,
    uploader: &mut SyncUploader,
    summary: Value,
) -> Result<(), String> {
    if config.dry_run {
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).unwrap_or_else(|_| String::from("{}"))
        );
        return Ok(());
    }
    uploader
        .post_usage(&config.hub_url, &config.secret, &summary)
        .await?;
    post_log(config, &summary);
    Ok(())
}

fn current_cursor_context(env: &HashMap<String, String>) -> Option<CursorSnapshotContext> {
    let now = now_ms();
    Some(CursorSnapshotContext {
        day: crate::scan::local_today_key(now).ok()?,
        pricing: crate::pricing::pricing_fingerprint(
            env.clone().into_iter().collect(),
            crate::pricing::host_platform(),
            crate::pricing::host_arch(),
        )
        .ok()?,
        calendar: crate::scan::collection_calendar_key(now).ok()?,
    })
}

fn build_cursor_source(
    ctx: &RuntimeContext<'_>,
    throttle: crate::selfsync::SelfSyncThrottle,
    changed_notify: tokio::sync::mpsc::UnboundedSender<bool>,
    restore_source: tokio::sync::mpsc::UnboundedSender<()>,
    restart_key: Option<String>,
) -> Option<CursorUsageSource> {
    if !crate::watchdelta::normalize_clients(&ctx.config.clients)
        .ok()?
        .iter()
        .any(|client| client == "cursor")
    {
        return None;
    }
    let platform = crate::pricing::host_platform();
    let arch = crate::pricing::host_arch();
    let env_pairs = ctx.env.clone().into_iter().collect::<Vec<_>>();
    let command = crate::tokscale::tokscale_command(platform, arch, env_pairs)?;
    let data_dir = ctx.data_dir.to_path_buf();
    let all_time_since = ctx.config.all_time_since.clone();
    let timeout_ms = ctx.config.command_timeout_ms.max(1.0) as u64;
    let all_time_timeout_ms = ctx.config.all_time_timeout_ms.max(1.0) as u64;
    let workspaces = ctx.config.projects_enabled;
    let history_enabled = ctx.config.history_enabled;
    let read_command = command.clone();
    let read_env = ctx.env.clone();
    let read = Arc::new(
        move |context: CursorSnapshotContext, cancel: crate::cancellation::CancellationToken| {
            let command = read_command.clone();
            let data_dir = data_dir.clone();
            let env = read_env.clone();
            let all_time_since = all_time_since.clone();
            Box::pin(async move {
                let time_zone = context
                    .calendar
                    .split('|')
                    .next()
                    .unwrap_or("UTC")
                    .to_string();
                let input = CursorCacheReadInput {
                    command: &command,
                    data_dir: &data_dir,
                    day: &context.day,
                    all_time_since: &all_time_since,
                    time_zone: &time_zone,
                    timeout_ms,
                    all_time_timeout_ms,
                    history_timeout_ms: 60_000,
                    workspaces,
                    history_enabled,
                    cancel: Some(&cancel),
                };
                let output = read_cursor_cache_snapshot(&input).await?;
                if let Some(graph_error) = output.graph_error {
                    eprintln!("cursor history scan failed: {graph_error}");
                }
                let current = current_cursor_context(&env)
                    .ok_or_else(|| String::from("Cursor snapshot context unavailable"))?;
                if current != context {
                    return Err(String::from(
                        "Cursor snapshot inputs changed during cache scan",
                    ));
                }
                Ok(output.read)
            }) as crate::cursorusagesource::BoxedFuture<_>
        },
    );
    let lifecycle = crate::cursorlifecycle::CursorLifecycle::default();
    let sync_lifecycle = lifecycle.clone();
    let sync_command = command.clone();
    let sync_clients = ctx.config.clients.clone();
    let dry_run = ctx.config.dry_run;
    let sync = Arc::new(move |request: crate::cursorusagesource::SyncRequest| {
        let command = sync_command.clone();
        let lifecycle = sync_lifecycle.clone();
        let clients = sync_clients.clone();
        let throttle = throttle.clone();
        Box::pin(async move {
            crate::selfsync::maybe_sync_cursor_cancellable(
                &command,
                &clients,
                &lifecycle,
                crate::selfsync::CursorSyncControl {
                    cancel: &request.cancel,
                    min_interval_ms: request.min_interval_ms,
                    timeout_ms: request.timeout_ms,
                    throttle: &throttle,
                    dry_run,
                },
            )
            .await
            .unwrap_or(false)
        }) as crate::cursorusagesource::BoxedFuture<_>
    });
    let context = current_cursor_context(ctx.env)?;
    let restart_key = Arc::new(std::sync::Mutex::new(restart_key));
    Some(CursorUsageSource::new_with_lifecycle(
        context,
        read,
        sync,
        Arc::new(move |changed, usage_key| {
            let mut expected = restart_key.lock().unwrap();
            let restart_match =
                expected.as_deref().is_some() && expected.as_deref() == usage_key.as_deref();
            if expected.is_some() {
                *expected = None;
            }
            if !(changed && restart_match) {
                let _ = changed_notify.send(changed);
            }
        }),
        Arc::new(|error| eprintln!("cursor cache scan failed: {error}")),
        Arc::new(move || {
            let _ = restore_source.send(());
        }),
        lifecycle,
    ))
}

#[derive(Clone, Copy)]
enum CursorLaneSync {
    Skip,
    Ordinary,
    Source { min_interval_ms: i64 },
}

fn settle_rollover_history(
    pending: &mut bool,
    retry_at: &mut Option<Instant>,
    include_history: bool,
    history_scan_succeeded: bool,
    retry_attempt: bool,
    tick_succeeded: bool,
) {
    if !*pending {
        return;
    }
    let succeeded = tick_succeeded && (!include_history || history_scan_succeeded);
    if succeeded || retry_attempt {
        *pending = false;
        *retry_at = None;
    } else if retry_at.is_none() {
        *retry_at = Some(timer_at(HISTORY_ROLLOVER_RETRY_MS));
    }
}

fn scan_inputs_changed(error: &str) -> bool {
    error == PRICING_CHANGED_DURING_SCAN || error == SOURCES_CHANGED_DURING_SCAN
}

async fn fence_cursor_lane_context(
    source: Option<&CursorUsageSource>,
    context: Option<&CursorSnapshotContext>,
) -> Result<(), String> {
    let (Some(source), Some(context)) = (source, context) else {
        return Ok(());
    };
    if !source.context_matches(context) {
        source
            .ensure_context(context.clone())
            .await
            .map_err(|_| String::from("Cursor snapshot context waiter dropped"))?
            .map_err(|error| format!("Cursor snapshot context refresh failed: {error}"))?;
    }
    Ok(())
}

fn queue_cursor_lane_refresh(
    source: Option<&CursorUsageSource>,
    context: Option<CursorSnapshotContext>,
    min_interval_ms: i64,
    source_sync: bool,
) {
    let (Some(source), Some(context)) = (source, context) else {
        return;
    };
    drop(source.refresh(RefreshOptions {
        context: Some(context),
        source: source_sync,
        min_interval_ms,
        ..RefreshOptions::default()
    }));
}

async fn prepare_cursor_lane(
    source: Option<&CursorUsageSource>,
    context: Option<CursorSnapshotContext>,
    lane_sync: CursorLaneSync,
) -> Result<(), String> {
    fence_cursor_lane_context(source, context.as_ref()).await?;
    match lane_sync {
        CursorLaneSync::Skip => {}
        CursorLaneSync::Ordinary => queue_cursor_lane_refresh(source, context, 300_000, false),
        CursorLaneSync::Source { min_interval_ms } => {
            queue_cursor_lane_refresh(source, context, min_interval_ms, true);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn collect_full_and_post(
    ctx: &RuntimeContext<'_>,
    uploader: &mut SyncUploader,
    include_history: bool,
    state: &mut CollectionState,
    cursor_source: Option<&CursorUsageSource>,
    lane_sync: CursorLaneSync,
    published_cursor_revision: Option<u64>,
    input_replay_allowed: bool,
) -> Result<(Option<u64>, bool), String> {
    let context = current_cursor_context(ctx.env);
    fence_cursor_lane_context(cursor_source, context.as_ref()).await?;
    if let Some(source) = cursor_source
        && state.cursor_snapshot_key.is_some()
        && !state.cursor_restart_read_done
        && source.snapshot_revision() == 0
        && let Some(context) = context.clone()
    {
        let _ = source.read_cache(context).await;
        state.cursor_restart_read_done = true;
    }
    match lane_sync {
        CursorLaneSync::Skip => {}
        CursorLaneSync::Ordinary => {
            queue_cursor_lane_refresh(cursor_source, context, 300_000, false)
        }
        CursorLaneSync::Source { min_interval_ms } => {
            queue_cursor_lane_refresh(cursor_source, context, min_interval_ms, true);
        }
    }
    let cursor_revision_unpublished = cursor_source
        .is_some_and(|source| Some(source.snapshot_revision()) != published_cursor_revision);
    let mut include_history = include_history || cursor_revision_unpublished;
    let mut snapshot = cursor_source.map(CursorUsageSource::snapshot);
    let mut replayed = false;
    let summary = loop {
        match crate::collect::collect_raw_usage_once_with_cursor(
            ctx.config,
            ctx.env,
            ctx.data_dir,
            ctx.hostname,
            include_history,
            state,
            snapshot.as_ref(),
        )
        .await
        {
            Err(error) if scan_inputs_changed(&error) && input_replay_allowed && !replayed => {
                replayed = true;
                include_history = true;
                let replay_context = current_cursor_context(ctx.env);
                fence_cursor_lane_context(cursor_source, replay_context.as_ref()).await?;
                snapshot = cursor_source.map(CursorUsageSource::snapshot);
            }
            result => break result?,
        }
    };
    let revision = snapshot.as_ref().map(|snapshot| snapshot.revision);
    post_summary(ctx.config, uploader, summary).await?;
    Ok((revision, replayed))
}

async fn collect_watch_and_post(
    ctx: &RuntimeContext<'_>,
    uploader: &mut SyncUploader,
    target_clients: Vec<String>,
    include_history: bool,
    state: &mut CollectionState,
    cursor_source: Option<&CursorUsageSource>,
    lane_sync: CursorLaneSync,
) -> Result<(bool, Option<u64>), String> {
    prepare_cursor_lane(cursor_source, current_cursor_context(ctx.env), lane_sync).await?;
    let snapshot = cursor_source.map(CursorUsageSource::snapshot);
    let mut used_full_fallback = false;
    let summary = match crate::collect::collect_watch_usage_once_with_cursor_and_history(
        ctx.config,
        ctx.env,
        ctx.data_dir,
        ctx.hostname,
        &target_clients,
        include_history,
        state,
        snapshot.as_ref(),
    )
    .await
    {
        Ok(summary) => summary,
        Err(error) if error == WATCH_ANCHOR_UNAVAILABLE => {
            println!("watch anchor unavailable; falling back to a full scan");
            used_full_fallback = true;
            crate::collect::collect_raw_usage_once_with_cursor(
                ctx.config,
                ctx.env,
                ctx.data_dir,
                ctx.hostname,
                include_history,
                state,
                snapshot.as_ref(),
            )
            .await?
        }
        Err(error) => return Err(error),
    };
    let revision = snapshot.as_ref().map(|snapshot| snapshot.revision);
    post_summary(ctx.config, uploader, summary).await?;
    Ok((used_full_fallback, revision))
}

#[allow(clippy::too_many_arguments)]
async fn collect_targeted_or_upgraded_and_post(
    ctx: &RuntimeContext<'_>,
    uploader: &mut SyncUploader,
    target_clients: Vec<String>,
    include_history: bool,
    state: &mut CollectionState,
    cursor_source: Option<&CursorUsageSource>,
    lane_sync: CursorLaneSync,
    published_cursor_revision: Option<u64>,
    input_replay_allowed: bool,
) -> Result<(bool, Option<u64>, bool), String> {
    fence_cursor_lane_context(cursor_source, current_cursor_context(ctx.env).as_ref()).await?;
    let snapshot_revision_unpublished = cursor_source
        .is_some_and(|source| Some(source.snapshot_revision()) != published_cursor_revision);
    if snapshot_revision_unpublished {
        return collect_full_and_post(
            ctx,
            uploader,
            true,
            state,
            cursor_source,
            lane_sync,
            published_cursor_revision,
            input_replay_allowed,
        )
        .await
        .map(|(revision, replayed)| (true, revision, replayed));
    }
    match collect_watch_and_post(
        ctx,
        uploader,
        target_clients,
        include_history,
        state,
        cursor_source,
        lane_sync,
    )
    .await
    {
        Err(error) if scan_inputs_changed(&error) && input_replay_allowed => collect_full_and_post(
            ctx,
            uploader,
            true,
            state,
            cursor_source,
            CursorLaneSync::Skip,
            published_cursor_revision,
            false,
        )
        .await
        .map(|(revision, _)| (true, revision, true)),
        result => result.map(|(used_full, revision)| (used_full, revision, false)),
    }
}

fn schedule_stable_events(
    events: Vec<WatchEvent>,
    setup: &WatchSetup,
    ctx: &RuntimeContext<'_>,
    scheduler: &mut WatchScheduler,
    source_queue: &mut SourceSyncQueue,
    now: i64,
    tick_in_flight: bool,
) -> Option<u64> {
    let mut debounce_delay = None;
    for event in events {
        if crate::watchpolicy::is_self_watch_sqlite_sidecar_event(&event.path, &setup.watch_roots) {
            continue;
        }
        let usage_clients =
            usage_clients_for_path(setup, &event.path, event.unlinked_exporter.as_deref());
        for client in source_sync_clients_for_path(
            setup,
            &event.path,
            event.unlinked_exporter.as_deref(),
            ctx.env,
            ctx.home,
            ctx.platform,
        ) {
            if client == "antigravity" || client == "cursor" {
                source_queue.record(&client);
            }
        }
        debounce_delay = Some(scheduler.schedule_event(&usage_clients, now, tick_in_flight));
    }
    debounce_delay
}

fn arm_source_timer(
    source_queue: &SourceSyncQueue,
    throttle: &crate::selfsync::SelfSyncThrottle,
    now: i64,
) -> Option<Instant> {
    source_queue
        .next_delay_ms(throttle, now)
        .map(|delay| timer_at(delay.max(0) as u64))
}

#[derive(Clone)]
struct OwnedRuntimeContext {
    config: AgentConfig,
    env: HashMap<String, String>,
    data_dir: PathBuf,
    hostname: String,
    home: String,
    platform: String,
}

impl OwnedRuntimeContext {
    fn borrowed(&self) -> RuntimeContext<'_> {
        RuntimeContext {
            config: &self.config,
            env: &self.env,
            data_dir: &self.data_dir,
            hostname: &self.hostname,
            home: &self.home,
            platform: &self.platform,
        }
    }
}

#[derive(Debug)]
struct TickOutcome {
    request: TickRequest,
    posted: bool,
    input_changed: bool,
    input_replay_used: bool,
    used_full_scan: bool,
    scan_cursor_revision: Option<u64>,
    published_cursor_revision: Option<u64>,
    include_history: bool,
    history_scan_succeeded: bool,
    rollover_detected: bool,
    anchor_keys: Option<(String, String)>,
    error: Option<String>,
    consumed_source_clients: Vec<String>,
    failed_source_clients: Vec<String>,
}

fn tick_cursor_selected(request: &TickRequest) -> bool {
    !request.today_only
        || request.target_clients.is_empty()
        || request
            .target_clients
            .iter()
            .any(|client| client == "cursor")
        || self_sync_selected(request.force_self_sync.as_ref(), "cursor")
        || self_sync_selected(request.source_self_sync.as_ref(), "cursor")
        || self_sync_selected(request.acknowledged_source_sync.as_ref(), "cursor")
}

fn lane_sync_for_tick(request: &TickRequest, state: &CollectionState) -> CursorLaneSync {
    if request.cursor_snapshot_refresh || !tick_cursor_selected(request) {
        return CursorLaneSync::Skip;
    }
    if self_sync_selected(request.force_self_sync.as_ref(), "cursor") {
        return CursorLaneSync::Source { min_interval_ms: 0 };
    }
    if self_sync_selected(request.source_self_sync.as_ref(), "cursor")
        || self_sync_selected(request.acknowledged_source_sync.as_ref(), "cursor")
    {
        return CursorLaneSync::Source {
            min_interval_ms: state.self_sync_throttle.source_floor_ms("cursor"),
        };
    }
    CursorLaneSync::Ordinary
}

async fn sync_antigravity_for_tick(ctx: &RuntimeContext<'_>, state: &CollectionState) -> bool {
    let env_pairs = ctx.env.clone().into_iter().collect::<Vec<_>>();
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    let Some(command) = crate::tokscale::tokscale_command(ctx.platform, arch, env_pairs) else {
        return false;
    };
    match maybe_sync_antigravity_source_event(
        &command,
        &ctx.config.clients,
        ctx.home,
        ctx.env,
        ctx.platform,
        &state.self_sync_throttle,
        ctx.config.dry_run,
    )
    .await
    {
        Ok(true) if state.self_sync_throttle.status("antigravity")["state"] == "failed" => true,
        Ok(_) => false,
        Err(error) => {
            eprintln!("Token Monitor agent Antigravity source sync failed: {error}");
            true
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_tick(
    ctx: &RuntimeContext<'_>,
    uploader: &mut SyncUploader,
    state: &mut CollectionState,
    cursor_source: Option<&CursorUsageSource>,
    published_cursor_revision: &mut Option<u64>,
    execution: TickExecution,
) -> TickOutcome {
    let request = execution.request;
    let consumed_selection = merge_self_sync_selection(
        request.source_self_sync.clone(),
        request.acknowledged_source_sync.clone(),
    );
    let consumed_source_clients = self_sync_clients(consumed_selection.as_ref());
    let mut failed_source_clients = Vec::new();
    if self_sync_selected(request.source_self_sync.as_ref(), "antigravity")
        && sync_antigravity_for_tick(ctx, state).await
    {
        failed_source_clients.push(String::from("antigravity"));
    }
    let lane_sync = lane_sync_for_tick(&request, state);
    let result = if request.today_only {
        collect_targeted_or_upgraded_and_post(
            ctx,
            uploader,
            request.target_clients.clone(),
            request.force_history,
            state,
            cursor_source,
            lane_sync,
            *published_cursor_revision,
            execution.input_replay_allowed,
        )
        .await
    } else {
        collect_full_and_post(
            ctx,
            uploader,
            request.force_history,
            state,
            cursor_source,
            lane_sync,
            *published_cursor_revision,
            execution.input_replay_allowed,
        )
        .await
        .map(|(revision, replayed)| (true, revision, replayed))
    };

    let mut outcome = TickOutcome {
        request: request.clone(),
        posted: false,
        input_changed: false,
        input_replay_used: false,
        used_full_scan: !request.today_only,
        scan_cursor_revision: None,
        published_cursor_revision: *published_cursor_revision,
        include_history: request.force_history,
        history_scan_succeeded: state.last_history_scan_succeeded,
        rollover_detected: state.last_rollover_history_detected,
        anchor_keys: state
            .usage_anchor
            .as_ref()
            .map(|anchor| (anchor.date_key.clone(), anchor.calendar_key.clone())),
        error: None,
        consumed_source_clients,
        failed_source_clients,
    };
    match result {
        Ok((used_full_fallback, revision, replayed)) => {
            outcome.posted = true;
            outcome.input_replay_used = replayed;
            outcome.used_full_scan = !request.today_only || used_full_fallback;
            outcome.scan_cursor_revision = revision;
            if outcome.used_full_scan || tick_cursor_selected(&request) {
                *published_cursor_revision = revision;
            }
            outcome.published_cursor_revision = *published_cursor_revision;
            outcome.anchor_keys = state
                .usage_anchor
                .as_ref()
                .map(|anchor| (anchor.date_key.clone(), anchor.calendar_key.clone()));
        }
        Err(error) if scan_inputs_changed(&error) => {
            outcome.input_changed = true;
            outcome.input_replay_used = execution.input_replay_allowed;
        }
        Err(error) => {
            outcome.error = Some(error);
        }
    }
    outcome.history_scan_succeeded = state.last_history_scan_succeeded;
    outcome.rollover_detected = state.last_rollover_history_detected;
    outcome.anchor_keys = state
        .usage_anchor
        .as_ref()
        .map(|anchor| (anchor.date_key.clone(), anchor.calendar_key.clone()));
    outcome
}

struct TickWorker {
    sender: tokio::sync::mpsc::UnboundedSender<TickExecution>,
    outcomes: tokio::sync::mpsc::UnboundedReceiver<TickOutcome>,
    task: tokio::task::JoinHandle<()>,
}

fn spawn_tick_worker(
    owned: OwnedRuntimeContext,
    cursor_source: Option<CursorUsageSource>,
    mut state: CollectionState,
) -> TickWorker {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<TickExecution>();
    let (outcome_sender, outcomes) = tokio::sync::mpsc::unbounded_channel::<TickOutcome>();
    let task = tokio::spawn(async move {
        let mut uploader = SyncUploader::default();
        let mut published_cursor_revision = None;
        while let Some(execution) = receiver.recv().await {
            let ctx = owned.borrowed();
            let outcome = execute_tick(
                &ctx,
                &mut uploader,
                &mut state,
                cursor_source.as_ref(),
                &mut published_cursor_revision,
                execution,
            )
            .await;
            if outcome_sender.send(outcome).is_err() {
                return;
            }
        }
    });
    TickWorker {
        sender,
        outcomes,
        task,
    }
}

fn acknowledge_force_sync(request: &mut TickRequest, source_queue: &mut SourceSyncQueue) {
    let clients = self_sync_clients(request.force_self_sync.as_ref());
    if clients.is_empty() {
        return;
    }
    let acknowledged = source_queue.acknowledge(&clients);
    if acknowledged.is_empty() {
        return;
    }
    request.acknowledged_source_sync = merge_self_sync_selection(
        request.acknowledged_source_sync.clone(),
        Some(SelfSyncSelection::Clients(acknowledged)),
    );
}

fn submit_tick(
    scheduler: &mut TickRunScheduler,
    worker: &TickWorker,
    source_queue: &mut SourceSyncQueue,
    request: TickRequest,
) {
    let TickSubmit::Start(mut execution) = scheduler.submit(request) else {
        return;
    };
    acknowledge_force_sync(&mut execution.request, source_queue);
    if worker.sender.send(execution).is_err() {
        eprintln!("Token Monitor agent tick worker stopped");
    }
}

fn full_scan_due_keys(
    anchor_keys: Option<&(String, String)>,
    last_full_scan_at_ms: Option<i64>,
    now_ms: i64,
) -> Result<bool, String> {
    let Some((date_key, calendar_key)) = anchor_keys else {
        return Ok(true);
    };
    let Some(last_full_scan_at_ms) = last_full_scan_at_ms else {
        return Ok(true);
    };
    if last_full_scan_at_ms <= 0 || now_ms - last_full_scan_at_ms >= FULL_SCAN_INTERVAL_MS {
        return Ok(true);
    }
    Ok(*date_key != crate::scan::local_today_key(now_ms)?
        || *calendar_key != crate::scan::collection_calendar_key(now_ms)?)
}

struct MonotonicClock {
    started: std::time::Instant,
}

impl MonotonicClock {
    fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
        }
    }

    fn now_ms(&self) -> i64 {
        self.started.elapsed().as_millis() as i64
    }
}

fn log_tick_failure(reason: &str, error: &str) {
    match reason {
        "interval" => eprintln!("Token Monitor agent tick failed: {error}"),
        "watch" => eprintln!("Token Monitor agent watch tick failed: {error}"),
        "source-sync" => {
            eprintln!("Token Monitor agent source-sync catch-up tick failed: {error}")
        }
        "cursor-cache" => eprintln!("Token Monitor agent cursor cache tick failed: {error}"),
        "history-rollover-retry" => {
            eprintln!("Token Monitor agent history rollover retry failed: {error}")
        }
        _ => eprintln!("Token Monitor agent coalesced tick failed: {error}"),
    }
}

/// Continuous headless runtime. Tick execution lives in a dedicated serial
/// worker; the event actor below remains responsive while a scan is in flight,
/// which is what makes the JS collector's re-arm/coalescing distinction real.
pub async fn run_continuous(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    home: &str,
    platform: &str,
) -> Result<(), String> {
    let ctx = RuntimeContext {
        config,
        env,
        data_dir,
        hostname,
        home,
        platform,
    };
    let (mut watch, mut watched_directory_key, mut preferred_polling) = start_watch(&ctx).await;
    let mut history_schedule = HistorySchedule::default();
    let state = CollectionState {
        cursor_snapshot_key: crate::collect::trusted_cursor_snapshot_key(
            data_dir,
            &config.clients,
            &config.all_time_since,
            config.projects_enabled,
            env,
            now_ms(),
        ),
        ..CollectionState::default()
    };
    let throttle = state.self_sync_throttle.clone();
    let (cursor_notify, mut cursor_notify_rx) = tokio::sync::mpsc::unbounded_channel();
    let (cursor_restore_tx, mut cursor_restore_rx) = tokio::sync::mpsc::unbounded_channel();
    let cursor_source = build_cursor_source(
        &ctx,
        throttle.clone(),
        cursor_notify.clone(),
        cursor_restore_tx,
        state.cursor_snapshot_key.clone(),
    );
    let mut worker_config = config.clone();
    if let Ok(seeded_clients) = seed_agent_clients(&config.clients, data_dir, !config.dry_run) {
        worker_config.clients = seeded_clients;
    }
    let owned = OwnedRuntimeContext {
        config: worker_config,
        env: env.clone(),
        data_dir: data_dir.to_path_buf(),
        hostname: hostname.to_string(),
        home: home.to_string(),
        platform: platform.to_string(),
    };
    let mut worker = spawn_tick_worker(owned, cursor_source.clone(), state);
    let mut watch_scheduler = WatchScheduler::new(config.watch_debounce_ms, WATCH_MAX_WAIT_MS);
    let mut stability = WriteStability::new(
        WRITE_STABILITY_THRESHOLD_MS,
        WRITE_STABILITY_POLL_INTERVAL_MS,
    );
    let mut source_queue = SourceSyncQueue::default();
    let mut tick_scheduler = TickRunScheduler::default();
    let mono_clock = MonotonicClock::new();
    let mut next_interval_at = Some(Instant::now());
    let mut interval_today_key: Option<String> = None;
    let mut debounce_at: Option<Instant> = None;
    let mut stability_at: Option<Instant> = None;
    let mut source_sync_at: Option<Instant> = None;
    let mut source_timer_busy_retry = false;
    let mut published_cursor_revision: Option<u64> = None;
    let mut last_full_scan_at_ms: Option<i64> = None;
    let mut anchor_keys: Option<(String, String)> = None;
    let mut rollover_history_pending = false;
    let mut rollover_retry_at: Option<Instant> = None;

    loop {
        tokio::select! {
            outcome = worker.outcomes.recv() => {
                let Some(outcome) = outcome else {
                    return Err(String::from("tick worker stopped unexpectedly"));
                };
                let next_execution = tick_scheduler.finish(outcome.input_replay_used);
                published_cursor_revision = outcome.published_cursor_revision;
                anchor_keys = outcome.anchor_keys.clone();
                if outcome.posted {
                    if outcome.used_full_scan {
                        last_full_scan_at_ms = Some(now_ms());
                    }
                    if outcome.request.includes_interval
                        && let Some(today_key) = interval_today_key.clone()
                    {
                        history_schedule.finish(today_key);
                    }
                } else if !outcome.input_changed {
                    watch_scheduler.note_tick_failure();
                }
                if let Some(error) = outcome.error.as_deref() {
                    log_tick_failure(&outcome.request.reason, error);
                }
                if !outcome.input_changed {
                    if outcome.rollover_detected && config.history_enabled {
                        rollover_history_pending = true;
                    }
                    settle_rollover_history(
                        &mut rollover_history_pending,
                        &mut rollover_retry_at,
                        outcome.include_history,
                        outcome.history_scan_succeeded,
                        outcome.request.rollover_history_retry,
                        outcome.posted,
                    );
                }
                if !outcome.failed_source_clients.is_empty() {
                    for client in outcome.failed_source_clients {
                        source_queue.restore(&outcome.consumed_source_clients, &client);
                    }
                    let now = now_ms();
                    source_sync_at = arm_source_timer(&source_queue, &throttle, now);
                    source_timer_busy_retry = false;
                }
                if outcome.request.includes_interval {
                    interval_today_key = None;
                    next_interval_at = Some(timer_at(config.interval_ms.max(1000.0) as u64));
                }
                if outcome.posted && outcome.used_full_scan {
                    refresh_watch(&mut watch, &mut watched_directory_key, &mut preferred_polling, &ctx).await;
                }
                if let Some(mut execution) = next_execution {
                    acknowledge_force_sync(&mut execution.request, &mut source_queue);
                    if worker.sender.send(execution).is_err() {
                        return Err(String::from("tick worker stopped unexpectedly"));
                    }
                }
            }
            _ = wait_until(next_interval_at) => {
                next_interval_at = None;
                let now = now_ms();
                let full_scan_due = match full_scan_due_keys(anchor_keys.as_ref(), last_full_scan_at_ms, now) {
                    Ok(due) => due,
                    Err(error) => {
                        eprintln!("Token Monitor agent tick failed: {error}");
                        next_interval_at = Some(timer_at(config.interval_ms.max(1000.0) as u64));
                        continue;
                    }
                };
                let previous_history_day = history_schedule.last_day_key().map(str::to_string);
                match history_schedule.plan(now, config.history_interval_ms, config.history_enabled) {
                    Ok((include_history, today_key)) => {
                        if config.history_enabled
                            && previous_history_day.as_deref().is_some_and(|previous| previous != today_key)
                        {
                            rollover_history_pending = true;
                        }
                        interval_today_key = Some(today_key.to_string());
                        let mut request = TickRequest::new("interval");
                        request.today_only = !full_scan_due;
                        request.force_history = include_history || rollover_history_pending;
                        request.includes_interval = true;
                        submit_tick(&mut tick_scheduler, &worker, &mut source_queue, request);
                    }
                    Err(error) => {
                        eprintln!("Token Monitor agent tick failed: {error}");
                        next_interval_at = Some(timer_at(config.interval_ms.max(1000.0) as u64));
                    }
                }
            }
            batch = next_watch_batch(&mut watch) => {
                let Some((events, errors)) = batch else {
                    eprintln!("Token Monitor agent watcher stopped; using interval scans only");
                    close_active_watch(&mut watch).await;
                    watched_directory_key = None;
                    continue;
                };
                let descriptor_code = errors.iter().find_map(|error| error.descriptor_code);
                for error in errors {
                    eprintln!("Token Monitor agent watcher error: {}", error.message);
                }
                let Some(active) = watch.as_ref() else { continue };
                let mono_now = mono_clock.now_ms();
                let mut ready = Vec::new();
                for event in events {
                    ready.extend(stability.observe(event, mono_now));
                }
                if let Some(delay) = schedule_stable_events(
                    ready,
                    &active.setup,
                    &ctx,
                    &mut watch_scheduler,
                    &mut source_queue,
                    mono_now,
                    tick_scheduler.is_busy(),
                ) {
                    debounce_at = Some(timer_at(delay));
                }
                stability_at = stability.next_delay_ms(mono_now).map(|delay| timer_at(delay.max(0) as u64));
                if descriptor_code.is_some()
                    && !active.setup.use_polling
                    && !crate::watchpolicy::watch_polling_forbidden(ctx.env)
                {
                    println!(
                        "Native file events unavailable ({}); falling back to 2s polling",
                        descriptor_code.unwrap_or("ENOSPC")
                    );
                    preferred_polling = true;
                    watched_directory_key = None;
                    refresh_watch(
                        &mut watch,
                        &mut watched_directory_key,
                        &mut preferred_polling,
                        &ctx,
                    )
                    .await;
                }
            }
            _ = wait_until(stability_at) => {
                stability_at = None;
                if watch.is_none() { continue }
                let mono_now = mono_clock.now_ms();
                let (ready, errors) = stability.process_due(mono_now, file_size);
                for error in errors {
                    eprintln!("Token Monitor agent write-stability check failed: {error}");
                }
                let active = watch.as_ref().expect("watch checked above");
                if let Some(delay) = schedule_stable_events(
                    ready,
                    &active.setup,
                    &ctx,
                    &mut watch_scheduler,
                    &mut source_queue,
                    mono_now,
                    tick_scheduler.is_busy(),
                ) {
                    debounce_at = Some(timer_at(delay));
                }
                stability_at = stability.next_delay_ms(mono_now).map(|delay| timer_at(delay.max(0) as u64));
            }
            _ = wait_until(debounce_at) => {
                debounce_at = None;
                match watch_scheduler.fire(tick_scheduler.is_busy()) {
                    WatchFire::Rearm { delay_ms } => debounce_at = Some(timer_at(delay_ms)),
                    WatchFire::Fire { target_clients } => {
                        let wall_now = now_ms();
                        let due_sources = source_queue.take_due(&throttle, wall_now);
                        source_sync_at = arm_source_timer(&source_queue, &throttle, wall_now);
                        source_timer_busy_retry = false;
                        let mut request = TickRequest::new("watch");
                        request.today_only = true;
                        request.target_clients = target_clients;
                        request.force_history = rollover_history_pending && config.history_enabled;
                        if !due_sources.is_empty() {
                            request.source_self_sync = Some(SelfSyncSelection::Clients(due_sources));
                        }
                        submit_tick(&mut tick_scheduler, &worker, &mut source_queue, request);
                    }
                }
            }
            _ = wait_until(rollover_retry_at) => {
                rollover_retry_at = None;
                if !rollover_history_pending {
                    continue;
                }
                let mut request = TickRequest::new("history-rollover-retry");
                request.today_only = true;
                request.force_history = true;
                request.rollover_history_retry = true;
                submit_tick(&mut tick_scheduler, &worker, &mut source_queue, request);
            }
            _ = wait_until(source_sync_at) => {
                let now = now_ms();
                if tick_scheduler.is_busy() && !source_timer_busy_retry {
                    source_sync_at = Some(timer_at(config.watch_debounce_ms.max(1.0) as u64));
                    source_timer_busy_retry = true;
                    continue;
                }
                if source_timer_busy_retry {
                    source_timer_busy_retry = false;
                    source_sync_at = arm_source_timer(&source_queue, &throttle, now)
                        .or(Some(timer_at(1)));
                    continue;
                }
                let due = source_queue.take_due(&throttle, now);
                source_sync_at = arm_source_timer(&source_queue, &throttle, now);
                if due.is_empty() {
                    continue;
                }
                let mut request = TickRequest::new("source-sync");
                request.today_only = true;
                request.target_clients = due.clone();
                request.source_self_sync = Some(SelfSyncSelection::Clients(due));
                submit_tick(&mut tick_scheduler, &worker, &mut source_queue, request);
            }
            _ = cursor_restore_rx.recv() => {
                source_queue.restore(&[String::from("cursor")], "cursor");
                let now = now_ms();
                source_sync_at = arm_source_timer(&source_queue, &throttle, now);
                source_timer_busy_retry = false;
            }
            publication = cursor_notify_rx.recv() => {
                let Some(changed) = publication else { continue };
                let unpublished = cursor_source
                    .as_ref()
                    .is_some_and(|source| Some(source.snapshot_revision()) != published_cursor_revision);
                let mut request = TickRequest::new("cursor-cache");
                if changed || unpublished {
                    request.today_only = false;
                    request.force_history = true;
                } else {
                    request.today_only = true;
                    request.target_clients = vec![String::from("cursor")];
                    request.force_history = rollover_history_pending && config.history_enabled;
                }
                request.cursor_snapshot_refresh = true;
                submit_tick(&mut tick_scheduler, &worker, &mut source_queue, request);
            }
            _ = shutdown_signal() => {
                if let Some(source) = &cursor_source {
                    source.stop();
                    source.when_idle().await;
                }
                worker.task.abort();
                close_active_watch(&mut watch).await;
                println!("Token Monitor agent stopped");
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watchruntime::WatchEventKind;
    use crate::watchsetup::{WATCH_POLLING_ENTRY_LIMIT, WatchSetupOutcome, plan_watch_setup};

    fn setup_for(clients: &str, home: &Path) -> Box<WatchSetup> {
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let outcome = plan_watch_setup(
            clients,
            &env,
            &home.to_string_lossy(),
            if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            },
            true,
            false,
            WATCH_POLLING_ENTRY_LIMIT,
        )
        .unwrap();
        let WatchSetupOutcome::Ready(setup) = outcome else {
            panic!("expected ready watch setup");
        };
        setup
    }

    fn test_context<'a>(
        config: &'a AgentConfig,
        env: &'a HashMap<String, String>,
        data_dir: &'a Path,
        home: &'a str,
        platform: &'a str,
    ) -> RuntimeContext<'a> {
        RuntimeContext {
            config,
            env,
            data_dir,
            hostname: "test-host",
            home,
            platform,
        }
    }

    fn lane_context(day: &str) -> CursorSnapshotContext {
        CursorSnapshotContext {
            day: day.to_string(),
            pricing: String::from("pricing-test"),
            calendar: String::from("UTC|gregory"),
        }
    }

    fn lane_read(tokens: i64) -> crate::cursorsnapshot::CursorSnapshotRead {
        crate::cursorsnapshot::CursorSnapshotRead {
            today: serde_json::json!({ "entries": [{ "totalTokens": tokens }] }),
            month: serde_json::json!({ "entries": [] }),
            all_time: serde_json::json!({ "entries": [] }),
            graph: serde_json::Value::Null,
            days: None,
            graph_failed: false,
        }
    }

    #[tokio::test]
    async fn cursor_prepare_waits_for_context_and_snapshot_refresh_skips_sync() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let reads = Arc::new(AtomicUsize::new(0));
        let syncs = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let syncs_fn = syncs.clone();
        let source = CursorUsageSource::new(
            lane_context("2026-11-27"),
            Arc::new(move |_, _| {
                let reads = reads_fn.clone();
                Box::pin(async move {
                    reads.fetch_add(1, Ordering::SeqCst);
                    Ok(lane_read(1))
                })
            }),
            Arc::new(move |_| {
                let syncs = syncs_fn.clone();
                Box::pin(async move {
                    syncs.fetch_add(1, Ordering::SeqCst);
                    true
                })
            }),
            Arc::new(|_, _| {}),
            Arc::new(|_| {}),
            Arc::new(|| {}),
        );
        prepare_cursor_lane(
            Some(&source),
            Some(lane_context("2026-11-28")),
            CursorLaneSync::Skip,
        )
        .await
        .unwrap();
        source.when_idle().await;
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(syncs.load(Ordering::SeqCst), 0);
        assert!(source.context_matches(&lane_context("2026-11-28")));
    }

    #[tokio::test]
    async fn cursor_prepare_normal_tick_refreshes_sync_after_context_fence() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let syncs = Arc::new(AtomicUsize::new(0));
        let syncs_fn = syncs.clone();
        let source = CursorUsageSource::new(
            lane_context("2026-11-27"),
            Arc::new(|_, _| Box::pin(async { Ok(lane_read(1)) })),
            Arc::new(move |_| {
                let syncs = syncs_fn.clone();
                Box::pin(async move {
                    syncs.fetch_add(1, Ordering::SeqCst);
                    true
                })
            }),
            Arc::new(|_, _| {}),
            Arc::new(|_| {}),
            Arc::new(|| {}),
        );
        prepare_cursor_lane(
            Some(&source),
            Some(lane_context("2026-11-28")),
            CursorLaneSync::Ordinary,
        )
        .await
        .unwrap();
        source.when_idle().await;
        assert_eq!(syncs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stable_events_feed_usage_debounce_and_source_queue() {
        let base = std::env::temp_dir().join(format!("tm-continuous-flow-{}", std::process::id()));
        let home = base.join("home");
        let antigravity = home.join(".gemini/antigravity");
        std::fs::create_dir_all(&antigravity).unwrap();
        let setup = setup_for("antigravity", &home);
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let config = crate::config::config_from(&[], &HashMap::new(), "test-device");
        let data_dir = base.join("data");
        let home_text = home.to_string_lossy().into_owned();
        let ctx = test_context(&config, &env, &data_dir, &home_text, platform);
        let mut scheduler = WatchScheduler::new(1500.0, WATCH_MAX_WAIT_MS);
        let mut queue = SourceSyncQueue::default();
        let state_file = antigravity
            .join("brain/state.db")
            .to_string_lossy()
            .into_owned();
        let delay = schedule_stable_events(
            vec![WatchEvent {
                kind: WatchEventKind::Change,
                path: state_file,
                unlinked_exporter: None,
            }],
            &setup,
            &ctx,
            &mut scheduler,
            &mut queue,
            1_000,
            false,
        );
        assert_eq!(delay, Some(1500));
        assert!(!queue.is_empty());
        assert!(matches!(scheduler.fire(false), WatchFire::Fire { .. }));

        let mut scheduler = WatchScheduler::new(1500.0, WATCH_MAX_WAIT_MS);
        let mut queue = SourceSyncQueue::default();
        let shm = antigravity
            .join("brain/state.db-shm")
            .to_string_lossy()
            .into_owned();
        let delay = schedule_stable_events(
            vec![WatchEvent {
                kind: WatchEventKind::Change,
                path: shm,
                unlinked_exporter: None,
            }],
            &setup,
            &ctx,
            &mut scheduler,
            &mut queue,
            1_000,
            false,
        );
        assert_eq!(delay, None);
        assert!(queue.is_empty());

        let mut scheduler = WatchScheduler::new(1500.0, WATCH_MAX_WAIT_MS);
        let mut queue = SourceSyncQueue::default();
        let summary = antigravity
            .join("conversation_summaries.db")
            .to_string_lossy()
            .into_owned();
        let delay = schedule_stable_events(
            vec![WatchEvent {
                kind: WatchEventKind::Change,
                path: summary,
                unlinked_exporter: None,
            }],
            &setup,
            &ctx,
            &mut scheduler,
            &mut queue,
            1_000,
            false,
        );
        assert_eq!(delay, Some(1500));
        assert!(queue.is_empty());
        let _ = std::fs::remove_dir_all(base);
    }
    #[test]
    fn full_scan_cadence_requires_anchor_calendar_and_fresh_full_scan() {
        let now = crate::runtime::now_ms();
        let today = crate::scan::local_today_key(now).unwrap();
        let calendar = crate::scan::collection_calendar_key(now).unwrap();
        assert!(full_scan_due_keys(None, Some(now), now).unwrap());
        let keys = (today, calendar);
        assert!(!full_scan_due_keys(Some(&keys), Some(now - 1000), now).unwrap());
        assert!(full_scan_due_keys(Some(&keys), None, now).unwrap());
        assert!(full_scan_due_keys(Some(&keys), Some(now - FULL_SCAN_INTERVAL_MS), now).unwrap());
        let rolled = (String::from("2000-01-01"), keys.1.clone());
        assert!(full_scan_due_keys(Some(&rolled), Some(now), now).unwrap());
    }
    #[test]
    fn rollover_history_retry_is_single_shot() {
        let mut pending = true;
        let mut retry_at = None;
        settle_rollover_history(&mut pending, &mut retry_at, true, false, false, true);
        assert!(pending);
        assert!(retry_at.is_some());
        settle_rollover_history(&mut pending, &mut retry_at, true, true, false, true);
        assert!(!pending);
        assert!(retry_at.is_none());

        let mut pending = true;
        let mut retry_at = None;
        settle_rollover_history(&mut pending, &mut retry_at, true, false, true, false);
        assert!(!pending);
        assert!(retry_at.is_none());
    }
}
