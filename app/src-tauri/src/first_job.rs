//! Durable first-job intent. The renderer supplies text, never a storage path.
use crate::{
    agent_folder::{invalid, options, read, regular, replace, sync, DocumentId},
    setup::{FirstJobPhase, FirstJobSnapshot},
};
use bridge_runtime_protocol::Uuid;
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

const DIRECTORY: &str = "first-job-v1";
const RECORD: &str = "intent.json";
const OWNER: &str = "owner.lock";
const VERSION: u32 = 1;
const MAX_PROMPT: usize = 8 * 1024;
// Every accepted byte can require two JSON bytes (quotes, slashes, newlines or
// tabs). Keep a fixed allowance for the version, UUID, phase and object keys.
const MAX_RECORD: usize = MAX_PROMPT * 2 + 1024;
// Future schemas remain bounded but can still be surfaced for explicit discard.
const MAX_UNREADABLE_RECORD: usize = bridge_runtime_protocol::MAX_FILE;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    version: u32,
    job: FirstJobSnapshot,
}

pub struct FirstJobStore {
    app_local_data: Option<PathBuf>,
    lock: Mutex<StoreState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirstJobStatus {
    Absent,
    Saved(FirstJobSnapshot),
    Unreadable { token: Uuid },
}

#[derive(Default)]
struct StoreState {
    unreadable: Option<(Uuid, [u8; 32])>,
    discarded: Option<Uuid>,
}

enum Observed {
    Absent,
    Saved(FirstJobSnapshot),
    Unreadable([u8; 32]),
}

impl FirstJobStore {
    pub fn new(app_local_data: Option<PathBuf>) -> Self {
        Self {
            app_local_data,
            lock: Mutex::new(StoreState::default()),
        }
    }

    pub fn status(&self) -> io::Result<FirstJobStatus> {
        self.status_with_sync(sync)
    }

    fn status_with_sync(
        &self,
        sync_root: impl FnOnce(&Dir) -> io::Result<()>,
    ) -> io::Result<FirstJobStatus> {
        let mut state = self.lock.lock().map_err(|_| invalid())?;
        let Some(root) = self.root(false)? else {
            state.unreadable = None;
            return Ok(FirstJobStatus::Absent);
        };
        let _owner = owner(&root)?;
        // A prior rename can be visible even when its directory flush failed.
        // Retry that flush before acknowledging any observed state.
        sync_root(&root)?;
        Ok(match Self::observe_root(Some(&root))? {
            Observed::Absent => {
                state.unreadable = None;
                FirstJobStatus::Absent
            }
            Observed::Saved(job) => {
                state.unreadable = None;
                state.discarded = None;
                FirstJobStatus::Saved(job)
            }
            Observed::Unreadable(digest) => {
                let token = state
                    .unreadable
                    .filter(|(_, observed)| *observed == digest)
                    .map(|(token, _)| token)
                    .unwrap_or_else(Uuid::new_v4);
                state.unreadable = Some((token, digest));
                state.discarded = None;
                FirstJobStatus::Unreadable { token }
            }
        })
    }

    pub fn begin(&self, prompt: String) -> io::Result<FirstJobSnapshot> {
        self.begin_with(prompt, sync, |root, bytes| replace(root, RECORD, bytes))
    }

    fn begin_with(
        &self,
        prompt: String,
        sync_root: impl FnOnce(&Dir) -> io::Result<()>,
        commit: impl FnOnce(&Dir, &[u8]) -> io::Result<()>,
    ) -> io::Result<FirstJobSnapshot> {
        let prompt = normalize(prompt)?;
        let mut state = self.lock.lock().map_err(|_| invalid())?;
        let root = self.root(true)?.ok_or_else(invalid)?;
        let _owner = owner(&root)?;
        // Also retries a prior intent rename whose final directory flush failed.
        sync_root(&root)?;
        match Self::observe_root(Some(&root))? {
            Observed::Saved(existing) => {
                state.unreadable = None;
                state.discarded = None;
                return if existing.prompt == prompt {
                    Ok(existing)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "a different first job is already saved",
                    ))
                };
            }
            Observed::Unreadable(_) => return Err(invalid()),
            Observed::Absent => {
                state.unreadable = None;
                state.discarded = None;
            }
        }
        let job = FirstJobSnapshot {
            id: Uuid::new_v4(),
            prompt,
            phase: FirstJobPhase::Setup,
        };
        let bytes = serde_json::to_vec(&Record {
            version: VERSION,
            job: job.clone(),
        })
        .map_err(|_| invalid())?;
        if bytes.len() > MAX_RECORD {
            return Err(invalid());
        }
        commit(&root, &bytes)?;
        state.unreadable = None;
        state.discarded = None;
        Ok(job)
    }

    pub fn discard(&self, id: Uuid) -> io::Result<()> {
        if id.is_nil() {
            return Err(invalid());
        }
        let mut state = self.lock.lock().map_err(|_| invalid())?;
        let Some(root) = self.root(false)? else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let _owner = owner(&root)?;
        sync(&root)?;
        let Observed::Saved(current) = Self::observe_root(Some(&root))? else {
            return Err(io::ErrorKind::NotFound.into());
        };
        if current.id != id {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        root.remove_file(RECORD)?;
        sync(&root)?;
        state.unreadable = None;
        state.discarded = None;
        Ok(())
    }

    pub fn with_saved_job<T>(
        &self,
        id: DocumentId,
        prompt: &str,
        use_job: impl FnOnce(FirstJobSnapshot) -> T,
    ) -> io::Result<T> {
        let mut state = self.lock.lock().map_err(|_| invalid())?;
        let Some(root) = self.root(false)? else {
            state.unreadable = None;
            return Err(io::ErrorKind::NotFound.into());
        };
        let _owner = owner(&root)?;
        sync(&root)?;
        match Self::observe_root(Some(&root))? {
            Observed::Saved(job) if job.id == id.0 && job.prompt == prompt => {
                state.unreadable = None;
                state.discarded = None;
                Ok(use_job(job))
            }
            Observed::Absent => {
                state.unreadable = None;
                Err(io::ErrorKind::NotFound.into())
            }
            Observed::Saved(_) | Observed::Unreadable(_) => {
                Err(io::ErrorKind::PermissionDenied.into())
            }
        }
    }

    pub fn discard_unreadable(&self, token: Uuid) -> io::Result<()> {
        if token.is_nil() {
            return Err(invalid());
        }
        let mut state = self.lock.lock().map_err(|_| invalid())?;
        let Some(root) = self.root(false)? else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let _owner = owner(&root)?;
        sync(&root)?;
        match Self::observe_root(Some(&root))? {
            Observed::Unreadable(digest) if state.unreadable == Some((token, digest)) => {
                root.remove_file(RECORD)?;
                sync(&root)?;
                state.unreadable = None;
                state.discarded = Some(token);
                Ok(())
            }
            Observed::Unreadable(_) | Observed::Saved(_) => {
                Err(io::ErrorKind::PermissionDenied.into())
            }
            // A prior unlink can be visible even when its directory flush failed.
            Observed::Absent
                if state
                    .unreadable
                    .is_some_and(|(observed, _)| observed == token)
                    || state.discarded == Some(token) =>
            {
                state.unreadable = None;
                state.discarded = Some(token);
                Ok(())
            }
            Observed::Absent => Err(io::ErrorKind::NotFound.into()),
        }
    }

    fn observe_root(root: Option<&Dir>) -> io::Result<Observed> {
        let Some(root) = root else {
            return Ok(Observed::Absent);
        };
        match root.symlink_metadata(RECORD) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Observed::Absent),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        let bytes = read(root, RECORD, MAX_UNREADABLE_RECORD)?;
        let digest = Sha256::digest(&bytes).into();
        if bytes.len() > MAX_RECORD {
            return Ok(Observed::Unreadable(digest));
        }
        let Ok(record) = serde_json::from_slice::<Record>(&bytes) else {
            return Ok(Observed::Unreadable(digest));
        };
        if record.version != VERSION
            || record.job.id.is_nil()
            || !normalize(record.job.prompt.clone()).is_ok_and(|prompt| prompt == record.job.prompt)
        {
            return Ok(Observed::Unreadable(digest));
        }
        Ok(Observed::Saved(record.job))
    }

    fn root(&self, create: bool) -> io::Result<Option<Dir>> {
        let parent = self.app_local_data.as_ref().ok_or_else(invalid)?;
        match fs::symlink_metadata(parent) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                create_app_root(parent)?;
            }
            Err(error) => return Err(error),
            Ok(metadata) if !metadata.file_type().is_dir() => return Err(invalid()),
            Ok(_) => {}
        }
        let path = parent.join(DIRECTORY);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    fs::DirBuilder::new().mode(0o700).create(&path)?;
                }
                #[cfg(windows)]
                drop(crate::runtime::windows::security::create_af_directory(
                    &path,
                )?);
            }
            Err(error) => return Err(error),
            Ok(metadata) if !metadata.file_type().is_dir() => return Err(invalid()),
            Ok(_) => {}
        }
        #[cfg(windows)]
        let _private = crate::runtime::windows::security::private_af_directory(&path)?;
        let app_root = Dir::open_ambient_dir(parent, cap_std::ambient_authority())?;
        if create {
            // Retry both mkdir publications if an earlier parent flush failed.
            sync(&Dir::open_ambient_dir(
                parent.parent().ok_or_else(invalid)?,
                cap_std::ambient_authority(),
            )?)?;
            sync(&app_root)?;
        }
        let root = app_root.open_dir_nofollow(DIRECTORY)?;
        #[cfg(unix)]
        {
            use cap_std::fs::PermissionsExt;
            if root.dir_metadata()?.permissions().mode() & 0o077 != 0 {
                return Err(invalid());
            }
        }
        Ok(Some(root))
    }
}

fn owner(root: &Dir) -> io::Result<std::fs::File> {
    let mut options = options();
    options.read(true).write(true).create(true);
    let file = root.open_with(OWNER, &options)?;
    regular(&file)?;
    let file = file.into_std();
    file.lock()?;
    Ok(file)
}

// Publish a newly created app-data path one ancestor at a time. A failed
// parent flush prevents a deeper first-job directory from being acknowledged.
fn create_app_root(path: &Path) -> io::Result<()> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => (),
        Ok(_) => return Err(invalid()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create_app_root(path.parent().ok_or_else(invalid)?)?;
            fs::create_dir(path)?;
        }
        Err(error) => return Err(error),
    }
    sync(&Dir::open_ambient_dir(
        path.parent().ok_or_else(invalid)?,
        cap_std::ambient_authority(),
    )?)
}

fn normalize(prompt: String) -> io::Result<String> {
    let prompt = prompt.replace("\r\n", "\n").replace('\r', "\n");
    let prompt = prompt.trim().to_owned();
    if prompt.is_empty()
        || prompt.len() > MAX_PROMPT
        || prompt.chars().any(|character| {
            character == '\0' || character.is_control() && !matches!(character, '\n' | '\t')
        })
    {
        return Err(invalid());
    }
    Ok(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn begin_is_durable_and_only_same_prompt_retries_are_idempotent() {
        let temp = tempfile::tempdir().unwrap();
        let path = Some(temp.path().join("local"));
        let store = FirstJobStore::new(path.clone());
        let first = store
            .begin("  Explain this API\r\nbriefly.  ".into())
            .unwrap();
        assert_eq!(first.prompt, "Explain this API\nbriefly.");
        assert_eq!(store.begin(first.prompt.clone()).unwrap(), first);
        assert_eq!(
            FirstJobStore::new(path).status().unwrap(),
            FirstJobStatus::Saved(first)
        );
        assert_eq!(
            store
                .begin("Replace the saved job".into())
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn maximum_escaped_prompt_fits_the_bounded_record() {
        let temp = tempfile::tempdir().unwrap();
        let path = Some(temp.path().join("local"));
        let store = FirstJobStore::new(path.clone());
        let prompt = "\"".repeat(MAX_PROMPT);
        let saved = store.begin(prompt.clone()).unwrap();
        assert_eq!(saved.prompt, prompt);
        assert_eq!(
            FirstJobStore::new(path).status().unwrap(),
            FirstJobStatus::Saved(saved)
        );
    }

    #[test]
    fn invalid_or_corrupt_intent_never_becomes_replaceable_absence() {
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        for prompt in ["", " \r\n ", "contains\0nul"] {
            assert!(store.begin(prompt.into()).is_err());
        }
        let root = store.root(true).unwrap().unwrap();
        replace(&root, RECORD, br#"{"version":1,"job":{"id":"00000000-0000-0000-0000-000000000000","prompt":"job","phase":"setup"}}"#).unwrap();
        assert!(matches!(
            store.status().unwrap(),
            FirstJobStatus::Unreadable { .. }
        ));
        assert!(store.begin("new job".into()).is_err());
    }

    #[test]
    fn retries_directory_sync_before_acknowledging_visible_intent() {
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        let failed = || io::Error::other("synthetic directory sync failure");

        // Model replace's final boundary: the rename is visible, but the
        // directory flush fails and the first call cannot acknowledge the job.
        assert_eq!(
            store
                .begin_with("A local job".into(), sync, |root, bytes| {
                    let temp = format!(".bridge-{}", Uuid::new_v4());
                    let mut options = options();
                    options.write(true).create_new(true);
                    let mut file = root.open_with(&temp, &options)?;
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    drop(file);
                    root.rename(&temp, root, RECORD)?;
                    Err(failed())
                })
                .unwrap_err()
                .kind(),
            io::ErrorKind::Other
        );
        let root = store.root(false).unwrap().unwrap();
        let visible: Record =
            serde_json::from_slice(&read(&root, RECORD, MAX_RECORD).unwrap()).unwrap();

        // A retry still cannot acknowledge the visible record until the
        // directory itself has been flushed successfully.
        assert_eq!(
            store
                .begin_with(
                    visible.job.prompt.clone(),
                    |_| Err(failed()),
                    |_, _| unreachable!(),
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::Other
        );
        assert_eq!(
            store
                .status_with_sync(|_| Err(failed()))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Other
        );
        assert_eq!(
            store.begin(visible.job.prompt.clone()).unwrap(),
            visible.job
        );
        assert_eq!(store.status().unwrap(), FirstJobStatus::Saved(visible.job));
    }

    #[test]
    fn a_run_requires_the_exact_native_saved_job() {
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        let job = store.begin("A local job".into()).unwrap();
        let id = DocumentId(job.id);

        assert_eq!(
            store
                .with_saved_job(id, "A changed job", |_| ())
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            store
                .with_saved_job(DocumentId(Uuid::new_v4()), &job.prompt, |_| ())
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            store
                .with_saved_job(id, &job.prompt, |saved| saved)
                .unwrap(),
            job
        );
    }

    #[test]
    fn a_newer_intent_can_be_discarded_but_a_valid_replacement_cannot() {
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        let root = store.root(true).unwrap().unwrap();
        let future = FirstJobSnapshot {
            id: Uuid::new_v4(),
            prompt: "A job from a newer build".into(),
            phase: FirstJobPhase::Setup,
        };
        replace(
            &root,
            RECORD,
            &serde_json::to_vec(&serde_json::json!({
                "version": VERSION + 1,
                "job": future,
            }))
            .unwrap(),
        )
        .unwrap();
        let FirstJobStatus::Unreadable { token } = store.status().unwrap() else {
            panic!("expected unreadable intent")
        };
        assert_eq!(
            store.status().unwrap(),
            FirstJobStatus::Unreadable { token }
        );

        let valid = FirstJobSnapshot {
            id: Uuid::new_v4(),
            prompt: "A valid replacement".into(),
            phase: FirstJobPhase::Setup,
        };
        let bytes = serde_json::to_vec(&Record {
            version: VERSION,
            job: valid.clone(),
        })
        .unwrap();
        replace(&root, RECORD, &bytes).unwrap();
        assert_eq!(
            store.discard_unreadable(token).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(store.status().unwrap(), FirstJobStatus::Saved(valid));

        replace(&root, RECORD, br#"{"version":2,"job":{"changed":true}}"#).unwrap();
        let FirstJobStatus::Unreadable { token } = store.status().unwrap() else {
            panic!("expected replacement unreadable intent")
        };
        store.discard_unreadable(token).unwrap();
        assert_eq!(store.status().unwrap(), FirstJobStatus::Absent);
        store.discard_unreadable(token).unwrap();
    }

    #[test]
    fn a_bounded_oversized_record_can_be_explicitly_discarded() {
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        let root = store.root(true).unwrap().unwrap();
        replace(&root, RECORD, &vec![b'x'; MAX_RECORD + 1]).unwrap();
        let FirstJobStatus::Unreadable { token } = store.status().unwrap() else {
            panic!("expected unreadable oversized intent")
        };

        store.discard_unreadable(token).unwrap();
        assert_eq!(store.status().unwrap(), FirstJobStatus::Absent);
    }

    #[test]
    fn an_unbounded_record_remains_a_storage_error() {
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        let root = store.root(true).unwrap().unwrap();
        replace(&root, RECORD, &vec![b'x'; MAX_UNREADABLE_RECORD + 1]).unwrap();

        assert!(store.status().is_err());
    }

    #[test]
    fn stale_token_cannot_discard_a_different_unreadable_intent() {
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        let root = store.root(true).unwrap().unwrap();
        replace(&root, RECORD, br#"{"version":2,"job":{"old":true}}"#).unwrap();
        let FirstJobStatus::Unreadable { token } = store.status().unwrap() else {
            panic!("expected unreadable intent")
        };
        let replacement = br#"{"version":3,"job":{"new":true}}"#;
        replace(&root, RECORD, replacement).unwrap();
        assert_eq!(
            store.discard_unreadable(token).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(read(&root, RECORD, MAX_RECORD).unwrap(), replacement);
    }

    #[test]
    fn observing_absence_revokes_an_unreadable_intent_token() {
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        let root = store.root(true).unwrap().unwrap();
        let record = br#"{"version":2,"job":{"same":true}}"#;
        replace(&root, RECORD, record).unwrap();
        let FirstJobStatus::Unreadable { token } = store.status().unwrap() else {
            panic!("expected unreadable intent")
        };

        root.remove_file(RECORD).unwrap();
        sync(&root).unwrap();
        assert_eq!(store.status().unwrap(), FirstJobStatus::Absent);
        replace(&root, RECORD, record).unwrap();

        assert_eq!(
            store.discard_unreadable(token).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(read(&root, RECORD, MAX_RECORD).unwrap(), record);
    }

    #[test]
    fn storage_errors_are_not_reported_as_unreadable_records() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("not-a-directory");
        fs::write(&path, b"data").unwrap();
        let store = FirstJobStore::new(Some(path));
        assert!(store.status().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn prompt_directory_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        store.begin("A local job".into()).unwrap();
        let mode = fs::metadata(temp.path().join(DIRECTORY))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }

    #[test]
    fn discard_requires_the_current_native_identity() {
        let temp = tempfile::tempdir().unwrap();
        let store = FirstJobStore::new(Some(temp.path().into()));
        let job = store.begin("A local job".into()).unwrap();
        assert_eq!(
            store.discard(Uuid::new_v4()).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(store.status().unwrap(), FirstJobStatus::Saved(job.clone()));
        store.discard(job.id).unwrap();
        assert_eq!(store.status().unwrap(), FirstJobStatus::Absent);
        assert_eq!(
            store.discard(job.id).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
