//! Fixed example Run on the original VM client. Credentials remain in the guest.
use crate::{
    agent_folder::{example_for_model, AgentFolder, DocumentId, DocumentRef},
    engine::run::{
        ErrorKind, NativeRunner, ParsedPair, RunCheckpoint, RunFuture, RunHandle, RunLimits,
        RunReport, RunTransport,
    },
    local_vm::{LocalVm, LocalVmStatus, WorkspaceIdentity},
    overview::{LocalRunObservation, ReportSummary},
    pair_source::CapturedPair,
    runtime::client::VmClient,
};
use bridge_runtime_protocol::{ModelPhase, OrkaRequest, SnapshotId, Uuid, MAX_ORKA_BODY};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::{sync::watch, time::Instant};
#[path = "example_run_cancel.rs"]
mod cancel;
pub use cancel::Cancellation;
use cancel::Recovery;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunState {
    Idle,
    Running,
    Complete,
    Unknown,
}
#[derive(Clone, Serialize)]
pub struct Receipt {
    pub kind: &'static str,
    pub name: String,
    pub uid: String,
}
#[derive(Clone, Serialize)]
pub struct PendingRef {
    pub kind: &'static str,
    pub name: String,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSnapshot {
    pub document_id: DocumentId,
    pub busy: Option<DocumentRef>,
    pub state: RunState,
    pub can_run: bool,
    pub can_cancel: bool,
    pub can_retry_cancellation: bool,
    pub can_check_cancellation: bool,
    pub cancellation: Cancellation,
    pub model_connected: bool,
    pub source: Option<SnapshotId>,
    pub stage: Option<&'static str>,
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<bridge_runtime_protocol::ModelVendor>,
    pub report: Option<RunReport>,
    pub acknowledged: Vec<Receipt>,
    pub pending: Option<PendingRef>,
    pub error: Option<&'static str>,
    /// Renderer correlation, recorded only by the admission that accepted it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<Uuid>,
    /// Present only for a job run: its stages, answer and review.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<JobOutcome>,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobOutcome {
    /// draft, run or review: the stage running now, or the last one reached.
    pub stage: &'static str,
    pub instructions: Option<String>,
    pub tools: Vec<String>,
    pub answer: Option<String>,
    /// Names from attributable completed calls of the job's own Task.
    pub used: Vec<String>,
    pub review: Option<crate::job_run::Review>,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    /// Opaque admission for preserving this exact completed result.
    pub keep_token: Option<Uuid>,
    /// The registered document after a successful Keep in this process.
    pub kept_document_id: Option<DocumentId>,
}
/// A job to run: its id from the saved job and the sentence, checked by `valid_prompt`.
#[derive(Clone)]
pub struct JobInput {
    pub id: DocumentId,
    pub prompt: String,
}
enum Source {
    Folder(Arc<AgentFolder>, Option<String>),
    Job(JobInput),
}
/// A finished stage's handle and report; None when Stop or a failure ended the run.
type StageEnd = Option<(RunHandle, RunReport)>;
impl RunSnapshot {
    fn claim_end(&mut self, stop: &watch::Receiver<bool>, phase: RunState) -> bool {
        let cancelled = *stop.borrow();
        if !cancelled {
            self.state = phase;
        }
        cancelled
    }
    fn idle(document_id: DocumentId) -> Self {
        Self {
            document_id,
            busy: None,
            state: RunState::Idle,
            can_run: false,
            can_cancel: false,
            can_retry_cancellation: false,
            can_check_cancellation: false,
            cancellation: Cancellation::None,
            model_connected: false,
            source: None,
            stage: None,
            model: None,
            vendor: None,
            report: None,
            acknowledged: Vec::new(),
            pending: None,
            error: None,
            attempt_id: None,
            job: None,
        }
    }
}
#[cfg(test)]
mod terminal_claim_tests {
    use super::*;
    #[tokio::test]
    async fn validation_failure_before_submission_keeps_cancelled_before_start() {
        let run = ExampleRun::new(
            tokio::runtime::Handle::current(),
            true,
            Arc::new(AgentFolder::new(None)),
        );
        let mut snapshot = RunSnapshot::idle(DocumentId::SAMPLE);
        snapshot.state = RunState::Running;
        snapshot.stage = Some("model");
        snapshot.cancellation = Cancellation::Cancelling;
        run.0
            .lock()
            .unwrap()
            .snapshots
            .insert(DocumentId::SAMPLE, snapshot);
        run.fail(DocumentId::SAMPLE, "submit");
        let state = run.0.lock().unwrap();
        let done = &state.snapshots[&DocumentId::SAMPLE];
        assert_eq!(done.state, RunState::Complete);
        assert!(done.cancellation == Cancellation::BeforeStart);
        assert!(done.error.is_none());
        assert!(done.acknowledged.is_empty() && done.pending.is_none());
        let report = done.report.as_ref().unwrap();
        assert!(report.cases.is_empty());
        assert_eq!(report.verdict, crate::engine::run::Verdict::Cancelled);
    }
    #[test]
    fn stop_and_terminal_claim_have_only_two_ordered_outcomes() {
        for phase in [RunState::Unknown, RunState::Complete] {
            let (sender, stop) = watch::channel(false);
            let mut snapshot = RunSnapshot::idle(DocumentId::SAMPLE);
            snapshot.state = RunState::Running;
            assert!(!snapshot.claim_end(&stop, phase));
            assert_ne!(
                snapshot.state,
                RunState::Running,
                "late Cancel admission is retired before history I/O"
            );
            sender.send(true).unwrap();
            assert_eq!(snapshot.state, phase);
            let mut snapshot = RunSnapshot::idle(DocumentId::SAMPLE);
            snapshot.state = RunState::Running;
            assert!(snapshot.claim_end(&stop, phase));
            assert_eq!(
                snapshot.state,
                RunState::Running,
                "accepted Stop must reach cancellation proof instead of failure/completion"
            );
        }
    }
}
#[cfg(test)]
mod keep_tests {
    use super::*;
    use crate::{
        engine::run::{CaseReport, Verdict},
        job_run::{self, Check, Draft},
    };

    #[tokio::test]
    async fn keep_promotes_the_original_job_result_for_designer_and_overview() {
        let home = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let agents = crate::agents::Agents::new(Some(home.path().into()), Some(data.path().into()));
        let run = ExampleRun::with_history_root(
            tokio::runtime::Handle::current(),
            true,
            Arc::new(AgentFolder::new(None)),
            Some(data.path().into()),
        );
        let id = DocumentId(Uuid::new_v4());
        let workspace = WorkspaceIdentity {
            installation: Uuid::new_v4(),
            generation: 1,
        };
        let token = Uuid::new_v4();
        let model = "gpt-5.6-terra";
        let prompt = "Summarize the release notes";
        let draft = Draft {
            instructions: "Summarize the notes.".into(),
            tools: vec![],
            check: Check::Contains {
                value: "release".into(),
            },
        };
        let (agent, tests) = job_run::job_files(model, prompt, &draft).unwrap();
        let report = RunReport {
            verdict: Verdict::Passed,
            cases: vec![CaseReport {
                id: "job".into(),
                title: None,
                question: prompt.into(),
                phase: "Succeeded".into(),
                answer: Some("The release is ready.".into()),
                completed_tools: vec![],
                assertions: vec![],
                verdict: Verdict::Passed,
            }],
        };
        let original = LocalRunObservation {
            installation: workspace.installation,
            document_id: id,
            source: SnapshotId::of(agent.as_bytes(), tests.as_bytes()),
            namespace: "orka-system".into(),
            agent_name: "original-job".into(),
            agent_uid: "original-uid".into(),
            observed_at: 123,
            state: RunState::Complete,
            report: Some(summary(&report, true)),
        };
        run.4.record(original.clone()).unwrap();
        {
            let mut state = run.0.lock().unwrap();
            state.observation = Some(original.clone());
            let mut snapshot = RunSnapshot::idle(id);
            snapshot.state = RunState::Complete;
            snapshot.job = Some(JobOutcome {
                keep_token: Some(token),
                ..JobOutcome::default()
            });
            state.snapshots.insert(id, snapshot);
            state.completed_jobs.insert(
                id,
                CompletedJob {
                    prompt: prompt.into(),
                    token,
                    model: model.into(),
                    draft,
                    tests: tests.clone(),
                    report,
                    workspace,
                    observation: original.clone(),
                    kept_source: None,
                },
            );
        }

        assert_eq!(
            run.keep_job(&agents, workspace, id, prompt, token, "saved-job"),
            Ok(id)
        );
        let read_file = || {
            crate::overview::saved_files_with_history(&agents, &run)
                .files
                .into_iter()
                .find(|file| file.document_id == id)
                .unwrap()
        };
        let saved = read_file();
        let source = saved.source.unwrap();
        assert_ne!(source, original.source);
        assert_eq!(source.tests, original.source.tests);
        let snapshot = run.0.lock().unwrap().snapshots[&id].clone();
        assert_eq!(snapshot.source.as_ref(), Some(&source));
        assert_eq!(snapshot.report.unwrap().verdict, Verdict::Passed);
        let check_result = |row: LocalRunObservation| {
            assert_eq!(row.source, source);
            assert_eq!(row.document_id, id);
            assert_eq!(row.installation, original.installation);
            assert_eq!(row.namespace, original.namespace);
            assert_eq!(row.agent_name, original.agent_name);
            assert_eq!(row.agent_uid, original.agent_uid);
            assert_eq!(row.observed_at, original.observed_at);
            assert_eq!(row.state, RunState::Complete);
            let report = row.report.unwrap();
            assert_eq!(
                (report.verdict, report.passed, report.total),
                (Verdict::Passed, 1, 1)
            );
        };
        check_result(saved.local_result.unwrap());
        check_result(run.overview_observation().unwrap());
        let history = run.local_results().unwrap();
        assert_eq!(history.results.len(), 1);
        assert_eq!(history.run_agents.len(), 1);

        let folder = agents.get(id).unwrap();
        let pair = folder.open().unwrap();
        assert_eq!(pair.tests, tests);
        folder.save(format!("{}\nAn edit.", pair.agent)).unwrap();
        let edited = read_file();
        let snapshot = &run.0.lock().unwrap().snapshots[&id];
        assert_eq!(snapshot.source.as_ref(), Some(&source));
        assert_ne!(edited.source.as_ref(), snapshot.source.as_ref());
        check_result(edited.local_result.unwrap());
    }
}
#[derive(Clone)]
struct CompletedJob {
    prompt: String,
    token: Uuid,
    model: String,
    draft: crate::job_run::Draft,
    tests: String,
    report: RunReport,
    workspace: WorkspaceIdentity,
    observation: LocalRunObservation,
    kept_source: Option<SnapshotId>,
}
#[derive(Default)]
struct State {
    retired: bool,
    snapshots: HashMap<DocumentId, RunSnapshot>,
    completed_jobs: HashMap<DocumentId, CompletedJob>,
    active: Option<DocumentRef>,
    observation: Option<LocalRunObservation>,
    recorded_current: bool,
    stop: Option<watch::Sender<bool>>,
    recovery: HashMap<DocumentId, Recovery>,
    cleanup_cursor: usize,
}
pub struct ExampleRun(
    Mutex<State>,
    tokio::runtime::Handle,
    bool,
    Arc<AgentFolder>,
    crate::local_results::LocalResults,
    crate::job_run::Drafts,
);
impl ExampleRun {
    /// The native shell supplies its runtime; a blocking IPC thread need not enter it.
    pub fn new(
        runtime: tokio::runtime::Handle,
        model_image_available: bool,
        folder: Arc<AgentFolder>,
    ) -> Arc<Self> {
        Self::with_history_root(runtime, model_image_available, folder, None)
    }
    pub fn with_history_root(
        runtime: tokio::runtime::Handle,
        model_image_available: bool,
        folder: Arc<AgentFolder>,
        app_local_data: Option<std::path::PathBuf>,
    ) -> Arc<Self> {
        Arc::new(Self(
            Mutex::default(),
            runtime,
            model_image_available,
            folder,
            crate::local_results::LocalResults::new(app_local_data.clone()),
            crate::job_run::Drafts::new(app_local_data),
        ))
    }
    pub fn local_results(&self) -> std::io::Result<crate::local_results::LocalResultsSnapshot> {
        self.4.list()
    }
    pub fn is_active(&self) -> bool {
        self.0.lock().unwrap().active.is_some()
    }
    pub fn overview_observation(&self) -> Option<LocalRunObservation> {
        let state = self.0.lock().unwrap();
        (!state.retired)
            .then(|| state.observation.clone())
            .flatten()
    }
    /// Retires every in-memory run observation after a confirmed
    /// workspace replacement or restore: a prior pass against the old (or a
    /// different) installation must never paint as current on this one.
    /// Saved `LocalResults` history is untouched; it is already installation-scoped.
    pub fn retire_for_workspace_replacement(&self) {
        let mut state = self.0.lock().unwrap();
        state.retired = true;
        // In-flight work still owns these entries. Let it finish (and save its
        // installation-scoped history), but suppress all of its live projections.
        if state.active.is_none() {
            state.snapshots.clear();
            state.completed_jobs.clear();
            state.recovery.clear();
            state.observation = None;
            state.recorded_current = false;
        }
    }
    /// Sample-only compatibility for native setup callers.
    pub fn status(&self, vm: &LocalVm) -> RunSnapshot {
        self.status_document(vm, DocumentId::SAMPLE)
    }
    pub fn status_document(&self, vm: &LocalVm, id: DocumentId) -> RunSnapshot {
        let state = self.0.lock().unwrap();
        let mut snapshot = if state.retired {
            RunSnapshot::idle(id)
        } else {
            state
                .snapshots
                .get(&id)
                .cloned()
                .unwrap_or_else(|| RunSnapshot::idle(id))
        };
        snapshot.busy = state.active.clone();
        // A job's stage reports grade the drafter's check and the reviewer's format, never
        // the job; its result is `job.review`. They stay internal for Stop and evidence.
        if snapshot.job.is_some() {
            snapshot.report = None;
        }
        let cancellable = snapshot.state == RunState::Running;
        // Terminal means admission is released, not merely that the report arrived.
        if !state.retired
            && state
                .active
                .as_ref()
                .is_some_and(|job| job.document_id == id)
        {
            snapshot.state = RunState::Running;
        } else if matches!(snapshot.state, RunState::Complete | RunState::Unknown) {
            snapshot.stage = Some("done");
        }
        let supported = vm.run_cancel_supported();
        snapshot.can_cancel = supported
            && cancellable
            && state
                .active
                .as_ref()
                .is_some_and(|job| job.document_id == id)
            && snapshot.cancellation == Cancellation::None;
        snapshot.can_check_cancellation = supported
            && !state.retired
            && state.active.is_none()
            && state.recovery.contains_key(&id)
            && snapshot.cancellation == Cancellation::Unconfirmed
            && snapshot.error != Some("session");
        snapshot.can_retry_cancellation &= snapshot.can_check_cancellation;
        snapshot.model_connected = vm.model_connected();
        snapshot.can_run = self.2
            && state.active.is_none()
            && vm.status() == LocalVmStatus::Ready
            && vm.try_authoring().is_some();
        snapshot
    }
    pub fn cancel(self: &Arc<Self>, vm: Arc<LocalVm>, id: DocumentId) -> RunSnapshot {
        self.request_cancellation(vm, id, true)
    }
    pub fn check_cancellation(self: &Arc<Self>, vm: Arc<LocalVm>, id: DocumentId) -> RunSnapshot {
        self.request_cancellation(vm, id, false)
    }
    fn request_cancellation(
        self: &Arc<Self>,
        vm: Arc<LocalVm>,
        id: DocumentId,
        retry: bool,
    ) -> RunSnapshot {
        if !vm.run_cancel_supported() {
            return self.status_document(&vm, id);
        }
        {
            let mut state = self.0.lock().unwrap();
            if state.retired {
                drop(state);
                return self.status_document(&vm, id);
            }
            if state
                .active
                .as_ref()
                .is_some_and(|job| job.document_id == id)
            {
                if retry
                    && state.snapshots[&id].state == RunState::Running
                    && state.snapshots[&id].cancellation == Cancellation::None
                {
                    state.stop.as_ref().unwrap().send_replace(true);
                    state.snapshots.get_mut(&id).unwrap().cancellation = Cancellation::Cancelling;
                }
                drop(state);
                return self.status_document(&vm, id);
            }
        }
        let Some(admission) = vm.try_authoring() else {
            return self.status_document(&vm, id);
        };
        let recovery = {
            let mut state = self.0.lock().unwrap();
            let recovery = state.recovery.get(&id).cloned().filter(|_| {
                !state.retired
                    && state.active.is_none()
                    && state.snapshots[&id].cancellation == Cancellation::Unconfirmed
                    && (!retry || state.snapshots[&id].can_retry_cancellation)
            });
            let Some(recovery) = recovery else {
                drop(state);
                return self.status_document(&vm, id);
            };
            state.active = Some(recovery.document.clone());
            let snapshot = state.snapshots.get_mut(&id).unwrap();
            snapshot.cancellation = Cancellation::Cancelling;
            snapshot.stage = Some("cancel");
            recovery
        };
        let owner = self.clone();
        let target = vm.clone();
        self.1.spawn(async move {
            let runtime = tokio::runtime::Handle::current();
            let worker = owner.clone();
            let observing = target.clone();
            let result = target
                .with_client(move |installation, client| {
                    if !observing.authoring_current(&admission)
                        || installation != recovery.installation
                        || client.boot_nonce() != recovery.boot
                    {
                        worker.recovery_failed(id);
                        return;
                    }
                    let runner = NativeRunner::resume_with_transport(
                        VmRunTransport {
                            client: Mutex::new(client),
                            provider: recovery.provider.clone(),
                            vm: observing,
                        },
                        &recovery.handle,
                    );
                    runtime.block_on(worker.finish_cancellation(id, &runner, recovery, retry));
                })
                .await;
            if result.is_err() && !matches!(&result, Err(crate::runtime::types::RuntimeError::Busy))
            {
                owner.recovery_failed(id);
            }
            let mut state = owner.0.lock().unwrap();
            if state.snapshots[&id].error.is_some()
                || matches!(&result, Err(crate::runtime::types::RuntimeError::Busy))
            {
                state.snapshots.get_mut(&id).unwrap().cancellation = Cancellation::Unconfirmed;
            }
            state.active = None;
        });
        self.status_document(&vm, id)
    }
    fn recovery_failed(&self, id: DocumentId) {
        // Recovery owns one document's snapshot, not the latest run's global
        // observation or previously saved history (possibly another document).
        let mut state = self.0.lock().unwrap();
        let snapshot = state.snapshots.get_mut(&id).unwrap();
        snapshot.error = Some("session");
        snapshot.cancellation = Cancellation::Unconfirmed;
    }
    fn cancelled_before_start(&self, id: DocumentId) {
        let mut state = self.0.lock().unwrap();
        let snapshot = state.snapshots.get_mut(&id).unwrap();
        snapshot.cancellation = Cancellation::BeforeStart;
        snapshot.state = RunState::Complete;
        snapshot.error = None;
        snapshot.acknowledged.clear();
        snapshot.pending = None;
        snapshot.report = Some(RunReport {
            cases: Vec::new(),
            verdict: crate::engine::run::Verdict::Cancelled,
        });
    }
    pub fn start_first_test(
        self: &Arc<Self>,
        vm: Arc<LocalVm>,
        id: DocumentId,
    ) -> Result<RunSnapshot, &'static str> {
        self.start_first_test_with_model(vm, id, crate::agent_folder::EXAMPLE_MODEL.into(), None)
    }
    pub fn start_first_test_with_model(
        self: &Arc<Self>,
        vm: Arc<LocalVm>,
        id: DocumentId,
        model: String,
        attempt_id: Option<Uuid>,
    ) -> Result<RunSnapshot, &'static str> {
        if id != DocumentId::SAMPLE
            || example_for_model(&model).is_none()
            || attempt_id.is_some_and(|attempt| attempt.is_nil())
        {
            return Err("The automatic first test requires the connected bundled example.");
        }
        Ok(self.start_checked(vm, Source::Folder(self.3.clone(), Some(model)), attempt_id))
    }
    /// Drafts, runs and reviews a job without a folder, under one admission.
    pub fn start_job(
        self: &Arc<Self>,
        vm: Arc<LocalVm>,
        job: JobInput,
    ) -> Result<RunSnapshot, &'static str> {
        if job.id == DocumentId::SAMPLE
            || job.id.0.is_nil()
            || !crate::job_run::valid_prompt(&job.prompt)
        {
            return Err("The job is invalid.");
        }
        Ok(self.start_checked(vm, Source::Job(job), None))
    }
    pub fn start(self: &Arc<Self>, vm: Arc<LocalVm>) -> RunSnapshot {
        self.start_document(vm, self.3.clone())
    }
    pub fn start_document(
        self: &Arc<Self>,
        vm: Arc<LocalVm>,
        folder: Arc<AgentFolder>,
    ) -> RunSnapshot {
        self.start_checked(vm, Source::Folder(folder, None), None)
    }
    fn start_checked(
        self: &Arc<Self>,
        vm: Arc<LocalVm>,
        source: Source,
        attempt_id: Option<Uuid>,
    ) -> RunSnapshot {
        let (id, document) = match &source {
            Source::Folder(folder, _) => (folder.document_id(), folder.document()),
            Source::Job(job) => (
                job.id,
                DocumentRef {
                    document_id: job.id,
                    name: "Your job".into(),
                },
            ),
        };
        if !self.2 {
            return self.status_document(&vm, id);
        }
        let (sender, stop) = watch::channel(false);
        let admission = {
            let mut state = self.0.lock().unwrap();
            // Acquire admission under the retirement lock, never carry an old
            // workspace's lease into a newly unretired live snapshot.
            let admission = vm.try_authoring();
            let already_kept = matches!(source, Source::Job(_))
                && state
                    .completed_jobs
                    .get(&id)
                    .is_some_and(|completed| completed.kept_source.is_some());
            if already_kept
                || state.active.is_some()
                || vm.status() != LocalVmStatus::Ready
                || admission
                    .as_ref()
                    .is_none_or(|lease| !vm.authoring_current(lease))
            {
                drop(state);
                return self.status_document(&vm, id);
            }
            if state.retired {
                state.snapshots.clear();
                state.completed_jobs.clear();
                state.recovery.clear();
                state.observation = None;
                state.recorded_current = false;
                state.retired = false;
            }
            state.active = Some(document);
            state.recorded_current = false;
            state.stop = Some(sender);
            state.recovery.remove(&id);
            let is_job = matches!(source, Source::Job(_));
            if is_job {
                state.completed_jobs.remove(&id);
            }
            let snapshot = state
                .snapshots
                .entry(id)
                .or_insert_with(|| RunSnapshot::idle(id));
            snapshot.state = RunState::Running;
            snapshot.can_run = false;
            snapshot.cancellation = Cancellation::None;
            snapshot.can_retry_cancellation = false;
            snapshot.error = None;
            snapshot.report = None;
            snapshot.source = None;
            snapshot.stage = Some("capture");
            snapshot.model = None;
            snapshot.vendor = None;
            snapshot.job = is_job.then(|| JobOutcome {
                stage: "draft",
                started_at: crate::overview::now(),
                ..JobOutcome::default()
            });
            // Only this admission may answer for the request; denials keep the old one.
            snapshot.attempt_id = attempt_id;
            // Keep this document's receipts through preflight failures.
            admission.unwrap()
        };
        let owner = self.clone();
        let target = vm.clone();
        self.1.spawn(async move {
            let admission = Arc::new(admission);
            if *stop.borrow() {
                owner.cancelled_before_start(id);
                owner.0.lock().unwrap().active = None;
                return;
            }
            let (folder, expected_model) = match source {
                Source::Folder(folder, model) => (folder, model),
                Source::Job(job) => {
                    owner.spawned_job(target, admission, job, stop).await;
                    let mut state = owner.0.lock().unwrap();
                    state.active = None;
                    state.stop = None;
                    return;
                }
            };
            let bundled_example = expected_model.is_some();
            let pair = tokio::task::spawn_blocking(move || {
                let snapshot = folder.capture().map_err(|_| ())?;
                if let Some(model) = expected_model {
                    let (agent, tests) = example_for_model(&model).ok_or(())?;
                    for (slot, expected) in [
                        (bridge_runtime_protocol::FileSlot::Agent, agent.as_str()),
                        (bridge_runtime_protocol::FileSlot::Tests, tests),
                    ] {
                        let actual = std::str::from_utf8(snapshot.file(slot)).map_err(|_| ())?;
                        if actual.replace("\r\n", "\n") != expected.replace("\r\n", "\n") {
                            return Err(());
                        }
                    }
                }
                // Parse and execute this held capture, never a later file read.
                CapturedPair::from_snapshot(snapshot).map_err(|_| ())
            })
            .await;
            if *stop.borrow() {
                owner.cancelled_before_start(id);
            } else if let Ok(Ok(pair)) = pair {
                let pair = pair.into_pair();
                {
                    let mut state = owner.0.lock().unwrap();
                    let snapshot = state.snapshots.get_mut(&id).unwrap();
                    snapshot.source = Some(pair.snapshot().clone());
                    snapshot.model = Some(pair.model().into());
                    snapshot.stage = Some("model");
                }
                let runtime = tokio::runtime::Handle::current();
                let worker = owner.clone();
                let observing = target.clone();
                if target
                    .with_client(move |installation, client| {
                        if !observing.authoring_current(&admission) {
                            worker.fail(id, "session");
                            return;
                        }
                        runtime.block_on(worker.execute(
                            id,
                            installation,
                            client,
                            observing,
                            (pair, bundled_example),
                            stop,
                        ));
                        // Observation is over, but admission and the original client
                        // are still held. Retained results keep their own Agents.
                        worker.cleanup(installation, client);
                    })
                    .await
                    .is_err()
                {
                    owner.fail(id, "session");
                }
            } else {
                owner.fail(id, "source");
            }
            // One global admission, released only after the client work returns.
            let mut state = owner.0.lock().unwrap();
            state.active = None;
            state.stop = None;
        });
        self.status_document(&vm, id)
    }
    fn cleanup(&self, installation: Uuid, client: &mut VmClient) {
        let Ok(mut candidates) = self.4.cleanup_candidates(installation) else {
            return;
        };
        if candidates.is_empty() {
            return;
        }
        // Finalizers and unfinished remote work may block an Agent indefinitely.
        // Continue beyond them on later sweeps rather than starving the backlog.
        let offset = self.0.lock().unwrap().cleanup_cursor % candidates.len();
        candidates.rotate_left(offset);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        for (index, owner) in candidates.into_iter().take(8).enumerate() {
            if std::time::Instant::now() >= deadline {
                break;
            }
            self.0.lock().unwrap().cleanup_cursor = offset + index + 1;
            match client.cleanup_run_agent(&owner.agent_uid) {
                Ok(reply) if reply.removed => {
                    let _ = self.4.forget_removed(&owner);
                }
                Ok(_) => (),
                // No retry on an uncertain mutation or an unsupported peer.
                Err(_) => break,
            }
        }
    }
    fn fail(&self, id: DocumentId, message: &'static str) {
        let mut state = self.0.lock().unwrap();
        if state.snapshots[&id].cancellation == Cancellation::Cancelling
            && matches!(state.snapshots[&id].stage, Some("capture" | "model"))
        {
            drop(state);
            self.cancelled_before_start(id);
            return;
        }
        if state.recorded_current {
            if let Some(observation) = &mut state.observation {
                observation.state = RunState::Unknown;
                observation.report = None;
            }
        }
        let snapshot = state.snapshots.get_mut(&id).unwrap();
        snapshot.state = RunState::Unknown;
        if snapshot.cancellation == Cancellation::Cancelling {
            snapshot.cancellation = Cancellation::Unconfirmed;
        }
        snapshot.error = Some(message);
        let observation = state
            .recorded_current
            .then(|| state.observation.clone())
            .flatten();
        drop(state);
        if let Some(observation) = observation {
            // Storage failure affects history availability, never local test admission.
            let _ = self.4.record(observation);
        }
    }
    async fn spawned_job(
        self: &Arc<Self>,
        target: Arc<LocalVm>,
        admission: Arc<tokio::sync::OwnedMutexGuard<()>>,
        job: JobInput,
        stop: watch::Receiver<bool>,
    ) {
        let id = job.id;
        let runtime = tokio::runtime::Handle::current();
        let worker = self.clone();
        let observing = target.clone();
        if target
            .with_client_identity(admission, move |workspace, client| {
                runtime.block_on(worker.execute_job(workspace, client, observing, job, stop));
                if let Some(outcome) = worker
                    .0
                    .lock()
                    .unwrap()
                    .snapshots
                    .get_mut(&id)
                    .and_then(|s| s.job.as_mut())
                {
                    outcome.finished_at.get_or_insert_with(crate::overview::now);
                }
                // Every stage's Agent was recorded; only the job's run stays referenced.
                worker.cleanup(workspace.installation, client);
            })
            .await
            .is_err()
        {
            self.fail(id, "session");
        }
    }
    /// The connected model, or None after recording why the run ended.
    fn connect(
        &self,
        id: DocumentId,
        client: &mut VmClient,
        vm: &LocalVm,
        stop: &watch::Receiver<bool>,
    ) -> Option<bridge_runtime_protocol::ModelConnection> {
        let observed = client.model_status();
        if *stop.borrow() {
            self.cancelled_before_start(id);
            return None;
        }
        let model = match observed {
            Ok(model) if model.phase == ModelPhase::Ready => model,
            Ok(_) => {
                vm.clear_model_acknowledgment();
                self.fail(id, "model");
                return None;
            }
            Err(_) => {
                self.fail(id, "session");
                return None;
            }
        };
        let Some(connection) = model.connection else {
            self.fail(id, "model");
            return None;
        };
        self.0
            .lock()
            .unwrap()
            .snapshots
            .get_mut(&id)
            .unwrap()
            .vendor = connection.selection.vendor;
        Some(connection)
    }
    async fn execute(
        &self,
        id: DocumentId,
        installation: Uuid,
        client: &mut VmClient,
        vm: Arc<LocalVm>,
        pair: (ParsedPair, bool),
        stop: watch::Receiver<bool>,
    ) {
        let (pair, bundled_example) = pair;
        if *stop.borrow() {
            self.cancelled_before_start(id);
            return;
        }
        if pair.agent().has_unknown_local_builtin() {
            self.fail(id, "source");
            return;
        }
        if pair.agent().has_unsupported_local_tool() {
            self.fail(id, "unsupportedTool");
            return;
        }
        let Some(connection) = self.connect(id, client, &vm, &stop) else {
            return;
        };
        if bundled_example && connection.selection.model != pair.model() {
            self.fail(id, "model");
            return;
        }
        let boot = client.boot_nonce();
        let provider = connection.selection.provider;
        self.stage(
            id,
            installation,
            client,
            vm,
            (provider, boot),
            pair,
            &stop,
            true,
        )
        .await;
    }
    /// Drafts (unless a draft for this sentence is saved), runs, then reviews.
    async fn execute_job(
        &self,
        workspace: WorkspaceIdentity,
        client: &mut VmClient,
        vm: Arc<LocalVm>,
        job: JobInput,
        stop: watch::Receiver<bool>,
    ) {
        use crate::job_run;
        let installation = workspace.installation;
        let id = job.id;
        if *stop.borrow() {
            self.cancelled_before_start(id);
            return;
        }
        let Some(connection) = self.connect(id, client, &vm, &stop) else {
            return;
        };
        let model = connection.selection.model;
        let target = (connection.selection.provider, client.boot_nonce());
        self.0.lock().unwrap().snapshots.get_mut(&id).unwrap().model = Some(model.clone());
        let draft = match self.5.load(id, &job.prompt) {
            Some(draft) => draft,
            None => {
                let Ok(pair) = job_run::draft_pair(&model, &job.prompt) else {
                    self.fail_between(id, &stop, "draft");
                    return;
                };
                let end = self
                    .stage(
                        id,
                        installation,
                        client,
                        vm.clone(),
                        target.clone(),
                        pair,
                        &stop,
                        false,
                    )
                    .await;
                let Some((_, report)) = end else {
                    return;
                };
                let Some(draft) = first_answer(&report).and_then(job_run::parse_draft) else {
                    self.fail_between(id, &stop, "draft");
                    return;
                };
                // A lost save only means the next run drafts again.
                let _ = self.5.save(id, &job.prompt, &draft);
                draft
            }
        };
        let Ok(pair) = job_run::job_pair(&model, &job.prompt, &draft) else {
            self.fail_between(id, &stop, "draft");
            return;
        };
        self.update_job(id, |outcome| {
            outcome.stage = "run";
            outcome.instructions = Some(draft.instructions.clone());
            outcome.tools = draft.tools.clone();
        });
        let end = self
            .stage(
                id,
                installation,
                client,
                vm.clone(),
                target.clone(),
                pair,
                &stop,
                false,
            )
            .await;
        let Some((job_handle, job_report)) = end else {
            // Stopped or failed: an answer that already came back is still shown, unreviewed.
            let mut state = self.0.lock().unwrap();
            let snapshot = state.snapshots.get_mut(&id).unwrap();
            let case = snapshot
                .report
                .as_ref()
                .and_then(|r| r.cases.first())
                .cloned();
            if let (Some(outcome), Some(case)) = (&mut snapshot.job, case) {
                outcome.answer = case.answer.filter(|answer| !answer.trim().is_empty());
                outcome.used = case.completed_tools;
            }
            return;
        };
        let answer = first_answer(&job_report)
            .filter(|answer| !answer.trim().is_empty())
            .map(str::to_owned);
        self.update_job(id, |outcome| {
            outcome.answer = answer.clone();
            outcome.used = job_report
                .cases
                .first()
                .map(|case| case.completed_tools.clone())
                .unwrap_or_default();
        });
        let observe_job = || job_observation(id, installation, &job_handle, &job_report);
        let Some(answer) = answer else {
            self.finish_job(id, observe_job(), None, None, &stop);
            return;
        };
        let Ok(pair) = job_run::review_pair(&model, &job.prompt, &answer) else {
            self.finish_job(id, observe_job(), Some(None), None, &stop);
            return;
        };
        self.update_job(id, |outcome| outcome.stage = "review");
        let end = self
            .stage(id, installation, client, vm, target, pair, &stop, true)
            .await;
        let Some((_, review_report)) = end else {
            // The job itself finished: history keeps its run, so cleanup removes the reviewer.
            self.keep_job_history(observe_job());
            return;
        };
        let observation = observe_job();
        let review = first_answer(&review_report).and_then(job_run::parse_review);
        let completed = if job_report.verdict == crate::engine::run::Verdict::Passed
            && review
                .as_ref()
                .is_some_and(|review| review.verdict == crate::job_run::ReviewVerdict::Done)
        {
            job_run::job_files(&model, &job.prompt, &draft)
                .ok()
                .zip(observation.clone())
                .map(|((_, tests), observation)| CompletedJob {
                    prompt: job.prompt.clone(),
                    token: Uuid::new_v4(),
                    model: model.clone(),
                    draft,
                    tests,
                    report: job_report.clone(),
                    workspace,
                    observation,
                    kept_source: None,
                })
        } else {
            None
        };
        self.finish_job(id, observation, Some(review), completed, &stop);
    }
    fn update_job(&self, id: DocumentId, change: impl FnOnce(&mut JobOutcome)) {
        let mut state = self.0.lock().unwrap();
        let snapshot = state.snapshots.get_mut(&id).unwrap();
        // Each stage starts from its own report; the job's evidence is in `job`.
        snapshot.report = None;
        if let Some(outcome) = &mut snapshot.job {
            change(outcome);
        }
    }
    /// The job's own run in history, as not tested: the drafted check graded it, not a
    /// test the person wrote. Leaves the snapshot alone; aux stages become unreferenced.
    fn keep_job_history(&self, observation: Option<LocalRunObservation>) {
        let Some(observation) = observation else {
            return;
        };
        {
            let mut state = self.0.lock().unwrap();
            state.recorded_current = true;
            state.observation = Some(observation.clone());
        }
        // Storage failure affects history availability, never the run.
        let _ = self.4.record(observation);
    }
    /// Between stages nothing is running, so an accepted Stop ends the run as stopped.
    fn fail_between(&self, id: DocumentId, stop: &watch::Receiver<bool>, error: &'static str) {
        if !self.stopped_between(id, stop, RunState::Unknown) {
            self.fail(id, error);
        }
    }
    /// Claims the run's end under the lock, so a later Stop is refused instead of
    /// becoming an unconfirmed cancellation with nothing left to cancel.
    fn stopped_between(&self, id: DocumentId, stop: &watch::Receiver<bool>, end: RunState) -> bool {
        let mut state = self.0.lock().unwrap();
        let snapshot = state.snapshots.get_mut(&id).unwrap();
        if snapshot.state != RunState::Running || !snapshot.claim_end(stop, end) {
            return false;
        }
        snapshot.state = RunState::Complete;
        snapshot.cancellation = Cancellation::Cancelled;
        snapshot.error = None;
        if let Some(outcome) = &mut snapshot.job {
            outcome.finished_at = Some(crate::overview::now());
        }
        true
    }
    /// History keeps the job's own run. `review` None: the job gave no answer;
    /// Some(None): the review was unusable; after the review stage the run already ended.
    fn finish_job(
        &self,
        id: DocumentId,
        observation: Option<LocalRunObservation>,
        review: Option<Option<crate::job_run::Review>>,
        completed: Option<CompletedJob>,
        stop: &watch::Receiver<bool>,
    ) {
        // Claim the end before any history I/O, so Stop can't be accepted after the work is done.
        let stopped = self.stopped_between(id, stop, RunState::Complete);
        self.keep_job_history(observation);
        let error = match &review {
            None => Some("answer"),
            Some(None) => Some("review"),
            Some(Some(_)) => None,
        };
        {
            let mut state = self.0.lock().unwrap();
            let snapshot = state.snapshots.get_mut(&id).unwrap();
            // The stage reports graded the drafter's check and the reviewer's format.
            // Neither is the job's result; `job.review` is, and it is never a pass.
            snapshot.report = None;
            if stopped {
                return;
            }
            snapshot.state = RunState::Complete;
            if let Some(outcome) = &mut snapshot.job {
                outcome.review = review.flatten();
                outcome.finished_at = Some(crate::overview::now());
                outcome.keep_token = completed.as_ref().map(|completed| completed.token);
            }
            if !state.retired {
                if let Some(completed) = completed {
                    state.completed_jobs.insert(id, completed);
                }
            }
        }
        if let Some(error) = error {
            self.fail(id, error);
        }
    }
    pub fn keep_job(
        &self,
        agents: &crate::agents::Agents,
        workspace: WorkspaceIdentity,
        id: DocumentId,
        prompt: &str,
        token: Uuid,
        name: &str,
    ) -> Result<DocumentId, &'static str> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| "The job result is unavailable.")?;
        let completed = state
            .completed_jobs
            .get(&id)
            .filter(|completed| {
                !state.retired
                    && completed.token == token
                    && completed.prompt == prompt
                    && completed.workspace == workspace
            })
            .cloned()
            .ok_or("This job result can no longer be kept. Run the job again.")?;
        let (agent, tests) = crate::job_run::job_files_for_name(
            &completed.model,
            &completed.prompt,
            &completed.draft,
            name,
        )
        .map_err(|_| "The generated agent files are invalid.")?;
        if tests != completed.tests {
            return Err("The checked job files no longer match. Run the job again.");
        }
        let source = SnapshotId::of(agent.as_bytes(), tests.as_bytes());
        if completed.kept_source.as_ref() == Some(&source) {
            return Ok(id);
        }
        state
            .snapshots
            .get(&id)
            .filter(|snapshot| {
                snapshot.state == RunState::Complete
                    && snapshot.error.is_none()
                    && snapshot
                        .job
                        .as_ref()
                        .is_some_and(|outcome| outcome.keep_token == Some(token))
            })
            .ok_or("This job result can no longer be kept. Run the job again.")?;
        let kept = agents.create_from_pair(id, name, &agent, &tests)?;
        let snapshot = state
            .snapshots
            .get_mut(&id)
            .ok_or("The job result is unavailable.")?;
        snapshot.document_id = kept;
        snapshot.state = RunState::Complete;
        snapshot.busy = None;
        let mut observation = completed.observation;
        observation.source = source.clone();
        observation.report = Some(ReportSummary::from(&completed.report));
        snapshot.source = Some(source.clone());
        snapshot.report = Some(completed.report);
        snapshot.job = None;
        snapshot.acknowledged.clear();
        snapshot.pending = None;
        snapshot.error = None;
        snapshot.stage = Some("done");
        if let Some(record) = state.completed_jobs.get_mut(&id) {
            record.kept_source = Some(source);
        }
        // Promote only this run's live observation; a later run may already own it.
        if let Some(live) = &mut state.observation {
            if live.document_id == id
                && live.installation == observation.installation
                && live.namespace == observation.namespace
                && live.agent_uid == observation.agent_uid
            {
                *live = observation.clone();
            }
        }
        drop(state);
        // The caller still holds VM session custody. As with other run history,
        // a storage failure affects history availability, not the saved agent.
        let _ = self.4.record(observation);
        Ok(kept)
    }
    /// One pair, submitted and observed. Only the last stage claims the run's end;
    /// earlier stages hand back their report unless Stop or a failure ended the run.
    #[allow(clippy::too_many_arguments)]
    async fn stage(
        &self,
        id: DocumentId,
        installation: Uuid,
        client: &mut VmClient,
        vm: Arc<LocalVm>,
        target: (String, Uuid),
        pair: ParsedPair,
        stop: &watch::Receiver<bool>,
        last: bool,
    ) -> StageEnd {
        let (provider, boot) = target;
        let runner = NativeRunner::with_transport(VmRunTransport {
            client: Mutex::new(client),
            provider: provider.clone(),
            vm,
        });
        let prepared = match runner.prepare(pair) {
            Ok(prepared) => prepared,
            Err(_) => {
                self.fail(id, "submit");
                return None;
            }
        };
        self.0.lock().unwrap().snapshots.get_mut(&id).unwrap().stage = Some("submit");
        let handle = match runner.submit_prepared(prepared, stop.clone()).await {
            Ok(handle) => handle,
            Err(error)
                if self
                    .0
                    .lock()
                    .unwrap()
                    .snapshots
                    .get_mut(&id)
                    .unwrap()
                    .claim_end(stop, RunState::Unknown) =>
            {
                let recovery = Recovery {
                    document: self.0.lock().unwrap().active.clone().unwrap(),
                    installation,
                    boot,
                    provider,
                    handle: *error.handle,
                    pending: error.pending.map(|p| PendingRef {
                        kind: p.kind,
                        name: p.name,
                    }),
                };
                self.finish_cancellation(id, &runner, recovery, true).await;
                return None;
            }
            Err(error) => {
                self.record(
                    id,
                    installation,
                    &error.handle,
                    error.pending.map(|p| PendingRef {
                        kind: p.kind,
                        name: p.name,
                    }),
                    None,
                    RunState::Unknown,
                );
                self.fail(id, "submit");
                return None;
            }
        };
        self.record(id, installation, &handle, None, None, RunState::Running);
        self.0.lock().unwrap().snapshots.get_mut(&id).unwrap().stage = Some("observe");
        let observed = runner
            .observe_checkpointed(&handle, stop.clone(), &mut |event| {
                if let RunCheckpoint::Case(_, case) | RunCheckpoint::Evidence(case) = event {
                    let mut state = self.0.lock().unwrap();
                    let report = state
                        .snapshots
                        .get_mut(&id)
                        .unwrap()
                        .report
                        .get_or_insert_with(|| RunReport {
                            cases: Vec::new(),
                            verdict: crate::engine::run::Verdict::Unknown,
                        });
                    handle.retain_evidence(
                        report,
                        RunReport {
                            cases: vec![case],
                            verdict: crate::engine::run::Verdict::Unknown,
                        },
                    );
                }
                Ok(())
            })
            .await;
        // Cancel and normal completion compete under the same lock. Once the
        // worker crosses its final Stop check, no request may claim to cancel it.
        // An earlier stage keeps the run Running, so Stop stays accepted until the next.
        let cancelled = {
            let mut state = self.0.lock().unwrap();
            let snapshot = state.snapshots.get_mut(&id).unwrap();
            if last || observed.is_err() {
                snapshot.claim_end(
                    stop,
                    if observed.is_ok() {
                        RunState::Complete
                    } else {
                        RunState::Unknown
                    },
                )
            } else {
                *stop.borrow()
            }
        };
        if cancelled {
            let recovery = Recovery {
                document: self.0.lock().unwrap().active.clone().unwrap(),
                installation,
                boot,
                provider,
                handle,
                pending: None,
            };
            self.finish_cancellation(id, &runner, recovery, true).await;
            return None;
        }
        match observed {
            Ok(report) if !last => Some((handle, report)),
            Ok(report) => {
                self.record(
                    id,
                    installation,
                    &handle,
                    None,
                    Some(report.clone()),
                    RunState::Complete,
                );
                self.0.lock().unwrap().snapshots.get_mut(&id).unwrap().state = RunState::Complete;
                Some((handle, report))
            }
            Err(_) => {
                self.record(id, installation, &handle, None, None, RunState::Unknown);
                self.fail(id, "observe");
                None
            }
        }
    }
    fn record(
        &self,
        id: DocumentId,
        installation: Uuid,
        handle: &RunHandle,
        pending: Option<PendingRef>,
        report: Option<RunReport>,
        phase: RunState,
    ) {
        let mut state = self.0.lock().unwrap();
        let job = state.snapshots.get(&id).is_some_and(|s| s.job.is_some());
        // Only this operation's acknowledged handle supplies both source and UID.
        // A pre-ack retry failure must leave the previous coherent tuple untouched.
        if let Some(agent) = handle.agent() {
            state.recorded_current = true;
            state.observation = Some(LocalRunObservation {
                installation,
                document_id: id,
                source: handle.snapshot().clone(),
                namespace: agent.namespace.clone(),
                agent_name: agent.name.clone(),
                agent_uid: agent.uid.clone(),
                observed_at: crate::overview::now(),
                state: phase,
                report: report.as_ref().map(|report| summary(report, job)),
            });
        }
        let snapshot = state.snapshots.get_mut(&id).unwrap();
        snapshot.acknowledged = receipts(handle);
        snapshot.pending = pending;
        snapshot.report = report;
        let observation = handle.agent().and_then(|_| state.observation.clone());
        drop(state);
        if let Some(observation) = observation {
            let _ = self.4.record(observation);
        }
    }
}
fn job_observation(
    id: DocumentId,
    installation: Uuid,
    handle: &RunHandle,
    report: &RunReport,
) -> Option<LocalRunObservation> {
    let agent = handle.agent()?;
    Some(LocalRunObservation {
        installation,
        document_id: id,
        source: handle.snapshot().clone(),
        namespace: agent.namespace.clone(),
        agent_name: agent.name.clone(),
        agent_uid: agent.uid.clone(),
        observed_at: crate::overview::now(),
        state: RunState::Complete,
        report: Some(summary(report, true)),
    })
}
/// Until Keep, a job's run is recorded as not tested: no stage report is the job's own pass.
fn summary(report: &RunReport, job: bool) -> ReportSummary {
    if !job {
        return ReportSummary::from(report);
    }
    ReportSummary {
        verdict: crate::engine::run::Verdict::Unknown,
        passed: 0,
        total: report.cases.len(),
    }
}
fn first_answer(report: &RunReport) -> Option<&str> {
    report.cases.first().and_then(|case| case.answer.as_deref())
}
/// Acknowledged identities only, shared by local Run and remote Send.
pub fn receipts(handle: &RunHandle) -> Vec<Receipt> {
    handle
        .agent()
        .map(|r| Receipt {
            kind: "Agent",
            name: r.name.clone(),
            uid: r.uid.clone(),
        })
        .into_iter()
        .chain(handle.tasks().iter().map(|r| Receipt {
            kind: "Task",
            name: r.name.clone(),
            uid: r.uid.clone(),
        }))
        .collect()
}
struct VmRunTransport<'a> {
    client: Mutex<&'a mut VmClient>,
    provider: String,
    vm: Arc<LocalVm>,
}
impl RunTransport for VmRunTransport<'_> {
    fn namespace(&self) -> &str {
        "orka-system"
    }
    fn provider(&self) -> &str {
        &self.provider
    }
    fn limits(&self) -> RunLimits {
        RunLimits::default()
    }
    fn max_create_body_bytes(&self) -> Option<usize> {
        Some(MAX_ORKA_BODY)
    }
    fn run_worker<'a>(
        &'a self,
        name: &'a str,
        uid: &'a str,
        deadline: Instant,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<bridge_runtime_protocol::RunWorkerReply, ErrorKind>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            if self.vm.status() != LocalVmStatus::Ready {
                return Err(ErrorKind::Transport);
            }
            if Instant::now() >= deadline {
                return Err(ErrorKind::Deadline);
            }
            let reply = self
                .client
                .lock()
                .map_err(|_| ErrorKind::Transport)?
                .run_worker(name, uid)
                .map_err(|_| ErrorKind::Transport)?;
            if Instant::now() >= deadline {
                return Err(ErrorKind::Deadline);
            }
            Ok(reply)
        })
    }
    fn request<'a>(
        &'a self,
        path: &'a str,
        after: Option<u64>,
        body: Option<&'a Value>,
        deadline: Instant,
    ) -> RunFuture<'a> {
        Box::pin(async move {
            if self.vm.status() != LocalVmStatus::Ready {
                return Err(ErrorKind::Transport);
            }
            if Instant::now() >= deadline {
                return Err(ErrorKind::Deadline);
            }
            let reply = self
                .client
                .lock()
                .map_err(|_| ErrorKind::Transport)?
                .orka_request(OrkaRequest {
                    path: path.into(),
                    after,
                    body: body.cloned(),
                })
                .map_err(|_| ErrorKind::Transport)?;
            // A successful in-flight create is authority, even after its budget:
            // retain its UID before Stop/error handling; later requests stay fenced.
            let created =
                body.is_some() && matches!(path, "agents" | "tasks") && reply.status == 201;
            if Instant::now() >= deadline && !created {
                return Err(ErrorKind::Deadline);
            }
            if path.ends_with("/cancel") {
                match reply.status {
                    200 => {}
                    409 => return Err(ErrorKind::Conflict),
                    401 => return Err(ErrorKind::Authentication),
                    403 => return Err(ErrorKind::Permission),
                    _ => return Err(ErrorKind::Response),
                }
            } else if reply.status != if body.is_some() { 201 } else { 200 } {
                return Err(ErrorKind::Response);
            }
            Ok(reply.body)
        })
    }
}
