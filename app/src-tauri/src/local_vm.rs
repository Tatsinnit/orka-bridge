//! App-level custody of one delivered native session; not a second VM lifecycle.
use crate::workspace_upgrade::{UpgradeActionReply, UpgradeCancelOutcome, UpgradeStatusDto};
use crate::{
    engine::{types::*, EngineTransport, TransportFuture},
    runtime::{
        client::VmClient,
        types::{RuntimeError, WorkspaceFailure, WorkspaceOperation},
    },
};
use serde::Serialize;
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::{watch, Mutex as AsyncMutex};
#[path = "local_vm_native.rs"]
pub(crate) mod native;
pub use native::{configured, installs_key_image, upgrade_target};
/// Opaque Rust-owned target. No serde constructor or renderer-selected paths.
pub struct UpgradeTarget {
    pub(crate) source: native::image::ImageSource,
    pub(crate) machine_id: Vec<u8>,
}
#[derive(Serialize)]
pub struct ExamplePair {
    pub agent: &'static str,
    pub tests: &'static str,
}
pub fn example() -> ExamplePair {
    ExamplePair {
        agent: include_str!("../example-agent/web-reader.agent.md"),
        tests: include_str!("../example-agent/web-reader.agent.test.md"),
    }
}

// Both supported platforms now use the paired model-capable guest images.
pub const MODEL_IMAGE_AVAILABLE: bool = crate::catalog::IMAGE_AVAILABLE;

pub async fn setup_status(
    store: Arc<crate::setup::SetupStore>,
    vm: &LocalVm,
) -> Result<crate::setup::SetupSnapshot, crate::setup::SetupError> {
    Ok(vm.snapshot(store.status_async().await?))
}
pub async fn select_local(
    store: Arc<crate::setup::SetupStore>,
    vm: &Arc<LocalVm>,
) -> Result<crate::setup::SetupSnapshot, crate::setup::SetupError> {
    let _choice = vm.choice.lock().await;
    let selected = store.select_local_async().await?;
    vm.start();
    Ok(vm.snapshot(selected))
}
pub async fn cancel_local(
    store: Arc<crate::setup::SetupStore>,
    vm: &Arc<LocalVm>,
) -> Result<crate::setup::SetupSnapshot, crate::setup::SetupError> {
    vm.cancel_setup()
        .await
        .map_err(|_| crate::setup::SetupError::model("modelSession"))?;
    setup_status(store, vm).await
}
pub async fn change_local(
    store: Arc<crate::setup::SetupStore>,
    vm: &Arc<LocalVm>,
) -> Result<crate::setup::SetupSnapshot, crate::setup::SetupError> {
    let vm = vm.clone();
    // The confirmed change owns stop + preference removal even if IPC is dropped.
    tokio::spawn(async move {
        let _choice = vm.choice.lock().await;
        vm.cancel()
            .await
            .map_err(|_| crate::setup::SetupError::model("modelSession"))?;
        Ok(vm.snapshot(store.clear_local_async().await?))
    })
    .await
    .map_err(|_| crate::setup::SetupError::model("modelSession"))?
}
pub async fn resume_selected(
    store: Arc<crate::setup::SetupStore>,
    vm: &Arc<LocalVm>,
) -> Result<(), crate::setup::SetupError> {
    let _choice = vm.choice.lock().await;
    if store.status_async().await?.selected.is_some() {
        vm.start();
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalVmStatus {
    NotIntegrated,
    Idle,
    Preparing,
    Installing,
    Starting,
    Ready,
    Closing,
    Closed,
    Cancelled,
    Failed,
}
impl LocalVmStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotIntegrated => "notIntegrated",
            Self::Idle => "idle",
            Self::Preparing => "preparing",
            Self::Installing => "installing",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Closing => "closing",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}
fn failure_reason(error: &RuntimeError) -> String {
    match error {
        RuntimeError::Preflight(failure) => failure.summary().to_owned(),
        RuntimeError::Io(error) if error.kind() == std::io::ErrorKind::StorageFull => {
            format!("NoSpace: {error}")
        }
        RuntimeError::Io(error) => error.to_string(),
        RuntimeError::StopUnconfirmed(detail) => format!("startupStopFailed: {detail}"),
        // Already formatted when retained, including any NoSpace prefix.
        RuntimeError::Startup(context) => context.diagnostic.clone(),
        _ => error.to_string(),
    }
}

pub use crate::setup::{WorkspacePhase, WorkspaceProgress};
#[derive(Clone, Copy, Debug)]
pub enum LocalProgress {
    Status(LocalVmStatus),
    Image(crate::runtime::image_types::ImageProgress),
}
pub type StartFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn LocalSession>, RuntimeError>> + Send + 'a>>;
pub trait LocalFactory: Send + Sync {
    /// Observe only retained in-memory journal custody; never reopen native state.
    fn creation_consumed(&self) -> Option<bool> {
        None
    }
    fn launch(
        &self,
        closed: watch::Receiver<bool>,
        progress: Arc<dyn Fn(LocalProgress) + Send + Sync>,
    ) -> StartFuture<'_>;
    /// Refuse invalid replacement before quiescence can discard live creation authority.
    /// Read-only; the upgrade backend must still validate after custody release.
    fn preflight_replacement(&self, _target: &UpgradeTarget) -> Result<(), RuntimeError> {
        Ok(())
    }
    /// Drop retained factory handles only after native stop and all queued work joined.
    fn release_stopped(&self) -> Result<(), RuntimeError> {
        Ok(())
    }
    /// Hand a just-created destination's live, new-only creation authority to the
    /// factory that will eventually launch it. Only the process that called
    /// `WorkspaceUpgrade::replace`/`retry` may call this; a later ordinary start
    /// must reuse this exact journal, never reopen the directory from scratch.
    /// Default: no native upgrade backend (debug/dev/unavailable factories).
    fn adopt_destination(
        &self,
        _journal: crate::runtime::journal::Journal,
    ) -> Result<(), RuntimeError> {
        Err(RuntimeError::Unavailable)
    }
    /// Whether first install can reuse the cached image for a fresh workspace. Read-only.
    fn fresh_image(&self) -> crate::workspace_fresh::FreshImage {
        crate::workspace_fresh::FreshImage::Unknown
    }
    /// Before a fresh workspace stops or retires anything: when first install must download
    /// the image, refuse if the download cannot be reached or does not fit, with the free
    /// space it needs.
    fn fresh_download_check(&self) -> FreshCheck<'_> {
        Box::pin(async { Ok(()) })
    }
}
pub type FreshCheck<'a> = std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<(), (crate::workspace_fresh::Refusal, Option<u64>)>>
            + Send
            + 'a,
    >,
>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceIdentity {
    pub installation: bridge_runtime_protocol::Uuid,
    pub generation: u64,
}

pub trait LocalSession: Send {
    /// From the installation journal, never renderer input or a probing guest request.
    fn workspace_identity(&self) -> Option<WorkspaceIdentity> {
        None
    }
    /// From the installed guest build metadata, never a probing guest request.
    fn run_cancel_supported(&self) -> bool {
        false
    }
    /// Only called under the whole-session blocking custody; no client transfer.
    fn with_client(
        &mut self,
        _work: &mut dyn FnMut(
            bridge_runtime_protocol::Uuid,
            &mut VmClient,
        ) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        Err(RuntimeError::Unavailable)
    }
    fn execute(&mut self, request: EngineRequest) -> TransportFuture<'_>;
    fn stop(&mut self) -> Result<(), RuntimeError>;
    /// Whether the workspace behind this session is gone: its VM process exited or its one
    /// guest channel was lost, which ends that VM. Cheap and non-blocking, and never a guest
    /// request: a probe could poison an older guest's only channel.
    fn lost(&mut self) -> bool {
        false
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum UpgradeCancellationSource {
    None,
    User,
    Terminal,
}
enum ForwardError {
    Cancellation(RuntimeError, Box<UpgradeStatusDto>),
    Failure(RuntimeError),
}
impl From<RuntimeError> for ForwardError {
    fn from(error: RuntimeError) -> Self {
        Self::Failure(error)
    }
}
impl ForwardError {
    fn from_forward(
        error: RuntimeError,
        owner: &crate::workspace_upgrade::WorkspaceUpgrade,
        source: Option<&native::image::ImageSource>,
    ) -> Self {
        match error {
            RuntimeError::Closed
            | RuntimeError::Image(crate::runtime::image_types::ImageError::Cancelled) => {
                // Local Journals have dropped; retain the worker's transaction lock.
                Self::Cancellation(error, Box::new(owner.status_dto(source)))
            }
            _ => Self::Failure(error),
        }
    }
}
struct UpgradeCancellation {
    signal: watch::Sender<bool>,
    source: UpgradeCancellationSource,
    startup: bool,
}
#[derive(Clone, Copy)]
struct StopOutcome {
    custody_safe: bool,
    upgrade_startup_failed: bool,
}
struct State {
    phase: LocalVmStatus,
    model_connected: bool,
    run_cancel_supported: bool,
    failure: Option<String>,
    preflight_failure: Option<crate::setup::preflight::Failure>,
    workspace_failure: Option<WorkspaceFailure>,
    /// Latest typed progress, captured before failure clears the progress clock.
    operation: WorkspaceOperation,
    closing: bool,
    close_started: bool,
    stopped: Option<bool>,
    startup: Option<tokio::task::JoinHandle<bool>>,
    /// A marked launch refusal is a failure even when no VM needs stopping.
    upgrade_startup_failed: bool,
    terminal: bool,
    cancelled: watch::Sender<bool>,
    completion: watch::Sender<Option<StopOutcome>>,
    progress: Option<ProgressClock>,
    /// One authority interval from forward admission through its marked startup.
    upgrade_cancel: Option<UpgradeCancellation>,
    /// Counts starts, so a lost workspace is retired only for the boot it was seen in.
    boot: u64,
    /// The running workspace stopped by itself; its stop reports a failure, not a cancel.
    lost: bool,
}
struct ProgressClock {
    started: std::time::Instant,
    phase: WorkspacePhase,
    bytes: Option<u64>,
    total: Option<u64>,
    sample: Option<(std::time::Instant, u64)>,
    remaining: Option<u64>,
    /// The saved download was damaged and this attempt is fetching it again.
    refetching: bool,
}
impl ProgressClock {
    fn observe(&mut self, bytes: u64, total: u64, retained: bool, now: std::time::Instant) {
        let advanced = self.bytes != Some(bytes);
        self.bytes = Some(bytes);
        self.total = Some(total);
        self.remaining = None;
        if retained || self.sample.is_none() {
            self.sample = Some((now, bytes));
        } else if let Some((time, previous)) = self.sample {
            // Average fresh movement over the transfer, not a single 64 KiB chunk.
            // A quarter-second sample avoids sub-millisecond events erasing the ETA.
            let nanos = now.saturating_duration_since(time).as_nanos();
            if advanced && bytes > previous && nanos >= 250_000_000 && bytes < total {
                self.remaining = u64::try_from(
                    (total - bytes) as u128 * nanos / (bytes - previous) as u128 / 1_000_000,
                )
                .ok();
            }
        }
    }
    fn snapshot(&self) -> WorkspaceProgress {
        WorkspaceProgress {
            phase: self.phase,
            bytes: self.bytes,
            total_bytes: self.total,
            elapsed_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            remaining_ms: self.remaining,
        }
    }
}
#[cfg(test)]
mod progress_tests {
    use super::*;
    #[test]
    fn full_disk_diagnostic_keeps_the_actionable_category() {
        let error = RuntimeError::Io(std::io::ErrorKind::StorageFull.into());
        assert!(failure_reason(&error).starts_with("NoSpace: "));
    }
    #[test]
    fn startup_snapshot_has_native_elapsed_without_fake_bytes_or_eta() {
        let vm = LocalVm::unavailable();
        vm.inner
            .publish(LocalProgress::Status(LocalVmStatus::Starting));
        let mut state = vm.inner.state.lock().unwrap();
        let progress = state
            .progress
            .as_mut()
            .expect("startup has a monotonic clock");
        progress.started = std::time::Instant::now() - std::time::Duration::from_secs(42);
        let snapshot = serde_json::to_value(progress.snapshot()).unwrap();
        assert_eq!(snapshot["phase"], "starting");
        assert!(snapshot["elapsedMs"].as_u64().unwrap() >= 42000);
        assert!(
            snapshot["bytes"].is_null()
                && snapshot["totalBytes"].is_null()
                && snapshot["remainingMs"].is_null()
        );
    }
    #[test]
    fn download_progress_reaches_the_snapshot_and_a_refetch_says_so() {
        use crate::runtime::image_types::ImageProgress;
        let vm = LocalVm::unavailable();
        let snapshot = |vm: &LocalVm| {
            let state = vm.inner.state.lock().unwrap();
            serde_json::to_value(state.progress.as_ref().unwrap().snapshot()).unwrap()
        };
        vm.inner
            .publish(LocalProgress::Image(ImageProgress::Verifying));
        vm.inner
            .publish(LocalProgress::Image(ImageProgress::Download {
                bytes: 0,
                total: 1000,
            }));
        vm.inner
            .publish(LocalProgress::Image(ImageProgress::DownloadRetained {
                bytes: 400,
                total: 1000,
            }));
        let downloading = snapshot(&vm);
        assert_eq!(downloading["phase"], "downloading");
        // A failure now belongs to the download, not to the check before it.
        assert_eq!(
            vm.inner.state.lock().unwrap().operation,
            WorkspaceOperation::Download
        );
        assert_eq!(downloading["bytes"], 400);
        assert_eq!(downloading["totalBytes"], 1000);
        // Kept bytes are a baseline: no time left is measured from them.
        assert!(downloading["remainingMs"].is_null());
        vm.inner
            .publish(LocalProgress::Image(ImageProgress::Refetching));
        let refetching = snapshot(&vm);
        assert_eq!(refetching["phase"], "redownloading");
        assert!(refetching["bytes"].is_null() && refetching["totalBytes"].is_null());
        vm.inner
            .publish(LocalProgress::Image(ImageProgress::Download {
                bytes: 10,
                total: 1000,
            }));
        let again = snapshot(&vm);
        assert_eq!(again["phase"], "redownloading");
        assert_eq!(again["bytes"], 10);
    }
    #[test]
    fn eta_stays_useful_for_sub_millisecond_copy_events() {
        let now = std::time::Instant::now();
        let total = 3 * 1024 * 1024 * 1024u64;
        let mut clock = ProgressClock {
            started: now,
            phase: WorkspacePhase::Materializing,
            bytes: None,
            total: None,
            sample: None,
            remaining: None,
            refetching: false,
        };
        clock.observe(0, total, true, now);
        for i in 1..=20_000u64 {
            clock.observe(
                i * 65536,
                total,
                false,
                now + std::time::Duration::from_micros(i * 160 + 4000),
            );
        }
        let remaining = clock
            .remaining
            .expect("a sustained fast copy has a measured ETA");
        assert!((4600..=4800).contains(&remaining), "{remaining}");
    }
    #[test]
    fn eta_uses_fresh_movement_not_retained_bytes_or_stalled_samples() {
        let now = std::time::Instant::now();
        let mut clock = ProgressClock {
            started: now,
            phase: WorkspacePhase::Materializing,
            bytes: None,
            total: None,
            sample: None,
            remaining: None,
            refetching: false,
        };
        clock.observe(800, 1000, true, now);
        assert!(clock.remaining.is_none());
        clock.observe(
            850,
            1000,
            false,
            now + std::time::Duration::from_millis(500),
        );
        assert_eq!(clock.remaining, Some(1500));
        clock.observe(
            950,
            1000,
            true,
            now + std::time::Duration::from_millis(1000),
        );
        assert!(clock.remaining.is_none());
        clock.observe(
            975,
            1000,
            false,
            now + std::time::Duration::from_millis(1500),
        );
        assert_eq!(clock.remaining, Some(500));
        clock.observe(
            975,
            1000,
            false,
            now + std::time::Duration::from_millis(2000),
        );
        assert!(clock.remaining.is_none());
        clock.observe(
            1000,
            1000,
            false,
            now + std::time::Duration::from_millis(2500),
        );
        assert!(clock.remaining.is_none());
    }
}
#[cfg(test)]
#[path = "local_vm_fresh_tests.rs"]
mod fresh_tests;
#[cfg(test)]
#[path = "local_vm_lost_tests.rs"]
mod lost_tests;
#[cfg(test)]
#[path = "local_vm_model_tests.rs"]
mod model_tests;

struct Inner {
    state: Mutex<State>,
    session: Arc<AsyncMutex<Option<Box<dyn LocalSession>>>>,
}
impl Inner {
    fn model_reset_result(
        &self,
        result: &Result<crate::setup::ModelSetupState, crate::setup::SetupError>,
    ) {
        if result.is_ok() {
            let mut state = self.state.lock().unwrap();
            state.model_connected = false;
            state.failure = None;
        }
    }
    fn model_result(
        &self,
        result: &Result<crate::setup::ModelSetupState, crate::setup::SetupError>,
    ) {
        let mut state = self.state.lock().unwrap();
        if state.phase != LocalVmStatus::Ready || state.closing {
            return;
        }
        state.model_connected = result.as_ref().is_ok_and(|model| model.ready);
        match result {
            Ok(model) if model.ready => state.failure = None,
            Err(error) => {
                // A generic retry refusal must not erase the original guest diagnostic.
                if let Some(detail) = error.model_detail() {
                    state.failure = Some(detail);
                }
            }
            _ => {}
        }
    }
    fn publish(&self, progress: LocalProgress) {
        use crate::runtime::image_types::ImageProgress;
        let mut state = self.state.lock().unwrap();
        if state.closing {
            return;
        }
        match progress {
            LocalProgress::Status(phase) => {
                state.phase = phase;
                if phase == LocalVmStatus::Ready {
                    state.upgrade_cancel = None;
                }
                match phase {
                    LocalVmStatus::Installing => state.operation = WorkspaceOperation::Prepare,
                    LocalVmStatus::Starting => state.operation = WorkspaceOperation::Start,
                    _ => {}
                }
                if phase == LocalVmStatus::Starting {
                    state.progress = Some(ProgressClock {
                        started: std::time::Instant::now(),
                        phase: WorkspacePhase::Starting,
                        bytes: None,
                        total: None,
                        sample: None,
                        remaining: None,
                        refetching: false,
                    });
                } else if !matches!(phase, LocalVmStatus::Preparing | LocalVmStatus::Installing) {
                    state.progress = None;
                }
            }
            LocalProgress::Image(event) => {
                // Set by the refetch and kept by this attempt's clock until the image is ready.
                let refetching = event == ImageProgress::Refetching
                    || state
                        .progress
                        .as_ref()
                        .is_some_and(|clock| clock.refetching);
                let downloading = if refetching {
                    WorkspacePhase::Redownloading
                } else {
                    WorkspacePhase::Downloading
                };
                let (phase, count) = match event {
                    ImageProgress::Verifying => (WorkspacePhase::Verifying, None),
                    ImageProgress::Refetching => (downloading, None),
                    ImageProgress::Download { bytes, total } => {
                        (downloading, Some((bytes, total, false)))
                    }
                    ImageProgress::DownloadRetained { bytes, total } => {
                        (downloading, Some((bytes, total, true)))
                    }
                    ImageProgress::Materializing { bytes, total } => {
                        (WorkspacePhase::Materializing, Some((bytes, total, false)))
                    }
                    ImageProgress::Retained { bytes, total } => {
                        (WorkspacePhase::Materializing, Some((bytes, total, true)))
                    }
                    _ => return,
                };
                state.operation = match phase {
                    WorkspacePhase::Verifying => WorkspaceOperation::Verify,
                    WorkspacePhase::Downloading | WorkspacePhase::Redownloading => {
                        WorkspaceOperation::Download
                    }
                    _ => WorkspaceOperation::Prepare,
                };
                let now = std::time::Instant::now();
                let clock = state.progress.get_or_insert(ProgressClock {
                    started: now,
                    phase,
                    bytes: None,
                    total: None,
                    sample: None,
                    remaining: None,
                    refetching: false,
                });
                clock.refetching = refetching;
                if event == ImageProgress::Refetching {
                    // The fresh download starts from nothing; the damaged one's count is gone.
                    (clock.bytes, clock.total) = (None, None);
                }
                if clock.phase != phase {
                    clock.phase = phase;
                    clock.sample = None;
                    clock.remaining = None;
                }
                if let Some((bytes, total, retained)) = count {
                    clock.observe(bytes, total, retained, now);
                }
            }
        }
    }
    fn fail(
        &self,
        reason: String,
        error: &RuntimeError,
        operation: WorkspaceOperation,
        stop_unconfirmed: bool,
    ) {
        Self::record_failure(
            &mut self.state.lock().unwrap(),
            reason,
            error,
            operation,
            stop_unconfirmed,
        );
    }
    fn record_failure(
        state: &mut State,
        reason: String,
        error: &RuntimeError,
        operation: WorkspaceOperation,
        stop_unconfirmed: bool,
    ) {
        state.failure = Some(reason);
        state.preflight_failure = match error {
            RuntimeError::Preflight(failure) => Some(*failure),
            _ => None,
        };
        state.workspace_failure = Some(WorkspaceFailure::from_error(error, operation));
        state.progress = None;
        if !state.closing {
            state.phase = LocalVmStatus::Failed;
        }
        state.closing |= stop_unconfirmed;
        if state.upgrade_cancel.as_ref().is_some_and(|c| c.startup) {
            state.upgrade_cancel = None;
        }
    }
    fn ready(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.closing && state.phase == LocalVmStatus::Ready
    }
    /// The boot a Ready workspace is serving.
    fn ready_boot(&self) -> Option<u64> {
        let state = self.state.lock().unwrap();
        (!state.closing && state.phase == LocalVmStatus::Ready).then_some(state.boot)
    }
}
pub struct LocalVm {
    inner: Arc<Inner>,
    factory: Option<Arc<dyn LocalFactory>>,
    close_origin: Arc<Mutex<Option<std::time::Instant>>>,
    /// Only a fresh recovery-blocked owner proves factory custody was never acquired.
    recovery_without_factory: bool,
    recovery_blocked: std::sync::atomic::AtomicBool,
    choice: Arc<AsyncMutex<()>>,
    authoring: Mutex<Arc<AsyncMutex<()>>>,
    upgrading: std::sync::atomic::AtomicBool,
    /// Latches true once this process observes any upgrade-backed destination
    /// or an interrupted/restored transaction. Never cleared within a process:
    /// suppressing automatic first-test replay must survive a later successful
    /// status poll, a cleared failure or a later Restored transition.
    workspace_replaced: std::sync::atomic::AtomicBool,
    /// Last successfully computed status, so a concurrent poll during a busy
    /// mutation still shows real fields with `busy` overlaid, not a blank DTO.
    upgrade_cache: Mutex<Option<crate::workspace_upgrade::UpgradeStatusDto>>,
    /// Compared and advanced only under upgrade_cache; its mutex supplies ordering.
    upgrade_cache_revision: std::sync::atomic::AtomicU64,
    /// Workspace starts so far, and the boot that answered the last Overview Sessions request
    /// since the latest start. One lock, so a request that outlives a start can't record its boot.
    sessions_boot: Mutex<(u64, Option<bridge_runtime_protocol::Uuid>)>,
    /// Overview's own reads of this workspace, its live Agents and its Sessions, take turns: each
    /// still gives way to unrelated work holding the session, but not to the other.
    overview_turn: Arc<tokio::sync::Mutex<()>>,
    workspace_replaced_observer: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// The last Start a fresh workspace in this run, as the setup snapshot reports it.
    fresh: Mutex<Option<crate::workspace_fresh::FreshStatusDto>>,
    /// App-data and local data folders, for the fresh-workspace status.
    fresh_root: Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>>,
    /// Whether the action can start, refreshed at most every two seconds while polled.
    fresh_plan: Mutex<Option<(std::time::Instant, crate::workspace_fresh::FreshPlan)>>,
}
/// Keep native launch admission and setup choice serialized through the switch.
pub(crate) struct UpgradeQuiescence<'a> {
    vm: &'a LocalVm,
    custody_released: bool,
    _choice: tokio::sync::OwnedMutexGuard<()>,
}
impl Drop for UpgradeQuiescence<'_> {
    fn drop(&mut self) {
        if self.custody_released {
            self.vm.clear_upgrade_busy();
        } else {
            self.vm.quarantine_upgrade();
        }
    }
}
struct UpgradeRefresh(Arc<LocalVm>);
impl Drop for UpgradeRefresh {
    fn drop(&mut self) {
        self.0.clear_upgrade_busy();
    }
}
impl LocalVm {
    fn make(factory: Option<Arc<dyn LocalFactory>>, recovery_without_factory: bool) -> Arc<Self> {
        Self::make_with_close_origin(
            factory,
            recovery_without_factory,
            Arc::new(Mutex::new(None)),
        )
    }
    fn make_with_close_origin(
        factory: Option<Arc<dyn LocalFactory>>,
        recovery_without_factory: bool,
        close_origin: Arc<Mutex<Option<std::time::Instant>>>,
    ) -> Arc<Self> {
        let (cancelled, _) = watch::channel(false);
        let (completion, _) = watch::channel(None);
        Arc::new(Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    phase: if factory.is_some() {
                        LocalVmStatus::Idle
                    } else {
                        LocalVmStatus::NotIntegrated
                    },
                    model_connected: false,
                    run_cancel_supported: false,
                    failure: None,
                    preflight_failure: None,
                    workspace_failure: None,
                    operation: WorkspaceOperation::Begin,
                    closing: false,
                    close_started: false,
                    stopped: None,
                    startup: None,
                    upgrade_startup_failed: false,
                    terminal: false,
                    cancelled,
                    completion,
                    progress: None,
                    upgrade_cancel: None,
                    boot: 0,
                    lost: false,
                }),
                session: Arc::new(AsyncMutex::new(None)),
            }),
            factory,
            close_origin,
            recovery_without_factory,
            recovery_blocked: std::sync::atomic::AtomicBool::new(false),
            choice: Arc::new(AsyncMutex::new(())),
            authoring: Mutex::new(Arc::new(AsyncMutex::new(()))),
            upgrading: std::sync::atomic::AtomicBool::new(false),
            workspace_replaced: std::sync::atomic::AtomicBool::new(false),
            upgrade_cache: Mutex::new(None),
            upgrade_cache_revision: std::sync::atomic::AtomicU64::new(0),
            sessions_boot: Mutex::new((0, None)),
            overview_turn: Arc::default(),
            workspace_replaced_observer: Mutex::new(None),
            fresh: Mutex::new(None),
            fresh_root: Mutex::new(None),
            fresh_plan: Mutex::new(None),
        })
    }
    pub fn new(factory: Arc<dyn LocalFactory>) -> Arc<Self> {
        Self::make(Some(factory), false)
    }
    pub fn unavailable() -> Arc<Self> {
        Self::make(None, false)
    }
    pub fn recovery_blocked() -> Arc<Self> {
        let vm = Self::make(None, true);
        vm.block_for_recovery();
        vm
    }
    /// Preserve configured custody for explicit retry; never resume ordinary boot.
    pub fn for_recovery(self: Arc<Self>) -> Arc<Self> {
        if self.factory.is_none() {
            Self::recovery_blocked()
        } else {
            self.block_for_recovery();
            self
        }
    }
    /// Retain the configured factory for explicit recovery without resuming startup.
    pub fn block_for_recovery(&self) {
        self.recovery_blocked
            .store(true, std::sync::atomic::Ordering::Release);
        self.set_workspace_replaced(true);
        self.inner.fail(
            "Workspace recovery is required before starting the local cluster.".into(),
            &RuntimeError::RetainedState,
            WorkspaceOperation::Verify,
            false,
        );
    }
    #[cfg(test)]
    pub(crate) async fn quiesce_for_upgrade(&self) -> Result<UpgradeQuiescence<'_>, RuntimeError> {
        let choice = self.choice.clone().lock_owned().await;
        self.quiesce_with_choice(choice).await
    }
    /// Reserve choice before preflight, then retain it through stop and handoff.
    /// A timeout keeps the gate and journal custody quarantined until process exit.
    async fn quiesce_with_choice(
        &self,
        choice: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<UpgradeQuiescence<'_>, RuntimeError> {
        {
            let mut cache = self.upgrade_cache.lock().unwrap();
            self.upgrading
                .store(true, std::sync::atomic::Ordering::Release);
            self.upgrade_cache_revision
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if let Some(dto) = cache.as_mut() {
                dto.busy = true;
                dto.error = None;
            }
        }
        let mut guard = UpgradeQuiescence {
            vm: self,
            custody_released: false,
            _choice: choice,
        };
        let stopped = tokio::time::timeout(std::time::Duration::from_secs(30), self.stop(false))
            .await
            .unwrap_or_else(|_| {
                Err(RuntimeError::StopUnconfirmed(
                    "Workspace stop did not complete.".into(),
                ))
            });
        stopped?;
        let released = match self.factory.as_ref() {
            Some(factory) => factory.release_stopped(),
            // Only this constructor proves no factory ever acquired handles.
            None if self.recovery_without_factory => Ok(()),
            None => Err(RuntimeError::Unavailable),
        };
        released?;
        guard.custody_released = true;
        Ok(guard)
    }
    fn upgrade_cancellation(&self) -> watch::Receiver<bool> {
        let mut state = self.inner.state.lock().unwrap();
        let (signal, receiver) = watch::channel(state.terminal);
        state.upgrade_cancel = Some(UpgradeCancellation {
            signal,
            source: if state.terminal {
                UpgradeCancellationSource::Terminal
            } else {
                UpgradeCancellationSource::None
            },
            startup: false,
        });
        receiver
    }
    fn with_upgrade_capability(state: &State, mut dto: UpgradeStatusDto) -> UpgradeStatusDto {
        if state.workspace_failure.as_ref().is_some_and(|failure| {
            failure.cause == crate::runtime::types::WorkspaceCause::ForcedStop
        }) {
            return UpgradeStatusDto::conflict(Some("forcedStop"));
        }
        if state.stopped == Some(false)
            || state.workspace_failure.as_ref().is_some_and(|failure| {
                failure.cause == crate::runtime::types::WorkspaceCause::StopUnconfirmed
            })
        {
            return UpgradeStatusDto::conflict(Some("stopUnconfirmed"));
        }
        dto.can_cancel = !state.terminal
            && state.stopped != Some(false)
            && state
                .upgrade_cancel
                .as_ref()
                .is_some_and(|c| !c.startup || !state.closing);
        dto
    }
    /// Ordinary setup keeps its generic startup/Ready stop contract. Upgrade
    /// cancellation itself never acquires authority over an unrelated session.
    async fn cancel_setup(&self) -> Result<(), RuntimeError> {
        match self.cancel_workspace_upgrade().await? {
            UpgradeCancelOutcome::NotCancellable => {
                let _choice = self.reserve_upgrade_choice()?;
                self.cancel().await
            }
            UpgradeCancelOutcome::Requested | UpgradeCancelOutcome::Completed => Ok(()),
        }
    }
    fn finish_forward(
        self: &Arc<Self>,
        data: &std::path::Path,
        local: &std::path::Path,
        result: Result<UpgradeStatusDto, ForwardError>,
    ) -> Result<UpgradeActionReply, RuntimeError> {
        // Only cancellation-class errors may be normalized. A bool watch is
        // cooperative transport, not evidence that the user requested Cancel.
        let cancellation_error = matches!(&result, Err(ForwardError::Cancellation(..)));
        let user_cancelled = self
            .inner
            .state
            .lock()
            .unwrap()
            .upgrade_cancel
            .as_ref()
            .is_some_and(|c| c.source == UpgradeCancellationSource::User);
        let result = match result {
            Err(ForwardError::Cancellation(_, status)) if user_cancelled => Ok(*status),
            Err(ForwardError::Cancellation(error, _) | ForwardError::Failure(error)) => Err(error),
            Ok(status) => Ok(status),
        };
        let mut dto = match self.finish_upgrade_status(data, local, result) {
            Ok(dto) => dto,
            Err(error) => {
                self.inner.state.lock().unwrap().upgrade_cancel = None;
                return Err(error);
            }
        };
        if !cancellation_error {
            // Observers run unlocked, while Cancel still owns the same watch.
            self.retire_workspace_state();
        }
        self.clear_upgrade_busy();
        let mut state = self.inner.state.lock().unwrap();
        if state.terminal {
            state.upgrade_cancel = None;
            return Err(RuntimeError::Closed);
        }
        let cancelled = state
            .upgrade_cancel
            .as_ref()
            .is_some_and(|c| c.source == UpgradeCancellationSource::User);
        state.phase = LocalVmStatus::Cancelled;
        state.progress = None;
        if !cancellation_error {
            self.recovery_blocked
                .store(false, std::sync::atomic::Ordering::Release);
        }
        if cancelled {
            state.upgrade_cancel = None;
            return Ok(UpgradeActionReply::Cancelled { status: dto });
        }
        if let Some(cancel) = state.upgrade_cancel.as_mut() {
            cancel.startup = true;
        }
        self.start_locked(&mut state);
        dto.can_cancel = state.upgrade_cancel.is_some();
        Ok(UpgradeActionReply::Completed { status: dto })
    }
    /// Admission and preflight share one reservation, including before spawn.
    fn reserve_upgrade_choice(&self) -> Result<tokio::sync::OwnedMutexGuard<()>, RuntimeError> {
        let choice = self
            .choice
            .clone()
            .try_lock_owned()
            .map_err(|_| RuntimeError::Busy)?;
        if self.inner.state.lock().unwrap().terminal {
            return Err(RuntimeError::Closed);
        }
        Ok(choice)
    }
    /// Denial-only preflight; full mutation authority remains in WorkspaceUpgrade.
    fn validate_upgrade_transaction(
        &self,
        data: &std::path::Path,
        local: &std::path::Path,
        transaction: bridge_runtime_protocol::Uuid,
    ) -> Result<crate::workspace_upgrade::UpgradeStatus, RuntimeError> {
        self.upgrade_idle()?;
        crate::workspace_upgrade::validate_transaction(data, local, transaction)
    }
    fn upgrade_idle(&self) -> Result<(), RuntimeError> {
        if self.upgrading.load(std::sync::atomic::Ordering::Acquire)
            || matches!(
                self.status(),
                LocalVmStatus::Preparing | LocalVmStatus::Installing | LocalVmStatus::Starting
            )
        {
            Err(RuntimeError::Busy)
        } else {
            Ok(())
        }
    }
    /// Recovery never starts A in this app, even after an explicit restore.
    pub async fn restore_workspace(
        &self,
        data: std::path::PathBuf,
        local: std::path::PathBuf,
        transaction: bridge_runtime_protocol::Uuid,
    ) -> Result<crate::workspace_upgrade::UpgradeStatusDto, RuntimeError> {
        let choice = self.reserve_upgrade_choice()?;
        if self.validate_upgrade_transaction(&data, &local, transaction)?
            == crate::workspace_upgrade::UpgradeStatus::Restored
        {
            return Err(RuntimeError::RetainedState);
        }
        let _quiesced = self.quiesce_with_choice(choice).await?;
        let result = (|| {
            let mut owner = crate::workspace_upgrade::WorkspaceUpgrade::open(&data, &local)?;
            owner.restore(transaction)?;
            self.retire_workspace_state();
            self.block_for_recovery();
            Ok(owner.status_dto(native::upgrade_source().as_ref()))
        })();
        self.finish_upgrade_status(&data, &local, result)
    }
    /// Explicit association consent only; restart validated B, never Connect.
    pub async fn transfer_workspace_credential(
        self: &Arc<Self>,
        data: std::path::PathBuf,
        local: std::path::PathBuf,
        transaction: bridge_runtime_protocol::Uuid,
    ) -> Result<crate::workspace_upgrade::UpgradeStatusDto, RuntimeError> {
        let choice = self.reserve_upgrade_choice()?;
        if self.validate_upgrade_transaction(&data, &local, transaction)?
            != crate::workspace_upgrade::UpgradeStatus::Consumed
        {
            return Err(RuntimeError::RetainedState);
        }
        crate::workspace_upgrade::WorkspaceUpgrade::open(&data, &local)?
            .validate_transfer(transaction)?;
        let quiesced = self.quiesce_with_choice(choice).await?;
        let result = (|| {
            let mut owner = crate::workspace_upgrade::WorkspaceUpgrade::open(&data, &local)?;
            owner.transfer_credential(transaction)?;
            Ok(owner.status_dto(native::upgrade_source().as_ref()))
        })();
        let dto = self.finish_upgrade_status(&data, &local, result)?;
        self.clear_upgrade_busy();
        if matches!(dto.state, "fresh" | "consumed") {
            self.start();
        }
        drop(quiesced);
        Ok(dto)
    }
    /// The slot is always native-derived, never a renderer argument.
    pub async fn remove_workspace_credential(
        self: &Arc<Self>,
        data: std::path::PathBuf,
        local: std::path::PathBuf,
        transaction: bridge_runtime_protocol::Uuid,
    ) -> Result<crate::workspace_upgrade::UpgradeStatusDto, RuntimeError> {
        let choice = self.reserve_upgrade_choice()?;
        if !matches!(
            self.validate_upgrade_transaction(&data, &local, transaction)?,
            crate::workspace_upgrade::UpgradeStatus::Consumed
                | crate::workspace_upgrade::UpgradeStatus::Restored
        ) {
            return Err(RuntimeError::RetainedState);
        }
        let slot = crate::workspace_upgrade::WorkspaceUpgrade::open(&data, &local)?
            .resolve_removal_slot(transaction)?;
        let quiesced = self.quiesce_with_choice(choice).await?;
        let result = (|| {
            let mut owner = crate::workspace_upgrade::WorkspaceUpgrade::open(&data, &local)?;
            owner.remove_credential(
                transaction,
                slot,
                &crate::runtime::credential_store::OsCredentialStore,
            )?;
            Ok(owner.status_dto(native::upgrade_source().as_ref()))
        })();
        let dto = self.finish_upgrade_status(&data, &local, result)?;
        self.clear_upgrade_busy();
        if matches!(dto.state, "fresh" | "consumed") {
            self.start();
        }
        drop(quiesced);
        Ok(dto)
    }
    /// Installed once by the native shell; never a renderer-supplied callback.
    pub fn on_workspace_replaced(&self, observer: Arc<dyn Fn() + Send + Sync>) {
        *self.workspace_replaced_observer.lock().unwrap() = Some(observer);
    }
    fn retire_workspace_state(&self) {
        let observer = self.workspace_replaced_observer.lock().unwrap().clone();
        if let Some(observer) = observer {
            observer();
        }
    }
    /// Observe the durable transaction before ordinary startup takes its journal.
    pub fn seed_upgrade_status(&self, data: &std::path::Path, local: &std::path::Path) {
        let dto = crate::workspace_upgrade::query_upgrade_status(
            data,
            local,
            native::upgrade_source().as_ref(),
        )
        .unwrap_or_else(|error| {
            UpgradeStatusDto::conflict(crate::workspace_upgrade::classify_error(&error))
        });
        self.set_workspace_replaced(
            dto.transaction.is_some() || dto.state == "conflict" || dto.busy,
        );
        self.cache_upgrade_status(dto);
    }
    fn quarantine_upgrade(&self) {
        // A confirmed hard stop still blocks the upgrade, but must not be
        // rewritten as an unobserved native writer by this custody guard.
        let forced = {
            let mut state = self.inner.state.lock().unwrap();
            let forced = state.workspace_failure.as_ref().is_some_and(|failure| {
                failure.cause == crate::runtime::types::WorkspaceCause::ForcedStop
            });
            if !forced {
                // Preserve-or-record is atomic with owned stop completion.
                Inner::record_failure(
                    &mut state,
                    "Workspace shutdown or custody release could not be confirmed.".into(),
                    &RuntimeError::StopUnconfirmed("Workspace recovery is required.".into()),
                    WorkspaceOperation::Stop,
                    false,
                );
            }
            forced
        };
        let mut dto = self
            .upgrade_cache
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(crate::workspace_upgrade::UpgradeStatusDto::none);
        dto.state = "conflict";
        dto.error = Some(if forced {
            "forcedStop"
        } else {
            "stopUnconfirmed"
        });
        dto.busy = false;
        dto.can_replace = false;
        dto.can_restore = false;
        self.cache_upgrade_status(dto);
        // Keep upgrading=true: only process restart may release this quarantine.
    }
    fn cache_upgrade_status(&self, dto: crate::workspace_upgrade::UpgradeStatusDto) {
        let mut cache = self.upgrade_cache.lock().unwrap();
        *cache = Some(dto);
        self.upgrade_cache_revision
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    fn clear_upgrade_busy(&self) {
        let mut cache = self.upgrade_cache.lock().unwrap();
        if cache
            .as_ref()
            .is_some_and(|dto| matches!(dto.error, Some("stopUnconfirmed" | "forcedStop")))
        {
            return;
        }
        self.upgrading
            .store(false, std::sync::atomic::Ordering::Release);
        if let Some(dto) = cache.as_mut() {
            dto.busy = false;
        }
        self.upgrade_cache_revision
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    fn finish_upgrade_status(
        &self,
        data: &std::path::Path,
        local: &std::path::Path,
        result: Result<crate::workspace_upgrade::UpgradeStatusDto, RuntimeError>,
    ) -> Result<crate::workspace_upgrade::UpgradeStatusDto, RuntimeError> {
        match result {
            Ok(dto) => {
                self.cache_upgrade_status(dto.clone());
                Ok(dto)
            }
            Err(error) => {
                self.inner.fail(
                    failure_reason(&error),
                    &error,
                    WorkspaceOperation::Prepare,
                    false,
                );
                let mut dto = crate::workspace_upgrade::upgrade_status(
                    data,
                    local,
                    native::upgrade_source().as_ref(),
                );
                if dto.busy {
                    dto = self
                        .upgrade_cache
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(crate::workspace_upgrade::UpgradeStatusDto::none);
                }
                dto.busy = false;
                dto.error = crate::workspace_upgrade::classify_error(&error);
                self.cache_upgrade_status(dto);
                Err(error)
            }
        }
    }
    /// Projection is not mutation authority. Our running journal is expected
    /// to exclude Journal::open; it is not evidence of an upgrade in progress.
    pub async fn upgrade_status(
        &self,
        _data: std::path::PathBuf,
        _local: std::path::PathBuf,
    ) -> crate::workspace_upgrade::UpgradeStatusDto {
        // One read-only observation, using the same cache -> State order as publication.
        let cache = self.upgrade_cache.lock().unwrap();
        let state = self.inner.state.lock().unwrap();
        let mut dto = cache
            .clone()
            .unwrap_or_else(|| UpgradeStatusDto::conflict(Some("unknown")));
        let upgrading = self.upgrading.load(std::sync::atomic::Ordering::Acquire);
        dto.busy = !matches!(dto.error, Some("stopUnconfirmed" | "forcedStop"))
            && (upgrading
                || (dto.state == "fresh"
                    && matches!(
                        state.phase,
                        LocalVmStatus::Preparing
                            | LocalVmStatus::Installing
                            | LocalVmStatus::Starting
                    )));
        if !upgrading && state.phase == LocalVmStatus::Ready && dto.state == "fresh" {
            // Native Ready/startup completion owns durable cache publication.
            dto.state = "consumed";
        }
        Self::with_upgrade_capability(&state, dto)
    }
    /// Unlike polling, explicit refresh attempts real native ownership, without stopping the VM.
    pub async fn refresh_upgrade_status(
        self: &Arc<Self>,
        data: std::path::PathBuf,
        local: std::path::PathBuf,
    ) -> Result<UpgradeStatusDto, RuntimeError> {
        self.refresh_upgrade_status_with(move || {
            crate::workspace_upgrade::query_upgrade_status(
                &data,
                &local,
                native::upgrade_source().as_ref(),
            )
        })
        .await
    }
    async fn refresh_upgrade_status_with(
        self: &Arc<Self>,
        query: impl FnOnce() -> Result<UpgradeStatusDto, RuntimeError> + Send + 'static,
    ) -> Result<UpgradeStatusDto, RuntimeError> {
        let choice = self.reserve_upgrade_choice()?;
        {
            let state = self.inner.state.lock().unwrap();
            if state.terminal {
                return Err(RuntimeError::Closed);
            }
            if state.closing
                || self.upgrading.load(std::sync::atomic::Ordering::Acquire)
                || matches!(
                    state.phase,
                    LocalVmStatus::Preparing
                        | LocalVmStatus::Installing
                        | LocalVmStatus::Starting
                        | LocalVmStatus::Closing
                )
            {
                return Err(RuntimeError::Busy);
            }
            self.upgrading
                .store(true, std::sync::atomic::Ordering::Release);
        }
        let busy = UpgradeRefresh(self.clone());
        let revision = {
            let _cache = self.upgrade_cache.lock().unwrap();
            self.upgrade_cache_revision
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1
        };
        let vm = self.clone();
        tokio::task::spawn_blocking(move || {
            let (_choice, _busy) = (choice, busy);
            vm.complete_upgrade_refresh(revision, query())
        })
        .await
        .map_err(|_| RuntimeError::Unavailable)?
    }
    fn complete_upgrade_refresh(
        &self,
        revision: u64,
        result: Result<UpgradeStatusDto, RuntimeError>,
    ) -> Result<UpgradeStatusDto, RuntimeError> {
        // Only nested order is cache -> State. Keep both fences held through commit.
        let mut cache = self.upgrade_cache.lock().unwrap();
        let state = self.inner.state.lock().unwrap();
        if state.terminal {
            return Err(RuntimeError::Closed);
        }
        if self
            .upgrade_cache_revision
            .load(std::sync::atomic::Ordering::Relaxed)
            != revision
        {
            return Err(RuntimeError::Busy);
        }
        let dto = match &result {
            Ok(dto) => dto.clone(),
            Err(RuntimeError::Busy) => {
                self.set_workspace_replaced(true);
                return Err(RuntimeError::Busy);
            }
            Err(error) => {
                UpgradeStatusDto::conflict(crate::workspace_upgrade::classify_error(error))
            }
        };
        self.set_workspace_replaced(dto.transaction.is_some() || dto.state == "conflict");
        *cache = Some(dto);
        self.upgrade_cache_revision
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        result
    }
    /// The owned task holds quiescence through the blocking worker AND handoff.
    /// Dropping an IPC waiter cannot detach filesystem work from lifecycle custody.
    pub async fn replace_workspace(
        self: &Arc<Self>,
        data: std::path::PathBuf,
        local: std::path::PathBuf,
        target: UpgradeTarget,
    ) -> Result<UpgradeActionReply, RuntimeError> {
        let choice = self.reserve_upgrade_choice()?;
        self.upgrade_idle()?;
        if self.status() == LocalVmStatus::Ready {
            return Err(RuntimeError::RetainedState);
        }
        crate::workspace_upgrade::validate_new_replacement(&data, &local)?;
        let factory = self.factory.clone().ok_or(RuntimeError::Unavailable)?;
        factory.preflight_replacement(&target)?;
        let rx = self.upgrade_cancellation();
        let vm = self.clone();
        tokio::spawn(async move {
            let quiesced = match vm.quiesce_with_choice(choice).await {
                Ok(quiesced) => quiesced,
                Err(error) => {
                    vm.inner.state.lock().unwrap().upgrade_cancel = None;
                    return Err(error);
                }
            };
            vm.set_workspace_replaced(true);
            let runtime = tokio::runtime::Handle::current();
            let inner = vm.inner.clone();
            inner.publish(LocalProgress::Status(LocalVmStatus::Preparing));
            let (worker_data, worker_local) = (data.clone(), local.clone());
            // Keep a receiver through adoption so an acknowledged Cancel survives handoff.
            let worker_rx = rx.clone();
            let result = tokio::task::spawn_blocking(move || {
                let mut owner =
                    crate::workspace_upgrade::WorkspaceUpgrade::open(&worker_data, &worker_local)?;
                owner.set_progress(Arc::new(move |event| {
                    inner.publish(LocalProgress::Image(event))
                }));
                owner
                    .replace(&target.source, target.machine_id, &worker_rx, &runtime)
                    .map_err(|error| {
                        ForwardError::from_forward(error, &owner, Some(&target.source))
                    })?;
                // Status must inspect the original creator Journal before handoff.
                let dto = owner.status_dto(Some(&target.source));
                let journal = owner
                    .take_destination()
                    .ok_or(RuntimeError::RetainedState)?;
                factory.adopt_destination(journal)?;
                Ok(dto)
            })
            .await
            .unwrap_or(Err(ForwardError::Failure(RuntimeError::Unavailable)));
            let reply = vm.finish_forward(&data, &local, result);
            drop(quiesced);
            reply
        })
        .await
        .map_err(|_| RuntimeError::Unavailable)?
    }
    /// Retry creates a new destination, never reopens new-only authority.
    pub async fn retry_workspace(
        self: &Arc<Self>,
        data: std::path::PathBuf,
        local: std::path::PathBuf,
        target: UpgradeTarget,
        transaction: bridge_runtime_protocol::Uuid,
    ) -> Result<UpgradeActionReply, RuntimeError> {
        let choice = self.reserve_upgrade_choice()?;
        if !matches!(
            self.validate_upgrade_transaction(&data, &local, transaction)?,
            crate::workspace_upgrade::UpgradeStatus::SourceSelected
                | crate::workspace_upgrade::UpgradeStatus::SourceRetained
                | crate::workspace_upgrade::UpgradeStatus::Incomplete
        ) {
            return Err(RuntimeError::RetainedState);
        }
        let factory = self.factory.clone().ok_or(RuntimeError::Unavailable)?;
        let rx = self.upgrade_cancellation();
        let vm = self.clone();
        tokio::spawn(async move {
            let quiesced = match vm.quiesce_with_choice(choice).await {
                Ok(quiesced) => quiesced,
                Err(error) => {
                    vm.inner.state.lock().unwrap().upgrade_cancel = None;
                    return Err(error);
                }
            };
            vm.set_workspace_replaced(true);
            let runtime = tokio::runtime::Handle::current();
            let inner = vm.inner.clone();
            inner.publish(LocalProgress::Status(LocalVmStatus::Preparing));
            let (worker_data, worker_local) = (data.clone(), local.clone());
            let worker_rx = rx.clone();
            let result = tokio::task::spawn_blocking(move || {
                let mut owner =
                    crate::workspace_upgrade::WorkspaceUpgrade::open(&worker_data, &worker_local)?;
                owner.set_progress(Arc::new(move |event| {
                    inner.publish(LocalProgress::Image(event))
                }));
                owner
                    .retry(
                        transaction,
                        &target.source,
                        target.machine_id,
                        &worker_rx,
                        &runtime,
                    )
                    .map_err(|error| {
                        ForwardError::from_forward(error, &owner, Some(&target.source))
                    })?;
                let dto = owner.status_dto(Some(&target.source));
                let journal = owner
                    .take_destination()
                    .ok_or(RuntimeError::RetainedState)?;
                factory.adopt_destination(journal)?;
                Ok(dto)
            })
            .await
            .unwrap_or(Err(ForwardError::Failure(RuntimeError::Unavailable)));
            let reply = vm.finish_forward(&data, &local, result);
            drop(quiesced);
            reply
        })
        .await
        .map_err(|_| RuntimeError::Unavailable)?
    }
    fn publish_fresh(
        &self,
        dto: crate::workspace_fresh::FreshStatusDto,
    ) -> crate::workspace_fresh::FreshStatusDto {
        *self.fresh.lock().unwrap() = Some(dto.clone());
        *self.fresh_plan.lock().unwrap() = None;
        dto
    }
    /// A refusal: nothing was moved or deleted. Folders an earlier fresh workspace left behind
    /// stay reported.
    fn publish_refusal(
        &self,
        reason: crate::workspace_fresh::Refusal,
        restarted: bool,
        needed_bytes: Option<u64>,
    ) -> crate::workspace_fresh::FreshStatusDto {
        use crate::workspace_fresh::FreshStatusDto as Fresh;
        let mut fresh = self.fresh.lock().unwrap();
        let reclaimable = match fresh.as_ref() {
            Some(Fresh::Replaced { reclaimable, .. } | Fresh::Refused { reclaimable, .. }) => {
                reclaimable.clone()
            }
            _ => vec![],
        };
        let dto = Fresh::Refused {
            reason,
            restarted,
            // Only a refusal for space says how much it needs; the renderer accepts the count with no other.
            needed_bytes: needed_bytes
                .filter(|_| reason == crate::workspace_fresh::Refusal::NoSpace),
            reclaimable,
        };
        *fresh = Some(dto.clone());
        *self.fresh_plan.lock().unwrap() = None;
        dto
    }
    /// A second press while the action runs, or while cleanup holds its owner, is answered as
    /// busy without replacing the status that says what is happening.
    fn publish_busy(&self) -> crate::workspace_fresh::FreshStatusDto {
        use crate::workspace_fresh::{FreshStatusDto as Fresh, Refusal};
        let current = self.fresh.lock().unwrap().clone();
        match current {
            Some(Fresh::Refused { .. }) | None => self.publish_refusal(Refusal::Busy, false, None),
            Some(_) => Fresh::refused(Refusal::Busy),
        }
    }
    /// A transaction finished at launch, one whose retired workspace still needs deleting, or
    /// one that could not be finished.
    pub fn seed_fresh(&self, dto: crate::workspace_fresh::FreshStatusDto) {
        if dto.blocks_launch() {
            self.block_fresh();
        }
        self.publish_fresh(dto);
    }
    /// An unfinished fresh workspace keeps the workspace stopped until Bridge finishes it.
    fn block_fresh(&self) {
        self.recovery_blocked
            .store(true, std::sync::atomic::Ordering::Release);
        self.inner.fail(
            "Bridge must finish starting a fresh workspace before starting the local cluster."
                .into(),
            &RuntimeError::RetainedState,
            WorkspaceOperation::Verify,
            false,
        );
    }
    /// Where the fresh-workspace status reads its plan. Native-selected, set once at launch.
    pub fn set_fresh_root(&self, data: std::path::PathBuf, local: std::path::PathBuf) {
        *self.fresh_root.lock().unwrap() = Some((data, local));
        *self.fresh_plan.lock().unwrap() = None;
    }
    /// Lock-free, so a status poll never makes another action busy.
    fn fresh_plan(&self) -> Option<crate::workspace_fresh::FreshPlan> {
        let (_, local) = self.fresh_root.lock().unwrap().clone()?;
        let factory = self.factory.as_ref()?;
        let mut cache = self.fresh_plan.lock().unwrap();
        if let Some((at, plan)) = cache.as_ref() {
            if at.elapsed() < std::time::Duration::from_secs(2) {
                return Some(*plan);
            }
        }
        let plan = crate::workspace_fresh::FreshPlan {
            blocked: crate::workspace_fresh::blocked(&local),
            image: factory.fresh_image(),
        };
        *cache = Some((std::time::Instant::now(), plan));
        Some(plan)
    }
    /// Start a fresh workspace. Every check that can refuse without changing anything runs
    /// first, before the workspace is stopped: another action or cleanup, update history, and
    /// whether a needed download can be reached and fits. The workspace is then stopped through
    /// the ordinary stop path and its native custody released; if that stop is not confirmed
    /// nothing is moved. The transaction retires the workspace, resets the saved AI connection
    /// and lets first install build the new workspace. A refusal leaves the workspace as it was
    /// and starts it again if it was running; a failure after the workspace was set aside keeps
    /// it stopped and is reported as interrupted, never as unchanged. The owned task keeps going
    /// if IPC is dropped.
    pub async fn start_fresh_workspace(
        self: &Arc<Self>,
        data: std::path::PathBuf,
        local: std::path::PathBuf,
        setup: Arc<crate::setup::SetupStore>,
    ) -> crate::workspace_fresh::FreshStatusDto {
        use crate::workspace_fresh::{Failure, FreshStatusDto as Fresh, FreshWorkspace, Refusal};
        let choice = match self.reserve_upgrade_choice() {
            Ok(choice) => choice,
            Err(RuntimeError::Closed) => {
                return self.publish_refusal(Refusal::Unavailable, false, None)
            }
            Err(_) => return self.publish_busy(),
        };
        if self.upgrade_idle().is_err() {
            return self.publish_busy();
        }
        let Some(factory) = self.factory.clone() else {
            return self.publish_refusal(Refusal::Unavailable, false, None);
        };
        // Denial-only, before anything is stopped.
        if let Some(reason) = crate::workspace_fresh::preflight(&data, &local) {
            return self.publish_refusal(reason, false, None);
        }
        // Held from here: cleanup of an earlier fresh workspace refuses now, not after the stop.
        let mut owner = match FreshWorkspace::open(&data, &local) {
            Ok(owner) => owner,
            Err(Refusal::Busy) => return self.publish_busy(),
            Err(reason) => return self.publish_refusal(reason, false, None),
        };
        // Finishing an interrupted transaction needs no download check: its workspace is
        // already set aside.
        if crate::workspace_fresh::admit(&local).is_ok() {
            if let Err((reason, needed)) = factory.fresh_download_check().await {
                return self.publish_refusal(reason, false, needed);
            }
        }
        let was_running = self.status() == LocalVmStatus::Ready;
        // An earlier fresh workspace's settled record, so a panic below is never read as this one's.
        let settled_before = crate::workspace_fresh::settled_transaction(&local);
        let judged = local.clone();
        self.publish_fresh(Fresh::Replacing);
        let vm = self.clone();
        tokio::spawn(async move {
            // Never move a disk a running VM may hold: an unconfirmed stop refuses here, and
            // the quiescence guard keeps the workspace quarantined as for any other action.
            let quiesced = match vm.quiesce_with_choice(choice).await {
                Ok(quiesced) => quiesced,
                Err(_) => return vm.publish_refusal(Refusal::StopUnconfirmed, false, None),
            };
            let worker_local = local.clone();
            let result = tokio::task::spawn_blocking(move || {
                let settled =
                    owner.replace(&setup, &crate::runtime::credential_store::OsCredentialStore);
                settled.map(|settled| {
                    let paths = owner.display_paths(&settled.reclaimable);
                    (settled, paths)
                })
            })
            .await
            // Whatever a panic interrupted, the launch gate decides what may start.
            .unwrap_or_else(|_| {
                Err(crate::workspace_fresh::after_panic(
                    &worker_local,
                    settled_before,
                ))
            });
            let (settled, reclaimable) = match result {
                Ok(value) => value,
                Err(Failure::Refused(reason)) => {
                    // Nothing moved. Start the workspace again if the action stopped it.
                    drop(quiesced);
                    let restarted = was_running && {
                        let mut state = vm.inner.state.lock().unwrap();
                        if !state.terminal {
                            state.phase = LocalVmStatus::Cancelled;
                            state.progress = None;
                            vm.start_locked(&mut state);
                        }
                        state.phase == LocalVmStatus::Preparing
                    };
                    return vm.publish_refusal(reason, restarted, None);
                }
                Err(failure) => {
                    // Set aside but not finished: no workspace may start until Bridge finishes.
                    drop(quiesced);
                    vm.block_fresh();
                    return vm.publish_fresh(match failure {
                        Failure::Conflict(found) => Fresh::Conflict {
                            found: crate::workspace_fresh::display_names(&local, &found),
                        },
                        Failure::Interrupted(transaction) => Fresh::Interrupted { transaction },
                        Failure::Refused(_) => unreachable!(),
                    });
                }
            };
            // The old workspace's conversations, runs and tasks went with it.
            vm.retire_workspace_state();
            let upgrade = crate::workspace_upgrade::query_upgrade_status(
                &data,
                &local,
                native::upgrade_source().as_ref(),
            )
            .unwrap_or_else(|error| {
                UpgradeStatusDto::conflict(crate::workspace_upgrade::classify_error(&error))
            });
            vm.cache_upgrade_status(upgrade);
            let cleaning = !reclaimable.is_empty();
            let dto = vm.publish_fresh(Fresh::Replaced {
                transaction: settled.transaction,
                ai: settled.ai,
                reclaimable,
                cleaning,
            });
            vm.clear_upgrade_busy();
            {
                // First install, as on a new computer: the factory creates a new installation.
                let mut state = vm.inner.state.lock().unwrap();
                if !state.terminal {
                    state.phase = LocalVmStatus::Cancelled;
                    state.progress = None;
                    vm.recovery_blocked
                        .store(false, std::sync::atomic::Ordering::Release);
                    vm.start_locked(&mut state);
                }
            }
            drop(quiesced);
            if cleaning {
                vm.clean_fresh_workspace(data, local);
            }
            dto
        })
        .await
        // A panic past the stop is judged from disk as above: unchanged only when nothing moved.
        .unwrap_or_else(|_| {
            match crate::workspace_fresh::after_panic(&judged, settled_before) {
                Failure::Refused(reason) => self.publish_refusal(reason, false, None),
                Failure::Interrupted(transaction) => {
                    self.block_fresh();
                    self.publish_fresh(Fresh::Interrupted { transaction })
                }
                Failure::Conflict(found) => {
                    self.block_fresh();
                    self.publish_fresh(Fresh::Conflict {
                        found: crate::workspace_fresh::display_names(&judged, &found),
                    })
                }
            }
        })
    }
    /// Delete retired workspaces in the background. What cannot be deleted stays reported as
    /// reclaimable space, whichever fresh-workspace status is showing; it never fails the
    /// action that retired it.
    pub fn clean_fresh_workspace(
        self: &Arc<Self>,
        data: std::path::PathBuf,
        local: std::path::PathBuf,
    ) {
        let vm = self.clone();
        tokio::task::spawn_blocking(move || {
            use crate::workspace_fresh::FreshStatusDto as Fresh;
            let remaining = crate::workspace_fresh::FreshWorkspace::open(&data, &local)
                .and_then(|owner| owner.clean().map(|names| owner.display_paths(&names)));
            let mut fresh = vm.fresh.lock().unwrap();
            match fresh.as_mut() {
                Some(Fresh::Replaced {
                    reclaimable,
                    cleaning,
                    ..
                }) => {
                    *cleaning = false;
                    if let Ok(paths) = remaining {
                        *reclaimable = paths;
                    }
                }
                Some(Fresh::Refused { reclaimable, .. }) => {
                    if let Ok(paths) = remaining {
                        *reclaimable = paths;
                    }
                }
                _ => {}
            }
        });
    }
    /// Select authority and mark startup Closing atomically with Ready publication.
    pub async fn cancel_workspace_upgrade(&self) -> Result<UpgradeCancelOutcome, RuntimeError> {
        let completion = {
            let mut state = self.inner.state.lock().unwrap();
            if state.terminal
                || state.stopped == Some(false)
                || (state.closing && state.upgrade_cancel.as_ref().is_some_and(|c| c.startup))
            {
                return Ok(UpgradeCancelOutcome::NotCancellable);
            }
            let Some(cancel) = state.upgrade_cancel.as_mut() else {
                return Ok(UpgradeCancelOutcome::NotCancellable);
            };
            cancel.source = UpgradeCancellationSource::User;
            cancel.signal.send_replace(true);
            if !cancel.startup {
                return Ok(UpgradeCancelOutcome::Requested);
            }
            self.begin_stop(&mut state, false)
        };
        let outcome = Self::join_stop(completion).await?;
        let state = self.inner.state.lock().unwrap();
        if state.terminal {
            return Err(RuntimeError::Closed);
        }
        if outcome.upgrade_startup_failed {
            return Err(RuntimeError::Unavailable);
        }
        Ok(UpgradeCancelOutcome::Completed)
    }
    /// Atomic Run/Chat/Keep admission, separate from each bounded VM request.
    pub fn try_authoring(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let state = self.inner.state.lock().unwrap();
        if state.stopped == Some(false)
            || state.workspace_failure.as_ref().is_some_and(|failure| {
                matches!(
                    failure.cause,
                    crate::runtime::types::WorkspaceCause::ForcedStop
                        | crate::runtime::types::WorkspaceCause::StopUnconfirmed
                )
            })
        {
            return None;
        }
        self.authoring.lock().unwrap().clone().try_lock_owned().ok()
    }
    /// Reject a captured operation whose admission belongs to an earlier boot.
    pub fn authoring_current(&self, lease: &tokio::sync::OwnedMutexGuard<()>) -> bool {
        Arc::ptr_eq(
            &self.authoring.lock().unwrap(),
            tokio::sync::OwnedMutexGuard::mutex(lease),
        )
    }
    pub fn status(&self) -> LocalVmStatus {
        self.inner.state.lock().unwrap().phase
    }
    /// Native-set only; latches true and never clears within this process.
    /// Main sets this once from startup recovery; later replace/retry/restore
    /// completions in this same process must call it again on success.
    pub fn set_workspace_replaced(&self, replaced: bool) {
        if replaced {
            self.workspace_replaced
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }
    pub fn workspace_replaced(&self) -> bool {
        self.workspace_replaced
            .load(std::sync::atomic::Ordering::Acquire)
    }
    /// Acknowledgment retained by the native session, independent of renderer reloads.
    pub fn model_connected(&self) -> bool {
        let state = self.inner.state.lock().unwrap();
        !state.closing && state.phase == LocalVmStatus::Ready && state.model_connected
    }
    pub fn run_cancel_supported(&self) -> bool {
        let state = self.inner.state.lock().unwrap();
        !state.closing && state.phase == LocalVmStatus::Ready && state.run_cancel_supported
    }
    /// A successful guest observation can invalidate an earlier Connect acknowledgment.
    pub fn clear_model_acknowledgment(&self) {
        self.inner.state.lock().unwrap().model_connected = false;
    }
    fn snapshot(&self, mut snapshot: crate::setup::SetupSnapshot) -> crate::setup::SetupSnapshot {
        let plan = self.fresh_plan();
        let state = self.inner.state.lock().unwrap();
        snapshot.workspace_replaced = self.workspace_replaced();
        snapshot.workspace_fresh = self.fresh.lock().unwrap().clone();
        snapshot.workspace_fresh_plan = plan;
        snapshot.workspace_progress = state.progress.as_ref().map(ProgressClock::snapshot);
        snapshot.preflight_failure = if state.phase == LocalVmStatus::Failed {
            state.preflight_failure
        } else {
            None
        };
        snapshot.workspace_failure = if state.phase == LocalVmStatus::Failed {
            state.workspace_failure.clone()
        } else {
            None
        };
        // Publish phase, failure text and model availability from the same observation.
        snapshot
            .with_model_support(MODEL_IMAGE_AVAILABLE)
            .with_local_vm(state.phase.as_str(), state.failure.clone())
            .with_model(
                if state.phase == LocalVmStatus::Ready && MODEL_IMAGE_AVAILABLE {
                    "available"
                } else {
                    "locked"
                },
            )
    }
    fn publish_startup_consumption(
        &self,
        consumed: Option<bool>,
        quarantine: Option<&'static str>,
    ) {
        let mut cache = self.upgrade_cache.lock().unwrap();
        if quarantine.is_some() {
            self.upgrading
                .store(true, std::sync::atomic::Ordering::Release);
            cache.get_or_insert_with(UpgradeStatusDto::none);
        }
        let Some(dto) = cache.as_mut().filter(|dto| {
            (quarantine.is_some() || dto.state == "fresh")
                && dto.error != Some("forcedStop")
                && (dto.error != Some("stopUnconfirmed") || quarantine == Some("forcedStop"))
        }) else {
            return;
        };
        if consumed == Some(false) && quarantine.is_none() {
            return;
        }
        dto.busy = false;
        if consumed == Some(true) && quarantine.is_none() {
            dto.state = "consumed";
        } else {
            dto.state = "conflict";
            dto.error = quarantine.or(Some("unknown"));
            dto.can_replace = false;
            dto.can_restore = false;
            dto.can_cancel = false;
        }
        self.upgrade_cache_revision
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    fn publish_ready(&self) {
        // Defensive Ready publication shares refresh's cache -> State lock order.
        let mut cache = self.upgrade_cache.lock().unwrap();
        let mut state = self.inner.state.lock().unwrap();
        if state.closing {
            return;
        }
        state.phase = LocalVmStatus::Ready;
        state.upgrade_cancel = None;
        state.progress = None;
        // Mutate only current Fresh; never replace newer recovery/quarantine data.
        if let Some(dto) = cache.as_mut().filter(|dto| dto.state == "fresh") {
            dto.state = "consumed";
            dto.busy = false;
            self.upgrade_cache_revision
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    pub fn start(self: &Arc<Self>) {
        let mut state = self.inner.state.lock().unwrap();
        self.start_locked(&mut state);
    }
    fn start_locked(self: &Arc<Self>, state: &mut State) {
        if state.terminal
            || self
                .recovery_blocked
                .load(std::sync::atomic::Ordering::Acquire)
            || self.upgrading.load(std::sync::atomic::Ordering::Acquire)
            || state.closing
            || !matches!(
                state.phase,
                LocalVmStatus::Idle | LocalVmStatus::Cancelled | LocalVmStatus::Failed
            )
        {
            return;
        }
        let Some(factory) = self.factory.clone() else {
            return;
        };
        // Unknown work on an old boot must not own a new workspace's admission.
        *self.authoring.lock().unwrap() = Arc::new(AsyncMutex::new(()));
        state.phase = LocalVmStatus::Preparing;
        state.boot = state.boot.wrapping_add(1);
        state.lost = false;
        state.model_connected = false;
        // A new boot is a new Sessions connection: a busy first read must not report the old one.
        {
            let mut sessions = self.sessions_boot.lock().unwrap();
            sessions.0 += 1;
            sessions.1 = None;
        }
        state.run_cancel_supported = false;
        state.failure = None;
        state.preflight_failure = None;
        state.workspace_failure = None;
        state.upgrade_startup_failed = false;
        // No stage has begun: image progress and phase changes name the real one as it starts.
        state.operation = WorkspaceOperation::Begin;
        state.close_started = false;
        state.stopped = None;
        state.progress = None;
        *self.close_origin.lock().unwrap() = None;
        state.cancelled = watch::channel(false).0;
        state.completion = watch::channel(None).0;
        let cancelled = state.cancelled.subscribe();
        let upgrade_startup = state.upgrade_cancel.as_ref().is_some_and(|c| c.startup);
        let inner = self.inner.clone();
        let vm = self.clone();
        // Stored before releasing the admission lock. Dropping an IPC waiter does
        // not drop this task or any installation/handshake job it awaits.
        state.startup = Some(tokio::spawn(async move {
            let progress = {
                let i = inner.clone();
                Arc::new(move |phase| i.publish(phase))
            };
            let result = factory.launch(cancelled.clone(), progress).await;
            let cancelled_error = *cancelled.borrow()
                && matches!(
                    &result,
                    Err(RuntimeError::Closed
                        | RuntimeError::Image(crate::runtime::image_types::ImageError::Cancelled))
                );
            // Native preflight/version policy and the engine check refuse before creating
            // a session. Its retained journal still needs explicit release for replacement.
            let custody_safe = result.is_ok()
                || cancelled_error
                || matches!(&result, Err(RuntimeError::Preflight(_)
                    | RuntimeError::EngineIncomplete(_)
                    | RuntimeError::Image(crate::runtime::image_types::ImageError::WorkspaceUpdateRequired
                        | crate::runtime::image_types::ImageError::WorkspaceVersionUnsupported)));
            // Launch has joined native cleanup. Sample custody before taking facade locks.
            let consumed = if result.is_ok() {
                Some(true)
            } else {
                // A failed journal write may rename before its in-memory phase changes.
                factory
                    .creation_consumed()
                    .filter(|consumed| *consumed || custody_safe)
            };
            let quarantine = result.as_ref().err().and_then(|error| {
                match WorkspaceFailure::from_error(error, WorkspaceOperation::Start).cause {
                    crate::runtime::types::WorkspaceCause::ForcedStop => Some("forcedStop"),
                    crate::runtime::types::WorkspaceCause::StopUnconfirmed => {
                        Some("stopUnconfirmed")
                    }
                    _ => None,
                }
            });
            vm.publish_startup_consumption(consumed, quarantine);
            let mut session = inner.session.lock().await;
            match result {
                Ok(live) => {
                    inner.state.lock().unwrap().run_cancel_supported = live.run_cancel_supported();
                    *session = Some(live);
                    vm.publish_ready();
                    drop(session);
                    vm.watch_ready();
                }
                Err(
                    RuntimeError::Closed
                    | RuntimeError::Image(crate::runtime::image_types::ImageError::Cancelled),
                ) if cancelled_error => {}
                Err(error) => {
                    let operation = {
                        let mut state = inner.state.lock().unwrap();
                        state.upgrade_startup_failed = upgrade_startup;
                        state.operation
                    };
                    inner.fail(
                        format!("Starting the local VM failed: {}", failure_reason(&error)),
                        &error,
                        operation,
                        matches!(
                            WorkspaceFailure::from_error(&error, operation).cause,
                            crate::runtime::types::WorkspaceCause::StopUnconfirmed
                                | crate::runtime::types::WorkspaceCause::ForcedStop
                        ),
                    )
                }
            }
            custody_safe
        }));
    }
    /// Native callers keep typed results local; renderer commands wrap fixed work only.
    /// Closing during admitted work returns Closed after completion; effects may have applied.
    pub async fn with_client<T: Send + 'static>(
        &self,
        work: impl FnOnce(bridge_runtime_protocol::Uuid, &mut VmClient) -> T + Send + 'static,
    ) -> Result<T, RuntimeError> {
        let Some(boot) = self.inner.ready_boot() else {
            return Err(RuntimeError::Unavailable);
        };
        let mut session = self
            .inner
            .session
            .clone()
            .try_lock_owned()
            .map_err(|_| RuntimeError::Busy)?;
        let inner = self.inner.clone();
        let (result, lost) = tokio::task::spawn_blocking(move || {
            if !inner.ready() {
                return (Err(RuntimeError::Closed), false);
            }
            let mut work = Some(work);
            let mut result = None;
            let Some(live) = session.as_mut() else {
                return (Err(RuntimeError::Unavailable), false);
            };
            let used = live.with_client(&mut |id, client| {
                let work = work.take().ok_or(RuntimeError::Unavailable)?;
                result = Some(work(id, client));
                Ok(())
            });
            // A request that finds the workspace gone says so for every later one.
            let lost = live.lost();
            let result = used.and_then(|()| {
                if !inner.ready() {
                    return Err(RuntimeError::Closed);
                }
                result.ok_or(RuntimeError::Unavailable)
            });
            (result, lost)
        })
        .await
        .map_err(|_| RuntimeError::Unavailable)?;
        if lost {
            self.retire_lost(boot);
        }
        result
    }
    /// Hold the current workspace's identity for a local authoring operation.
    pub async fn with_authoring_identity<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(WorkspaceIdentity) -> T + Send + 'static,
    ) -> Result<T, RuntimeError> {
        let lease = self.try_authoring().ok_or(RuntimeError::Busy)?;
        self.with_client_identity(Arc::new(lease), move |workspace, _| work(workspace))
            .await
    }
    /// Hold live session custody under a previously acquired authoring lease.
    pub async fn with_client_identity<T: Send + 'static>(
        self: &Arc<Self>,
        admission: Arc<tokio::sync::OwnedMutexGuard<()>>,
        work: impl FnOnce(WorkspaceIdentity, &mut VmClient) -> T + Send + 'static,
    ) -> Result<T, RuntimeError> {
        let Some(boot) = self.inner.ready_boot() else {
            return Err(RuntimeError::Unavailable);
        };
        let session = self
            .inner
            .session
            .clone()
            .try_lock_owned()
            .map_err(|_| RuntimeError::Busy)?;
        let vm = self.clone();
        let (result, lost) = tokio::task::spawn_blocking(move || {
            // Release the session before admitting more authoring work, even if
            // the caller drops its future while the blocking work is in progress.
            let lease = admission;
            let mut session = session;
            if !vm.inner.ready() {
                return (Err(RuntimeError::Closed), false);
            }
            let mut work = Some(work);
            let mut result = None;
            let Some(live) = session.as_mut() else {
                return (Err(RuntimeError::Unavailable), false);
            };
            let Some(identity) = live.workspace_identity() else {
                return (Err(RuntimeError::Unavailable), false);
            };
            if identity.installation.is_nil() || identity.generation == 0 {
                return (Err(RuntimeError::Unavailable), false);
            }
            let used = live.with_client(&mut |installation, client| {
                if !vm.authoring_current(&lease) {
                    return Err(RuntimeError::Closed);
                }
                if installation != identity.installation {
                    return Err(RuntimeError::RetainedState);
                }
                let work = work.take().ok_or(RuntimeError::Unavailable)?;
                result = Some(work(identity, client));
                Ok(())
            });
            let lost = live.lost();
            let result = used.and_then(|()| {
                if !vm.inner.ready() {
                    return Err(RuntimeError::Closed);
                }
                result.ok_or(RuntimeError::Unavailable)
            });
            (result, lost)
        })
        .await
        .map_err(|_| RuntimeError::Unavailable)?;
        if lost {
            self.retire_lost(boot);
        }
        result
    }
    /// Every two seconds while the workspace is Ready: whether its VM is still there, without
    /// asking the guest anything. A session busy with a request is skipped; that request
    /// reports a lost workspace itself when it ends.
    fn watch_ready(self: &Arc<Self>) {
        let Some(boot) = self.inner.ready_boot() else {
            return;
        };
        let vm = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let Some(vm) = vm.upgrade() else { return };
                if vm.inner.ready_boot() != Some(boot) {
                    return;
                }
                let Ok(mut session) = vm.inner.session.clone().try_lock_owned() else {
                    continue;
                };
                let lost = tokio::task::spawn_blocking(move || {
                    session.as_mut().is_some_and(|live| live.lost())
                })
                .await
                .unwrap_or(false);
                if lost {
                    vm.retire_lost(boot);
                    return;
                }
            }
        });
    }
    /// The running workspace stopped by itself. Stop and release its session as an ordinary
    /// stop does, then report it as stopped: Restart starts it again without quitting Bridge.
    /// A stop that cannot be confirmed keeps the workspace quarantined, as any failed stop does.
    fn retire_lost(&self, boot: u64) {
        let mut state = self.inner.state.lock().unwrap();
        if state.closing || state.phase != LocalVmStatus::Ready || state.boot != boot {
            return;
        }
        state.lost = true;
        state.model_connected = false;
        let _ = self.begin_stop(&mut state, false);
    }
    /// Overview Sessions: one read-only Sessions action on the running VM, with the boot that
    /// answered it.
    pub async fn sessions_request(
        &self,
        action: bridge_runtime_protocol::EngineActionWire,
    ) -> Result<
        (
            bridge_runtime_protocol::Uuid,
            std::io::Result<bridge_runtime_protocol::OrkaReply>,
        ),
        RuntimeError,
    > {
        let _turn = self.overview_turn().await;
        let start = self.sessions_boot.lock().unwrap().0;
        let answer = self
            .with_client(move |_, client| (client.boot_nonce(), client.sessions_request(action)))
            .await?;
        self.note_sessions_boot(start, answer.0);
        Ok(answer)
    }
    /// Record the boot that answered, unless a workspace start came after the request began.
    fn note_sessions_boot(&self, start: u64, boot: bridge_runtime_protocol::Uuid) {
        let mut sessions = self.sessions_boot.lock().unwrap();
        if sessions.0 == start {
            sessions.1 = Some(boot);
        }
    }
    /// Waits for Overview's other read of this workspace, if one is under way.
    pub async fn overview_turn(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.overview_turn.clone().lock_owned().await
    }
    pub fn sessions_boot(&self) -> Option<bridge_runtime_protocol::Uuid> {
        self.sessions_boot.lock().unwrap().1
    }
    pub async fn workspace_catalog(
        &self,
        setup: Arc<crate::setup::SetupStore>,
    ) -> Result<crate::catalog::CatalogReply, crate::catalog::CatalogError> {
        use crate::catalog::CatalogError;
        if !crate::catalog::IMAGE_AVAILABLE {
            return Err(CatalogError::CatalogUnavailable);
        }
        let failure = CatalogError::CatalogUnavailable;
        if !self.model_connected() {
            return Err(failure);
        }
        let result = self
            .with_client(move |id, client| setup.workspace_catalog(id, client))
            .await
            .map_err(CatalogError::from)?
            .map_err(|_| CatalogError::CatalogUnavailable)?;
        if !self.model_connected() {
            return Err(failure);
        }
        Ok(result)
    }
    /// `model` is the Copilot model the person confirmed; a saved connection keeps its own.
    pub async fn connect_model(
        &self,
        setup: Arc<crate::setup::SetupStore>,
        model: Option<String>,
    ) -> Result<crate::setup::ModelSetupState, crate::setup::SetupError> {
        self.connect_model_choice(setup, None, model).await
    }
    pub async fn connect_saved_key_model(
        &self,
        setup: Arc<crate::setup::SetupStore>,
        vendor: bridge_runtime_protocol::ModelVendor,
    ) -> Result<crate::setup::ModelSetupState, crate::setup::SetupError> {
        self.connect_model_choice(setup, Some(vendor), None).await
    }
    async fn connect_model_choice(
        &self,
        setup: Arc<crate::setup::SetupStore>,
        vendor: Option<bridge_runtime_protocol::ModelVendor>,
        model: Option<String>,
    ) -> Result<crate::setup::ModelSetupState, crate::setup::SetupError> {
        if !MODEL_IMAGE_AVAILABLE {
            return Err(crate::setup::SetupError::model("modelGuest"));
        }
        let runtime = tokio::runtime::Handle::current();
        let inner = self.inner.clone();
        self.with_client(move |id, client| {
            let result = if let Some(vendor) = vendor {
                setup.connect_saved_key_model(
                    id,
                    vendor,
                    client,
                    &crate::runtime::credential_store::OsCredentialStore,
                )
            } else {
                setup.connect_stored_model(
                    id,
                    model.as_deref(),
                    client,
                    &crate::runtime::credential_store::OsCredentialStore,
                    || runtime.block_on(crate::runtime::credentials::capture_stored_github_token()),
                )
            };
            // The owned worker retains details even if its IPC waiter is dropped.
            inner.model_result(&result);
            result
        })
        .await
        .map_err(|error| {
            crate::setup::SetupError::model(if matches!(error, RuntimeError::Busy) {
                "modelBusy"
            } else {
                "modelSession"
            })
        })?
    }
    pub async fn connect_key_model(
        &self,
        setup: Arc<crate::setup::SetupStore>,
        vendor: bridge_runtime_protocol::ModelVendor,
        key: String,
    ) -> Result<crate::setup::ModelSetupState, crate::setup::SetupError> {
        if !MODEL_IMAGE_AVAILABLE {
            return Err(crate::setup::SetupError::model("modelGuest"));
        }
        let inner = self.inner.clone();
        self.with_client(move |id, client| {
            let result = setup.connect_key_model(
                id,
                vendor,
                &key,
                client,
                &crate::runtime::credential_store::OsCredentialStore,
            );
            // As with Copilot, the owned worker outlives a dropped IPC waiter.
            inner.model_result(&result);
            result
        })
        .await
        .map_err(|error| {
            crate::setup::SetupError::model(if matches!(error, RuntimeError::Busy) {
                "modelBusy"
            } else {
                "modelSession"
            })
        })?
    }
    /// Setup-only preparation shares VM custody with Connect/Remove, never general reconnect.
    pub async fn prepare_example(
        &self,
        setup: Arc<crate::setup::SetupStore>,
        folder: Arc<crate::agent_folder::AgentFolder>,
    ) -> Result<(String, &'static str), &'static str> {
        if !self.model_connected() {
            return Err("Connect the AI before preparing the example.");
        }
        self.with_client(move |_, _| {
            let binding = setup
                .model_binding_status()
                .map_err(|_| "The AI connection is unavailable.")?;
            if binding.unknown {
                return Err("The AI connection is unavailable.");
            }
            let connection = binding
                .connection
                .ok_or("The AI connection is unavailable.")?;
            let pair = crate::agent_folder::example_for_model(&connection.selection.model)
                .ok_or("The example model is unavailable.")?;
            folder.prepare_example_model(&connection.selection.model)?;
            Ok(pair)
        })
        .await
        .map_err(|error| {
            if matches!(error, RuntimeError::Busy) {
                "exampleBusy"
            } else {
                "The local cluster is unavailable."
            }
        })?
    }
    pub async fn reset_model(
        &self,
        setup: Arc<crate::setup::SetupStore>,
    ) -> Result<crate::setup::ModelSetupState, crate::setup::SetupError> {
        let inner = self.inner.clone();
        self.with_client(move |id, _client| {
            let result = setup
                .reset_mismatched_model(id, &crate::runtime::credential_store::OsCredentialStore);
            // A refused reset must not invalidate a newer, current-install connection.
            inner.model_reset_result(&result);
            result
        })
        .await
        .map_err(|error| {
            crate::setup::SetupError::model(if matches!(error, RuntimeError::Busy) {
                "modelBusy"
            } else {
                "modelSession"
            })
        })?
    }
    pub async fn remove_model(
        &self,
        setup: Arc<crate::setup::SetupStore>,
    ) -> Result<crate::setup::ModelSetupState, crate::setup::SetupError> {
        let inner = self.inner.clone();
        self.with_client(move |id, client| {
            let result = setup.sign_out_model(
                id,
                Some(client),
                &crate::runtime::credential_store::OsCredentialStore,
            );
            // Even a failed remove may already have stopped the guest model.
            inner.model_result(&result);
            result
        })
        .await
        .map_err(|error| {
            crate::setup::SetupError::model(if matches!(error, RuntimeError::Busy) {
                "modelBusy"
            } else {
                "modelSession"
            })
        })?
    }
    fn publish_close(&self, state: &mut State) {
        // Metadata precedes publication; idle native sessions must not grant a
        // fresh interval after other shutdown work or delayed observation.
        self.close_origin
            .lock()
            .unwrap()
            .get_or_insert_with(std::time::Instant::now);
        state.cancelled.send_replace(true);
    }
    pub fn request_close(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.terminal = true;
        if state.stopped == Some(true) {
            state.phase = LocalVmStatus::Closed;
        } else if state.stopped.is_none() {
            state.phase = LocalVmStatus::Closing;
        }
        state.closing = true;
        state.progress = None;
        self.publish_close(&mut state);
        if let Some(cancel) = state.upgrade_cancel.as_mut() {
            cancel.source = UpgradeCancellationSource::Terminal;
            cancel.signal.send_replace(true);
        }
    }
    pub async fn cancel(&self) -> Result<(), RuntimeError> {
        self.stop(false).await
    }
    pub async fn shutdown(&self) -> Result<(), RuntimeError> {
        self.request_close();
        // Owned forward work retains choice through filework, adoption and retirement.
        let _choice = self.choice.lock().await;
        self.stop(true).await
    }
    async fn stop(&self, terminal: bool) -> Result<(), RuntimeError> {
        let completion = {
            let mut state = self.inner.state.lock().unwrap();
            self.begin_stop(&mut state, terminal)
        };
        Self::join_stop(completion).await.map(|_| ())
    }
    fn begin_stop(
        &self,
        state: &mut State,
        terminal: bool,
    ) -> watch::Receiver<Option<StopOutcome>> {
        state.terminal |= terminal;
        if !state.close_started {
            state.closing = true;
            state.phase = LocalVmStatus::Closing;
            state.progress = None;
            self.publish_close(state);
            state.close_started = true;
            let startup = state.startup.take();
            let inner = self.inner.clone();
            let lost = state.lost;
            // Custody survives dropped cancel, change and shutdown IPC waiters.
            tokio::spawn(async move {
                let started = match startup {
                    Some(task) => matches!(task.await, Ok(true)),
                    None => true,
                };
                let mut session = inner.session.clone().lock_owned().await;
                let stop_inner = inner.clone();
                let stopped = tokio::task::spawn_blocking(move || {
                    match session.as_mut().map_or(Ok(()), |s| s.stop()) {
                        Ok(()) => {
                            session.take();
                            true
                        }
                        // A VM that already exited cannot stop cleanly. Its native stop still
                        // observed the end of every process and released the workspace's
                        // files, so the session goes and its journal returns for a restart.
                        Err(error)
                            if lost
                                && WorkspaceFailure::from_error(
                                    &error,
                                    WorkspaceOperation::Stop,
                                )
                                .cause
                                    == crate::runtime::types::WorkspaceCause::ForcedStop =>
                        {
                            session.take();
                            true
                        }
                        Err(error) => {
                            // Never replace a late session whose native stop failed.
                            stop_inner.fail(
                                format!("Stopping the local VM failed: {}", failure_reason(&error)),
                                &error,
                                WorkspaceOperation::Stop,
                                true,
                            );
                            false
                        }
                    }
                })
                .await
                .unwrap_or(false)
                    && started;
                let mut state = inner.state.lock().unwrap();
                state.phase = if !stopped {
                    LocalVmStatus::Failed
                } else if state.terminal {
                    LocalVmStatus::Closed
                } else if state.upgrade_startup_failed {
                    LocalVmStatus::Failed
                } else if lost {
                    state.failure = Some(
                        "The workspace stopped unexpectedly: its VM is no longer running.".into(),
                    );
                    state.preflight_failure = None;
                    state.workspace_failure = Some(WorkspaceFailure::new(
                        WorkspaceOperation::Serve,
                        crate::runtime::types::WorkspaceCause::Exited,
                        [],
                    ));
                    state.progress = None;
                    LocalVmStatus::Failed
                } else {
                    LocalVmStatus::Cancelled
                };
                state.lost = false;
                state.stopped = Some(stopped);
                if state.upgrade_cancel.as_ref().is_some_and(|c| c.startup) {
                    state.upgrade_cancel = None;
                }
                state.closing = state.terminal || !stopped;
                let outcome = StopOutcome {
                    custody_safe: stopped,
                    upgrade_startup_failed: state.upgrade_startup_failed,
                };
                state.completion.send_replace(Some(outcome));
            });
        }
        state.completion.subscribe()
    }
    async fn join_stop(
        mut completion: watch::Receiver<Option<StopOutcome>>,
    ) -> Result<StopOutcome, RuntimeError> {
        loop {
            if let Some(outcome) = *completion.borrow_and_update() {
                return if outcome.custody_safe {
                    Ok(outcome)
                } else {
                    Err(RuntimeError::Unavailable)
                };
            }
            completion
                .changed()
                .await
                .map_err(|_| RuntimeError::Unavailable)?;
        }
    }
}
#[cfg(test)]
#[test]
fn facade_cancel_without_authority_is_not_cancellable_even_with_reserved_choice() {
    let vm = LocalVm::unavailable();
    let choice = vm.reserve_upgrade_choice().unwrap();
    let status = vm.status();
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(vm.cancel_workspace_upgrade());
    drop(choice);
    assert!(matches!(result, Ok(UpgradeCancelOutcome::NotCancellable)));
    assert_eq!(vm.status(), status);
}

#[cfg(test)]
#[test]
fn facade_upgrade_admission_does_not_trust_incomplete_or_absent_cache() {
    for phase in [
        LocalVmStatus::Preparing,
        LocalVmStatus::Installing,
        LocalVmStatus::Starting,
    ] {
        for cached in [false, true] {
            let vm = LocalVm::unavailable();
            vm.inner.state.lock().unwrap().phase = phase;
            if cached {
                let mut dto = crate::workspace_upgrade::UpgradeStatusDto::none();
                dto.state = "incomplete";
                vm.cache_upgrade_status(dto);
            }
            assert!(
                matches!(vm.upgrade_idle(), Err(RuntimeError::Busy)),
                "{phase:?}, cached={cached}"
            );
            assert_eq!(vm.status(), phase);
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn facade_failed_poll_keeps_startup_publication_and_rejects_old_owner_completion() {
    for consumed in [Some(true), None] {
        let vm = LocalVm::unavailable();
        let mut fresh = UpgradeStatusDto::none();
        fresh.state = "fresh";
        fresh.transaction = Some(bridge_runtime_protocol::Uuid::new_v4());
        fresh.created_at = Some(123);
        fresh.can_restore = true;
        vm.cache_upgrade_status(fresh);
        vm.inner.state.lock().unwrap().phase = LocalVmStatus::Starting;
        let revision = vm
            .upgrade_cache_revision
            .load(std::sync::atomic::Ordering::Relaxed);
        let read = vm.upgrade_status("unused".into(), "unused".into());
        vm.publish_startup_consumption(consumed, None);
        vm.inner.fail(
            "fixture".into(),
            &RuntimeError::Unavailable,
            WorkspaceOperation::Start,
            false,
        );
        assert_eq!(vm.status(), LocalVmStatus::Failed);
        let before = serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap();
        let published = vm
            .upgrade_cache_revision
            .load(std::sync::atomic::Ordering::Relaxed);
        assert_ne!(published, revision);
        let dto = read.await;
        assert_eq!(
            dto.state,
            if consumed == Some(true) {
                "consumed"
            } else {
                "conflict"
            }
        );
        assert!(!dto.busy && !dto.can_cancel && !dto.can_replace);
        assert_eq!(dto.can_restore, consumed == Some(true));
        assert_eq!(serde_json::to_value(Some(dto)).unwrap(), before);
        assert!(matches!(
            vm.complete_upgrade_refresh(revision, Ok(UpgradeStatusDto::none())),
            Err(RuntimeError::Busy)
        ));
        assert_eq!(
            serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap(),
            before
        );
        assert_eq!(
            vm.upgrade_cache_revision
                .load(std::sync::atomic::Ordering::Relaxed),
            published
        );
    }
}

#[cfg(test)]
#[tokio::test]
async fn facade_poll_projects_all_cached_phases_without_writing_cache_or_history() {
    for phase in [
        LocalVmStatus::NotIntegrated,
        LocalVmStatus::Idle,
        LocalVmStatus::Preparing,
        LocalVmStatus::Installing,
        LocalVmStatus::Starting,
        LocalVmStatus::Ready,
        LocalVmStatus::Closing,
        LocalVmStatus::Closed,
        LocalVmStatus::Cancelled,
        LocalVmStatus::Failed,
    ] {
        for initial in [None, Some("fresh"), Some("consumed"), Some("conflict")] {
            for upgrading in [false, true] {
                let vm = LocalVm::unavailable();
                if let Some(initial) = initial {
                    let mut dto = if initial == "conflict" {
                        UpgradeStatusDto::conflict(Some("integrity"))
                    } else {
                        UpgradeStatusDto::none()
                    };
                    dto.state = initial;
                    dto.transaction = Some(bridge_runtime_protocol::Uuid::new_v4());
                    dto.created_at = Some(123);
                    dto.can_restore = initial != "conflict";
                    vm.cache_upgrade_status(dto);
                }
                let _rx = vm.upgrade_cancellation();
                {
                    let mut state = vm.inner.state.lock().unwrap();
                    state.phase = phase;
                    state.closing = phase == LocalVmStatus::Closing;
                    state.terminal = phase == LocalVmStatus::Closed;
                    state.upgrade_cancel.as_mut().unwrap().startup = true;
                }
                vm.upgrading
                    .store(upgrading, std::sync::atomic::Ordering::Release);
                let before = serde_json::to_vec(&*vm.upgrade_cache.lock().unwrap()).unwrap();
                let revision = vm
                    .upgrade_cache_revision
                    .load(std::sync::atomic::Ordering::Relaxed);
                for _ in 0..2 {
                    let dto = vm.upgrade_status("unused".into(), "unused".into()).await;
                    let ready =
                        !upgrading && phase == LocalVmStatus::Ready && initial == Some("fresh");
                    assert_eq!(
                        dto.state,
                        if ready {
                            "consumed"
                        } else {
                            initial.unwrap_or("conflict")
                        }
                    );
                    assert_eq!(
                        dto.error,
                        if initial.is_none() {
                            Some("unknown")
                        } else if initial == Some("conflict") {
                            Some("integrity")
                        } else {
                            None
                        }
                    );
                    assert_eq!(
                        dto.busy,
                        upgrading
                            || (initial == Some("fresh")
                                && matches!(
                                    phase,
                                    LocalVmStatus::Preparing
                                        | LocalVmStatus::Installing
                                        | LocalVmStatus::Starting
                                ))
                    );
                    assert_eq!(
                        dto.can_restore,
                        matches!(initial, Some("fresh" | "consumed"))
                    );
                    assert!(!dto.can_replace);
                    assert_eq!(
                        dto.can_cancel,
                        !matches!(phase, LocalVmStatus::Closing | LocalVmStatus::Closed)
                    );
                    assert_eq!(
                        serde_json::to_vec(&*vm.upgrade_cache.lock().unwrap()).unwrap(),
                        before
                    );
                    assert_eq!(
                        vm.upgrade_cache_revision
                            .load(std::sync::atomic::Ordering::Relaxed),
                        revision
                    );
                    assert!(!vm.workspace_replaced());
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn facade_poll_is_immediate_in_every_phase_with_native_owners_and_pool_occupied() {
    fn inventory(
        root: &std::path::Path,
        held_locks: Option<(&std::path::Path, &std::path::Path)>,
    ) -> Vec<(std::path::PathBuf, bool, Option<Vec<u8>>)> {
        fn walk(
            root: &std::path::Path,
            path: &std::path::Path,
            held_locks: Option<(&std::path::Path, &std::path::Path)>,
            out: &mut Vec<(std::path::PathBuf, bool, Option<Vec<u8>>)>,
        ) {
            for entry in std::fs::read_dir(path).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let directory = entry.file_type().unwrap().is_dir();
                out.push((
                    path.strip_prefix(root).unwrap().to_owned(),
                    directory,
                    if cfg!(windows)
                        && held_locks
                            .is_some_and(|(journal, store)| path == journal || path == store)
                    {
                        // Journal denies sharing; the store's byte-range lock denies reads.
                        let (journal, _) = held_locks.unwrap();
                        assert!(!directory);
                        assert_eq!(
                            std::fs::read(&path).unwrap_err().raw_os_error(),
                            Some(if path == journal { 32 } else { 33 })
                        );
                        None
                    } else if directory {
                        None
                    } else {
                        Some(std::fs::read(&path).unwrap())
                    },
                ));
                if directory {
                    walk(root, &path, held_locks, out);
                }
            }
        }
        let mut entries = Vec::new();
        walk(root, root, held_locks, &mut entries);
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }
    let vm = LocalVm::unavailable();
    let data = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    // Release BOTH owners before capturing the full unlocked byte baseline.
    drop(crate::workspace_upgrade::WorkspaceUpgrade::open(data.path(), local.path()).unwrap());
    let journal_root = local.path().join("local-vm-v1");
    drop(
        crate::runtime::journal::Journal::create(
            &journal_root,
            crate::runtime::types::BackendKind::Qemu,
            vec![1],
        )
        .unwrap(),
    );
    let witness = local.path().join("inventory-witness.lock");
    std::fs::write(&witness, b"before").unwrap();
    let before_data = inventory(data.path(), None);
    let full_before_local = inventory(local.path(), None);
    // Regular reopened ownership, not the original creator's live creation authority.
    let owner =
        crate::workspace_upgrade::WorkspaceUpgrade::open(data.path(), local.path()).unwrap();
    let journal = crate::runtime::journal::Journal::open(&journal_root).unwrap();
    let journal_lock = journal_root.join("owner.lock");
    let store_lock = local.path().join("workspace-upgrades-v1/owner.lock");
    let held_locks = Some((journal_lock.as_path(), store_lock.as_path()));
    let before_local = inventory(local.path(), held_locks);
    std::fs::write(&witness, b"changed").unwrap();
    assert_ne!(inventory(local.path(), held_locks), before_local);
    std::fs::write(&witness, b"before").unwrap();
    assert_eq!(inventory(local.path(), held_locks), before_local);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(async {
            let (entered, entered_rx) = tokio::sync::oneshot::channel();
            let (release, release_rx) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                entered.send(()).unwrap();
                release_rx.recv().unwrap();
            });
            entered_rx.await.unwrap();
            let mut observed = Vec::new();
            for phase in [
                LocalVmStatus::NotIntegrated,
                LocalVmStatus::Idle,
                LocalVmStatus::Preparing,
                LocalVmStatus::Installing,
                LocalVmStatus::Starting,
                LocalVmStatus::Ready,
                LocalVmStatus::Closing,
                LocalVmStatus::Closed,
                LocalVmStatus::Cancelled,
                LocalVmStatus::Failed,
            ] {
                vm.inner.state.lock().unwrap().phase = phase;
                let mut read = Box::pin(vm.upgrade_status(data.path().into(), local.path().into()));
                observed.push((
                    phase,
                    std::future::poll_fn(|cx| std::task::Poll::Ready(read.as_mut().poll(cx))).await,
                ));
            }
            release.send(()).unwrap();
            blocker.await.unwrap();
            assert_eq!(inventory(data.path(), None), before_data);
            assert_eq!(inventory(local.path(), held_locks), before_local);
            for (phase, result) in observed {
                let std::task::Poll::Ready(dto) = result else {
                    panic!("poll must not dispatch disk work: {phase:?}");
                };
                assert_eq!(dto.state, "conflict", "{phase:?}");
                assert_eq!(dto.error, Some("unknown"), "{phase:?}");
                assert!(!dto.can_replace && !dto.can_restore && !dto.can_cancel);
            }

            let mut fresh = UpgradeStatusDto::none();
            fresh.state = "fresh";
            vm.cache_upgrade_status(fresh);
            for phase in [
                LocalVmStatus::Preparing,
                LocalVmStatus::Installing,
                LocalVmStatus::Starting,
            ] {
                vm.inner.state.lock().unwrap().phase = phase;
                let dto = vm
                    .upgrade_status(data.path().into(), local.path().into())
                    .await;
                assert_eq!(dto.state, "fresh");
                assert!(dto.busy);
            }
            vm.inner.state.lock().unwrap().phase = LocalVmStatus::Ready;
            let revision = vm
                .upgrade_cache_revision
                .load(std::sync::atomic::Ordering::Relaxed);
            assert_eq!(
                vm.upgrade_status(data.path().into(), local.path().into())
                    .await
                    .state,
                "consumed"
            );
            assert_eq!(
                vm.upgrade_cache_revision
                    .load(std::sync::atomic::Ordering::Relaxed),
                revision,
                "polling Ready must not publish to the cache"
            );
            assert_eq!(
                vm.upgrade_cache.lock().unwrap().as_ref().unwrap().state,
                "fresh"
            );
        });
    assert_eq!(inventory(local.path(), held_locks), before_local);
    drop(journal);
    drop(owner);
    assert_eq!(inventory(local.path(), None), full_before_local);
    assert_eq!(inventory(data.path(), None), before_data);
}

#[cfg(test)]
#[test]
fn facade_ready_publication_preserves_closing_and_newer_cache_fences() {
    for closing in [false, true] {
        let vm = LocalVm::unavailable();
        let mut fresh = UpgradeStatusDto::none();
        fresh.state = "fresh";
        vm.cache_upgrade_status(fresh.clone());
        let revision = vm
            .upgrade_cache_revision
            .load(std::sync::atomic::Ordering::Relaxed);
        vm.inner.state.lock().unwrap().closing = closing;
        vm.publish_ready();
        assert_eq!(
            vm.upgrade_cache.lock().unwrap().as_ref().unwrap().state,
            if closing { "fresh" } else { "consumed" }
        );
        if !closing {
            assert!(matches!(
                vm.complete_upgrade_refresh(revision, Ok(fresh)),
                Err(RuntimeError::Busy)
            ));
        } else {
            assert_ne!(vm.status(), LocalVmStatus::Ready);
        }
    }
    let vm = LocalVm::unavailable();
    vm.quarantine_upgrade();
    let before = serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap();
    vm.publish_ready();
    vm.publish_startup_consumption(Some(true), None);
    assert_eq!(
        serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap(),
        before
    );
}

#[cfg(test)]
#[test]
fn facade_startup_consumption_preserves_metadata_and_fences_old_readers_and_quarantine() {
    for (consumed, unconfirmed, expected) in [
        (Some(true), false, "consumed"),
        (None, false, "conflict"),
        (Some(true), true, "conflict"),
        (Some(false), true, "conflict"),
    ] {
        let vm = LocalVm::unavailable();
        let mut fresh = UpgradeStatusDto::none();
        fresh.state = "fresh";
        fresh.transaction = Some(bridge_runtime_protocol::Uuid::new_v4());
        fresh.can_replace = true;
        fresh.can_restore = true;
        vm.cache_upgrade_status(fresh.clone());
        let revision = vm
            .upgrade_cache_revision
            .load(std::sync::atomic::Ordering::Relaxed);
        vm.publish_startup_consumption(consumed, unconfirmed.then_some("stopUnconfirmed"));
        let current = vm.upgrade_cache.lock().unwrap().clone().unwrap();
        assert_eq!(current.state, expected);
        assert_eq!(current.transaction, fresh.transaction);
        assert!(matches!(
            vm.complete_upgrade_refresh(revision, Ok(fresh)),
            Err(RuntimeError::Busy)
        ));
        if unconfirmed {
            vm.clear_upgrade_busy();
            assert!(vm.upgrading.load(std::sync::atomic::Ordering::Acquire));
            assert_eq!(
                vm.upgrade_cache.lock().unwrap().as_ref().unwrap().error,
                Some("stopUnconfirmed")
            );
        }
        if expected == "conflict" {
            assert!(!current.can_replace && !current.can_restore);
        }
        let before = serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap();
        vm.publish_startup_consumption(Some(true), None);
        assert_eq!(
            serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap(),
            before
        );
    }
}

#[cfg(test)]
#[test]
fn facade_unconfirmed_startup_quarantines_consumed_and_missing_cache() {
    for initial in [Some("consumed"), None, Some("conflict")] {
        let vm = LocalVm::unavailable();
        let transaction = bridge_runtime_protocol::Uuid::new_v4();
        if let Some(state) = initial {
            let mut dto = UpgradeStatusDto::none();
            dto.state = state;
            dto.transaction = Some(transaction);
            dto.can_replace = true;
            dto.can_restore = true;
            vm.cache_upgrade_status(dto);
        }
        vm.publish_startup_consumption(None, Some("stopUnconfirmed"));
        let current = vm
            .upgrade_cache
            .lock()
            .unwrap()
            .clone()
            .expect("quarantine must be published");
        assert_eq!(current.state, "conflict");
        assert_eq!(current.error, Some("stopUnconfirmed"));
        assert!(
            !current.busy && !current.can_replace && !current.can_restore && !current.can_cancel
        );
        assert_eq!(current.transaction, initial.map(|_| transaction));
        assert!(vm.upgrading.load(std::sync::atomic::Ordering::Acquire));
        vm.clear_upgrade_busy();
        assert!(vm.upgrading.load(std::sync::atomic::Ordering::Acquire));
        let before = serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap();
        vm.publish_startup_consumption(Some(true), Some("stopUnconfirmed"));
        assert_eq!(
            serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap(),
            before
        );
        assert_eq!(
            serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap(),
            serde_json::to_value(Some(current)).unwrap()
        );
    }
}

#[cfg(test)]
#[test]
fn bootstrap_shell_seeds_before_exposure_and_resume() {
    // main.rs is compiled by native CI; this portable contract catches ordering regressions.
    let main = include_str!("main.rs");
    let setup = main.split(".setup(move |app| {").nth(1).unwrap();
    let recovery = setup.find("workspace_upgrade::recover_startup").unwrap();
    let configured = setup.find("let vm = local_vm::configured(").unwrap();
    let latch = setup
        .find("vm.set_workspace_replaced(recovery.as_ref().copied().unwrap_or(true))")
        .unwrap();
    let paths = setup.find("if let (Ok(data), Ok(local))").unwrap();
    let seed = setup.find("vm.seed_upgrade_status(&data, &local)").unwrap();
    let exposed = setup.find("app.manage(").unwrap();
    let resume = setup.find("local_vm::resume_selected(").unwrap();
    assert!(
        recovery < configured
            && configured < latch
            && latch < paths
            && paths < seed
            && seed < exposed
            && exposed < resume
    );
}

#[cfg(test)]
#[test]
fn facade_explicit_refresh_fences_both_result_and_cache_after_owner_query() {
    for close in [false, true] {
        let vm = LocalVm::unavailable();
        let data = tempfile::tempdir().unwrap();
        let local = tempfile::tempdir().unwrap();
        let revision = vm
            .upgrade_cache_revision
            .load(std::sync::atomic::Ordering::Relaxed);
        let (queried, queried_rx) = std::sync::mpsc::channel();
        let (publish, publish_rx) = std::sync::mpsc::channel();
        let worker_vm = vm.clone();
        let data_path = data.path().to_owned();
        let local_path = local.path().to_owned();
        let worker = std::thread::spawn(move || {
            let result =
                crate::workspace_upgrade::query_upgrade_status(&data_path, &local_path, None);
            queried.send(()).unwrap();
            publish_rx.recv().unwrap();
            worker_vm.complete_upgrade_refresh(revision, result)
        });
        queried_rx.recv().unwrap();
        let mut winner = UpgradeStatusDto::conflict(Some("integrity"));
        winner.transaction = Some(bridge_runtime_protocol::Uuid::new_v4());
        if close {
            vm.inner.state.lock().unwrap().terminal = true;
        } else {
            vm.cache_upgrade_status(winner.clone());
        }
        let before = serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap();
        publish.send(()).unwrap();
        let result = worker.join().unwrap();
        assert!(if close {
            matches!(result, Err(RuntimeError::Closed))
        } else {
            matches!(result, Err(RuntimeError::Busy))
        });
        assert_eq!(
            serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap(),
            before
        );
    }
}

#[cfg(test)]
mod refresh_admission_tests {
    use super::*;
    #[derive(Default)]
    struct Factory {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        calls: std::sync::atomic::AtomicUsize,
    }
    impl LocalFactory for Factory {
        fn launch(
            &self,
            _: watch::Receiver<bool>,
            _: Arc<dyn Fn(LocalProgress) + Send + Sync>,
        ) -> StartFuture<'_> {
            Box::pin(async {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.entered.notify_one();
                self.release.notified().await;
                Err(RuntimeError::Image(
                    crate::runtime::image_types::ImageError::WorkspaceVersionUnsupported,
                ))
            })
        }
    }
    #[test]
    fn actual_start_precedes_refresh_and_denies_query_without_clearing_startup() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let factory = Arc::new(Factory::default());
                let vm = LocalVm::new(factory.clone());
                vm.start();
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    factory.entered.notified(),
                )
                .await
                .expect("startup before refresh must reach factory launch");
                let phase = vm.status();
                let result = vm
                    .refresh_upgrade_status("unavailable".into(), "unavailable".into())
                    .await;
                assert!(matches!(result, Err(RuntimeError::Busy)));
                assert_eq!(vm.status(), phase);
                assert!(vm.upgrade_cache.lock().unwrap().is_none());
                factory.release.notify_one();
                vm.shutdown().await.unwrap();
                assert_eq!(factory.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
            });
    }
    #[test]
    fn dropped_running_refresh_retains_real_owner_choice_and_start_gate_until_publication() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let factory = Arc::new(Factory::default());
                let vm = LocalVm::new(factory.clone());
                let data = tempfile::tempdir().unwrap();
                let local = tempfile::tempdir().unwrap();
                let (entered, entered_rx) = tokio::sync::oneshot::channel();
                let (release, release_rx) = std::sync::mpsc::channel();
                struct Release(std::sync::mpsc::Sender<()>);
                impl Drop for Release {
                    fn drop(&mut self) {
                        let _ = self.0.send(());
                    }
                }
                let release = Release(release);
                let worker_data = data.path().to_owned();
                let worker_local = local.path().to_owned();
                let mut work = Box::pin(vm.refresh_upgrade_status_with(move || {
                    let owner = crate::workspace_upgrade::WorkspaceUpgrade::open(
                        &worker_data,
                        &worker_local,
                    )?;
                    entered.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(owner.status_dto(None))
                }));
                assert!(
                    std::future::poll_fn(|cx| std::task::Poll::Ready(
                        work.as_mut().poll(cx).is_pending()
                    ))
                    .await
                );
                entered_rx.await.unwrap();
                drop(work);
                assert!(matches!(
                    crate::workspace_upgrade::WorkspaceUpgrade::open(data.path(), local.path()),
                    Err(RuntimeError::Busy)
                ));
                assert!(vm.choice.clone().try_lock_owned().is_err());
                assert!(vm.upgrading.load(std::sync::atomic::Ordering::Acquire));
                vm.start();
                assert_eq!(
                    vm.status(),
                    LocalVmStatus::Idle,
                    "refresh must gate actual Start"
                );
                assert!(matches!(
                    vm.reserve_upgrade_choice(),
                    Err(RuntimeError::Busy)
                ));
                assert!(matches!(
                    vm.restore_workspace(
                        data.path().into(),
                        local.path().into(),
                        bridge_runtime_protocol::Uuid::new_v4()
                    )
                    .await,
                    Err(RuntimeError::Busy)
                ));
                assert!(
                    !vm.upgrade_status(data.path().into(), local.path().into())
                        .await
                        .can_cancel
                );
                drop(release);
                let finished = vm.choice.clone().lock_owned().await;
                assert_eq!(
                    vm.upgrade_cache.lock().unwrap().as_ref().unwrap().state,
                    "none"
                );
                assert!(!vm.upgrading.load(std::sync::atomic::Ordering::Acquire));
                drop(finished);
                vm.start();
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    factory.entered.notified(),
                )
                .await
                .expect("startup after refresh publication must reach factory launch");
                assert_eq!(factory.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
                factory.release.notify_one();
                vm.shutdown().await.unwrap();
            });
    }
}

#[cfg(test)]
#[test]
fn facade_dropped_refresh_retains_choice_and_start_gate_through_worker_publication() {
    let vm = LocalVm::unavailable();
    let data = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(async {
            let (entered, entered_rx) = tokio::sync::oneshot::channel();
            let (release, release_rx) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                entered.send(()).unwrap();
                release_rx.recv().unwrap();
            });
            entered_rx.await.unwrap();
            let mut refresh =
                Box::pin(vm.refresh_upgrade_status(data.path().into(), local.path().into()));
            let pending = std::future::poll_fn(|cx| {
                std::task::Poll::Ready(refresh.as_mut().poll(cx).is_pending())
            })
            .await;
            drop(refresh);
            let held = vm.choice.clone().try_lock_owned().is_err();
            let busy = vm.upgrading.load(std::sync::atomic::Ordering::Acquire);
            release.send(()).unwrap();
            blocker.await.unwrap();
            let _finished = vm.choice.clone().lock_owned().await;
            assert!(
                pending && held && busy,
                "caller drop must not release worker admission"
            );
            assert!(!vm.upgrading.load(std::sync::atomic::Ordering::Acquire));
            assert_eq!(
                vm.upgrade_cache.lock().unwrap().as_ref().unwrap().state,
                "none"
            );
        });
}

#[cfg(test)]
#[test]
fn facade_explicit_refresh_uses_phase_not_retained_startup_handle_and_preserves_errors() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            for phase in [
                LocalVmStatus::Ready,
                LocalVmStatus::Idle,
                LocalVmStatus::Failed,
                LocalVmStatus::Cancelled,
            ] {
                let vm = LocalVm::unavailable();
                let data = tempfile::tempdir().unwrap();
                let local = tempfile::tempdir().unwrap();
                let owner =
                    crate::workspace_upgrade::WorkspaceUpgrade::open(data.path(), local.path())
                        .unwrap();
                {
                    let mut state = vm.inner.state.lock().unwrap();
                    state.phase = phase;
                    state.startup = Some(tokio::spawn(async { true }));
                }
                assert!(!vm.workspace_replaced());
                assert!(matches!(
                    vm.refresh_upgrade_status(data.path().into(), local.path().into())
                        .await,
                    Err(RuntimeError::Busy)
                ));
                assert!(vm.workspace_replaced(), "Busy must latch uncertain history");
                assert!(
                    vm.upgrade_cache.lock().unwrap().is_none(),
                    "Busy must not invent a cached observation when none was known"
                );
                assert_eq!(
                    vm.status(),
                    phase,
                    "a read error is not a failed VM operation"
                );
                drop(owner);
                assert_eq!(
                    vm.refresh_upgrade_status(data.path().into(), local.path().into())
                        .await
                        .unwrap()
                        .state,
                    "none"
                );
                assert!(
                    vm.workspace_replaced(),
                    "later success must not clear uncertain history"
                );
                // A directory cannot be opened as a read/write owner file on either OS.
                let invalid_local = tempfile::tempdir().unwrap();
                std::fs::create_dir_all(
                    invalid_local
                        .path()
                        .join("workspace-upgrades-v1/owner.lock"),
                )
                .unwrap();
                assert!(matches!(
                    vm.refresh_upgrade_status(data.path().into(), invalid_local.path().into())
                        .await,
                    Err(RuntimeError::Io(_))
                ));
                assert_eq!(vm.status(), phase);
                assert_eq!(
                    vm.upgrade_cache.lock().unwrap().as_ref().unwrap().error,
                    Some("unknown")
                );
            }
            for phase in [
                LocalVmStatus::Preparing,
                LocalVmStatus::Installing,
                LocalVmStatus::Starting,
                LocalVmStatus::Closing,
            ] {
                let vm = LocalVm::unavailable();
                vm.inner.state.lock().unwrap().phase = phase;
                assert!(matches!(
                    vm.refresh_upgrade_status("missing".into(), "missing".into())
                        .await,
                    Err(RuntimeError::Busy)
                ));
                assert!(vm.upgrade_cache.lock().unwrap().is_none());
            }
            let vm = LocalVm::unavailable();
            vm.inner.state.lock().unwrap().terminal = true;
            assert!(matches!(
                vm.refresh_upgrade_status("missing".into(), "missing".into())
                    .await,
                Err(RuntimeError::Closed)
            ));
            assert!(vm.upgrade_cache.lock().unwrap().is_none());
        });
}

#[cfg(test)]
#[test]
fn facade_busy_refresh_preserves_known_cache_and_latches_uncertainty() {
    for known in ["eligible", "consumed"] {
        let vm = LocalVm::unavailable();
        let mut dto = UpgradeStatusDto::none();
        dto.state = known;
        dto.created_at = Some(123);
        dto.target_release = Some("test-release".into());
        if known == "consumed" {
            dto.transaction = Some(bridge_runtime_protocol::Uuid::new_v4());
            dto.can_restore = true;
        }
        vm.cache_upgrade_status(dto);
        let before = serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap();
        let revision = vm
            .upgrade_cache_revision
            .load(std::sync::atomic::Ordering::Relaxed);
        assert!(!vm.workspace_replaced());
        assert!(matches!(
            vm.complete_upgrade_refresh(revision, Err(RuntimeError::Busy)),
            Err(RuntimeError::Busy)
        ));
        assert!(
            vm.workspace_replaced(),
            "Busy must latch history without replacing the known DTO"
        );
        assert_eq!(
            serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap(),
            before
        );
        vm.complete_upgrade_refresh(revision, Ok(UpgradeStatusDto::none()))
            .unwrap();
        vm.set_workspace_replaced(false);
        assert!(
            vm.workspace_replaced(),
            "successful refresh and false setter must not clear history"
        );
    }
}

#[cfg(test)]
#[test]
fn facade_unconfirmed_stop_denies_authoring_and_retains_internal_cache() {
    let vm = LocalVm::unavailable();
    let mut consumed = UpgradeStatusDto::none();
    consumed.state = "consumed";
    consumed.transaction = Some(bridge_runtime_protocol::Uuid::new_v4());
    consumed.created_at = Some(123);
    consumed.can_restore = true;
    vm.cache_upgrade_status(consumed);
    let before = serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap();
    assert!(vm.try_authoring().is_some());
    vm.inner.state.lock().unwrap().stopped = Some(false);
    assert!(
        vm.try_authoring().is_none(),
        "unconfirmed stop must refuse new authoring leases"
    );
    let dto = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(vm.upgrade_status("unused".into(), "unused".into()));
    assert_eq!(dto.error, Some("stopUnconfirmed"));
    assert!(dto.transaction.is_none() && !dto.can_restore && !dto.can_replace && !dto.can_cancel);
    assert_eq!(
        serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap(),
        before
    );
}

#[cfg(test)]
#[test]
fn facade_refresh_cleanup_cannot_clear_quarantine() {
    let vm = LocalVm::unavailable();
    vm.upgrading
        .store(true, std::sync::atomic::Ordering::Release);
    let revision = vm
        .upgrade_cache_revision
        .load(std::sync::atomic::Ordering::Relaxed);
    let guard = UpgradeRefresh(vm.clone());
    vm.quarantine_upgrade();
    let before = serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap();
    assert!(matches!(
        vm.complete_upgrade_refresh(revision, Ok(UpgradeStatusDto::none())),
        Err(RuntimeError::Busy)
    ));
    drop(guard);
    assert!(vm.upgrading.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(
        serde_json::to_value(vm.upgrade_cache.lock().unwrap().clone()).unwrap(),
        before
    );
}

#[cfg(test)]
#[test]
fn facade_bootstrap_uncertainty_is_latched_and_never_grants_actions() {
    let vm = LocalVm::unavailable();
    let data = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    let owner =
        crate::workspace_upgrade::WorkspaceUpgrade::open(data.path(), local.path()).unwrap();
    vm.seed_upgrade_status(data.path(), local.path());
    assert!(
        vm.workspace_replaced(),
        "uncertain history must suppress replay"
    );
    let dto = vm.upgrade_cache.lock().unwrap().clone().unwrap();
    assert_eq!(dto.state, "conflict");
    assert_eq!(dto.error, Some("inUse"));
    assert!(!dto.can_replace && !dto.can_restore);
    drop(owner);
    vm.seed_upgrade_status(data.path(), local.path());
    assert!(
        vm.workspace_replaced(),
        "a later success must not erase uncertainty"
    );
}

#[cfg(test)]
#[test]
fn facade_quiescence_invalidates_readers_even_without_a_cached_status() {
    let vm = LocalVm::recovery_blocked();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let before = vm
                .upgrade_cache_revision
                .load(std::sync::atomic::Ordering::Relaxed);
            let guard = vm.quiesce_for_upgrade().await.unwrap();
            assert!(matches!(
                vm.complete_upgrade_refresh(before, Ok(UpgradeStatusDto::none())),
                Err(RuntimeError::Busy)
            ));
            let stale = vm.upgrade_status("unused".into(), "unused".into()).await;
            assert_eq!(stale.state, "conflict");
            assert!(stale.busy);
            assert!(vm.upgrade_cache.lock().unwrap().is_none());
            let during = vm
                .upgrade_cache_revision
                .load(std::sync::atomic::Ordering::Relaxed);
            drop(guard);
            assert!(matches!(
                vm.complete_upgrade_refresh(during, Ok(UpgradeStatusDto::none())),
                Err(RuntimeError::Busy)
            ));
            let stale = vm.upgrade_status("unused".into(), "unused".into()).await;
            assert_eq!(stale.state, "conflict");
            assert!(!stale.busy);
            assert!(vm.upgrade_cache.lock().unwrap().is_none());

            let guard = vm.quiesce_for_upgrade().await.unwrap();
            // A mutation may cache its completed DTO before native handoff.
            let mut fresh = crate::workspace_upgrade::UpgradeStatusDto::none();
            fresh.state = "fresh";
            vm.cache_upgrade_status(fresh);
            assert!(matches!(
                vm.complete_upgrade_refresh(before, Ok(UpgradeStatusDto::none())),
                Err(RuntimeError::Busy)
            ));
            let stale = vm.upgrade_status("unused".into(), "unused".into()).await;
            assert_eq!(stale.state, "fresh");
            assert!(stale.busy);
            drop(guard);
            assert!(!vm.upgrade_cache.lock().unwrap().as_ref().unwrap().busy);

            // Missing factory custody quarantines instead of staying busy forever.
            let quarantined = LocalVm::unavailable();
            assert!(quarantined.quiesce_for_upgrade().await.is_err());
            assert!(matches!(
                quarantined.complete_upgrade_refresh(0, Ok(UpgradeStatusDto::none())),
                Err(RuntimeError::Busy)
            ));
            let stale = quarantined
                .upgrade_status("unused".into(), "unused".into())
                .await;
            assert_eq!(stale.error, Some("stopUnconfirmed"));
            assert!(!stale.busy);
        });
}

#[cfg(test)]
#[test]
fn facade_forward_cancellation_errors_require_user_provenance() {
    for image_error in [false, true] {
        for source in [
            UpgradeCancellationSource::None,
            UpgradeCancellationSource::User,
            UpgradeCancellationSource::Terminal,
        ] {
            let vm = LocalVm::unavailable();
            let rx = vm.upgrade_cancellation();
            match source {
                UpgradeCancellationSource::None => {}
                UpgradeCancellationSource::User => {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap()
                        .block_on(async {
                            assert_eq!(
                                vm.cancel_workspace_upgrade().await.unwrap(),
                                UpgradeCancelOutcome::Requested
                            );
                        });
                }
                UpgradeCancellationSource::Terminal => vm.request_close(),
            }
            assert_eq!(*rx.borrow(), source != UpgradeCancellationSource::None);
            let data = tempfile::tempdir().unwrap();
            let local = tempfile::tempdir().unwrap();
            let error = if image_error {
                RuntimeError::Image(crate::runtime::image_types::ImageError::Cancelled)
            } else {
                RuntimeError::Closed
            };
            let result = vm.finish_forward(
                data.path(),
                local.path(),
                Err(ForwardError::Cancellation(
                    error,
                    Box::new(UpgradeStatusDto::none()),
                )),
            );
            if source == UpgradeCancellationSource::User {
                assert!(
                    matches!(result, Ok(UpgradeActionReply::Cancelled { status }) if !status.can_cancel && status.error.is_none())
                );
            } else {
                assert!(result.is_err());
            }
            assert!(vm.inner.state.lock().unwrap().upgrade_cancel.is_none());
        }
    }
}

#[cfg(test)]
#[test]
fn facade_upgrade_cancel_does_not_acknowledge_failed_startup_or_join() {
    for panics in [false, true] {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let vm = LocalVm::unavailable();
                let _rx = vm.upgrade_cancellation();
                {
                    let mut state = vm.inner.state.lock().unwrap();
                    state.phase = LocalVmStatus::Preparing;
                    state.upgrade_cancel.as_mut().unwrap().startup = true;
                    state.startup = Some(tokio::spawn(async move {
                        assert!(!panics, "startup task failed to join");
                        false
                    }));
                }
                assert!(vm.cancel_workspace_upgrade().await.is_err());
                assert_eq!(vm.status(), LocalVmStatus::Failed);
                assert!(
                    !vm.upgrade_status("unused".into(), "unused".into())
                        .await
                        .can_cancel
                );
            });
    }
}

#[cfg(test)]
#[test]
fn facade_cancel_pending_launch_preserves_safe_refusal() {
    struct RefusalFactory {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        version: bool,
    }
    impl LocalFactory for RefusalFactory {
        fn launch(
            &self,
            closed: watch::Receiver<bool>,
            _: Arc<dyn Fn(LocalProgress) + Send + Sync>,
        ) -> StartFuture<'_> {
            Box::pin(async move {
                // The native early cancellation check has already succeeded.
                assert!(!*closed.borrow());
                self.entered.notify_one();
                self.release.notified().await;
                Err(if self.version {
                    RuntimeError::Image(
                        crate::runtime::image_types::ImageError::WorkspaceVersionUnsupported,
                    )
                } else {
                    RuntimeError::Preflight(crate::setup::preflight::Failure::HypervisorUnavailable)
                })
            })
        }
    }
    for version in [false, true] {
        for terminal in [false, true] {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let factory = Arc::new(RefusalFactory {
                        entered: tokio::sync::Notify::new(),
                        release: tokio::sync::Notify::new(),
                        version,
                    });
                    let vm = LocalVm::new(factory.clone());
                    let _rx = vm.upgrade_cancellation();
                    vm.inner
                        .state
                        .lock()
                        .unwrap()
                        .upgrade_cancel
                        .as_mut()
                        .unwrap()
                        .startup = true;
                    vm.start();
                    factory.entered.notified().await;
                    let mut cancel = Box::pin(vm.cancel_workspace_upgrade());
                    let pending = std::future::poll_fn(|cx| {
                        std::task::Poll::Ready(cancel.as_mut().poll(cx).is_pending())
                    })
                    .await;
                    if terminal {
                        vm.request_close();
                    }
                    factory.release.notify_one();
                    let result = if pending {
                        cancel.await
                    } else {
                        panic!("Cancel must join pending launch")
                    };
                    // Failure must not mean a live VM or quarantined custody.
                    let safe = vm.inner.state.lock().unwrap().stopped;
                    let phase = vm.status();
                    let setup_dir = tempfile::tempdir().unwrap();
                    let snapshot = vm.snapshot(
                        crate::setup::SetupStore::new(Some(setup_dir.path().into()))
                            .status()
                            .unwrap(),
                    );
                    vm.shutdown().await.unwrap();
                    assert!(result.is_err(), "launch refusal must not report Completed");
                    assert_eq!(safe, Some(true));
                    if terminal {
                        assert_eq!(phase, LocalVmStatus::Closed);
                    } else {
                        assert_eq!(phase, LocalVmStatus::Failed);
                        assert!(snapshot.workspace_failure.is_some());
                        if !version {
                            assert_eq!(
                                snapshot.preflight_failure,
                                Some(crate::setup::preflight::Failure::HypervisorUnavailable)
                            );
                        }
                    }
                });
        }
    }
}

#[cfg(test)]
#[test]
fn facade_incomplete_engine_keeps_adopted_fresh_journal_recoverable() {
    // The engine beside Bridge is checked before admission, so an adopted fresh
    // journal is never consumed when it is incomplete.
    struct IncompleteEngine;
    impl LocalFactory for IncompleteEngine {
        fn creation_consumed(&self) -> Option<bool> {
            Some(false)
        }
        fn launch(
            &self,
            _: watch::Receiver<bool>,
            _: Arc<dyn Fn(LocalProgress) + Send + Sync>,
        ) -> StartFuture<'_> {
            Box::pin(async { Err(RuntimeError::EngineIncomplete(None)) })
        }
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let vm = LocalVm::new(Arc::new(IncompleteEngine));
            let mut fresh = UpgradeStatusDto::none();
            fresh.state = "fresh";
            fresh.can_replace = true;
            fresh.can_restore = true;
            vm.cache_upgrade_status(fresh);
            vm.start();
            let startup = vm.inner.state.lock().unwrap().startup.take().unwrap();
            assert!(startup.await.unwrap(), "refusal must leave custody safe");
            assert_eq!(vm.status(), LocalVmStatus::Failed);
            let dto = vm.upgrade_cache.lock().unwrap().clone().unwrap();
            assert_eq!(dto.state, "fresh");
            assert_eq!(dto.error, None);
            assert!(dto.can_replace && dto.can_restore);
        });
}

#[cfg(test)]
#[test]
fn facade_cancelled_forward_keeps_worker_status_under_poll_lock() {
    let data = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    let vm = LocalVm::unavailable();
    let _rx = vm.upgrade_cancellation();
    let owner =
        crate::workspace_upgrade::WorkspaceUpgrade::open(data.path(), local.path()).unwrap();
    let result = Err(ForwardError::from_forward(
        RuntimeError::Closed,
        &owner,
        None,
    ));
    vm.inner
        .state
        .lock()
        .unwrap()
        .upgrade_cancel
        .as_mut()
        .unwrap()
        .source = UpgradeCancellationSource::User;
    drop(owner);
    // The operation has ended, but a native poll now owns the transaction lock.
    // No amount of facade cache retention repairs the returned busy placeholder.
    let poll_owner =
        crate::workspace_upgrade::WorkspaceUpgrade::open(data.path(), local.path()).unwrap();
    assert!(crate::workspace_upgrade::upgrade_status(data.path(), local.path(), None).busy);
    let reply = vm
        .finish_forward(data.path(), local.path(), result)
        .unwrap();
    drop(poll_owner);
    let UpgradeActionReply::Cancelled { status } = reply else {
        panic!("expected cancellation")
    };
    assert!(
        !status.busy,
        "reply must carry the worker's native status, not reread under contention"
    );
    assert_eq!(status.state, "none");
}

#[cfg(test)]
mod cancellation_progress_test {
    use super::*;
    use crate::runtime as fixture_runtime;
    mod fixture {
        include!("../tests/support/runtime_image_fixture.rs");
    }
    #[test]
    fn facade_cancelled_forward_clears_copying_clock() {
        let vm = LocalVm::unavailable();
        let _rx = vm.upgrade_cancellation();
        let cache = tempfile::tempdir().unwrap();
        let local = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let verified = fixture::verified(
            cache.path(),
            crate::runtime::image_types::ImageTarget::WindowsAmd64,
        );
        let compatibility = verified.image().identity().state_compatibility_id.clone();
        let journal = crate::runtime::journal::Journal::create(
            &local.path().join("copy"),
            crate::runtime::types::BackendKind::Qemu,
            vec![1],
        )
        .unwrap();
        let (cancel, closed) = watch::channel(false);
        let copied = std::sync::atomic::AtomicBool::new(false);
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let result = crate::runtime::image_install::PreparedImage::from_verified(verified).unwrap().materialize(
                &journal.image_target(&compatibility).unwrap(), closed, |event| {
                    vm.inner.publish(LocalProgress::Image(event));
                    if matches!(event, crate::runtime::image_types::ImageProgress::Materializing { bytes, .. } if bytes > 0) {
                        copied.store(true, std::sync::atomic::Ordering::SeqCst);
                        cancel.send_replace(true);
                    }
                }).await;
            assert!(matches!(result, Err(crate::runtime::image_types::ImageError::Cancelled)));
        });
        assert!(copied.load(std::sync::atomic::Ordering::SeqCst));
        let store = crate::setup::SetupStore::new(Some(data.path().into()));
        assert!(vm
            .snapshot(store.status().unwrap())
            .workspace_progress
            .is_some());
        vm.inner
            .state
            .lock()
            .unwrap()
            .upgrade_cancel
            .as_mut()
            .unwrap()
            .source = UpgradeCancellationSource::User;
        vm.finish_forward(data.path(), local.path(), Ok(UpgradeStatusDto::none()))
            .unwrap();
        assert_eq!(vm.status(), LocalVmStatus::Cancelled);
        assert!(vm
            .snapshot(store.status().unwrap())
            .workspace_progress
            .is_none());
        assert!(
            vm.inner.state.lock().unwrap().progress.is_none(),
            "no clock remains to accrue elapsed time"
        );
    }
}

#[cfg(test)]
#[test]
fn facade_request_close_cancels_upgrade_before_async_shutdown() {
    let vm = LocalVm::unavailable();
    let (cancel, receiver) = watch::channel(false);
    vm.inner.state.lock().unwrap().upgrade_cancel = Some(UpgradeCancellation {
        signal: cancel,
        source: UpgradeCancellationSource::None,
        startup: false,
    });
    vm.request_close();
    assert!(
        *receiver.borrow(),
        "close must cancel acquisition synchronously"
    );
}

impl EngineTransport for LocalVm {
    fn execute(&self, request: EngineRequest) -> TransportFuture<'_> {
        Box::pin(async move {
            let Some(boot) = self.inner.ready_boot() else {
                return Err(EngineError::new(ErrorKind::Unavailable));
            };
            let mut session = self
                .inner
                .session
                .clone()
                .try_lock_owned()
                .map_err(|_| EngineError::new(ErrorKind::Execution))?;
            let inner = self.inner.clone();
            let runtime = tokio::runtime::Handle::current();
            let (result, lost) = tokio::task::spawn_blocking(move || {
                if !inner.ready() {
                    return (Err(EngineError::new(ErrorKind::Unavailable)), false);
                }
                let Some(session) = session.as_mut() else {
                    return (Err(EngineError::new(ErrorKind::Unavailable)), false);
                };
                // Keep the owned session guard through Mac's existing inner job,
                // even if the renderer cancels its outer request.
                let result = runtime.block_on(session.execute(request));
                let lost = session.lost();
                if inner.ready() {
                    (result, lost)
                } else {
                    (Err(EngineError::new(ErrorKind::Unavailable)), lost)
                }
            })
            .await
            .map_err(|_| EngineError::new(ErrorKind::Execution))?;
            if lost {
                self.retire_lost(boot);
            }
            result
        })
    }
}
