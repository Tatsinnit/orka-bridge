//! Host-only copies of settled turns. Nothing here can construct a live conversation.
use crate::{
    agent_folder::{child, invalid, options, read, sync, DocumentId},
    chat::Place,
};
use bridge_runtime_protocol::Uuid;
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::Mutex,
};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_TURNS: usize = 200;
const COMMITTED: &str = "turns-v1.json";
const STAGED: &str = "turns-v1.new";

#[derive(Clone, Copy)]
pub enum Surface {
    Chat,
    TryTask,
}

#[derive(PartialEq, Serialize, Deserialize)]
pub(crate) enum Origin {
    Local(Uuid),
    Cluster([u8; 32]),
}
impl Origin {
    pub(crate) fn cluster(key: &str) -> Self {
        Self::Cluster(Sha256::digest(key.as_bytes()).into())
    }
    fn matches(&self, place: &Place) -> bool {
        match place {
            Place::ThisComputer => matches!(self, Self::Local(_)),
            Place::Cluster(key) => *self == Self::cluster(key),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavedTurn {
    pub(crate) message: String,
    pub(crate) answer: Option<String>,
    pub(crate) finished_at: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    document: DocumentId,
    origin: Origin,
    // Random archive grouping key, never an Orka Agent, Task or Session identifier.
    group: Uuid,
    turn: SavedTurn,
}

pub struct ConversationHistory {
    path: Option<PathBuf>,
    surface: Surface,
    gate: Mutex<()>,
}
impl ConversationHistory {
    pub fn new(path: Option<PathBuf>, surface: Surface) -> Self {
        Self {
            path,
            surface,
            gate: Mutex::new(()),
        }
    }
    fn root(&self, create: bool) -> io::Result<Option<Dir>> {
        let path = self.path.as_ref().ok_or_else(invalid)?;
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                std::fs::create_dir_all(path)?;
            }
            Err(e) => return Err(e),
            Ok(meta) if !meta.file_type().is_dir() => return Err(invalid()),
            _ => (),
        }
        let parent = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
        let name = match self.surface {
            Surface::Chat => "chat-history",
            Surface::TryTask => "try-task-history",
        };
        if create {
            return child(&parent, name).map(Some);
        }
        match parent.open_dir_nofollow(name) {
            Ok(dir) => Ok(Some(dir)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn load(root: &Dir) -> io::Result<Vec<Row>> {
        match root.symlink_metadata(COMMITTED) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
            Ok(_) => (),
        }
        let rows: Vec<Row> = serde_json::from_slice(&read(root, COMMITTED, MAX_BYTES)?)?;
        if rows.len() > MAX_TURNS {
            return Err(invalid());
        }
        Ok(rows)
    }
    pub(crate) fn save(
        &self,
        document: DocumentId,
        origin: Origin,
        group: Uuid,
        turn: SavedTurn,
    ) -> io::Result<()> {
        // Raw text is a lower bound on its serialized size and caps the temporary encoding.
        if turn
            .message
            .len()
            .saturating_add(turn.answer.as_ref().map_or(0, String::len))
            > MAX_BYTES
        {
            return Err(invalid());
        }
        let bytes = serde_json::to_vec(&Row {
            document,
            origin,
            group,
            turn,
        })?;
        let mut len = 2 + bytes.len(); // [] and the new turn
        if len > MAX_BYTES {
            return Err(invalid());
        }
        let _guard = self.gate.lock().unwrap();
        let root = self.root(true)?.ok_or_else(invalid)?;
        let rows = Self::load(&root)?;
        let mut newest = vec![bytes];
        for row in rows.iter().rev().take(MAX_TURNS - 1) {
            let bytes = serde_json::to_vec(row)?;
            let extra = bytes.len() + 1;
            if len + extra > MAX_BYTES {
                break;
            }
            len += extra;
            newest.push(bytes);
        }
        let mut bytes = Vec::with_capacity(len);
        bytes.push(b'[');
        for row in newest.into_iter().rev() {
            if bytes.len() > 1 {
                bytes.push(b',');
            }
            bytes.extend(row);
        }
        bytes.push(b']');
        commit(&root, &bytes)
    }
    /// Newest conversations first, with each conversation's turns in order. A conversation's
    /// archive key never crosses a confirmed binding change, including a local replacement.
    pub fn saved(&self, document: DocumentId, place: &Place) -> io::Result<Vec<Vec<SavedTurn>>> {
        let _guard = self.gate.lock().unwrap();
        let Some(root) = self.root(false)? else {
            return Ok(vec![]);
        };
        let mut groups: Vec<((Origin, Uuid), Vec<SavedTurn>)> = vec![];
        for row in Self::load(&root)?
            .into_iter()
            .rev()
            .filter(|r| r.document == document && r.origin.matches(place))
        {
            let key = (row.origin, row.group);
            if let Some((_, turns)) = groups.iter_mut().find(|(existing, _)| *existing == key) {
                turns.push(row.turn);
            } else {
                groups.push((key, vec![row.turn]));
            }
        }
        Ok(groups
            .into_iter()
            .map(|(_, mut turns)| {
                turns.reverse();
                turns
            })
            .collect())
    }
    pub fn clear(&self, document: DocumentId, place: &Place) -> io::Result<()> {
        let _guard = self.gate.lock().unwrap();
        let Some(root) = self.root(false)? else {
            return Ok(());
        };
        let mut rows = Self::load(&root)?;
        rows.retain(|r| r.document != document || !r.origin.matches(place));
        commit(&root, &serde_json::to_vec(&rows)?)
    }
}

// The fixed staging leaf can be left by a crash but is never read as committed. Recreate its
// inode, so neither a symlink nor a hardlink at either leaf can redirect/truncate another file.
fn commit(root: &Dir, bytes: &[u8]) -> io::Result<()> {
    discard_stage(root)?;
    let mut opts = options();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result = (|| {
        let mut file = root.open_with(STAGED, &opts)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        root.rename(STAGED, root, COMMITTED)?;
        sync(root)
    })();
    if result.is_err() {
        let _ = discard_stage(root);
    }
    result
}
fn discard_stage(root: &Dir) -> io::Result<()> {
    match root.remove_file(STAGED) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
#[path = "conversation_history_tests.rs"]
mod tests;
