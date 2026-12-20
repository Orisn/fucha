//! Safe directory, file identity and ordinary-download filesystem operations.
use super::safe_url;
use mdm_engine::state::{ResumeState, state_path};
use mdm_platform::file::{
    DeleteFileError, FileIdentity as PlatformIdentity, VerifiedDelete, delete_verified_file,
    file_identity,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};
use url::Url;

const STATE_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileIdentity {
    pub len: u64,
    pub links: u32,
    pub volume: u64,
    pub index: u64,
}

impl From<PlatformIdentity> for FileIdentity {
    fn from(value: PlatformIdentity) -> Self {
        Self {
            len: value.len,
            links: value.links,
            volume: value.volume,
            index: value.index,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileError {
    DestinationUnavailable,
    UnsafePath,
    FileChanged,
    FileMissing,
    Unverified,
    NotComplete,
}

impl FileError {
    pub fn code(self) -> &'static str {
        match self {
            Self::DestinationUnavailable => "destination-unavailable",
            Self::UnsafePath => "unsafe-path",
            Self::FileChanged => "file-changed",
            Self::FileMissing => "file-missing",
            Self::Unverified => "file-unverified",
            Self::NotComplete => "download-not-complete",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LocationMode {
    Open,
    Reveal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ResolvedLocation {
    pub path: PathBuf,
    pub directory: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Sidecars {
    pub part: Option<FileIdentity>,
    pub state: Option<FileIdentity>,
    pub verified: bool,
}

pub(super) fn is_link(meta: &fs::Metadata) -> bool {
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
        Ok(meta) if meta.is_file() && !is_link(&meta) => match file_identity(file) {
            Ok(Some(id)) if id.links == 1 && id.len == meta.len() => Ok(Some(meta)),
            Ok(Some(_)) | Ok(None) => Err(io::ErrorKind::PermissionDenied.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        },
        Ok(_) => Err(io::ErrorKind::PermissionDenied.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn valid_shape(path: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path
            .to_string_lossy()
            .chars()
            .any(|c| c.is_control() || c == '\0')
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    for part in path.components() {
        if matches!(part, Component::CurDir | Component::ParentDir) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    Ok(())
}

/// Parse a directory saved by this runtime. It must already be lexical, absolute and non-root.
pub(super) fn saved_dir(raw: &str) -> io::Result<PathBuf> {
    if raw.is_empty() || raw.len() > 32_767 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path = PathBuf::from(raw);
    valid_shape(&path)?;
    Ok(path)
}

pub(super) fn overlaps_private(path: &Path, data: &Path) -> bool {
    path_key(path) == path_key(data) || path.starts_with(data) || data.starts_with(path)
}

/// Canonicalize a user-selected directory, rejecting links/reparse points in the path, roots and
/// overlap with Fucha's own private data directory.
pub(super) fn canonical_user_dir(raw: &str, data: &Path) -> io::Result<PathBuf> {
    if raw.is_empty() || raw.len() > 32_767 || raw.chars().any(|c| c.is_control() || c == '\0') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let input = PathBuf::from(raw.trim());
    valid_shape(&input)?;
    let before = fs::symlink_metadata(&input)?;
    if !before.is_dir() || is_link(&before) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let canonical = input.canonicalize()?;
    valid_shape(&canonical)?;
    let meta = fs::symlink_metadata(&canonical)?;
    if !meta.is_dir() || is_link(&meta) || canonical.canonicalize()? != canonical {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // Any symlink or junction in an ancestor changes the canonical spelling. Rejecting that
    // mismatch refuses redirected paths instead of silently accepting a different location.
    if path_key(&input) != path_key(&canonical) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if overlaps_private(&canonical, data) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(canonical)
}

/// Recheck a stored canonical directory immediately before any filesystem operation.
pub(super) fn live_dir(stored: &Path) -> io::Result<PathBuf> {
    valid_shape(stored)?;
    let meta = fs::symlink_metadata(stored)?;
    if !meta.is_dir() || is_link(&meta) || stored.canonicalize()? != stored {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(stored.to_path_buf())
}

pub(super) fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(rest) = text.strip_prefix("\\\\?\\UNC\\") {
            return format!("\\\\{rest}");
        }
        if let Some(rest) = text.strip_prefix("\\\\?\\") {
            return rest.to_owned();
        }
    }
    text.into_owned()
}

pub(super) fn path_key(path: &Path) -> String {
    let text = display_path(path);
    #[cfg(windows)]
    {
        let normalized = text.replace('/', "\\");
        let trimmed = normalized.trim_end_matches('\\');
        (if trimmed.is_empty() {
            normalized.as_str()
        } else {
            trimmed
        })
        .to_lowercase()
    }
    #[cfg(not(windows))]
    {
        let trimmed = text.trim_end_matches('/');
        if trimmed.is_empty() {
            text
        } else {
            trimmed.to_owned()
        }
    }
}

/// Turn a user-provided name into exactly one safe file component inside `dir`.
pub(super) fn task_path(dir: &Path, raw: &str) -> Option<PathBuf> {
    if raw.is_empty()
        || raw.len() > 180
        || raw == "."
        || raw == ".."
        || raw.contains(['/', '\\'])
        || raw.chars().any(|c| c.is_control() || c == '\0')
    {
        return None;
    }
    let name = mdm_engine::naming::sanitize(raw);
    let key = name.to_ascii_lowercase();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\'])
        || [".mdm.part", ".mdm.json", ".idmnext.part", ".idmnext.json"]
            .iter()
            .any(|suffix| key.ends_with(suffix))
    {
        return None;
    }
    let mut components = Path::new(&name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(part)), None) if part == name.as_str() => Some(dir.join(name)),
        _ => None,
    }
}

pub(super) fn current_identity(path: &Path) -> io::Result<Option<FileIdentity>> {
    if regular_or_missing(path)?.is_none() {
        return Ok(None);
    }
    let id = file_identity(path)?.ok_or(io::ErrorKind::NotFound)?;
    if id.links != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(Some(id.into()))
}

fn preflight_file(path: &Path) -> Result<Option<(fs::Metadata, FileIdentity)>, FileError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !is_link(&meta) => match file_identity(path) {
            Ok(Some(id)) if id.links == 1 => {
                if id.len != meta.len() {
                    return Err(FileError::FileChanged);
                }
                Ok(Some((meta, id.into())))
            }
            Ok(Some(_)) => Err(FileError::UnsafePath),
            Ok(None) => Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(FileError::UnsafePath),
        },
        Ok(_) => Err(FileError::UnsafePath),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(FileError::UnsafePath),
    }
}

fn remove_verified(path: &Path, want: &FileIdentity) -> Result<(), FileError> {
    let expected = PlatformIdentity {
        len: want.len,
        links: want.links,
        volume: want.volume,
        index: want.index,
    };
    match delete_verified_file(path, &expected) {
        Ok(VerifiedDelete::Deleted | VerifiedDelete::Missing) => Ok(()),
        Err(DeleteFileError::Changed) => Err(FileError::FileChanged),
        Err(DeleteFileError::Unsafe) => Err(FileError::UnsafePath),
        Err(DeleteFileError::Io(e)) if e.kind() == io::ErrorKind::PermissionDenied => {
            Err(FileError::UnsafePath)
        }
        Err(DeleteFileError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(DeleteFileError::Io(_)) => Err(FileError::FileChanged),
    }
}

pub(super) fn validate_task_destination(
    dest: &Path,
    file_name: &str,
) -> Result<PathBuf, FileError> {
    let dir = dest.parent().ok_or(FileError::UnsafePath)?;
    match live_dir(dir) {
        Ok(dir) => {
            let expected = task_path(&dir, file_name).ok_or(FileError::UnsafePath)?;
            (expected == dest)
                .then_some(dir)
                .ok_or(FileError::UnsafePath)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(FileError::DestinationUnavailable),
        Err(_) => Err(FileError::UnsafePath),
    }
}

/// Load a resume state only when it is a bounded direct file that names this exact task and URL.
fn read_owned_state(state_path: &Path, dest: &Path, url: &Url) -> Option<(ResumeState, u64)> {
    let (_, before) = preflight_file(state_path).ok()??;
    let file = fs::File::open(state_path).ok()?;
    let mut bytes = Vec::new();
    file.take(STATE_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > STATE_LIMIT {
        return None;
    }
    let (_, after) = preflight_file(state_path).ok()??;
    if before != after {
        return None;
    }
    let saved: ResumeState = serde_json::from_slice(&bytes).ok()?;
    if saved.version != 1
        || saved.dest != dest
        || saved.url != *url
        || safe_url(saved.final_url.as_str()).is_none()
    {
        return None;
    }
    let downloaded = downloaded_bytes(&saved)?;
    Some((saved, downloaded))
}

pub(super) fn downloaded_bytes(saved: &ResumeState) -> Option<u64> {
    let mut downloaded = 0_u64;
    for segment in &saved.segments {
        if segment.start > segment.cursor
            || segment.cursor > segment.end
            || segment.end > saved.size
        {
            return None;
        }
        downloaded = downloaded.checked_add(segment.cursor - segment.start)?;
    }
    Some(downloaded)
}

/// Check that each existing sidecar is provably owned by this exact task. A queued task that was
/// never attempted owns no sidecars, and a part without a matching state is not proof either.
pub(super) fn inspect_sidecars(
    dest: &Path,
    file_name: &str,
    url: &Url,
    attempted: bool,
) -> Result<Sidecars, FileError> {
    let dir = validate_task_destination(dest, file_name)?;
    let part = mdm_engine::naming::part_path(dest);
    let state_path = state_path(dest);
    if part.parent() != Some(dir.as_path()) || state_path.parent() != Some(dir.as_path()) {
        return Err(FileError::UnsafePath);
    }
    let part_file = preflight_file(&part)?;
    let state_file = preflight_file(&state_path)?;
    let part_id = part_file.as_ref().map(|(_, id)| id.clone());
    let state_id = state_file.as_ref().map(|(_, id)| id.clone());
    if part_file.is_none() && state_file.is_none() {
        return Ok(Sidecars {
            part: None,
            state: None,
            verified: true,
        });
    }
    if !attempted {
        return Ok(Sidecars {
            part: part_id,
            state: state_id,
            verified: false,
        });
    }
    let Some((saved, downloaded)) = read_owned_state(&state_path, dest, url) else {
        return Ok(Sidecars {
            part: part_id,
            state: state_id,
            verified: false,
        });
    };
    let part_ok = match &part_file {
        None => true,
        Some((meta, _)) => {
            meta.len() >= downloaded && (saved.size == 0 || meta.len() == saved.size)
        }
    };
    Ok(Sidecars {
        part: part_id,
        state: state_id,
        verified: part_ok,
    })
}

/// Safely delete the final file (for completed tasks) and only sidecars whose ownership can be
/// proven. Links, directories, hard links, replaced files and unverified sidecars are refused.
pub(super) fn delete_files(
    dest: &Path,
    file_name: &str,
    url: &Url,
    complete: bool,
    attempted: bool,
    identity: Option<&FileIdentity>,
) -> Result<(), FileError> {
    let dir = validate_task_destination(dest, file_name)?;
    let part = mdm_engine::naming::part_path(dest);
    let state = state_path(dest);
    if part.parent() != Some(dir.as_path()) || state.parent() != Some(dir.as_path()) {
        return Err(FileError::UnsafePath);
    }
    let final_file = preflight_file(dest)?;
    let sidecars = inspect_sidecars(dest, file_name, url, attempted)?;
    if complete {
        let Some((meta, current)) = &final_file else {
            return Err(FileError::FileMissing);
        };
        let want = identity.ok_or(FileError::Unverified)?;
        if meta.len() != want.len || current != want {
            return Err(FileError::FileChanged);
        }
    } else if final_file.is_some() {
        // An incomplete task does not own an existing final file; never guess.
        return Err(FileError::UnsafePath);
    }
    if !sidecars.verified {
        return Err(FileError::Unverified);
    }
    // Remove sidecars first so a late final-file refusal leaves the durable record and its file.
    if let Some(id) = &sidecars.part {
        remove_verified(&part, id)?;
    }
    if let Some(id) = &sidecars.state {
        remove_verified(&state, id)?;
    }
    if let Some((_, current)) = &final_file {
        remove_verified(dest, current)?;
    }
    Ok(())
}

/// Remove a record without deleting its completed file. Only sidecars that are proven to belong
/// to this attempted task are cleaned; anything uncertain is preserved.
pub(super) fn cleanup_sidecars(dest: &Path, file_name: &str, url: &Url, attempted: bool) {
    let Ok(sidecars) = inspect_sidecars(dest, file_name, url, attempted) else {
        return;
    };
    if !sidecars.verified {
        return;
    }
    let part = mdm_engine::naming::part_path(dest);
    let state = state_path(dest);
    if let Some(id) = &sidecars.part
        && remove_verified(&part, id).is_err()
    {
        return;
    }
    if let Some(id) = &sidecars.state {
        let _ = remove_verified(&state, id);
    }
}

pub(super) fn resolve_location(
    dest: &Path,
    file_name: &str,
    complete: bool,
    identity: Option<&FileIdentity>,
    mode: LocationMode,
) -> Result<ResolvedLocation, FileError> {
    let dir = validate_task_destination(dest, file_name)?;
    let final_file = preflight_file(dest)?;
    match mode {
        LocationMode::Open => {
            if !complete {
                return Err(FileError::NotComplete);
            }
            let Some((meta, current)) = final_file else {
                return Err(FileError::FileMissing);
            };
            let want = identity.ok_or(FileError::Unverified)?;
            if meta.len() != want.len || &current != want {
                return Err(FileError::FileChanged);
            }
            Ok(ResolvedLocation {
                path: dest.to_path_buf(),
                directory: false,
            })
        }
        LocationMode::Reveal => match final_file {
            None => Ok(ResolvedLocation {
                path: dir,
                directory: true,
            }),
            Some(_) if !complete => Err(FileError::UnsafePath),
            Some((meta, current)) => {
                let want = identity.ok_or(FileError::Unverified)?;
                if meta.len() != want.len || &current != want {
                    return Err(FileError::FileChanged);
                }
                Ok(ResolvedLocation {
                    path: dest.to_path_buf(),
                    directory: false,
                })
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdm_engine::{planner::SavedSegment, state::Validators};
    use std::fs;

    fn url() -> Url {
        Url::parse("https://example.test/download.bin").unwrap()
    }

    fn identity(path: &Path) -> FileIdentity {
        current_identity(path).unwrap().unwrap()
    }

    fn owned_sidecars(dest: &Path, the_url: &Url, size: u64, downloaded: u64) {
        let part = mdm_engine::naming::part_path(dest);
        fs::write(&part, vec![b'p'; usize::try_from(size).unwrap()]).unwrap();
        let mut state = ResumeState::new(
            the_url.clone(),
            the_url.clone(),
            dest.to_path_buf(),
            size,
            Validators::default(),
        );
        state.segments = vec![SavedSegment {
            start: 0,
            cursor: downloaded,
            end: size,
        }];
        state.write(&state_path(dest)).unwrap();
    }

    #[test]
    fn task_paths_are_strict_single_components_without_sidecar_suffixes() {
        let dir = Path::new("F:/somewhere/downloads");
        assert_eq!(task_path(dir, "report.pdf"), Some(dir.join("report.pdf")));
        for raw in [
            "",
            ".",
            "..",
            "../escape.bin",
            "folder/escape.bin",
            r"folder\escape.bin",
            "bad\nname",
            "task.mdm.part",
            "task.MDM.JSON",
            "task.idmnext.part",
            "task.idmnext.json",
        ] {
            assert!(task_path(dir, raw).is_none(), "accepted {raw:?}");
        }
        let long = "x".repeat(181);
        assert!(task_path(dir, &long).is_none());
        let sanitized = task_path(dir, "a:b?c").unwrap();
        assert_eq!(sanitized.parent(), Some(dir));
        assert_ne!(sanitized.file_name().unwrap(), "a:b?c");
    }

    #[test]
    fn user_directory_rejects_roots_relative_traversal_and_private_overlap() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let data = base.join("private/data");
        let downloads = base.join("private/downloads");
        let custom = base.join("custom");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&downloads).unwrap();
        fs::create_dir_all(&custom).unwrap();

        let accepted = canonical_user_dir(&custom.to_string_lossy(), &data).unwrap();
        assert_eq!(accepted, custom);
        assert!(canonical_user_dir("relative/dir", &data).is_err());
        assert!(canonical_user_dir(&base.to_string_lossy(), &base).is_err());
        assert!(canonical_user_dir(&data.to_string_lossy(), &data).is_err());
        assert!(canonical_user_dir(&base.join("private").to_string_lossy(), &data).is_err());
        assert!(
            canonical_user_dir(&base.join("private/data/child").to_string_lossy(), &data).is_err()
        );
        assert!(canonical_user_dir(&format!("{}\\..\\escape", custom.display()), &data).is_err());
        assert!(canonical_user_dir("bad\npath", &data).is_err());
        assert!(saved_dir("relative/path").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn linked_directory_is_rejected_even_when_target_exists() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let data = base.join("private/data");
        let target = base.join("target");
        let link = base.join("link");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(canonical_user_dir(&link.to_string_lossy(), &data).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn linked_directory_is_rejected_when_windows_allows_symlink_creation() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let data = base.join("private/data");
        let target = base.join("target");
        let link = base.join("link");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&target).unwrap();
        if std::os::windows::fs::symlink_dir(&target, &link).is_err() {
            return;
        }
        assert!(canonical_user_dir(&link.to_string_lossy(), &data).is_err());
    }

    #[test]
    fn validate_destination_requires_exact_direct_child() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("downloads");
        fs::create_dir(&dir).unwrap();
        let good = dir.join("file.bin");
        assert_eq!(validate_task_destination(&good, "file.bin").unwrap(), dir);
        assert_eq!(
            validate_task_destination(&dir.join("other.bin"), "file.bin"),
            Err(FileError::UnsafePath)
        );
        let nested = dir.join("nested");
        fs::create_dir(&nested).unwrap();
        assert_eq!(
            validate_task_destination(&nested.join("file.bin"), "file.bin"),
            Ok(nested.clone())
        );
        assert_eq!(
            validate_task_destination(&nested.join("other.bin"), "file.bin"),
            Err(FileError::UnsafePath)
        );
        assert_eq!(
            validate_task_destination(&dir.join("missing/file.bin"), "file.bin"),
            Err(FileError::DestinationUnavailable)
        );
        assert_eq!(
            validate_task_destination(&dir.join("file.bin"), "../file.bin"),
            Err(FileError::UnsafePath)
        );
    }

    #[test]
    fn queued_unattempted_task_never_deletes_same_named_ordinary_sidecars() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("downloads");
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("movie.bin");
        let the_url = url();
        owned_sidecars(&dest, &the_url, 8, 4);

        let checked = inspect_sidecars(&dest, "movie.bin", &the_url, false).unwrap();
        assert!(!checked.verified);
        cleanup_sidecars(&dest, "movie.bin", &the_url, false);
        assert!(mdm_engine::naming::part_path(&dest).exists());
        assert!(state_path(&dest).exists());

        // Even a structurally exact resume state is not proof for a task that never started.
        owned_sidecars(&dest, &the_url, 8, 4);
        cleanup_sidecars(&dest, "movie.bin", &the_url, false);
        assert!(mdm_engine::naming::part_path(&dest).exists());
        assert!(state_path(&dest).exists());
    }

    #[test]
    fn cleanup_requires_proven_matching_resume_state_even_after_attempt() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("custom");
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("archive.bin");
        let the_url = url();

        // An ordinary part file alone is never proof of ownership.
        fs::write(mdm_engine::naming::part_path(&dest), b"ordinary").unwrap();
        cleanup_sidecars(&dest, "archive.bin", &the_url, true);
        assert!(mdm_engine::naming::part_path(&dest).exists());
        let _ = fs::remove_file(mdm_engine::naming::part_path(&dest));

        // A state file naming another URL or destination is not ours either.
        owned_sidecars(&dest, &the_url, 8, 4);
        let other = Url::parse("https://example.test/other.bin").unwrap();
        cleanup_sidecars(&dest, "archive.bin", &other, true);
        assert!(mdm_engine::naming::part_path(&dest).exists());
        assert!(state_path(&dest).exists());

        // A structurally valid, exact state is the only proof sufficient for cleanup.
        cleanup_sidecars(&dest, "archive.bin", &the_url, true);
        assert!(!mdm_engine::naming::part_path(&dest).exists());
        assert!(!state_path(&dest).exists());
    }

    #[test]
    fn malformed_or_size_mismatched_state_is_preserved() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("custom");
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("archive.bin");
        let the_url = url();
        let part = mdm_engine::naming::part_path(&dest);
        let state = state_path(&dest);

        owned_sidecars(&dest, &the_url, 8, 4);
        fs::write(&part, b"short").unwrap();
        assert!(
            !inspect_sidecars(&dest, "archive.bin", &the_url, true)
                .unwrap()
                .verified
        );
        cleanup_sidecars(&dest, "archive.bin", &the_url, true);
        assert!(part.exists());
        assert!(state.exists());

        fs::write(&state, b"not json").unwrap();
        cleanup_sidecars(&dest, "archive.bin", &the_url, true);
        assert!(part.exists());
        assert!(state.exists());
    }

    #[test]
    fn hard_linked_state_or_part_is_never_removed() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("custom");
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("archive.bin");
        owned_sidecars(&dest, &url(), 8, 4);
        let part = mdm_engine::naming::part_path(&dest);
        let alias = dir.join("ordinary-alias.bin");
        fs::hard_link(&part, &alias).unwrap();
        cleanup_sidecars(&dest, "archive.bin", &url(), true);
        assert!(part.exists());
        assert!(alias.exists());
        assert!(state_path(&dest).exists());
    }

    #[test]
    fn complete_delete_requires_exact_identity_and_preserves_replacements() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("downloads");
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("finished.bin");
        let the_url = url();
        fs::write(&dest, b"original").unwrap();
        let original = identity(&dest);

        // A same-length replacement with a different file identity must survive.
        let kept = dir.join("original-kept.bin");
        fs::rename(&dest, &kept).unwrap();
        fs::write(&dest, b"replaced").unwrap();
        assert_eq!(
            delete_files(&dest, "finished.bin", &the_url, true, true, Some(&original)),
            Err(FileError::FileChanged)
        );
        assert_eq!(fs::read(&dest).unwrap(), b"replaced");
        assert_eq!(fs::read(&kept).unwrap(), b"original");

        // Even if the replacement is later made exactly equal in length, it is still refused.
        fs::write(&dest, b"original").unwrap();
        assert_eq!(
            delete_files(&dest, "finished.bin", &the_url, true, true, Some(&original)),
            Err(FileError::FileChanged)
        );
        assert!(dest.exists());

        let current = identity(&dest);
        assert_eq!(
            delete_files(&dest, "finished.bin", &the_url, true, true, Some(&current)),
            Ok(())
        );
        assert!(!dest.exists());
        assert!(kept.exists());
    }

    #[test]
    fn complete_delete_refuses_missing_hardlinked_truncated_and_unverified_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("downloads");
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("finished.bin");
        let the_url = url();
        let id = {
            fs::write(&dest, b"12345678").unwrap();
            identity(&dest)
        };

        // Missing final file: report it and leave the record/sidecars intact.
        owned_sidecars(&dest, &the_url, 8, 4);
        fs::remove_file(&dest).unwrap();
        assert_eq!(
            delete_files(&dest, "finished.bin", &the_url, true, true, Some(&id)),
            Err(FileError::FileMissing)
        );
        assert!(mdm_engine::naming::part_path(&dest).exists());
        assert!(state_path(&dest).exists());

        // Truncation changes identity and leaves all files in place.
        fs::write(&dest, b"1234").unwrap();
        assert_eq!(
            delete_files(&dest, "finished.bin", &the_url, true, true, Some(&id)),
            Err(FileError::FileChanged)
        );
        assert!(dest.exists());

        // Adding a hard link changes link count and blocks deletion.
        fs::write(&dest, b"12345678").unwrap();
        let current = identity(&dest);
        let alias = dir.join("alias.bin");
        fs::hard_link(&dest, &alias).unwrap();
        assert!(matches!(
            delete_files(&dest, "finished.bin", &the_url, true, true, Some(&current)),
            Err(FileError::FileChanged) | Err(FileError::UnsafePath)
        ));
        assert!(dest.exists());
        assert!(alias.exists());

        // Unproven sidecars block deleting an otherwise verified final file.
        fs::remove_file(&alias).unwrap();
        let current = identity(&dest);
        fs::remove_file(&state_path(&dest)).unwrap();
        assert_eq!(
            delete_files(&dest, "finished.bin", &the_url, true, true, Some(&current)),
            Err(FileError::Unverified)
        );
        assert!(dest.exists());
        assert!(mdm_engine::naming::part_path(&dest).exists());
    }

    #[test]
    fn incomplete_delete_never_removes_a_preexisting_final_and_cleans_only_owned_sidecars() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("downloads");
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("pending.bin");
        let the_url = url();
        fs::write(&dest, b"unrelated final").unwrap();
        assert_eq!(
            delete_files(&dest, "pending.bin", &the_url, false, false, None),
            Err(FileError::UnsafePath)
        );
        assert_eq!(fs::read(&dest).unwrap(), b"unrelated final");
        fs::remove_file(&dest).unwrap();

        owned_sidecars(&dest, &the_url, 8, 4);
        assert_eq!(
            delete_files(&dest, "pending.bin", &the_url, false, true, None),
            Ok(())
        );
        assert!(!mdm_engine::naming::part_path(&dest).exists());
        assert!(!state_path(&dest).exists());
    }

    #[test]
    fn locate_operations_only_return_verified_paths() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("downloads");
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("finished.bin");

        let reveal_missing =
            resolve_location(&dest, "finished.bin", false, None, LocationMode::Reveal).unwrap();
        assert!(reveal_missing.directory);
        assert_eq!(reveal_missing.path, dir);

        fs::write(&dest, b"bytes").unwrap();
        let id = identity(&dest);
        assert_eq!(
            resolve_location(&dest, "finished.bin", false, None, LocationMode::Open),
            Err(FileError::NotComplete)
        );
        assert_eq!(
            resolve_location(&dest, "finished.bin", false, None, LocationMode::Reveal),
            Err(FileError::UnsafePath)
        );

        let open =
            resolve_location(&dest, "finished.bin", true, Some(&id), LocationMode::Open).unwrap();
        assert!(!open.directory);
        assert_eq!(open.path, dest);
        let reveal =
            resolve_location(&dest, "finished.bin", true, Some(&id), LocationMode::Reveal).unwrap();
        assert!(!reveal.directory);
        assert_eq!(reveal.path, dest);

        fs::remove_file(&dest).unwrap();
        assert_eq!(
            resolve_location(&dest, "finished.bin", true, Some(&id), LocationMode::Open),
            Err(FileError::FileMissing)
        );
        let missing_reveal =
            resolve_location(&dest, "finished.bin", true, Some(&id), LocationMode::Reveal).unwrap();
        assert!(missing_reveal.directory);
        assert_eq!(missing_reveal.path, dir);
    }
}
