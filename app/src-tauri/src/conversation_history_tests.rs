use super::*;

// The runtime crate imports workspace_fresh and its tests by path, but does not own the
// desktop's conversation modules. Test their integration here, on the desktop side.
#[test]
fn replacing_and_cleaning_the_workspace_keeps_both_host_conversation_archives() {
    use crate::{
        runtime::{credential_store::OsCredentialStore, journal::Journal, types::BackendKind},
        setup::SetupStore,
        workspace_fresh::FreshWorkspace,
    };
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("roaming");
    let local = tmp.path().join("local");
    std::fs::create_dir_all(data.join("setup-v1")).unwrap();
    std::fs::write(data.join("setup-v1/local-vm"), b"").unwrap();
    std::fs::create_dir(&local).unwrap();
    let journal = Journal::create(&local.join("local-vm-v1"), BackendKind::Apple, vec![1]).unwrap();
    let installation = journal.record().installation_id;
    drop(journal);
    let root = Some(local.clone());
    let scopes = [
        (Surface::Chat, crate::navigator::CONVERSATION, "Chat"),
        (Surface::TryTask, DocumentId::SAMPLE, "Try a task"),
    ];
    for (surface, document, message) in scopes {
        ConversationHistory::new(root.clone(), surface)
            .save(
                document,
                Origin::Local(installation),
                Uuid::new_v4(),
                turn(message),
            )
            .unwrap();
    }
    let setup = SetupStore::with_upgrade_root(Some(data.clone()), root.clone());
    let mut workspace = FreshWorkspace::open(&data, &local).unwrap();
    // This fixture has no model slot, so the transaction never touches the OS credential store.
    let settled = workspace.replace(&setup, &OsCredentialStore).unwrap();
    let retired = local.join(format!("discarded-{}", settled.transaction));
    assert!(retired.is_dir());
    assert!(workspace.clean().unwrap().is_empty());
    assert!(!retired.exists());
    for (surface, document, message) in scopes {
        let archive = ConversationHistory::new(root.clone(), surface);
        let groups = archive.saved(document, &Place::ThisComputer).unwrap();
        assert_eq!(groups[0][0].message, message);
    }
}

fn turn(message: &str) -> SavedTurn {
    SavedTurn {
        message: message.into(),
        answer: Some("answer".into()),
        finished_at: 123,
    }
}

#[test]
fn interrupted_stage_is_never_visible_and_next_write_reuses_its_leaf() {
    let tmp = tempfile::tempdir().unwrap();
    let path = Some(tmp.path().into());
    let archive = ConversationHistory::new(path.clone(), Surface::Chat);
    let id = DocumentId::SAMPLE;
    let installation = Uuid::new_v4();
    let group = Uuid::new_v4();
    archive
        .save(id, Origin::Local(installation), group, turn("committed"))
        .unwrap();
    let root = archive.root(false).unwrap().unwrap();
    // Simulate an interruption after staging, before the atomic rename. Even a complete
    // staging file (here a valid empty ledger) is not authoritative.
    std::fs::write(tmp.path().join("chat-history").join(STAGED), b"[]").unwrap();
    let reopened = ConversationHistory::new(path, Surface::Chat);
    let saved = reopened.saved(id, &Place::ThisComputer).unwrap();
    assert_eq!(saved[0][0].message, "committed");
    reopened
        .save(id, Origin::Local(installation), group, turn("after reopen"))
        .unwrap();
    let saved = reopened.saved(id, &Place::ThisComputer).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved[0]
            .iter()
            .map(|t| t.message.as_str())
            .collect::<Vec<_>>(),
        ["committed", "after reopen"]
    );
    assert_eq!(root.entries().unwrap().count(), 1);
}

#[test]
fn reads_and_clears_are_scoped_by_document_place_and_surface() {
    let tmp = tempfile::tempdir().unwrap();
    let path = Some(tmp.path().into());
    let chat = ConversationHistory::new(path.clone(), Surface::Chat);
    let tasks = ConversationHistory::new(path, Surface::TryTask);
    let doc = DocumentId::SAMPLE;
    let another = DocumentId(Uuid::new_v4());
    let group = Uuid::new_v4();
    for (archive, id, origin, message) in [
        (&chat, doc, Origin::Local(Uuid::new_v4()), "chat local"),
        (&tasks, doc, Origin::Local(Uuid::new_v4()), "old local"),
        (&tasks, doc, Origin::Local(Uuid::new_v4()), "new local"),
        (
            &tasks,
            another,
            Origin::Local(Uuid::new_v4()),
            "another document",
        ),
        (&tasks, doc, Origin::cluster("a"), "cluster a"),
        (&tasks, doc, Origin::cluster("b"), "cluster b"),
    ] {
        archive.save(id, origin, group, turn(message)).unwrap();
    }
    let local = tasks.saved(doc, &Place::ThisComputer).unwrap();
    assert_eq!(
        local.len(),
        2,
        "installations are isolated even with equal archive group IDs"
    );
    assert_eq!(local[0][0].message, "new local");
    assert_eq!(local[1][0].message, "old local");
    let a = Place::Cluster("a".into());
    let b = Place::Cluster("b".into());
    assert_eq!(tasks.saved(doc, &a).unwrap()[0][0].message, "cluster a");
    tasks.clear(doc, &a).unwrap();
    tasks.clear(doc, &Place::ThisComputer).unwrap();
    assert!(tasks.saved(doc, &a).unwrap().is_empty());
    assert!(tasks.saved(doc, &Place::ThisComputer).unwrap().is_empty());
    assert_eq!(tasks.saved(doc, &b).unwrap()[0][0].message, "cluster b");
    assert_eq!(
        tasks.saved(another, &Place::ThisComputer).unwrap()[0][0].message,
        "another document"
    );
    assert_eq!(
        chat.saved(doc, &Place::ThisComputer).unwrap()[0][0].message,
        "chat local"
    );
}

#[test]
fn caps_count_and_serialized_bytes_and_preserves_the_last_copy_on_rejected_save() {
    let tmp = tempfile::tempdir().unwrap();
    let archive = ConversationHistory::new(Some(tmp.path().into()), Surface::TryTask);
    let doc = DocumentId::SAMPLE;
    let installation = Uuid::new_v4();
    let group = Uuid::new_v4();
    for n in 0..=MAX_TURNS {
        archive
            .save(
                doc,
                Origin::Local(installation),
                group,
                turn(&n.to_string()),
            )
            .unwrap();
    }
    let saved = archive.saved(doc, &Place::ThisComputer).unwrap();
    assert_eq!(saved[0].len(), MAX_TURNS);
    assert_eq!(saved[0][0].message, "1");
    // These escape to six JSON bytes each. Count and string lengths alone do not bound the ledger.
    let large = "\0".repeat(64 * 1024);
    for _ in 0..8 {
        archive
            .save(doc, Origin::Local(installation), group, turn(&large))
            .unwrap();
    }
    let root = archive.root(false).unwrap().unwrap();
    let committed = read(&root, COMMITTED, MAX_BYTES).unwrap();
    // This row exceeds the ledger's budget only after escaping. Refusal must not evict data.
    assert!(archive
        .save(
            doc,
            Origin::Local(installation),
            group,
            turn(&"\0".repeat(MAX_BYTES / 6 + 1))
        )
        .is_err());
    assert_eq!(read(&root, COMMITTED, MAX_BYTES).unwrap(), committed);
    assert!(root.symlink_metadata(STAGED).is_err());
    let saved = archive.saved(doc, &Place::ThisComputer).unwrap();
    assert_eq!(saved[0].len(), 5);
    assert!(saved[0].iter().all(|t| t.message == large));
    assert!(root.metadata(COMMITTED).unwrap().len() <= MAX_BYTES as u64);
    let answer = "a".repeat(1024 * 1024);
    archive
        .save(
            doc,
            Origin::Local(installation),
            group,
            SavedTurn {
                answer: Some(answer.clone()),
                ..turn("Long answer")
            },
        )
        .unwrap();
    let reopened = ConversationHistory::new(Some(tmp.path().into()), Surface::TryTask);
    let saved = reopened.saved(doc, &Place::ThisComputer).unwrap();
    assert_eq!(
        saved[0].last().unwrap().answer.as_deref(),
        Some(answer.as_str())
    );
    assert!(root.metadata(COMMITTED).unwrap().len() <= MAX_BYTES as u64);
}
