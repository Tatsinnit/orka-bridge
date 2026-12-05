use super::*;
use bridge_runtime_protocol::Uuid;
use std::{fs, path::Path};

fn owner(home: &Path, data: &Path) -> Agents {
    Agents::new(Some(home.into()), Some(data.into()))
}
fn folder(home: &Path, name: &str) -> PathBuf {
    home.join("Orka/agents").join(name)
}
fn registry(data: &Path) -> PathBuf {
    data.join("agents-v1/registry.json")
}
fn pending(home: &Path, data: &Path, name: &str, staged: bool) -> DocumentId {
    let agents = owner(home, data);
    let id = agents.create(name, None).unwrap();
    let path = folder(home, name);
    let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority()).unwrap();
    let identity = super::creation::Identity::read(&dir).unwrap();
    drop(dir); // Windows directory handles prevent the fixture rename while retained.
    let stage = format!(".bridge-create-{}", id.0);
    if staged {
        fs::rename(&path, folder(home, &stage)).unwrap();
    }
    let value = serde_json::json!({"version":1,"selected":DocumentId::SAMPLE,"agents":[],
        "pending":[{"id":id,"name":name,"stage":stage,"identity":identity}]});
    fs::write(registry(data), serde_json::to_vec(&value).unwrap()).unwrap();
    id
}

#[test]
fn creation_commits_a_blank_draft_without_editing_sample() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let agents = owner(home.path(), data.path());
    agents.sample().open().unwrap();
    agents
        .sample()
        .save("creator's edited sample".into())
        .unwrap();
    let sample_head = fs::read(folder(home.path(), "web-reader").join(".git/HEAD")).unwrap();
    let id = agents.create("helper", None).unwrap();
    let pair = agents.get(id).unwrap().inspect().unwrap().unwrap();
    assert_eq!(pair.name, "helper");
    assert_eq!(
        pair.agent,
        "---\nname: \"helper\"\nmodel: \"gpt-5.6-terra\"\nkmx:\n  schemaVersion: 1\n  runtime: orka\n---\n\n"
    );
    assert_eq!(
        pair.tests,
        "---\nschemaVersion: 1\n---\n\n# helper tests\n\n```yaml agent-test\nid: first-test\ninput: \"\"\nassertions: []\n```\n"
    );
    let root = folder(home.path(), "helper");
    let repo = git2::Repository::open(&root).unwrap();
    let commit = repo.head().unwrap().peel_to_commit().unwrap();
    assert_eq!(commit.author().name().unwrap(), "Bridge");
    let tree = commit.tree().unwrap();
    for (name, bytes) in [
        ("helper.agent.md", pair.agent.as_bytes()),
        ("helper.agent.test.md", pair.tests.as_bytes()),
    ] {
        let entry = tree.get_name(name).unwrap();
        assert_eq!(repo.find_blob(entry.id()).unwrap().content(), bytes);
    }
    assert_eq!(repo.remotes().unwrap().len(), 0);
    let statuses = repo
        .statuses(Some(git2::StatusOptions::new().include_ignored(false)))
        .unwrap();
    assert!(
        statuses.is_empty(),
        "{:?}",
        statuses
            .iter()
            .map(|s| (s.path().unwrap().to_owned(), s.status()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        agents.sample().open().unwrap().agent,
        "creator's edited sample"
    );
    assert_eq!(
        fs::read(folder(home.path(), "web-reader").join(".git/HEAD")).unwrap(),
        sample_head
    );
    assert_eq!(agents.selected().unwrap(), DocumentId::SAMPLE);
    agents.select(id).unwrap();
    assert_eq!(owner(home.path(), data.path()).selected().unwrap(), id);
    assert_eq!(
        agents.creation_root().unwrap(),
        home.path().join("Orka").join("agents").to_str().unwrap()
    );
}

#[test]
fn repo_creation_keeps_the_same_blank_draft_and_leaves_git_alone() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let repository = git2::Repository::init(checkout.path()).unwrap();
    let agents = owner(home.path(), data.path());
    let selected = agents.bind_repo(checkout.path()).unwrap();
    let id = agents
        .create_with_repo("true", Some("quote\"and\\slash"), Some(selected.id))
        .unwrap();
    let pair = agents.get(id).unwrap().open().unwrap();
    assert_eq!(pair.storage, "repo");
    assert_eq!(
        pair.agent,
        "---\nname: \"true\"\nmodel: \"quote\\\"and\\\\slash\"\nkmx:\n  schemaVersion: 1\n  runtime: orka\n---\n\n"
    );
    assert_eq!(
        pair.tests,
        "---\nschemaVersion: 1\n---\n\n# true tests\n\n```yaml agent-test\nid: first-test\ninput: \"\"\nassertions: []\n```\n"
    );
    assert!(!checkout.path().join("true/.git").exists());
    assert!(!checkout.path().join("true/.bridge-agent-folder").exists());
    assert!(repository.index().unwrap().is_empty());
    assert!(repository.head().is_err());
}

#[test]
fn valid_names_remain_yaml_strings_in_starter_metadata() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let agents = owner(home.path(), data.path());
    for name in ["null", "true", "123", "helper"] {
        let id = agents.create(name, None).unwrap();
        let pair = agents.get(id).unwrap().open().unwrap();
        let yaml = pair
            .agent
            .strip_prefix("---\n")
            .unwrap()
            .split_once("\n---\n")
            .unwrap()
            .0;
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(value["name"].as_str(), Some(name), "{name}");
    }
}

#[test]
fn catalog_model_is_validated_and_serialized_as_one_yaml_scalar() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let agents = owner(home.path(), data.path());
    for (i, model) in [
        "provider/model",
        "#tag:{quoted}",
        "'quoted'",
        "null",
        "true",
        "[model]",
        "quote\"and\\slash",
        &"m".repeat(256),
    ]
    .into_iter()
    .enumerate()
    {
        let id = agents.create(&format!("helper-{i}"), Some(model)).unwrap();
        let pair = agents.get(id).unwrap().open().unwrap();
        let yaml = pair
            .agent
            .strip_prefix("---\n")
            .unwrap()
            .split_once("\n---\n")
            .unwrap()
            .0;
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(value["model"].as_str(), Some(model));
    }
    for model in [
        "",
        "auto",
        "AuTo",
        "has space",
        "line\nbreak",
        "é",
        &"a".repeat(257),
    ] {
        assert!(
            agents.create("invalid-model", Some(model)).is_err(),
            "{model:?}"
        );
    }
    assert!(!folder(home.path(), "invalid-model").exists());
}

#[test]
fn invalid_names_do_not_create_files_or_registry() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let agents = owner(home.path(), data.path());
    for name in [
        "",
        "Upper",
        "../escape",
        "a/b",
        "a\\b",
        "a.b",
        "-a",
        "a-",
        "con",
        "prn",
        "aux",
        "nul",
        "com1",
        "lpt9",
        "web-reader",
        &"a".repeat(64),
    ] {
        assert!(agents.create(name, None).is_err(), "{name:?}");
    }
    assert!(!home.path().join("Orka").exists());
    assert!(!registry(data.path()).exists());
    assert!(Agents::new(None, Some(data.path().into()))
        .creation_root()
        .is_none());
}

#[test]
fn collisions_never_merge_even_empty_or_unregistered_destinations() {
    for existing in ["empty", "creator-file"] {
        let home = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let root = folder(home.path(), "helper");
        fs::create_dir_all(&root).unwrap();
        if existing == "creator-file" {
            fs::write(root.join("keep"), b"creator bytes").unwrap();
        }
        assert!(owner(home.path(), data.path())
            .create("helper", None)
            .is_err());
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            usize::from(existing == "creator-file")
        );
        if existing == "creator-file" {
            assert_eq!(fs::read(root.join("keep")).unwrap(), b"creator bytes");
        }
    }
}

#[test]
fn racing_publication_primitive_does_not_replace_an_empty_directory() {
    let temp = tempfile::tempdir().unwrap();
    let dir = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority()).unwrap();
    dir.create_dir("stage").unwrap();
    dir.write("stage/keep", b"staged bytes").unwrap();
    // Destination appears after staging and before the atomic publish.
    dir.create_dir("destination").unwrap();
    assert!(super::creation::publish_no_replace(&dir, "stage", "destination").is_err());
    assert_eq!(dir.read("stage/keep").unwrap(), b"staged bytes");
    assert_eq!(dir.entries().unwrap().count(), 2);
    assert_eq!(
        dir.open_dir("destination")
            .unwrap()
            .entries()
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn restart_recovers_complete_staged_or_published_exact_directory() {
    for (staged, trigger) in [
        (false, "list"),
        (true, "list"),
        (false, "selected"),
        (true, "create"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let id = pending(home.path(), data.path(), "helper", staged);
        let restarted = owner(home.path(), data.path());
        match trigger {
            "selected" => {
                restarted.selected().unwrap();
            }
            "create" => {
                restarted.create("other", None).unwrap();
            }
            _ => (),
        }
        let entries: Vec<_> = restarted
            .list()
            .unwrap()
            .into_iter()
            .filter(|e| e.name != "other")
            .collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].id, id);
        assert!(entries[1].available);
        assert_eq!(restarted.selected().unwrap(), DocumentId::SAMPLE);
        assert!(restarted.get(id).unwrap().open().is_ok());
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(registry(data.path())).unwrap()).unwrap();
        assert!(value.get("pending").is_none());
        assert!(restarted.create("helper", None).is_err());
    }
}

#[test]
fn creation_from_pair_publishes_exact_bytes_and_retries_by_fixed_id() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let agents = owner(home.path(), data.path());
    let id = DocumentId(Uuid::new_v4());
    let (agent, tests) = checked_pair("job-12345678");

    assert_eq!(
        agents
            .create_from_pair(id, "job-12345678", &agent, &tests)
            .unwrap(),
        id
    );
    assert_eq!(
        agents
            .create_from_pair(id, "job-12345678", &agent, &tests)
            .unwrap(),
        id,
        "an exact retry returns the published document"
    );
    let pair = agents.get(id).unwrap().open().unwrap();
    assert_eq!(pair.agent, agent);
    assert_eq!(pair.tests, tests);
    assert_eq!(agents.list().unwrap().len(), 2);

    assert!(agents
        .create_from_pair(id, "different-name", &agent, &tests)
        .is_err());
    assert!(agents
        .create_from_pair(id, "job-12345678", &agent, "different test bytes")
        .is_err());
    assert_eq!(agents.get(id).unwrap().open().unwrap().agent, pair.agent);
}

fn checked_pair(name: &str) -> (String, String) {
    (
        format!(
            "---\nname: {name:?}\nmodel: \"model/example\"\nkmx:\n  schemaVersion: 1\n  runtime: orka\n---\n\nFetch the page and return its title.\n"
        ),
        "---\nschemaVersion: 1\n---\n\n```yaml agent-test\nid: job\ninput: \"Read https://example.com\"\nassertions:\n  - id: check\n    type: contains\n    value: \"Example Domain\"\n```\n".into(),
    )
}

#[test]
fn pair_failure_before_pending_removes_the_stage_and_exact_retry_succeeds() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let agents = owner(home.path(), data.path());
    let id = DocumentId(Uuid::new_v4());
    let (agent, tests) = checked_pair("job-12345678");

    let failed = agents.create_from_pair_with_hook(id, "job-12345678", &agent, &tests, |point| {
        if point == "before-pending" {
            Err("injected failure")
        } else {
            Ok(())
        }
    });
    assert_eq!(failed, Err("injected failure"));
    assert_eq!(
        agents.list().unwrap().len(),
        1,
        "no blank agent is registered"
    );
    assert!(!folder(home.path(), "job-12345678").exists());
    let stages: Vec<_> = fs::read_dir(folder(home.path(), ""))
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".bridge-create-")
        })
        .collect();
    assert!(stages.is_empty(), "the unjournaled stage is removed");

    assert_eq!(
        agents
            .create_from_pair(id, "job-12345678", &agent, &tests)
            .unwrap(),
        id
    );
    assert_eq!(agents.get(id).unwrap().open().unwrap().tests, tests);
    assert_eq!(
        fs::read_dir(folder(home.path(), ""))
            .unwrap()
            .flatten()
            .filter(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with(".bridge-create-"))
            .count(),
        0,
        "the successful retry leaves no stage"
    );
}

#[test]
fn pair_failure_after_publish_recovers_exact_retry_and_refuses_differences() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let agents = owner(home.path(), data.path());
    let id = DocumentId(Uuid::new_v4());
    let (agent, tests) = checked_pair("job-12345678");

    let failed = agents.create_from_pair_with_hook(id, "job-12345678", &agent, &tests, |point| {
        if point == "after-publish" {
            Err("reply lost")
        } else {
            Ok(())
        }
    });
    assert_eq!(failed, Err("reply lost"));
    assert!(folder(home.path(), "job-12345678").exists());

    let restarted = owner(home.path(), data.path());
    let (other_agent, other_tests) = checked_pair("different-name");
    assert!(restarted
        .create_from_pair(id, "different-name", &other_agent, &other_tests)
        .is_err());
    assert_eq!(
        restarted
            .create_from_pair(id, "job-12345678", &agent, &tests)
            .unwrap(),
        id
    );
    let (different_agent, different_tests) = (
        agent.replace("Fetch the page", "Read the page"),
        tests.replace("Example Domain", "A different title"),
    );
    assert!(restarted
        .create_from_pair(id, "job-12345678", &different_agent, &different_tests,)
        .is_err());
    let pair = restarted.get(id).unwrap().open().unwrap();
    assert_eq!(pair.agent, agent);
    assert_eq!(pair.tests, tests);
}

#[test]
fn a_late_pair_name_collision_allows_the_same_job_to_retry_with_a_free_name() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let agents = owner(home.path(), data.path());
    let id = DocumentId(Uuid::new_v4());
    let name = "job-12345678";
    let root = folder(home.path(), name);
    let (agent, tests) = checked_pair(name);
    assert!(agents
        .create_from_pair_with_hook(id, name, &agent, &tests, |point| {
            if point == "before-pending" {
                fs::create_dir(&root).unwrap();
                fs::write(root.join("keep"), b"creator bytes").unwrap();
            }
            Ok(())
        })
        .unwrap_err()
        .contains("Choose another name"));
    assert_eq!(fs::read(root.join("keep")).unwrap(), b"creator bytes");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);

    let restarted = owner(home.path(), data.path());
    let next = "different-name";
    let (agent, tests) = checked_pair(next);
    assert_eq!(
        restarted
            .create_from_pair(id, next, &agent, &tests)
            .unwrap(),
        id
    );
    let kept = restarted.get(id).unwrap().open().unwrap();
    assert_eq!((kept.agent, kept.tests), (agent, tests));
    assert_eq!(fs::read(root.join("keep")).unwrap(), b"creator bytes");
    assert_eq!(fs::read_dir(folder(home.path(), "")).unwrap().count(), 2);
}

#[test]
fn pair_publication_never_replaces_a_name_collision() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = folder(home.path(), "job-12345678");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("keep"), b"creator bytes").unwrap();
    let (agent, tests) = checked_pair("job-12345678");

    assert!(owner(home.path(), data.path())
        .create_from_pair(DocumentId(Uuid::new_v4()), "job-12345678", &agent, &tests)
        .is_err());
    assert_eq!(fs::read(root.join("keep")).unwrap(), b"creator bytes");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn recovery_rejects_replaced_directory_even_with_copied_marker() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let id = pending(home.path(), data.path(), "helper", false);
    let root = folder(home.path(), "helper");
    let retained = folder(home.path(), "retained");
    fs::rename(&root, &retained).unwrap();
    fs::create_dir(&root).unwrap();
    for entry in fs::read_dir(&retained)
        .unwrap()
        .flatten()
        .filter(|e| e.file_type().unwrap().is_file())
    {
        fs::copy(entry.path(), root.join(entry.file_name())).unwrap();
    }
    fs::rename(retained.join(".git"), root.join(".git")).unwrap();
    assert!(AgentFolder::created(Some(home.path().into()), "helper", id)
        .unwrap()
        .available());
    let restarted = owner(home.path(), data.path());
    assert_eq!(restarted.list().unwrap().len(), 1);
    assert_eq!(restarted.selected().unwrap(), DocumentId::SAMPLE);
    assert!(restarted.get(id).is_err());
    assert!(restarted.create("helper", None).is_err());
    assert!(restarted.register_created("helper").is_err());
    assert_eq!(restarted.list().unwrap().len(), 1);
    assert!(retained.join("helper.agent.md").exists());
    assert!(root.join("helper.agent.md").exists());
    assert!(restarted.create("other", None).is_ok());
}

#[cfg(unix)]
#[test]
fn unrecoverable_pending_reads_do_not_rewrite_the_registry() {
    use std::os::unix::fs::MetadataExt;
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    pending(home.path(), data.path(), "helper", false);
    fs::rename(folder(home.path(), "helper"), folder(home.path(), "moved")).unwrap();
    let path = registry(data.path());
    let before = fs::metadata(&path).unwrap().ino();
    let restarted = owner(home.path(), data.path());
    assert_eq!(restarted.list().unwrap().len(), 1);
    assert_eq!(fs::metadata(&path).unwrap().ino(), before);
    assert_eq!(restarted.selected().unwrap(), DocumentId::SAMPLE);
    assert_eq!(fs::metadata(path).unwrap().ino(), before);
}

#[test]
fn concurrent_creators_have_one_winner_without_clobbering() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let owners = [
        owner(home.path(), data.path()),
        owner(home.path(), data.path()),
    ];
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let threads: Vec<_> = owners
        .into_iter()
        .map(|agents| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                agents.create("helper", None)
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let winner = results.into_iter().find_map(Result::ok).unwrap();
    let restarted = owner(home.path(), data.path());
    assert_eq!(restarted.list().unwrap().len(), 2);
    fs::remove_dir_all(folder(home.path(), "helper")).unwrap();
    restarted.select(winner).unwrap();
    assert_eq!(restarted.selected().unwrap(), winner);
    assert!(!restarted.list().unwrap()[1].available);
    assert!(restarted.get(winner).unwrap().open().is_err());
}
