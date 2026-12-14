use super::*;
use crate::copilot_preflight::CheckError;
use crate::runtime::{
    client::VmClient, credential_store::CredentialStore, credentials::CapturedGithubToken,
};
use bridge_runtime_protocol::*;
use serde::Deserialize;
use std::io::{Read, Write};

#[derive(Debug, Serialize)]
pub struct ModelSetupState {
    pub associated: bool,
    /// Matching Connect acknowledgment on this lease, not inference or fresh gateway inspection.
    pub ready: bool,
    pub unknown: bool,
    pub connection: Option<ModelConnection>,
    /// GitHub login verified when this Copilot sign-in was saved. Ready connections only.
    pub account: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Storing,
    Stored,
    Pending,
    Connected,
    Cleared,
}
/// Closed key-company input; provider names and setup models remain native-owned.
pub type KeyVendor = ModelVendor;

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum CredentialKind {
    #[default]
    Copilot,
    Key,
}
impl CredentialKind {
    fn is_copilot(&self) -> bool {
        *self == Self::Copilot
    }
}
fn key_selection(vendor: KeyVendor) -> ModelSelection {
    ModelSelection {
        vendor: Some(vendor),
        provider: "bridge-model".into(),
        model: match vendor {
            KeyVendor::Openai => "gpt-4.1",
            KeyVendor::Anthropic => "claude-sonnet-5-5",
        }
        .into(),
    }
}
/// The person's choice from the account's own catalog; Bridge never picks one itself.
fn copilot_selection(model: Option<&str>) -> Result<ModelSelection, SetupError> {
    let model = model.ok_or_else(|| SetupError::model("modelCopilotChooseModel"))?;
    if !crate::copilot_preflight::valid_id(model) {
        return Err(SetupError::model("modelCopilotChooseModel"));
    }
    Ok(ModelSelection {
        vendor: None,
        provider: "copilot".into(),
        model: model.into(),
    })
}
// Only the Unix-only scenarios use this.
#[cfg(all(test, unix))]
fn default_selection(vendor: Option<KeyVendor>) -> ModelSelection {
    vendor.map(key_selection).unwrap_or_else(|| {
        copilot_selection(Some(crate::copilot_preflight::PREFERRED_MODELS[0])).unwrap()
    })
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Binding {
    #[serde(default, skip_serializing_if = "CredentialKind::is_copilot")]
    kind: CredentialKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vendor: Option<KeyVendor>,
    slot: Uuid,
    installation: Uuid,
    phase: Phase,
    nonce: Option<Uuid>,
    connection: Option<ModelConnection>,
    /// Pending only: the attempt has handed the guest at most the credential, and no model
    /// connect was sent. The guest keeps a delivered credential in memory only, so once that
    /// workspace has stopped nothing of the attempt is left in it. Cleared, durably, before the
    /// connect is sent; a record without it can have reached kmx.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    delivering: bool,
}
impl Binding {
    /// Nothing but the credential can have reached the guest in this Pending attempt.
    fn only_delivering(&self) -> bool {
        self.phase == Phase::Pending && self.connection.is_none() && self.delivering
    }
    /// Back to a saved, unconnected sign-in or key.
    fn settle_stored(&mut self) {
        self.phase = Phase::Stored;
        self.nonce = None;
        self.connection = None;
        self.delivering = false;
    }
}
fn unavailable() -> SetupError {
    SetupError::model("modelUnavailable")
}
/// A typed preflight refusal. Nothing has been saved or delivered when this is returned.
fn copilot_error(error: crate::copilot_preflight::CheckError, account: Option<&str>) -> SetupError {
    use crate::copilot_preflight::PreflightFailure;
    let mut setup = SetupError::model(match &error {
        CheckError::Failure(PreflightFailure::TokenType) => "modelCopilotTokenType",
        CheckError::Failure(PreflightFailure::SignInRejected) => "modelCopilotSignInRejected",
        CheckError::Failure(PreflightFailure::AccessDenied) => "modelCopilotAccessDenied",
        CheckError::Failure(PreflightFailure::Unreachable) => "modelCopilotUnreachable",
        CheckError::Failure(PreflightFailure::Malformed) => "modelCopilotMalformed",
        CheckError::NotOffered { .. } => "modelCopilotModelNotOffered",
    });
    let mut detail = CopilotDetail {
        account: account
            .filter(|login| crate::runtime::credentials::valid_login(login))
            .map(String::from),
        ..CopilotDetail::default()
    };
    if let CheckError::NotOffered { wanted, catalog } = error {
        detail.preselected = crate::copilot_preflight::preselect(None, &catalog);
        detail.models = Some(catalog.models());
        detail.wanted = Some(wanted);
    }
    setup.copilot = Some(Box::new(detail));
    setup
}
/// Not a failure: the sign-in is good and these are the models to choose from.
fn choose_model(account: Option<String>, check: CopilotCheck) -> SetupError {
    SetupError {
        copilot: Some(Box::new(CopilotDetail {
            account: account.filter(|login| crate::runtime::credentials::valid_login(login)),
            preselected: check.preselected,
            models: Some(check.models),
            wanted: None,
        })),
        ..SetupError::model("modelCopilotChooseModel")
    }
}
fn capture_error(error: crate::runtime::credentials::CaptureError) -> SetupError {
    use crate::runtime::credentials::CaptureError;
    SetupError::model(match error {
        CaptureError::Unavailable => "modelCaptureUnavailable",
        CaptureError::Failed => "modelCaptureFailed",
        CaptureError::InvalidOutput => "modelCaptureInvalid",
        CaptureError::TimedOut => "modelCaptureTimedOut",
    })
}
/// A Copilot sign-in and model checked on this computer, before the workspace is touched.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopilotCheck {
    /// GitHub login read with the sign-in, when GitHub CLI reported one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The account's usable models, in GitHub's order, for the AI card's picker.
    pub models: Vec<crate::copilot_preflight::Offered>,
    /// The row the picker starts on; the person still confirms it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preselected: Option<String>,
}
fn valid_saved_connection(b: &Binding) -> bool {
    b.connection
        .as_ref()
        .is_none_or(|c| !c.id.is_nil() && !c.generation.is_nil() && c.selection.valid())
}
fn mismatch(installation: Uuid, b: &Binding) -> SetupError {
    if !valid_saved_connection(b) {
        return unavailable();
    }
    SetupError {
        recovery: Some(Box::new(ModelRecovery {
            installation,
            saved_installation: b.installation,
            credential_slot: b.slot,
            reset_stage: None,
        })),
        ..SetupError::model("modelInstallationMismatch")
    }
}
fn read_binding(root: &Path) -> Result<Option<Binding>, SetupError> {
    let path = root.join("model-v1");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_file() && m.len() <= 16384 => {}
        _ => return Err(unavailable()),
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|_| unavailable())?
        .take(16385)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable())?;
    if bytes.len() > 16384 {
        return Err(unavailable());
    }
    decode_binding(&bytes).map(Some)
}
fn decode_binding(bytes: &[u8]) -> Result<Binding, SetupError> {
    let b: Binding = serde_json::from_slice(bytes).map_err(|_| unavailable())?;
    if (b.kind == CredentialKind::Key) != b.vendor.is_some()
        || b.connection
            .as_ref()
            .is_some_and(|c| c.selection.vendor != b.vendor)
        || b.slot.is_nil()
        || b.installation.is_nil()
        || b.nonce.is_some_and(|id| id.is_nil())
        || (matches!(b.phase, Phase::Storing | Phase::Stored)
            && (b.nonce.is_some() || b.connection.is_some()))
        || (matches!(b.phase, Phase::Connected | Phase::Cleared)
            && (b.nonce.is_none() || b.connection.is_none()))
    {
        return Err(unavailable());
    }
    Ok(b)
}
fn write_binding(root: &Path, b: &Binding) -> Result<(), SetupError> {
    write_file(
        root,
        "model-v1",
        &serde_json::to_vec(b).map_err(|_| unavailable())?,
    )
}
pub(super) fn write_upgrade_file(root: &Path, name: &str, bytes: &[u8]) -> Result<(), SetupError> {
    write_file(root, name, bytes)
}
fn write_file(root: &Path, name: &str, bytes: &[u8]) -> Result<(), SetupError> {
    let path = root.join(format!("model-next-{}", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|_| unavailable())?;
    let result = (|| {
        file.write_all(bytes).map_err(|_| unavailable())?;
        file.sync_all().map_err(|_| unavailable())?;
        drop(file);
        crate::runtime::journal::replace(&path, &root.join(name)).map_err(|_| unavailable())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&path);
    }
    result
}
/// Exact nonsecret source bytes, held under the existing mutation owner.
#[allow(dead_code)] // Native upgrade backend remains unexposed until credential guards land.
pub(crate) struct UpgradeMetadata {
    pub model: Option<Vec<u8>>,
    pub account: Option<Vec<u8>>,
    _owner: ModelOwner,
}
pub(crate) struct ModelOwner(fs::File, u32);
impl Drop for ModelOwner {
    fn drop(&mut self) {
        // Closing alone can leave custody in a concurrent fork. Only the
        // acquiring process may explicitly release the shared lock.
        if self.1 == std::process::id() {
            let _ = self.0.unlock();
        }
    }
}
impl SetupStore {
    pub(crate) fn clear_upgrade_slot(&self, slot: Uuid) -> Result<(), SetupError> {
        let root = self.root.as_deref().ok_or_else(unavailable)?;
        if read_binding(root)?.is_some_and(|b| b.slot == slot) {
            fs::remove_file(root.join("model-v1")).map_err(|_| unavailable())?;
        }
        let account = root.join(ACCOUNT_FILE);
        match fs::symlink_metadata(&account) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Ok(m) if m.is_file() && m.len() <= MAX_ACCOUNT_FILE => {
                let bytes = fs::read(&account).map_err(|_| unavailable())?;
                let record: AccountRecord =
                    serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
                if record.slot == slot {
                    fs::remove_file(account).map_err(|_| unavailable())?;
                }
            }
            _ => return Err(unavailable()),
        }
        let dir = cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())
            .map_err(|_| unavailable())?;
        crate::runtime::image_cache::fs::sync(&dir).map_err(|_| unavailable())
    }
    pub(crate) fn upgrade_slot(model: Option<&[u8]>) -> Result<Option<Uuid>, SetupError> {
        model
            .map(|bytes| decode_binding(bytes).map(|b| b.slot))
            .transpose()
    }
    pub(crate) fn transferred_model(
        model: Option<&[u8]>,
        destination: Uuid,
    ) -> Result<Option<Vec<u8>>, SetupError> {
        let Some(bytes) = model else { return Ok(None) };
        let mut b = decode_binding(bytes)?;
        if !valid_saved_connection(&b) || destination.is_nil() {
            return Err(unavailable());
        }
        if !matches!(b.phase, Phase::Stored | Phase::Connected) {
            return Ok(None);
        }
        b.installation = destination;
        b.settle_stored();
        serde_json::to_vec(&b).map(Some).map_err(|_| unavailable())
    }
    /// Recovery already has exact durable snapshots; lock without interpreting a
    /// temporarily mixed pair of records as a new credential association.
    #[allow(dead_code)]
    pub(crate) fn lock_upgrade_metadata(&self) -> Result<ModelOwner, SetupError> {
        let root = self.root.as_ref().ok_or_else(unavailable)?;
        model_owner(root)
    }
    #[allow(dead_code)]
    pub(crate) fn snapshot_for_upgrade(
        &self,
        installation: Uuid,
    ) -> Result<UpgradeMetadata, SetupError> {
        let _access = self.access.lock().map_err(|_| unavailable())?;
        let root = self.root.as_ref().ok_or_else(unavailable)?;
        fs::create_dir_all(root).map_err(|_| unavailable())?;
        let owner = self.lock_upgrade_metadata()?;
        let binding = read_binding(root)?;
        if binding
            .as_ref()
            .is_some_and(|b| b.installation != installation || !valid_saved_connection(b))
        {
            return Err(unavailable());
        }
        let model = binding
            .as_ref()
            .map(|_| fs::read(root.join("model-v1")).map_err(|_| unavailable()))
            .transpose()?;
        let account = match fs::symlink_metadata(root.join(ACCOUNT_FILE)) {
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Ok(m) if m.is_file() && m.len() <= MAX_ACCOUNT_FILE => {
                let bytes = fs::read(root.join(ACCOUNT_FILE)).map_err(|_| unavailable())?;
                let record: AccountRecord =
                    serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
                if bytes.len() as u64 > MAX_ACCOUNT_FILE
                    || !crate::runtime::credentials::valid_login(&record.login)
                    || binding
                        .as_ref()
                        .is_none_or(|b| b.slot != record.slot || b.kind != CredentialKind::Copilot)
                {
                    return Err(unavailable());
                }
                Some(bytes)
            }
            _ => return Err(unavailable()),
        };
        Ok(UpgradeMetadata {
            model,
            account,
            _owner: owner,
        })
    }
}
// Independent descriptors coordinate native mutations across instances and processes.
fn model_owner(root: &Path) -> Result<ModelOwner, SetupError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("model-owner.lock"))
        .map_err(|_| unavailable())?;
    file.try_lock().map_err(|_| unavailable())?;
    Ok(ModelOwner(file, std::process::id()))
}
// Called under the model-owner lock for this installation's Storing reservation.
// A failed read is not proof of absence unless CredReadW specifically reports NOT_FOUND.
fn discard_absent_reservation(
    root: &Path,
    b: &Binding,
    store: &impl CredentialStore,
) -> Result<(), SetupError> {
    match store.load(b.slot) {
        Err(StoreError::Native {
            call: NativeCall::CredReadW,
            code: 1168,
        }) => fs::remove_file(root.join("model-v1")).map_err(|_| unavailable()),
        Err(error @ StoreError::Native { .. }) => Err(SetupError::store(error)),
        _ => Ok(()),
    }
}
// Separate from the strict Binding schema so older builds still read their binding.
const ACCOUNT_FILE: &str = "model-account-v1";
const MAX_ACCOUNT_FILE: u64 = 256;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountRecord {
    slot: Uuid,
    login: String,
}
// Best effort: missing or failed metadata means "account unavailable", never a failed sign-in.
fn save_account(root: &Path, slot: Uuid, login: Option<&str>) {
    let saved = login.is_some_and(|login| {
        let record = AccountRecord {
            slot,
            login: login.into(),
        };
        serde_json::to_vec(&record)
            .ok()
            .is_some_and(|bytes| write_file(root, ACCOUNT_FILE, &bytes).is_ok())
    });
    if !saved {
        let _ = fs::remove_file(root.join(ACCOUNT_FILE));
    }
}
fn read_account(root: &Path, b: &Binding) -> Option<String> {
    if b.kind != CredentialKind::Copilot {
        return None;
    }
    let path = root.join(ACCOUNT_FILE);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ACCOUNT_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_ACCOUNT_FILE + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let record: AccountRecord = serde_json::from_slice(&bytes).ok()?;
    (bytes.len() as u64 <= MAX_ACCOUNT_FILE
        && record.slot == b.slot
        && crate::runtime::credentials::valid_login(&record.login))
    .then_some(record.login)
}
fn state(root: &Path, b: Option<&Binding>, ready: bool) -> ModelSetupState {
    ModelSetupState {
        associated: b.is_some_and(|b| b.phase != Phase::Storing),
        ready,
        unknown: b.is_some_and(|b| matches!(b.phase, Phase::Storing | Phase::Pending)),
        connection: b.and_then(|b| b.connection.clone()),
        account: b.filter(|_| ready).and_then(|b| read_account(root, b)),
    }
}
fn cleanup_acknowledged(remote: &ModelState, known: &ModelConnection) -> bool {
    remote.phase == ModelPhase::Idle
        && remote.connection.is_none()
        && !remote.credential.installed
        && remote.credential.profile == known.selection.credential_profile()
        && remote
            .credential
            .generation
            .is_some_and(|g| g != known.generation)
}
fn finish_connect(
    root: &Path,
    b: &mut Binding,
    remote: ModelState,
) -> Result<ModelSetupState, SetupError> {
    b.delivering = false;
    b.connection = remote.connection;
    if remote.phase != ModelPhase::Ready {
        write_binding(root, b).map_err(|_| SetupError::connect(remote.diagnostic.clone()))?;
        return Err(SetupError::connect(remote.diagnostic));
    }
    b.phase = Phase::Connected;
    write_binding(root, b)?;
    Ok(state(root, Some(b), true))
}
// Closed classes only: never format the error payload, which may contain secrets.
fn cleanup_error_class(error: &std::io::Error) -> &'static str {
    use std::io::ErrorKind;
    if error
        .get_ref()
        .is_some_and(|inner| inner.is::<crate::runtime::client::GuestRequestRefused>())
    {
        return "refused";
    }
    match error.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "timeout",
        ErrorKind::Unsupported => "unsupported",
        ErrorKind::InvalidData | ErrorKind::InvalidInput => "protocol",
        ErrorKind::UnexpectedEof
        | ErrorKind::BrokenPipe
        | ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::NotConnected => "connection",
        ErrorKind::PermissionDenied => "permission",
        _ => "io",
    }
}
fn removal_failure(operation: &'static str, error: std::io::Error) -> SetupError {
    SetupError::cleanup_failure(
        "modelUnavailable",
        operation,
        cleanup_error_class(&error),
        None,
    )
}
/// A key attempt on a guest that refuses keys: its delivery was the first frame the guest could
/// not read, so no key and no connection ever reached it. The record goes back to a saved key.
fn settle_unreached_key(root: &Path, b: &mut Binding) -> Result<(), SetupError> {
    if b.phase == Phase::Pending && b.connection.is_none() {
        b.settle_stored();
        write_binding(root, b)?;
    }
    Ok(())
}
// Explicit intent only, under both ownership locks. A fresh guest has no token,
// but kmx's owned model resources survive on the state disk and must be stopped.
fn cleanup_previous_boot(
    root: &Path,
    b: &mut Binding,
    client: &mut VmClient,
) -> Result<(), SetupError> {
    let failure =
        |operation, class| SetupError::cleanup_failure("modelReconnect", operation, class, None);
    if b.phase == Phase::Pending && b.connection.is_none() {
        if b.only_delivering() {
            // That workspace was handed at most the credential, which its guest kept in memory
            // only: nothing of the attempt survived it, and there is nothing to remove.
            b.settle_stored();
            return write_binding(root, b);
        }
        // A connect was sent and its answer never arrived: kmx may keep a connection that
        // Bridge cannot name, and no request can remove a connection by anything else.
        return Err(failure("connectionUnknown", "refused"));
    }
    let connection = b.connection.as_ref().ok_or_else(unavailable)?;
    let before = client
        .model_status()
        .map_err(|error| failure("modelStatus", cleanup_error_class(&error)))?;
    if !before.retained_cleanup {
        // Only an image without the retained-connection handler: a newer image fixes this.
        return Err(SetupError {
            cleanup: Some(("modelStatusPreconditions", "unsupported")),
            ..SetupError::model("modelReconnectImage")
        });
    }
    // A guest whose model phase is not settled yet is not refusing: checking again may work.
    if before.phase == ModelPhase::Unknown {
        return Err(failure("modelStatusPreconditions", "busy"));
    }
    if before.phase != ModelPhase::Idle
        || before.connection.is_some()
        || before.credential.installed
        || before.credential.generation.is_some()
    {
        return Err(failure("modelStatusPreconditions", "refused"));
    }
    if let Err(error) = client.disconnect_retained_model(connection) {
        let class = cleanup_error_class(&error);
        // The legacy response carries only Ready or refusal. On explicit refusal, read the
        // closed diagnostic from the same guest. This observation never grants cleanup authority.
        let diagnostic = if class == "refused" {
            client
                .model_status()
                .ok()
                .and_then(|state| state.diagnostic)
        } else {
            None
        };
        let class = match diagnostic.as_ref().map(|d| d.classification) {
            Some(ModelDiagnosticClass::Timeout) => "timeout",
            _ => class,
        };
        return Err(SetupError::cleanup_failure(
            "modelReconnect",
            "disconnectRetainedModel",
            class,
            diagnostic,
        ));
    }
    b.settle_stored();
    write_binding(root, b)
}
/// Why Start a fresh workspace could not confirm the saved AI connection was forgotten.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RetiredReset {
    /// The saved record is kept intact and readable: connecting offers Reset for it.
    Kept,
    /// The record could not be read or forgotten as one Reset can remove.
    Unconfirmed,
}
/// The login shown for a sign-in is nonsecret, but it names the slot: forget it with the slot.
fn forget_account(root: &Path, slot: Uuid) {
    let account = root.join(ACCOUNT_FILE);
    if fs::symlink_metadata(&account).is_ok_and(|m| m.is_file() && m.len() <= MAX_ACCOUNT_FILE)
        && fs::read(&account)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<AccountRecord>(&bytes).ok())
            .is_some_and(|record| record.slot == slot)
    {
        let _ = fs::remove_file(account);
    }
}
/// Which removal Reset could not confirm.
enum Unconfirmed {
    Credential(StoreError),
    Record,
}
impl SetupStore {
    fn mutation_owner(
        &self,
        root: &Path,
        removal: bool,
    ) -> Result<(crate::workspace_upgrade::WorkspaceUpgrade, ModelOwner), SetupError> {
        let local = self.upgrade_root.as_deref().ok_or_else(unavailable)?;
        fs::create_dir_all(local).map_err(|_| unavailable())?;
        let data = root.parent().ok_or_else(unavailable)?;
        let upgrade = crate::workspace_upgrade::WorkspaceUpgrade::open(data, local)
            .map_err(|_| unavailable())?;
        let owner = model_owner(root)?;
        upgrade
            .guard_model(read_binding(root)?.as_ref().map(|b| b.slot), removal)
            .map_err(|_| unavailable())?;
        Ok((upgrade, owner))
    }
    // Diagnose the saved installation before association/vendor refusals or any capture.
    // Mutating paths still check again under their own ownership guards.
    fn check_model_installation(&self, installation: Uuid) -> Result<(), SetupError> {
        let _access = self.access.lock().map_err(|_| unavailable())?;
        let root = self.root.as_deref().ok_or_else(unavailable)?;
        let _owners = self.mutation_owner(root, false)?;
        if installation.is_nil() {
            return Err(unavailable());
        }
        if let Some(b) = read_binding(root)? {
            if b.installation != installation {
                return Err(mismatch(installation, &b));
            }
        }
        Ok(())
    }
    /// A new installation owns a new journal/state disk, not the old model route.
    /// Explicit mismatch recovery forgets host custody only; it cannot authorize guest cleanup.
    pub fn reset_mismatched_model(
        &self,
        installation: Uuid,
        store: &impl CredentialStore,
    ) -> Result<ModelSetupState, SetupError> {
        let _access = self.access.lock().map_err(|_| unavailable())?;
        let root = self.root.as_deref().ok_or_else(unavailable)?;
        selected(root)?;
        let _owners = self.mutation_owner(root, true)?;
        if installation.is_nil() {
            return Err(unavailable());
        }
        let Some(b) = read_binding(root)? else {
            return Ok(state(root, None, false));
        };
        if b.installation == installation || !valid_saved_connection(&b) {
            return Err(unavailable());
        }
        let failure = |mut error: SetupError, stage| {
            let mut recovery = mismatch(installation, &b).recovery.unwrap();
            recovery.reset_stage = Some(stage);
            error.recovery = Some(recovery);
            error
        };
        let reset =
            self.forget_binding(root, &b, store)
                .map_err(|unconfirmed| match unconfirmed {
                    Unconfirmed::Credential(e) => {
                        failure(SetupError::store(e), "credentialRemovalUnconfirmed")
                    }
                    Unconfirmed::Record => failure(unavailable(), "recordRemovalUnconfirmed"),
                })?;
        forget_account(root, b.slot);
        Ok(reset)
    }
    /// Reset's removal, shared with Start a fresh workspace: the native slot first, then the
    /// saved record. A failure names the stage that was not confirmed.
    fn forget_binding(
        &self,
        root: &Path,
        b: &Binding,
        store: &impl CredentialStore,
    ) -> Result<ModelSetupState, Unconfirmed> {
        // Both native stores treat an absent slot as success. Keep the exact record
        // until deletion is confirmed, so interrupted/failed resets can retry this slot.
        store.delete(b.slot).map_err(Unconfirmed::Credential)?;
        fs::remove_file(root.join("model-v1")).map_err(|_| Unconfirmed::Record)?;
        self.copilot.forget();
        Ok(state(root, None, false))
    }
    /// Start a fresh workspace, after the workspace on this computer was moved aside: no
    /// workspace remains that this saved connection could belong to, so forget it exactly as the
    /// installation-mismatch Reset does, including a record whose connection fields are not
    /// valid: no workspace remains to use it. Returns whether anything was saved. On failure the
    /// record is kept; `Kept` says connecting on the new workspace offers that same Reset.
    pub(crate) fn reset_retired_model(
        &self,
        store: &impl CredentialStore,
    ) -> Result<bool, RetiredReset> {
        fn unconfirmed<E>(_: E) -> RetiredReset {
            RetiredReset::Unconfirmed
        }
        let _access = self.access.lock().map_err(unconfirmed)?;
        let root = self.root.as_deref().ok_or(RetiredReset::Unconfirmed)?;
        selected(root).map_err(unconfirmed)?;
        let local = self
            .upgrade_root
            .as_deref()
            .ok_or(RetiredReset::Unconfirmed)?;
        // Only with no workspace in place: never forget a connection a workspace may use.
        match fs::symlink_metadata(local.join("local-vm-v1")) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            _ => return Err(RetiredReset::Unconfirmed),
        }
        let _owners = self.mutation_owner(root, true).map_err(unconfirmed)?;
        let Some(b) = read_binding(root).map_err(unconfirmed)? else {
            return Ok(false);
        };
        self.forget_binding(root, &b, store).map_err(|_| {
            // Reset offers only a record it can name as a mismatched installation.
            if valid_saved_connection(&b) {
                RetiredReset::Kept
            } else {
                RetiredReset::Unconfirmed
            }
        })?;
        forget_account(root, b.slot);
        Ok(true)
    }
    fn recover_empty_reservation(
        &self,
        installation: Uuid,
        store: &impl CredentialStore,
    ) -> Result<(), SetupError> {
        let _access = self.access.lock().map_err(|_| unavailable())?;
        let root = self.root.as_deref().ok_or_else(unavailable)?;
        if !selected(root)? {
            return Ok(());
        }
        let owners = self.mutation_owner(root, false)?;
        match read_binding(root)? {
            Some(b) if b.installation == installation && b.phase == Phase::Storing => {
                owners
                    .0
                    .guard_model(Some(b.slot), true)
                    .map_err(|_| unavailable())?;
                discard_absent_reservation(root, &b, store)?;
            }
            None => owners
                .0
                .guard_model(None, true)
                .map_err(|_| unavailable())?,
            _ => {}
        }
        Ok(())
    }
    /// Fixed explicit app intent. Capture is never automatic and never repeats an association.
    /// `model` is the Copilot model the person confirmed in the AI card. A saved
    /// connection keeps its own model; a new one refuses to start without a choice.
    pub fn connect_stored_model(
        &self,
        installation: Uuid,
        model: Option<&str>,
        client: &mut VmClient,
        store: &impl CredentialStore,
        capture: impl FnOnce() -> Result<CapturedGithubToken, crate::runtime::credentials::CaptureError>,
    ) -> Result<ModelSetupState, SetupError> {
        self.check_model_installation(installation)?;
        // Explicit sign-in also recovers an empty reservation left by an older failed save.
        self.recover_empty_reservation(installation, store)?;
        let binding = self.model_binding_status()?;
        if !binding.associated && !binding.unknown {
            // A serving VM can still have an older handler. Probe before host capture/save.
            let before = client
                .model_status()
                .map_err(|_| SetupError::model("modelGuest"))?;
            if before.phase != ModelPhase::Idle || before.credential.installed {
                return Err(SetupError::model("modelGuest"));
            }
            let token = capture().map_err(capture_error)?;
            let Some(model) = model else {
                // Nothing is saved until the person confirms a model from this list.
                let catalog = self
                    .copilot
                    .catalog(token.as_bytes())
                    .map_err(|error| copilot_error(CheckError::Failure(error), token.account()))?;
                let check = CopilotCheck {
                    account: None,
                    preselected: crate::copilot_preflight::preselect(None, &catalog),
                    models: catalog.models(),
                };
                return Err(choose_model(token.account().map(String::from), check));
            };
            copilot_selection(Some(model))?;
            // Ask GitHub before saving: a refused sign-in is never kept or delivered.
            self.copilot
                .require(token.as_bytes(), model)
                .map_err(|error| copilot_error(error, token.account()))?;
            self.associate_captured(installation, &token, store)?;
        }
        let selection = {
            let _access = self.access.lock().map_err(|_| unavailable())?;
            let root = self.root.as_deref().ok_or_else(unavailable)?;
            let b = read_binding(root)?.ok_or_else(unavailable)?;
            // A same-lease retry repeats the model this boot's preflight chose.
            let attempt = self
                .copilot_attempt
                .lock()
                .map_err(|_| unavailable())?
                .clone()
                .filter(|(nonce, _)| b.phase == Phase::Pending && *nonce == client.boot_nonce())
                .map(|(_, selection)| selection);
            match (b.connection.map(|c| c.selection).or(attempt), b.vendor) {
                (Some(selection), _) => selection,
                (None, Some(vendor)) => key_selection(vendor),
                (None, None) => match model {
                    Some(model) => copilot_selection(Some(model))?,
                    None => {
                        // A saved sign-in without a model yet: list the models, change nothing.
                        drop(_access);
                        // As for Connect, an older image is refused before any secret is read.
                        let before = client
                            .model_status()
                            .map_err(|_| SetupError::model("modelGuest"))?;
                        if before.phase != ModelPhase::Idle || before.credential.installed {
                            return Err(SetupError::model("modelGuest"));
                        }
                        let check = self.check_copilot(store, || {
                            Err(crate::runtime::credentials::CaptureError::Failed)
                        })?;
                        return Err(choose_model(check.account.clone(), check));
                    }
                },
            }
        };
        let vendor = selection.vendor;
        self.connect_model(installation, selection, client, store)
            .map_err(|mut error| {
                // Recovery needs the saved company even when no successful reply can name it.
                error.vendor = vendor;
                error
            })
    }
    /// Explicit intent while the workspace is still on its way: checks the GitHub CLI
    /// sign-in and the model with GitHub only. It writes nothing, saves nothing and
    /// touches no workspace, so a refusal leaves no binding and nothing delivered.
    pub fn check_copilot(
        &self,
        store: &impl CredentialStore,
        capture: impl FnOnce() -> Result<CapturedGithubToken, crate::runtime::credentials::CaptureError>,
    ) -> Result<CopilotCheck, SetupError> {
        let saved = {
            let _access = self.access.lock().map_err(|_| unavailable())?;
            let root = self.root.as_deref().ok_or_else(unavailable)?;
            if !selected(root)? {
                return Err(unavailable());
            }
            match read_binding(root)? {
                None => None,
                Some(b) if b.kind != CredentialKind::Copilot => {
                    return Err(SetupError::model("modelAlreadyAssociated"))
                }
                Some(b) if matches!(b.phase, Phase::Storing | Phase::Cleared) => {
                    return Err(unavailable())
                }
                Some(b) => Some((
                    b.slot,
                    read_account(root, &b),
                    b.connection.map(|c| c.selection.model),
                )),
            }
        };
        let (account, catalog, previous) = match saved {
            None => {
                let token = capture().map_err(capture_error)?;
                let account = token.account().map(String::from);
                let catalog = self.copilot.catalog(token.as_bytes()).map_err(|error| {
                    copilot_error(CheckError::Failure(error), account.as_deref())
                })?;
                (account, catalog, None)
            }
            Some((slot, account, previous)) => {
                let secret = store.load(slot).map_err(SetupError::store)?;
                let catalog = self.copilot.catalog(secret.as_bytes()).map_err(|error| {
                    copilot_error(CheckError::Failure(error), account.as_deref())
                })?;
                (account, catalog, previous)
            }
        };
        Ok(CopilotCheck {
            account,
            preselected: crate::copilot_preflight::preselect(previous.as_deref(), &catalog),
            models: catalog.models(),
        })
    }
    /// Async wrapper for the renderer command: GitHub CLI and the network run on a worker.
    pub async fn check_copilot_async(
        self: std::sync::Arc<Self>,
    ) -> Result<CopilotCheck, SetupError> {
        if !crate::local_vm::MODEL_IMAGE_AVAILABLE {
            return Err(SetupError::model("modelGuest"));
        }
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            self.check_copilot(&crate::runtime::credential_store::OsCredentialStore, || {
                runtime.block_on(crate::runtime::credentials::capture_stored_github_token())
            })
        })
        .await
        .map_err(|_| SetupError::model("modelSession"))?
    }
    /// Key-only retry cannot capture a GitHub token when an earlier attempt never saved.
    pub fn connect_saved_key_model(
        &self,
        installation: Uuid,
        vendor: KeyVendor,
        client: &mut VmClient,
        store: &impl CredentialStore,
    ) -> Result<ModelSetupState, SetupError> {
        self.check_model_installation(installation)?;
        let selection = {
            let _access = self.access.lock().map_err(|_| unavailable())?;
            let root = self.root.as_deref().ok_or_else(unavailable)?;
            let b = read_binding(root)?.ok_or_else(|| SetupError::model("modelKeyInvalid"))?;
            if b.vendor != Some(vendor) {
                return Err(SetupError::model("modelAlreadyAssociated"));
            }
            b.connection
                .map(|c| c.selection)
                .unwrap_or_else(|| key_selection(vendor))
        };
        self.connect_model(installation, selection, client, store)
            .map_err(|mut error| {
                error.vendor = Some(vendor);
                error
            })
    }
    /// One saved connection. Replacement requires explicit, confirmed removal first.
    pub fn connect_key_model(
        &self,
        installation: Uuid,
        vendor: KeyVendor,
        key: &str,
        client: &mut VmClient,
        store: &impl CredentialStore,
    ) -> Result<ModelSetupState, SetupError> {
        self.check_model_installation(installation)?;
        let prefix = match vendor {
            KeyVendor::Openai => "sk-",
            KeyVendor::Anthropic => "sk-ant-",
        };
        if !key.starts_with(prefix)
            || key.len() <= prefix.len()
            || key.len() > MAX_CREDENTIAL
            || !key.bytes().all(|b| (b'!'..=b'~').contains(&b))
            || (vendor == KeyVendor::Openai && key.starts_with("sk-ant-"))
        {
            return Err(SetupError::model("modelKeyInvalid"));
        }
        // Before anything is saved or sent: a guest without API keys would read the key's
        // delivery as an invalid frame and stop answering until the workspace restarts.
        if !client.model_keys() {
            return Err(SetupError {
                vendor: Some(vendor),
                ..SetupError::model("modelKeyUnsupported")
            });
        }
        let binding = self.model_binding_status()?;
        if binding.associated || binding.unknown {
            return Err(SetupError::model("modelAlreadyAssociated"));
        }
        let before = client
            .model_status()
            .map_err(|_| SetupError::model("modelGuest"))?;
        if before.phase != ModelPhase::Idle || before.credential.installed {
            return Err(SetupError::model("modelGuest"));
        }
        self.associate_secret_for_vendor(installation, key.as_bytes(), Some(vendor), None, store)?;
        self.connect_model(installation, key_selection(vendor), client, store)
            .map_err(|mut error| {
                error.vendor = Some(vendor);
                error
            })
    }
    /// Explicit native intent only. Neither setup status nor reopen captures a sign-in.
    pub fn associate_captured(
        &self,
        installation: Uuid,
        capture: &CapturedGithubToken,
        store: &impl CredentialStore,
    ) -> Result<ModelSetupState, SetupError> {
        self.associate_secret_for_vendor(
            installation,
            capture.as_bytes(),
            None,
            capture.account(),
            store,
        )
    }
    #[cfg(test)]
    fn associate_secret(
        &self,
        installation: Uuid,
        secret: &[u8],
        store: &impl CredentialStore,
    ) -> Result<ModelSetupState, SetupError> {
        self.associate_secret_for_vendor(installation, secret, None, None, store)
    }
    fn associate_secret_for_vendor(
        &self,
        installation: Uuid,
        secret: &[u8],
        vendor: Option<KeyVendor>,
        account: Option<&str>,
        store: &impl CredentialStore,
    ) -> Result<ModelSetupState, SetupError> {
        let _access = self.access.lock().map_err(|_| unavailable())?;
        let root = self.root.as_deref().ok_or_else(unavailable)?;
        if installation.is_nil() || !selected(root)? {
            return Err(unavailable());
        }
        let _owners = self.mutation_owner(root, true)?;
        if read_binding(root)?.is_some() {
            return Err(SetupError::model("modelAlreadyAssociated"));
        }
        CredentialPayload::new(secret).map_err(|_| unavailable())?;
        let mut b = Binding {
            kind: if vendor.is_some() {
                CredentialKind::Key
            } else {
                CredentialKind::Copilot
            },
            vendor,
            slot: Uuid::new_v4(),
            installation,
            phase: Phase::Storing,
            nonce: None,
            connection: None,
            delivering: false,
        };
        // Reserve the exact slot durably: save can apply and then report an error.
        write_binding(root, &b)?;
        if let Err(error) = store.save(b.slot, secret) {
            // Preserve the save error, including its Windows code, even if cleanup fails.
            discard_absent_reservation(root, &b, store).map_err(|_| SetupError::store(error))?;
            return Err(SetupError::store(error));
        }
        b.phase = Phase::Stored;
        // Publication can be visible even when the final directory flush fails.
        write_binding(root, &b)?;
        save_account(root, b.slot, account);
        Ok(state(root, Some(&b), false))
    }
    /// Reports an association, not live model readiness; never reads the OS store.
    /// Read under the same ownership as Connect/Disconnect, never loading a secret.
    pub fn workspace_catalog(
        &self,
        installation: Uuid,
        client: &mut VmClient,
    ) -> Result<crate::catalog::CatalogReply, &'static str> {
        let failure = "The connected workspace catalog is unavailable.";
        let _access = self.access.lock().map_err(|_| failure)?;
        let root = self.root.as_deref().ok_or(failure)?;
        if !selected(root).map_err(|_| failure)? {
            return Err(failure);
        }
        let _owner = model_owner(root).map_err(|_| failure)?;
        let binding = read_binding(root).map_err(|_| failure)?.ok_or(failure)?;
        let connection = binding.connection.ok_or(failure)?;
        if binding.installation != installation
            || binding.nonce != Some(client.boot_nonce())
            || binding.phase != Phase::Connected
            || !connection.selection.valid()
            || connection.id.is_nil()
            || connection.generation.is_nil()
        {
            return Err(failure);
        }
        let mut catalog = client.workspace_catalog().map_err(|_| failure)?;
        crate::catalog::normalize_models(&mut catalog, connection.selection.vendor);
        Ok(crate::catalog::CatalogReply {
            default_model: connection.selection.model,
            catalog,
        })
    }
    pub fn model_binding_status(&self) -> Result<ModelSetupState, SetupError> {
        let _access = self.access.lock().map_err(|_| unavailable())?;
        let root = self.root.as_deref().ok_or_else(unavailable)?;
        selected(root)?;
        Ok(state(root, read_binding(root)?.as_ref(), false))
    }
    fn finish_model_connect(
        &self,
        root: &Path,
        b: &mut Binding,
        remote: ModelState,
        client: &mut VmClient,
        store: &impl CredentialStore,
        upgrade: &crate::workspace_upgrade::WorkspaceUpgrade,
    ) -> Result<ModelSetupState, SetupError> {
        let result = finish_connect(root, b, remote);
        if b.kind == CredentialKind::Key
            && result.as_ref().is_err_and(|e| {
                matches!(
                    e.kind,
                    "modelCredentialRejected"
                        | "modelProviderUnreachable"
                        | "modelModelUnavailable"
                )
            })
        {
            if b.connection.is_none() {
                // A complete kmx rejection carries its anchored identity. Without one,
                // completion is uncertain: retain custody and allow only same-attempt retry.
                return Err(SetupError::model("modelConnect"));
            }
            // Reuse sign-out's removal lifecycle without releasing either ownership guard.
            self.finish_sign_out(root, b, Some(client), store, upgrade)
                .map_err(|mut error| {
                    error.kind = "modelKeyCleanup";
                    error.message = SetupError::model("modelKeyCleanup").message;
                    error
                })?;
        }
        result
    }
    /// Blocking native worker call. Caller owns the established VM client/lease.
    pub fn connect_model(
        &self,
        installation: Uuid,
        selection: ModelSelection,
        client: &mut VmClient,
        store: &impl CredentialStore,
    ) -> Result<ModelSetupState, SetupError> {
        let _access = self.access.lock().map_err(|_| unavailable())?;
        let root = self.root.as_deref().ok_or_else(unavailable)?;
        if !selected(root)? || !selection.valid() {
            return Err(unavailable());
        }
        let _owners = self.mutation_owner(root, false)?;
        let mut b = read_binding(root)?.ok_or_else(unavailable)?;
        if b.installation != installation {
            return Err(mismatch(installation, &b));
        }
        if b.vendor != selection.vendor || matches!(b.phase, Phase::Storing | Phase::Cleared) {
            return Err(unavailable());
        }
        if b.kind == CredentialKind::Key && !client.model_keys() {
            // No key ever reached this guest or kmx: its channel refuses them.
            settle_unreached_key(root, &mut b)?;
            return Err(SetupError {
                vendor: b.vendor,
                ..SetupError::model("modelKeyUnsupported")
            });
        }
        if matches!(b.phase, Phase::Pending | Phase::Connected)
            && b.nonce != Some(client.boot_nonce())
        {
            cleanup_previous_boot(root, &mut b, client)?;
        }
        if b.phase == Phase::Pending {
            // Only explicit intent on the original lease can reconcile an uncertain attempt.
            if b.nonce != Some(client.boot_nonce()) {
                return Err(unavailable());
            }
            let remote = client
                .model_status()
                .map_err(|_| SetupError::model("modelConnect"))?;
            if (remote.credential.installed
                && remote.credential.profile != selection.credential_profile())
                || remote.connection.as_ref().is_some_and(|c| {
                    c.selection != selection
                        || b.connection.as_ref().is_some_and(|known| known != c)
                })
            {
                return Err(unavailable());
            }
            if remote.phase == ModelPhase::Ready {
                b.delivering = false;
                b.connection = remote.connection;
                b.phase = Phase::Connected;
                write_binding(root, &b)?;
                return Ok(state(root, Some(&b), true));
            }
            if let Some(connection) = &remote.connection {
                // Persist the acknowledged identity before cleanup, never guess one.
                b.delivering = false;
                b.connection = Some(connection.clone());
                write_binding(root, &b)?;
                let stopped = client
                    .disconnect_model(connection)
                    .map_err(|_| SetupError::model("modelConnect"))?;
                if stopped.phase != ModelPhase::Idle {
                    let mut error = SetupError::connect(stopped.diagnostic);
                    if b.kind == CredentialKind::Key {
                        error.kind = "modelKeyCleanup";
                    }
                    return Err(error);
                }
                client
                    .clear_credential_file(connection.generation)
                    .map_err(|_| SetupError::model("modelDelivery"))?;
            } else if let Some(known) = &b.connection {
                // Cleanup may have completed before the host's Stored write failed.
                // Same-lease Idle plus a cleared, advanced generation proves completion.
                if !cleanup_acknowledged(&remote, known) || known.selection != selection {
                    return Err(unavailable());
                }
            } else if remote.credential.installed {
                let generation = remote.credential.generation.ok_or_else(unavailable)?;
                // From here kmx may record a connection: durably, before the connect.
                if b.delivering {
                    b.delivering = false;
                    write_binding(root, &b)?;
                }
                // Guest admits the original attempt only; kmx's retained record refuses
                // partial creates. Do not recapture, load or republish credentials.
                let remote = client
                    .connect_model(generation, selection)
                    .map_err(|_| SetupError::model("modelConnect"))?;
                return self.finish_model_connect(root, &mut b, remote, client, store, &_owners.0);
            } else if remote.phase != ModelPhase::Idle {
                return Err(unavailable());
            }
            b.settle_stored();
            write_binding(root, &b)?;
        }
        if b.phase == Phase::Connected {
            // Health-only on the same lease: no capture, store load or delivery.
            if b.nonce != Some(client.boot_nonce())
                || b.connection
                    .as_ref()
                    .is_none_or(|c| c.selection != selection)
            {
                return Err(unavailable());
            }
            let healthy = client
                .model_status()
                .is_ok_and(|s| s.phase == ModelPhase::Ready && s.connection == b.connection);
            if !healthy {
                b.phase = Phase::Pending;
                write_binding(root, &b)?;
                return Err(unavailable());
            }
            return Ok(state(root, Some(&b), true));
        }
        // An older image must be rejected before retrieving any secret.
        let before = client
            .model_status()
            .map_err(|_| SetupError::model("modelGuest"))?;
        if before.phase != ModelPhase::Idle || before.credential.installed {
            return Err(SetupError::model("modelGuest"));
        }
        let secret = store.load(b.slot).map_err(SetupError::store)?;
        if b.kind == CredentialKind::Copilot {
            // Before the Pending barrier and delivery: a refusal leaves the binding Stored,
            // including a chosen model the account no longer offers.
            self.copilot
                .require(secret.as_bytes(), &selection.model)
                .map_err(|error| copilot_error(error, read_account(root, &b).as_deref()))?;
            *self.copilot_attempt.lock().map_err(|_| unavailable())? =
                Some((client.boot_nonce(), selection.clone()));
        }
        b.phase = Phase::Pending;
        b.nonce = Some(client.boot_nonce());
        b.delivering = true;
        write_binding(root, &b)?; // durable barrier before either guest mutation
        let delivered = match client.deliver_credential_for_profile(
            selection.credential_profile(),
            &secret,
            before.credential.generation,
        ) {
            Ok(delivered) => delivered,
            Err(_) => {
                // A guest that still answers and holds no new credential never received this
                // one: nothing is pending. Otherwise the record keeps saying that at most the
                // credential arrived, which the workspace forgets when it stops.
                let unchanged = !client.closed()
                    && client.credential_status().is_ok_and(|after| {
                        !after.installed && after.generation == before.credential.generation
                    });
                if unchanged {
                    b.settle_stored();
                    let _ = write_binding(root, &b);
                }
                return Err(SetupError::model("modelDelivery"));
            }
        };
        let generation = delivered
            .generation
            .ok_or_else(|| SetupError::model("modelDelivery"))?;
        // From here kmx may record a connection: durably, before the connect.
        b.delivering = false;
        write_binding(root, &b)?;
        let remote = client
            .connect_model(generation, selection)
            .map_err(|_| SetupError::model("modelConnect"))?;
        self.finish_model_connect(root, &mut b, remote, client, store, &_owners.0)
    }
    /// Explicit sign-out; unavailable/unknown VM cleanup never deletes the host slot.
    pub fn sign_out_model(
        &self,
        installation: Uuid,
        client: Option<&mut VmClient>,
        store: &impl CredentialStore,
    ) -> Result<ModelSetupState, SetupError> {
        let _access = self.access.lock().map_err(|_| unavailable())?;
        let root = self.root.as_deref().ok_or_else(unavailable)?;
        let _owners = self.mutation_owner(root, true)?;
        if installation.is_nil() {
            return Err(unavailable());
        }
        let Some(mut b) = read_binding(root)? else {
            return Ok(state(root, None, false));
        };
        if b.installation != installation {
            return Err(mismatch(installation, &b));
        }
        if matches!(b.phase, Phase::Pending | Phase::Connected) {
            let client = client.ok_or_else(unavailable)?;
            if b.kind == CredentialKind::Key && !client.model_keys() {
                // No key ever reached this guest or kmx: there is nothing in it to remove.
                settle_unreached_key(root, &mut b)?;
            } else if b.nonce != Some(client.boot_nonce()) {
                cleanup_previous_boot(root, &mut b, client)?;
            } else {
                if b.phase == Phase::Pending {
                    if let Some(known) = &b.connection {
                        let remote = client
                            .model_status()
                            .map_err(|error| removal_failure("modelStatus", error))?;
                        if cleanup_acknowledged(&remote, known) {
                            // Guest cleanup may precede a failed Cleared checkpoint write.
                            b.phase = Phase::Cleared;
                            write_binding(root, &b)?;
                        } else if remote.credential.generation != Some(known.generation)
                            || remote.credential.profile != known.selection.credential_profile()
                            || remote
                                .connection
                                .as_ref()
                                .is_some_and(|current| current != known)
                        {
                            // Another generation or connection isn't this removal's retry target.
                            return Err(SetupError::cleanup_failure(
                                "modelUnavailable",
                                "modelStatusPreconditions",
                                "refused",
                                None,
                            ));
                        }
                    } else {
                        // The attempt's answer never arrived. The guest knows what it holds.
                        let remote = client
                            .model_status()
                            .map_err(|error| removal_failure("modelStatus", error))?;
                        match remote.connection {
                            // Removal disconnects exactly the connection the guest names.
                            Some(connection) if connection.selection.vendor == b.vendor => {
                                b.delivering = false;
                                b.connection = Some(connection);
                                write_binding(root, &b)?;
                            }
                            // No connect ran this boot: at most the credential arrived.
                            None if remote.phase == ModelPhase::Idle => {
                                if remote.credential.installed {
                                    let generation =
                                        remote.credential.generation.ok_or_else(unavailable)?;
                                    client.clear_credential_file(generation).map_err(|error| {
                                        removal_failure("clearCredential", error)
                                    })?;
                                }
                                b.settle_stored();
                                write_binding(root, &b)?;
                            }
                            // A connect is still unsettled: Check again settles it first.
                            _ => return Err(unavailable()),
                        }
                    }
                }
                return self.finish_sign_out(root, &mut b, Some(client), store, &_owners.0);
            }
        }
        self.finish_sign_out(root, &mut b, None, store, &_owners.0)
    }
    fn finish_sign_out(
        &self,
        root: &Path,
        b: &mut Binding,
        client: Option<&mut VmClient>,
        store: &impl CredentialStore,
        upgrade: &crate::workspace_upgrade::WorkspaceUpgrade,
    ) -> Result<ModelSetupState, SetupError> {
        upgrade
            .guard_model(Some(b.slot), true)
            .map_err(|_| unavailable())?;
        if !matches!(b.phase, Phase::Storing | Phase::Stored | Phase::Cleared) {
            let client = client.ok_or_else(unavailable)?;
            if b.nonce != Some(client.boot_nonce()) {
                return Err(unavailable());
            }
            let connection = b.connection.clone().ok_or_else(unavailable)?;
            b.phase = Phase::Pending;
            write_binding(root, b)?;
            let stopped = client
                .disconnect_model(&connection)
                .map_err(|error| removal_failure("disconnectModel", error))?;
            if stopped.phase != ModelPhase::Idle {
                return Err(SetupError::cleanup_failure(
                    "modelUnavailable",
                    "disconnectModel",
                    "refused",
                    stopped.diagnostic,
                ));
            }
            client
                .clear_credential_file(connection.generation)
                .map_err(|error| removal_failure("clearCredential", error))?;
            // Retain acknowledged cleanup, so a locked OS store does not require RPC replay.
            b.phase = Phase::Cleared;
            write_binding(root, b)?;
        }
        store.delete(b.slot).map_err(SetupError::store)?;
        fs::remove_file(root.join("model-v1")).map_err(|_| unavailable())?;
        // Only after acknowledged removal; a stale record cannot match a new slot anyway.
        let _ = fs::remove_file(root.join(ACCOUNT_FILE));
        self.copilot.forget();
        Ok(state(root, None, false))
    }
}

#[cfg(test)]
#[path = "setup_model_tests.rs"]
mod scenarios;

#[cfg(test)]
mod catalog_binding_tests {
    use super::*;
    struct NoIo;
    impl Read for NoIo {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("invalid binding read guest")
        }
    }
    impl Write for NoIo {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            panic!("invalid binding wrote guest")
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn catalog_rejects_wrong_installation_nonce_and_phase_before_wire_io() {
        for case in 0..4 {
            let dir = tempfile::tempdir().unwrap();
            let setup = SetupStore::new(Some(dir.path().into()));
            setup.select_local().unwrap();
            let nonce = Uuid::from_u128(1);
            let install = Uuid::from_u128(2);
            let connection = ModelConnection {
                id: Uuid::from_u128(3),
                generation: Uuid::from_u128(4),
                selection: ModelSelection {
                    vendor: None,
                    provider: "copilot".into(),
                    model: "m".into(),
                },
            };
            write_binding(
                setup.root.as_deref().unwrap(),
                &Binding {
                    kind: CredentialKind::Copilot,
                    vendor: None,
                    slot: Uuid::from_u128(5),
                    installation: if case == 0 {
                        Uuid::from_u128(6)
                    } else {
                        install
                    },
                    nonce: Some(if case == 1 { Uuid::from_u128(7) } else { nonce }),
                    phase: if case == 2 {
                        Phase::Pending
                    } else if case == 3 {
                        Phase::Cleared
                    } else {
                        Phase::Connected
                    },
                    connection: Some(connection),
                    delivering: false,
                },
            )
            .unwrap();
            let mut client = VmClient::established(Box::new(NoIo), nonce).unwrap();
            assert!(setup.workspace_catalog(install, &mut client).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::credential_store::StoreError;

    #[test]
    fn failed_save_and_existing_storing_reservation_clear_only_after_confirmed_absence() {
        struct FailedSave(Option<StoreError>);
        impl CredentialStore for FailedSave {
            fn save(&self, _: Uuid, _: &[u8]) -> Result<(), StoreError> {
                Err(StoreError::Native {
                    call: NativeCall::CredWriteW,
                    code: 8,
                })
            }
            fn load(&self, _: Uuid) -> Result<CredentialPayload, StoreError> {
                match self.0 {
                    Some(error) => Err(error),
                    None => Ok(CredentialPayload::new(b"synthetic-model-only").unwrap()),
                }
            }
            fn delete(&self, _: Uuid) -> Result<(), StoreError> {
                panic!("a failed save must not delete a credential")
            }
        }
        for (read_error, absent) in [
            (
                Some(StoreError::Native {
                    call: NativeCall::CredReadW,
                    code: 1168,
                }),
                true,
            ),
            (None, false),
            (Some(StoreError::Unavailable), false),
            (Some(StoreError::Invalid), false),
            (
                Some(StoreError::Native {
                    call: NativeCall::CredReadW,
                    code: 5,
                }),
                false,
            ),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let setup = SetupStore::new(Some(tmp.path().to_owned()));
            setup.select_local().unwrap();
            let install = Uuid::new_v4();
            let vault = FailedSave(read_error);
            let error = setup
                .associate_secret(install, b"synthetic-model-only", &vault)
                .unwrap_err();
            assert_eq!(
                serde_json::to_value(error).unwrap()["native"],
                serde_json::json!({"call": "CredWriteW", "code": 8})
            );
            let root = setup.root.as_deref().unwrap();
            assert_eq!(read_binding(root).unwrap().is_none(), absent);
            // Recreate an old failed-save reservation: an explicit sign-in must use the same proof.
            write_binding(
                root,
                &Binding {
                    kind: CredentialKind::Copilot,
                    vendor: None,
                    slot: Uuid::new_v4(),
                    installation: install,
                    phase: Phase::Storing,
                    nonce: None,
                    connection: None,
                    delivering: false,
                },
            )
            .unwrap();
            let mut client =
                VmClient::established(Box::new(std::io::Cursor::new(Vec::new())), Uuid::new_v4())
                    .unwrap();
            let error = setup
                .connect_stored_model(install, Some("gpt-5.6-terra"), &mut client, &vault, || {
                    panic!("the empty test peer must refuse before capture")
                })
                .unwrap_err();
            let expected_kind = match read_error {
                Some(StoreError::Native { code: 5, .. }) => "modelStore",
                _ if absent => "modelGuest",
                _ => "modelUnavailable",
            };
            assert_eq!(error.kind, expected_kind);
            if expected_kind == "modelStore" {
                assert_eq!(
                    serde_json::to_value(error).unwrap()["native"],
                    serde_json::json!({"call": "CredReadW", "code": 5})
                );
            }
            assert_eq!(read_binding(root).unwrap().is_none(), absent);
        }
    }

    #[test]
    fn unsupported_guest_cannot_capture_or_save_first_sign_in() {
        struct Closed;
        impl Read for Closed {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Ok(0)
            }
        }
        impl Write for Closed {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let setup = SetupStore::new(Some(tmp.path().to_owned()));
        setup.select_local().unwrap();
        let mut client = VmClient::established(Box::new(Closed), Uuid::new_v4()).unwrap();
        let mut captures = 0;
        let error = setup
            .connect_stored_model(
                Uuid::new_v4(),
                Some("gpt-5.6-terra"),
                &mut client,
                &Store,
                || {
                    captures += 1;
                    Err(crate::runtime::credentials::CaptureError::Failed)
                },
            )
            .unwrap_err();
        assert_eq!(
            captures, 0,
            "unsupported guest must refuse before first capture"
        );
        assert_eq!(error.kind, "modelGuest");
        assert!(!tmp.path().join("setup-v1/model-v1").exists());
    }
    #[test]
    fn explicit_capture_failure_is_visible_without_reserving_or_saving_a_slot() {
        let tmp = tempfile::tempdir().unwrap();
        let setup = SetupStore::new(Some(tmp.path().to_owned()));
        setup.select_local().unwrap();
        struct Idle(std::io::Cursor<Vec<u8>>);
        impl Read for Idle {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(b)
            }
        }
        impl Write for Idle {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let nonce = Uuid::new_v4();
        let response = encode(&Frame::Result(WireResult {
            version: VERSION,
            boot_nonce: nonce,
            request_id: 3,
            body: ResultBody::ModelState(ModelState {
                retained_cleanup: true,
                diagnostic: None,
                phase: ModelPhase::Idle,
                connection: None,
                credential: CredentialState {
                    profile: CREDENTIAL_PROFILE,
                    generation: None,
                    installed: false,
                },
            }),
        }))
        .unwrap();
        let mut client =
            VmClient::established(Box::new(Idle(std::io::Cursor::new(response))), nonce).unwrap();
        let error = setup
            .connect_stored_model(
                Uuid::new_v4(),
                Some("gpt-5.6-terra"),
                &mut client,
                &Store,
                || Err(crate::runtime::credentials::CaptureError::Failed),
            )
            .unwrap_err();
        assert_eq!(error.kind, "modelCaptureFailed");
        assert!(!setup.model_binding_status().unwrap().associated);
        assert!(!tmp.path().join("setup-v1/model-v1").exists());
        let encoded = serde_json::to_string(&error).unwrap();
        assert!(!encoded.contains("synthetic-model-only"));
    }
    struct Store;
    impl CredentialStore for Store {
        fn save(&self, _: Uuid, secret: &[u8]) -> Result<(), StoreError> {
            assert_eq!(secret, b"synthetic-model-only");
            Ok(())
        }
        fn load(&self, _: Uuid) -> Result<CredentialPayload, StoreError> {
            panic!("association/status must not load a secret")
        }
        fn delete(&self, _: Uuid) -> Result<(), StoreError> {
            Ok(())
        }
    }
    #[cfg(unix)]
    #[test]
    fn first_sign_in_probes_captures_stores_connects_then_reuses_without_capture() {
        use std::{
            io::{BufRead, BufReader},
            os::unix::net::UnixStream,
        };
        let tmp = tempfile::tempdir().unwrap();
        let setup = SetupStore::new(Some(tmp.path().to_owned()));
        setup.select_local().unwrap();
        let install = Uuid::new_v4();
        let events = Arc::new(Mutex::new(Vec::new()));
        struct Vault(Arc<Mutex<Vec<&'static str>>>);
        impl CredentialStore for Vault {
            fn save(&self, _: Uuid, secret: &[u8]) -> Result<(), StoreError> {
                assert_eq!(secret, b"synthetic-model-only");
                self.0.lock().unwrap().push("save");
                Ok(())
            }
            fn load(&self, _: Uuid) -> Result<CredentialPayload, StoreError> {
                self.0.lock().unwrap().push("load");
                Ok(CredentialPayload::new(b"synthetic-model-only").unwrap())
            }
            fn delete(&self, _: Uuid) -> Result<(), StoreError> {
                panic!("Connect must not delete credentials")
            }
        }
        let vault = Vault(events.clone());
        let generation = Uuid::new_v4();
        let connection = ModelConnection {
            id: Uuid::new_v4(),
            selection: ModelSelection {
                vendor: None,
                provider: "copilot".into(),
                model: "gpt-5.6-terra".into(),
            },
            generation,
        };
        let expected = connection.clone();
        let seen = events.clone();
        let root = tmp.path().join("setup-v1");
        let (a, b) = UnixStream::pair().unwrap();
        let peer = std::thread::spawn(move || {
            let mut io = BufReader::new(b);
            for step in 0..6 {
                let mut raw = Vec::new();
                io.read_until(b'\n', &mut raw).unwrap();
                let Frame::Request(r) = serde_json::from_slice::<Frame>(&raw).unwrap() else {
                    panic!("request")
                };
                let credential = CredentialState {
                    profile: CREDENTIAL_PROFILE,
                    generation: if step < 3 { None } else { Some(generation) },
                    installed: step >= 3,
                };
                let body = match (step, &r.body) {
                    (0 | 1, RequestBody::ModelStatus {}) => {
                        seen.lock().unwrap().push("probe");
                        ResultBody::ModelState(ModelState {
                            retained_cleanup: true,
                            diagnostic: None,
                            phase: ModelPhase::Idle,
                            connection: None,
                            credential,
                        })
                    }
                    (2, RequestBody::CredentialStatus {}) => {
                        seen.lock().unwrap().push("credentialStatus");
                        ResultBody::CredentialState(credential)
                    }
                    (3, RequestBody::CredentialPublish { token, .. }) => {
                        assert_eq!(token.as_bytes(), b"synthetic-model-only");
                        seen.lock().unwrap().push("deliver");
                        ResultBody::CredentialState(credential)
                    }
                    (
                        4,
                        RequestBody::ModelConnect {
                            generation: g,
                            selection,
                        },
                    ) => {
                        assert_eq!(*g, generation);
                        assert_eq!(*selection, expected.selection);
                        assert_eq!(read_binding(&root).unwrap().unwrap().phase, Phase::Pending);
                        seen.lock().unwrap().push("connect");
                        ResultBody::ModelState(ModelState {
                            retained_cleanup: true,
                            diagnostic: None,
                            phase: ModelPhase::Ready,
                            connection: Some(expected.clone()),
                            credential,
                        })
                    }
                    (5, RequestBody::ModelStatus {}) => {
                        seen.lock().unwrap().push("health");
                        ResultBody::ModelState(ModelState {
                            retained_cleanup: true,
                            diagnostic: None,
                            phase: ModelPhase::Ready,
                            connection: Some(expected.clone()),
                            credential,
                        })
                    }
                    _ => panic!("unexpected first-use or repeat request"),
                };
                io.get_mut()
                    .write_all(
                        &encode(&Frame::Result(WireResult {
                            version: VERSION,
                            boot_nonce: r.boot_nonce,
                            request_id: r.request_id,
                            body,
                        }))
                        .unwrap(),
                    )
                    .unwrap();
            }
        });
        let mut client = VmClient::established(Box::new(a), Uuid::new_v4()).unwrap();
        assert!(
            setup
                .connect_stored_model(install, Some("gpt-5.6-terra"), &mut client, &vault, || {
                    events.lock().unwrap().push("capture");
                    CapturedGithubToken::try_from(b"synthetic-model-only".as_slice())
                })
                .unwrap()
                .ready
        );
        assert!(
            setup
                .connect_stored_model(install, Some("gpt-5.6-terra"), &mut client, &vault, || {
                    panic!("repeat must never capture")
                })
                .unwrap()
                .ready
        );
        peer.join().unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            [
                "probe",
                "capture",
                "save",
                "probe",
                "load",
                "credentialStatus",
                "deliver",
                "connect",
                "health"
            ]
        );
        let binding = read_binding(&tmp.path().join("setup-v1")).unwrap().unwrap();
        assert_eq!(binding.installation, install);
        assert_eq!(binding.connection, Some(connection));
        assert!(!fs::read_to_string(tmp.path().join("setup-v1/model-v1"))
            .unwrap()
            .contains("synthetic-model-only"));
    }
    #[cfg(unix)]
    #[test]
    fn connect_orders_delivery_and_kmx_and_reopen_is_health_only() {
        use std::{
            io::{BufRead, BufReader, Write},
            os::unix::net::UnixStream,
        };
        let tmp = tempfile::tempdir().unwrap();
        let setup = SetupStore::new(Some(tmp.path().to_owned()));
        setup.select_local().unwrap();
        let install = Uuid::new_v4();
        let events = Arc::new(Mutex::new(Vec::new()));
        struct Vault(Arc<Mutex<Vec<&'static str>>>);
        impl CredentialStore for Vault {
            fn save(&self, _: Uuid, _: &[u8]) -> Result<(), StoreError> {
                self.0.lock().unwrap().push("save");
                Ok(())
            }
            fn load(&self, _: Uuid) -> Result<CredentialPayload, StoreError> {
                self.0.lock().unwrap().push("load");
                Ok(CredentialPayload::new(b"synthetic-model-only").unwrap())
            }
            fn delete(&self, _: Uuid) -> Result<(), StoreError> {
                self.0.lock().unwrap().push("delete");
                Ok(())
            }
        }
        let vault = Vault(events.clone());
        setup
            .associate_secret(install, b"synthetic-model-only", &vault)
            .unwrap();
        let (a, b) = UnixStream::pair().unwrap();
        let generation = Uuid::new_v4();
        let connection = ModelConnection {
            id: Uuid::new_v4(),
            selection: ModelSelection {
                vendor: None,
                provider: "copilot".into(),
                model: "gpt-5.6-terra".into(),
            },
            generation,
        };
        let expected = connection.clone();
        let seen = events.clone();
        let root = tmp.path().join("setup-v1");
        let peer = std::thread::spawn(move || {
            let mut io = BufReader::new(b);
            for step in 0..8 {
                let mut raw = Vec::new();
                io.read_until(b'\n', &mut raw).unwrap();
                let Frame::Request(r) = serde_json::from_slice::<Frame>(&raw).unwrap() else {
                    panic!("request")
                };
                let credential = |installed| CredentialState {
                    profile: CREDENTIAL_PROFILE,
                    generation: if step < 2 { None } else { Some(generation) },
                    installed,
                };
                let body = match (step, &r.body) {
                    (0, RequestBody::ModelStatus {}) => {
                        seen.lock().unwrap().push("status");
                        ResultBody::ModelState(ModelState {
                            retained_cleanup: true,
                            diagnostic: None,
                            phase: ModelPhase::Idle,
                            connection: None,
                            credential: credential(false),
                        })
                    }
                    (1, RequestBody::CredentialStatus {}) => {
                        ResultBody::CredentialState(credential(false))
                    }
                    (2, RequestBody::CredentialPublish { token, .. }) => {
                        assert_eq!(token.as_bytes(), b"synthetic-model-only");
                        seen.lock().unwrap().push("deliver");
                        ResultBody::CredentialState(credential(true))
                    }
                    (
                        3,
                        RequestBody::ModelConnect {
                            generation: g,
                            selection,
                        },
                    ) => {
                        assert_eq!(*g, generation);
                        assert_eq!(*selection, expected.selection);
                        assert_eq!(read_binding(&root).unwrap().unwrap().phase, Phase::Pending);
                        seen.lock().unwrap().push("connect");
                        ResultBody::ModelState(ModelState {
                            retained_cleanup: true,
                            diagnostic: None,
                            phase: ModelPhase::Ready,
                            connection: Some(expected.clone()),
                            credential: credential(true),
                        })
                    }
                    (4, RequestBody::ModelStatus {}) => ResultBody::ModelState(ModelState {
                        retained_cleanup: true,
                        diagnostic: None,
                        phase: ModelPhase::Ready,
                        connection: Some(expected.clone()),
                        credential: credential(true),
                    }),
                    (5, RequestBody::ModelDisconnect { connection: id }) => {
                        assert_eq!(*id, expected.id);
                        seen.lock().unwrap().push("disconnect");
                        ResultBody::ModelState(ModelState {
                            retained_cleanup: true,
                            diagnostic: None,
                            phase: ModelPhase::Idle,
                            connection: None,
                            credential: credential(true),
                        })
                    }
                    (6, RequestBody::CredentialStatus {}) => {
                        ResultBody::CredentialState(credential(true))
                    }
                    (7, RequestBody::CredentialClear { .. }) => {
                        seen.lock().unwrap().push("clear");
                        ResultBody::CredentialState(CredentialState {
                            profile: CREDENTIAL_PROFILE,
                            generation: Some(Uuid::new_v4()),
                            installed: false,
                        })
                    }
                    _ => panic!("unexpected model request sequence"),
                };
                io.get_mut()
                    .write_all(
                        &encode(&Frame::Result(WireResult {
                            version: VERSION,
                            boot_nonce: r.boot_nonce,
                            request_id: r.request_id,
                            body,
                        }))
                        .unwrap(),
                    )
                    .unwrap();
            }
        });
        let mut client = VmClient::established(Box::new(a), Uuid::new_v4()).unwrap();
        assert!(
            setup
                .connect_stored_model(
                    install,
                    Some("gpt-5.6-terra"),
                    &mut client,
                    &vault,
                    || panic!("stored binding must not recapture")
                )
                .unwrap()
                .ready
        );
        assert!(!setup.model_binding_status().unwrap().ready);
        assert!(
            setup
                .connect_model(install, connection.selection.clone(), &mut client, &vault)
                .unwrap()
                .ready
        );
        setup
            .sign_out_model(install, Some(&mut client), &vault)
            .unwrap();
        peer.join().unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            vec![
                "save",
                "status",
                "load",
                "deliver",
                "connect",
                "disconnect",
                "clear",
                "delete"
            ]
        );
        assert!(!setup.model_binding_status().unwrap().associated);
    }
    #[test]
    fn association_persists_only_opaque_metadata_after_store_success() {
        let tmp = tempfile::tempdir().unwrap();
        let setup = SetupStore::new(Some(tmp.path().to_owned()));
        setup.select_local().unwrap();
        let state = setup
            .associate_secret(Uuid::new_v4(), b"synthetic-model-only", &Store)
            .unwrap();
        assert!(state.associated);
        assert!(!state.ready);
        assert!(setup.model_binding_status().unwrap().associated);
        let mut persisted = Vec::new();
        for entry in std::fs::read_dir(tmp.path().join("setup-v1")).unwrap() {
            persisted.extend(std::fs::read(entry.unwrap().path()).unwrap());
        }
        assert!(!persisted
            .windows(b"synthetic-model-only".len())
            .any(|s| s == b"synthetic-model-only"));
    }
}
