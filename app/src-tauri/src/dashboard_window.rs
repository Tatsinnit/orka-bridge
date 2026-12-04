//! One Bridge-owned window per place on Orka's dashboard, signed in.
//!
//! The window loads remote content, so it is given nothing of Bridge's: no capability names its
//! label, so no Bridge or core command answers it; navigation stays on its own proxy's origin;
//! new windows and downloads are refused; its storage is memory-only; devtools exist only in
//! debug builds. Its proxy and token live exactly as long as the window and its place's access.
use bridge_engine::clusters::{
    commands::ClusterSession,
    dashboard::{self, DashboardRefusal, Proxy, Served},
    RemoteAccess,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{webview::NewWindowResponse, Manager, WebviewUrl, WebviewWindowBuilder};
use tokio::time::Instant;

/// Reopening within this much of the token's expiry signs the window in again.
const RESIGN: Duration = Duration::from_secs(5 * 60);
const WATCH: Duration = Duration::from_secs(2);
pub const LABEL_PREFIX: &str = "dashboard-";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Opened,
    DashboardOff,
    NeedsServiceAccount,
    NotConnected,
    Failed,
}
#[derive(Debug, Serialize)]
pub struct DashboardReply {
    pub outcome: Outcome,
}
impl From<Outcome> for DashboardReply {
    fn from(outcome: Outcome) -> Self {
        Self { outcome }
    }
}

struct Open {
    label: String,
    proxy: Arc<Proxy>,
    access: Arc<RemoteAccess>,
    expires: Instant,
}
#[derive(Default)]
pub struct Dashboards {
    open: Mutex<HashMap<String, Open>>,
    /// One open at a time, so two quick presses never make two windows.
    opening: tokio::sync::Mutex<()>,
    next: AtomicU64,
}
impl Dashboards {
    /// Closes every dashboard window and stops its proxy: Bridge is quitting.
    pub fn close_all<R: tauri::Runtime>(&self, app: &tauri::AppHandle<R>) {
        let open: Vec<_> = self.open.lock().unwrap().drain().collect();
        for (_, open) in open {
            open.proxy.stop();
            if let Some(window) = app.get_webview_window(&open.label) {
                let _ = window.destroy();
            }
        }
    }
    fn forget(&self, key: &str, label: &str) {
        let mut open = self.open.lock().unwrap();
        if open.get(key).is_some_and(|o| o.label == label) {
            if let Some(open) = open.remove(key) {
                open.proxy.stop();
            }
        }
    }
}

fn focus<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

pub async fn open(
    app: &tauri::AppHandle,
    session: &ClusterSession,
    dashboards: &Arc<Dashboards>,
    key: &str,
) -> DashboardReply {
    let _opening = dashboards.opening.lock().await;
    let Some(access) = session.dashboard_access(key) else {
        return Outcome::NotConnected.into();
    };
    if !access.dashboard_account() {
        return Outcome::NeedsServiceAccount.into();
    }
    // Reopening focuses the window; near its token's expiry it signs in again first.
    let existing = {
        let open = dashboards.open.lock().unwrap();
        open.get(key).map(|o| {
            (
                o.label.clone(),
                o.proxy.clone(),
                Arc::ptr_eq(&o.access, &access),
                o.expires,
            )
        })
    };
    if let Some((label, proxy, same, expires)) = existing {
        match app.get_webview_window(&label) {
            Some(window) if same => {
                if expires.saturating_duration_since(Instant::now()) > RESIGN {
                    focus(&window);
                    return Outcome::Opened.into();
                }
                let token = match access.dashboard_token().await {
                    Ok(token) => token,
                    Err(refusal) => return refused(refusal),
                };
                let Ok(sign_in) = proxy.sign_in(&token) else {
                    return Outcome::Failed.into();
                };
                if window.navigate(sign_in.url()).is_err() {
                    return Outcome::Failed.into();
                }
                if let Some(open) = dashboards.open.lock().unwrap().get_mut(key) {
                    open.expires = token.expires();
                }
                focus(&window);
                return Outcome::Opened.into();
            }
            window => {
                dashboards.forget(key, &label);
                if let Some(window) = window {
                    let _ = window.destroy();
                }
            }
        }
    }
    let upstream = access.dashboard_upstream();
    match dashboard::probe(&*upstream).await {
        Ok(Served::Yes) => {}
        Ok(Served::No) => return Outcome::DashboardOff.into(),
        Err(dashboard::Unreachable) => return Outcome::Failed.into(),
    }
    let token = match access.dashboard_token().await {
        Ok(token) => token,
        Err(refusal) => return refused(refusal),
    };
    let Ok(proxy) = Proxy::start(upstream).await else {
        return Outcome::Failed.into();
    };
    let Ok(sign_in) = proxy.sign_in(&token) else {
        return Outcome::Failed.into();
    };
    let label = format!(
        "{LABEL_PREFIX}{}",
        dashboards.next.fetch_add(1, Ordering::Relaxed)
    );
    let allowed = proxy.clone();
    let built = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(sign_in.url()))
        .title(format!(
            "Orka dashboard · {}",
            access.binding().context_name
        ))
        .inner_size(1280.0, 800.0)
        .min_inner_size(540.0, 640.0)
        .incognito(true)
        .devtools(cfg!(debug_assertions))
        .on_navigation(move |url| allowed.allows(url))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .build();
    let window = match built {
        Ok(window) => window,
        Err(_) => {
            proxy.stop();
            return Outcome::Failed.into();
        }
    };
    {
        let (dashboards, key, label, proxy) = (
            dashboards.clone(),
            key.to_owned(),
            label.clone(),
            proxy.clone(),
        );
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                proxy.stop();
                dashboards.forget(&key, &label);
            }
        });
    }
    dashboards.open.lock().unwrap().insert(
        key.to_owned(),
        Open {
            label: label.clone(),
            proxy,
            access: access.clone(),
            expires: token.expires(),
        },
    );
    watch(app.clone(), session.clone(), key.to_owned(), label, access);
    Outcome::Opened.into()
}

fn refused(refusal: DashboardRefusal) -> DashboardReply {
    match refusal {
        DashboardRefusal::NeedsServiceAccount => Outcome::NeedsServiceAccount,
        DashboardRefusal::Failed => Outcome::Failed,
    }
    .into()
}

/// Closes the window once its place is switched, removed, replaced or loses access.
fn watch(
    app: tauri::AppHandle,
    session: ClusterSession,
    key: String,
    label: String,
    access: Arc<RemoteAccess>,
) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(WATCH).await;
            let Some(window) = app.get_webview_window(&label) else {
                return;
            };
            if !session
                .dashboard_access(&key)
                .is_some_and(|current| Arc::ptr_eq(&current, &access))
            {
                let _ = window.destroy();
                return;
            }
        }
    });
}
