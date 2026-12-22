//! Read-only post-boot infrastructure observation, separate from storage readiness.
use crate::{early::invalid, linux::read_regular};
use bridge_runtime_protocol::*;
use serde::Deserialize;
use std::{io, path::Path};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bootstrap {
    schema_version: String,
    installation_id: Uuid,
    phase: BootstrapPhase,
    input_identity: String,
    node_ids: Vec<String>,
}
struct Unit<'a> {
    load: &'a str,
    active: &'a str,
    sub: &'a str,
    result: &'a str,
    job: &'a str,
}
impl<'a> Unit<'a> {
    fn parse(show: &'a [u8]) -> io::Result<Self> {
        let text = std::str::from_utf8(show).map_err(|_| invalid())?;
        let field = |key| -> io::Result<&'a str> {
            let mut values = text
                .lines()
                .filter_map(|s| s.split_once('='))
                .filter_map(|(k, v)| (k == key).then_some(v));
            let value = values.next().ok_or_else(invalid)?;
            if values.next().is_some() {
                return Err(invalid());
            }
            Ok(value)
        };
        Ok(Self {
            load: field("LoadState")?,
            active: field("ActiveState")?,
            sub: field("SubState")?,
            result: field("Result")?,
            job: field("Job")?,
        })
    }
}

/// The infrastructure unit stays active after its one run, so on a K3s image the
/// daemon decides whether that run's result still holds. A missing unit is a failure.
fn cluster_service(k3s: &Unit) -> InfrastructureService {
    match (k3s.load, k3s.active, k3s.sub) {
        ("loaded", "active", "running") => InfrastructureService::Ready,
        ("loaded", "activating", _) => InfrastructureService::Starting,
        _ => InfrastructureService::Failed,
    }
}

pub(crate) fn observe(
    path: &Path,
    installation: Uuid,
    unit: &[u8],
    k3s: Option<&[u8]>,
) -> io::Result<InfrastructureState> {
    let phase = match read_regular(path, 4096) {
        Ok(bytes) => {
            let journal: Bootstrap = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            if journal.schema_version != "bridge-infrastructure/v1"
                || journal.installation_id != installation
                || journal.input_identity.is_empty()
                || journal
                    .node_ids
                    .iter()
                    .any(|id| id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
                || (journal.node_ids.is_empty()
                    && journal.phase != BootstrapPhase::IdentityPrepared)
            {
                return Err(invalid());
            }
            Some(journal.phase)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let service = match Unit::parse(unit)? {
        Unit {
            load: "loaded",
            active: "active",
            sub: "exited",
            result: "success",
            ..
        } => match k3s {
            Some(k3s) => cluster_service(&Unit::parse(k3s)?),
            None => InfrastructureService::Ready,
        },
        Unit {
            load: "loaded",
            active: "activating",
            ..
        } => InfrastructureService::Starting,
        // The unit is ordered after the guest. Its queued start is not a failure.
        Unit {
            load: "loaded",
            active: "inactive",
            result: "success",
            job,
            ..
        } if job.parse::<u32>().is_ok_and(|id| id != 0) => InfrastructureService::Starting,
        _ => InfrastructureService::Failed,
    };
    Ok(InfrastructureState { phase, service })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const ACTIVE: &[u8] =
        b"LoadState=loaded\nActiveState=active\nSubState=exited\nResult=success\nJob=\n";
    const STARTING: &[u8] =
        b"LoadState=loaded\nActiveState=activating\nSubState=start\nResult=success\nJob=42\n";
    const NO_K3S: Option<&[u8]> = None;
    fn journal(path: &Path, id: Uuid, phase: &str) {
        fs::write(
            path,
            serde_json::to_vec(&serde_json::json!({
                "schemaVersion": "bridge-infrastructure/v1", "installationId": id,
                "inputIdentity": "a".repeat(64), "phase": phase, "nodeIds": ["b".repeat(64)]
            }))
            .unwrap(),
        )
        .unwrap();
    }
    #[test]
    fn current_unit_completion_not_a_stale_journal_controls_readiness() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bootstrap.json");
        let id = Uuid::new_v4();
        assert_eq!(
            observe(&path, id, STARTING, NO_K3S).unwrap().service,
            InfrastructureService::Starting
        );
        for phase in [
            "identity-prepared",
            "cluster-ready",
            "cache-verified",
            "orka-ready",
            "infrastructure-ready",
        ] {
            journal(&path, id, phase);
            let state = observe(&path, id, STARTING, NO_K3S).unwrap();
            assert_eq!(state.service, InfrastructureService::Starting);
            assert!(state.phase.is_some());
        }
        assert_eq!(
            observe(&path, id, ACTIVE, NO_K3S).unwrap(),
            InfrastructureState {
                phase: Some(BootstrapPhase::InfrastructureReady),
                service: InfrastructureService::Ready,
            }
        );
        for (unit, expected) in [
            (
                "LoadState=loaded\nActiveState=inactive\nSubState=dead\nResult=success\nJob=42\n",
                InfrastructureService::Starting,
            ),
            (
                "LoadState=loaded\nActiveState=inactive\nSubState=dead\nResult=success\nJob=\n",
                InfrastructureService::Failed,
            ),
            (
                "LoadState=loaded\nActiveState=failed\nSubState=failed\nResult=exit-code\nJob=\n",
                InfrastructureService::Failed,
            ),
            (
                "LoadState=masked\nActiveState=inactive\nSubState=dead\nResult=success\nJob=\n",
                InfrastructureService::Failed,
            ),
            (
                "LoadState=not-found\nActiveState=inactive\nSubState=dead\nResult=success\nJob=\n",
                InfrastructureService::Failed,
            ),
        ] {
            assert_eq!(
                observe(&path, id, unit.as_bytes(), NO_K3S).unwrap().service,
                expected
            );
        }
    }
    #[test]
    fn a_stopped_k3s_daemon_withdraws_readiness_from_the_finished_unit() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bootstrap.json");
        let id = Uuid::new_v4();
        journal(&path, id, "infrastructure-ready");
        let service = |unit: &[u8], load: &str, active: &str, sub: &str, result: &str| {
            let k3s = format!(
                "LoadState={load}\nActiveState={active}\nSubState={sub}\nResult={result}\nJob=\n"
            );
            observe(&path, id, unit, Some(k3s.as_bytes()))
                .unwrap()
                .service
        };
        for (active, sub, result, expected) in [
            ("active", "running", "success", InfrastructureService::Ready),
            (
                "activating",
                "auto-restart",
                "signal",
                InfrastructureService::Starting,
            ),
            (
                "activating",
                "start",
                "success",
                InfrastructureService::Starting,
            ),
            (
                "failed",
                "failed",
                "start-limit-hit",
                InfrastructureService::Failed,
            ),
            ("inactive", "dead", "success", InfrastructureService::Failed),
            (
                "deactivating",
                "stop-sigterm",
                "success",
                InfrastructureService::Failed,
            ),
        ] {
            assert_eq!(service(ACTIVE, "loaded", active, sub, result), expected);
        }
        // Until the bootstrap run finishes, the daemon it has yet to start proves nothing.
        assert_eq!(
            service(STARTING, "loaded", "inactive", "dead", "success"),
            InfrastructureService::Starting
        );
        for load in ["masked", "not-found"] {
            assert_eq!(
                service(ACTIVE, load, "inactive", "dead", "success"),
                InfrastructureService::Failed
            );
        }
        assert!(observe(&path, id, ACTIVE, Some(b"ActiveState=active\n")).is_err());
    }
    #[test]
    fn foreign_malformed_or_unsafe_journals_never_prove_readiness() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bootstrap.json");
        let id = Uuid::new_v4();
        journal(&path, Uuid::new_v4(), "infrastructure-ready");
        assert!(observe(&path, id, ACTIVE, NO_K3S).is_err());
        for bytes in [b"{}".to_vec(), vec![b' '; 4097]] {
            fs::write(&path, bytes).unwrap();
            assert!(observe(&path, id, STARTING, NO_K3S).is_err());
        }
        fs::remove_file(&path).unwrap();
        let target = temp.path().join("other");
        journal(&target, id, "infrastructure-ready");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(observe(&path, id, ACTIVE, NO_K3S).is_err());
        assert!(observe(&target, id, b"ActiveState=active\n", NO_K3S).is_err());
    }
}
