//! ID-only desktop boundary. Credentials and confirmed access stay in this native owner.
use super::credentials::ExecOwner;
use super::*;
use kube::config::Kubeconfig;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::Mutex;

const READ_LIMIT: Duration = Duration::from_secs(10);
const UNKNOWN_CONFIGURATION: ClusterFailure = ClusterFailure {
    check: Check::Configuration,
    result: CheckResult::Unknown,
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AccessStatus {
    Connected,
    NeedServiceAccount,
    Denied,
    Unavailable,
    UnsupportedCredential,
}
#[derive(Serialize)]
pub struct AccessView {
    pub status: AccessStatus,
    pub providers: Vec<ProviderView>,
    /// Null exactly when connected or a ServiceAccount name is needed.
    pub failure: Option<ClusterFailure>,
}
#[derive(Serialize)]
pub struct SelectedCluster {
    pub target: TargetView,
    pub providers: Vec<ProviderView>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterPlaceSnapshot {
    pub places: Vec<crate::overview_places::Place>,
    pub selected_key: Option<String>,
    pub persistence_state: &'static str,
    /// The selected place's access can no longer authenticate: it needs reconnecting.
    pub access_lost: bool,
}
impl From<AccessOutcome> for AccessView {
    fn from(outcome: AccessOutcome) -> Self {
        // Connect tags every failure at its origin; the fallback check is never reached.
        let failure = (outcome != AccessOutcome::NeedServiceAccount)
            .then(|| outcome.failure(Check::ClusterApi));
        Self {
            status: match failure.map(ClusterFailure::legacy) {
                None => AccessStatus::NeedServiceAccount,
                Some(ClusterError::Denied) => AccessStatus::Denied,
                Some(ClusterError::UnsupportedCredential) => AccessStatus::UnsupportedCredential,
                Some(_) => AccessStatus::Unavailable,
            },
            providers: Vec::new(),
            failure,
        }
    }
}
#[derive(Default)]
struct Session {
    client: Option<ClusterClient>,
}
impl Session {
    /// Lazily reads configuration off the executor. A read that misses its budget is dropped,
    /// never published later; the plugin owner and Orka reader outlive every reload.
    async fn client(
        &mut self,
        owner: &ClusterSession,
    ) -> Result<&mut ClusterClient, ClusterFailure> {
        let client = match self.client.take() {
            Some(client) => client,
            None => {
                let kubeconfig = owner.read_configuration(owner.1.clone()).await?;
                ClusterClient::new(kubeconfig, owner.3.clone()).with_exec_owner(owner.2.clone())
            }
        };
        Ok(self.client.insert(client))
    }
}
/// Reads the current kubeconfig for each Send; tests inject fixtures here.
pub type KubeconfigReader = Arc<dyn Fn() -> Result<Kubeconfig, ClusterError> + Send + Sync>;
type ConfirmedAccess = Option<(TargetId, Arc<RemoteAccess>)>;
pub(crate) type SendAccess = (Option<Arc<RemoteAccess>>, KubeconfigReader);
#[derive(Clone)]
pub struct ClusterSession(
    Arc<Mutex<Session>>,
    KubeconfigReader,
    ExecOwner,
    Arc<dyn OrkaRead>,
    // Memory-only admission snapshot, independent of bounded discovery/Use waits.
    Arc<std::sync::Mutex<ConfirmedAccess>>,
    Arc<AtomicBool>,
    Arc<crate::overview_places::Inventory>,
);
impl Default for ClusterSession {
    fn default() -> Self {
        Self(
            Arc::default(),
            Arc::new(read_kubeconfig),
            ExecOwner::default(),
            Arc::new(PodOrkaRead),
            Arc::default(),
            Arc::default(),
            Arc::default(),
        )
    }
}
fn read_kubeconfig() -> Result<Kubeconfig, ClusterError> {
    Kubeconfig::read().map_err(|_| ClusterError::Unavailable)
}
impl ClusterSession {
    /// Desktop-only persistence. Other constructors deliberately remain memory-only.
    pub fn with_storage(app_local_data: Option<std::path::PathBuf>) -> Self {
        Self(
            Arc::default(),
            Arc::new(read_kubeconfig),
            ExecOwner::default(),
            Arc::new(PodOrkaRead),
            Arc::default(),
            Arc::default(),
            Arc::new(crate::overview_places::Inventory::with_storage(
                app_local_data,
            )),
        )
    }
    /// All configuration reads share one slot, including reads abandoned by Stop or timeout.
    pub(crate) async fn read_configuration(
        &self,
        reader: KubeconfigReader,
    ) -> Result<Kubeconfig, ClusterFailure> {
        if self.5.swap(true, Ordering::SeqCst) {
            return Err(UNKNOWN_CONFIGURATION);
        }
        let running = self.5.clone();
        let (reply, read) = tokio::sync::oneshot::channel();
        // A stuck file read cannot be cancelled. Admit at most one, outside
        // Tokio's blocking pool so it cannot hold up runtime shutdown.
        if std::thread::Builder::new()
            .name("bridge-kubeconfig".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reader()))
                    .unwrap_or(Err(ClusterError::Unavailable));
                running.store(false, Ordering::SeqCst);
                let _ = reply.send(result);
            })
            .is_err()
        {
            self.5.store(false, Ordering::SeqCst);
            return Err(UNKNOWN_CONFIGURATION);
        }
        // A late completion only releases the slot; it cannot publish configuration.
        tokio::time::timeout(READ_LIMIT, read)
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(Result::ok)
            .ok_or(UNKNOWN_CONFIGURATION)
    }
    pub fn new(client: ClusterClient) -> Self {
        Self::with_reader(client, Arc::new(read_kubeconfig))
    }
    pub fn with_reader(client: ClusterClient, reader: KubeconfigReader) -> Self {
        let (exec, orka) = (client.exec_owner(), client.orka());
        Self(
            Arc::new(Mutex::new(Session {
                client: Some(client),
            })),
            reader,
            exec,
            orka,
            Arc::default(),
            Arc::default(),
            Arc::default(),
        )
    }
    /// Independent of the discovery/Use lock, so close can interrupt a running plugin.
    pub async fn shutdown(&self) {
        self.6.invalidate(None);
        self.2.shutdown().await;
    }
    pub async fn overview(&self) -> Vec<crate::overview_places::Place> {
        self.6.refresh().await
    }
    pub async fn overview_one(&self, key: &str) -> Vec<crate::overview_places::Place> {
        self.6.refresh_one(key).await
    }
    /// Access for Activity reads, with the place's connection revision: only a place this
    /// session confirmed and last read successfully, otherwise why not.
    pub(crate) fn activity_connection(
        &self,
        key: &str,
    ) -> (
        Option<u64>,
        Result<Arc<RemoteAccess>, crate::overview_places::Lost>,
    ) {
        self.6.activity_connection(key)
    }
    /// A display-only snapshot: never reads kubeconfig, refreshes inventory or renews access.
    pub fn places(&self) -> ClusterPlaceSnapshot {
        // Do not hold the admission lock while reading the independent inventory.
        let selected = self
            .4
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, access)| (access.binding().clone(), access.lost()));
        ClusterPlaceSnapshot {
            places: self.6.snapshot(),
            persistence_state: self.6.persistence_state(),
            access_lost: selected.as_ref().is_some_and(|(_, lost)| *lost),
            selected_key: selected
                .map(|(binding, _)| crate::overview_places::Place::new(binding).key),
        }
    }
    /// Memory-only lookup; the caller rechecks a fresh kubeconfig before writing.
    pub(crate) fn send_access(&self, target: &str) -> SendAccess {
        let access = self
            .4
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|(id, access)| (id.0.to_string() == target).then(|| access.clone()));
        (access, self.1.clone())
    }
    /// Archive lookup does not open a channel or require an AI connection.
    pub fn history_place_key(&self, target: &str) -> Option<String> {
        self.send_access(target)
            .0
            .map(|access| crate::overview_places::Place::new(access.binding().clone()).key)
    }
    /// The place in use and its current target handle, from memory only.
    pub(crate) fn selected(&self) -> Option<(TargetId, Arc<RemoteAccess>)> {
        self.4.lock().unwrap().clone()
    }
    /// The access a dashboard window for place `key` may use: the place in use, still able to
    /// authenticate. Switching, removing, replacing or losing it ends the window.
    pub fn dashboard_access(&self, key: &str) -> Option<Arc<RemoteAccess>> {
        self.4
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, access)| access.clone())
            .filter(|access| {
                !access.lost()
                    && crate::overview_places::Place::new(access.binding().clone()).key == key
            })
    }
    pub(crate) fn history_access(&self) -> SendAccess {
        (
            self.4
                .lock()
                .unwrap()
                .as_ref()
                .map(|(_, access)| access.clone()),
            self.1.clone(),
        )
    }
    pub async fn catalog(
        &self,
        target: &str,
        provider: &str,
    ) -> Result<catalog::CatalogReply, &'static str> {
        use crate::engine::run::RunTransport;
        let failure = "The selected cluster catalog could not be read.";
        tokio::time::timeout(READ_LIMIT, async {
            // Serialize with Use/Forget so a catalog never renews another target's access.
            let _session = self.0.lock().await;
            let access = self.send_access(target).0.ok_or(failure)?;
            let provider = Uuid::parse_str(provider)
                .ok()
                .map(ProviderId)
                .ok_or(failure)?;
            if !access.providers().iter().any(|p| p.id == provider) {
                return Err(failure);
            }
            let current = access.fresh_client(
                self.read_configuration(self.1.clone())
                    .await
                    .map_err(|_| failure)?,
            );
            let stream = access.read_transport(&current).await.map_err(|_| failure)?;
            let result = async {
                access.recheck_reads(&stream).await.map_err(|_| failure)?;
                access
                    .designer_catalog(&stream, provider)
                    .await
                    .map_err(|_| failure)
            }
            .await;
            stream.close().await;
            result
        })
        .await
        .map_err(|_| failure)?
    }
    pub async fn contexts(&self) -> Result<Vec<ContextView>, ClusterFailure> {
        let mut session = self.0.lock().await;
        session
            .client(self)
            .await?
            .contexts()
            .map_err(|_| UNKNOWN_CONFIGURATION)
    }
    /// Rereads configuration offline, queued behind any discovery or Use. A context whose own
    /// kubeconfig entry, and the trust it names, are unchanged keeps its IDs and confirmed
    /// access; every other ID and access is invalid, as all are if the read fails. A running
    /// Send keeps its frozen access.
    pub async fn reload(&self) -> Result<Vec<ContextView>, ClusterFailure> {
        let mut session = self.0.lock().await;
        self.reread(&mut session).await?;
        session
            .client
            .as_ref()
            .ok_or(UNKNOWN_CONFIGURATION)?
            .contexts()
            .map_err(|_| UNKNOWN_CONFIGURATION)
    }
    async fn reread(&self, session: &mut Session) -> Result<(), ClusterFailure> {
        let old = session.client.take();
        let read = session.client(self).await;
        let client = match read {
            Ok(client) => client,
            Err(failure) => {
                self.6.invalidate(None);
                *self.4.lock().unwrap() = None;
                return Err(failure);
            }
        };
        match &old {
            Some(old) => client.adopt_unchanged(old).await,
            None => {
                self.6.invalidate(None);
                *self.4.lock().unwrap() = None;
                return Ok(());
            }
        }
        // Access is kept only while its destination still resolves the same, trust included.
        let selected = self
            .4
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, a)| a.binding().clone());
        let mut moved = Vec::new();
        for binding in self.6.access_bindings().into_iter().chain(selected) {
            if !client.same_destination(&binding).await {
                moved.push(binding);
            }
        }
        let keeps = |binding: &TargetBinding| client.keeps(binding) && !moved.contains(binding);
        self.6.retain_access(keeps);
        let mut selected = self.4.lock().unwrap();
        if selected
            .as_ref()
            .is_some_and(|(_, access)| !keeps(access.binding()))
        {
            *selected = None;
        }
        Ok(())
    }
    /// Browsing another context never retires the access already in use.
    pub async fn discover(&self, context_id: &str) -> Result<Vec<TargetView>, ClusterFailure> {
        let mut session = self.0.lock().await;
        let client = session.client(self).await?;
        let context = client
            .contexts()
            .map_err(|_| UNKNOWN_CONFIGURATION)?
            .into_iter()
            .find(|c| c.id.0.to_string() == context_id)
            .ok_or(UNKNOWN_CONFIGURATION)?;
        client.discover(context.id).await
    }
    /// Select only current retained access and its exact, existing discovery handle.
    /// A failed selection leaves no previous destination admitted to the renderer.
    pub async fn select(&self, key: &str) -> Result<SelectedCluster, ClusterFailure> {
        let session = self.0.lock().await;
        *self.4.lock().unwrap() = None;
        let access = self.6.connected_access(key).ok_or(UNKNOWN_CONFIGURATION)?;
        let target = session
            .client
            .as_ref()
            .and_then(|client| client.existing_target(access.binding()))
            .ok_or(UNKNOWN_CONFIGURATION)?;
        let providers = access.providers().to_vec();
        *self.4.lock().unwrap() = Some((target.id, access));
        Ok(SelectedCluster { target, providers })
    }
    /// Resolve saved identity against freshly read configuration and fresh discovery only.
    pub async fn reconnect(&self, key: &str) -> Result<TargetView, ClusterFailure> {
        let mut session = self.0.lock().await;
        let saved = self.6.get(key).ok_or(UNKNOWN_CONFIGURATION)?;
        // Rechecking a remembered place rereads kubeconfig, keeping the place in use unless
        // its own context changed; only Use replaces it.
        self.reread(&mut session).await?;
        let client = session.client.as_mut().ok_or(UNKNOWN_CONFIGURATION)?;
        let contexts: Vec<_> = client
            .contexts()
            .map_err(|_| UNKNOWN_CONFIGURATION)?
            .into_iter()
            .filter(|c| c.name == saved.context)
            .collect();
        if contexts.len() != 1 {
            return Err(UNKNOWN_CONFIGURATION);
        }
        let targets = client.discover(contexts[0].id).await?;
        let mut matches = targets.into_iter().filter(|t| {
            client
                .target_binding(t.id)
                .is_some_and(|b| saved.matches(b))
        });
        let rejected = ClusterFailure {
            check: Check::Compatibility,
            result: CheckResult::IdentityRejected,
        };
        let target = matches.next().ok_or(rejected)?;
        if matches.next().is_some() {
            return Err(rejected);
        }
        Ok(target)
    }
    /// Serialize behind Use. Already-admitted Sends retain their independent frozen Arc.
    pub async fn forget(&self, key: &str) -> Result<(), &'static str> {
        let mut session = self.0.lock().await;
        self.6.forget(key)?;
        if let Some(client) = session.client.as_mut() {
            client.forget_targets(key);
        }
        let mut access = self.4.lock().unwrap();
        if access.as_ref().is_some_and(|(_, a)| {
            crate::overview_places::Place::new(a.binding().clone()).key == key
        }) {
            *access = None;
        }
        Ok(())
    }
    pub async fn service_accounts(
        &self,
        target_id: &str,
    ) -> Result<ServiceAccountsView, ClusterFailure> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let unknown = Check::ServiceAccount
            .unknown()
            .failure(Check::ServiceAccount);
        tokio::time::timeout_at(deadline, async {
            let mut session = self.0.lock().await;
            let id = Uuid::parse_str(target_id)
                .ok()
                .map(TargetId)
                .ok_or(unknown)?;
            session
                .client(self)
                .await?
                .service_accounts(id, deadline)
                .await
        })
        .await
        .unwrap_or(Err(unknown))
    }
    pub async fn service_account_preview(
        &self,
        target_id: &str,
        sa_name: &str,
    ) -> Result<ServiceAccountPreview, ClusterFailure> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let unknown = Check::ServiceAccount
            .unknown()
            .failure(Check::ServiceAccount);
        tokio::time::timeout_at(deadline, async {
            let mut session = self.0.lock().await;
            let id = Uuid::parse_str(target_id)
                .ok()
                .map(TargetId)
                .ok_or(unknown)?;
            session
                .client(self)
                .await?
                .service_account_preview(id, sa_name, deadline)
                .await
        })
        .await
        .unwrap_or(Err(unknown))
    }
    pub async fn use_target(&self, target_id: &str, sa_name: Option<String>) -> AccessView {
        let mut session = self.0.lock().await;
        *self.4.lock().unwrap() = None;
        let id = Uuid::parse_str(target_id).ok().map(TargetId);
        let result = async {
            let client = session.client(self).await.map_err(AccessOutcome::Failed)?;
            let id = id.ok_or(AccessOutcome::Failed(UNKNOWN_CONFIGURATION))?;
            if let Some(binding) = client.target_binding(id) {
                self.6.invalidate(Some(binding));
            }
            client.connect(id, sa_name).await
        }
        .await;
        match result {
            Ok(access) => {
                let view = AccessView {
                    status: AccessStatus::Connected,
                    providers: access.providers().to_vec(),
                    failure: None,
                };
                let access = Arc::new(access);
                bearer::keep_renewed(&access.bearer);
                self.6.remember(access.clone());
                *self.4.lock().unwrap() = id.map(|id| (id, access));
                view
            }
            Err(outcome) => outcome.into(),
        }
    }
}

#[cfg(test)]
mod browsing_tests {
    use super::*;

    fn kubeconfig(server_a: &str, ca: &std::path::Path) -> Kubeconfig {
        Kubeconfig::from_yaml(&format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: a\nclusters:\n- name: a\n  cluster:\n    server: {server_a}\n    certificate-authority: {}\n- name: b\n  cluster:\n    server: http://127.0.0.1:2\nusers:\n- name: u\n  user:\n    token: fixture\ncontexts:\n- name: a\n  context:\n    cluster: a\n    user: u\n- name: b\n  context:\n    cluster: b\n    user: u\n",
            ca.display()
        ))
        .unwrap()
    }
    fn ca() -> String {
        use base64::Engine;
        let cert = rcgen::generate_simple_self_signed(vec!["fixture.invalid".into()]).unwrap();
        format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            base64::engine::general_purpose::STANDARD.encode(cert.cert.der())
        )
    }
    fn binding(context: &ContextView, identity: &str) -> TargetBinding {
        TargetBinding {
            cluster_identity: identity.into(),
            context_id: context.id,
            context_name: context.name.clone(),
            server_address: "https://127.0.0.1:1/".into(),
            service_name: "orka".into(),
            service_namespace: "control".into(),
            service_uid: "service".into(),
            deployment_name: "controller".into(),
            deployment_namespace: "control".into(),
            deployment_uid: "deployment".into(),
            watched_namespace: "agents".into(),
            image: "orka:fixture".into(),
            api_port: 8080,
        }
    }

    struct Browsing {
        _dir: tempfile::TempDir,
        ca: std::path::PathBuf,
        current: Arc<std::sync::Mutex<Kubeconfig>>,
        owner: ClusterSession,
        a: ContextView,
        b: ContextView,
        target: TargetId,
        key: String,
    }
    /// A session using context `a`, whose cluster trusts a CA file, as a confirmed Use leaves it.
    async fn browsing() -> Browsing {
        let dir = tempfile::tempdir().unwrap();
        let ca_path = dir.path().join("ca.pem");
        std::fs::write(&ca_path, ca()).unwrap();
        let config = kubeconfig("https://127.0.0.1:1", &ca_path);
        let identity = super::super::destination::fingerprint(
            &super::super::credentials::selected_config(&config, "a", "binding-only")
                .await
                .unwrap(),
        )
        .unwrap();
        let current = Arc::new(std::sync::Mutex::new(config.clone()));
        let reader: KubeconfigReader = {
            let current = current.clone();
            Arc::new(move || Ok(current.lock().unwrap().clone()))
        };
        let client = ClusterClient::new(config, Arc::new(PodOrkaRead));
        let owner = ClusterSession::with_reader(client, reader);
        let contexts = owner.contexts().await.unwrap();
        let a = contexts.iter().find(|c| c.name == "a").unwrap().clone();
        let b = contexts.iter().find(|c| c.name == "b").unwrap().clone();
        let target = TargetId(Uuid::new_v4());
        let bound = binding(&a, &identity);
        let access = Arc::new(RemoteAccess::fixture(bound.clone(), Arc::new(PodOrkaRead)));
        owner
            .0
            .lock()
            .await
            .client
            .as_mut()
            .unwrap()
            .targets
            .insert(target, bound.clone());
        owner.6.remember(access.clone());
        *owner.4.lock().unwrap() = Some((target, access));
        let key = crate::overview_places::Place::new(bound).key;
        Browsing {
            _dir: dir,
            ca: ca_path,
            current,
            owner,
            a,
            b,
            target,
            key,
        }
    }

    #[tokio::test]
    async fn browsing_and_reloading_keep_the_place_in_use_until_its_context_changes() {
        let Browsing {
            _dir: _keep,
            ca: ca_path,
            current,
            owner,
            a,
            b,
            target,
            key,
            ..
        } = browsing().await;
        // Discovering another context (here unreachable) only browses.
        let _ = owner.discover(&b.id.0.to_string()).await;
        assert_eq!(owner.places().selected_key.as_deref(), Some(key.as_str()));
        // An unchanged reload keeps ids, discovered targets and the confirmed access.
        let reloaded = owner.reload().await.unwrap();
        assert!(reloaded.iter().any(|c| c.id == a.id && c.name == "a"));
        assert_eq!(owner.places().selected_key.as_deref(), Some(key.as_str()));
        assert!(owner.send_access(&target.0.to_string()).0.is_some());
        // Changing that context's own entry retires its access and ids.
        *current.lock().unwrap() = kubeconfig("https://127.0.0.1:3", &ca_path);
        let reloaded = owner.reload().await.unwrap();
        assert!(reloaded.iter().all(|c| c.id != a.id));
        assert!(owner.places().selected_key.is_none());
        assert!(owner.send_access(&target.0.to_string()).0.is_none());
    }

    #[tokio::test]
    async fn a_ca_file_replaced_at_the_same_path_retires_the_place_on_reload() {
        let Browsing {
            _dir: _keep,
            ca: ca_path,
            owner,
            a,
            target,
            key,
            ..
        } = browsing().await;
        // The kubeconfig entry is unchanged; the trust it names is not.
        std::fs::write(&ca_path, ca()).unwrap();
        let reloaded = owner.reload().await.unwrap();
        assert!(reloaded.iter().all(|c| c.id != a.id));
        assert!(owner.places().selected_key.is_none());
        assert!(owner.send_access(&target.0.to_string()).0.is_none());
        assert!(owner.6.connected_access(&key).is_none());
    }

    #[tokio::test]
    async fn a_dashboard_keeps_its_access_only_while_the_place_is_in_use_and_authenticates() {
        let Browsing {
            _dir: _keep,
            owner,
            target,
            key,
            ..
        } = browsing().await;
        let access = owner.dashboard_access(&key).expect("the place in use");
        assert!(owner.dashboard_access("another-place").is_none());
        // Lost access: a credential Bridge cannot renew has expired.
        let mut lost = RemoteAccess::fixture(access.binding().clone(), Arc::new(PodOrkaRead));
        lost.bearer = Arc::new(super::super::bearer::Bearer::fixed(
            "expired".into(),
            Some(tokio::time::Instant::now()),
        ));
        *owner.4.lock().unwrap() = Some((target, Arc::new(lost)));
        assert!(owner.dashboard_access(&key).is_none());
        // Switching to another place, or removing this one, ends it too.
        *owner.4.lock().unwrap() = Some((target, access.clone()));
        assert!(owner
            .dashboard_access(&key)
            .is_some_and(|a| Arc::ptr_eq(&a, &access)));
        owner.forget(&key).await.unwrap();
        assert!(owner.dashboard_access(&key).is_none());
    }
}

#[cfg(test)]
mod service_account_tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn service_account_lock_queue_expires_without_publishing_late_work() {
        let owner = ClusterSession::default();
        let lock = owner.0.lock().await;
        let list = tokio::spawn({
            let owner = owner.clone();
            async move {
                owner
                    .service_accounts("00000000-0000-0000-0000-000000000000")
                    .await
            }
        });
        let preview = tokio::spawn({
            let owner = owner.clone();
            async move {
                owner
                    .service_account_preview("00000000-0000-0000-0000-000000000000", "runner")
                    .await
            }
        });
        tokio::task::yield_now().await;
        assert!(!list.is_finished() && !preview.is_finished());
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::task::yield_now().await;
        assert!(
            list.is_finished() && preview.is_finished(),
            "queue time must consume the operation budget"
        );
        assert!(list.await.unwrap().is_err());
        assert!(preview.await.unwrap().is_err());
        drop(lock);
        tokio::task::yield_now().await;
        assert!(
            owner.0.lock().await.client.is_none(),
            "expired waiter must never initialize or publish a client later"
        );
    }
}
