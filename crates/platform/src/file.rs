//! Stable file identity and verified deletion helpers.
//!
//! Windows exposes hard-link counts and file IDs through `GetFileInformationByHandle`; the
//! corresponding `std::os::windows::fs::MetadataExt` methods are still unstable. Opening with
//! `FILE_FLAG_OPEN_REPARSE_POINT` also keeps verification from following a replaced symlink.

use std::{io, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub len: u64,
    pub links: u32,
    pub volume: u64,
    pub index: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifiedDelete {
    Deleted,
    Missing,
}

#[derive(Debug)]
pub enum DeleteFileError {
    Unsafe,
    Changed,
    Io(io::Error),
}

/// Identify a direct regular file without following a symlink or reparse point.
pub fn file_identity(path: &Path) -> io::Result<Option<FileIdentity>> {
    imp::file_identity(path)
}

/// Delete exactly the file whose identity matches `expected`.
pub fn delete_verified_file(
    path: &Path,
    expected: &FileIdentity,
) -> Result<VerifiedDelete, DeleteFileError> {
    imp::delete_verified_file(path, expected)
}

#[cfg(windows)]
mod imp {
    use super::{DeleteFileError, FileIdentity, VerifiedDelete};
    use std::{
        fs::OpenOptions, io, os::windows::fs::OpenOptionsExt, os::windows::io::AsRawHandle,
        path::Path,
    };
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo,
        GetFileInformationByHandle, SetFileInformationByHandle,
    };

    fn open_no_follow(path: &Path, access: u32) -> io::Result<std::fs::File> {
        OpenOptions::new()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    fn handle_identity(file: &std::fs::File) -> io::Result<FileIdentity> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `file` owns a valid handle for this call and `info` is a valid out pointer.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not a direct regular file",
            ));
        }
        Ok(FileIdentity {
            len: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
            links: info.nNumberOfLinks,
            volume: u64::from(info.dwVolumeSerialNumber),
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        })
    }

    pub(super) fn file_identity(path: &Path) -> io::Result<Option<FileIdentity>> {
        match open_no_follow(path, FILE_READ_ATTRIBUTES) {
            Ok(file) => handle_identity(&file).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn delete_verified_file(
        path: &Path,
        expected: &FileIdentity,
    ) -> Result<VerifiedDelete, DeleteFileError> {
        if expected.links != 1 {
            return Err(DeleteFileError::Unsafe);
        }
        let file = match open_no_follow(path, DELETE | FILE_READ_ATTRIBUTES) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(VerifiedDelete::Missing);
            }
            Err(e) => return Err(DeleteFileError::Io(e)),
        };
        let actual = match handle_identity(&file) {
            Ok(actual) => actual,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Err(DeleteFileError::Unsafe);
            }
            Err(e) => return Err(DeleteFileError::Io(e)),
        };
        if actual.links != 1 {
            return Err(DeleteFileError::Unsafe);
        }
        if actual.links != 1 {
            return Err(DeleteFileError::Unsafe);
        }
        if &actual != expected {
            return Err(DeleteFileError::Changed);
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the handle was opened with DELETE access and `disposition` is valid for the call.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle() as HANDLE,
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(DeleteFileError::Io(io::Error::last_os_error()));
        }
        drop(file);
        Ok(VerifiedDelete::Deleted)
    }
}

#[cfg(unix)]
mod imp {
    use super::{DeleteFileError, FileIdentity, VerifiedDelete};
    use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

    fn metadata_identity(meta: &fs::Metadata) -> io::Result<FileIdentity> {
        if !meta.file_type().is_file() || meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not a direct regular file",
            ));
        }
        Ok(FileIdentity {
            len: meta.len(),
            links: u32::try_from(meta.nlink()).unwrap_or(u32::MAX),
            volume: meta.dev(),
            index: meta.ino(),
        })
    }

    pub(super) fn file_identity(path: &Path) -> io::Result<Option<FileIdentity>> {
        match fs::symlink_metadata(path) {
            Ok(meta) => metadata_identity(&meta).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn delete_verified_file(
        path: &Path,
        expected: &FileIdentity,
    ) -> Result<VerifiedDelete, DeleteFileError> {
        if expected.links != 1 {
            return Err(DeleteFileError::Unsafe);
        }
        let actual = match file_identity(path) {
            Ok(Some(actual)) => actual,
            Ok(None) => return Ok(VerifiedDelete::Missing),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Err(DeleteFileError::Unsafe);
            }
            Err(e) => return Err(DeleteFileError::Io(e)),
        };
        if &actual != expected {
            return Err(DeleteFileError::Changed);
        }
        match fs::remove_file(path) {
            Ok(()) => Ok(VerifiedDelete::Deleted),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(VerifiedDelete::Missing),
            Err(e) => Err(DeleteFileError::Io(e)),
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    use super::{DeleteFileError, FileIdentity, VerifiedDelete};
    use std::{io, path::Path};

    pub(super) fn file_identity(_path: &Path) -> io::Result<Option<FileIdentity>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file identity is unavailable",
        ))
    }

    pub(super) fn delete_verified_file(
        _path: &Path,
        _expected: &FileIdentity,
    ) -> Result<VerifiedDelete, DeleteFileError> {
        Err(DeleteFileError::Io(io::Error::new(
            io::ErrorKind::Unsupported,
            "verified deletion is unavailable",
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "mdm-platform-file-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_file(contents: &[u8]) -> (TempDir, PathBuf) {
        let dir = TempDir::new();
        let path = dir.path().join("download.bin");
        fs::write(&path, contents).unwrap();
        (dir, path)
    }

    #[test]
    fn verified_delete_requires_the_exact_regular_file() {
        let (_dir, path) = temp_file(b"verified bytes");
        let id = file_identity(&path).unwrap().unwrap();
        assert_eq!(id.len, 14);
        assert_eq!(id.links, 1);

        let mut wrong = id;
        wrong.index ^= 1;
        assert!(matches!(
            delete_verified_file(&path, &wrong),
            Err(DeleteFileError::Changed)
        ));
        assert_eq!(fs::read(&path).unwrap(), b"verified bytes");

        let mut changed_len = id;
        changed_len.len += 1;
        assert!(matches!(
            delete_verified_file(&path, &changed_len),
            Err(DeleteFileError::Changed)
        ));
        assert!(path.exists());

        assert_eq!(
            delete_verified_file(&path, &id).unwrap(),
            VerifiedDelete::Deleted
        );
        assert!(!path.exists());
        assert_eq!(
            delete_verified_file(&path, &id).unwrap(),
            VerifiedDelete::Missing
        );
    }

    #[test]
    fn same_length_replacement_is_not_deleted() {
        let (_dir, path) = temp_file(b"original");
        let original = file_identity(&path).unwrap().unwrap();
        let moved = path.with_file_name("original-kept.bin");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"replaced").unwrap();
        let replacement = file_identity(&path).unwrap().unwrap();
        assert_ne!(original, replacement);

        assert!(matches!(
            delete_verified_file(&path, &original),
            Err(DeleteFileError::Changed)
        ));
        assert_eq!(fs::read(&path).unwrap(), b"replaced");
        assert_eq!(fs::read(&moved).unwrap(), b"original");

        assert_eq!(
            delete_verified_file(&path, &replacement).unwrap(),
            VerifiedDelete::Deleted
        );
    }

    #[test]
    fn hard_link_changes_identity_and_blocks_delete() {
        let (_dir, path) = temp_file(b"shared");
        let before = file_identity(&path).unwrap().unwrap();
        let alias = path.with_file_name("alias.bin");
        fs::hard_link(&path, &alias).unwrap();
        let linked = file_identity(&path).unwrap().unwrap();
        assert_eq!(linked.links, 2);
        assert_ne!(before, linked);

        assert!(matches!(
            delete_verified_file(&path, &before),
            Err(DeleteFileError::Unsafe) | Err(DeleteFileError::Changed)
        ));
        assert!(matches!(
            delete_verified_file(&path, &linked),
            Err(DeleteFileError::Unsafe)
        ));
        assert_eq!(fs::read(&path).unwrap(), b"shared");
        assert_eq!(fs::read(&alias).unwrap(), b"shared");
    }

    #[test]
    fn directory_is_never_a_deletable_identity() {
        let dir = TempDir::new();
        assert!(file_identity(dir.path()).is_err());
        let fake = FileIdentity {
            len: 0,
            links: 1,
            volume: 0,
            index: 0,
        };
        assert!(delete_verified_file(dir.path(), &fake).is_err());
        assert!(dir.path().is_dir());
    }
}
