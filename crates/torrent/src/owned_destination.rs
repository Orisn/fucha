//! Private output policies for the owned torrent session.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const OWNER: &str = ".fucha-torrent-owner-v1";

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn ordinary(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}
fn plain_file(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return false;
        }
    }
    meta.is_file() && ordinary(meta)
}
pub(crate) fn directory(path: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    if m.is_dir() && ordinary(&m) && path.canonicalize()? == path {
        Ok(())
    } else {
        Err(invalid())
    }
}
fn create(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let mut d = fs::DirBuilder::new();
    #[cfg(not(unix))]
    let d = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        d.mode(0o700);
    }
    d.create(path)
}
fn ensure_child(parent: &Path, leaf: &str) -> io::Result<PathBuf> {
    directory(parent)?;
    let path = parent.join(leaf);
    match create(&path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    directory(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(&path)?;
        if meta.mode() & 0o077 != 0 || meta.uid() != fs::metadata(parent)?.uid() {
            return Err(invalid());
        }
    }
    Ok(path)
}
fn info_hash(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn relative_file(root: &Path, leaf: &Path) -> io::Result<()> {
    let mut next = leaf.components().peekable();
    if next.peek().is_none() {
        return Err(invalid());
    }
    let mut current = root.to_owned();
    let mut existing = true;
    while let Some(part) = next.next() {
        let Component::Normal(c) = part else {
            return Err(invalid());
        };
        let name = c.to_str().ok_or_else(invalid)?;
        if name.eq_ignore_ascii_case(OWNER)
            || name.contains([':', '\\'])
            || name.ends_with(['.', ' '])
            || name.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        current.push(c);
        if !existing {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(m) if next.peek().is_some() => {
                if !m.is_dir() || !ordinary(&m) || current.canonicalize()? != current {
                    return Err(invalid());
                }
            }
            Ok(m) if plain_file(&m) => (),
            Ok(_) => return Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => existing = false,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// An explicitly new folder, or a resume of the matching already-owned hash.
/// Refuses existing unsealed folders even when they look empty.
pub(crate) fn owned_destination(
    root: &Path,
    hash: &str,
    members: &[PathBuf],
    resume: bool,
) -> io::Result<PathBuf> {
    if !info_hash(hash) || members.is_empty() || members.len() > 2048 {
        return Err(invalid());
    }
    let base = ensure_child(root, "torrents")?;
    let folder = base.join(hash);
    if !resume {
        // Validate before creating the output directory, then use an exclusive create.
        for file in members {
            relative_file(&folder, file)?;
        }
        create(&folder)?;
    }
    directory(&folder)?;
    for file in members {
        relative_file(&folder, file)?;
    }
    let seal = folder.join(OWNER);
    if resume {
        let m = fs::symlink_metadata(&seal)?;
        if !plain_file(&m) || m.len() != 40 {
            return Err(invalid());
        }
        let mut saved = [0u8; 40];
        File::open(&seal)?.read_exact(&mut saved)?;
        if saved.as_slice() != hash.as_bytes() {
            return Err(invalid());
        }
    } else {
        let mut mark = OpenOptions::new().write(true).create_new(true).open(seal)?;
        mark.write_all(hash.as_bytes())?;
        mark.sync_all()?;
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    const HASH: &str = "1234567890abcdef1234567890abcdef12345678";
    #[test]
    fn exclusive_create_and_exact_seal_on_resume() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let members = [PathBuf::from("track/video.mp4"), PathBuf::from("cover.jpg")];
        let dest = owned_destination(&root, HASH, &members, false).unwrap();
        fs::write(dest.join("cover.jpg"), "preserve").unwrap();
        assert!(owned_destination(&root, HASH, &members, false).is_err());
        assert_eq!(
            owned_destination(&root, HASH, &members, true).unwrap(),
            dest
        );
        assert_eq!(fs::read(dest.join("cover.jpg")).unwrap(), b"preserve");
        fs::write(dest.join(OWNER), "corrupt").unwrap();
        assert!(owned_destination(&root, HASH, &members, true).is_err());
    }
    #[test]
    fn rejects_unsealed_folder_and_external_or_reserved_members() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let parent = ensure_child(&root, "torrents").unwrap();
        create(&parent.join(HASH)).unwrap();
        assert!(owned_destination(&root, HASH, &[PathBuf::from("file")], true).is_err());
        for name in [
            "../other",
            "/other",
            "./file",
            ".FUCHA-TORRENT-OWNER-V1",
            "C:stream",
            "file.",
        ] {
            assert!(relative_file(&parent, Path::new(name)).is_err(), "{name}");
        }
    }
    #[cfg(unix)]
    #[test]
    fn denies_linked_existing_members_even_in_an_owned_folder() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let members = [PathBuf::from("nested/file")];
        let dest = owned_destination(&root, HASH, &members, false).unwrap();
        std::os::unix::fs::symlink(&root, dest.join("nested")).unwrap();
        assert!(owned_destination(&root, HASH, &members, true).is_err());
    }
}
