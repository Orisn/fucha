//! Fucha's own file-only load/save path. The legacy list loader is never called.
use super::{safe_url, task_path};
use mdm_core::{
    model::{Category, Item, Status},
    session::Core,
};
use mdm_engine::{
    naming::part_path,
    state::{ResumeState, state_path},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

const VERSION: u32 = 1;
const LIMIT: u64 = 4 * 1024 * 1024;
pub(super) const MAX_ROWS: usize = 500;
const OWNED_DIR: &str = "owned-core-dev-v1";
const FILE: &str = "fucha-queue.json";
const TRANSFERS: &str = "transfer-settings-v1.json";
const TRANSFER_LIMIT: u64 = 4096;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Fucha task store refused")
}

pub(super) fn own_dir(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(name);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    existing_dir(parent, name)
}

pub(super) fn existing_dir(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(name);
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_dir() || is_link(&meta) || path.canonicalize()? != path {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || meta.uid() != fs::metadata(parent)?.uid() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(path)
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(super) fn regular_or_missing(file: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() && !is_link(&meta) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
            }
            Ok(Some(meta))
        }
        Ok(_) => Err(io::ErrorKind::PermissionDenied.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) struct Profile {
    pub data: PathBuf,
    pub downloads: PathBuf,
    // Keep this handle open until the runtime and disk operations are completely done.
    _lock: fs::File,
}
impl Profile {
    pub fn open(scope: &str) -> io::Result<Self> {
        let base = dirs::data_local_dir().ok_or(io::ErrorKind::NotFound)?;
        if !base.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Self::in_base(&base.canonicalize()?, scope)
    }
    #[cfg(windows)]
    pub(super) fn media_worker_paths() -> io::Result<(PathBuf, PathBuf)> {
        // Called only by the gated child, no files created or legacy state opened.
        let base = dirs::data_local_dir()
            .ok_or(io::ErrorKind::NotFound)?
            .canonicalize()?;
        let app = existing_dir(&base, "Fucha")?;
        let root = existing_dir(&app, OWNED_DIR)?;
        Ok((
            existing_dir(&root, "data")?,
            existing_dir(&root, "downloads")?,
        ))
    }
    pub fn open_for_probe() -> io::Result<Self> {
        let base = dirs::data_local_dir()
            .ok_or(io::ErrorKind::NotFound)?
            .canonicalize()?;
        let app = existing_dir(&base, "Fucha")?;
        let root = existing_dir(&app, OWNED_DIR)?;
        let data = existing_dir(&root, "data")?;
        let downloads = existing_dir(&root, "downloads")?;
        let lock_path = data.join("instance.lock");
        if regular_or_missing(&lock_path)?.is_none() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)?;
        lock.try_lock().map_err(io::Error::from)?;
        Ok(Self {
            data,
            downloads,
            _lock: lock,
        })
    }
    #[cfg(test)]
    pub(super) fn test_owned(base: &Path) -> io::Result<Self> {
        Self::in_base(base, "dev")
    }

    fn in_base(base: &Path, scope: &str) -> io::Result<Self> {
        let app = own_dir(base, "Fucha")?;
        let directory = match scope {
            "dev" => OWNED_DIR,
            _ => return Err(invalid()),
        };
        let root = own_dir(&app, directory)?;
        let data = own_dir(&root, "data")?;
        let lock_path = data.join("instance.lock");
        regular_or_missing(&lock_path)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_path)?;
        lock.try_lock().map_err(io::Error::from)?;
        let downloads = own_dir(&root, "downloads")?;
        Ok(Self {
            data,
            downloads,
            _lock: lock,
        })
    }

    // Keep this separate from the version-1 queue. An older pair can roll back without
    // erasing the new settings or having to parse unknown queue fields.
    pub fn load_transfers(&self) -> io::Result<super::wire::TransferSettings> {
        if self.data.canonicalize()? != self.data {
            return Err(invalid());
        }
        let path = self.data.join(TRANSFERS);
        if regular_or_missing(&path)?.is_none() {
            return Ok(Default::default());
        }
        let mut data = Vec::new();
        fs::File::open(path)?
            .take(TRANSFER_LIMIT + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > TRANSFER_LIMIT {
            return Err(invalid());
        }
        serde_json::from_slice(&data).map_err(|_| invalid())
    }

    pub fn save_transfers(&self, value: &super::wire::TransferSettings) -> io::Result<()> {
        if self.data.canonicalize()? != self.data {
            return Err(invalid());
        }
        let path = self.data.join(TRANSFERS);
        regular_or_missing(&path)?;
        let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
        if bytes.len() as u64 > TRANSFER_LIMIT {
            return Err(invalid());
        }
        mdm_ipc::private_write(&path, &bytes)
    }

    pub fn restore(&self, core: &mut Core) -> io::Result<()> {
        let path = self.data.join(FILE);
        let Some(meta) = regular_or_missing(&path)? else {
            return Ok(());
        };
        if meta.len() > LIMIT {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        let state: State = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if state.version != VERSION
            || state.rows.len() > MAX_ROWS
            || state.next_id == 0
            || state.next_id >= super::wire::TORRENT_FIRST
            || state.queues.len() != core.queues.len()
        {
            return Err(invalid());
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut items = Vec::new();
        let mut stopped = HashSet::new();
        // Validate *every* stored row before doing I/O for any destination.
        for row in state.rows {
            if row.id == 0
                || row.id >= state.next_id
                || !ids.insert(row.id)
                || !names.insert(row.name.to_lowercase())
            {
                return Err(invalid());
            }
            let name = row.name;
            let dest = task_path(&core.downloads, &name)
                .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some(name.as_str()))
                .ok_or_else(invalid)?;
            let url = safe_url(&row.url).ok_or_else(invalid)?;
            let mut item = Item::new(row.id, url, dest, row.category);
            item.direct = true;
            item.status = row.status.to_core();
            item.last_try = row.attempted.then(mdm_core::model::now_stamp);
            item.size = row.size;
            if row.held {
                stopped.insert(row.id);
            }
            items.push(item);
        }
        for q in &state.queues {
            let entry: HashSet<_> = q.iter().copied().collect();
            if entry.len() != q.len() || !entry.is_subset(&ids) {
                return Err(invalid());
            }
        }
        for item in &mut items {
            let (file, state) = match inspect(item) {
                Ok(pair) => pair,
                Err(_) => {
                    item.status = Status::Error;
                    item.error = Some("Resume files need review".to_owned());
                    continue;
                }
            };
            if item.status == Status::Complete {
                if let Some(file) = file {
                    item.size = Some(file.len());
                    item.downloaded = file.len();
                } else {
                    item.status = Status::Error;
                    item.error = Some("Finished destination is missing".to_owned());
                }
            } else if let Some(state) = state {
                item.size = Some(state.size);
                item.downloaded = state.downloaded();
                item.resumable = Some(true);
                item.status = Status::Stopped;
                item.last_try = Some(mdm_core::model::now_stamp());
            } else if file.is_some() {
                // Preserve a file when a crash occurred after its atomic rename but before the
                // manifest could acknowledge completion. Do not guess that it is complete.
                item.status = Status::Error;
                item.error = Some("Existing file needs review".to_owned());
            }
        }
        core.items = items;
        core.next_id = state.next_id;
        core.stopped_by_hand = stopped;
        for (q, members) in core.queues.iter_mut().zip(state.queues) {
            q.items = members;
            q.running = false;
        }
        Ok(())
    }

    pub fn save(&self, core: &Core) -> io::Result<()> {
        let path = self.data.join(FILE);
        if self.data.canonicalize()? != self.data {
            return Err(invalid());
        }
        regular_or_missing(&path)?;
        let state = State {
            version: VERSION,
            next_id: core.next_id,
            rows: core
                .items
                .iter()
                .map(|i| Row {
                    id: i.id,
                    url: i.url.to_string(),
                    name: i.file_name.clone(),
                    category: i.category.clone(),
                    status: SavedStatus::from_core(&i.status),
                    attempted: i.last_try.is_some(),
                    held: core.stopped_by_hand.contains(&i.id),
                    size: i.size,
                })
                .collect(),
            queues: core.queues.iter().map(|q| q.items.clone()).collect(),
        };
        let bytes = serde_json::to_vec(&state).map_err(io::Error::other)?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        mdm_ipc::private_write(&path, &bytes)
    }
}

pub(super) fn inspect(item: &Item) -> io::Result<(Option<fs::Metadata>, Option<ResumeState>)> {
    let file = regular_or_missing(&item.dest)?;
    let part = regular_or_missing(&part_path(&item.dest))?;
    let path = state_path(&item.dest);
    let state_file = regular_or_missing(&path)?;
    match (part, state_file) {
        (None, None) => Ok((file, None)),
        (Some(_part), Some(state_meta)) if file.is_none() && state_meta.len() <= LIMIT => {
            let saved = ResumeState::load(&path).map_err(|_| invalid())?;
            if saved.dest != item.dest
                || saved.url != item.url
                || safe_url(saved.final_url.as_str()).is_none()
            {
                return Err(invalid());
            }
            Ok((None, Some(saved)))
        }
        _ => Err(invalid()),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u32,
    next_id: u64,
    rows: Vec<Row>,
    queues: Vec<Vec<u64>>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    id: u64,
    url: String,
    name: String,
    category: Category,
    status: SavedStatus,
    attempted: bool,
    held: bool,
    size: Option<u64>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SavedStatus {
    Queued,
    Stopped,
    Complete,
    Error,
}
impl SavedStatus {
    fn from_core(status: &Status) -> Self {
        match status {
            Status::Queued => Self::Queued,
            Status::Downloading | Status::Stopped => Self::Stopped,
            Status::Complete => Self::Complete,
            Status::Error => Self::Error,
        }
    }
    fn to_core(&self) -> Status {
        match self {
            Self::Queued => Status::Queued,
            Self::Stopped => Status::Stopped,
            Self::Complete => Status::Complete,
            Self::Error => Status::Error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_lock_is_exclusive_and_reopening_preserves_own_store() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let profile = Profile::in_base(&base, "dev").unwrap();
        let path = profile.data.join(FILE);
        mdm_ipc::private_write(&path, b"Fucha data").unwrap();
        assert!(Profile::in_base(&base, "dev").is_err());
        drop(profile);
        let reopened = Profile::in_base(&base, "dev").unwrap();
        assert_eq!(fs::read(reopened.data.join(FILE)).unwrap(), b"Fucha data");
    }
    #[test]
    fn owned_transfer_settings_restart_separately_from_queue() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let profile = Profile::in_base(&base, "dev").unwrap();
        let queue = profile.data.join(FILE);
        mdm_ipc::private_write(&queue, b"preserve queue fixture").unwrap();
        assert_eq!(profile.load_transfers().unwrap(), Default::default());
        let limits = super::super::wire::TransferSettings {
            total_kib: Some(500),
            queue_parallel: 2,
            ..Default::default()
        };
        profile.save_transfers(&limits).unwrap();
        drop(profile);
        let reopened = Profile::in_base(&base, "dev").unwrap();
        assert_eq!(reopened.load_transfers().unwrap(), limits);
        assert_eq!(
            fs::read(reopened.data.join(FILE)).unwrap(),
            b"preserve queue fixture"
        );
    }
    #[test]
    fn saved_schema_cannot_accept_a_custom_destination_or_session_credentials() {
        let forged = br#"{"version":1,"next_id":1,"rows":[],"queues":[],"destination":"other"}"#;
        assert!(serde_json::from_slice::<State>(forged).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn refuse_link_even_if_its_target_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path().join("nonexistent"), &link).unwrap();
        assert!(regular_or_missing(&link).is_err());
    }
}
