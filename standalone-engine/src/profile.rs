use crate::Fault;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct Profile;

impl Profile {
    /// The parent prepares this directory. The child never creates it or writes into it.
    pub fn validate(base: &Path, requested: &Path) -> Result<Self, Fault> {
        if !base.is_absolute() || !requested.is_absolute() {
            return Err(Fault::Profile);
        }
        let canonical_base = base.canonicalize().map_err(|_| Fault::Profile)?;
        #[cfg(unix)]
        let policy = {
            use std::os::unix::fs::MetadataExt;
            let base_meta = fs::metadata(&canonical_base).map_err(|_| Fault::Profile)?;
            if !base_meta.is_dir() || base_meta.mode() & 0o022 != 0 {
                return Err(Fault::Profile);
            }
            OwnerPolicy(base_meta.uid())
        };
        #[cfg(not(unix))]
        let policy = OwnerPolicy;
        let fucha = child_dir(&canonical_base, "Fucha", &policy)?;
        let lab = child_dir(&fucha, "managed-smoke", &policy)?;
        let run_id = requested
            .file_name()
            .and_then(|p| p.to_str())
            .ok_or(Fault::Profile)?;
        let nonce = run_id.strip_prefix("session-").ok_or(Fault::Profile)?;
        if nonce.len() != 32
            || !nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Fault::Profile);
        }
        let session = child_dir(&lab, run_id, &policy)?;
        // Also require the exact hierarchy before canonicalization; no aliases or redirects.
        let requested_parent = requested.parent().ok_or(Fault::Profile)?;
        if requested_parent != base.join("Fucha").join("managed-smoke") && requested_parent != lab {
            return Err(Fault::Profile);
        }
        if requested.canonicalize().map_err(|_| Fault::Profile)? != session {
            return Err(Fault::Profile);
        }
        let data = child_dir(&session, "data", &policy)?;
        let downloads = child_dir(&session, "downloads", &policy)?;
        if !empty(&data)? || !empty(&downloads)? {
            return Err(Fault::Profile);
        }
        // Fail closed if unexpected paths appeared beside the two empty children.
        let mut expected = [false, false];
        for entry in fs::read_dir(&session).map_err(|_| Fault::Profile)? {
            let entry = entry.map_err(|_| Fault::Profile)?;
            let index = match entry.file_name().to_str() {
                Some("data") => 0,
                Some("downloads") => 1,
                _ => return Err(Fault::Profile),
            };
            expected[index] = true;
        }
        if expected != [true, true] {
            return Err(Fault::Profile);
        }
        Ok(Self)
    }
}

#[cfg(unix)]
struct OwnerPolicy(u32);
#[cfg(not(unix))]
struct OwnerPolicy;

fn child_dir(parent: &Path, name: &str, policy: &OwnerPolicy) -> Result<PathBuf, Fault> {
    let path = parent.join(name);
    let meta = fs::symlink_metadata(&path).map_err(|_| Fault::Profile)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(Fault::Profile);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != policy.0 || meta.mode() & 0o077 != 0 {
            return Err(Fault::Profile);
        }
    }
    #[cfg(not(unix))]
    let _ = policy;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT: junctions and other reparse points are not all symlinks.
        if meta.file_attributes() & 0x400 != 0 {
            return Err(Fault::Profile);
        }
    }
    if path.canonicalize().map_err(|_| Fault::Profile)? != path {
        return Err(Fault::Profile);
    }
    Ok(path)
}

fn empty(path: &Path) -> Result<bool, Fault> {
    Ok(fs::read_dir(path)
        .map_err(|_| Fault::Profile)?
        .next()
        .is_none())
}
