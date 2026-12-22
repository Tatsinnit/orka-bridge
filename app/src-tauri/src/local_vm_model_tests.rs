use super::*;
use crate::setup::{ModelSetupState, SetupError, SetupStore};
use bridge_runtime_protocol::*;

#[tokio::test]
async fn restart_cannot_reuse_the_previous_sessions_model_acknowledgment() {
    struct Factory;
    impl LocalFactory for Factory {
        fn launch(
            &self,
            mut closed: watch::Receiver<bool>,
            _: Arc<dyn Fn(LocalProgress) + Send + Sync>,
        ) -> StartFuture<'_> {
            Box::pin(async move {
                if !*closed.borrow() {
                    let _ = closed.changed().await;
                }
                Err(RuntimeError::Closed)
            })
        }
    }
    let vm = LocalVm::new(Arc::new(Factory));
    vm.inner
        .publish(LocalProgress::Status(LocalVmStatus::Ready));
    vm.inner.model_result(&Ok(ModelSetupState {
        associated: true,
        ready: true,
        unknown: false,
        connection: None,
        account: None,
    }));
    assert!(vm.model_connected());
    vm.inner
        .publish(LocalProgress::Status(LocalVmStatus::Cancelled));
    vm.start();
    // Completing a new workspace boot is not a new model acknowledgment.
    vm.inner
        .publish(LocalProgress::Status(LocalVmStatus::Ready));
    assert!(!vm.model_connected());
    vm.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_new_boot_forgets_the_last_sessions_boot_but_a_stop_keeps_it() {
    struct Factory;
    impl LocalFactory for Factory {
        fn launch(
            &self,
            mut closed: watch::Receiver<bool>,
            _: Arc<dyn Fn(LocalProgress) + Send + Sync>,
        ) -> StartFuture<'_> {
            Box::pin(async move {
                if !*closed.borrow() {
                    let _ = closed.changed().await;
                }
                Err(RuntimeError::Closed)
            })
        }
    }
    let vm = LocalVm::new(Arc::new(Factory));
    vm.inner
        .publish(LocalProgress::Status(LocalVmStatus::Ready));
    let boot = Uuid::from_bytes([7; 16]);
    let start = vm.sessions_boot.lock().unwrap().0;
    vm.note_sessions_boot(start, boot);
    // Stopping keeps the boot, so Overview can keep what it last read there.
    vm.inner
        .publish(LocalProgress::Status(LocalVmStatus::Cancelled));
    assert_eq!(vm.sessions_boot(), Some(boot));
    vm.start();
    assert_eq!(vm.sessions_boot(), None);
    // A request that began before the start answers afterwards: its boot is not recorded.
    vm.note_sessions_boot(start, boot);
    assert_eq!(vm.sessions_boot(), None);
    let after = Uuid::from_bytes([8; 16]);
    let current = vm.sessions_boot.lock().unwrap().0;
    vm.note_sessions_boot(current, after);
    assert_eq!(vm.sessions_boot(), Some(after));
    vm.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_overview_sessions_request_waits_for_overviews_other_read_of_the_workspace() {
    use std::time::Duration;
    let vm = LocalVm::unavailable();
    vm.inner.state.lock().unwrap().phase = LocalVmStatus::Ready;
    let turn = vm.overview_turn().await;
    let request = vm.sessions_request(EngineActionWire::SessionList { after: None });
    tokio::pin!(request);
    // While the live Agents read has its turn, the Sessions request waits instead of failing.
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut request)
            .await
            .is_err()
    );
    drop(turn);
    assert!(tokio::time::timeout(Duration::from_secs(5), request)
        .await
        .is_ok());
}

#[tokio::test]
async fn catalog_does_not_probe_unsupported_or_disconnected_workspaces() {
    struct NoProbe;
    impl LocalSession for NoProbe {
        fn with_client(
            &mut self,
            _: &mut dyn FnMut(Uuid, &mut VmClient) -> Result<(), RuntimeError>,
        ) -> Result<(), RuntimeError> {
            panic!("unavailable catalog must not reach a guest")
        }
        fn execute(&mut self, _: EngineRequest) -> TransportFuture<'_> {
            panic!("no generic engine request")
        }
        fn stop(&mut self) -> Result<(), RuntimeError> {
            Ok(())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let setup = Arc::new(SetupStore::new(Some(dir.path().into())));
    let vm = LocalVm::unavailable();
    vm.inner.state.lock().unwrap().phase = LocalVmStatus::Ready;
    let supported = cfg!(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ));
    let connected = !supported;
    vm.inner.state.lock().unwrap().model_connected = connected;
    *vm.inner.session.lock().await = Some(Box::new(NoProbe));
    assert_eq!(
        vm.workspace_catalog(setup).await.unwrap_err(),
        crate::catalog::CatalogError::CatalogUnavailable
    );
    assert_eq!(vm.model_connected(), connected);
}
#[tokio::test]
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
async fn catalog_reports_busy_without_queuing_or_probing_the_owned_connection() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Arc::new(SetupStore::new(Some(dir.path().into())));
    let vm = LocalVm::unavailable();
    {
        let mut state = vm.inner.state.lock().unwrap();
        state.phase = LocalVmStatus::Ready;
        state.model_connected = true;
    }
    let held = vm.inner.session.lock().await;
    assert_eq!(
        vm.workspace_catalog(setup.clone()).await.unwrap_err(),
        crate::catalog::CatalogError::CatalogBusy
    );
    drop(held);
    // The slot is now free but has no live session: this is not a busy retry.
    assert_eq!(
        vm.workspace_catalog(setup).await.unwrap_err(),
        crate::catalog::CatalogError::CatalogUnavailable
    );
}

#[test]
fn reset_result_only_clears_acknowledgment_and_stale_failure_on_success() {
    let vm = LocalVm::unavailable();
    {
        let mut state = vm.inner.state.lock().unwrap();
        state.phase = LocalVmStatus::Ready;
        state.model_connected = true;
        state.failure = Some("earlier model failure".into());
    }
    vm.inner
        .model_reset_result(&Err(SetupError::model("modelUnavailable")));
    assert!(
        vm.model_connected(),
        "a refused current-installation reset cannot invalidate its connection"
    );
    assert!(vm.inner.state.lock().unwrap().failure.is_some());
    vm.inner.model_reset_result(&Ok(ModelSetupState {
        associated: false,
        ready: false,
        unknown: false,
        connection: None,
        account: None,
    }));
    assert!(!vm.model_connected());
    assert!(vm.inner.state.lock().unwrap().failure.is_none());
}

#[test]
fn model_failure_details_survive_generic_retry_without_failing_the_running_vm() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SetupStore::new(Some(tmp.path().to_owned()));
    store.select_local().unwrap();
    let vm = LocalVm::unavailable();
    vm.inner.state.lock().unwrap().phase = LocalVmStatus::Ready;
    assert!(
        !vm.model_connected(),
        "workspace readiness is not a model acknowledgment"
    );
    let failure = Err(SetupError::connect(Some(ModelDiagnostic {
        classification: ModelDiagnosticClass::Timeout,
        elapsed_ms: 60_000,
        exit_code: Some(-1),
        stage: Some(ModelStage::Gateway),
        error_code: None,
        stderr: Some(ModelStderr::Withheld),
    })));
    vm.inner.model_result(&failure);
    let first = serde_json::to_value(vm.snapshot(store.status().unwrap())).unwrap();
    assert_eq!(first["localVm"], "ready");
    assert!(first["localVmError"].as_str().unwrap().contains("gateway"));
    assert!(first["localVmError"].as_str().unwrap().contains("60000"));
    vm.inner
        .model_result(&Err(SetupError::model("modelUnavailable")));
    let retried = serde_json::to_value(vm.snapshot(store.status().unwrap())).unwrap();
    assert_eq!(retried["localVmError"], first["localVmError"]);
    let success = Ok(ModelSetupState {
        associated: true,
        ready: true,
        unknown: false,
        connection: None,
        account: None,
    });
    vm.inner.model_result(&success);
    let ready = serde_json::to_value(vm.snapshot(store.status().unwrap())).unwrap();
    assert!(ready["localVmError"].is_null());
    assert!(vm.model_connected());
    vm.clear_model_acknowledgment();
    assert!(!vm.model_connected());
    vm.inner.model_result(&success);
    assert!(vm.model_connected());
    vm.request_close();
    assert!(!vm.model_connected());
}
