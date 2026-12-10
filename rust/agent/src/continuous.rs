use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use crate::collect::{CollectionState, PRICING_CHANGED_DURING_SCAN, SOURCES_CHANGED_DURING_SCAN};
use crate::config::AgentConfig;
use crate::cursorcache::{CursorCacheReadInput, read_cursor_cache_snapshot};
use crate::cursorintegration::CursorIntegrationState;
use crate::cursorsnapshot::{CursorSnapshot, CursorSnapshotContext};
use crate::cursorusagesource::{CursorUsageSource, FailureCallback, MinIntervalMs, RefreshOptions};
use crate::runtime::now_ms;
use crate::seed::seed_agent_clients;
use crate::selfsync::{SourceSyncQueue, maybe_sync_antigravity_source_event};
use crate::tickschedule::{
    SelfSyncSelection, TickExecution, TickRequest, TickRunScheduler, TickSubmit,
    merge_self_sync_selection, self_sync_clients, self_sync_selected,
};
use crate::titlesync::AgentTitleSync;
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

/// Process signal or the host's own request, whichever comes first. The token
/// is only awaited here, never cancelled, so an embedding host that handles
/// signals itself can cancel it while a standalone agent never does.
async fn stop_requested(stop: &crate::cancellation::CancellationToken) {
    tokio::select! {
        _ = shutdown_signal() => {}
        _ = stop.cancelled() => {}
    }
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
    device_runtime: crate::deviceruntime::DeviceRuntime,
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

fn handle_cursor_publication(
    changed: bool,
    publication: &crate::cursorusagesource::CursorChangePublication,
    integration: &CursorIntegrationState,
    changed_notify: &tokio::sync::mpsc::UnboundedSender<bool>,
) {
    let adopted =
        integration.adopt_trusted_snapshot(publication.revision, publication.usage_key.as_deref());
    if integration.restart_read_active() {
        return;
    }
    let _ = changed_notify.send(changed && !adopted);
}

fn build_cursor_source(
    ctx: &RuntimeContext<'_>,
    throttle: crate::selfsync::SelfSyncThrottle,
    changed_notify: tokio::sync::mpsc::UnboundedSender<bool>,
    integration: Arc<CursorIntegrationState>,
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
                    on_failure: &request.on_failure,
                },
            )
            .await
        }) as crate::cursorusagesource::BoxedFuture<_>
    });
    let context = current_cursor_context(ctx.env)?;
    Some(CursorUsageSource::new_with_lifecycle(
        context,
        read,
        sync,
        Arc::new(move |changed, publication| {
            handle_cursor_publication(changed, &publication, &integration, &changed_notify);
        }),
        Arc::new(|error| eprintln!("cursor cache scan failed: {error}")),
        lifecycle,
    ))
}

#[derive(Clone)]
enum CursorLaneSync {
    Skip,
    Ordinary,
    Force,
    Source { min_interval_ms: MinIntervalMs },
}

#[derive(Clone)]
struct CursorLanePlan {
    sync: CursorLaneSync,
    on_failure: Option<FailureCallback>,
}

fn settle_rollover_history(
    pending: &mut bool,
    retry_at: &mut Option<Instant>,
    include_history: bool,
    history_scan_succeeded: bool,
    retry_attempt: bool,
) {
    if !*pending || !include_history {
        return;
    }
    if history_scan_succeeded || retry_attempt {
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
    lane_plan: CursorLanePlan,
) {
    let (Some(source), Some(context)) = (source, context) else {
        return;
    };
    let (force, source_sync, min_interval_ms) = match lane_plan.sync {
        CursorLaneSync::Skip => return,
        CursorLaneSync::Ordinary => (false, false, MinIntervalMs::Fixed(300_000)),
        CursorLaneSync::Force => (true, false, MinIntervalMs::Fixed(0)),
        CursorLaneSync::Source { min_interval_ms } => (false, true, min_interval_ms),
    };
    drop(source.refresh(RefreshOptions {
        context: Some(context),
        force,
        source: source_sync,
        min_interval_ms,
        on_failure: lane_plan.on_failure,
        ..RefreshOptions::default()
    }));
}

struct CursorPreScan {
    snapshot: Option<CursorSnapshot>,
    unpublished: bool,
}

/// `runTick`'s Cursor pre-scan: fence context, wait for the restart cache read,
/// queue the non-blocking lane refresh, then decide whether this tick must be
/// upgraded. The snapshot is captured before queueing because the JS lane only
/// starts on a later microtask; letting Rust's spawned lane publish first would
/// make this tick use a newer snapshot than the JS collector would.
async fn prepare_cursor_run_tick(
    source: Option<&CursorUsageSource>,
    env: &HashMap<String, String>,
    lane_plan: CursorLanePlan,
    integration: &Arc<CursorIntegrationState>,
) -> Result<CursorPreScan, String> {
    prepare_cursor_run_tick_for_context(source, current_cursor_context(env), lane_plan, integration)
        .await
}

async fn prepare_cursor_run_tick_for_context(
    source: Option<&CursorUsageSource>,
    context: Option<CursorSnapshotContext>,
    lane_plan: CursorLanePlan,
    integration: &Arc<CursorIntegrationState>,
) -> Result<CursorPreScan, String> {
    fence_cursor_lane_context(source, context.as_ref()).await?;
    if let (Some(source), Some(context)) = (source, context.as_ref())
        && let Some(guard) =
            CursorIntegrationState::begin_restart_read(integration, source.snapshot_revision())
    {
        // Restart-read failure is deliberately swallowed. Revision zero then
        // remains unpublished below, so this tick degrades to full+history
        // and the next tick naturally retries the read.
        let _ = source.read_cache(context.clone()).await;
        drop(guard);
    }
    let snapshot = source.map(CursorUsageSource::snapshot);
    let unpublished = snapshot
        .as_ref()
        .is_some_and(|snapshot| integration.is_unpublished(snapshot.revision));
    queue_cursor_lane_refresh(source, context.clone(), lane_plan);
    Ok(CursorPreScan {
        snapshot,
        unpublished,
    })
}

/// `performTick`'s context/publication fence. The first scan in a runTick uses
/// the pinned pre-refresh snapshot when no fresh context wait was necessary;
/// later input replays pass no pin and therefore observe whatever complete
/// snapshot the lane has published by then, as the JS collector does.
async fn cursor_scan_input(
    source: Option<&CursorUsageSource>,
    env: &HashMap<String, String>,
    integration: &CursorIntegrationState,
    pinned_snapshot: Option<CursorSnapshot>,
) -> Result<(Option<CursorSnapshot>, bool), String> {
    let context = current_cursor_context(env);
    let needs_context_wait = matches!(
        (source, context.as_ref()),
        (Some(source), Some(context)) if !source.context_matches(context)
    );
    fence_cursor_lane_context(source, context.as_ref()).await?;
    let snapshot = if needs_context_wait {
        source.map(CursorUsageSource::snapshot)
    } else {
        pinned_snapshot.or_else(|| source.map(CursorUsageSource::snapshot))
    };
    let unpublished = snapshot
        .as_ref()
        .is_some_and(|snapshot| integration.is_unpublished(snapshot.revision));
    Ok((snapshot, unpublished))
}

#[allow(clippy::too_many_arguments)]
async fn scan_once_and_post(
    ctx: &RuntimeContext<'_>,
    state: &mut CollectionState,
    cursor_source: Option<&CursorUsageSource>,
    request: &TickRequest,
    pinned_snapshot: Option<CursorSnapshot>,
) -> Result<bool, String> {
    let (snapshot, cursor_unpublished) = cursor_scan_input(
        cursor_source,
        ctx.env,
        &state.cursor_integration,
        pinned_snapshot,
    )
    .await?;
    let force_history = request.force_history || cursor_unpublished;
    let use_warm_today_scan = request.today_only && !cursor_unpublished;
    let run = if use_warm_today_scan {
        crate::collect::collect_watch_usage_run_with_cursor_and_history(
            ctx.config,
            ctx.env,
            ctx.data_dir,
            ctx.hostname,
            &request.target_clients,
            force_history,
            state,
            snapshot.as_ref(),
        )
        .await?
    } else {
        crate::collect::collect_raw_usage_run_with_cursor(
            ctx.config,
            ctx.env,
            ctx.data_dir,
            ctx.hostname,
            force_history,
            state,
            snapshot.as_ref(),
        )
        .await?
    };
    let revision = snapshot.as_ref().map(|snapshot| snapshot.revision);
    let used_full_scan = run.used_full_scan;
    if state.session_archive.is_none() {
        state.session_archive = Some(
            crate::sessionarchiveruntime::SessionUsageArchiveRuntime::new(
                ctx.config,
                ctx.data_dir,
                ctx.env,
                ctx.home,
                ctx.platform,
                cursor_source,
            ),
        );
    }
    let summary = state
        .session_archive
        .as_ref()
        .expect("session archive runtime initialized above")
        .transform_summary(run.summary, now_ms())?;
    crate::collect::capture_transformed_daily_live(ctx.config, ctx.data_dir, state, &summary);
    ctx.device_runtime
        .publisher()
        .update_usage(summary, &request.reason)?;
    if let Some(revision) = revision {
        state.cursor_integration.publish(revision);
    }
    Ok(used_full_scan)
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
    device_runtime: crate::deviceruntime::DeviceRuntime,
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
            device_runtime: self.device_runtime.clone(),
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
        return CursorLaneSync::Force;
    }
    if self_sync_selected(request.source_self_sync.as_ref(), "cursor")
        || self_sync_selected(request.acknowledged_source_sync.as_ref(), "cursor")
    {
        let throttle = state.self_sync_throttle.clone();
        return CursorLaneSync::Source {
            min_interval_ms: MinIntervalMs::Dynamic(Arc::new(move || {
                throttle.source_floor_ms("cursor")
            })),
        };
    }
    CursorLaneSync::Ordinary
}

fn lane_plan_for_tick(
    request: &TickRequest,
    state: &CollectionState,
    cursor_restore: &tokio::sync::mpsc::UnboundedSender<()>,
) -> CursorLanePlan {
    let consumed = merge_self_sync_selection(
        request.source_self_sync.clone(),
        request.acknowledged_source_sync.clone(),
    );
    let on_failure = if self_sync_selected(consumed.as_ref(), "cursor") {
        let restore = cursor_restore.clone();
        Some(Arc::new(move |_| {
            let _ = restore.send(());
        }) as FailureCallback)
    } else {
        None
    };
    CursorLanePlan {
        sync: lane_sync_for_tick(request, state),
        on_failure,
    }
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

async fn execute_tick(
    ctx: &RuntimeContext<'_>,
    state: &mut CollectionState,
    cursor_source: Option<&CursorUsageSource>,
    execution: TickExecution,
    cursor_restore: &tokio::sync::mpsc::UnboundedSender<()>,
) -> TickOutcome {
    let mut request = execution.request;
    let consumed_selection = merge_self_sync_selection(
        request.source_self_sync.clone(),
        request.acknowledged_source_sync.clone(),
    );
    let consumed_source_clients = self_sync_clients(consumed_selection.as_ref());
    let mut failed_source_clients = Vec::new();
    let mut input_replay_allowed = execution.input_replay_allowed;
    let mut input_replay_used = false;

    let lane_plan = lane_plan_for_tick(&request, state, cursor_restore);
    let pre_scan =
        prepare_cursor_run_tick(cursor_source, ctx.env, lane_plan, &state.cursor_integration).await;

    let result = match pre_scan {
        Err(error) => Err(error),
        Ok(pre_scan) => {
            if pre_scan.unpublished {
                request.today_only = false;
                request.target_clients.clear();
                request.force_history = true;
            }
            if self_sync_selected(request.source_self_sync.as_ref(), "antigravity")
                && sync_antigravity_for_tick(ctx, state).await
            {
                failed_source_clients.push(String::from("antigravity"));
            }
            let mut pinned_snapshot = pre_scan.snapshot;
            loop {
                let result =
                    scan_once_and_post(ctx, state, cursor_source, &request, pinned_snapshot.take())
                        .await;
                match result {
                    Err(error) if scan_inputs_changed(&error) && input_replay_allowed => {
                        input_replay_used = true;
                        input_replay_allowed = false;
                        request = request.input_replay();
                    }
                    result => break result,
                }
            }
        }
    };

    let mut outcome = TickOutcome {
        request: request.clone(),
        posted: false,
        input_changed: false,
        input_replay_used,
        used_full_scan: !request.today_only,
        include_history: state.last_include_history,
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
        Ok(used_full_scan) => {
            outcome.posted = true;
            outcome.used_full_scan = used_full_scan;
            outcome.anchor_keys = state
                .usage_anchor
                .as_ref()
                .map(|anchor| (anchor.date_key.clone(), anchor.calendar_key.clone()));
        }
        Err(error) if scan_inputs_changed(&error) => {
            outcome.input_changed = true;
        }
        Err(error) => {
            outcome.error = Some(error);
        }
    }
    outcome.include_history = state.last_include_history;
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
    cursor_restore: tokio::sync::mpsc::UnboundedSender<()>,
) -> TickWorker {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<TickExecution>();
    let (outcome_sender, outcomes) = tokio::sync::mpsc::unbounded_channel::<TickOutcome>();
    let task = tokio::spawn(async move {
        while let Some(execution) = receiver.recv().await {
            let ctx = owned.borrowed();
            let outcome = execute_tick(
                &ctx,
                &mut state,
                cursor_source.as_ref(),
                execution,
                &cursor_restore,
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

/// Continuous headless runtime. Collection ticks live in a dedicated serial
/// worker; the event actor below remains responsive while a scan is in flight,
/// which is what makes the JS collector's re-arm/coalescing distinction real.
/// Network publication is a separate ordered lane shared by usage and limits,
/// so delivery latency no longer stretches or reorders collection ticks.
pub async fn run_continuous(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    home: &str,
    platform: &str,
) -> Result<(), String> {
    run_continuous_until(
        config,
        env,
        data_dir,
        hostname,
        home,
        platform,
        &crate::cancellation::CancellationToken::default(),
    )
    .await
}

/// `run_continuous` for a host that owns process signals: besides SIGINT,
/// SIGTERM and SIGHUP the loop also stops when `stop` is cancelled, so the host
/// decides the order in which its parts wind down.
pub async fn run_continuous_until(
    config: &AgentConfig,
    env: &HashMap<String, String>,
    data_dir: &Path,
    hostname: &str,
    home: &str,
    platform: &str,
    stop: &crate::cancellation::CancellationToken,
) -> Result<(), String> {
    let title_sync = Arc::new(AgentTitleSync::new(data_dir));
    if !config.dry_run {
        let authorization =
            (!config.secret.is_empty()).then(|| format!("Bearer {}", config.secret));
        title_sync
            .negotiate(
                &config.hub_url,
                &config.device_id,
                authorization.as_deref(),
                config.sync_session_titles,
            )
            .await;
    }
    let limits_config = crate::limitsdriver::config_from_agent(
        config.limits_enabled,
        &config.limit_providers,
        &config.limits_refresh_mode,
        config.limits_refresh_ms,
    );
    let post_sink = crate::delivery::spawn_ordered_sink(config, Some(title_sync.clone()), None);
    let device_runtime = crate::deviceruntime::DeviceRuntime::start_with_env(
        crate::deviceruntime::headless_envelope(config),
        limits_config,
        Some(post_sink),
        env.clone(),
    );
    let ctx = RuntimeContext {
        config,
        env,
        data_dir,
        hostname,
        home,
        platform,
        device_runtime,
    };
    let (mut watch, mut watched_directory_key, mut preferred_polling) = start_watch(&ctx).await;
    let startup_now_ms = now_ms();
    let mut worker_config = config.clone();
    if let Ok(seeded_clients) = seed_agent_clients(&config.clients, data_dir, !config.dry_run) {
        worker_config.clients = seeded_clients;
    }
    let warm_anchor = if !config.once && !config.dry_run {
        crate::collect::trusted_usage_anchor(
            data_dir,
            &worker_config.clients,
            &config.all_time_since,
            config.projects_enabled,
            env,
            startup_now_ms,
        )
    } else {
        None
    };
    let initial_last_full_scan_at_ms = warm_anchor
        .as_ref()
        .and_then(|anchor| (anchor.captured_at_ms > 0).then_some(anchor.captured_at_ms));
    let initial_anchor_keys = warm_anchor
        .as_ref()
        .map(|anchor| (anchor.date_key.clone(), anchor.calendar_key.clone()));
    let cursor_integration = Arc::new(CursorIntegrationState::new(
        warm_anchor
            .as_ref()
            .and_then(|anchor| anchor.cursor_snapshot_key.clone()),
    ));
    let mut state = CollectionState {
        usage_anchor: warm_anchor,
        cursor_integration: cursor_integration.clone(),
        ..CollectionState::default()
    };
    let throttle = state.self_sync_throttle.clone();
    let (cursor_notify, mut cursor_notify_rx) = tokio::sync::mpsc::unbounded_channel();
    let (cursor_restore_tx, mut cursor_restore_rx) = tokio::sync::mpsc::unbounded_channel();
    let cursor_source = build_cursor_source(
        &ctx,
        throttle.clone(),
        cursor_notify.clone(),
        cursor_integration.clone(),
    );
    // collector.js:3800: opt-in write-side observer. Headless options never
    // set codexDotsEnabled/codexLocalUsageEnabled, so the gate reduces to
    // `clients has codex && TOKEN_MONITOR_CODEX_LOCAL_USAGE === '1'`.
    let (codex_usage_notify, mut codex_usage_notify_rx) = tokio::sync::mpsc::unbounded_channel();
    let codex_local_source = if worker_config
        .clients
        .split(',')
        .any(|c| c.trim() == "codex")
        && env
            .get("TOKEN_MONITOR_CODEX_LOCAL_USAGE")
            .map(String::as_str)
            == Some("1")
    {
        let store = std::sync::Arc::new(std::sync::Mutex::new(
            crate::codexlocalusage::LocalUsageStore::new(crate::codexlocalusage::database_path(
                data_dir,
            )),
        ));
        let env_for_auth = env.clone();
        let platform_for_probe = platform.to_string();
        let app_version = crate::hostmeta::app_version().to_string();
        let deps = crate::codexlocalsource::SourceDeps {
            read_auth: Box::new(move || {
                crate::codexlocalsource::production_read_auth(&env_for_auth)
            }),
            find_executors: Box::new(move || {
                let platform = platform_for_probe.clone();
                Box::pin(async move { crate::codexlocalexec::local_executor_ids(&platform).await })
            }),
            should_yield: Box::new(|| false),
            pid_alive: Box::new(crate::codexlocalsource::production_pid_alive),
            now_ms: Box::new(crate::codexlocalsource::now_ms_wall),
            poll_ms: 5000,
            idle_poll_ms: 30000,
            request_timeout_ms: 15000,
            connect_url: String::from(crate::codexlocalsource::APP_SERVER_URL),
            app_version,
        };
        let notify = codex_usage_notify.clone();
        Some(crate::codexlocalsource::start(
            store,
            true,
            std::sync::Arc::new(move || {
                let _ = notify.send(());
            }),
            deps,
        ))
    } else {
        None
    };
    state.session_archive = Some(
        crate::sessionarchiveruntime::SessionUsageArchiveRuntime::new(
            config,
            data_dir,
            env,
            home,
            platform,
            cursor_source.as_ref(),
        ),
    );
    crate::collect::initialize_runtime_input_revisions(
        &mut state,
        &worker_config.clients,
        env,
        home,
    )?;
    let session_archive = state.session_archive.clone();
    let owned = OwnedRuntimeContext {
        config: worker_config,
        env: env.clone(),
        data_dir: data_dir.to_path_buf(),
        hostname: hostname.to_string(),
        home: home.to_string(),
        platform: platform.to_string(),
        device_runtime: ctx.device_runtime.clone(),
    };
    let mut worker = spawn_tick_worker(
        owned,
        cursor_source.clone(),
        state,
        cursor_restore_tx.clone(),
    );
    let mut watch_scheduler = WatchScheduler::new(config.watch_debounce_ms, WATCH_MAX_WAIT_MS);
    let mut stability = WriteStability::new(
        WRITE_STABILITY_THRESHOLD_MS,
        WRITE_STABILITY_POLL_INTERVAL_MS,
    );
    let mut source_queue = SourceSyncQueue::default();
    let mut tick_scheduler = TickRunScheduler::default();
    let mono_clock = MonotonicClock::new();
    let mut next_interval_at = Some(Instant::now());
    let mut debounce_at: Option<Instant> = None;
    let mut stability_at: Option<Instant> = None;
    let mut source_sync_at: Option<Instant> = None;
    let mut source_timer_busy_retry = false;
    let mut last_full_scan_at_ms = initial_last_full_scan_at_ms;
    let mut anchor_keys = initial_anchor_keys;
    let mut rollover_history_pending = false;
    let mut rollover_retry_at: Option<Instant> = None;

    loop {
        tokio::select! {
            outcome = worker.outcomes.recv() => {
                let Some(outcome) = outcome else {
                    return Err(String::from("tick worker stopped unexpectedly"));
                };
                let next_execution = tick_scheduler.finish(outcome.input_replay_used);
                anchor_keys = outcome.anchor_keys.clone();
                if outcome.posted {
                    if outcome.used_full_scan {
                        last_full_scan_at_ms = Some(now_ms());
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
                let mut request = TickRequest::new("interval");
                request.today_only = !full_scan_due;
                request.includes_interval = true;
                submit_tick(&mut tick_scheduler, &worker, &mut source_queue, request);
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
                let mut request = TickRequest::new("cursor-cache");
                if changed {
                    request.today_only = false;
                    request.force_history = true;
                } else {
                    request.today_only = true;
                    request.target_clients = vec![String::from("cursor")];
                }
                request.cursor_snapshot_refresh = true;
                submit_tick(&mut tick_scheduler, &worker, &mut source_queue, request);
            }
            publication = codex_usage_notify_rx.recv() => {
                if publication.is_none() { continue }
                // collector.js:3809: scheduleTick('watch:codex-local-usage', ['codex'])
                let mut request = TickRequest::new("watch:codex-local-usage");
                request.today_only = true;
                request.target_clients = vec![String::from("codex")];
                submit_tick(&mut tick_scheduler, &worker, &mut source_queue, request);
            }
            _ = stop_requested(stop) => {
                if let Some(source) = &cursor_source {
                    source.stop();
                    source.when_idle().await;
                }
                if let Some(source) = codex_local_source {
                    source.stop().await;
                }
                worker.task.abort();
                ctx.device_runtime.stop();
                if let Some(runtime) = &session_archive
                    && let Err(error) = runtime.close()
                {
                    eprintln!("[session-archive] close failed: {error}");
                }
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
            device_runtime: crate::deviceruntime::DeviceRuntime::start(
                crate::deviceruntime::headless_envelope(config),
                None,
                None,
            ),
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
    async fn dry_run_post_summary_neither_negotiates_nor_touches_the_title_journal() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let root = std::env::temp_dir().join(format!("tm-dry-run-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hit_count = hits.clone();
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_millis(150);
            while std::time::Instant::now() < deadline {
                if listener.accept().is_ok() {
                    hit_count.fetch_add(1, Ordering::SeqCst);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let env = HashMap::new();
        let mut config = crate::config::config_from(
            &[
                String::from("--hub"),
                format!("http://{address}"),
                String::from("--dry-run"),
            ],
            &env,
            "test-host",
        );
        config.sync_session_titles = true;
        let title_sync = Some(Arc::new(AgentTitleSync::new(&root)));
        let mut uploader = crate::upload::SyncUploader::default();
        crate::delivery::post_summary(
            &title_sync,
            &config,
            &mut uploader,
            serde_json::json!({"deviceId":"d","today":{"sessions":{}},"month":{"sessions":{}},"allTime":{"sessions":{}}}),
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(170)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert!(!root.join("agent-sync-credentials.json").exists());
        assert!(!root.join("agent-sync-credentials.json.locks").exists());
        let _ = std::fs::remove_dir_all(root);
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
                    Ok(crate::cursorusagesource::SyncOutcome::Completed)
                })
            }),
            Arc::new(|_, _| {}),
            Arc::new(|_| {}),
        );
        prepare_cursor_run_tick_for_context(
            Some(&source),
            Some(lane_context("2026-11-28")),
            CursorLanePlan {
                sync: CursorLaneSync::Skip,
                on_failure: None,
            },
            &Arc::new(CursorIntegrationState::default()),
        )
        .await
        .unwrap();
        source.when_idle().await;
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(syncs.load(Ordering::SeqCst), 0);
        assert!(source.context_matches(&lane_context("2026-11-28")));
    }

    fn restart_key_for_read(
        context: &CursorSnapshotContext,
        read: crate::cursorsnapshot::CursorSnapshotRead,
    ) -> String {
        let mut snapshot = CursorSnapshot::empty(context.clone());
        snapshot.publish_read(context, read);
        crate::cursorsnapshot::snapshot_usage_key(&snapshot).unwrap()
    }

    #[tokio::test]
    async fn restart_read_adopts_matching_cache_and_keeps_tick_warm() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let context = lane_context("2026-11-28");
        let trusted_key = restart_key_for_read(&context, lane_read(1));
        let integration = Arc::new(CursorIntegrationState::new(Some(trusted_key)));
        let (changed_notify, mut changed_rx) = tokio::sync::mpsc::unbounded_channel();
        let syncs = Arc::new(AtomicUsize::new(0));
        let syncs_fn = syncs.clone();
        let callback_integration = integration.clone();
        let source = CursorUsageSource::new(
            context.clone(),
            Arc::new(|_, _| Box::pin(async { Ok(lane_read(1)) })),
            Arc::new(move |_| {
                let syncs = syncs_fn.clone();
                Box::pin(async move {
                    syncs.fetch_add(1, Ordering::SeqCst);
                    Ok(crate::cursorusagesource::SyncOutcome::Completed)
                })
            }),
            Arc::new(move |changed, publication| {
                handle_cursor_publication(
                    changed,
                    &publication,
                    &callback_integration,
                    &changed_notify,
                );
            }),
            Arc::new(|_| {}),
        );

        let pre_scan = prepare_cursor_run_tick_for_context(
            Some(&source),
            Some(context),
            CursorLanePlan {
                sync: CursorLaneSync::Ordinary,
                on_failure: None,
            },
            &integration,
        )
        .await
        .unwrap();

        assert!(!pre_scan.unpublished);
        assert_eq!(
            pre_scan.snapshot.as_ref().map(|snapshot| snapshot.revision),
            Some(1)
        );
        assert_eq!(integration.published_revision(), Some(1));
        assert!(
            changed_rx.try_recv().is_err(),
            "the restart-read publication itself stays behind the barrier"
        );
        source.when_idle().await;
        assert_eq!(syncs.load(Ordering::SeqCst), 1);
        assert_eq!(changed_rx.try_recv().ok(), Some(false));
    }

    #[tokio::test]
    async fn adopted_restart_snapshot_leaves_first_warm_tick_today_only() {
        let root =
            std::env::temp_dir().join(format!("tm-restart-warm-tick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let env = HashMap::from([(String::from("HOME"), home.to_string_lossy().into_owned())]);
        let config = crate::config::config_from(
            &[
                String::from("--clients"),
                String::from("cursor"),
                String::from("--dry-run"),
                String::from("--history"),
                String::from("0"),
            ],
            &env,
            "test-host",
        );
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else if cfg!(target_os = "windows") {
            "win32"
        } else {
            "linux"
        };
        let home_str = home.to_string_lossy();
        let mut ctx = test_context(&config, &env, &data_dir, &home_str, platform);
        ctx.device_runtime = crate::deviceruntime::DeviceRuntime::start(
            crate::deviceruntime::headless_envelope(&config),
            None,
            Some(crate::delivery::spawn_ordered_sink(&config, None, None)),
        );
        let context = current_cursor_context(&env).unwrap();
        let trusted_key = restart_key_for_read(&context, lane_read(1));
        let integration = Arc::new(CursorIntegrationState::new(Some(trusted_key.clone())));
        let (changed_notify, _changed_rx) = tokio::sync::mpsc::unbounded_channel();
        let callback_integration = integration.clone();
        let source = CursorUsageSource::new(
            context.clone(),
            Arc::new(|_, _| Box::pin(async { Ok(lane_read(1)) })),
            Arc::new(|_| Box::pin(async { Ok(crate::cursorusagesource::SyncOutcome::Completed) })),
            Arc::new(move |changed, publication| {
                handle_cursor_publication(
                    changed,
                    &publication,
                    &callback_integration,
                    &changed_notify,
                );
            }),
            Arc::new(|_| {}),
        );
        let now = crate::runtime::now_ms();
        let empty = crate::watchdelta::empty_period().unwrap();
        let mut state = CollectionState {
            usage_anchor: Some(crate::collect::UsageAnchor {
                date_key: crate::scan::local_today_key(now).unwrap(),
                calendar_key: crate::scan::collection_calendar_key(now).unwrap(),
                today: empty.clone(),
                month: empty.clone(),
                all_time: empty,
                t3_titles: serde_json::Value::Null,
                catalog_title_sources: serde_json::Value::Null,
                catalog_projects: serde_json::json!({"today":{},"month":{},"allTime":{},"labels":{}}),
                session_identity_version: 1,
                today_partitions: serde_json::Value::Null,
                cursor_snapshot_key: Some(trusted_key),
                native_past_ranges: None,
                daily_session_past_days: None,
                pricing_revision: String::from("test-pricing"),
                source_revision: String::from("test-source"),
                captured_at_ms: now,
                wsl_bundle: None,
                wsl_status: None,
            }),
            cursor_integration: integration.clone(),
            ..CollectionState::default()
        };
        crate::collect::initialize_runtime_input_revisions(
            &mut state,
            &config.clients,
            &env,
            &home.to_string_lossy(),
        )
        .unwrap();
        let mut request = TickRequest::new("interval");
        request.today_only = true;
        let (restore_tx, _restore_rx) = tokio::sync::mpsc::unbounded_channel();
        crate::testprobe::clear();
        let outcome = execute_tick(
            &ctx,
            &mut state,
            Some(&source),
            TickExecution {
                request,
                input_replay_allowed: true,
            },
            &restore_tx,
        )
        .await;

        assert!(outcome.posted, "tick failed: {:?}", outcome.error);
        ctx.device_runtime.publisher().flush().await;
        assert_eq!(
            crate::testprobe::snapshot(),
            vec![
                "transform-summary",
                "capture-transformed-daily-live",
                "post-summary"
            ],
            "continuous ticks must transform, capture the transformed live row, then post"
        );
        assert!(
            !data_dir.join("session-usage-archive.sqlite").exists(),
            "dry-run archive capture must not create SQLite state"
        );
        assert!(
            !outcome.used_full_scan,
            "matching restart cache must not force the warm tick full"
        );
        assert!(outcome.request.today_only);
        assert_eq!(integration.published_revision(), Some(1));
        source.when_idle().await;
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn context_fence_adopts_matching_cache_before_the_tick_fence() {
        let initial_context = lane_context("2026-11-27");
        let context = lane_context("2026-11-28");
        let trusted_key = restart_key_for_read(&context, lane_read(1));
        let integration = Arc::new(CursorIntegrationState::new(Some(trusted_key)));
        let (changed_notify, _changed_rx) = tokio::sync::mpsc::unbounded_channel();
        let callback_integration = integration.clone();
        let source = CursorUsageSource::new(
            initial_context,
            Arc::new(|_, _| Box::pin(async { Ok(lane_read(1)) })),
            Arc::new(|_| Box::pin(async { Ok(crate::cursorusagesource::SyncOutcome::Completed) })),
            Arc::new(move |changed, publication| {
                handle_cursor_publication(
                    changed,
                    &publication,
                    &callback_integration,
                    &changed_notify,
                );
            }),
            Arc::new(|_| {}),
        );

        let pre_scan = prepare_cursor_run_tick_for_context(
            Some(&source),
            Some(context),
            CursorLanePlan {
                sync: CursorLaneSync::Skip,
                on_failure: None,
            },
            &integration,
        )
        .await
        .unwrap();

        assert!(!pre_scan.unpublished);
        assert_eq!(integration.published_revision(), Some(1));
    }

    #[tokio::test]
    async fn restart_read_with_mismatched_key_leaves_tick_unpublished() {
        let context = lane_context("2026-11-28");
        let integration = Arc::new(CursorIntegrationState::new(Some(String::from("other-key"))));
        let (changed_notify, mut changed_rx) = tokio::sync::mpsc::unbounded_channel();
        let callback_integration = integration.clone();
        let source = CursorUsageSource::new(
            context.clone(),
            Arc::new(|_, _| Box::pin(async { Ok(lane_read(1)) })),
            Arc::new(|_| Box::pin(async { Ok(crate::cursorusagesource::SyncOutcome::Completed) })),
            Arc::new(move |changed, publication| {
                handle_cursor_publication(
                    changed,
                    &publication,
                    &callback_integration,
                    &changed_notify,
                );
            }),
            Arc::new(|_| {}),
        );

        let pre_scan = prepare_cursor_run_tick_for_context(
            Some(&source),
            Some(context),
            CursorLanePlan {
                sync: CursorLaneSync::Skip,
                on_failure: None,
            },
            &integration,
        )
        .await
        .unwrap();

        assert!(pre_scan.unpublished);
        assert_eq!(integration.published_revision(), None);
        assert!(changed_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn failed_restart_read_is_retried_by_the_next_prepare() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let context = lane_context("2026-11-28");
        let trusted_key = restart_key_for_read(&context, lane_read(1));
        let integration = Arc::new(CursorIntegrationState::new(Some(trusted_key)));
        let (changed_notify, _changed_rx) = tokio::sync::mpsc::unbounded_channel();
        let callback_integration = integration.clone();
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_fn = reads.clone();
        let source = CursorUsageSource::new(
            context.clone(),
            Arc::new(move |_, _| {
                let reads = reads_fn.clone();
                Box::pin(async move {
                    if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                        Err(String::from("read failed"))
                    } else {
                        Ok(lane_read(1))
                    }
                })
            }),
            Arc::new(|_| Box::pin(async { Ok(crate::cursorusagesource::SyncOutcome::Completed) })),
            Arc::new(move |changed, publication| {
                handle_cursor_publication(
                    changed,
                    &publication,
                    &callback_integration,
                    &changed_notify,
                );
            }),
            Arc::new(|_| {}),
        );
        let plan = CursorLanePlan {
            sync: CursorLaneSync::Skip,
            on_failure: None,
        };

        let first = prepare_cursor_run_tick_for_context(
            Some(&source),
            Some(context.clone()),
            plan.clone(),
            &integration,
        )
        .await
        .unwrap();
        assert!(first.unpublished);
        assert!(!integration.restart_read_active());
        assert_eq!(integration.published_revision(), None);

        let second =
            prepare_cursor_run_tick_for_context(Some(&source), Some(context), plan, &integration)
                .await
                .unwrap();
        assert!(!second.unpublished);
        assert_eq!(integration.published_revision(), Some(1));
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn restart_read_barrier_suppresses_every_publication_notification() {
        let integration = Arc::new(CursorIntegrationState::new(Some(String::from("trusted"))));
        let guard = CursorIntegrationState::begin_restart_read(&integration, 0).unwrap();
        let (changed_notify, mut changed_rx) = tokio::sync::mpsc::unbounded_channel();
        for (changed, key) in [
            (true, Some("trusted")),
            (true, Some("other")),
            (false, Some("other")),
        ] {
            handle_cursor_publication(
                changed,
                &crate::cursorusagesource::CursorChangePublication {
                    revision: 1,
                    usage_key: key.map(str::to_string),
                },
                &integration,
                &changed_notify,
            );
        }
        assert!(changed_rx.try_recv().is_err());
        drop(guard);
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
                    Ok(crate::cursorusagesource::SyncOutcome::Completed)
                })
            }),
            Arc::new(|_, _| {}),
            Arc::new(|_| {}),
        );
        prepare_cursor_run_tick_for_context(
            Some(&source),
            Some(lane_context("2026-11-28")),
            CursorLanePlan {
                sync: CursorLaneSync::Ordinary,
                on_failure: None,
            },
            &Arc::new(CursorIntegrationState::default()),
        )
        .await
        .unwrap();
        source.when_idle().await;
        assert_eq!(syncs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cursor_lane_plan_restores_only_consumed_cursor_source_events() {
        let state = CollectionState::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

        let mut ordinary = TickRequest::new("interval");
        let plan = lane_plan_for_tick(&ordinary, &state, &tx);
        assert!(plan.on_failure.is_none());

        ordinary.source_self_sync = Some(SelfSyncSelection::Clients(vec![String::from("cursor")]));
        let plan = lane_plan_for_tick(&ordinary, &state, &tx);
        let callback = plan.on_failure.expect("consumed cursor event must restore");
        callback("cursor");
        assert!(rx.try_recv().is_ok());

        let mut manual = TickRequest::new("manual");
        manual.force_self_sync = Some(SelfSyncSelection::Clients(vec![String::from("cursor")]));
        let plan = lane_plan_for_tick(&manual, &state, &tx);
        assert!(
            plan.on_failure.is_none(),
            "a bare manual force does not invent a pending event"
        );
        manual.acknowledged_source_sync =
            Some(SelfSyncSelection::Clients(vec![String::from("cursor")]));
        let plan = lane_plan_for_tick(&manual, &state, &tx);
        assert!(
            plan.on_failure.is_some(),
            "a force that consumed a pending cursor event restores it"
        );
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
        settle_rollover_history(&mut pending, &mut retry_at, true, false, false);
        assert!(pending);
        assert!(retry_at.is_some());
        settle_rollover_history(&mut pending, &mut retry_at, true, true, false);
        assert!(!pending);
        assert!(retry_at.is_none());

        let mut pending = true;
        let mut retry_at = None;
        settle_rollover_history(&mut pending, &mut retry_at, true, false, true);
        assert!(!pending);
        assert!(retry_at.is_none());

        let mut pending = true;
        let mut retry_at = None;
        settle_rollover_history(&mut pending, &mut retry_at, false, false, false);
        assert!(pending);
        assert!(retry_at.is_none());
    }
}
