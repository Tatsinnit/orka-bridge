//! Version-one private serial protocol. No Tauri, process runner or guest installer.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
pub use uuid::Uuid;

mod operations;
pub use operations::*;
mod credentials;
pub use credentials::*;
mod model;
pub use model::*;
mod orka;
pub use orka::*;
mod chat;
pub use chat::*;
mod catalog;
pub use catalog::*;
mod sessions;
pub use sessions::*;
pub fn encode_chunk(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}
pub fn decode_chunk(data: &str) -> Result<Vec<u8>, ProtocolError> {
    chunk(data)?;
    STANDARD.decode(data).map_err(|_| ProtocolError::Invalid)
}
pub const VERSION: u16 = 1;
/// Includes the terminating LF. A decoder retains at most this many bytes.
pub const MAX_FRAME: usize = 128 * 1024;
pub const MAX_CHUNK: usize = 32 * 1024;
pub const STATE_BYTES: u64 = 34_359_738_368;
/// Guest RAM allocated by every native launcher (6 GiB).
pub const MEMORY_BYTES: u64 = 6 * 1024 * 1024 * 1024;
/// Fewest virtual CPUs a Windows guest gets; also the count when the host is unknown.
pub const WINDOWS_MIN_CPUS: usize = 4;
/// Most virtual CPUs a Windows guest gets, however many the host has.
pub const WINDOWS_MAX_CPUS: usize = 6;

/// Half the host's logical processors, kept between the Windows minimum and maximum.
pub fn windows_guest_cpus(host_logical: Option<std::num::NonZeroUsize>) -> usize {
    host_logical.map_or(WINDOWS_MIN_CPUS, |n| {
        (n.get() / 2).clamp(WINDOWS_MIN_CPUS, WINDOWS_MAX_CPUS)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    Early,
    Serve,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StateCreation {
    New,
    Existing,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootDescriptor {
    pub installation_id: Uuid,
    pub generation: u64,
    pub boot_nonce: Uuid,
    pub state_creation: StateCreation,
    pub state_fs_uuid: Uuid,
    pub state_bytes: u64,
    /// Seconds since the Unix epoch, in UTC; not a guest-supplied clock.
    pub host_utc: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StageHello {
    pub version: u16,
    pub stage: Stage,
    pub guest_nonce: Uuid,
    pub accepted_boot_nonce: Option<Uuid>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub run_cleanup: bool,
    /// Serves `SessionList` and `SessionRead`. An older guest exits on an unknown action, so
    /// the host sends them only when the hello says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sessions: bool,
    /// The guest accepts the Navigator's `bridge-nav-*` Chat family. A guest that predates the
    /// family never sends it, so it reads as false: such a guest treats a Navigator request as
    /// an invalid frame and stops serving its channel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub navigator_chat: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum EngineActionWire {
    Version {},
    ListAgents {
        context: String,
        namespace: String,
    },
    Orka {
        request: OrkaRequest,
    },
    OrkaChat {
        request: ChatRequest,
    },
    RunWorker {
        name: String,
        uid: String,
    },
    CleanupRunAgent {
        uid: String,
    },
    WorkspaceCatalog {},
    /// One page of Overview Sessions, after Orka's cursor.
    SessionList {
        after: Option<String>,
    },
    /// One named Session's latest transcript, for Overview.
    SessionRead {
        name: String,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "body",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum RequestBody {
    Boot(BootDescriptor),
    ModelStatus {},
    ModelConnect {
        generation: Uuid,
        selection: ModelSelection,
    },
    ModelDisconnect {
        connection: Uuid,
    },
    /// Explicit cleanup of a known prior-boot connection, before any new credential.
    ModelDisconnectRetained {
        connection: ModelConnection,
    },
    CredentialStatus {},
    CredentialPublish {
        #[serde(
            default = "default_credential_profile",
            skip_serializing_if = "is_copilot_profile"
        )]
        profile: u16,
        expected_generation: Option<Uuid>,
        token: CredentialPayload,
    },
    CredentialClear {
        expected_generation: Uuid,
    },
    Engine(EngineActionWire),
    Chunk {
        data: String,
    },
    StageBegin {
        upload: Uuid,
        snapshot: SnapshotId,
    },
    StageChunk {
        upload: Uuid,
        slot: FileSlot,
        offset: usize,
        data: String,
    },
    StageCommit {
        upload: Uuid,
    },
    Execute {
        operation: Uuid,
        action: EngineActionWire,
        snapshot: Option<SnapshotId>,
    },
    Status {
        operation: Uuid,
    },
    ReadResult {
        operation: Uuid,
        offset: usize,
    },
    Readiness {},
    Shutdown {},
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WireRequest {
    pub version: u16,
    pub boot_nonce: Uuid,
    pub request_id: u64,
    pub body: RequestBody,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "body",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum ResultBody {
    ModelState(ModelState),
    CredentialState(CredentialState),
    Infrastructure(InfrastructureState),
    Ready {},
    Snapshot {
        snapshot: SnapshotId,
    },
    Operation {
        operation: Uuid,
        info: OperationInfo,
    },
    Chunk {
        data: String,
    },
    Error {
        code: ErrorCode,
    },
}
/// Post-boot observation only; Boot and Shutdown retain their plain Ready reply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InfrastructureState {
    pub phase: Option<BootstrapPhase>,
    pub service: InfrastructureService,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BootstrapPhase {
    IdentityPrepared,
    ClusterReady,
    CacheVerified,
    OrkaReady,
    InfrastructureReady,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InfrastructureService {
    Starting,
    Ready,
    Failed,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    InvalidRequest,
    IncompatibleState,
    Unavailable,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WireResult {
    pub version: u16,
    pub boot_nonce: Uuid,
    pub request_id: u64,
    pub body: ResultBody,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum Frame {
    Hello(StageHello),
    Request(WireRequest),
    Result(WireResult),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    Version,
    Invalid,
    Oversize,
    Stage,
    Nonce,
}
impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Invalid runtime protocol: {self:?}")
    }
}
impl std::error::Error for ProtocolError {}

pub fn validate_hello(hello: &StageHello, stage: Stage, nonce: Uuid) -> Result<(), ProtocolError> {
    if hello.version != VERSION {
        return Err(ProtocolError::Version);
    }
    if hello.stage != stage
        || (stage == Stage::Early && (hello.run_cleanup || hello.sessions || hello.navigator_chat))
    {
        return Err(ProtocolError::Stage);
    }
    if hello.guest_nonce.is_nil()
        || match stage {
            Stage::Early => hello.accepted_boot_nonce.is_some(),
            Stage::Serve => hello.accepted_boot_nonce != Some(nonce),
        }
    {
        return Err(ProtocolError::Nonce);
    }
    Ok(())
}
pub fn validate_action(action: &EngineActionWire) -> Result<(), ProtocolError> {
    if let EngineActionWire::CleanupRunAgent { uid } = action {
        if !orka::valid_run_uid(uid) {
            return Err(ProtocolError::Invalid);
        }
    }
    if let EngineActionWire::RunWorker { name, uid } = action {
        if !valid_run_worker(name, uid) {
            return Err(ProtocolError::Invalid);
        }
    }
    if let EngineActionWire::Orka { request } = action {
        request.validate()?;
    }
    if let EngineActionWire::OrkaChat { request } = action {
        request.validate()?;
    }
    if let EngineActionWire::SessionList { after: Some(after) } = action {
        if !valid_session_cursor(after) {
            return Err(ProtocolError::Invalid);
        }
    }
    if let EngineActionWire::SessionRead { name } = action {
        if !valid_session_name(name) {
            return Err(ProtocolError::Invalid);
        }
    }
    if let EngineActionWire::ListAgents { context, namespace } = action {
        if [context, namespace]
            .iter()
            .any(|s| s.trim().is_empty() || s.len() > 4096 || s.contains('\0'))
        {
            return Err(ProtocolError::Invalid);
        }
    }
    Ok(())
}
fn chunk(data: &str) -> Result<(), ProtocolError> {
    if data.len() > MAX_CHUNK.div_ceil(3) * 4 {
        return Err(ProtocolError::Oversize);
    }
    let decoded = STANDARD.decode(data).map_err(|_| ProtocolError::Invalid)?;
    if decoded.len() > MAX_CHUNK {
        return Err(ProtocolError::Oversize);
    }
    Ok(())
}
impl Frame {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        let (version, nonce, id) = match self {
            Self::Hello(h) => (h.version, h.guest_nonce, 1),
            Self::Request(r) => {
                match &r.body {
                    RequestBody::ModelConnect {
                        generation,
                        selection,
                    } if generation.is_nil() || !selection.valid() => {
                        return Err(ProtocolError::Invalid)
                    }
                    RequestBody::ModelDisconnect { connection } if connection.is_nil() => {
                        return Err(ProtocolError::Invalid)
                    }
                    RequestBody::ModelDisconnectRetained { connection }
                        if connection.id.is_nil()
                            || connection.generation.is_nil()
                            || !connection.selection.valid() =>
                    {
                        return Err(ProtocolError::Invalid)
                    }
                    RequestBody::CredentialPublish {
                        profile,
                        expected_generation,
                        ..
                    } if !valid_credential_profile(*profile)
                        || expected_generation.is_some_and(|id| id.is_nil()) =>
                    {
                        return Err(ProtocolError::Invalid)
                    }
                    RequestBody::CredentialClear {
                        expected_generation,
                    } if expected_generation.is_nil() => return Err(ProtocolError::Invalid),
                    RequestBody::Boot(b)
                        if b.installation_id.is_nil()
                            || b.state_fs_uuid != b.installation_id
                            || b.generation == 0
                            || b.boot_nonce != r.boot_nonce
                            || b.state_bytes != STATE_BYTES =>
                    {
                        return Err(ProtocolError::Invalid)
                    }
                    RequestBody::StageBegin { upload, snapshot }
                        if upload.is_nil() || !snapshot.valid() =>
                    {
                        return Err(ProtocolError::Invalid)
                    }
                    RequestBody::StageChunk {
                        upload,
                        offset,
                        data,
                        ..
                    } => {
                        if upload.is_nil() || *offset > MAX_FILE {
                            return Err(ProtocolError::Invalid);
                        }
                        chunk(data)?
                    }
                    RequestBody::StageCommit { upload } if upload.is_nil() => {
                        return Err(ProtocolError::Invalid)
                    }
                    RequestBody::Execute {
                        operation,
                        snapshot,
                        ..
                    } if operation.is_nil() || snapshot.as_ref().is_some_and(|s| !s.valid()) => {
                        return Err(ProtocolError::Invalid)
                    }
                    RequestBody::Status { operation }
                    | RequestBody::ReadResult { operation, .. }
                        if operation.is_nil() =>
                    {
                        return Err(ProtocolError::Invalid)
                    }
                    RequestBody::Execute { action, .. }
                    | RequestBody::Engine(action @ EngineActionWire::CleanupRunAgent { .. }) => {
                        validate_action(action)?;
                    }
                    RequestBody::Chunk { data } => chunk(data)?,
                    RequestBody::Engine(EngineActionWire::ListAgents { context, namespace }) => {
                        if context.trim().is_empty() || namespace.trim().is_empty() {
                            return Err(ProtocolError::Invalid);
                        }
                        if context.len() > MAX_FRAME || namespace.len() > MAX_FRAME {
                            return Err(ProtocolError::Oversize);
                        }
                    }
                    _ => {}
                }
                (r.version, r.boot_nonce, r.request_id)
            }
            Self::Result(r) => {
                if let ResultBody::ModelState(state) = &r.body {
                    if !state.valid() {
                        return Err(ProtocolError::Invalid);
                    }
                }
                if let ResultBody::CredentialState(state) = &r.body {
                    if !state.valid() {
                        return Err(ProtocolError::Invalid);
                    }
                }
                if let ResultBody::Chunk { data } = &r.body {
                    chunk(data)?;
                }
                (r.version, r.boot_nonce, r.request_id)
            }
        };
        if version != VERSION {
            return Err(ProtocolError::Version);
        }
        if nonce.is_nil() || id == 0 {
            return Err(ProtocolError::Invalid);
        }
        Ok(())
    }
}
pub fn encode(frame: &Frame) -> Result<Vec<u8>, ProtocolError> {
    frame.validate()?;
    let mut bytes = serde_json::to_vec(frame).map_err(|_| ProtocolError::Invalid)?;
    if bytes.len() >= MAX_FRAME {
        return Err(ProtocolError::Oversize);
    }
    bytes.push(b'\n');
    Ok(bytes)
}

/// Host receive decoder. Guest endpoint acceptance is implemented separately.
/// Feed bounded read buffers one byte at a time; results are delivered individually,
/// not accumulated into an unbounded batch. An error poisons the current stage.
pub struct Decoder {
    buffer: Vec<u8>,
    stage: Stage,
    nonce: Uuid,
    needs_hello: bool,
    previous_guest: Option<Uuid>,
    poisoned: bool,
}
impl Decoder {
    pub fn new(stage: Stage, nonce: Uuid) -> Self {
        Self {
            buffer: Vec::new(),
            stage,
            nonce,
            needs_hello: true,
            previous_guest: None,
            poisoned: false,
        }
    }
    /// Called only on an observed port close/reopen, never as error recovery.
    pub fn begin_stage(&mut self, stage: Stage) {
        self.buffer.clear();
        self.stage = stage;
        self.needs_hello = true;
        self.poisoned = false;
    }
    pub fn push(&mut self, byte: u8) -> Result<Option<Frame>, ProtocolError> {
        if self.poisoned {
            return Err(ProtocolError::Invalid);
        }
        let result = self.push_inner(byte);
        if result.is_err() {
            self.buffer.clear();
            self.poisoned = true;
        }
        result
    }
    fn push_inner(&mut self, byte: u8) -> Result<Option<Frame>, ProtocolError> {
        if self.buffer.len() >= MAX_FRAME - 1 && byte != b'\n' {
            return Err(ProtocolError::Oversize);
        }
        if byte != b'\n' {
            self.buffer.push(byte);
            return Ok(None);
        }
        let text = std::str::from_utf8(&self.buffer).map_err(|_| ProtocolError::Invalid)?;
        let frame: Frame = serde_json::from_str(text).map_err(|_| ProtocolError::Invalid)?;
        frame.validate()?;
        match &frame {
            Frame::Hello(h) if self.needs_hello => {
                validate_hello(h, self.stage, self.nonce)?;
                if self.previous_guest == Some(h.guest_nonce) {
                    return Err(ProtocolError::Nonce);
                }
                self.previous_guest = Some(h.guest_nonce);
                self.needs_hello = false;
            }
            Frame::Hello(_) => return Err(ProtocolError::Stage),
            _ if self.needs_hello => return Err(ProtocolError::Stage),
            Frame::Request(_) => return Err(ProtocolError::Stage),
            Frame::Result(r) if r.boot_nonce != self.nonce => return Err(ProtocolError::Nonce),
            _ => {}
        }
        self.buffer.clear();
        Ok(Some(frame))
    }
}
