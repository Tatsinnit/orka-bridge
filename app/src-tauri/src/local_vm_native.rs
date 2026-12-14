use super::*;

// Exact guest versions of paired cancel-capable guest/Orka images. The image
// pin update adds its qualified buildSourceCommit; existing images lack cancel.
#[cfg(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn run_cancel_guest(build: &str) -> bool {
    const BUILDS: &[&str] = &[];
    BUILDS.contains(&build)
}
#[path = "local_vm_image.rs"]
pub(crate) mod image;
/// Whether the release image this build installs for `target` was built from a guest that
/// `accepts` lists as handling API keys.
#[cfg_attr(
    not(any(
        test,
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )),
    allow(dead_code)
)]
fn release_accepts_keys(
    target: crate::runtime::image_types::ImageTarget,
    accepts: impl Fn(&str) -> bool,
) -> bool {
    image::shipping_image(target)
        .and_then(|image| image.build_source_commit())
        .is_some_and(|build| accepts(&build))
}
/// Whether the image this build installs on this computer accepts an API key. Until one does,
/// a key would be refused, so setup keeps offering Copilot first.
pub fn installs_key_image() -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        release_accepts_keys(
            crate::runtime::image_types::ImageTarget::WindowsAmd64,
            crate::runtime::client::model_key_guest,
        )
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        release_accepts_keys(
            crate::runtime::image_types::ImageTarget::MacosArm64,
            crate::runtime::client::model_key_guest,
        )
    }
    #[cfg(not(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    {
        false
    }
}
#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use crate::runtime::journal::JournalCustody;
#[cfg(test)]
use crate::runtime::types::BackendKind;
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
use crate::runtime::windows::inputs::{verify_windows_runtime, FilePin};
#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use crate::runtime::{image_install::InstalledImageSet, journal::Journal};
#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use std::fs;
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
use std::io::Read;
use std::path::{Path, PathBuf};

#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
async fn blocking_start(
    work: impl FnOnce(tokio::runtime::Handle) -> Result<Box<dyn LocalSession>, RuntimeError>
        + Send
        + 'static,
) -> Result<Box<dyn LocalSession>, RuntimeError> {
    let runtime = tokio::runtime::Handle::current();
    // Only async image operations may enter block_on. Synchronous backend
    // calls must run outside that context, including inheritable-handle guards.
    tokio::task::spawn_blocking(move || work(runtime))
        .await
        .map_err(|_| RuntimeError::Unavailable)?
}

#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn wait_for_infrastructure(
    mut session: Box<dyn LocalSession>,
    mut closed: watch::Receiver<bool>,
    runtime: tokio::runtime::Handle,
) -> Result<Box<dyn LocalSession>, RuntimeError> {
    use bridge_runtime_protocol::{BootstrapPhase, InfrastructureService};
    let result = (|| loop {
        if *closed.borrow() {
            return Err(RuntimeError::Closed);
        }
        let mut observed = None;
        session.with_client(&mut |_, client| {
            observed = Some(client.readiness()?);
            Ok(())
        })?;
        // Never publish readiness after a close admitted during synchronous I/O.
        if *closed.borrow() {
            return Err(RuntimeError::Closed);
        }
        let state = observed.ok_or(RuntimeError::Unavailable)?;
        match state.service {
            InfrastructureService::Ready
                if state.phase == Some(BootstrapPhase::InfrastructureReady) =>
            {
                return Ok(())
            }
            InfrastructureService::Starting => {}
            _ => {
                return Err(RuntimeError::Infrastructure(format!(
                    "Orka infrastructure failed (phase: {:?}, service: {:?})",
                    state.phase, state.service
                )))
            }
        }
        // Time only schedules the next observation; it never grants readiness.
        runtime.block_on(async {
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => Ok(()),
                _ = closed.changed() => Err(RuntimeError::Closed),
            }
        })?;
    })();
    match result {
        Ok(()) => Ok(session),
        Err(error) => {
            if let Err(cleanup) = session.stop() {
                if matches!(cleanup, RuntimeError::ShutdownForced) {
                    // The worker has confirmed termination and cleared its
                    // lease. Drop this wrapper; the failure still gates retry.
                    eprintln!("Orka infrastructure startup failed: {}; guest shutdown timed out and hard stop completed.", failure_reason(&error));
                    return Err(cleanup);
                }
                // Keep the entire session, not just its error, until process exit.
                std::mem::forget(session);
                return Err(RuntimeError::StopUnconfirmed(format!(
                    "Orka infrastructure startup failed: {}; stopping the VM failed: {}",
                    failure_reason(&error),
                    failure_reason(&cleanup)
                )));
            }
            Err(error)
        }
    }
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn retain_start_failure(
    root: &Path,
    stage: &str,
    error: RuntimeError,
    stderr: std::io::Result<Vec<u8>>,
    operation: WorkspaceOperation,
) -> RuntimeError {
    use std::io::Write;
    let unconfirmed = matches!(error, RuntimeError::StopUnconfirmed(_));
    let reason = failure_reason(&error);
    let (stderr, capture_error) = match stderr {
        Ok(bytes) => (bytes, None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    };
    let directory = root.join(format!(
        "startup-failure-{}",
        bridge_runtime_protocol::Uuid::new_v4()
    ));
    let saved = (|| -> std::io::Result<()> {
        // Fresh names never overwrite evidence or follow an existing file.
        #[cfg(windows)]
        let _held = crate::runtime::windows::security::create_af_directory(&directory)?;
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&directory)?;
        }
        for (name, bytes) in [
            ("qemu-stderr.txt", stderr.clone()),
            (
                "failure.json",
                serde_json::to_vec_pretty(&serde_json::json!({
                    "stage": stage, "reason": reason, "stderrCaptureError": capture_error,
                }))?,
            ),
        ] {
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(directory.join(name))?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        Ok(())
    })();
    let diagnostic: String = String::from_utf8_lossy(&stderr)
        .trim()
        .chars()
        .take(2048)
        .collect();
    let mut message = format!("{stage}: {reason}");
    if !diagnostic.is_empty() {
        message.push_str(&format!(". QEMU: {diagnostic}"));
    }
    match saved {
        Ok(()) => message.push_str(&format!(". Details: {}", directory.display())),
        Err(error) => message.push_str(&format!(". Could not save diagnostics: {error}")),
    }
    if unconfirmed {
        RuntimeError::StopUnconfirmed(message)
    } else {
        // Keep the original typed error; only the display text is private.
        RuntimeError::Startup(Box::new(crate::runtime::types::StartupFailure {
            error,
            operation,
            diagnostic: message,
        }))
    }
}

/// Native selection is Rust-owned; only debug builds may select development paths.
pub fn configured(
    resources: Option<PathBuf>,
    data: Option<PathBuf>,
    local: Option<PathBuf>,
) -> Arc<LocalVm> {
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    if let (Some(resources), Some(data), Some(local)) = (&resources, &data, &local) {
        let root = local.join("local-vm-v1");
        #[cfg(windows)]
        let target = crate::runtime::image_types::ImageTarget::WindowsAmd64;
        #[cfg(target_os = "macos")]
        let target = crate::runtime::image_types::ImageTarget::MacosArm64;
        let release = image::shipping_image(target).and_then(|profile| {
            image::native_host_target(target)
                .ok()
                .map(|host| (profile, host))
        });
        #[cfg(debug_assertions)]
        let development = (
            std::env::var_os("BRIDGE_DEV_IMAGE_DIR").is_some(),
            root.exists(),
        );
        #[cfg(not(debug_assertions))]
        let development = (false, false);
        if let Some(source) = image::select_source(
            cfg!(debug_assertions),
            development.0,
            development.1,
            release,
        ) {
            let close_origin = Arc::new(Mutex::new(None));
            return LocalVm::make_with_close_origin(
                Some(Arc::new(NativeFactory {
                    resources: resources.clone(),
                    data: data.clone(),
                    root,
                    cache: local.join("image-cache-v1"),
                    source,
                    pending: Arc::new(Mutex::new(JournalCustody(None))),
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    close_origin: close_origin.clone(),
                })),
                false,
                close_origin,
            );
        }
    }
    let _ = (resources, data, local);
    LocalVm::unavailable()
}
/// Same native-selected target as `configured`, for the explicit upgrade facade.
/// Never the debug development path: replace/retry only ever move between
/// pinned, release-qualified images.
pub(crate) fn upgrade_source() -> Option<image::ImageSource> {
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    {
        #[cfg(windows)]
        let target = crate::runtime::image_types::ImageTarget::WindowsAmd64;
        #[cfg(target_os = "macos")]
        let target = crate::runtime::image_types::ImageTarget::MacosArm64;
        let profile = image::shipping_image(target)?;
        let host = image::native_host_target(target).ok()?;
        Some(image::ImageSource::Pinned {
            profile: Box::new(profile),
            host,
        })
    }
    #[cfg(not(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    None
}
/// Select source and machine identity on the native side; no renderer input
/// can construct an upgrade target or override its pinned image.
pub fn upgrade_target(resources: &Path) -> Result<UpgradeTarget, RuntimeError> {
    Ok(UpgradeTarget {
        source: upgrade_source().ok_or(RuntimeError::Unavailable)?,
        machine_id: upgrade_machine_id(resources)?,
    })
}
/// Matches the fixed/derived identity `NativeFactory::launch` uses for a brand
/// new installation, so a fresh destination's machine identity is consistent
/// with an ordinary first boot.
fn upgrade_machine_id(
    #[allow(unused_variables)] resources: &Path,
) -> Result<Vec<u8>, RuntimeError> {
    #[cfg(windows)]
    {
        Ok(b"pc-q35-11.0".to_vec())
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        crate::runtime::apple_input::machine_identifier(resources)
    }
    #[cfg(not(any(windows, all(target_os = "macos", target_arch = "aarch64"))))]
    {
        Err(RuntimeError::Unavailable)
    }
}
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn runtime_manifest_pin() -> FilePin {
    FilePin {
        name: "provenance/runtime-manifest.json".into(),
        bytes: 117615,
        sha256: "a1dead19c0d1dcef558008e556cd9bd4a8c5082daf4ecea6f531d03173748385".into(),
    }
}
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn read_runtime_manifest(root: &Path, pin: &FilePin) -> Result<Vec<FilePin>, RuntimeError> {
    use sha2::{Digest, Sha256};
    #[derive(serde::Deserialize)]
    struct Manifest {
        files: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        path: String,
        bytes: u64,
        sha256: String,
    }
    let path = root.join(&pin.name);
    if !fs::symlink_metadata(&path)?.file_type().is_file() {
        return Err(RuntimeError::Unavailable);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() || file.metadata()?.len() != pin.bytes {
        return Err(RuntimeError::Unavailable);
    }
    let mut bytes = Vec::new();
    file.take(pin.bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != pin.bytes || format!("{:x}", Sha256::digest(&bytes)) != pin.sha256 {
        return Err(RuntimeError::Unavailable);
    }
    // The compiled hash authenticates every producer row before projection.
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|_| RuntimeError::Unavailable)?;
    let mut pins: Vec<_> = manifest
        .files
        .into_iter()
        .map(|e| FilePin {
            name: e.path,
            bytes: e.bytes,
            sha256: e.sha256,
        })
        .collect();
    pins.push(pin.clone()); // Nested provenance manifest is itself in the exact inventory.
    Ok(pins)
}
/// The bundled VM engine, checked against the compiled manifest pin. A missing folder or
/// file, or bytes that differ from the pins, is reported as an incomplete engine beside
/// Bridge, not as a bare OS error. Other errors, such as denied access, keep their cause.
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn verified_engine(
    root: PathBuf,
    pin: &FilePin,
) -> Result<crate::runtime::windows::inputs::VerifiedWindowsInputs, RuntimeError> {
    use std::io::ErrorKind;
    read_runtime_manifest(&root, pin)
        .and_then(|pins| verify_windows_runtime(&pins, root))
        .map_err(|error| match error {
            RuntimeError::Io(error)
                if matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidData
                ) =>
            {
                RuntimeError::EngineIncomplete(Some(error))
            }
            RuntimeError::Unavailable => RuntimeError::EngineIncomplete(None),
            error => error,
        })
}
/// This computer's OS product version for Copy details for help, as the image policy reads it.
pub(crate) fn host_version() -> Option<String> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    let target = crate::runtime::image_types::ImageTarget::WindowsAmd64;
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let target = crate::runtime::image_types::ImageTarget::MacosArm64;
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    return image::native_host_target(target)
        .ok()
        .map(|host| host.host_version);
    #[cfg(not(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    None
}
/// Whether the engine bundled beside the app is complete, for Copy details for help. On
/// Windows this is the same check a start makes (`verified_engine`), so it agrees with the
/// EngineMissing cause; on a Mac, the same VM helper check (`helper_path`). None where this build bundles no engine or
/// the check failed for another reason, such as denied access.
pub(crate) fn bundled_files_complete(resources: Option<&Path>) -> Option<bool> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    return engine_complete(resources?.join("native/qemu"), &runtime_manifest_pin());
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return complete(crate::runtime::apple_input::helper_path(resources?));
    #[cfg(not(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    {
        let _ = resources;
        None
    }
}
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn engine_complete(root: PathBuf, pin: &FilePin) -> Option<bool> {
    complete(verified_engine(root, pin))
}
/// The bundled-files fact from the same check a start makes, so it agrees with EngineMissing.
#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn complete<T>(check: Result<T, RuntimeError>) -> Option<bool> {
    match check {
        Ok(_) => Some(true),
        Err(RuntimeError::EngineIncomplete(_)) => Some(false),
        Err(_) => None,
    }
}
/// Reading the saved record is still before any stage; `verifying` is called only once it
/// has opened, as checking its image begins.
#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn reopen(
    root: &Path,
    source: &mut image::ImageSource,
    verifying: impl FnOnce(),
) -> Result<Option<(Journal, Arc<InstalledImageSet>)>, RuntimeError> {
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
        Ok(_) => {
            let journal = Journal::open(root)?;
            verifying();
            let image = image::open_selected(source, &journal)?;
            Ok(Some((journal, image)))
        }
    }
}
#[cfg(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
struct NativeFactory {
    resources: PathBuf,
    /// D (app-data): where setup-v1 model/account metadata lives.
    data: PathBuf,
    root: PathBuf,
    cache: PathBuf,
    source: image::ImageSource,
    pending: Arc<Mutex<JournalCustody>>,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    close_origin: Arc<Mutex<Option<std::time::Instant>>>,
}
#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
impl JournalCustody {
    fn preflight_replacement(&self, target: &UpgradeTarget) -> Result<(), RuntimeError> {
        if let Some(journal) = &self.0 {
            // Use the live journal's verified handles, never reopen or recreate
            // its new-only authority just to inspect replacement eligibility.
            target.source.upgrade_eligibility(journal)?;
        }
        Ok(())
    }
    fn take_for_launch(&mut self, closed: &watch::Receiver<bool>) -> Result<Journal, RuntimeError> {
        // Keep original creation authority through the very last cancellation checkpoint.
        if *closed.borrow() {
            return Err(RuntimeError::Closed);
        }
        self.0.take().ok_or(RuntimeError::Unavailable)
    }
}
#[cfg(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
impl LocalFactory for NativeFactory {
    fn creation_consumed(&self) -> Option<bool> {
        Some(
            self.pending.lock().ok()?.0.as_ref()?.record().phase
                == crate::runtime::journal::StatePhase::Consumed,
        )
    }
    fn preflight_replacement(&self, target: &UpgradeTarget) -> Result<(), RuntimeError> {
        self.pending
            .lock()
            .map_err(|_| RuntimeError::Unavailable)?
            .preflight_replacement(target)
    }
    fn release_stopped(&self) -> Result<(), RuntimeError> {
        self.pending
            .lock()
            .map_err(|_| RuntimeError::Unavailable)?
            .0
            .take();
        Ok(())
    }
    fn fresh_image(&self) -> crate::workspace_fresh::FreshImage {
        use crate::workspace_fresh::{download_sizes, image_cached, FreshImage};
        match &self.source {
            image::ImageSource::Pinned { profile, .. } => {
                if image_cached(&self.cache, &profile.pin.manifest_sha256) {
                    FreshImage::Cached
                } else {
                    FreshImage::Download {
                        bytes: download_sizes(&profile.manifest).map(|(download, _)| download),
                    }
                }
            }
            #[cfg(debug_assertions)]
            image::ImageSource::Development => FreshImage::Unknown,
        }
    }
    fn fresh_download_check(&self) -> crate::local_vm::FreshCheck<'_> {
        use crate::workspace_fresh::{cached_check, download_check, download_sizes};
        Box::pin(async move {
            let (profile, host) = match &self.source {
                image::ImageSource::Pinned { profile, host } => (profile, host),
                #[cfg(debug_assertions)]
                image::ImageSource::Development => return Ok(()),
            };
            // First install would refuse an image this host cannot use, so nothing moves for it.
            let resolved = profile
                .validate_host(host)
                .map_err(|_| (crate::workspace_fresh::Refusal::Unavailable, None))?;
            // A cached image is hashed in full before anything is stopped or retired.
            let cache = self.cache.clone();
            let cached = tokio::task::spawn_blocking(move || cached_check(&cache, &resolved))
                .await
                .unwrap_or(Some(Err(crate::workspace_fresh::Refusal::Unavailable)));
            if let Some(cached) = cached {
                return cached.map_err(|reason| (reason, None));
            }
            let needed = download_sizes(&profile.manifest).map(|(_, needed)| needed);
            download_check(&self.cache, &profile.pin, needed.unwrap_or(0))
                .await
                .map_err(|reason| (reason, needed))
        })
    }
    /// Explicit replace/retry already renamed A and created B under this exact
    /// root; keep that live journal so an ordinary later start reuses its
    /// still-live new-only authority instead of reopening from scratch.
    fn adopt_destination(
        &self,
        journal: crate::runtime::journal::Journal,
    ) -> Result<(), RuntimeError> {
        let mut custody = self.pending.lock().map_err(|_| RuntimeError::Unavailable)?;
        if custody.0.is_some() {
            return Err(RuntimeError::Busy);
        }
        custody.0 = Some(journal);
        Ok(())
    }
    fn launch(
        &self,
        closed: watch::Receiver<bool>,
        progress: Arc<dyn Fn(LocalProgress) + Send + Sync>,
    ) -> StartFuture<'_> {
        let (resources, data, root, pending, source, cache) = (
            self.resources.clone(),
            self.data.clone(),
            self.root.clone(),
            self.pending.clone(),
            self.source.clone(),
            self.cache.clone(),
        );
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let close_origin = self.close_origin.clone();
        Box::pin(blocking_start(move |runtime| {
            use crate::runtime::{self, types::BackendKind};
            if *closed.borrow() {
                return Err(RuntimeError::Closed);
            }
            crate::setup::preflight::before_image_work(
                crate::setup::preflight::observe_native(),
                || {
                    #[cfg(windows)]
                    let inputs = {
                        runtime::windows::launch::control_path(
                            &root,
                            bridge_runtime_protocol::Uuid::nil(),
                        )?;
                        Arc::new(verified_engine(
                            resources.join("native/qemu"),
                            &runtime_manifest_pin(),
                        )?)
                    };
                    // Admission must use the exact live creator journal when present.
                    let mut custody = pending.lock().map_err(|_| RuntimeError::Unavailable)?;
                    match custody.0.as_ref() {
                        Some(journal) => {
                            crate::workspace_upgrade::admit_prepared(&data, &root, journal)?
                        }
                        None => crate::workspace_upgrade::admit(&data, &root)?,
                    }
                    let installed = image::prepare_installation(
                        &source,
                        &root,
                        &cache,
                        &mut custody,
                        closed.clone(),
                        |event| progress(event),
                        || {
                            #[cfg(windows)]
                            let (backend, identity) = (BackendKind::Qemu, b"pc-q35-11.0".to_vec());
                            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                            let (backend, identity) = (
                                BackendKind::Apple,
                                runtime::apple_input::machine_identifier(&resources)?,
                            );
                            if *closed.borrow() {
                                return Err(RuntimeError::Closed);
                            }
                            fs::create_dir_all(root.parent().ok_or(RuntimeError::Unavailable)?)?;
                            Journal::create(&root, backend, identity)
                        },
                        &runtime,
                    )?;
                    progress(LocalProgress::Status(LocalVmStatus::Starting));
                    let utc = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_err(|_| RuntimeError::Unavailable)?
                        .as_secs();
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    let installation = installed.installation_id();
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    let cancel_supported =
                        run_cancel_guest(&installed.identity().build_source_commit);
                    let journal = custody.take_for_launch(&closed)?;
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    let generation = journal.record().generation;
                    drop(custody); // A stopped worker returns the original owner through this slot.
                    #[cfg(windows)]
                    let native =
                        start_windows_session(inputs, journal, installed, &root, utc, pending)?;
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    let session = runtime::apple_session::AppleVmSession::launch_retaining(
                        resources,
                        journal,
                        installed,
                        utc,
                        pending,
                        closed.clone(),
                        close_origin,
                    )?;
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    let native = NativeSession(session, installation, generation, cancel_supported);
                    wait_for_infrastructure(Box::new(native), closed, runtime)
                },
            )?
        }))
    }
}
#[cfg(all(windows, target_arch = "x86_64"))]
fn start_windows_session(
    inputs: Arc<crate::runtime::windows::inputs::VerifiedWindowsInputs>,
    journal: Journal,
    image: Arc<InstalledImageSet>,
    root: &Path,
    utc: u64,
    custody: Arc<Mutex<JournalCustody>>,
) -> Result<NativeSession, RuntimeError> {
    // Keep the verified private root non-replaceable even if failed startup or
    // shutdown releases its worker before diagnostics are written.
    let diagnostic_root = crate::runtime::windows::security::private_af_directory(root)?;
    let installation = image.installation_id();
    let generation = journal.record().generation;
    let cancel_supported = run_cancel_guest(&image.identity().build_source_commit);
    let backend = crate::runtime::windows::backend::WindowsBackend::new(inputs);
    let failure = backend.failure_diagnostics();
    let result =
        crate::runtime::RuntimeWorker::new(Box::new(backend), journal, image).and_then(|worker| {
            crate::runtime::windows::session::WindowsSession::start(
                worker.retain_journal(custody),
                utc,
            )
        });
    match result {
        Ok(session) => Ok(NativeSession {
            session,
            installation,
            generation,
            cancel_supported,
            root: root.to_owned(),
            _diagnostic_root: diagnostic_root,
        }),
        Err(error) => Err(retain_start_failure(
            root,
            failure.stage(),
            error,
            failure.stderr(),
            failure.operation(),
        )),
    }
}
#[cfg(all(windows, target_arch = "x86_64"))]
struct NativeSession {
    session: crate::runtime::windows::session::WindowsSession,
    installation: bridge_runtime_protocol::Uuid,
    generation: u64,
    cancel_supported: bool,
    root: PathBuf,
    _diagnostic_root: fs::File,
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
struct NativeSession(
    crate::runtime::apple_session::AppleVmSession,
    bridge_runtime_protocol::Uuid,
    u64,
    bool,
);
#[cfg(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
impl LocalSession for NativeSession {
    fn workspace_identity(&self) -> Option<crate::local_vm::WorkspaceIdentity> {
        Some(crate::local_vm::WorkspaceIdentity {
            #[cfg(windows)]
            installation: self.installation,
            #[cfg(windows)]
            generation: self.generation,
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            installation: self.1,
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            generation: self.2,
        })
    }
    fn run_cancel_supported(&self) -> bool {
        #[cfg(windows)]
        {
            self.cancel_supported
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            self.3
        }
    }
    fn with_client(
        &mut self,
        work: &mut dyn FnMut(
            bridge_runtime_protocol::Uuid,
            &mut VmClient,
        ) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        #[cfg(windows)]
        {
            work(self.installation, self.session.client_mut()?)
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            self.0
                .transport()
                .ok_or(RuntimeError::Unavailable)?
                .borrow_client(|client| work(self.1, client))
                .map_err(|_| RuntimeError::Unavailable)?
        }
    }
    fn execute(&mut self, request: EngineRequest) -> TransportFuture<'_> {
        #[cfg(windows)]
        {
            Box::pin(async move {
                let client = self
                    .session
                    .client_mut()
                    .map_err(|_| EngineError::new(ErrorKind::Unavailable))?;
                let id = client
                    .execute(request.action, None)
                    .map_err(|_| EngineError::new(ErrorKind::Execution))?;
                let result = client
                    .result(id)
                    .map_err(|_| EngineError::new(ErrorKind::Execution))?;
                Ok(EngineOutput {
                    exit: result.exit,
                    stdout: result.stdout,
                    stderr: if result.has_diagnostics {
                        vec![1]
                    } else {
                        Vec::new()
                    },
                })
            })
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        Box::pin(async move {
            self.0
                .transport()
                .ok_or_else(|| EngineError::new(ErrorKind::Unavailable))?
                .execute(request)
                .await
        })
    }
    fn stop(&mut self) -> Result<(), RuntimeError> {
        #[cfg(windows)]
        {
            self.session.shutdown().map_err(|error| {
                let stderr = self
                    .session
                    .diagnostics()
                    .map(|diagnostics| diagnostics.stderr)
                    .map_err(|error| std::io::Error::other(error.to_string()));
                retain_start_failure(
                    &self.root,
                    "Shut down guest",
                    error,
                    stderr,
                    WorkspaceOperation::Stop,
                )
            })
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        self.0.stop()
    }
    fn lost(&mut self) -> bool {
        #[cfg(windows)]
        {
            self.session.lost()
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            self.0.lost()
        }
        // Another native session supplies its own check; without one nothing is seen.
        #[cfg(not(any(windows, all(target_os = "macos", target_arch = "aarch64"))))]
        {
            false
        }
    }
}
#[cfg(test)]
#[path = "local_vm_native_tests.rs"]
mod tests;
