use super::*;

fn saved_host_work(s: &Scene) -> impl Fn() {
    use crate::agent_folder::AgentFolder;
    use crate::local_results::LocalResults;
    use crate::send_summary::{AttemptSummary, AttemptVerdict, SummaryStore, TargetUids};

    let home = s._temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let folder = AgentFolder::new(Some(home.clone()));
    let agent = folder.open().unwrap();
    let saved = folder
        .save(format!("{}\nOffline rehearsal\n", agent.agent))
        .unwrap();
    let local = s.local.clone();
    let source = s.source_id;
    let observation = serde_json::json!({
        "installation": source, "documentId": saved.document_id, "source": saved.source,
        "namespace": "orka-system", "agentName": saved.name, "agentUid": "original-uid",
        "observedAt": 1, "state": "complete", "report": {"verdict":"passed", "passed":1, "total":1}
    });
    LocalResults::new(Some(local.clone()))
        .record(serde_json::from_value(observation).unwrap())
        .unwrap();
    let sent = AttemptSummary {
        id: Uuid::new_v4().to_string(),
        source: saved.source.clone(),
        target_display: "Synthetic destination".into(),
        target_uids: TargetUids {
            cluster_identity: Some("a".repeat(64)),
            service_namespace: "control".into(),
            service_uid: "original-service".into(),
            deployment_namespace: "control".into(),
            deployment_uid: "original-deployment".into(),
            watched_namespace: "agents".into(),
        },
        provider: "synthetic".into(),
        planned_agent_name: saved.name.clone(),
        agent_uid: Some("sent-uid".into()),
        verdict: AttemptVerdict::Passed,
        time: 1,
    };
    SummaryStore::new(Some(local.clone()))
        .finish(sent.clone())
        .unwrap();
    let originals = [
        home.join("Orka/agents"),
        local.join("local-results-v1"),
        local.join("send-history-v1"),
    ]
    .map(|path| {
        let files = inventory(&path);
        assert!(!files.is_empty());
        (path, files)
    });
    move || {
        for (path, expected) in &originals {
            assert!(inventory(path) == *expected);
        }
        let current = AgentFolder::new(Some(home.clone()))
            .inspect()
            .unwrap()
            .unwrap();
        assert_eq!(current.document_id, saved.document_id);
        assert_eq!(current.source, saved.source);
        let history = LocalResults::new(Some(local.clone())).list().unwrap();
        assert_eq!(history.results.len(), 1);
        assert_eq!(history.run_agents.len(), 1);
        assert_eq!(history.results[0].installation, source);
        assert_eq!(history.results[0].document_id, saved.document_id);
        assert_eq!(history.results[0].source, saved.source);
        assert_eq!(history.run_agents[0].installation, source);
        assert_eq!(history.run_agents[0].agent_uid, "original-uid");
        assert_eq!(
            SummaryStore::new(Some(local.clone())).list().unwrap(),
            std::slice::from_ref(&sent)
        );
    }
}

#[test]
fn unqualified_workspace_switch_never_acquires_or_retires_the_source() {
    for target in [ImageTarget::MacosArm64, ImageTarget::WindowsAmd64] {
        for missing_release in [true, false] {
            let mut s = Scene::new(target);
            let check = saved_host_work(&s);
            let root = s.local.join("local-vm-v1");
            let original = inventory(&root);
            let metadata = inventory(&s.data.join("setup-v1"));
            let profile = match &mut s.source {
                ImageSource::Pinned { profile, .. } => profile,
                #[cfg(debug_assertions)]
                ImageSource::Development => unreachable!(),
            };
            if missing_release {
                profile.predecessors[0].app_releases.clear();
            } else {
                profile.predecessors[0].target_manifests.clear();
            }
            assert!(matches!(
                s.replace(None),
                Err(RuntimeError::Image(ImageError::WorkspaceVersionUnsupported))
            ));
            assert!(s.target.is_some());
            assert_eq!(inventory(&root), original);
            assert_eq!(inventory(&s.data.join("setup-v1")), metadata);
            assert!(WorkspaceUpgrade::open(&s.data, &s.local)
                .unwrap()
                .read_intent()
                .unwrap()
                .is_none());
            check();
        }
    }
}

#[test]
fn retained_workspace_switch_keeps_host_work_and_restores_original_credential_owner() {
    for target in [ImageTarget::MacosArm64, ImageTarget::WindowsAmd64] {
        for stop in [
            None,
            Some("destination-retained"),
            Some("restore-model-published"),
        ] {
            let mut s = Scene::new(target);
            let check = saved_host_work(&s);
            let root = s.local.join("local-vm-v1");
            let original = inventory(&root);
            let model = s.data.join("setup-v1/model-v1");
            let account = s.data.join("setup-v1/model-account-v1");
            let old_model = fs::read(&model).unwrap();
            let old_account = fs::read(&account).unwrap();
            let slot =
                serde_json::from_slice::<serde_json::Value>(&old_model).unwrap()["slot"].clone();
            s.replace(None).unwrap();
            let id = transaction(&s);
            check();
            assert!(!model.exists() && !account.exists());
            {
                let mut owner = WorkspaceUpgrade::open(&s.data, &s.local).unwrap();
                assert!(owner.transfer_credential(Uuid::new_v4()).is_err());
                assert!(!model.exists() && !account.exists());
                assert!(owner.transfer_credential(id).unwrap());
            }
            let destination = consumed_destination(&s).installation;
            assert_ne!(destination, s.source_id);
            let reassigned: serde_json::Value =
                serde_json::from_slice(&fs::read(&model).unwrap()).unwrap();
            assert_eq!(reassigned["slot"], slot);
            assert_eq!(reassigned["installation"], serde_json::json!(destination));
            assert_eq!(fs::read(&account).unwrap(), old_account);
            check();
            if let Some(point) = stop {
                assert!(matches!(
                    restore(&s, id, Some(point)),
                    Err(RuntimeError::Closed)
                ));
                check();
            }
            assert_eq!(restore(&s, id, None).unwrap(), UpgradeStatus::Restored);
            assert_eq!(inventory(&root), original);
            assert_eq!(fs::read(&model).unwrap(), old_model);
            assert_eq!(fs::read(&account).unwrap(), old_account);
            assert_eq!(
                installation(&s.local.join(format!("retained-new-{id}")))
                    .unwrap()
                    .unwrap()
                    .installation,
                destination
            );
            assert!(WorkspaceUpgrade::open(&s.data, &s.local)
                .unwrap()
                .transfer_credential(id)
                .is_err());
            assert_eq!(fs::read(&model).unwrap(), old_model);
            check();
        }
    }
}
