//! Orka's dashboard for a connected cluster, in a Bridge-owned window, signed in.
//!
//! The window loads the dashboard through a loopback proxy that this module owns. The proxy:
//! - listens on 127.0.0.1 on an ephemeral port, only while its window is open;
//! - answers only requests whose Host is exactly its own address, so a rebound name is refused;
//! - forwards nothing until the window has traded a single-use ticket for an HttpOnly,
//!   SameSite=Strict cookie, so another process, user or browser tab reaches no Orka route
//!   through it;
//! - never adds a credential. Orka sees only the bearer the dashboard page sends itself.
//!
//! The page signs in with Orka's own `/login#token=` route. The token is minted for this window
//! alone, for the account the person confirmed, and travels only in the fragment of the one URL
//! handed to the webview. A fragment is never sent in a request, and the dashboard removes it
//! from its address and history before its router runs.
use super::{client::AccountMint, RemoteAccess};
use bridge_runtime_protocol::Uuid;
use http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode, Uri};
use http_body_util::{combinators::BoxBody, BodyExt, Empty, Full};
use hyper::{
    body::{Bytes, Incoming},
    client::conn::http1::SendRequest,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    fmt,
    future::Future,
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::Semaphore, task::JoinSet, time::Instant};

/// Bridge asks for an hour; the server's own expiry is what counts.
pub const DASHBOARD_SECONDS: i64 = 3600;
/// Orka's sign-in route takes the token from this fragment (ui/src/lib/login-return.ts).
pub const SIGN_IN_PATH: &str = "/login";
pub const SIGN_IN_FRAGMENT: &str = "token=";
const COOKIE: &str = "bridge-dashboard";
const OPEN_PREFIX: &str = "/.bridge/open/";
const BRIDGE_PREFIX: &str = "/.bridge/";
const MAX_CONNECTIONS: usize = 32;
const HEADER_TIMEOUT: Duration = Duration::from_secs(15);
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

pub type ProxyBody = BoxBody<Bytes, hyper::Error>;
/// One HTTP/1 link to Orka. `guard` owns whatever carries it; dropping it closes the stream.
pub struct Link {
    pub sender: SendRequest<ProxyBody>,
    pub guard: Box<dyn Send>,
}
pub type OpenFuture<'a> = Pin<Box<dyn Future<Output = Result<Link, ()>> + Send + 'a>>;
/// Where the proxy's requests go: a fresh validated Pod stream for a cluster.
pub trait Upstream: Send + Sync + 'static {
    fn open(&self) -> OpenFuture<'_>;
}

/// A token minted for one dashboard window. Never printed, logged or stored by Bridge.
pub struct DashboardToken {
    secret: String,
    expires: Instant,
}
impl fmt::Debug for DashboardToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DashboardToken(<redacted>)")
    }
}
impl DashboardToken {
    pub fn expires(&self) -> Instant {
        self.expires
    }
    /// Orka reads the fragment as is, without decoding: only a token that needs no escaping
    /// can travel there. A ServiceAccount JWT is base64url segments separated by dots.
    fn fragment_safe(secret: &str) -> bool {
        !secret.is_empty()
            && secret.len() <= 16 * 1024
            && secret
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }
    #[cfg(test)]
    pub(crate) fn fixture(secret: &str) -> Self {
        Self {
            secret: secret.into(),
            expires: Instant::now() + Duration::from_secs(DASHBOARD_SECONDS as u64),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DashboardRefusal {
    /// The access uses a kubeconfig credential: Bridge cannot mint a token just for the window.
    NeedsServiceAccount,
    /// The access is lost, or the token could not be had.
    Failed,
}
impl RemoteAccess {
    /// Bridge opens the dashboard signed in only for a ServiceAccount it mints tokens for, never
    /// with the person's own kubeconfig credential.
    pub fn dashboard_account(&self) -> bool {
        self.account.is_some()
    }
    /// A separate token for the dashboard window, for the account the person confirmed. It is
    /// rechecked as Use checked the first: the same installation, subject and permissions.
    pub async fn dashboard_token(&self) -> Result<DashboardToken, DashboardRefusal> {
        let account: &Arc<AccountMint> = self
            .account
            .as_ref()
            .ok_or(DashboardRefusal::NeedsServiceAccount)?;
        if self.lost() {
            return Err(DashboardRefusal::Failed);
        }
        let minted = account
            .issue(DASHBOARD_SECONDS, None)
            .await
            .map_err(|_| DashboardRefusal::Failed)?;
        if !DashboardToken::fragment_safe(&minted.token) || minted.expires <= Instant::now() {
            return Err(DashboardRefusal::Failed);
        }
        Ok(DashboardToken {
            secret: minted.token,
            expires: minted.expires,
        })
    }
    /// The installation this access confirmed, reached afresh for each browser connection.
    pub fn dashboard_upstream(&self) -> Arc<dyn Upstream> {
        Arc::new(super::forward::PodDashboard {
            creator: self.creator.clone(),
            binding: self.binding().clone(),
        })
    }
}

/// Orka could not be reached or answered something other than its sign-in page or a 404.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreachable;

/// Whether the installation serves the dashboard. Orka answers its sign-in page whenever the
/// dashboard is on and 404 when it is off (cmd/cli/dashboard.go probes the same way).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Served {
    Yes,
    No,
}
pub async fn probe(upstream: &dyn Upstream) -> Result<Served, Unreachable> {
    let probed = tokio::time::timeout(PROBE_TIMEOUT, async {
        let mut link = upstream.open().await?;
        link.sender.ready().await.map_err(|_| ())?;
        let request = Request::get(SIGN_IN_PATH)
            .header(header::HOST, "orka")
            .header(header::ACCEPT, "text/html")
            .body(empty())
            .map_err(|_| ())?;
        let response = link.sender.send_request(request).await.map_err(|_| ())?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(Served::No),
            status if status.is_success() => Ok(Served::Yes),
            _ => Err(()),
        }
    })
    .await;
    match probed {
        Ok(Ok(served)) => Ok(served),
        _ => Err(Unreachable),
    }
}

/// The URL that signs the window in. Its token is only in the fragment; printing it redacts it.
pub struct SignIn(String);
impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignIn(<redacted>)")
    }
}
impl SignIn {
    pub fn url(&self) -> reqwest::Url {
        reqwest::Url::parse(&self.0).expect("a sign-in URL is built from checked parts")
    }
}

/// What the proxy decides about a request before anything reaches Orka.
#[derive(Debug, PartialEq, Eq)]
enum Admit {
    Refuse(StatusCode),
    SignIn,
    Forward,
}
struct Gate {
    host: String,
    /// `http://` and `host`: the only Origin this window's page sends.
    origin: String,
    cookie: String,
    ticket: Mutex<Option<String>>,
}
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}
fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
impl Gate {
    fn admit(&self, method: &Method, uri: &Uri, headers: &HeaderMap) -> Admit {
        // Only origin-form requests to exactly this address: a rebound name, an absolute-form
        // proxy request or a second Host is not this window's.
        let mut hosts = headers.get_all(header::HOST).iter();
        let host_ok = hosts
            .next()
            .is_some_and(|h| same(h.as_bytes(), self.host.as_bytes()))
            && hosts.next().is_none();
        if uri.scheme().is_some() || uri.authority().is_some() || !host_ok {
            return Admit::Refuse(StatusCode::MISDIRECTED_REQUEST);
        }
        let path = uri.path();
        if let Some(offered) = path.strip_prefix(OPEN_PREFIX) {
            if method != Method::GET || uri.query().is_some() {
                return Admit::Refuse(StatusCode::FORBIDDEN);
            }
            let mut ticket = self.ticket.lock().unwrap();
            if ticket
                .as_deref()
                .is_some_and(|t| same(t.as_bytes(), offered.as_bytes()))
            {
                *ticket = None;
                return Admit::SignIn;
            }
            return Admit::Refuse(StatusCode::FORBIDDEN);
        }
        if path.starts_with(BRIDGE_PREFIX) {
            return Admit::Refuse(StatusCode::NOT_FOUND);
        }
        // Defence in depth for writes: only this origin's own page may send anything with an
        // Origin, and a non-GET must say it is same-origin. Preflights are never answered.
        let origin = headers.get(header::ORIGIN);
        if origin.is_some_and(|o| !same(o.as_bytes(), self.origin.as_bytes())) {
            return Admit::Refuse(StatusCode::FORBIDDEN);
        }
        if method == Method::OPTIONS || method == Method::CONNECT || method == Method::TRACE {
            return Admit::Refuse(StatusCode::METHOD_NOT_ALLOWED);
        }
        let safe = method == Method::GET || method == Method::HEAD;
        let same_site = headers
            .get("sec-fetch-site")
            .is_some_and(|v| v.as_bytes() == b"same-origin");
        if !safe && origin.is_none() && !same_site {
            return Admit::Refuse(StatusCode::FORBIDDEN);
        }
        if !safe && bridge_owned(path) {
            return Admit::Refuse(StatusCode::FORBIDDEN);
        }
        let admitted = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .any(|(name, value)| name == COOKIE && same(value.as_bytes(), self.cookie.as_bytes()));
        if admitted {
            Admit::Forward
        } else {
            Admit::Refuse(StatusCode::FORBIDDEN)
        }
    }
}

/// Bridge's own runs, conversations and agents (`bridge-*` names) are changed only by Bridge: the
/// dashboard may read them, never cancel, delete, decide or fork them mid-flight. Orka's router
/// ignores case and repeated or trailing slashes and matches the decoded path, so this does too;
/// a path that does not decode is refused.
fn bridge_owned(path: &str) -> bool {
    let Some(decoded) = percent_decoded(path) else {
        return true;
    };
    let decoded = decoded.to_ascii_lowercase();
    let mut parts = decoded.split('/').filter(|part| !part.is_empty());
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("api"), Some("v1"), Some("tasks" | "sessions" | "agents" | "chat"), Some(name))
            if name.starts_with("bridge-")
    )
}
fn percent_decoded(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The window's loopback proxy. Dropping or stopping it closes the listener, every browser
/// connection and every Orka stream it opened.
pub struct Proxy {
    address: SocketAddr,
    gate: Arc<Gate>,
    task: tokio::task::AbortHandle,
}
impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proxy")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}
impl Proxy {
    pub async fn start(upstream: Arc<dyn Upstream>) -> std::io::Result<Arc<Self>> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let gate = Arc::new(Gate {
            host: address.to_string(),
            origin: format!("http://{address}"),
            cookie: secret(),
            ticket: Mutex::new(None),
        });
        let served = gate.clone();
        let task = tokio::spawn(async move {
            let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((stream, peer)) = accepted else {
                            // Out of descriptors, say: back off rather than spin.
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        };
                        // Bound to loopback; anything else is refused outright.
                        if !peer.ip().is_loopback() {
                            continue;
                        }
                        let Ok(permit) = limit.clone().try_acquire_owned() else { continue };
                        let (gate, upstream) = (served.clone(), upstream.clone());
                        connections.spawn(async move {
                            let _permit = permit;
                            serve(stream, gate, upstream).await;
                        });
                    }
                    Some(_) = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        })
        .abort_handle();
        Ok(Arc::new(Self {
            address,
            gate,
            task,
        }))
    }
    pub fn address(&self) -> SocketAddr {
        self.address
    }
    /// Issues a fresh single-use ticket, replacing any unused one, and the URL that spends it
    /// and hands Orka's sign-in page the token in its fragment.
    pub fn sign_in(&self, token: &DashboardToken) -> Result<SignIn, DashboardRefusal> {
        if !DashboardToken::fragment_safe(&token.secret) {
            return Err(DashboardRefusal::Failed);
        }
        let ticket = secret();
        *self.gate.ticket.lock().unwrap() = Some(ticket.clone());
        Ok(SignIn(format!(
            "http://{}{OPEN_PREFIX}{ticket}#{SIGN_IN_FRAGMENT}{}",
            self.address, token.secret
        )))
    }
    /// Only this proxy's own origin. Everything else, including Orka's links elsewhere and
    /// provider sign-in pages, stays out of the window.
    pub fn allows(&self, url: &reqwest::Url) -> bool {
        navigation_allowed(self.address.port(), url)
    }
    pub fn stop(&self) {
        self.task.abort();
        *self.gate.ticket.lock().unwrap() = None;
    }
}
pub fn navigation_allowed(port: u16, url: &reqwest::Url) -> bool {
    url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port() == Some(port)
        && url.username().is_empty()
        && url.password().is_none()
}

async fn serve(stream: tokio::net::TcpStream, gate: Arc<Gate>, upstream: Arc<dyn Upstream>) {
    // One Orka stream per browser connection, opened only once a request is admitted.
    let link = Arc::new(tokio::sync::Mutex::new(None::<Link>));
    let service = hyper::service::service_fn(move |request| {
        let (gate, upstream, link) = (gate.clone(), upstream.clone(), link.clone());
        async move { Ok::<_, Infallible>(handle(request, &gate, &*upstream, &link).await) }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

async fn handle(
    request: Request<Incoming>,
    gate: &Gate,
    upstream: &dyn Upstream,
    link: &tokio::sync::Mutex<Option<Link>>,
) -> Response<ProxyBody> {
    match gate.admit(request.method(), request.uri(), request.headers()) {
        Admit::Refuse(status) => plain(status),
        Admit::SignIn => signed_in(&gate.cookie),
        Admit::Forward => forward(request, upstream, link).await,
    }
}

/// Strips what belongs to this hop: the window's cookie never reaches Orka, and Orka cannot set
/// cookies on this origin.
fn strip(headers: &mut HeaderMap, request: bool) {
    let listed: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|name| header::HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in listed {
        headers.remove(name);
    }
    for name in [
        header::CONNECTION,
        header::PROXY_AUTHORIZATION,
        header::TE,
        header::TRAILER,
        header::TRANSFER_ENCODING,
        header::UPGRADE,
    ] {
        headers.remove(name);
    }
    headers.remove("keep-alive");
    headers.remove("proxy-connection");
    if !request {
        // Orka allows any origin by default; the window needs none, so none is ever granted.
        let cors: Vec<_> = headers
            .keys()
            .filter(|name| name.as_str().starts_with("access-control-"))
            .cloned()
            .collect();
        for name in cors {
            headers.remove(name);
        }
    }
    headers.remove(if request {
        header::COOKIE
    } else {
        header::SET_COOKIE
    });
}

async fn forward(
    request: Request<Incoming>,
    upstream: &dyn Upstream,
    link: &tokio::sync::Mutex<Option<Link>>,
) -> Response<ProxyBody> {
    let (mut parts, body) = request.into_parts();
    strip(&mut parts.headers, true);
    let request = Request::from_parts(parts, body.boxed());
    let mut current = link.lock().await;
    if current.as_ref().is_none_or(|l| l.sender.is_closed()) {
        *current = None;
        match upstream.open().await {
            Ok(opened) => *current = Some(opened),
            Err(()) => return plain(StatusCode::BAD_GATEWAY),
        }
    }
    let sender = &mut current.as_mut().unwrap().sender;
    // A request is sent at most once: its body cannot be replayed on another stream.
    let sent = match sender.ready().await {
        Ok(()) => sender.send_request(request).await,
        Err(error) => Err(error),
    };
    match sent {
        Ok(response) => {
            let (mut parts, body) = response.into_parts();
            strip(&mut parts.headers, false);
            Response::from_parts(parts, body.boxed())
        }
        Err(_) => {
            *current = None;
            plain(StatusCode::BAD_GATEWAY)
        }
    }
}

fn empty() -> ProxyBody {
    Empty::new().map_err(|never| match never {}).boxed()
}
fn quiet(mut response: Response<ProxyBody>) -> Response<ProxyBody> {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}
fn plain(status: StatusCode) -> Response<ProxyBody> {
    let text = match status {
        StatusCode::BAD_GATEWAY => "Bridge couldn't reach Orka on this cluster.",
        StatusCode::MISDIRECTED_REQUEST => "This address answers only its own name.",
        StatusCode::METHOD_NOT_ALLOWED => "This method isn't used by the dashboard.",
        _ => "This address works only in Bridge's dashboard window.",
    };
    let mut response = Response::new(Full::new(Bytes::from(text)).map_err(|n| match n {}).boxed());
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    quiet(response)
}
/// Spends the ticket: sets the window's cookie and continues to Orka's sign-in page. The
/// location has no fragment, so the browser keeps the one it was given, with the token.
fn signed_in(cookie: &str) -> Response<ProxyBody> {
    let mut response = Response::new(empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    let headers = response.headers_mut();
    headers.insert(header::LOCATION, HeaderValue::from_static(SIGN_IN_PATH));
    headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{COOKIE}={cookie}; Path=/; HttpOnly; SameSite=Strict"
        ))
        .expect("the cookie is hex"),
    );
    quiet(response)
}

#[cfg(test)]
#[path = "dashboard_tests.rs"]
mod tests;
