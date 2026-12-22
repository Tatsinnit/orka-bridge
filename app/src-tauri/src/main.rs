#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use bridge_engine::agent_folder::{AgentFolder, AgentPair, DocumentId};
use bridge_engine::agents::Agents;
use bridge_engine::chat::{ChatError, ChatOwner, ChatSnapshot, Place};
use bridge_engine::conversation_history::{ConversationHistory, SavedTurn, Surface};
use bridge_engine::engine::{types::*, EngineState};
use bridge_engine::first_job::{FirstJobStatus, FirstJobStore};
use bridge_engine::local_vm::{self, LocalVm, LocalVmStatus};
use bridge_engine::navigator::{self, NavigatorSnapshot};
use bridge_engine::send::{SendOwner, SendStatus};
use bridge_engine::setup::{FirstJobSnapshot, SetupError, SetupSnapshot, SetupStore};
use bridge_engine::shutdown::TerminalShutdown;
use std::sync::Arc;
use tauri::Manager;

mod dashboard_window;
include!("../app_commands.rs");

macro_rules! app_handler {
    ($($command:ident),* $(,)?) => {
        tauri::generate_handler![$($command),*]
    };
}

mod lifecycle;

#[tauri::command]
fn quit_bridge(app: tauri::AppHandle) {
    lifecycle::stop(&app);
}

#[tauri::command]
async fn engine_call(
    request: EngineRequest,
    state: tauri::State<'_, EngineState>,
) -> Result<EngineReply, EngineError> {
    state.call(request).await
}
#[tauri::command]
async fn setup_status(
    state: tauri::State<'_, Arc<SetupStore>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    jobs: tauri::State<'_, Arc<FirstJobStore>>,
) -> Result<SetupSnapshot, SetupError> {
    let snapshot = local_vm::setup_status(Arc::clone(state.inner()), vm.inner()).await?;
    attach_first_job(snapshot, jobs.inner().clone()).await
}
#[tauri::command]
async fn setup_select_local(
    state: tauri::State<'_, Arc<SetupStore>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    jobs: tauri::State<'_, Arc<FirstJobStore>>,
) -> Result<SetupSnapshot, SetupError> {
    let snapshot = local_vm::select_local(Arc::clone(state.inner()), vm.inner()).await?;
    attach_first_job(snapshot, jobs.inner().clone()).await
}
#[tauri::command]
async fn setup_cancel_local(
    state: tauri::State<'_, Arc<SetupStore>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    jobs: tauri::State<'_, Arc<FirstJobStore>>,
) -> Result<SetupSnapshot, SetupError> {
    let snapshot = local_vm::cancel_local(Arc::clone(state.inner()), vm.inner()).await?;
    attach_first_job(snapshot, jobs.inner().clone()).await
}
#[tauri::command]
async fn setup_change_local(
    state: tauri::State<'_, Arc<SetupStore>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    jobs: tauri::State<'_, Arc<FirstJobStore>>,
) -> Result<SetupSnapshot, SetupError> {
    let snapshot = local_vm::change_local(Arc::clone(state.inner()), vm.inner()).await?;
    attach_first_job(snapshot, jobs.inner().clone()).await
}

async fn attach_first_job(
    snapshot: SetupSnapshot,
    jobs: Arc<FirstJobStore>,
) -> Result<SetupSnapshot, SetupError> {
    let first_job = tauri::async_runtime::spawn_blocking(move || jobs.status())
        .await
        .map_err(|_| SetupError::storage())?
        .map_err(|_| SetupError::storage())?;
    Ok(attach_first_job_status(snapshot, first_job))
}

fn attach_first_job_status(snapshot: SetupSnapshot, first_job: FirstJobStatus) -> SetupSnapshot {
    match first_job {
        FirstJobStatus::Absent => snapshot,
        FirstJobStatus::Saved(job) => snapshot.with_first_job(Some(job)),
        FirstJobStatus::Unreadable { token } => snapshot.with_first_job_unreadable(token),
    }
}

#[tauri::command]
async fn first_job_begin(
    prompt: String,
    state: tauri::State<'_, Arc<FirstJobStore>>,
) -> Result<FirstJobSnapshot, &'static str> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.begin(prompt))
        .await
        .map_err(|_| "The job could not be saved.")?
        .map_err(|_| "The job could not be saved. Check the text and try again.")
}

#[tauri::command]
async fn first_job_discard(
    id: bridge_runtime_protocol::Uuid,
    state: tauri::State<'_, Arc<FirstJobStore>>,
) -> Result<(), &'static str> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.discard(id))
        .await
        .map_err(|_| "The saved job could not be discarded.")?
        .map_err(|_| "The saved job could not be discarded.")
}

#[tauri::command]
async fn first_job_discard_unreadable(
    token: bridge_runtime_protocol::Uuid,
    state: tauri::State<'_, Arc<FirstJobStore>>,
) -> Result<(), &'static str> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.discard_unreadable(token))
        .await
        .map_err(|_| "The unreadable job could not be discarded.")?
        .map_err(|_| "The unreadable job could not be discarded.")
}
#[tauri::command]
fn setup_requirements() -> Option<bridge_engine::setup::SetupRequirements> {
    bridge_engine::setup::setup_requirements()
}
#[tauri::command]
async fn setup_preflight(
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<Option<bridge_engine::setup::preflight::Preflight>, &'static str> {
    if vm.status() == LocalVmStatus::NotIntegrated
        || bridge_engine::setup::setup_requirements().is_none()
    {
        return Ok(None);
    }
    tauri::async_runtime::spawn_blocking(bridge_engine::setup::preflight::observe)
        .await
        .map_err(|_| "Computer requirements could not be read.")
}
#[tauri::command]
async fn setup_open_help(topic: bridge_engine::setup::help::HelpTopic) -> Result<(), &'static str> {
    tauri::async_runtime::spawn_blocking(move || bridge_engine::setup::help::open_help(topic))
        .await
        .map_err(|_| "Could not open setup help.")?
}
/// Finite build and system facts for Copy details for help; the renderer supplies nothing.
#[tauri::command]
async fn setup_help_facts<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<bridge_engine::setup::help::HelpFacts, &'static str> {
    let resources = app.path().resource_dir().ok();
    tauri::async_runtime::spawn_blocking(move || {
        bridge_engine::setup::help::help_facts(resources.as_deref())
    })
    .await
    .map_err(|_| "Help details could not be read.")
}
#[tauri::command]
async fn setup_example(
    prepare: Option<bool>,
    setup: tauri::State<'_, Arc<SetupStore>>,
    agents: tauri::State<'_, Arc<Agents>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<serde_json::Value, &'static str> {
    if prepare == Some(true) {
        let folder = document_folder(agents.inner().clone(), DocumentId::SAMPLE).await?;
        let (agent, tests) = vm.prepare_example(setup.inner().clone(), folder).await?;
        return Ok(serde_json::json!({"agent":agent, "tests":tests}));
    }
    Ok(serde_json::to_value(local_vm::example()).expect("fixed example serializes"))
}

async fn document_folder(
    agents: Arc<Agents>,
    id: DocumentId,
) -> Result<Arc<AgentFolder>, &'static str> {
    tauri::async_runtime::spawn_blocking(move || agents.get(id))
        .await
        .map_err(|_| "The agent is unavailable.")?
}
#[tauri::command]
async fn overview_files(
    state: tauri::State<'_, Arc<Agents>>,
    run: tauri::State<'_, Arc<bridge_engine::example_run::ExampleRun>>,
) -> Result<bridge_engine::overview::SavedFiles, &'static str> {
    let agents = state.inner().clone();
    let run = run.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        bridge_engine::overview::saved_files_with_history(&agents, &run)
    })
    .await
    .map_err(|_| "Could not read saved files.")
}
#[tauri::command]
async fn overview_agents(
    vm: tauri::State<'_, Arc<LocalVm>>,
    run: tauri::State<'_, Arc<bridge_engine::example_run::ExampleRun>>,
) -> Result<bridge_engine::overview::LiveAgents, &'static str> {
    Ok(bridge_engine::overview::live_agents(vm.inner().clone(), run.inner().clone()).await)
}
#[tauri::command]
async fn overview_activity(
    session: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<bridge_engine::overview_activity::Activity, &'static str> {
    Ok(bridge_engine::overview_activity::read(&session).await)
}
#[tauri::command]
async fn overview_tool_calls(
    session: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
    key: String,
    task: String,
    uid: String,
) -> Result<bridge_engine::overview_activity::TaskToolCalls, &'static str> {
    Ok(bridge_engine::overview_activity::tool_calls(&session, &key, &task, &uid).await)
}
#[tauri::command]
async fn overview_sessions(
    session: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::overview_sessions::Sessions, &'static str> {
    Ok(bridge_engine::overview_sessions::read_all(&session, vm.inner().as_ref()).await)
}
#[tauri::command]
async fn overview_transcript(
    session: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    key: String,
    name: String,
    created_at: u64,
    connection: Option<u64>,
) -> Result<bridge_engine::overview_sessions::Transcript, &'static str> {
    Ok(bridge_engine::overview_sessions::read_transcript_at(
        &session,
        vm.inner().as_ref(),
        &key,
        &name,
        created_at,
        connection,
    )
    .await)
}
#[tauri::command]
async fn overview_places(
    session: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
    send: tauri::State<'_, Arc<SendOwner>>,
    key: Option<String>,
) -> Result<bridge_engine::overview_places::Places, &'static str> {
    let places = match key {
        Some(key) => {
            session.overview_one(&key).await;
            session.places().places
        }
        None => session.overview().await,
    };
    let send = send.inner().clone();
    tauri::async_runtime::spawn_blocking(move || send.overview(places))
        .await
        .map_err(|_| "Overview history unavailable")
}
#[tauri::command]
async fn agents_list(
    state: tauri::State<'_, Arc<Agents>>,
) -> Result<Vec<bridge_engine::agents::AgentEntry>, &'static str> {
    let agents = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || agents.list())
        .await
        .map_err(|_| "The agents are unavailable.")?
}
#[tauri::command]
async fn agent_selected(state: tauri::State<'_, Arc<Agents>>) -> Result<DocumentId, &'static str> {
    let agents = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || agents.selected())
        .await
        .map_err(|_| "The agents are unavailable.")?
}
#[tauri::command]
async fn agent_create(
    name: String,
    model: Option<String>,
    repo_selection: Option<bridge_runtime_protocol::Uuid>,
    state: tauri::State<'_, Arc<Agents>>,
) -> Result<DocumentId, &'static str> {
    let agents = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        agents.create_with_repo(&name, model.as_deref(), repo_selection)
    })
    .await
    .map_err(|_| "The agent could not be created. Existing files have been kept.")?
}
#[derive(Default)]
struct RepoPicker(Arc<tokio::sync::Mutex<()>>);

#[tauri::command]
async fn agent_pick_repo(
    window: tauri::WebviewWindow,
    picker: tauri::State<'_, RepoPicker>,
    state: tauri::State<'_, Arc<Agents>>,
) -> Result<Option<bridge_engine::agents::RepoSelection>, &'static str> {
    use tauri_plugin_dialog::DialogExt;
    if window.label() != "main" {
        return Err("The repo picker is unavailable.");
    }
    let admission = picker
        .0
        .clone()
        .try_lock_owned()
        .map_err(|_| "The repo picker is already open.")?;
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Choose your repo")
        .pick_folder(move |path| {
            // Keep admission with the actual dialog even if its IPC future is dropped.
            let _ = send.send((path, admission));
        });
    let (path, _admission) = receive
        .await
        .map_err(|_| "The repo picker is unavailable. Try again.")?;
    let Some(path) = path else {
        return Ok(None);
    };
    let path = path
        .into_path()
        .map_err(|_| "Choose a local Git working checkout.")?;
    let agents = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || agents.bind_repo(&path).map(Some))
        .await
        .map_err(|_| "The repo could not be selected. Try again.")?
}

#[tauri::command]
async fn agent_select(
    document_id: DocumentId,
    state: tauri::State<'_, Arc<Agents>>,
) -> Result<(), &'static str> {
    let agents = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || agents.select(document_id))
        .await
        .map_err(|_| "The agent selection could not be saved.")?
}
#[tauri::command]
fn agent_creation_root(state: tauri::State<'_, Arc<Agents>>) -> Option<String> {
    state.creation_root()
}
#[tauri::command]
async fn agent_open(
    document_id: DocumentId,
    state: tauri::State<'_, Arc<Agents>>,
) -> Result<AgentPair, &'static str> {
    let agents = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || agents.get(document_id)?.open())
        .await
        .map_err(|_| "The local agent folder is unavailable.")?
}
#[tauri::command]
async fn agent_save(
    document_id: DocumentId,
    content: String,
    expected_source: Option<bridge_runtime_protocol::SnapshotId>,
    state: tauri::State<'_, Arc<Agents>>,
) -> Result<AgentPair, &'static str> {
    let agents = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        agents
            .get(document_id)?
            .save_with_source(content, expected_source)
    })
    .await
    .map_err(|_| "The local agent folder is unavailable.")?
}

#[tauri::command]
async fn agent_reveal(
    document_id: DocumentId,
    state: tauri::State<'_, Arc<Agents>>,
) -> Result<(), &'static str> {
    let agents = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        bridge_engine::agent_reveal::reveal(&agents, document_id)
    })
    .await
    .map_err(|_| "Could not show the agent folder.")?
}

#[tauri::command]
async fn workspace_catalog(
    state: tauri::State<'_, Arc<SetupStore>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::catalog::CatalogReply, bridge_engine::catalog::CatalogError> {
    vm.workspace_catalog(Arc::clone(state.inner())).await
}
#[tauri::command]
async fn cluster_catalog(
    target_id: String,
    provider_id: String,
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<bridge_engine::clusters::catalog::CatalogReply, &'static str> {
    state.catalog(&target_id, &provider_id).await
}
#[derive(serde::Serialize)]
struct ModelReply {
    ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection: Option<ConnectionInfo>,
}
#[derive(serde::Serialize)]
struct ConnectionInfo {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    vendor: Option<bridge_runtime_protocol::ModelVendor>,
    model: String,
    /// Verified GitHub login of a saved Copilot sign-in; omitted when unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<String>,
}
impl From<bridge_engine::setup::ModelSetupState> for ModelReply {
    fn from(state: bridge_engine::setup::ModelSetupState) -> Self {
        let account = state.account;
        Self {
            ready: state.ready,
            connection: state
                .connection
                .filter(|_| state.ready)
                .map(|c| ConnectionInfo {
                    kind: if c.selection.vendor.is_some() {
                        "key"
                    } else {
                        "copilot"
                    },
                    vendor: c.selection.vendor,
                    account: account.filter(|_| c.selection.vendor.is_none()),
                    model: c.selection.model,
                }),
        }
    }
}
#[tauri::command]
async fn setup_connect_model(
    vendor: Option<bridge_runtime_protocol::ModelVendor>,
    model: Option<String>,
    state: tauri::State<'_, Arc<SetupStore>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<ModelReply, SetupError> {
    let model = if let Some(vendor) = vendor {
        vm.connect_saved_key_model(Arc::clone(state.inner()), vendor)
            .await?
    } else {
        vm.connect_model(Arc::clone(state.inner()), model).await?
    };
    Ok(model.into())
}

/// Host-only: checks the GitHub CLI sign-in and the Copilot model with GitHub while
/// the workspace is still on its way. Saves nothing and touches no workspace.
#[tauri::command]
async fn setup_check_model(
    state: tauri::State<'_, Arc<SetupStore>>,
) -> Result<bridge_engine::setup::CopilotCheck, SetupError> {
    Arc::clone(state.inner()).check_copilot_async().await
}

/// Host-only: whether GitHub CLI is installed and names a github.com login, from its own
/// configuration, so the AI card can offer first a route that can work here. Reads no token.
#[tauri::command]
async fn setup_github_cli() -> bridge_engine::runtime::credentials::GithubCliState {
    bridge_engine::runtime::credentials::github_cli_route(
        bridge_engine::local_vm::installs_key_image(),
    )
    .await
}

#[tauri::command]
async fn setup_connect_key(
    vendor: bridge_runtime_protocol::ModelVendor,
    key: String,
    state: tauri::State<'_, Arc<SetupStore>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<ModelReply, SetupError> {
    // Never log arguments; key custody moves straight to the native owned worker.
    Ok(vm
        .connect_key_model(Arc::clone(state.inner()), vendor, key)
        .await?
        .into())
}

#[tauri::command]
async fn setup_reset_model(
    state: tauri::State<'_, Arc<SetupStore>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<ModelReply, SetupError> {
    Ok(vm.reset_model(Arc::clone(state.inner())).await?.into())
}

#[tauri::command]
async fn setup_remove_model(
    state: tauri::State<'_, Arc<SetupStore>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<ModelReply, SetupError> {
    let model = vm.remove_model(Arc::clone(state.inner())).await?;
    Ok(model.into())
}

#[tauri::command]
fn agent_run_status(
    document_id: DocumentId,
    state: tauri::State<'_, Arc<bridge_engine::example_run::ExampleRun>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> bridge_engine::example_run::RunSnapshot {
    state.status_document(vm.inner(), document_id)
}
#[tauri::command]
fn agent_run_cancel(
    document_id: DocumentId,
    state: tauri::State<'_, Arc<bridge_engine::example_run::ExampleRun>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> bridge_engine::example_run::RunSnapshot {
    state.cancel(vm.inner().clone(), document_id)
}
#[tauri::command]
fn agent_run_check_cancellation(
    document_id: DocumentId,
    state: tauri::State<'_, Arc<bridge_engine::example_run::ExampleRun>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> bridge_engine::example_run::RunSnapshot {
    state.check_cancellation(vm.inner().clone(), document_id)
}
#[tauri::command]
async fn agent_run(
    document_id: DocumentId,
    bundled_example: Option<bool>,
    attempt_id: Option<bridge_runtime_protocol::Uuid>,
    setup: tauri::State<'_, Arc<SetupStore>>,
    agents: tauri::State<'_, Arc<Agents>>,
    state: tauri::State<'_, Arc<bridge_engine::example_run::ExampleRun>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::example_run::RunSnapshot, &'static str> {
    if bundled_example == Some(true) {
        if !vm.model_connected() {
            return Err("Connect the AI before running the first agent.");
        }
        let setup = setup.inner().clone();
        let model = tauri::async_runtime::spawn_blocking(move || {
            let binding = setup
                .model_binding_status()
                .map_err(|_| "The AI connection is unavailable.")?;
            if binding.unknown {
                return Err("The AI connection is unavailable.");
            }
            binding
                .connection
                .map(|c| c.selection.model)
                .ok_or("The AI connection is unavailable.")
        })
        .await
        .map_err(|_| "The AI connection is unavailable.")??;
        return state.start_first_test_with_model(
            vm.inner().clone(),
            document_id,
            model,
            attempt_id,
        );
    }
    let folder = document_folder(agents.inner().clone(), document_id).await?;
    Ok(state.start_document(vm.inner().clone(), folder))
}
/// Drafts, runs and reviews the saved job. Status, Stop and the cancellation check
/// use the agent_run commands with the job's id.
#[tauri::command]
async fn job_run_start(
    id: DocumentId,
    prompt: String,
    agents: tauri::State<'_, Arc<Agents>>,
    jobs: tauri::State<'_, Arc<FirstJobStore>>,
    state: tauri::State<'_, Arc<bridge_engine::example_run::ExampleRun>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::example_run::RunSnapshot, &'static str> {
    if !vm.model_connected() {
        return Err("Connect the AI before running the job.");
    }
    let agents = agents.inner().clone();
    let jobs = jobs.inner().clone();
    let state = state.inner().clone();
    let vm = vm.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // A job's id never names an agent. Registry failures cannot prove that.
        if agents
            .list()
            .map_err(|_| "The job is invalid.")?
            .iter()
            .any(|agent| agent.id == id)
        {
            return Err("The job is invalid.");
        }
        jobs.with_saved_job(id, &prompt, |job| {
            state.start_job(
                vm,
                bridge_engine::example_run::JobInput {
                    id,
                    prompt: job.prompt,
                },
            )
        })
        .map_err(|_| "The job is invalid.")?
    })
    .await
    .map_err(|_| "The job could not be started.")?
}

/// Keeps one exact checked first-job result as a Bridge-owned agent pair.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn job_keep(
    id: DocumentId,
    prompt: String,
    result_token: bridge_runtime_protocol::Uuid,
    name: String,
    agents: tauri::State<'_, Arc<Agents>>,
    jobs: tauri::State<'_, Arc<FirstJobStore>>,
    state: tauri::State<'_, Arc<bridge_engine::example_run::ExampleRun>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<DocumentId, &'static str> {
    let agents = agents.inner().clone();
    let jobs = jobs.inner().clone();
    let state = state.inner().clone();
    vm.with_authoring_identity(move |workspace| {
        jobs.with_saved_job(id, &prompt, |job| {
            state.keep_job(&agents, workspace, id, &job.prompt, result_token, &name)
        })
        .map_err(|_| "The saved job is no longer available.")?
    })
    .await
    .map_err(|_| "The job cannot be kept while the workspace is changing. Try again.")?
}

type Clusters<'a> = tauri::State<'a, bridge_engine::clusters::commands::ClusterSession>;
/// The selected place for one command: the local workspace, or the cluster named by the
/// renderer's opaque ids for a target and AI connection already confirmed in this run.
fn chat_channel(
    vm: &Arc<LocalVm>,
    clusters: &bridge_engine::clusters::commands::ClusterSession,
    target_id: Option<String>,
    provider_id: Option<String>,
) -> Result<bridge_engine::chat::Channel, ChatError> {
    match (target_id, provider_id) {
        (None, None) => Ok(bridge_engine::chat::Channel::Local(vm.clone())),
        (Some(target), Some(provider)) => {
            bridge_engine::clusters::chat::channel(clusters, &target, &provider)
                .map(bridge_engine::chat::Channel::Cluster)
        }
        _ => Err(ChatError::Model),
    }
}
/// The selected place's conversation, or an empty one saying why that place can't be read.
fn chat_status(
    owner: &ChatOwner,
    id: DocumentId,
    channel: Result<bridge_engine::chat::Channel, ChatError>,
) -> ChatSnapshot {
    match channel {
        Ok(channel) => owner.status_on(id, &channel),
        Err(error) => ChatOwner::unavailable(id, error),
    }
}
#[derive(serde::Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum HistoryPlace {
    ThisComputer,
    RememberedCluster { key: String },
    ConnectedCluster { target_id: String },
}
impl HistoryPlace {
    fn resolve(
        self,
        clusters: &bridge_engine::clusters::commands::ClusterSession,
    ) -> Option<Place> {
        match self {
            Self::ThisComputer => Some(Place::ThisComputer),
            Self::RememberedCluster { key } => Some(Place::Cluster(key)),
            Self::ConnectedCluster { target_id } => {
                clusters.history_place_key(&target_id).map(Place::Cluster)
            }
        }
    }
}
struct ConversationArchives {
    chat: Arc<ConversationHistory>,
    try_task: Arc<ConversationHistory>,
}
impl ConversationArchives {
    fn select(&self, document_id: Option<DocumentId>) -> (Arc<ConversationHistory>, DocumentId) {
        match document_id {
            Some(id) => (self.try_task.clone(), id),
            None => (self.chat.clone(), navigator::CONVERSATION),
        }
    }
}
#[tauri::command]
async fn conversation_history_read(
    document_id: Option<DocumentId>,
    place: HistoryPlace,
    archives: tauri::State<'_, ConversationArchives>,
    clusters: Clusters<'_>,
) -> Result<Vec<Vec<SavedTurn>>, &'static str> {
    let place = place.resolve(&clusters).ok_or("historyUnavailable")?;
    let (archive, id) = archives.select(document_id);
    tauri::async_runtime::spawn_blocking(move || archive.saved(id, &place))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or("historyUnavailable")
}
#[tauri::command]
async fn conversation_history_clear(
    document_id: Option<DocumentId>,
    place: HistoryPlace,
    archives: tauri::State<'_, ConversationArchives>,
    clusters: Clusters<'_>,
) -> Result<(), &'static str> {
    let place = place.resolve(&clusters).ok_or("historyUnavailable")?;
    let (archive, id) = archives.select(document_id);
    tauri::async_runtime::spawn_blocking(move || archive.clear(id, &place))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or("historyUnavailable")
}
#[tauri::command]
fn agent_chat_status(
    document_id: DocumentId,
    target_id: Option<String>,
    provider_id: Option<String>,
    state: tauri::State<'_, Arc<ChatOwner>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> ChatSnapshot {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id);
    chat_status(&state, document_id, channel)
}
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn agent_chat_send(
    document_id: DocumentId,
    message: String,
    target_id: Option<String>,
    provider_id: Option<String>,
    agents: tauri::State<'_, Arc<Agents>>,
    state: tauri::State<'_, Arc<ChatOwner>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> Result<ChatSnapshot, ChatError> {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id)?;
    let folder = document_folder(agents.inner().clone(), document_id)
        .await
        .map_err(|_| ChatError::Source)?;
    state.send_on(channel, folder, message)
}
#[tauri::command]
fn agent_chat_reconnect(
    document_id: DocumentId,
    target_id: Option<String>,
    provider_id: Option<String>,
    state: tauri::State<'_, Arc<ChatOwner>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> Result<ChatSnapshot, ChatError> {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id)?;
    state.reconnect_on(channel, document_id)
}
#[tauri::command]
fn agent_chat_stop(
    document_id: DocumentId,
    target_id: Option<String>,
    provider_id: Option<String>,
    state: tauri::State<'_, Arc<ChatOwner>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> Result<ChatSnapshot, ChatError> {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id)?;
    state.stop_on(channel, document_id)
}
#[tauri::command]
fn agent_chat_new(
    document_id: DocumentId,
    target_id: Option<String>,
    provider_id: Option<String>,
    state: tauri::State<'_, Arc<ChatOwner>>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> Result<ChatSnapshot, ChatError> {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id)?;
    state.new_conversation_on(&channel, document_id)
}

/// The Navigator's conversation owner, apart from Try a task's so neither command set can
/// read, send to or stop the other's conversation. It also remembers whether the installed
/// workspace image's guest advertised the Navigator's names; a replaced workspace forgets it.
struct NavigatorChat(Arc<ChatOwner>, Arc<std::sync::Mutex<Option<bool>>>);
impl NavigatorChat {
    fn snapshot(
        &self,
        channel: &bridge_engine::chat::Channel,
        chat: ChatSnapshot,
    ) -> NavigatorSnapshot {
        let mut snapshot = navigator::snapshot(&self.0, &channel.place(), chat);
        snapshot.workspace_too_old = matches!(channel, bridge_engine::chat::Channel::Local(_))
            && *self.1.lock().unwrap() == Some(false);
        snapshot
    }
    /// Reads the running guest's advertised capability once per installed image, from the hello
    /// it already sent; nothing is sent to the guest. A busy or stopped workspace is read later.
    async fn observe(&self, vm: &Arc<LocalVm>) {
        if self.1.lock().unwrap().is_some() {
            return;
        }
        if let Ok(seen) = vm.with_client(|_, client| client.navigator_chat()).await {
            *self.1.lock().unwrap() = Some(seen);
        }
    }
}
#[tauri::command]
async fn navigator_status(
    target_id: Option<String>,
    provider_id: Option<String>,
    state: tauri::State<'_, NavigatorChat>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> Result<NavigatorSnapshot, ChatError> {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id);
    if let Ok(local @ bridge_engine::chat::Channel::Local(_)) = &channel {
        state.observe(vm.inner()).await;
        let chat = state.0.status_on(navigator::CONVERSATION, local);
        return Ok(state.snapshot(local, chat));
    }
    let chat = chat_status(&state.0, navigator::CONVERSATION, channel.clone());
    Ok(match channel {
        Ok(channel) => state.snapshot(&channel, chat),
        Err(_) => navigator::NavigatorSnapshot {
            chat,
            thinks_with: None,
            workspace_too_old: false,
        },
    })
}
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn navigator_send(
    message: String,
    target_id: Option<String>,
    provider_id: Option<String>,
    agents: tauri::State<'_, Arc<Agents>>,
    state: tauri::State<'_, NavigatorChat>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> Result<NavigatorSnapshot, ChatError> {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id)?;
    // Only this computer's Navigator is told about this computer's saved agents.
    let saved = if matches!(channel, bridge_engine::chat::Channel::Local(_)) {
        let agents = agents.inner().clone();
        tauri::async_runtime::spawn_blocking(move || navigator::saved_agents(&agents))
            .await
            .map_err(|_| ChatError::Source)?
    } else {
        String::new()
    };
    let owner = state.0.clone();
    owner
        .send_navigator_on(channel.clone(), saved, message)
        .map(|chat| state.snapshot(&channel, chat))
}
#[tauri::command]
fn navigator_reconnect(
    target_id: Option<String>,
    provider_id: Option<String>,
    state: tauri::State<'_, NavigatorChat>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> Result<NavigatorSnapshot, ChatError> {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id)?;
    state
        .0
        .reconnect_on(channel.clone(), navigator::CONVERSATION)
        .map(|chat| state.snapshot(&channel, chat))
}
#[tauri::command]
fn navigator_stop(
    target_id: Option<String>,
    provider_id: Option<String>,
    state: tauri::State<'_, NavigatorChat>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> Result<NavigatorSnapshot, ChatError> {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id)?;
    state
        .0
        .stop_on(channel.clone(), navigator::CONVERSATION)
        .map(|chat| state.snapshot(&channel, chat))
}
#[tauri::command]
fn navigator_new(
    target_id: Option<String>,
    provider_id: Option<String>,
    state: tauri::State<'_, NavigatorChat>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    clusters: Clusters<'_>,
) -> Result<NavigatorSnapshot, ChatError> {
    let channel = chat_channel(vm.inner(), clusters.inner(), target_id, provider_id)?;
    state
        .0
        .new_conversation_on(&channel, navigator::CONVERSATION)
        .map(|chat| state.snapshot(&channel, chat))
}

/// Opens Orka's dashboard for the place in use in its own window, signed in, or says why not.
#[tauri::command]
async fn dashboard_open(
    key: String,
    app: tauri::AppHandle,
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
    dashboards: tauri::State<'_, Arc<dashboard_window::Dashboards>>,
) -> Result<dashboard_window::DashboardReply, ()> {
    Ok(dashboard_window::open(&app, &state, &dashboards, &key).await)
}
#[tauri::command]
fn cluster_places(
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> bridge_engine::clusters::commands::ClusterPlaceSnapshot {
    state.places()
}
#[tauri::command]
async fn cluster_contexts(
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<Vec<bridge_engine::clusters::ContextView>, bridge_engine::clusters::ClusterFailure> {
    state.contexts().await
}
#[tauri::command]
async fn cluster_reload(
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<Vec<bridge_engine::clusters::ContextView>, bridge_engine::clusters::ClusterFailure> {
    state.reload().await
}
#[tauri::command]
async fn cluster_discover(
    context_id: String,
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<Vec<bridge_engine::clusters::TargetView>, bridge_engine::clusters::ClusterFailure> {
    state.discover(&context_id).await
}
#[tauri::command]
async fn cluster_reconnect(
    key: String,
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<bridge_engine::clusters::TargetView, bridge_engine::clusters::ClusterFailure> {
    state.reconnect(&key).await
}
#[tauri::command]
async fn cluster_select(
    key: String,
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<
    bridge_engine::clusters::commands::SelectedCluster,
    bridge_engine::clusters::ClusterFailure,
> {
    state.select(&key).await
}
#[tauri::command]
async fn cluster_forget(
    key: String,
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
    chat: tauri::State<'_, Arc<ChatOwner>>,
    navigator: tauri::State<'_, NavigatorChat>,
) -> Result<(), &'static str> {
    state.forget(&key).await?;
    // Its conversations go too, so none keeps the forgotten access.
    chat.forget_place(&key);
    navigator.0.forget_place(&key);
    Ok(())
}
/// Native-selected only: the renderer never supplies a path, image URL,
/// source identity or restore/removal target beyond an opaque transaction id.
fn upgrade_paths<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf), &'static str> {
    let data = app.path().app_data_dir().map_err(|_| "storage")?;
    let local = app.path().app_local_data_dir().map_err(|_| "storage")?;
    let resources = app.path().resource_dir().map_err(|_| "storage")?;
    Ok((data, local, resources))
}
#[tauri::command]
async fn workspace_upgrade_status<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    refresh: Option<bool>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::workspace_upgrade::UpgradeStatusDto, &'static str> {
    let (data, local, _) = upgrade_paths(&app)?;
    if refresh.unwrap_or(false) {
        vm.refresh_upgrade_status(data, local)
            .await
            .map_err(|_| "The workspace update status could not be refreshed.")
    } else {
        Ok(vm.upgrade_status(data, local).await)
    }
}
#[tauri::command]
async fn workspace_upgrade_replace<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::workspace_upgrade::UpgradeActionReply, &'static str> {
    let (data, local, resources) = upgrade_paths(&app)?;
    let reply = vm
        .replace_workspace(
            data,
            local,
            local_vm::upgrade_target(&resources)
                .map_err(|_| "The workspace update is unavailable.")?,
        )
        .await
        .map_err(|_| "The workspace update could not be started.")?;
    Ok(reply)
}
#[tauri::command]
async fn workspace_upgrade_retry<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    transaction: bridge_runtime_protocol::Uuid,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::workspace_upgrade::UpgradeActionReply, &'static str> {
    let (data, local, resources) = upgrade_paths(&app)?;
    let reply = vm
        .retry_workspace(
            data,
            local,
            local_vm::upgrade_target(&resources)
                .map_err(|_| "The workspace update is unavailable.")?,
            transaction,
        )
        .await
        .map_err(|_| "The workspace update could not be retried.")?;
    Ok(reply)
}
#[tauri::command]
async fn workspace_upgrade_restore<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    transaction: bridge_runtime_protocol::Uuid,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::workspace_upgrade::UpgradeStatusDto, &'static str> {
    let (data, local, _) = upgrade_paths(&app)?;
    let dto = vm
        .restore_workspace(data, local, transaction)
        .await
        .map_err(|_| "The previous workspace could not be restored.")?;
    Ok(dto)
}
#[tauri::command]
async fn workspace_upgrade_transfer<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    transaction: bridge_runtime_protocol::Uuid,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::workspace_upgrade::UpgradeStatusDto, &'static str> {
    let (data, local, _) = upgrade_paths(&app)?;
    vm.transfer_workspace_credential(data, local, transaction)
        .await
        .map_err(|_| "The saved connection could not be reused.")
}
#[tauri::command]
async fn workspace_upgrade_remove<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    transaction: bridge_runtime_protocol::Uuid,
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::workspace_upgrade::UpgradeStatusDto, &'static str> {
    let (data, local, _) = upgrade_paths(&app)?;
    vm.remove_workspace_credential(data, local, transaction)
        .await
        .map_err(|_| "The saved connection could not be removed.")
}
/// Start a fresh workspace. The renderer supplies nothing: paths, the workspace and the saved
/// AI connection are all native-selected. A refusal is a state in the reply, not an error.
#[tauri::command]
async fn workspace_fresh_start<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    vm: tauri::State<'_, Arc<LocalVm>>,
    store: tauri::State<'_, Arc<SetupStore>>,
) -> Result<bridge_engine::workspace_fresh::FreshStatusDto, &'static str> {
    let (data, local, _) = upgrade_paths(&app)?;
    Ok(vm
        .start_fresh_workspace(data, local, store.inner().clone())
        .await)
}
#[tauri::command]
async fn workspace_upgrade_cancel(
    vm: tauri::State<'_, Arc<LocalVm>>,
) -> Result<bridge_engine::workspace_upgrade::UpgradeCancelOutcome, &'static str> {
    vm.cancel_workspace_upgrade()
        .await
        .map_err(|_| "The workspace update could not be cancelled.")
}
#[tauri::command]
async fn cluster_service_accounts(
    target_id: String,
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<bridge_engine::clusters::ServiceAccountsView, bridge_engine::clusters::ClusterFailure> {
    state.service_accounts(&target_id).await
}
#[tauri::command]
async fn cluster_service_account_preview(
    target_id: String,
    sa_name: String,
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<bridge_engine::clusters::ServiceAccountPreview, bridge_engine::clusters::ClusterFailure>
{
    state.service_account_preview(&target_id, &sa_name).await
}
#[tauri::command]
async fn cluster_use(
    target_id: String,
    sa_name: Option<String>,
    state: tauri::State<'_, bridge_engine::clusters::commands::ClusterSession>,
) -> Result<bridge_engine::clusters::commands::AccessView, &'static str> {
    Ok(state.use_target(&target_id, sa_name).await)
}

#[tauri::command]
async fn send_preflight(
    document_id: DocumentId,
    target_id: String,
    provider_id: String,
    agents: tauri::State<'_, Arc<Agents>>,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<bridge_engine::send::SendCheck, &'static str> {
    let folder = document_folder(agents.inner().clone(), document_id).await?;
    Ok(state
        .preflight_document(folder, &target_id, &provider_id)
        .await)
}
#[tauri::command]
async fn send_start(
    document_id: DocumentId,
    target_id: String,
    provider_id: String,
    expected_source: bridge_runtime_protocol::SnapshotId,
    separate_agent: Option<bool>,
    agents: tauri::State<'_, Arc<Agents>>,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<SendStatus, &'static str> {
    let folder = document_folder(agents.inner().clone(), document_id).await?;
    Ok(state
        .start_document_separate(
            folder,
            &target_id,
            &provider_id,
            expected_source,
            separate_agent.unwrap_or(false),
        )
        .await)
}
#[tauri::command]
fn send_status(document_id: DocumentId, state: tauri::State<'_, Arc<SendOwner>>) -> SendStatus {
    state.status_document(document_id)
}
#[tauri::command]
async fn send_history(
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<Vec<bridge_engine::send_summary::AttemptSummary>, &'static str> {
    let owner = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || owner.history())
        .await
        .map_err(|_| "Saved Send summaries could not be read.")?
        .map_err(|_| {
            "Saved Send summaries could not be read. They are unavailable, not passing results."
        })
}
#[tauri::command]
async fn send_history_details(
    send_id: String,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<bridge_engine::send_summary::DetailView, &'static str> {
    let owner = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || owner.history_details(&send_id))
        .await
        .map_err(|_| "storage")?
}
#[tauri::command]
async fn send_history_remove(
    send_id: String,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<bridge_engine::send_summary::DetailView, &'static str> {
    state.history_remove(&send_id).await
}
#[tauri::command]
async fn send_history_check(
    send_id: String,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<bridge_engine::send_summary::DetailView, &'static str> {
    state.inner().history_check(&send_id).await
}
#[tauri::command]
async fn send_agent_focus(
    send_id: String,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<bridge_engine::send::AgentFocus, &'static str> {
    let owner = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || owner.agent_focus(&send_id))
        .await
        .map_err(|_| "storage")?
}
#[tauri::command]
async fn send_agent_check(
    send_id: String,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<bridge_engine::send::AgentCheck, &'static str> {
    state.inner().agent_check(&send_id).await
}
#[tauri::command]
fn send_cancel(
    document_id: DocumentId,
    send_id: String,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<SendStatus, &'static str> {
    state.cancel_document(document_id, &send_id)
}
#[tauri::command]
async fn send_history_cancel(
    send_id: String,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<bridge_engine::send_summary::DetailView, &'static str> {
    state.inner().history_cancel(&send_id).await
}
#[tauri::command]
async fn send_stop(
    document_id: DocumentId,
    send_id: String,
    state: tauri::State<'_, Arc<SendOwner>>,
) -> Result<SendStatus, &'static str> {
    state.stop_document(document_id, &send_id).await
}

#[cfg(debug_assertions)]
fn startup_marker(event: impl std::fmt::Display) {
    use std::io::Write;
    use std::sync::OnceLock;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed().as_millis();
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    // Keep the existing readiness prefix. Sample at production, not when the
    // harness reads redirected stderr; a failed diagnostic write must not panic.
    let _ = writeln!(
        std::io::stderr().lock(),
        "bridge-startup: {event} epoch_ms={epoch} elapsed_ms={elapsed} pid={}",
        std::process::id()
    );
}

fn main() {
    // Distinguish a native WebView startup stall from a frontend/navigation failure in debug walks.
    #[cfg(debug_assertions)]
    startup_marker("main");
    let shutdown = Arc::new(TerminalShutdown::default());
    tauri::Builder::default()
        .on_page_load(|_, load| {
            #[cfg(debug_assertions)]
            startup_marker(format_args!("page {:?}", load.event()));
            #[cfg(not(debug_assertions))]
            let _ = load;
        })
        .manage(shutdown.clone())
        .manage(RepoPicker::default())
        .manage(Arc::new(dashboard_window::Dashboards::default()))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            lifecycle::show(app)
        }))
        .setup(move |app| {
            #[cfg(debug_assertions)]
            startup_marker("setup");
            let store = Arc::new(SetupStore::with_upgrade_root(
                app.path().app_data_dir().ok(),
                app.path().app_local_data_dir().ok(),
            ));
            // An interrupted fresh workspace finishes, or is undone, before anything opens one.
            let fresh = match (app.path().app_data_dir(), app.path().app_local_data_dir()) {
                (Ok(data), Ok(local)) => bridge_engine::workspace_fresh::recover_startup(
                    &data,
                    &local,
                    &store,
                    &bridge_engine::runtime::credential_store::OsCredentialStore,
                ),
                _ => Ok(None),
            };
            // A first install that never finished starts again from scratch, as a fresh
            // workspace would: nothing else can open it.
            let (fresh, discarded) = match (
                fresh,
                app.path().app_data_dir(),
                app.path().app_local_data_dir(),
            ) {
                (Ok(status), Ok(data), Ok(local))
                    if status.as_ref().is_none_or(|status| !status.blocks_launch()) =>
                {
                    match bridge_engine::workspace_fresh::discard_unfinished_install(
                        &data,
                        &local,
                        &store,
                        &bridge_engine::runtime::credential_store::OsCredentialStore,
                    ) {
                        Ok(cleaning) => (Ok(status), cleaning),
                        Err(unfinished) => (Ok(Some(unfinished)), false),
                    }
                }
                (fresh, _, _) => (fresh, false),
            };
            let recovery = match (app.path().app_data_dir(), app.path().app_local_data_dir()) {
                (Ok(data), Ok(local)) => {
                    bridge_engine::workspace_upgrade::recover_startup(&data, &local)
                }
                _ => Err(bridge_engine::runtime::types::RuntimeError::Unavailable),
            };
            let vm = local_vm::configured(
                app.path().resource_dir().ok(),
                app.path().app_data_dir().ok(),
                app.path().app_local_data_dir().ok(),
            );
            // A settled fresh workspace never blocks a launch; an unfinished one keeps the
            // workspace stopped and says what Bridge found (seed_fresh blocks it).
            let vm = if recovery.is_ok() && fresh.is_ok() {
                vm
            } else {
                vm.for_recovery()
            };
            let fresh_cleanup = match fresh {
                Ok(Some(dto)) => {
                    let cleaning = matches!(
                        dto,
                        bridge_engine::workspace_fresh::FreshStatusDto::Replaced {
                            cleaning: true,
                            ..
                        }
                    );
                    vm.seed_fresh(dto);
                    cleaning
                }
                _ => false,
            } || discarded;
            vm.set_workspace_replaced(recovery.as_ref().copied().unwrap_or(true));
            if let (Ok(data), Ok(local)) =
                (app.path().app_data_dir(), app.path().app_local_data_dir())
            {
                vm.seed_upgrade_status(&data, &local);
                vm.set_fresh_root(data, local);
            }
            #[cfg(debug_assertions)]
            startup_marker("local VM configured");
            app.manage(if vm.status() == LocalVmStatus::NotIntegrated {
                EngineState::configured()
            } else {
                EngineState::with_transport(vm.clone())
            });
            app.manage(store.clone());
            app.manage(vm.clone());
            app.manage(Arc::new(FirstJobStore::new(
                app.path().app_local_data_dir().ok(),
            )));
            let history_dir = app.path().app_local_data_dir().ok();
            let archives = ConversationArchives {
                chat: Arc::new(ConversationHistory::new(history_dir.clone(), Surface::Chat)),
                try_task: Arc::new(ConversationHistory::new(history_dir, Surface::TryTask)),
            };
            let runtime = tauri::async_runtime::handle().inner().clone();
            let chat = ChatOwner::with_history(runtime.clone(), Some(archives.try_task.clone()));
            app.manage(chat.clone());
            let nav = ChatOwner::with_history(runtime, Some(archives.chat.clone()));
            app.manage(archives);
            let image_offers_navigator = Arc::new(std::sync::Mutex::new(None));
            app.manage(NavigatorChat(nav.clone(), image_offers_navigator.clone()));
            let session = bridge_engine::clusters::commands::ClusterSession::with_storage(
                app.path().app_local_data_dir().ok(),
            );
            app.manage(session.clone());
            let agents = Agents::new(app.path().home_dir().ok(), app.path().app_data_dir().ok());
            let folder = agents.sample();
            app.manage(Arc::new(agents));
            app.manage(SendOwner::with_history_root(
                folder.clone(),
                session,
                app.path().app_local_data_dir().ok(),
            ));
            let run = bridge_engine::example_run::ExampleRun::with_history_root(
                tauri::async_runtime::handle().inner().clone(),
                bridge_engine::local_vm::MODEL_IMAGE_AVAILABLE,
                folder,
                app.path().app_local_data_dir().ok(),
            );
            app.manage(run.clone());
            let (chat, nav, run) = (
                Arc::downgrade(&chat),
                Arc::downgrade(&nav),
                Arc::downgrade(&run),
            );
            vm.on_workspace_replaced(Arc::new(move || {
                if let Some(chat) = chat.upgrade() {
                    chat.retire_for_workspace_replacement();
                }
                if let Some(nav) = nav.upgrade() {
                    nav.retire_for_workspace_replacement();
                }
                *image_offers_navigator.lock().unwrap() = None;
                if let Some(run) = run.upgrade() {
                    run.retire_for_workspace_replacement();
                }
            }));
            #[cfg(debug_assertions)]
            startup_marker("installing lifecycle");
            lifecycle::install(
                app.handle(),
                shutdown.clone(),
                vm.status() != LocalVmStatus::NotIntegrated,
            )?;
            #[cfg(debug_assertions)]
            startup_marker("ready");
            let paths = (app.path().app_data_dir(), app.path().app_local_data_dir());
            tauri::async_runtime::spawn(async move {
                if let (true, Ok(data), Ok(local)) = (fresh_cleanup, paths.0, paths.1) {
                    vm.clean_fresh_workspace(data, local);
                }
                if local_vm::resume_selected(store, &vm).await.is_err() {
                    eprintln!("The saved setup choice could not be read.");
                }
            });
            Ok(())
        })
        .invoke_handler(with_app_commands!(app_handler))
        .build(tauri::generate_context!())
        .expect("error while building Bridge")
        .run(|app, event| {
            if app.state::<Arc<TerminalShutdown>>().completed() {
                return;
            }
            let requested = match event {
                tauri::RunEvent::WindowEvent {
                    label,
                    event: tauri::WindowEvent::CloseRequested { api, .. },
                    ..
                } if label == "main" => {
                    api.prevent_close();
                    if app.state::<lifecycle::HideOnClose>().0 {
                        lifecycle::hide(app);
                        return;
                    }
                    true
                }
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen { .. } => {
                    lifecycle::show(app);
                    false
                }
                tauri::RunEvent::ExitRequested { api, .. } => {
                    api.prevent_exit();
                    true
                }
                _ => false,
            };
            if !requested {
                return;
            }
            lifecycle::stop(app);
        });
}

#[cfg(test)]
mod upgrade_ipc_tests {
    use super::*;
    use serde_json::{json, Value};
    use tauri::test::{get_ipc_response, mock_builder, MockRuntime, INVOKE_KEY};

    fn invoke(
        window: &tauri::WebviewWindow<MockRuntime>,
        command: &str,
        body: Value,
    ) -> Result<tauri::ipc::InvokeResponseBody, Value> {
        get_ipc_response(
            window,
            tauri::webview::InvokeRequest {
                cmd: command.into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: tauri::ipc::InvokeBody::Json(body),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            },
        )
    }

    #[test]
    fn setup_snapshot_surfaces_an_unreadable_job_without_claiming_it_is_absent() {
        let data = tempfile::tempdir().unwrap();
        let snapshot = SetupStore::new(Some(data.path().to_owned()))
            .status()
            .unwrap();
        let token = bridge_runtime_protocol::Uuid::new_v4();
        let value = serde_json::to_value(attach_first_job_status(
            snapshot,
            FirstJobStatus::Unreadable { token },
        ))
        .unwrap();

        assert_eq!(value["firstJobUnreadable"], json!(token));
        assert!(value.get("firstJob").is_none());
    }

    fn upgrade_app(native: &std::path::Path, vm: Arc<LocalVm>) -> tauri::App<MockRuntime> {
        // Tauri's macOS resolver canonicalizes deps/../Resources for Cargo test
        // binaries; app-directory overrides do not override bundled resources.
        #[cfg(target_os = "macos")]
        {
            let exe = tauri::utils::platform::current_exe().unwrap();
            std::fs::create_dir_all(exe.parent().unwrap().join("../Resources")).unwrap();
        }
        let mut context: tauri::Context<MockRuntime> = tauri::generate_context!();
        context.config_mut().app.app_directories_override = Some(
            tauri::utils::config::AppDirectoriesOverride::Root(native.to_owned()),
        );
        mock_builder()
            .manage(vm)
            .invoke_handler(tauri::generate_handler![
                workspace_upgrade_status,
                workspace_upgrade_replace,
                workspace_upgrade_retry,
                workspace_upgrade_restore,
                workspace_upgrade_transfer,
                workspace_upgrade_remove,
                workspace_upgrade_cancel
            ])
            .build(context)
            .unwrap()
    }

    #[test]
    fn decoded_status_uses_cache_unless_refresh_is_true_and_propagates_owner_errors() {
        let native = tempfile::tempdir().unwrap();
        let vm = LocalVm::unavailable();
        let app = upgrade_app(native.path(), vm.clone());
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let initial = invoke(&window, "workspace_upgrade_status", json!({}))
            .unwrap()
            .deserialize::<Value>()
            .unwrap();
        assert_eq!(initial["state"], "conflict");
        assert_eq!(initial["error"], "unknown");
        assert_eq!(initial["canCancel"], false);
        assert_eq!(initial.as_object().unwrap().len(), 14);
        assert_eq!(
            invoke(
                &window,
                "workspace_upgrade_status",
                json!({"refresh": false})
            )
            .unwrap()
            .deserialize::<Value>()
            .unwrap(),
            initial
        );
        assert_eq!(std::fs::read_dir(native.path()).unwrap().count(), 0);
        let empty = json!({
            "state": "none", "transaction": null, "createdAt": null,
            "sourceReleases": [], "targetRelease": null, "retainedAllocatedBytes": null,
            "additionalBytes": null, "credential": "absent", "busy": false,
            "error": null, "repeated": false, "canReplace": false,
            "canRestore": false, "canCancel": false
        });
        assert_eq!(
            invoke(
                &window,
                "workspace_upgrade_status",
                json!({"refresh": true})
            )
            .unwrap()
            .deserialize::<Value>()
            .unwrap(),
            empty
        );
        // A real native owner lock must not affect cached observation. Explicit
        // refresh must reject Busy, not turn that failure into cached success.
        let store = native.path().join("workspace-upgrades-v1");
        std::fs::create_dir(&store).unwrap();
        let owner = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(store.join("owner.lock"))
            .unwrap();
        owner.try_lock().unwrap();
        for body in [
            json!({}),
            json!({"refresh": false}),
            json!({"refresh": null}),
        ] {
            assert_eq!(
                invoke(&window, "workspace_upgrade_status", body)
                    .unwrap()
                    .deserialize::<Value>()
                    .unwrap(),
                empty
            );
        }
        for refresh in [json!("true"), json!(1), json!({}), json!([])] {
            let error = invoke(
                &window,
                "workspace_upgrade_status",
                json!({"refresh": refresh}),
            )
            .unwrap_err();
            assert!(error
                .as_str()
                .unwrap()
                .starts_with("invalid args `refresh`"));
        }
        assert_eq!(
            invoke(
                &window,
                "workspace_upgrade_status",
                json!({"refresh": true})
            )
            .unwrap_err(),
            json!("The workspace update status could not be refreshed.")
        );
        assert!(vm.workspace_replaced());
        assert_eq!(
            invoke(&window, "workspace_upgrade_status", json!({}))
                .unwrap()
                .deserialize::<Value>()
                .unwrap(),
            empty
        );
        drop(owner);
        std::fs::remove_file(store.join("owner.lock")).unwrap();
        std::fs::remove_dir(&store).unwrap();
        std::fs::write(&store, b"not a directory").unwrap();
        assert_eq!(
            invoke(
                &window,
                "workspace_upgrade_status",
                json!({"refresh": true})
            )
            .unwrap_err(),
            json!("The workspace update status could not be refreshed.")
        );
        let failed = invoke(&window, "workspace_upgrade_status", json!({}))
            .unwrap()
            .deserialize::<Value>()
            .unwrap();
        assert_eq!(failed["state"], "conflict");
        assert!(failed["error"].is_string());
        assert_eq!(failed["canCancel"], false);
        assert_eq!(std::fs::read(store).unwrap(), b"not a directory");
        assert_eq!(vm.status(), LocalVmStatus::NotIntegrated);
    }

    #[test]
    fn decoded_cancel_returns_bare_not_cancellable_without_touching_storage_or_authoring() {
        let native = tempfile::tempdir().unwrap();
        let store = native.path().join("workspace-upgrades-v1");
        std::fs::write(&store, b"not a directory").unwrap();
        let vm = LocalVm::unavailable();
        let lease = vm.try_authoring().unwrap();
        let app = upgrade_app(native.path(), vm.clone());
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let result = invoke(
            &window,
            "workspace_upgrade_cancel",
            json!({"data": "../renderer", "local": "../renderer", "slot": "bypass"}),
        )
        .unwrap()
        .deserialize::<Value>()
        .unwrap();
        assert_eq!(result, json!("notCancellable"));
        assert!(vm.authoring_current(&lease));
        assert!(!vm.workspace_replaced());
        assert_eq!(vm.status(), LocalVmStatus::NotIntegrated);
        assert_eq!(std::fs::read(store).unwrap(), b"not a directory");
        assert_eq!(std::fs::read_dir(native.path()).unwrap().count(), 1);
    }

    #[test]
    fn forward_and_cancel_commands_retain_native_owner_reply_types() {
        fn forward_reply(
            _: impl std::future::Future<
                Output = Result<bridge_engine::workspace_upgrade::UpgradeActionReply, &'static str>,
            >,
        ) {
        }
        fn cancel_reply(
            _: impl std::future::Future<
                Output = Result<
                    bridge_engine::workspace_upgrade::UpgradeCancelOutcome,
                    &'static str,
                >,
            >,
        ) {
        }
        let native = tempfile::tempdir().unwrap();
        let app = upgrade_app(native.path(), LocalVm::unavailable());
        // Compile the actual adapters against owner replies, without starting
        // replacement or introducing a test-only image/factory implementation.
        forward_reply(workspace_upgrade_replace(app.handle().clone(), app.state()));
        forward_reply(workspace_upgrade_retry(
            app.handle().clone(),
            bridge_runtime_protocol::Uuid::new_v4(),
            app.state(),
        ));
        cancel_reply(workspace_upgrade_cancel(app.state()));
    }

    #[test]
    fn decoded_upgrade_actions_reject_missing_malformed_nil_and_foreign_transactions() {
        let root = tempfile::tempdir().unwrap();
        let native = root.path().join("native");
        let renderer = root.path().join("renderer");
        std::fs::create_dir(&native).unwrap();
        std::fs::create_dir(&renderer).unwrap();
        let sentinel = renderer.join("keep");
        std::fs::write(&sentinel, b"untouched").unwrap();
        let vm = LocalVm::unavailable();
        let lease = vm.try_authoring().unwrap();
        let app = upgrade_app(&native, vm.clone());
        let (data, local, _) = upgrade_paths(app.handle())
            .expect("IPC fixture must resolve native data, local data and resource paths");
        assert_eq!(data, native);
        assert_eq!(local, native);
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        for (command, rejected) in [
            (
                "workspace_upgrade_restore",
                "The previous workspace could not be restored.",
            ),
            (
                "workspace_upgrade_transfer",
                "The saved connection could not be reused.",
            ),
            (
                "workspace_upgrade_remove",
                "The saved connection could not be removed.",
            ),
        ] {
            // These are actual decoded requests to production commands, not facade calls.
            for transaction in [
                "00000000-0000-0000-0000-000000000000",
                "00000000-0000-0000-0000-00000000007b",
            ] {
                let error = invoke(
                    &window,
                    command,
                    json!({
                        "transaction": transaction,
                        "data": renderer,
                        "local": renderer,
                        "path": sentinel,
                        "slot": "00000000-0000-0000-0000-00000000007b",
                        "sourceId": "renderer-cannot-select-a-source",
                        "url": "https://example.invalid/image"
                    }),
                )
                .unwrap_err();
                assert_eq!(error, json!(rejected));
                assert!(vm.authoring_current(&lease));
                assert_eq!(vm.status(), LocalVmStatus::NotIntegrated);
                assert!(!vm.workspace_replaced());
            }
        }
        for command in [
            "workspace_upgrade_retry",
            "workspace_upgrade_restore",
            "workspace_upgrade_transfer",
            "workspace_upgrade_remove",
        ] {
            for body in [
                json!({"path": sentinel, "sourceId": "bypass"}),
                json!({"transaction": "../renderer/keep"}),
                json!({"transaction": 7}),
                json!({"transaction": null}),
            ] {
                let error = invoke(&window, command, body).unwrap_err();
                assert!(error
                    .as_str()
                    .unwrap()
                    .starts_with("invalid args `transaction`"));
            }
        }
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"untouched");
        assert_eq!(std::fs::read_dir(&native).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&renderer).unwrap().count(), 1);
    }
}
