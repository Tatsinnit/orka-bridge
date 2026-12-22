use super::*;
use crate::engine::run::{ErrorKind, RunFuture, RunLimits, RunTransport};
use http::{header, HeaderValue, Request};
use http_body_util::{BodyExt, Full};
use hyper::{body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use k8s_openapi::api::core::v1::Pod;
use kube::{api::Portforwarder, Api, Client};
#[path = "peer.rs"]
mod peer;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::Mutex as AsyncMutex,
    task::JoinHandle,
    time::{timeout_at, Instant},
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
// Selection normally needs three serial API reads; allow some extra time to
// rule out foreign rollout candidates. Each validation pass and the upgrade
// need one round trip. The last phase attaches HTTP locally.
const SELECTION_LIMIT: Duration = Duration::from_secs(8);
const FORWARD_STEP_LIMIT: Duration = Duration::from_secs(4);
const HANDSHAKE_LIMIT: Duration =
    SELECTION_LIMIT.saturating_add(FORWARD_STEP_LIMIT.saturating_mul(4));
const CAP: usize = 1024 * 1024;
/// One named object may be larger: Orka returns a Session's whole transcript in one reply.
const ITEM_CAP: usize = 8 * 1024 * 1024;
/// Activity pages stay small enough that full Task objects fit the response cap.
pub(super) const TASK_PAGE: usize = 20;
/// Sessions pages are as small, so a page of full Sessions fits the response cap.
pub(super) const SESSION_PAGE: usize = 20;
pub(super) const EVENT_PAGE: usize = 200;
/// Query parameters a GET adds beyond namespace and cursor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Query {
    Plain,
    Inventory,
    /// One small page of the Task list.
    TaskPage,
    /// One page of an event stream, filtered to these event types.
    Events(&'static [&'static str]),
    /// One small page of the Session list.
    SessionPage,
    /// One named object: only the namespace, never a page size or cursor.
    Item,
}
impl Query {
    fn of(resource: OrkaResource) -> Self {
        match resource {
            OrkaResource::AgentInventory => Self::Inventory,
            OrkaResource::Tasks => Self::TaskPage,
            OrkaResource::Sessions => Self::SessionPage,
            _ => Self::Plain,
        }
    }
    /// The largest response body this request accepts.
    fn cap(self) -> usize {
        if self == Self::Item {
            ITEM_CAP
        } else {
            CAP
        }
    }
}

/// GET-only access checks use the same stream protocol as runs, never a host listener.
pub struct PodOrkaRead;
impl OrkaRead for PodOrkaRead {
    fn open_for_use<'a>(
        &'a self,
        creator: &'a Client,
        binding: &'a TargetBinding,
    ) -> OpenReadFuture<'a> {
        Box::pin(async move {
            let connection = Connection::open(creator, binding, Instant::now() + HANDSHAKE_LIMIT)
                .await
                .map_err(|(check, error)| open_error(check, error))?;
            Ok(Some(Box::new(UseRead {
                connection,
                binding: binding.clone(),
            }) as Box<dyn OrkaRead>))
        })
    }

    fn get<'a>(
        &'a self,
        creator: &'a Client,
        binding: &'a TargetBinding,
        bearer: &'a str,
        resource: OrkaResource,
        namespace: &'a str,
        after: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, AccessOutcome>> + Send + 'a>> {
        Box::pin(async move {
            let deadline = Instant::now() + REQUEST_TIMEOUT;
            let connection = Connection::open(creator, binding, deadline)
                .await
                .map_err(|(check, error)| open_error(check, error))?;
            let result = connection
                .read(bearer, resource, namespace, after, deadline)
                .await;
            connection.close().await;
            result
        })
    }
    fn events<'a>(
        &'a self,
        creator: &'a Client,
        binding: &'a TargetBinding,
        bearer: &'a str,
        namespace: &'a str,
        stream: EventStream<'a>,
        after: u64,
    ) -> Pin<Box<dyn Future<Output = Result<Value, AccessOutcome>> + Send + 'a>> {
        Box::pin(async move {
            let deadline = Instant::now() + REQUEST_TIMEOUT;
            Check::OrkaConnection.begin();
            let connection = Connection::open(creator, binding, deadline)
                .await
                .map_err(|(check, error)| open_error(check, error))?;
            Check::Agents.begin();
            let after = after.to_string();
            let result = connection
                .request(
                    &stream.path(),
                    namespace,
                    bearer,
                    &[bearer],
                    Some(&after),
                    None,
                    deadline,
                    Query::Events(stream.types()),
                )
                .await;
            connection.close().await;
            result.map_err(|e| orka_error(Check::Agents, e))
        })
    }
    fn item<'a>(
        &'a self,
        creator: &'a Client,
        binding: &'a TargetBinding,
        bearer: &'a str,
        item: OrkaItem,
        namespace: &'a str,
        name: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, AccessOutcome>> + Send + 'a>> {
        Box::pin(async move {
            // Callers validate the name; recheck so nothing else reaches the request path.
            let valid = match item {
                OrkaItem::Session => crate::overview_sessions::valid_session(name),
                OrkaItem::Task => crate::overview_activity::valid_task(name),
            };
            if !valid {
                return Err(AccessOutcome::Unavailable);
            }
            let deadline = Instant::now() + REQUEST_TIMEOUT;
            Check::OrkaConnection.begin();
            let connection = Connection::open(creator, binding, deadline)
                .await
                .map_err(|(check, error)| open_error(check, error))?;
            Check::Agents.begin();
            let kind = match item {
                OrkaItem::Session => "sessions",
                OrkaItem::Task => "tasks",
            };
            let result = connection
                .request(
                    &format!("{kind}/{name}"),
                    namespace,
                    bearer,
                    &[bearer],
                    None,
                    None,
                    deadline,
                    Query::Item,
                )
                .await;
            connection.close().await;
            match result {
                // No such object: the name names nothing now.
                Err(ErrorKind::NotFound) => Ok(Value::Null),
                result => result.map_err(|e| orka_error(Check::Agents, e)),
            }
        })
    }
}

// This lease lives only through Use. Dropping it aborts its drivers, including
// on deadline, and Send always opens a separate lease after checking the fresh binding.
struct UseRead {
    connection: Connection,
    binding: TargetBinding,
}
impl OrkaRead for UseRead {
    fn get<'a>(
        &'a self,
        _: &'a Client,
        binding: &'a TargetBinding,
        bearer: &'a str,
        resource: OrkaResource,
        namespace: &'a str,
        after: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, AccessOutcome>> + Send + 'a>> {
        Box::pin(async move {
            if *binding != self.binding || namespace != self.binding.watched_namespace {
                return Err(resource.check().fail(CheckResult::IdentityRejected));
            }
            self.connection
                .read(
                    bearer,
                    resource,
                    namespace,
                    after,
                    Instant::now() + REQUEST_TIMEOUT,
                )
                .await
        })
    }
}

fn path(resource: OrkaResource) -> &'static str {
    match resource {
        OrkaResource::WhoAmI => "auth/whoami",
        OrkaResource::Agents | OrkaResource::AgentInventory => "agents",
        OrkaResource::Providers => "providers",
        OrkaResource::Tools => "tools",
        OrkaResource::Tasks => "tasks",
        OrkaResource::Sessions => "sessions",
    }
}
/// Send's rechecks reuse the attempt's opened stream (same binding); its owner closes it.
impl OrkaRead for OrkaStreamTransport {
    fn get<'a>(
        &'a self,
        _: &'a Client,
        _: &'a TargetBinding,
        bearer: &'a str,
        resource: OrkaResource,
        namespace: &'a str,
        after: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, AccessOutcome>> + Send + 'a>> {
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        Box::pin(async move {
            self.connection
                .request(
                    path(resource),
                    namespace,
                    bearer,
                    &[bearer],
                    after,
                    None,
                    deadline,
                    Query::of(resource),
                )
                .await
                .map_err(|e| match e {
                    ErrorKind::Deadline => resource.check().fail(CheckResult::TimedOut),
                    _ => orka_error(resource.check(), e),
                })
        })
    }
}
fn open_error(check: Check, error: ErrorKind) -> AccessOutcome {
    match error {
        ErrorKind::Deadline => check.timed_out(),
        ErrorKind::Transport => check.fail(CheckResult::ConnectionFailed),
        _ => orka_error(check, error),
    }
}
/// Orka's own status codes; never relabelled as a Kubernetes permission check.
fn orka_error(check: Check, error: ErrorKind) -> AccessOutcome {
    check.fail(match error {
        ErrorKind::Authentication => CheckResult::AuthenticationRejected,
        ErrorKind::Permission => CheckResult::PermissionDenied,
        ErrorKind::Identity => CheckResult::IdentityRejected,
        _ => CheckResult::Unknown,
    })
}

/// One opened Pod stream for the attempt. Never reconnect, reselect or retry a write.
pub struct OrkaStreamTransport {
    connection: Connection,
    namespace: String,
    provider: String,
    /// The access's own bearer: a renewal during a long Send or conversation reaches it.
    bearer: Arc<super::bearer::Bearer>,
    creator_bearer: String,
    current: ClusterClient,
    creator: Client,
    binding: TargetBinding,
    read_only: bool,
    cancel_only: bool,
}
/// A reply `authorized` can check for a credential once it has arrived.
trait Reply {
    fn echoes(&self, secrets: &[String]) -> bool;
}

impl Reply for Value {
    fn echoes(&self, secrets: &[String]) -> bool {
        secrets.iter().any(|t| super::client::echoed(self, t))
    }
}

impl Reply for (u16, Vec<u8>) {
    fn echoes(&self, secrets: &[String]) -> bool {
        echoes(&self.1, secrets)
    }
}

impl OrkaStreamTransport {
    pub fn peer(&self) -> &ForwardPeer {
        &self.connection.peer
    }
    /// Sends with the current bearer. Orka authenticates a request before acting on it, so a
    /// rejected bearer means nothing was done: it is renewed once and the request sent once
    /// more, never again. An impossible renewal is reported as the rejection, and a renewed
    /// bearer rejected again loses the access. Waiting for a bearer counts against `deadline`,
    /// and nothing is sent once it has passed.
    async fn authorized<T, F, Fut>(&self, deadline: Instant, send: F) -> Result<T, ErrorKind>
    where
        T: Reply,
        F: Fn(String) -> Fut,
        Fut: Future<Output = Result<T, ErrorKind>>,
    {
        let send = |bearer: String| {
            let late = Instant::now() >= deadline;
            let sent = (!late).then(|| send(bearer));
            async move {
                match sent {
                    Some(sent) => sent.await,
                    None => Err(ErrorKind::Deadline),
                }
            }
        };
        let bearer = timeout_at(deadline, self.bearer.token())
            .await
            .map_err(|_| ErrorKind::Deadline)?
            .map_err(|_| ErrorKind::Authentication)?;
        match self.unechoed(&bearer, send(bearer.clone()).await) {
            Err(ErrorKind::Authentication) => {
                let renewed = timeout_at(deadline, self.bearer.rejected(&bearer))
                    .await
                    .map_err(|_| ErrorKind::Deadline)?
                    .map_err(|_| ErrorKind::Authentication)?;
                let retried = self.unechoed(&renewed, send(renewed.clone()).await);
                if matches!(retried, Err(ErrorKind::Authentication)) {
                    self.bearer.rejected_again(&renewed).await;
                }
                retried
            }
            other => other,
        }
    }
    /// Checks a reply again once it has arrived: a renewal may have shown Orka another token
    /// while it was pending, and a token is guarded before it is first sent.
    fn unechoed<T: Reply>(
        &self,
        bearer: &str,
        reply: Result<T, ErrorKind>,
    ) -> Result<T, ErrorKind> {
        let value = reply?;
        if value.echoes(&self.guarded(bearer)) {
            return Err(ErrorKind::Response);
        }
        Ok(value)
    }
    /// What a reply sent with `bearer` must not carry: that bearer, the creator's credential, and
    /// every token of this access the server may still accept, a renewed one's predecessor too.
    fn guarded(&self, bearer: &str) -> Vec<String> {
        let mut known = vec![bearer.to_owned(), self.creator_bearer.clone()];
        known.extend(self.bearer.echo_guard());
        known
    }
}
impl RemoteAccess {
    /// `current` must be freshly read at admission, not a cached context-name check.
    pub async fn transport(
        &self,
        current: &ClusterClient,
        provider: ProviderId,
    ) -> Result<OrkaStreamTransport, ClusterError> {
        self.transport_checked(current, provider)
            .await
            .map_err(transport_error)
    }
    pub(crate) async fn transport_checked(
        &self,
        current: &ClusterClient,
        provider: ProviderId,
    ) -> Result<OrkaStreamTransport, ClusterFailure> {
        let provider = self
            .providers()
            .iter()
            .find(|p| p.id == provider)
            .ok_or_else(|| {
                Check::Providers
                    .fail(CheckResult::NotFound)
                    .failure(Check::Providers)
            })?;
        self.open_transport(current, provider.name.clone(), false)
            .await
    }
    /// Historical observation needs no current Provider and never permits a POST.
    pub(crate) async fn read_transport(
        &self,
        current: &ClusterClient,
    ) -> Result<OrkaStreamTransport, ClusterError> {
        self.open_transport(current, String::new(), true)
            .await
            .map_err(transport_error)
    }
    /// Independent control lease: GETs and exact-UID cancellation, never creates.
    pub(crate) async fn cancel_transport(
        &self,
        current: &ClusterClient,
    ) -> Result<OrkaStreamTransport, ClusterError> {
        let mut transport = self
            .open_transport(current, String::new(), true)
            .await
            .map_err(transport_error)?;
        transport.cancel_only = true;
        Ok(transport)
    }
    async fn open_transport(
        &self,
        current: &ClusterClient,
        provider: String,
        read_only: bool,
    ) -> Result<OrkaStreamTransport, ClusterFailure> {
        // Keep fresh binding checks bounded separately from the forward phases.
        let validation = Check::Configuration;
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        ACTIVE_CHECK
            .scope(std::cell::Cell::new(validation), async {
                timeout_at(
                    deadline,
                    current.check_binding(&self.binding, &self.creator, deadline),
                )
                .await
                .unwrap_or_else(|_| Err(validation.current().fail(CheckResult::TimedOut)))
                .map_err(|e| e.failure(validation))
            })
            .await?;
        let connection = Connection::open(
            &self.creator,
            &self.binding,
            Instant::now() + HANDSHAKE_LIMIT,
        )
        .await
        .map_err(|(check, error)| open_error(check, error).failure(check))?;
        Ok(OrkaStreamTransport {
            connection,
            namespace: self.binding.watched_namespace.clone(),
            provider,
            read_only,
            cancel_only: false,
            bearer: self.bearer.clone(),
            creator_bearer: self.creator_bearer.clone(),
            current: current.clone(),
            creator: self.creator.clone(),
            binding: self.binding.clone(),
        })
    }
}
fn transport_error(failure: ClusterFailure) -> ClusterError {
    if failure.result == CheckResult::IdentityRejected {
        ClusterError::DestinationMismatch
    } else {
        failure.legacy()
    }
}
impl RunTransport for OrkaStreamTransport {
    fn namespace(&self) -> &str {
        &self.namespace
    }
    fn provider(&self) -> &str {
        &self.provider
    }
    fn limits(&self) -> RunLimits {
        RunLimits::default()
    }
    fn close(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.connection.close())
    }
    fn cancel_task<'a>(&'a self, name: &'a str, uid: &'a str, deadline: Instant) -> RunFuture<'a> {
        Box::pin(async move {
            if !self.cancel_only || !crate::engine::run::valid_cancel_identity(name, uid) {
                return Err(ErrorKind::Configuration);
            }
            let deadline = deadline.min(Instant::now() + REQUEST_TIMEOUT);
            let validation = timeout_at(
                deadline,
                self.current
                    .revalidate_binding(&self.binding, &self.creator),
            )
            .await;
            if !matches!(validation, Ok(Ok(()))) {
                self.connection.close().await;
                return Err(match validation {
                    Ok(Err(ClusterError::Denied)) => ErrorKind::Permission,
                    _ => ErrorKind::Identity,
                });
            }
            let path = format!("tasks/{name}/cancel");
            let body = serde_json::json!({"uid":uid});
            self.authorized(deadline, |bearer| {
                let (path, body) = (&path, &body);
                async move {
                    let guarded = self.guarded(&bearer);
                    let known: Vec<&str> = guarded.iter().map(String::as_str).collect();
                    self.connection
                        .request(
                            path,
                            &self.namespace,
                            &bearer,
                            &known,
                            None,
                            Some(body),
                            deadline,
                            Query::Plain,
                        )
                        .await
                }
            })
            .await
        })
    }
    fn update_agent<'a>(
        &'a self,
        name: &'a str,
        body: &'a Value,
        deadline: Instant,
    ) -> RunFuture<'a> {
        Box::pin(async move {
            if self.read_only
                || !crate::engine::run::valid_cancel_identity(
                    name,
                    body["expectedUID"].as_str().unwrap_or(""),
                )
                || body["expectedGeneration"].as_u64().is_none_or(|g| g == 0)
                || !body["spec"].is_object()
            {
                return Err(ErrorKind::Configuration);
            }
            // request() revalidates the frozen destination immediately before this PUT.
            self.request(&format!("agents/{name}/spec"), None, Some(body), deadline)
                .await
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
            let deadline = deadline.min(Instant::now() + REQUEST_TIMEOUT);
            if body.is_some() {
                if self.read_only {
                    return Err(ErrorKind::Configuration);
                }
                let validation = timeout_at(
                    deadline,
                    self.current
                        .revalidate_binding(&self.binding, &self.creator),
                )
                .await;
                if !matches!(validation, Ok(Ok(()))) {
                    self.connection.close().await;
                    return Err(match validation {
                        Ok(Err(ClusterError::Denied)) => ErrorKind::Permission,
                        _ => ErrorKind::Identity,
                    });
                }
            }
            let after = after.map(|a| a.to_string());
            self.authorized(deadline, |bearer| {
                let after = after.as_deref();
                async move {
                    let guarded = self.guarded(&bearer);
                    let known: Vec<&str> = guarded.iter().map(String::as_str).collect();
                    self.connection
                        .request(
                            path,
                            &self.namespace,
                            &bearer,
                            &known,
                            after,
                            body,
                            deadline,
                            Query::Plain,
                        )
                        .await
                }
            })
            .await
        })
    }
}

impl OrkaStreamTransport {
    /// A conversation's raw round trip: the exact checked request line from `chat_cluster`,
    /// with this access's bearer. Writes recheck the frozen destination first, as Send's do.
    /// Returns the status and the whole bounded body; a reply echoing a credential is refused.
    pub(crate) async fn exchange(
        &self,
        method: bridge_runtime_protocol::ChatMethod,
        uri: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), ErrorKind> {
        use bridge_runtime_protocol::ChatMethod;
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        if self.read_only || !uri.starts_with("/api/v1/") {
            return Err(ErrorKind::Configuration);
        }
        if method != ChatMethod::Get {
            let validation = timeout_at(
                deadline,
                self.current
                    .revalidate_binding(&self.binding, &self.creator),
            )
            .await;
            if !matches!(validation, Ok(Ok(()))) {
                self.connection.close().await;
                return Err(match validation {
                    Ok(Err(ClusterError::Denied)) => ErrorKind::Permission,
                    _ => ErrorKind::Identity,
                });
            }
        }
        let method = match method {
            ChatMethod::Get => "GET",
            ChatMethod::Post => "POST",
            ChatMethod::Delete => "DELETE",
        };
        self.authorized(deadline, |bearer| async move {
            let (status, bytes) = self
                .connection
                .exchange(method, uri, &bearer, body, deadline)
                .await?;
            if echoes(&bytes, &self.guarded(&bearer)) {
                return Err(ErrorKind::Response);
            }
            // A rejected credential is the access's to renew, not a reply to judge.
            if status == 401 {
                return Err(ErrorKind::Authentication);
            }
            Ok((status, bytes))
        })
        .await
    }
}

/// Whether a reply carries a credential: as raw bytes, or once decoded, where a JSON escape such
/// as `\u0065` turns back into the bearer itself. The reply is decoded before it is read, and so
/// is each JSON line inside its strings, as a Session's `transcript` is read.
fn echoes(bytes: &[u8], secrets: &[impl AsRef<str>]) -> bool {
    let decoded = serde_json::from_slice::<Value>(bytes).ok();
    let mut lines = Vec::new();
    if let Some(value) = &decoded {
        json_lines(value, &mut lines);
    }
    secrets.iter().any(|secret| {
        let secret: &str = secret.as_ref();
        !secret.is_empty()
            && (bytes.windows(secret.len()).any(|w| w == secret.as_bytes())
                || decoded
                    .iter()
                    .chain(&lines)
                    .any(|value| super::client::echoed(value, secret)))
    })
}
/// Every line of a string in `value` that is itself a JSON object or array.
fn json_lines(value: &Value, found: &mut Vec<Value>) {
    match value {
        Value::String(s) => found.extend(
            s.lines()
                .filter(|line| line.trim_start().starts_with(['{', '[']))
                .filter_map(|line| serde_json::from_str(line).ok()),
        ),
        Value::Array(items) => items.iter().for_each(|v| json_lines(v, found)),
        Value::Object(fields) => fields.values().for_each(|v| json_lines(v, found)),
        _ => {}
    }
}

// Own the forward immediately: cancellation during handshake must not detach it.
#[derive(Default)]
struct Drivers {
    forward: Option<Portforwarder>,
    http: Option<JoinHandle<()>>,
}
impl Drivers {
    fn abort(&self) {
        if let Some(forward) = &self.forward {
            forward.abort();
        }
        if let Some(http) = &self.http {
            http.abort();
        }
    }
    async fn close(mut self) {
        self.abort();
        if let Some(http) = self.http.take() {
            let _ = http.await;
        }
        if let Some(forward) = self.forward.take() {
            let _ = forward.join().await;
        }
    }
}
impl Drop for Drivers {
    fn drop(&mut self) {
        self.abort();
    }
}
/// One HTTP/1 stream to the validated Orka Pod, never a host listener. The returned drivers own
/// the forward: dropping them aborts it, so cancellation never detaches a stream.
async fn handshake<B>(
    creator: &Client,
    binding: &TargetBinding,
    deadline: Instant,
) -> Result<(ForwardPeer, http1::SendRequest<B>, Drivers), (Check, ErrorKind)>
where
    B: hyper::body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let selected = forward_step(
        deadline,
        Check::OrkaPodSelection,
        peer::select(creator, binding),
    )
    .await?;
    let validate = || {
        forward_step(
            deadline,
            Check::OrkaPeerValidation,
            peer::validate(creator, binding, &selected),
        )
    };
    validate().await?;
    let peer = &selected.peer;
    // Kubernetes forwards by name without a UID precondition. These
    // bracketing checks bound races; metadata is not stream attestation.
    let forward = forward_step(deadline, Check::OrkaPortForward, async {
        Api::<Pod>::namespaced(creator.clone(), &peer.pod_namespace)
            .portforward(&peer.pod_name, &[peer.port])
            .await
            .map_err(kube_error)
    })
    .await?;
    // Own the forward before the post-upgrade API awaits: rejection,
    // deadline and cancellation must all abort its driver, without HTTP.
    let mut drivers = Drivers {
        forward: Some(forward),
        http: None,
    };
    validate().await?;
    let sender = forward_step(deadline, Check::OrkaPortForward, async {
        let forward = drivers.forward.as_mut().unwrap();
        let stream = forward.take_stream(peer.port).ok_or(ErrorKind::Transport)?;
        let error = forward.take_error(peer.port).ok_or(ErrorKind::Transport)?;
        let (sender, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|_| ErrorKind::Transport)?;
        drivers.http = Some(tokio::spawn(async move {
            // Error-channel resolution invalidates the port; never export its message.
            tokio::select! { _ = connection => {}, _ = error => {} }
        }));
        Ok(sender)
    })
    .await?;
    Ok((selected.peer, sender, drivers))
}

async fn forward_step<T>(
    deadline: Instant,
    check: Check,
    work: impl Future<Output = Result<T, ErrorKind>>,
) -> Result<T, (Check, ErrorKind)> {
    check.begin();
    let limit = if check == Check::OrkaPodSelection {
        SELECTION_LIMIT
    } else {
        FORWARD_STEP_LIMIT
    };
    timeout_at(deadline.min(Instant::now() + limit), work)
        .await
        .unwrap_or(Err(ErrorKind::Deadline))
        .map_err(|error| (check, error))
}

/// The dashboard window's upstream: one fresh, validated Pod stream per browser connection. It
/// carries the page's own requests as they are; nothing here adds a credential.
pub(super) struct PodDashboard {
    pub creator: Client,
    pub binding: TargetBinding,
}
impl super::dashboard::Upstream for PodDashboard {
    fn open(&self) -> super::dashboard::OpenFuture<'_> {
        Box::pin(async move {
            let deadline = Instant::now() + REQUEST_TIMEOUT;
            let (_, sender, drivers) = handshake(&self.creator, &self.binding, deadline)
                .await
                .map_err(|_| ())?;
            Ok(super::dashboard::Link {
                sender,
                guard: Box::new(drivers),
            })
        })
    }
}

struct Connection {
    peer: ForwardPeer,
    sender: AsyncMutex<Option<http1::SendRequest<Full<Bytes>>>>,
    drivers: Mutex<Drivers>,
    closing: AsyncMutex<Option<JoinHandle<()>>>,
    closed: AtomicBool,
}
impl Connection {
    async fn open(
        creator: &Client,
        binding: &TargetBinding,
        deadline: Instant,
    ) -> Result<Self, (Check, ErrorKind)> {
        let (peer, sender, drivers) = handshake(creator, binding, deadline).await?;
        Ok(Self {
            peer,
            sender: AsyncMutex::new(Some(sender)),
            drivers: Mutex::new(drivers),
            closing: AsyncMutex::new(None),
            closed: AtomicBool::new(false),
        })
    }
    async fn read(
        &self,
        bearer: &str,
        resource: OrkaResource,
        namespace: &str,
        after: Option<&str>,
        deadline: Instant,
    ) -> Result<Value, AccessOutcome> {
        resource.check().begin();
        self.request(
            path(resource),
            namespace,
            bearer,
            &[bearer],
            after,
            None,
            deadline,
            Query::of(resource),
        )
        .await
        .map_err(|e| orka_error(resource.check(), e))
    }

    async fn close(&self) {
        let mut closing = self.closing.lock().await;
        if !self.closed.swap(true, Ordering::SeqCst) {
            let drivers = std::mem::take(&mut *self.drivers.lock().unwrap());
            drivers.abort();
            // Stop can cancel an error-cleanup waiter. Keep the join job owned
            // here, and await it by reference so the next close can finish it.
            *closing = Some(tokio::spawn(drivers.close()));
        }
        if let Some(cleanup) = closing.as_mut() {
            let _ = cleanup.await;
        }
        closing.take();
        self.sender.lock().await.take();
    }
    #[allow(clippy::too_many_arguments)]
    async fn request(
        &self,
        path: &str,
        namespace: &str,
        bearer: &str,
        known: &[&str],
        after: Option<&str>,
        body: Option<&Value>,
        deadline: Instant,
        query: Query,
    ) -> Result<Value, ErrorKind> {
        let deadline = deadline.min(Instant::now() + REQUEST_TIMEOUT);
        let mut fully_read = false;
        let result = timeout_at(deadline, async {
            if self.closed.load(Ordering::SeqCst) {
                return Err(ErrorKind::Transport);
            }
            let uri = origin_form(path, namespace, after, body.is_some(), query);
            let mut authorization = HeaderValue::from_str(&format!("Bearer {bearer}"))
                .map_err(|_| ErrorKind::Configuration)?;
            authorization.set_sensitive(true);
            let update = body.is_some() && path.starts_with("agents/") && path.ends_with("/spec");
            let request = Request::builder()
                .method(if update {
                    "PUT"
                } else if body.is_some() {
                    "POST"
                } else {
                    "GET"
                })
                .uri(uri)
                .header(header::HOST, "orka")
                .header(header::AUTHORIZATION, authorization)
                .header(header::ACCEPT_ENCODING, "identity")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(
                    body.map(serde_json::to_vec)
                        .transpose()
                        .map_err(|_| ErrorKind::Source)?
                        .unwrap_or_default(),
                )))
                .map_err(|_| ErrorKind::Configuration)?;
            let mut sender = self.sender.lock().await;
            let sender = sender.as_mut().ok_or(ErrorKind::Transport)?;
            sender.ready().await.map_err(|_| ErrorKind::Transport)?;
            // The timeout is checked only after this future is polled: a sender ready at once
            // would otherwise dispatch a write after the caller's deadline.
            if Instant::now() >= deadline {
                return Err(ErrorKind::Deadline);
            }
            let response = sender
                .send_request(request)
                .await
                .map_err(|_| ErrorKind::Transport)?;
            let status = response.status().as_u16();
            let cancel = body.is_some() && path.ends_with("/cancel");
            // A 401's bounded body is read so the lease survives for one renewed retry.
            if status == 403 && !cancel {
                return Err(ErrorKind::Permission);
            }
            if response
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .is_some_and(|n| n > query.cap() as u64)
            {
                return Err(ErrorKind::Response);
            }
            let mut incoming = response.into_body();
            let mut bytes = Vec::new();
            while let Some(frame) = incoming.frame().await {
                let frame = frame.map_err(|_| ErrorKind::Transport)?;
                if let Ok(data) = frame.into_data() {
                    if data.len() > query.cap() - bytes.len() {
                        return Err(ErrorKind::Response);
                    }
                    bytes.extend_from_slice(&data);
                }
            }
            fully_read = true;
            match status {
                401 => return Err(ErrorKind::Authentication),
                403 => return Err(ErrorKind::Permission),
                400 if body.is_some() => return Err(ErrorKind::Invalid),
                404 => return Err(ErrorKind::NotFound),
                405 if body.is_some() => return Err(ErrorKind::Unsupported),
                409 if body.is_some() => return Err(ErrorKind::Conflict),
                _ => (),
            }
            if status
                != if body.is_some() && !cancel && !update {
                    201
                } else {
                    200
                }
            {
                return Err(ErrorKind::Response);
            }
            let mut value: Value =
                serde_json::from_slice(&bytes).map_err(|_| ErrorKind::Response)?;
            // Cancel acknowledgements may include caller identity. Never retain or export it.
            if cancel {
                if let Some(object) = value.as_object_mut() {
                    object.remove("message");
                }
            }
            if known.iter().any(|b| super::client::echoed(&value, b)) {
                return Err(ErrorKind::Response);
            }
            Ok(value)
        })
        .await
        .unwrap_or(Err(ErrorKind::Deadline));
        // Missing optional evidence or a rejected, fully consumed JSON reply
        // must not poison a healthy lease. Never reuse an incomplete response.
        if result.is_err()
            && !(fully_read
                && matches!(
                    result,
                    Err(ErrorKind::Response
                        | ErrorKind::Invalid
                        | ErrorKind::NotFound
                        | ErrorKind::Conflict
                        | ErrorKind::Unsupported
                        | ErrorKind::Permission
                        | ErrorKind::Authentication)
                ))
        {
            self.close().await;
        }
        result
    }
}
impl Connection {
    /// One request whose status the caller judges. Never retried; an incomplete response
    /// closes the lease, as for every other request on it.
    async fn exchange(
        &self,
        method: &str,
        uri: &str,
        bearer: &str,
        body: Option<&[u8]>,
        deadline: Instant,
    ) -> Result<(u16, Vec<u8>), ErrorKind> {
        let deadline = deadline.min(Instant::now() + REQUEST_TIMEOUT);
        let result = timeout_at(deadline, async {
            if self.closed.load(Ordering::SeqCst) {
                return Err(ErrorKind::Transport);
            }
            let mut authorization = HeaderValue::from_str(&format!("Bearer {bearer}"))
                .map_err(|_| ErrorKind::Configuration)?;
            authorization.set_sensitive(true);
            let mut request = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::HOST, "orka")
                .header(header::AUTHORIZATION, authorization)
                .header(header::ACCEPT_ENCODING, "identity");
            if body.is_some() {
                request = request.header(header::CONTENT_TYPE, "application/json");
            }
            let request = request
                .body(Full::new(Bytes::from(body.unwrap_or_default().to_vec())))
                .map_err(|_| ErrorKind::Configuration)?;
            let mut sender = self.sender.lock().await;
            let sender = sender.as_mut().ok_or(ErrorKind::Transport)?;
            sender.ready().await.map_err(|_| ErrorKind::Transport)?;
            let response = sender
                .send_request(request)
                .await
                .map_err(|_| ErrorKind::Transport)?;
            let status = response.status().as_u16();
            if response
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .is_some_and(|n| n > CAP as u64)
            {
                return Err(ErrorKind::Response);
            }
            let mut incoming = response.into_body();
            let mut bytes = Vec::new();
            while let Some(frame) = incoming.frame().await {
                let frame = frame.map_err(|_| ErrorKind::Transport)?;
                if let Ok(data) = frame.into_data() {
                    if data.len() > CAP - bytes.len() {
                        return Err(ErrorKind::Response);
                    }
                    bytes.extend_from_slice(&data);
                }
            }
            Ok((status, bytes))
        })
        .await
        .unwrap_or(Err(ErrorKind::Deadline));
        if result.is_err() {
            self.close().await;
        }
        result
    }
}
fn kube_error(error: kube::Error) -> ErrorKind {
    match error {
        kube::Error::Api(e) if e.code == 401 => ErrorKind::Authentication,
        kube::Error::Api(e) if e.code == 403 => ErrorKind::Permission,
        _ => ErrorKind::Transport,
    }
}

/// The origin-form path and query for one request. Never dialled; only encodes.
fn origin_form(
    path: &str,
    namespace: &str,
    after: Option<&str>,
    has_body: bool,
    query: Query,
) -> String {
    let mut url = reqwest::Url::parse("http://orka.invalid/").unwrap();
    url.set_path(&format!("/api/v1/{path}"));
    url.query_pairs_mut().append_pair("namespace", namespace);
    if path == "agents" && !has_body {
        url.query_pairs_mut()
            .append_pair("limit", if query == Query::Inventory { "10" } else { "1" });
    }
    match query {
        _ if has_body => {}
        Query::TaskPage => {
            url.query_pairs_mut()
                .append_pair("limit", &TASK_PAGE.to_string());
        }
        Query::Events(types) => {
            url.query_pairs_mut()
                .append_pair("limit", &EVENT_PAGE.to_string());
            for kind in types {
                url.query_pairs_mut().append_pair("type", kind);
            }
        }
        Query::SessionPage => {
            url.query_pairs_mut()
                .append_pair("limit", &SESSION_PAGE.to_string());
        }
        Query::Plain | Query::Inventory | Query::Item => {}
    }
    if let Some(after) = after {
        let key = if path.ends_with("/events") {
            "after"
        } else {
            "continue"
        };
        url.query_pairs_mut().append_pair(key, after);
        if path != "agents" && matches!(query, Query::Plain | Query::Inventory) {
            url.query_pairs_mut().append_pair("limit", "1000");
        }
    }
    format!("{}?{}", url.path(), url.query().unwrap())
}
#[cfg(test)]
mod tests {
    use super::super::bearer::{Bearer, Guard, Mint, MintFuture, Minted};
    #[test]
    fn only_single_object_reads_accept_the_larger_response_cap() {
        use super::{Query, CAP, ITEM_CAP};
        assert_eq!(Query::Item.cap(), ITEM_CAP);
        for query in [
            Query::Plain,
            Query::Inventory,
            Query::TaskPage,
            Query::SessionPage,
            Query::Events(&["ToolCallCompleted"]),
        ] {
            assert_eq!(query.cap(), CAP);
        }
    }
    #[test]
    fn activity_queries_are_bounded_and_existing_queries_are_unchanged() {
        use super::{origin_form, Query};
        let cases = [
            (
                ("tasks", None, false, Query::TaskPage),
                "/api/v1/tasks?namespace=agents&limit=20",
            ),
            (
                ("sessions", Some("c"), false, Query::SessionPage),
                "/api/v1/sessions?namespace=agents&limit=20&continue=c",
            ),
            (
                ("sessions/bridge-chat-1", None, false, Query::Item),
                "/api/v1/sessions/bridge-chat-1?namespace=agents",
            ),
            (
                ("tasks/run-1", None, false, Query::Item),
                "/api/v1/tasks/run-1?namespace=agents",
            ),
            (
                ("tasks", Some("next & cursor"), false, Query::TaskPage),
                "/api/v1/tasks?namespace=agents&limit=20&continue=next+%26+cursor",
            ),
            (
                (
                    "tasks/run-1/events",
                    Some("0"),
                    false,
                    Query::Events(&["ToolCallCompleted", "ToolCallFailed"]),
                ),
                "/api/v1/tasks/run-1/events?namespace=agents&limit=200&type=ToolCallCompleted&type=ToolCallFailed&after=0",
            ),
            // Run, Send and inventory requests keep their earlier form.
            (
                ("agents", None, false, Query::Plain),
                "/api/v1/agents?namespace=agents&limit=1",
            ),
            (
                ("agents", Some("c"), false, Query::Inventory),
                "/api/v1/agents?namespace=agents&limit=10&continue=c",
            ),
            (
                ("tasks/run-1/events", Some("7"), false, Query::Plain),
                "/api/v1/tasks/run-1/events?namespace=agents&after=7&limit=1000",
            ),
            (
                ("tasks", None, true, Query::Plain),
                "/api/v1/tasks?namespace=agents",
            ),
            (
                ("providers", Some("c"), false, Query::Plain),
                "/api/v1/providers?namespace=agents&continue=c&limit=1000",
            ),
            // One named object carries only its namespace.
            (
                ("tasks/run-1", None, false, Query::Item),
                "/api/v1/tasks/run-1?namespace=agents",
            ),
        ];
        for ((path, after, body, query), expected) in cases {
            assert_eq!(origin_form(path, "agents", after, body, query), expected);
        }
    }
    use super::*;
    use std::sync::Arc;
    fn fixture_transport(bearer: Arc<Bearer>) -> OrkaStreamTransport {
        OrkaStreamTransport {
            connection: Connection {
                peer: ForwardPeer {
                    pod_name: "fixture".into(),
                    pod_namespace: "fixture".into(),
                    pod_uid: "fixture".into(),
                    port: 80,
                },
                sender: AsyncMutex::new(None),
                drivers: Mutex::new(Drivers {
                    forward: None,
                    http: None,
                }),
                closing: AsyncMutex::new(None),
                closed: AtomicBool::new(false),
            },
            namespace: "agents".into(),
            provider: String::new(),
            bearer,
            creator_bearer: "fixture-creator".into(),
            current: ClusterClient::new(kube::config::Kubeconfig::default(), Arc::new(PodOrkaRead)),
            creator: Client::try_from(kube::Config::new("https://127.0.0.1:1".parse().unwrap()))
                .unwrap(),
            binding: TargetBinding {
                cluster_identity: "fixture-cluster".into(),
                context_id: ContextId(Uuid::new_v4()),
                context_name: "test".into(),
                server_address: "https://127.0.0.1:1".into(),
                service_name: "orka".into(),
                service_namespace: "control".into(),
                service_uid: "svc".into(),
                deployment_name: "orka".into(),
                deployment_namespace: "control".into(),
                deployment_uid: "dep".into(),
                watched_namespace: "agents".into(),
                image: "fixture-image".into(),
                api_port: 8080,
            },
            read_only: true,
            cancel_only: false,
        }
    }
    #[test]
    fn a_reply_echoing_a_bearer_through_json_escapes_is_refused() {
        let (bearer, creator) = ("fixture-access-token", "fixture-creator-token");
        // `\u0065` is `e`: the raw bytes never contain either token, the decoded value or key does.
        for body in [
            r#"{"status":{"answer":"fixture-acc\u0065ss-token"}}"#,
            r#"{"items":[{"fixture-cr\u0065ator-token":true}]}"#,
            r#"{"items":[{"notes":["fixtur\u0065-access-token"]}]}"#,
        ] {
            assert!(!body.contains(bearer) && !body.contains(creator));
            assert!(echoes(body.as_bytes(), &[bearer, creator]), "{body}");
        }
        assert!(echoes(
            b"not json, but fixture-creator-token",
            &[bearer, creator]
        ));
        for body in [
            r#"{"status":{"answer":"fixture-access"}}"#,
            "plain text",
            "",
        ] {
            assert!(!echoes(body.as_bytes(), &[bearer, creator]), "{body}");
        }
        assert!(!echoes(br#"{"a":""}"#, &["", ""]));
    }
    #[test]
    fn a_reply_echoing_a_bearer_inside_a_session_transcript_is_refused() {
        let bearer = "fixture-access-token";
        // The transcript is JSON Lines inside a string: `\\u0065` decodes to `\u0065`, then to `e`.
        let session = r#"{"name":"s","transcript":"{\"id\":\"task:u:user\",\"role\":\"user\",\"content\":\"hi\"}\n{\"id\":\"task:u:assistant\",\"role\":\"assistant\",\"content\":\"fixture-acc\\u0065ss-token\"}"}"#;
        assert!(echoes(session.as_bytes(), &[bearer]));
        let clean = session.replace(r"fixture-acc\\u0065ss-token", "an answer");
        assert!(!echoes(clean.as_bytes(), &[bearer]), "{clean}");
    }
    #[tokio::test]
    async fn waits_for_sender_readiness_without_closing_a_healthy_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (client, mut server) = tokio::io::duplex(8192);
        let (mut sender, driver) = http1::handshake(TokioIo::new(client)).await.unwrap();
        // Fill Hyper's one initial queue slot before its driver is polled.
        let first = sender.send_request(
            Request::builder()
                .uri("/first")
                .header(header::HOST, "orka")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        );
        assert!(!sender.is_ready());
        let (release, gate) = tokio::sync::oneshot::channel();
        let driver = tokio::spawn(async move {
            let _ = gate.await;
            let _ = driver.await;
        });
        let connection = Connection {
            peer: ForwardPeer {
                pod_name: "fixture".into(),
                pod_namespace: "fixture".into(),
                pod_uid: "fixture".into(),
                port: 80,
            },
            sender: AsyncMutex::new(Some(sender)),
            drivers: Mutex::new(Drivers {
                forward: None,
                http: Some(driver),
            }),
            closing: AsyncMutex::new(None),
            closed: AtomicBool::new(false),
        };
        let mut next = Box::pin(connection.request(
            "agents",
            "agents",
            "synthetic",
            &["synthetic"],
            None,
            None,
            Instant::now() + Duration::from_secs(2),
            Query::Plain,
        ));
        std::future::poll_fn(|cx| {
            assert!(next.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert!(
            !connection.closed.load(Ordering::SeqCst),
            "a temporarily unready sender must not close the lease"
        );
        release.send(()).unwrap();
        let responder = tokio::spawn(async move {
            for _ in 0..2 {
                let mut bytes = Vec::new();
                loop {
                    let mut byte = [0];
                    server.read_exact(&mut byte).await.unwrap();
                    bytes.push(byte[0]);
                    if bytes.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                server
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .await
                    .unwrap();
            }
        });
        let consume_first = async {
            first.await.unwrap().into_body().collect().await.unwrap();
        };
        let (value, ()) = tokio::join!(next, consume_first);
        assert_eq!(value.unwrap(), serde_json::json!({}));
        responder.await.unwrap();
        connection.close().await;
    }
    #[tokio::test]
    async fn close_aborts_and_joins_drivers() {
        struct Exited(Arc<AtomicBool>);
        impl Drop for Exited {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let exited = Arc::new(AtomicBool::new(false));
        let guard = Exited(exited.clone());
        let driver = tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        let connection = Connection {
            peer: ForwardPeer {
                pod_name: "fixture".into(),
                pod_namespace: "fixture".into(),
                pod_uid: "fixture".into(),
                port: 80,
            },
            sender: AsyncMutex::new(None),
            drivers: Mutex::new(Drivers {
                forward: None,
                http: Some(driver),
            }),
            closing: AsyncMutex::new(None),
            closed: AtomicBool::new(false),
        };
        // Reproduce Stop cancelling request-error cleanup at its first join.
        let mut interrupted = Box::pin(connection.close());
        std::future::poll_fn(|cx| {
            assert!(interrupted.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(interrupted);
        tokio::join!(connection.close(), connection.close());
        // Unlike an abort-only check, Drop has already run when close returns.
        assert!(exited.load(Ordering::SeqCst));
        assert!(connection.drivers.lock().unwrap().http.is_none());
        assert!(connection.sender.lock().await.is_none());
    }
    // Orka authenticates a request before acting on it: a renewed bearer rejected at once means
    // no renewal can help, so the access is lost and nothing is sent a third time.
    #[tokio::test(start_paused = true)]
    async fn a_renewed_bearer_rejected_again_loses_the_access_without_another_send() {
        /// Mints the renewed token, as TokenRequest would for the confirmed account.
        struct Renew;
        impl Mint for Renew {
            fn mint<'a>(&'a self, _: Guard<'a>) -> MintFuture<'a> {
                Box::pin(async {
                    Ok(Minted {
                        token: "renewed-fixture-token".into(),
                        expires: Instant::now() + Duration::from_secs(600),
                    })
                })
            }
        }
        let bearer = Arc::new(Bearer::minted(
            Minted {
                token: "first-fixture-token".into(),
                expires: Instant::now() + Duration::from_secs(600),
            },
            Arc::new(Renew),
        ));
        let transport = fixture_transport(bearer.clone());
        let sent = Mutex::new(Vec::new());
        let send = |bearer: String| {
            sent.lock().unwrap().push(bearer);
            async { Err::<Value, _>(ErrorKind::Authentication) }
        };
        assert_eq!(
            transport
                .authorized(Instant::now() + REQUEST_TIMEOUT, send)
                .await,
            Err(ErrorKind::Authentication)
        );
        assert_eq!(
            *sent.lock().unwrap(),
            ["first-fixture-token", "renewed-fixture-token"]
        );
        assert!(bearer.lost(), "lost at once, not on the next request");
        assert_eq!(
            transport
                .authorized(Instant::now() + REQUEST_TIMEOUT, send)
                .await,
            Err(ErrorKind::Authentication)
        );
        assert_eq!(sent.lock().unwrap().len(), 2);
    }
    /// Issues the renewed token, guards it, and shows it to Orka (as the identity check does),
    /// then waits to be released before the renewal adopts it.
    struct Gated {
        shown: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    impl Mint for Gated {
        fn mint<'a>(&'a self, guard: Guard<'a>) -> MintFuture<'a> {
            Box::pin(async move {
                let expires = Instant::now() + Duration::from_secs(600);
                assert!(guard.add("renewed-fixture-token", expires));
                self.shown.notify_one();
                self.release.notified().await;
                Ok(Minted {
                    token: "renewed-fixture-token".into(),
                    expires,
                })
            })
        }
    }
    // Reads, writes and cancellations all send through `authorized`. A renewal that shows Orka a
    // new token while a request is pending must not let that request's reply carry it, neither
    // while the renewal is still under way nor after it adopts the token.
    #[tokio::test(start_paused = true)]
    async fn a_pending_reply_echoing_a_token_issued_by_a_concurrent_renewal_is_refused() {
        for adopted_first in [false, true] {
            let mint = Arc::new(Gated {
                shown: Default::default(),
                release: Default::default(),
            });
            let bearer = Arc::new(Bearer::minted(
                Minted {
                    token: "first-fixture-token".into(),
                    expires: Instant::now() + Duration::from_secs(600),
                },
                mint.clone(),
            ));
            let transport = fixture_transport(bearer.clone());
            let reply = tokio::sync::Notify::new();
            // As the real senders do: the guard is taken when the request is sent.
            let send = |bearer: String| {
                let guarded = transport.guarded(&bearer);
                let reply = &reply;
                async move {
                    reply.notified().await;
                    let value = serde_json::json!({"status":{"answer":"renewed-fixture-token"}});
                    if guarded
                        .iter()
                        .any(|t| super::super::client::echoed(&value, t))
                    {
                        return Err(ErrorKind::Response);
                    }
                    Ok(value)
                }
            };
            let request = async {
                let result = transport
                    .authorized(Instant::now() + REQUEST_TIMEOUT, send)
                    .await;
                mint.release.notify_one();
                result
            };
            let renewal = bearer.rejected("first-fixture-token");
            // The reply arrives while the renewal is still deciding, or once it has adopted.
            let arrive = async {
                mint.shown.notified().await;
                if adopted_first {
                    mint.release.notify_one();
                    while bearer.peek() != "renewed-fixture-token" {
                        tokio::task::yield_now().await;
                    }
                }
                reply.notify_one();
            };
            let (pending, renewed, ()) = tokio::join!(request, renewal, arrive);
            assert_eq!(
                pending,
                Err(ErrorKind::Response),
                "adopted first: {adopted_first}"
            );
            assert_eq!(renewed.as_deref(), Ok("renewed-fixture-token"));
        }
    }
    /// A renewal that never finishes, as a stalled sign-in or cluster would.
    struct Stalled;
    impl Mint for Stalled {
        fn mint<'a>(&'a self, _: Guard<'a>) -> MintFuture<'a> {
            Box::pin(std::future::pending())
        }
    }
    // Waiting for a bearer, the first send and the one retry all spend the caller's budget: once it
    // has passed, nothing more is sent and the caller hears Deadline at its deadline.
    #[tokio::test(start_paused = true)]
    async fn authorization_and_its_one_retry_stay_inside_the_caller_deadline() {
        let first = || Minted {
            token: "first-fixture-token".into(),
            expires: Instant::now() + Duration::from_secs(600),
        };
        let budget = Duration::from_secs(5);
        let sent = Mutex::new(Vec::new());
        let rejected = |bearer: String| {
            sent.lock().unwrap().push(bearer);
            async { Err::<Value, _>(ErrorKind::Authentication) }
        };
        // A renewal that is due, or one for a rejection, stalls past the deadline.
        for due in [true, false] {
            sent.lock().unwrap().clear();
            let transport = fixture_transport(Arc::new(Bearer::minted(first(), Arc::new(Stalled))));
            if due {
                tokio::time::advance(Duration::from_secs(500)).await;
            }
            let start = Instant::now();
            let result = tokio::time::timeout(
                Duration::from_secs(60),
                transport.authorized(start + budget, rejected),
            )
            .await;
            assert_eq!(result, Ok(Err(ErrorKind::Deadline)), "due: {due}");
            assert_eq!(Instant::now() - start, budget, "due: {due}");
            assert_eq!(sent.lock().unwrap().len(), usize::from(!due), "due: {due}");
        }
        // A rejected first send that used up the budget is not retried, however fast the renewal.
        sent.lock().unwrap().clear();
        struct Renew;
        impl Mint for Renew {
            fn mint<'a>(&'a self, _: Guard<'a>) -> MintFuture<'a> {
                Box::pin(async {
                    Ok(Minted {
                        token: "renewed-fixture-token".into(),
                        expires: Instant::now() + Duration::from_secs(600),
                    })
                })
            }
        }
        let transport = fixture_transport(Arc::new(Bearer::minted(first(), Arc::new(Renew))));
        let slow = |bearer: String| {
            sent.lock().unwrap().push(bearer);
            async move {
                tokio::time::sleep(budget).await;
                Err::<Value, _>(ErrorKind::Authentication)
            }
        };
        let result = transport.authorized(Instant::now() + budget, slow).await;
        assert_eq!(result, Err(ErrorKind::Deadline));
        assert_eq!(*sent.lock().unwrap(), ["first-fixture-token"]);
    }
}
