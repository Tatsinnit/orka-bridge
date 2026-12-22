//! Read-only Sessions for confirmed cluster places. Orka lists Sessions newest created first and
//! hides gateway (channel) Sessions (orka-agents/orka#1183). A listed Session names no Agent
//! or initiator (orka-agents/orka#1182), so the Agent is shown only while a Task runs in it,
//! from that Task's `agentRef`.
#[path = "sessions_local.rs"]
pub mod local;
#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;
use crate::clusters::{commands::ClusterSession, ClusterError, OrkaItem, RemoteAccess};
use crate::overview_activity::{
    read_on, superseded, valid_task, within, PLACES_AT_ONCE, READ_LIMIT,
};
use serde::Serialize;
use serde_json::Value;
use std::{collections::VecDeque, sync::Arc};
use tokio::time::Instant;

/// Sessions shown per place, newest first.
pub const SHOWN: usize = 50;
/// Sessions read per place before the list is reported as partial.
pub const MAX_SESSIONS: usize = 100;
/// Running Tasks read per place to name their Agents.
pub const MAX_AGENT_READS: usize = 10;
/// Time all of one place's Agent reads may take together.
const AGENT_READS_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
/// Transcript messages kept, the latest ones, before the transcript is reported as partial.
pub const MAX_MESSAGES: usize = 200;
/// Characters of each message's text kept.
pub const MESSAGE_TEXT: usize = 16 * 1024;
/// Tool names kept for each message.
pub const MESSAGE_TOOLS: usize = 32;
const GATEWAY: &str = "gateway";

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub name: String,
    /// Orka's `sessionType`, such as `chat`; absent when Orka records none.
    pub session_type: Option<String>,
    pub message_count: u64,
    pub created_at: u64,
    pub updated_at: u64,
    /// The Task running in this Session now, if any.
    pub active_task: Option<String>,
    /// The running Task's Agent; absent when nothing runs or it could not be read.
    pub agent: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionList {
    pub entries: Vec<Session>,
    /// False when more Sessions exist than one read takes, so older ones are missing.
    pub complete: bool,
    /// Sessions left out because their ID can't be put in a request path (see `valid_session`).
    pub unsupported: usize,
}
/// One row of Orka's Session list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Listed {
    Shown(Session),
    /// A gateway (channel) Session, which Overview doesn't list.
    Gateway,
    /// A Session whose ID Bridge can't request. Orka keeps a caller's chat `sessionId` as is, so
    /// an ID need not be object-like; such a Session is left out, not the whole list.
    Unsupported,
}
fn text(value: &Value, max: usize) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= max)
        .map(str::to_owned)
}
fn millis(value: &Value) -> Option<u64> {
    let stamp: k8s_openapi::jiff::Timestamp = value.as_str()?.parse().ok()?;
    u64::try_from(stamp.as_millisecond()).ok()
}
/// When a listed or read Session was created, in milliseconds.
pub(crate) fn created(value: &Value) -> Option<u64> {
    millis(&value["createdAt"])
}
/// A Session name Bridge will put in a request path: Orka's names are object-like.
pub fn valid_session(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
/// One listed Session. Identity and times are required.
pub(crate) fn session(value: &Value, namespace: &str) -> Result<Listed, ClusterError> {
    let bad = ClusterError::Unavailable;
    // Skip gateway Sessions first: their channel-derived names need not be object-like.
    if value["sessionType"].as_str() == Some(GATEWAY) {
        return Ok(Listed::Gateway);
    }
    if value["namespace"].as_str() != Some(namespace) {
        return Err(bad);
    }
    let name = value["name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .ok_or(bad)?;
    if !valid_session(name) {
        return Ok(Listed::Unsupported);
    }
    let name = name.to_owned();
    let session_type = text(&value["sessionType"], 32)
        .filter(|t| t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    Ok(Listed::Shown(Session {
        message_count: value["messageCount"].as_u64().ok_or(bad)?,
        created_at: created(value).ok_or(bad)?,
        updated_at: millis(&value["updatedAt"]).ok_or(bad)?,
        active_task: text(&value["activeTask"], 253).filter(|t| valid_task(t)),
        agent: None,
        session_type,
        name,
    }))
}
/// Newest first by last update, then by name for a stable order.
pub(crate) fn newest(mut entries: Vec<Session>, complete: bool, unsupported: usize) -> SessionList {
    entries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.name.cmp(&b.name)));
    let complete = complete && entries.len() <= SHOWN;
    entries.truncate(SHOWN);
    SessionList {
        entries,
        complete,
        unsupported,
    }
}
/// What a read of a Session's active Task shows, when the reply is that Task in the watched
/// namespace and refers to the Session.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ActiveTask {
    /// The Task has finished; the Session's lock is stale, so nothing runs in it.
    Ended,
    /// The Task has not finished; its Agent, if it names one.
    Running(Option<String>),
}
/// A Task under the name that refers to another Session, or to none, is not this Session's run.
pub(crate) fn active_task(
    value: &Value,
    namespace: &str,
    task: &str,
    session: &str,
) -> Option<ActiveTask> {
    let metadata = &value["metadata"];
    if metadata["name"].as_str() != Some(task)
        || metadata["namespace"].as_str() != Some(namespace)
        || value["spec"]["sessionRef"]["name"].as_str() != Some(session)
    {
        return None;
    }
    if matches!(
        value["status"]["phase"].as_str(),
        Some("Succeeded" | "Failed" | "Cancelled")
    ) {
        return Some(ActiveTask::Ended);
    }
    Some(ActiveTask::Running(text(
        &value["spec"]["agentRef"]["name"],
        253,
    )))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// Orka's role, such as `user`, `assistant`, `tool` or `system`.
    pub role: String,
    pub text: String,
    /// The text was longer than Bridge shows and was cut, the content wasn't text and is left out,
    /// or the message called more tools than are named.
    pub cut: bool,
    /// Names of the tools an assistant message called, the first `MESSAGE_TOOLS` of them.
    pub tools: Vec<String>,
    pub at: Option<u64>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedTranscript {
    pub messages: Vec<Message>,
    pub complete: bool,
}
fn bounded(text: &str) -> (String, bool) {
    if text.len() <= MESSAGE_TEXT {
        return (text.to_owned(), false);
    }
    let mut end = MESSAGE_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}
/// The first `MESSAGE_TOOLS` tool names a message's calls carry, and whether any were left out.
fn tool_names(calls: &Value) -> (Vec<String>, bool) {
    let mut names = calls
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| text(&c["name"], 256).or_else(|| text(&c["function"]["name"], 256)));
    let kept: Vec<String> = names.by_ref().take(MESSAGE_TOOLS).collect();
    (kept, names.next().is_some())
}
/// A Session reply's transcript. The reply must be the requested Session in the namespace.
/// Lines that do not parse are left out and make the transcript partial. Only the latest
/// `MAX_MESSAGES` messages are kept while reading, so a long transcript never holds more.
pub(crate) fn transcript(
    value: &Value,
    namespace: &str,
    name: &str,
) -> Result<ParsedTranscript, ClusterError> {
    let bad = ClusterError::Unavailable;
    if value["name"].as_str() != Some(name) || value["namespace"].as_str() != Some(namespace) {
        return Err(bad);
    }
    let raw = match &value["transcript"] {
        Value::Null => "",
        Value::String(s) => s.as_str(),
        _ => return Err(bad),
    };
    let mut messages = VecDeque::with_capacity(MAX_MESSAGES);
    let mut complete = true;
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            complete = false;
            continue;
        };
        let Some(role) = text(&message["role"], 32) else {
            complete = false;
            continue;
        };
        // Structured (non-text) content is left out and marked cut, as the guest does.
        let (text, cut) = match &message["content"] {
            Value::String(content) => bounded(content),
            Value::Null => (String::new(), false),
            _ => (String::new(), true),
        };
        let (tools, more_tools) = tool_names(&message["toolCalls"]);
        // A guest projection cuts long text itself and says so.
        let cut = cut || message["cut"] == true;
        if messages.len() == MAX_MESSAGES {
            messages.pop_front();
            complete = false;
        }
        messages.push_back(Message {
            role,
            text,
            cut: cut || more_tools,
            tools,
            at: millis(&message["ts"]),
        });
    }
    // A guest projection that left older lines out says so.
    if value["transcriptCut"] == true {
        complete = false;
    }
    Ok(ParsedTranscript {
        messages: messages.into(),
        complete,
    })
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceSessions {
    pub key: String,
    /// `complete`, `partial` (more Sessions than one read takes), `denied`, `unavailable`,
    /// `revoked` (Reload or a new connection removed this session's access), or `disconnected`
    /// (no confirmed access this session, or the last read failed).
    pub state: &'static str,
    pub observed_at: Option<u64>,
    pub entries: Vec<Session>,
    /// The place's connection revision; earlier Sessions are only shown again under the same one.
    pub connection: Option<u64>,
    /// Sessions this read left out because Bridge can't request their IDs.
    pub unsupported: usize,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sessions {
    pub places: Vec<PlaceSessions>,
}
/// The place's Sessions, with the Agent of each running Task, from one access.
async fn list(access: Arc<RemoteAccess>) -> Result<SessionList, ClusterError> {
    let mut list = access.sessions().await?;
    let namespace = access.binding().watched_namespace.clone();
    // Name the Agent only for running Tasks, within one shared budget; a failed or late read
    // leaves the Task shown without an Agent.
    let _ = tokio::time::timeout(AGENT_READS_LIMIT, async {
        for entry in list
            .entries
            .iter_mut()
            .filter(|e| e.active_task.is_some())
            .take(MAX_AGENT_READS)
        {
            let task = entry.active_task.clone().unwrap();
            let Ok(value) = access.item(OrkaItem::Task, &task).await else {
                continue;
            };
            match active_task(&value, &namespace, &task, &entry.name) {
                Some(ActiveTask::Ended) => entry.active_task = None,
                Some(ActiveTask::Running(agent)) => entry.agent = agent,
                None => {}
            }
        }
    })
    .await;
    Ok(list)
}
fn unread(key: String, state: &'static str, connection: Option<u64>) -> PlaceSessions {
    PlaceSessions {
        key,
        state,
        observed_at: None,
        entries: Vec::new(),
        connection,
        unsupported: 0,
    }
}
async fn place(session: &ClusterSession, key: String) -> PlaceSessions {
    let (connection, read) = read_on(session, &key, list).await;
    match read {
        Ok(list) => PlaceSessions {
            key,
            state: if list.complete { "complete" } else { "partial" },
            observed_at: Some(crate::overview::now()),
            entries: list.entries,
            connection,
            unsupported: list.unsupported,
        },
        Err(state) => unread(key, state, connection),
    }
}
/// Every place's Sessions, a few places at a time within one limit for the whole read, as
/// Activity reads them.
pub async fn read(session: &ClusterSession) -> Sessions {
    let deadline = Instant::now() + READ_LIMIT;
    let keys: Vec<String> = session
        .places()
        .places
        .into_iter()
        .map(|place| place.key)
        .collect();
    let reads = keys.iter().map(|key| place(session, key.clone())).collect();
    let read = within(PLACES_AT_ONCE, deadline, reads).await;
    // A place not read within the limit is unavailable, so one slow cluster cannot hold back
    // the others' Sessions.
    let mut places: Vec<PlaceSessions> = keys
        .into_iter()
        .zip(read)
        .map(|(key, view)| {
            view.unwrap_or_else(|| {
                let connection = session.activity_connection(&key).0;
                unread(key, "unavailable", connection)
            })
        })
        .collect();
    // Places finish at different times, so recheck each before answering.
    recheck(session, &mut places);
    Sessions { places }
}
/// Run just before answering: a place reloaded, reconnected or refused since it was read must not
/// report its old Sessions.
pub(crate) fn recheck(session: &ClusterSession, places: &mut [PlaceSessions]) {
    for view in places {
        if let Some(state) = superseded(session, &view.key, view.connection) {
            view.state = state;
            view.observed_at = None;
            view.entries.clear();
            view.unsupported = 0;
            view.connection = session.activity_connection(&view.key).0;
        }
    }
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    /// `complete`, `partial`, `denied`, `unavailable`, `revoked`, `disconnected`, or `replaced`
    /// (the Session was removed, or its name now belongs to one created at another time).
    pub state: &'static str,
    pub messages: Vec<Message>,
}
/// The transcript of the Session named `name` that was created at `created_at`, as listed on
/// the place's connection revision `connection`. A place now on another revision answers
/// `unavailable`: the row it was listed under is about to be dropped.
pub async fn read_transcript(
    session: &ClusterSession,
    key: &str,
    name: &str,
    created_at: u64,
    connection: Option<u64>,
) -> Transcript {
    let mut view = Transcript {
        state: "disconnected",
        messages: Vec::new(),
    };
    if !valid_session(name) {
        view.state = "unavailable";
        return view;
    }
    let name = name.to_owned();
    let (read_on, read) = read_on(session, key, |access| async move {
        access.transcript(&name, created_at).await
    })
    .await;
    match read {
        Ok(_) if read_on != connection => view.state = "unavailable",
        Ok(None) => view.state = "replaced",
        Ok(Some(read)) => {
            view.state = if read.complete { "complete" } else { "partial" };
            view.messages = read.messages;
        }
        Err(state) => view.state = state,
    }
    view
}
/// This computer's Sessions first, then each cluster's, read at the same time.
pub async fn read_all(session: &ClusterSession, vm: &impl local::LocalSessions) -> Sessions {
    let (mut here, mut sessions) = tokio::join!(local::read(vm), read(session));
    // Either read can outlast the other: recheck cluster access and this computer's boot once both finish.
    recheck(session, &mut sessions.places);
    local::recheck(vm, &mut here);
    sessions.places.insert(0, here);
    sessions
}
/// One conversation, on this computer or on a cluster place, as its row was listed: created at
/// `created_at` on the place's connection `connection` (a boot, on this computer).
pub async fn read_transcript_at(
    session: &ClusterSession,
    vm: &impl local::LocalSessions,
    key: &str,
    name: &str,
    created_at: u64,
    connection: Option<u64>,
) -> Transcript {
    if key == local::LOCAL {
        local::read_transcript(vm, name, created_at, connection).await
    } else {
        read_transcript(session, key, name, created_at, connection).await
    }
}
