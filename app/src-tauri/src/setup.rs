use crate::runtime::credential_store::{NativeCall, StoreError};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SetupChoice {
    LocalVm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FirstJobPhase {
    Setup,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FirstJobSnapshot {
    pub id: bridge_runtime_protocol::Uuid,
    pub prompt: String,
    pub phase: FirstJobPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspacePhase {
    Verifying,
    /// Downloading the image; bytes count every asset.
    Downloading,
    /// Downloading the image again after the saved download failed verification.
    Redownloading,
    Materializing,
    Starting,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceProgress {
    pub phase: WorkspacePhase,
    pub bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub elapsed_ms: u64,
    pub remaining_ms: Option<u64>,
}

fn is_false(value: &bool) -> bool {
    !*value
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupSnapshot {
    pub selected: Option<SetupChoice>,
    local_vm: &'static str,
    local_vm_error: Option<String>,
    model: &'static str,
    /// Affirmed by the native VM facet, never inferred from saved selection or readiness.
    model_supported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_progress: Option<WorkspaceProgress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preflight_failure: Option<preflight::Failure>,
    /// Present only while the local workspace is failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_failure: Option<crate::runtime::types::WorkspaceFailure>,
    /// Native-set only. True once this process has observed any upgrade-backed
    /// destination or an interrupted/restored transaction; never cleared within
    /// a process. Omitted (not just false) in the ordinary, never-replaced case.
    #[serde(skip_serializing_if = "is_false")]
    pub workspace_replaced: bool,
    /// The last Start a fresh workspace in this run, or one finished at launch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_fresh: Option<crate::workspace_fresh::FreshStatusDto>,
    /// Whether Start a fresh workspace can start, and what first install will need.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_fresh_plan: Option<crate::workspace_fresh::FreshPlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_job: Option<FirstJobSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_job_unreadable: Option<bridge_runtime_protocol::Uuid>,
}

impl SetupSnapshot {
    pub fn with_model_support(mut self, supported: bool) -> Self {
        self.model_supported = supported;
        self
    }
    pub fn with_model(mut self, state: &'static str) -> Self {
        self.model = state;
        self
    }
    pub fn with_local_vm(mut self, state: &'static str, error: Option<String>) -> Self {
        self.local_vm = state;
        self.local_vm_error = error;
        self
    }
    pub fn with_first_job(mut self, first_job: Option<FirstJobSnapshot>) -> Self {
        self.first_job = first_job;
        self
    }
    pub fn with_first_job_unreadable(mut self, token: bridge_runtime_protocol::Uuid) -> Self {
        self.first_job_unreadable = Some(token);
        self
    }
}

/// Native build facts for the welcome screen; no renderer input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupRequirements {
    memory_bytes: u64,
    state_disk_bytes: u64,
    download_bytes: Option<u64>,
    setup_disk_bytes: Option<u64>,
    free_disk_bytes: Option<u64>,
    ready_seconds: Option<u64>,
}
fn requirements_from(
    image_bytes: Option<u64>,
    download_bytes: Option<u64>,
    first_run: Option<crate::catalog::FirstRun>,
) -> Option<SetupRequirements> {
    // A build without a pinned image has no requirements to show.
    image_bytes?;
    Some(SetupRequirements {
        memory_bytes: bridge_runtime_protocol::MEMORY_BYTES,
        state_disk_bytes: bridge_runtime_protocol::STATE_BYTES,
        download_bytes,
        setup_disk_bytes: first_run.map(|run| run.disk_bytes),
        free_disk_bytes: first_run.map(|run| run.free_bytes),
        ready_seconds: first_run.and_then(|run| run.ready_seconds),
    })
}
/// Debug overrides retain engineering sizes; release uses the selected platform image.
#[cfg(debug_assertions)]
pub fn setup_requirements() -> Option<SetupRequirements> {
    requirements_from(crate::dev_image::pinned_image_bytes(), None, None)
}
#[cfg(not(debug_assertions))]
pub fn setup_requirements() -> Option<SetupRequirements> {
    use crate::{catalog, runtime::image_types::ImageTarget};
    let target = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some(ImageTarget::MacosArm64)
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some(ImageTarget::WindowsAmd64)
    } else {
        None
    };
    requirements_from(
        catalog::IMAGE_BYTES,
        target.and_then(catalog::image_download_bytes),
        target.and_then(catalog::first_run),
    )
}

#[cfg(test)]
mod requirements_tests {
    use super::*;
    #[test]
    fn requirements_use_protocol_sizes_and_exact_fields() {
        let run = crate::catalog::FirstRun {
            disk_bytes: 11,
            free_bytes: 13,
            ready_seconds: Some(17),
        };
        let r = requirements_from(Some(7), Some(5), Some(run)).unwrap();
        assert_eq!(
            serde_json::to_value(r).unwrap(),
            serde_json::json!({
                "memoryBytes": bridge_runtime_protocol::MEMORY_BYTES,
                "stateDiskBytes": bridge_runtime_protocol::STATE_BYTES,
                "downloadBytes": 5,
                "setupDiskBytes": 11,
                "freeDiskBytes": 13,
                "readySeconds": 17
            })
        );
        assert_eq!(requirements_from(None, None, Some(run)), None);
        let unmeasured =
            serde_json::to_value(requirements_from(Some(7), None, None).unwrap()).unwrap();
        for field in [
            "downloadBytes",
            "setupDiskBytes",
            "freeDiskBytes",
            "readySeconds",
        ] {
            assert_eq!(unmeasured[field], serde_json::Value::Null, "{field}");
        }
    }
    #[test]
    fn unmeasured_first_runs_are_not_claimed_for_new_pins() {
        use crate::{catalog::first_run, runtime::image_types::ImageTarget};
        assert!(first_run(ImageTarget::MacosArm64).is_none());
        assert!(first_run(ImageTarget::WindowsAmd64).is_none());
    }
    #[test]
    fn cache_space_is_bound_to_each_pinned_download_and_disk() {
        use crate::{catalog, runtime::image_types::ImageTarget};
        for (target, disk, expected) in [
            (ImageTarget::MacosArm64, 17_179_869_184, 18_494_923_167),
            (ImageTarget::WindowsAmd64, 1_802_436_608, 2_898_309_109),
        ] {
            assert_eq!(
                catalog::image_download_bytes(target).unwrap() + disk,
                expected,
                "{target:?}"
            );
        }
    }
    #[test]
    fn download_sizes_include_compressed_image_and_direct_boot_files() {
        use crate::{
            catalog::image_download_bytes as download_bytes, runtime::image_types::ImageTarget,
        };
        assert_eq!(download_bytes(ImageTarget::MacosArm64), Some(1_315_053_983));
        assert_eq!(
            download_bytes(ImageTarget::WindowsAmd64),
            Some(1_095_872_501)
        );
    }
    #[cfg(not(debug_assertions))]
    #[test]
    fn release_reports_selected_platform_requirements() {
        assert_eq!(
            setup_requirements().is_some(),
            crate::catalog::IMAGE_BYTES.is_some()
        );
        assert_eq!(
            setup_requirements()
                .and_then(|r| r.download_bytes)
                .is_some(),
            crate::catalog::IMAGE_AVAILABLE
        );
    }
    #[cfg(all(
        debug_assertions,
        any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "windows", target_arch = "x86_64")
        )
    ))]
    #[test]
    fn debug_supported_target_reports_requirements_without_a_download() {
        assert!(setup_requirements().is_some());
        assert_eq!(setup_requirements().unwrap().download_bytes, None);
    }
}

#[derive(Debug, Serialize)]
struct StoreDiagnostic {
    call: NativeCall,
    code: u32,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelRecovery {
    installation: bridge_runtime_protocol::Uuid,
    saved_installation: bridge_runtime_protocol::Uuid,
    credential_slot: bridge_runtime_protocol::Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    reset_stage: Option<&'static str>,
}
#[derive(Debug, Serialize)]
pub struct SetupError {
    kind: &'static str,
    message: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    vendor: Option<bridge_runtime_protocol::ModelVendor>,
    // Only the finite call and numeric code may cross to the sign-in error UI.
    #[serde(skip_serializing_if = "Option::is_none")]
    native: Option<StoreDiagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery: Option<Box<ModelRecovery>>,
    #[serde(skip)]
    diagnostic: Option<bridge_runtime_protocol::ModelDiagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cleanup: Option<(&'static str, &'static str)>,
    #[serde(rename = "cleanupResult", skip_serializing_if = "Option::is_none")]
    cleanup_result: Option<CleanupResult>,
    /// Copilot preflight outcomes and the model choice only, boxed to keep errors small.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    copilot: Option<Box<CopilotDetail>>,
}
/// Clipboard projection of the closed guest diagnostic, never process output or identity.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CleanupResult {
    classification: bridge_runtime_protocol::ModelDiagnosticClass,
    stage: Option<bridge_runtime_protocol::ModelStage>,
    error_code: Option<bridge_runtime_protocol::ModelErrorCode>,
}
#[derive(Debug, Default, Serialize)]
struct CopilotDetail {
    /// The GitHub login read with the sign-in, never an e-mail.
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    /// The model that is no longer offered, the account's usable models for the AI
    /// card's picker, and the row it starts on. The person still confirms.
    #[serde(skip_serializing_if = "Option::is_none")]
    wanted: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    models: Option<Vec<crate::copilot_preflight::Offered>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preselected: Option<String>,
}
impl SetupError {
    pub(crate) fn connect(diagnostic: Option<bridge_runtime_protocol::ModelDiagnostic>) -> Self {
        use bridge_runtime_protocol::ModelErrorCode;
        let kind = match diagnostic.as_ref().and_then(|d| d.error_code) {
            Some(ModelErrorCode::CredentialRejected) => "modelCredentialRejected",
            Some(ModelErrorCode::ProviderUnreachable) => "modelProviderUnreachable",
            Some(ModelErrorCode::ModelUnavailable) => "modelModelUnavailable",
            _ => "modelConnect",
        };
        Self {
            diagnostic,
            ..Self::model(kind)
        }
    }
    fn cleanup_failure(
        kind: &'static str,
        operation: &'static str,
        class: &'static str,
        diagnostic: Option<bridge_runtime_protocol::ModelDiagnostic>,
    ) -> Self {
        Self {
            cleanup: Some((operation, class)),
            cleanup_result: diagnostic.map(|d| CleanupResult {
                classification: d.classification,
                stage: d.stage,
                error_code: d.error_code,
            }),
            ..Self::model(kind)
        }
    }
    pub(crate) fn model_detail(&self) -> Option<String> {
        if let Some(outcome) = self.kind.strip_prefix("modelCopilot") {
            return Some(format!("{} Copilot preflight: {outcome}", self.message));
        }
        if let Some((operation, class)) = self.cleanup {
            return Some(format!("{operation}:{class}"));
        }
        self.diagnostic
            .as_ref()
            .and_then(|d| serde_json::to_string(d).ok())
            .map(|detail| format!("{} Guest Connect: {detail}", self.message))
    }
    pub(crate) fn store(error: StoreError) -> Self {
        Self {
            native: match error {
                StoreError::Native { call, code } => Some(StoreDiagnostic { call, code }),
                _ => None,
            },
            ..Self::model("modelStore")
        }
    }
    pub(crate) fn model(kind: &'static str) -> Self {
        let message = match kind {
            "modelInstallationMismatch" => "Bridge's saved AI connection is from an earlier setup.",
            "modelKeyInvalid" => "Paste the whole key with the selected company's key prefix.",
            "modelAlreadyAssociated" => "Remove the saved AI connection before connecting another.",
            "modelCredentialRejected" => "The model company did not accept this key.",
            "modelProviderUnreachable" => "The workspace could not reach the model company.",
            "modelModelUnavailable" => "The selected model is not listed for this key.",
            "modelKeyCleanup" => "Key removal was not confirmed. The saved connection was kept for another removal attempt.",
            "modelKeyUnsupported" => "The workspace on this computer cannot use an API key. Its image predates API-key connections.",
            "modelCaptureUnavailable" => {
                "Install GitHub CLI and sign in to github.com before connecting."
            }
            "modelCaptureFailed" => {
                "The stored GitHub sign-in could not be read. Check your GitHub CLI sign-in."
            }
            "modelCaptureInvalid" => "The stored GitHub sign-in returned invalid credential data.",
            "modelCaptureTimedOut" => "Reading the stored GitHub sign-in timed out.",
            "modelStore" => "The native credential store could not save or load the sign-in.",
            "modelGuest" => "The guest model handler is unavailable or is not idle.",
            "modelReconnect" => "Bridge could not remove the previous AI connection from the local cluster. The saved sign-in was kept.",
            "modelReconnectImage" => "Bridge could not clean up the previous model connection. The local cluster may need a newer image. The saved sign-in was kept.",
            "modelCopilotTokenType" => "This GitHub sign-in is a classic token, which GitHub Copilot does not accept here.",
            "modelCopilotSignInRejected" => "GitHub did not accept the GitHub CLI sign-in.",
            "modelCopilotAccessDenied" => "GitHub Copilot is not available to this GitHub account.",
            "modelCopilotUnreachable" => "This computer could not reach GitHub Copilot.",
            "modelCopilotMalformed" => "GitHub Copilot sent a reply Bridge does not understand.",
            "modelCopilotModelNotOffered" => "GitHub Copilot does not offer the chosen model for this account.",
            "modelCopilotChooseModel" => "Choose a GitHub Copilot model to connect.",
            "modelDelivery" => {
                "Private credential delivery was not acknowledged. Completion is unknown."
            }
            "modelConnect" => {
                "Guest Connect did not acknowledge a ready model. Completion is unknown."
            }
            "modelBusy" => "Another operation is using the local VM. Wait for it to finish.",
            "modelSession" => "The local VM is not available for model connection.",
            _ => "The stored model connection is unavailable or its completion is unknown.",
        };
        Self {
            kind,
            message,
            vendor: None,
            cleanup: None,
            cleanup_result: None,
            diagnostic: None,
            native: None,
            recovery: None,
            copilot: None,
        }
    }
    pub fn storage() -> Self {
        storage_error()
    }
}
fn storage_error() -> SetupError {
    SetupError {
        kind: "storage",
        message: "The setup choice could not be read or saved.",
        vendor: None,
        cleanup: None,
        cleanup_result: None,
        diagnostic: None,
        native: None,
        recovery: None,
        copilot: None,
    }
}

#[path = "setup_preflight.rs"]
pub mod preflight;

#[path = "setup_help.rs"]
pub mod help;
#[path = "setup_model.rs"]
mod model;
pub(crate) use model::RetiredReset;
pub use model::{CopilotCheck, KeyVendor, ModelSetupState};
pub(crate) fn publish_upgrade_metadata(
    root: &Path,
    name: &str,
    bytes: &[u8],
) -> Result<(), SetupError> {
    model::write_upgrade_file(root, name, bytes)
}

/// Owns preferences and an opaque sign-in association, never stored secret bytes.
pub struct SetupStore {
    root: Option<PathBuf>,
    upgrade_root: Option<PathBuf>,
    access: Mutex<()>,
    /// Asked before any Copilot sign-in is saved for, or delivered to, the workspace.
    copilot: crate::copilot_preflight::Preflight,
    /// The selection of the current boot's Copilot attempt, so a same-lease retry
    /// repeats the model the preflight chose. A new boot cleans up instead.
    copilot_attempt: Mutex<
        Option<(
            bridge_runtime_protocol::Uuid,
            bridge_runtime_protocol::ModelSelection,
        )>,
    >,
}
impl SetupStore {
    pub fn new(app_data: Option<PathBuf>) -> Self {
        Self::with_upgrade_root(app_data.clone(), app_data)
    }
    /// Both native-owned roots are required: Windows roaming/local are distinct.
    pub fn with_upgrade_root(app_data: Option<PathBuf>, local: Option<PathBuf>) -> Self {
        Self {
            root: app_data.map(|path| path.join("setup-v1")),
            upgrade_root: local,
            access: Mutex::new(()),
            // Unit tests drive the setup state machine with synthetic sign-ins and no network.
            copilot: if cfg!(test) {
                crate::copilot_preflight::Preflight::offline(&["gpt-5.6-terra", "gpt-4.1", "m"])
            } else {
                crate::copilot_preflight::Preflight::network()
            },
            copilot_attempt: Mutex::new(None),
        }
    }
    /// Replace the Copilot preflight's answer source (tests and fixtures).
    pub fn with_copilot_preflight(
        mut self,
        preflight: crate::copilot_preflight::Preflight,
    ) -> Self {
        self.copilot = preflight;
        self
    }
    pub async fn status_async(self: Arc<Self>) -> Result<SetupSnapshot, SetupError> {
        tokio::task::spawn_blocking(move || self.status())
            .await
            .map_err(|_| storage_error())?
    }
    pub async fn select_local_async(self: Arc<Self>) -> Result<SetupSnapshot, SetupError> {
        tokio::task::spawn_blocking(move || self.select_local())
            .await
            .map_err(|_| storage_error())?
    }
    pub async fn clear_local_async(self: Arc<Self>) -> Result<SetupSnapshot, SetupError> {
        tokio::task::spawn_blocking(move || {
            let _access = self.access.lock().map_err(|_| storage_error())?;
            let root = self.root.as_deref().ok_or_else(storage_error)?;
            if selected(root)? {
                fs::remove_file(root.join("local-vm")).map_err(|_| storage_error())?;
            }
            snapshot(root)
        })
        .await
        .map_err(|_| storage_error())?
    }
    pub fn status(&self) -> Result<SetupSnapshot, SetupError> {
        let _access = self.access.lock().map_err(|_| storage_error())?;
        snapshot(self.root.as_deref().ok_or_else(storage_error)?)
    }
    pub fn select_local(&self) -> Result<SetupSnapshot, SetupError> {
        let _access = self.access.lock().map_err(|_| storage_error())?;
        let root = self.root.as_deref().ok_or_else(storage_error)?;
        if !selected(root)? {
            fs::create_dir_all(root.parent().ok_or_else(storage_error)?)
                .map_err(|_| storage_error())?;
            match fs::create_dir(root) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(_) => return Err(storage_error()),
            }
            // Revalidate after directory creation, including the concurrent creator case.
            selected(root)?;
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(root.join("local-vm"))
            {
                Ok(file) => file.sync_all().map_err(|_| storage_error())?,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(_) => return Err(storage_error()),
            }
        }
        snapshot(root)
    }
}

fn selected(root: &Path) -> Result<bool, SetupError> {
    // Windows can report NotFound for a child of a regular file. Validate the
    // native app-data parent separately instead of mistaking that for no choice.
    match fs::metadata(root.parent().ok_or_else(storage_error)?) {
        Ok(metadata) if metadata.is_dir() => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        _ => return Err(storage_error()),
    }
    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        _ => return Err(storage_error()),
    }
    match fs::symlink_metadata(root.join("local-vm")) {
        Ok(metadata) if metadata.file_type().is_file() && metadata.len() == 0 => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        _ => Err(storage_error()),
    }
}
fn snapshot(root: &Path) -> Result<SetupSnapshot, SetupError> {
    Ok(SetupSnapshot {
        selected: selected(root)?.then_some(SetupChoice::LocalVm),
        // Selection is not runtime readiness. These gates have no renderer override.
        local_vm: "notIntegrated",
        local_vm_error: None,
        model: "locked",
        model_supported: false,
        workspace_progress: None,
        preflight_failure: None,
        workspace_failure: None,
        workspace_replaced: false,
        workspace_fresh: None,
        workspace_fresh_plan: None,
        first_job: None,
        first_job_unreadable: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{mpsc, Arc, Barrier},
        time::Duration,
    };

    #[test]
    fn only_native_enrichment_affirms_model_support() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SetupStore::new(Some(tmp.path().to_owned()));
        let selected = store
            .select_local()
            .unwrap()
            .with_local_vm("ready", None)
            .with_model("available");
        assert!(!selected.model_supported);
        for supported in [false, true] {
            let enriched = store
                .status()
                .unwrap()
                .with_model_support(supported)
                .with_local_vm("installing", None)
                .with_model("locked");
            assert_eq!(
                serde_json::to_value(enriched).unwrap()["modelSupported"],
                supported
            );
        }
    }

    #[test]
    fn workspace_replaced_is_omitted_false_and_present_true() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SetupStore::new(Some(tmp.path().to_owned()));
        let unset = store
            .status()
            .unwrap()
            .with_model_support(false)
            .with_local_vm("notIntegrated", None)
            .with_model("locked");
        let value = serde_json::to_value(unset).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "selected": null,
                "localVm": "notIntegrated",
                "localVmError": null,
                "model": "locked",
                "modelSupported": false
            })
        );
        let mut replaced = store
            .status()
            .unwrap()
            .with_model_support(false)
            .with_local_vm("notIntegrated", None)
            .with_model("locked");
        replaced.workspace_replaced = true;
        assert_eq!(
            serde_json::to_value(replaced).unwrap(),
            serde_json::json!({
                "selected": null,
                "localVm": "notIntegrated",
                "localVmError": null,
                "model": "locked",
                "modelSupported": false,
                "workspaceReplaced": true
            })
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn filesystem_waits_do_not_stall_the_async_caller() {
        for select in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let store = Arc::new(SetupStore::new(Some(tmp.path().to_owned())));
            let barrier = Arc::new(Barrier::new(2));
            let (send, receive) = mpsc::channel();
            let blocked = Arc::clone(&store);
            let waiting = Arc::clone(&barrier);
            let holder = std::thread::spawn(move || {
                let _guard = blocked.access.lock().unwrap();
                waiting.wait();
                receive.recv_timeout(Duration::from_secs(2)).is_ok()
            });
            barrier.wait();
            tokio::join!(biased;
                async {
                    if select { store.select_local_async().await.unwrap(); }
                    else { store.status_async().await.unwrap(); }
                },
                async { tokio::task::yield_now().await; let _ = send.send(()); }
            );
            assert!(
                holder.join().unwrap(),
                "Preference I/O blocked the async caller"
            );
        }
    }
}
