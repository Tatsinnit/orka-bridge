//! The dashboard proxy's trust boundary, against an in-process stand-in for Orka.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const TOKEN: &str = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJmaXh0dXJlIn0.c2lnbmF0dXJl";

/// Stands in for Orka: answers each request with the headers it received, as JSON, and counts
/// the streams opened to it. `status` is what `/login` answers.
struct FakeOrka {
    opens: AtomicUsize,
    alive: Arc<AtomicBool>,
    login: StatusCode,
}
struct Alive(Arc<AtomicBool>);
impl Drop for Alive {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
impl FakeOrka {
    fn new(login: StatusCode) -> Arc<Self> {
        Arc::new(Self {
            opens: AtomicUsize::new(0),
            alive: Arc::new(AtomicBool::new(false)),
            login,
        })
    }
}
impl Upstream for FakeOrka {
    fn open(&self) -> OpenFuture<'_> {
        Box::pin(async move {
            self.opens.fetch_add(1, Ordering::SeqCst);
            let (client, server) = tokio::io::duplex(64 * 1024);
            let login = self.login;
            let service =
                hyper::service::service_fn(move |request: Request<Incoming>| async move {
                    let seen: serde_json::Map<String, serde_json::Value> = request
                        .headers()
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").into()))
                        .collect();
                    let mut response = Response::new(Full::new(Bytes::from(
                        serde_json::json!({"path": request.uri().to_string(), "headers": seen})
                            .to_string(),
                    )));
                    if request.uri().path() == "/login" {
                        *response.status_mut() = login;
                    }
                    response
                        .headers_mut()
                        .insert(header::SET_COOKIE, HeaderValue::from_static("orka=1"));
                    // Orka's default CORS policy.
                    response.headers_mut().insert(
                        header::ACCESS_CONTROL_ALLOW_ORIGIN,
                        HeaderValue::from_static("*"),
                    );
                    Ok::<_, Infallible>(response)
                });
            tokio::spawn(
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(server), service),
            );
            let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(client))
                .await
                .map_err(|_| ())?;
            self.alive.store(true, Ordering::SeqCst);
            let alive = Alive(self.alive.clone());
            let driver = tokio::spawn(async move {
                let _alive = alive;
                let _ = connection.await;
            });
            struct Abort(tokio::task::JoinHandle<()>);
            impl Drop for Abort {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            Ok(Link {
                sender,
                guard: Box::new(Abort(driver)),
            })
        })
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}
/// A browser stand-in with full control of Host and Cookie.
async fn send(proxy: &Proxy, path: &str, headers: &[(&str, &str)]) -> Reply {
    send_as(proxy, Method::GET, path, headers).await
}
async fn send_as(proxy: &Proxy, method: Method, path: &str, headers: &[(&str, &str)]) -> Reply {
    let stream = tokio::net::TcpStream::connect(proxy.address())
        .await
        .unwrap();
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake::<_, Empty<Bytes>>(TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(connection);
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = sender
        .send_request(request.body(Empty::new()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Reply {
        status,
        headers,
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}
fn host(proxy: &Proxy) -> String {
    proxy.address().to_string()
}
/// Signs the window in as a webview would: requests the URL without its fragment.
async fn signed_in(proxy: &Proxy) -> String {
    let url = proxy
        .sign_in(&DashboardToken::fixture(TOKEN))
        .unwrap()
        .url();
    let reply = send(proxy, url.path(), &[("host", &host(proxy))]).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let cookie = reply.headers[header::SET_COOKIE].to_str().unwrap();
    cookie.split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn listens_only_on_loopback_on_an_ephemeral_port() {
    let proxy = Proxy::start(FakeOrka::new(StatusCode::OK)).await.unwrap();
    assert_eq!(
        proxy.address().ip(),
        std::net::IpAddr::V4(Ipv4Addr::LOCALHOST)
    );
    assert_ne!(proxy.address().port(), 0);
    let other = Proxy::start(FakeOrka::new(StatusCode::OK)).await.unwrap();
    assert_ne!(proxy.address(), other.address());
}

#[tokio::test]
async fn refuses_any_other_host_before_reaching_orka() {
    let orka = FakeOrka::new(StatusCode::OK);
    let proxy = Proxy::start(orka.clone()).await.unwrap();
    let cookie = signed_in(&proxy).await;
    let port = proxy.address().port();
    // A rebound name, another loopback spelling, a wrong port and a missing Host are all refused.
    for wrong in [
        format!("attacker.example:{port}"),
        format!("localhost:{port}"),
        "127.0.0.1".into(),
        format!("127.0.0.1:{}", port.wrapping_add(1)),
    ] {
        let reply = send(
            &proxy,
            "/api/v1/tasks",
            &[("host", &wrong), ("cookie", &cookie)],
        )
        .await;
        assert_eq!(reply.status, StatusCode::MISDIRECTED_REQUEST, "{wrong}");
    }
    let reply = send(&proxy, "/api/v1/tasks", &[("cookie", &cookie)]).await;
    assert_eq!(reply.status, StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(orka.opens.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn refuses_requests_without_the_window_cookie_before_reaching_orka() {
    let orka = FakeOrka::new(StatusCode::OK);
    let proxy = Proxy::start(orka.clone()).await.unwrap();
    let host = host(&proxy);
    for headers in [
        vec![("host", host.as_str())],
        vec![
            ("host", host.as_str()),
            ("cookie", "bridge-dashboard=guess"),
        ],
        vec![("host", host.as_str()), ("cookie", "other=1")],
        // A bearer alone is not the window: another process with a token still gets nothing.
        vec![
            ("host", host.as_str()),
            ("authorization", "Bearer someone-elses"),
        ],
    ] {
        for path in [
            "/",
            "/login",
            "/api/v1/tasks",
            "/healthz",
            "/assets/index.js",
        ] {
            let reply = send(&proxy, path, &headers).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path} {headers:?}");
        }
    }
    assert_eq!(orka.opens.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_ticket_is_single_use_and_sets_an_httponly_same_site_strict_cookie() {
    let orka = FakeOrka::new(StatusCode::OK);
    let proxy = Proxy::start(orka.clone()).await.unwrap();
    let url = proxy
        .sign_in(&DashboardToken::fixture(TOKEN))
        .unwrap()
        .url();
    let host = host(&proxy);
    // A wrong ticket does not spend the real one.
    let wrong = send(&proxy, "/.bridge/open/0123456789abcdef", &[("host", &host)]).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let first = send(&proxy, url.path(), &[("host", &host)]).await;
    assert_eq!(first.status, StatusCode::SEE_OTHER);
    assert_eq!(first.headers[header::LOCATION], "/login");
    assert_eq!(first.headers[header::CACHE_CONTROL], "no-store");
    let cookie = first.headers[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("bridge-dashboard="), "{cookie}");
    assert!(
        cookie.ends_with("; Path=/; HttpOnly; SameSite=Strict"),
        "{cookie}"
    );
    let again = send(&proxy, url.path(), &[("host", &host)]).await;
    assert_eq!(again.status, StatusCode::FORBIDDEN);
    // Reopening issues a new ticket and leaves the old one spent.
    let next = proxy
        .sign_in(&DashboardToken::fixture(TOKEN))
        .unwrap()
        .url();
    assert_ne!(next.path(), url.path());
    assert_eq!(
        send(&proxy, next.path(), &[("host", &host)]).await.status,
        StatusCode::SEE_OTHER
    );
    // Bridge's own paths are never forwarded.
    let pair = cookie.split(';').next().unwrap();
    let bridge = send(
        &proxy,
        "/.bridge/other",
        &[("host", &host), ("cookie", pair)],
    )
    .await;
    assert_eq!(bridge.status, StatusCode::NOT_FOUND);
    assert_eq!(orka.opens.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_token_travels_only_in_the_sign_in_fragment() {
    let proxy = Proxy::start(FakeOrka::new(StatusCode::OK)).await.unwrap();
    let token = DashboardToken::fixture(TOKEN);
    let sign_in = proxy.sign_in(&token).unwrap();
    let url = sign_in.url();
    assert_eq!(url.fragment(), Some(format!("token={TOKEN}").as_str()));
    // What a webview sends is the path and query: neither carries the token.
    assert!(!url.path().contains(TOKEN));
    assert!(url.query().is_none());
    assert!(!format!("{sign_in:?} {token:?} {proxy:?}").contains(TOKEN));
    let reply = send(&proxy, url.path(), &[("host", &host(&proxy))]).await;
    for value in reply.headers.values() {
        assert!(!value.to_str().unwrap().contains(TOKEN));
    }
    // A token that would need escaping is never put in a URL.
    for unsafe_token in ["a&b", "a#b", "a b", "a%2e", ""] {
        assert!(
            proxy
                .sign_in(&DashboardToken::fixture(unsafe_token))
                .is_err(),
            "{unsafe_token}"
        );
    }
}

#[tokio::test]
async fn forwards_the_page_request_without_adding_a_credential_or_the_cookie() {
    let orka = FakeOrka::new(StatusCode::OK);
    let proxy = Proxy::start(orka.clone()).await.unwrap();
    let cookie = signed_in(&proxy).await;
    let host = host(&proxy);
    let reply = send(
        &proxy,
        "/api/v1/tasks?namespace=agents",
        &[("host", &host), ("cookie", &cookie)],
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    let seen: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(seen["path"], "/api/v1/tasks?namespace=agents");
    assert!(seen["headers"].get("authorization").is_none(), "{seen}");
    assert!(seen["headers"].get("cookie").is_none(), "{seen}");
    // Orka cannot set cookies on the window's origin, nor grant another origin access.
    assert!(reply.headers.get(header::SET_COOKIE).is_none());
    assert!(reply
        .headers
        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());
    let reply = send(
        &proxy,
        "/api/v1/auth/validate",
        &[
            ("host", &host),
            ("cookie", &cookie),
            ("authorization", "Bearer page-own"),
        ],
    )
    .await;
    let seen: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(seen["headers"]["authorization"], "Bearer page-own");
    assert!(orka.opens.load(Ordering::SeqCst) >= 1);
}

#[test]
fn navigation_is_locked_to_the_proxy_origin() {
    let port = 49_152;
    let allowed = |url: &str| navigation_allowed(port, &reqwest::Url::parse(url).unwrap());
    assert!(allowed("http://127.0.0.1:49152/"));
    assert!(allowed("http://127.0.0.1:49152/tasks/x?y=1#z"));
    for url in [
        "https://127.0.0.1:49152/",
        "http://localhost:49152/",
        "http://127.0.0.1:49153/",
        "http://127.0.0.1/",
        "http://user@127.0.0.1:49152/",
        "http://user:pass@127.0.0.1:49152/",
        "http://[::1]:49152/",
        "https://github.com/",
        "https://login.microsoftonline.com/",
        "about:blank",
        "data:text/html,hi",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "tauri://localhost/",
        "http://tauri.localhost/",
        "ipc://localhost/",
    ] {
        assert!(!allowed(url), "{url}");
    }
}

#[tokio::test]
async fn stopping_closes_the_listener_and_every_orka_stream() {
    let orka = FakeOrka::new(StatusCode::OK);
    let proxy = Proxy::start(orka.clone()).await.unwrap();
    let cookie = signed_in(&proxy).await;
    let address = proxy.address();
    let reply = send(
        &proxy,
        "/api/v1/tasks",
        &[("host", &host(&proxy)), ("cookie", &cookie)],
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    proxy.stop();
    for _ in 0..200 {
        if !orka.alive.load(Ordering::SeqCst)
            && tokio::net::TcpStream::connect(address).await.is_err()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !orka.alive.load(Ordering::SeqCst),
        "the Orka stream outlived the window"
    );
    assert!(tokio::net::TcpStream::connect(address).await.is_err());
    // A stopped proxy spends no ticket issued before it stopped.
    assert!(proxy.gate.ticket.lock().unwrap().is_none());
}

#[tokio::test]
async fn dropping_the_proxy_closes_its_listener() {
    let proxy = Proxy::start(FakeOrka::new(StatusCode::OK)).await.unwrap();
    let address = proxy.address();
    drop(proxy);
    for _ in 0..200 {
        if tokio::net::TcpStream::connect(address).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the listener outlived its proxy");
}

#[tokio::test]
async fn the_probe_reads_whether_orka_serves_the_dashboard() {
    assert_eq!(
        probe(&*FakeOrka::new(StatusCode::OK)).await,
        Ok(Served::Yes)
    );
    assert_eq!(
        probe(&*FakeOrka::new(StatusCode::NOT_FOUND)).await,
        Ok(Served::No)
    );
    // A sign-in wall or a server error says nothing either way.
    assert_eq!(
        probe(&*FakeOrka::new(StatusCode::FOUND)).await,
        Err(Unreachable)
    );
    assert_eq!(
        probe(&*FakeOrka::new(StatusCode::INTERNAL_SERVER_ERROR)).await,
        Err(Unreachable)
    );
}

#[tokio::test]
async fn writes_need_the_windows_own_origin_and_preflights_are_refused() {
    let orka = FakeOrka::new(StatusCode::OK);
    let proxy = Proxy::start(orka.clone()).await.unwrap();
    let cookie = signed_in(&proxy).await;
    let host = host(&proxy);
    let own = format!("http://{host}");
    let base = [("host", host.as_str()), ("cookie", cookie.as_str())];
    let with = |extra: &[(&'static str, &str)]| -> Vec<(&str, String)> {
        base.iter()
            .map(|(k, v)| (*k, v.to_string()))
            .chain(extra.iter().map(|(k, v)| (*k, v.to_string())))
            .collect()
    };
    async fn go(proxy: &Proxy, method: Method, headers: Vec<(&str, String)>) -> StatusCode {
        let headers: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        send_as(proxy, method, "/api/v1/tasks", &headers)
            .await
            .status
    }
    // Refused before reaching Orka: a foreign Origin on any method, a write that does not say it
    // is same-origin, and every preflight.
    assert_eq!(
        go(
            &proxy,
            Method::GET,
            with(&[("origin", "https://attacker.example")])
        )
        .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        go(&proxy, Method::POST, with(&[("origin", "null")])).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        go(&proxy, Method::POST, with(&[])).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        go(
            &proxy,
            Method::DELETE,
            with(&[("sec-fetch-site", "cross-site")])
        )
        .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        go(&proxy, Method::OPTIONS, with(&[("origin", &own)])).await,
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(orka.opens.load(Ordering::SeqCst), 0);
    // The window's own page: its Origin, or a same-origin fetch.
    assert_eq!(
        go(&proxy, Method::POST, with(&[("origin", &own)])).await,
        StatusCode::OK
    );
    assert_eq!(
        go(
            &proxy,
            Method::DELETE,
            with(&[("sec-fetch-site", "same-origin")])
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(go(&proxy, Method::GET, with(&[])).await, StatusCode::OK);
}

#[tokio::test]
async fn bridges_own_runs_and_conversations_are_read_only_in_the_dashboard() {
    let orka = FakeOrka::new(StatusCode::OK);
    let proxy = Proxy::start(orka.clone()).await.unwrap();
    let cookie = signed_in(&proxy).await;
    let host = host(&proxy);
    let own = format!("http://{host}");
    let headers = [
        ("host", host.as_str()),
        ("cookie", cookie.as_str()),
        ("origin", own.as_str()),
    ];
    for (method, path) in [
        (
            Method::DELETE,
            "/api/v1/tasks/bridge-task-0123?namespace=agents",
        ),
        (Method::POST, "/api/v1/tasks/bridge-chat-0123/cancel"),
        (
            Method::POST,
            "/api/v1/tasks/bridge-run-0123/approvals/a/decision",
        ),
        (Method::POST, "/api/v1/tasks/bridge-nav-0123/fork"),
        (Method::DELETE, "/api/v1/sessions/bridge-chat-0123"),
        (Method::DELETE, "/api/v1/agents/bridge-run-0123"),
        (Method::DELETE, "/api/v1/chat/bridge-nav-0123"),
        // Spelled differently, the same resource to Orka's router.
        (Method::DELETE, "/api/v1/tasks/%62ridge-task-0123"),
        (Method::DELETE, "/api//v1/tasks/bridge-task-0123"),
        (Method::DELETE, "/api/v1/tasks/%zz"),
        (Method::DELETE, "/API/V1/Tasks/bridge-task-0123/"),
        (Method::POST, "/api/v1/sessions/bridge-chat-0123/cancel"),
    ] {
        assert_eq!(
            send_as(&proxy, method, path, &headers).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    assert_eq!(orka.opens.load(Ordering::SeqCst), 0);
    // Reading them, and changing the person's own, still works.
    assert_eq!(
        send(&proxy, "/api/v1/tasks/bridge-task-0123", &headers)
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        send_as(&proxy, Method::DELETE, "/api/v1/tasks/my-task", &headers)
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        send_as(&proxy, Method::POST, "/api/v1/tasks", &headers)
            .await
            .status,
        StatusCode::OK
    );
}
