//! Separate standalone update channel: immutable versioned pairs behind one atomic pointer.
//! The old preview's installer, updater and user data are not a fallback for this channel.
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::{Builder, NamedTempFile};

pub const TRACK: &str = "release";
pub const TAG_PREFIX: &str = "gpui-standalone-preview-";
pub const ASSET_PREFIX: &str = "Fucha-Standalone-Preview-";
pub const GUI: &str = "fucha-gpui.exe";
pub const CORE: &str = "fucha-owned-runtime.exe";
pub const MANIFEST: &str = "fucha-standalone-pair.json";
pub const NOTICES: &[&str] = &[
    "LICENSE.txt",
    "ATTRIBUTION.txt",
    "SOURCE.txt",
    "开始阅读.txt",
];
const ROOT: &str = ".fucha-pairs";
const ACTIVE: &str = "active.json";
const LOCK: &str = "activation.lock";
const FORMAT: u32 = 1;
const PROFILE_SCHEMA: u32 = 1;
// The owned protocol below verifies the same version dynamically as well.
pub const OWNED_WIRE: u32 = 2;
const MAX_META: u64 = 64 * 1024;
const MAX_EXE: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub track: String,
    pub profile_schema: u32,
    pub wire: u32,
    #[serde(with = "version_string")]
    pub version: Version,
    pub source: String,
    pub gui_sha256: String,
    pub core_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pointer {
    schema: u32,
    selected: String,
    previous: Option<String>,
    pending: bool,
}

#[derive(Clone, Debug)]
pub struct Pair {
    path: PathBuf,
    pub manifest: Manifest,
    identity: String,
}
impl Pair {
    pub fn gui(&self) -> PathBuf {
        self.path.join(GUI)
    }

    #[cfg(feature = "standalone-distribution")]
    pub fn identity(&self) -> &str {
        &self.identity
    }

    pub fn verify(path: &Path) -> io::Result<Self> {
        let actual = fs::symlink_metadata(path)?;
        if !actual.is_dir() || link(&actual) {
            return Err(invalid("standalone package must not be a link"));
        }
        let path = path.canonicalize()?;
        dir_is_safe(&path)?;
        let bytes = bounded_read(&path.join(MANIFEST), MAX_META)?;
        let manifest: Manifest = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if manifest.schema != FORMAT
            || manifest.track != TRACK
            || manifest.profile_schema != PROFILE_SCHEMA
            || manifest.wire != OWNED_WIRE
            || !hexadecimal(&manifest.source, 40)
            || !hexadecimal(&manifest.gui_sha256, 64)
            || !hexadecimal(&manifest.core_sha256, 64)
        {
            return Err(invalid(
                "standalone manifest format, source or protocol is invalid",
            ));
        }
        for (name, sha, subsystem) in [
            (GUI, manifest.gui_sha256.as_str(), 2_u16),
            (CORE, manifest.core_sha256.as_str(), 3_u16),
        ] {
            let file = path.join(name);
            if file_hash(&file)? != sha {
                return Err(invalid("standalone executable does not match bundle hash"));
            }
            crate::updater::validate_windows_binary(&file, subsystem)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        let identity = digest(&bytes);
        Ok(Self {
            path,
            manifest,
            identity,
        })
    }

    pub fn verify_release(path: &Path, version: &Version) -> io::Result<Self> {
        let pair = Self::verify(path)?;
        if &pair.manifest.version != version {
            return Err(invalid("standalone bundle version differs from release"));
        }
        Ok(pair)
    }
}

pub fn asset_name(version: &Version) -> String {
    format!("{ASSET_PREFIX}{version}-windows-x64.zip")
}

pub fn release_version(tag: &str) -> Option<Version> {
    let version = Version::parse(tag.strip_prefix(TAG_PREFIX)?).ok()?;
    // Exactly one identity; prerelease/build syntax is never used as an installation path.
    (format!("{TAG_PREFIX}{version}") == tag).then_some(version)
}

pub struct Install {
    root: PathBuf,
    bundled: Pair,
}
impl Install {
    pub fn locate(exe: &Path) -> io::Result<Self> {
        let exe = exe.canonicalize()?;
        if exe.file_name().is_none_or(|n| !n.eq_ignore_ascii_case(GUI)) {
            return Err(invalid("not the standalone launcher"));
        }
        let dir = exe
            .parent()
            .ok_or_else(|| invalid("no installation directory"))?;
        let root = match dir.parent() {
            Some(parent) if parent.file_name().is_some_and(|n| n == ROOT) => {
                let leaf = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| invalid("invalid generation"))?;
                if !hexadecimal(leaf, 64) {
                    return Err(invalid("invalid generation identity"));
                }
                parent
                    .parent()
                    .ok_or_else(|| invalid("missing root bundle"))?
            }
            _ => dir,
        };
        let install = Self::open(root)?;
        if dir != root {
            let local = Pair::verify(dir)?;
            if dir.file_name().and_then(|s| s.to_str()) != Some(local.identity.as_str()) {
                return Err(invalid("versioned pair is not in its immutable directory"));
            }
        }
        Ok(install)
    }

    fn open(root: &Path) -> io::Result<Self> {
        let bundled = Pair::verify(root)?;
        Ok(Self {
            root: bundled.path.clone(),
            bundled,
        })
    }

    #[cfg(test)]
    fn bundled_gui(&self) -> PathBuf {
        self.bundled.gui()
    }

    /// Stable per-installation entry point. Browser native-messaging registration and the
    /// per-user startup entry must point here, never into `.fucha-pairs/<generation>`.
    pub fn stable_gui(&self) -> PathBuf {
        self.root.join(GUI)
    }

    pub fn selected(&self) -> io::Result<Pair> {
        self.selected_for(false)
    }

    pub fn selected_for(&self, pending_is_allowed: bool) -> io::Result<Pair> {
        let dir = self.root.join(ROOT);
        if !present(&dir)? {
            return Ok(self.bundled.clone());
        }
        dir_is_safe(&dir)?;
        let Ok(Some(pointer)) = load_pointer(&dir) else {
            // A malformed/missing pointer must not strand the immutable, verified root pair.
            // Activation still refuses to write over a malformed pointer.
            return Ok(self.bundled.clone());
        };
        let pair = match (pointer.pending, pending_is_allowed) {
            (true, false) => Err(invalid(
                "pending candidate has not completed an ordinary Core handshake",
            )),
            _ => Self::get(&dir, &pointer.selected),
        }
        .or_else(|_| {
            pointer.previous.as_deref().map_or_else(
                || Err(invalid("no retained generation")),
                |previous| Self::get(&dir, previous),
            )
        })
        .unwrap_or_else(|_| self.bundled.clone());
        // A newer manual setup must not keep booting a retained older update generation.
        if pair.manifest.version <= self.bundled.manifest.version {
            return Ok(self.bundled.clone());
        }
        Ok(pair)
    }

    /// An ordinary GUI start may acknowledge the pending selection only after the live private
    /// companion has answered. If either disappears before then, a normal shortcut launch sees
    /// the previous verified pair; it never repeats the failing promotion implicitly.
    pub fn confirm_ready(&self, current_gui: &Path) -> io::Result<()> {
        let dir = self.root.join(ROOT);
        if !present(&dir)? {
            return Ok(());
        }
        dir_is_safe(&dir)?;
        let Ok(Some(pointer)) = load_pointer(&dir) else {
            return Ok(());
        };
        if !pointer.pending || current_gui != dir.join(&pointer.selected).join(GUI) {
            return Ok(());
        }
        let _activation = lock_file(&dir.join(LOCK))?;
        let Ok(Some(pointer)) = load_pointer(&dir) else {
            return Ok(());
        };
        if !pointer.pending || current_gui != dir.join(&pointer.selected).join(GUI) {
            return Ok(());
        }
        Self::get(&dir, &pointer.selected)?;
        store_pointer(
            &dir,
            &Pointer {
                pending: false,
                ..pointer
            },
        )
    }

    fn get(versions: &Path, id: &str) -> io::Result<Pair> {
        if !hexadecimal(id, 64) {
            return Err(invalid("invalid standalone generation pointer"));
        }
        let path = versions.join(id);
        dir_is_safe(&path)?;
        let pair = Pair::verify(&path)?;
        if pair.identity != id {
            return Err(invalid("standalone generation manifest changed"));
        }
        Ok(pair)
    }

    /// No change to the selected version until the verified candidate has been checked.
    /// If immediate ordinary launch fails after selection, restore the exact previous pointer.
    /// Never modifies, deletes or uses a download/profile path.
    pub fn activate(
        &self,
        staged: &Path,
        version: &Version,
        expected_identity: &str,
        probe: impl FnOnce(&Pair) -> io::Result<()>,
        launch: impl FnOnce(&Pair) -> io::Result<()>,
    ) -> io::Result<()> {
        let candidate = Pair::verify_release(staged, version)?;
        if candidate.identity != expected_identity {
            return Err(invalid(
                "the staged manifest identity no longer matches the verified ZIP",
            ));
        }
        let dir = self.root.join(ROOT);
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        dir_is_safe(&dir)?;
        let _activation = lock_file(&dir.join(LOCK))?;
        let before = load_pointer(&dir)?;
        let current = self.selected()?;
        if candidate.manifest.version <= current.manifest.version {
            return Err(invalid(
                "standalone update did not advance the selected version",
            ));
        }
        let dest = dir.join(&candidate.identity);
        if !present(&dest)? {
            // A complete generation is staged as a sibling, then renamed into its immutable slot.
            // If interrupted, neither the root fallback nor the active pointer has been replaced.
            let temp = Builder::new().prefix("staging-").tempdir_in(&dir)?;
            for name in [GUI, CORE, MANIFEST] {
                copy_regular(&candidate.path.join(name), &temp.path().join(name), MAX_EXE)?;
            }
            for name in NOTICES {
                if present(&candidate.path.join(name))? {
                    copy_regular(
                        &candidate.path.join(name),
                        &temp.path().join(name),
                        4 * 1024 * 1024,
                    )?;
                }
            }
            if present(&candidate.path.join("ThirdParty"))? {
                copy_notices(
                    &candidate.path.join("ThirdParty"),
                    &temp.path().join("ThirdParty"),
                    0,
                )?;
            }
            let copied = Pair::verify(temp.path())?;
            if copied.identity != candidate.identity {
                return Err(invalid("standalone package changed during staging"));
            }
            fs::rename(temp.path(), &dest)?;
        }
        let full = Self::get(&dir, &candidate.identity)?;
        probe(&full)?;
        // Check again: the real candidate must not have replaced its own executable or manifest.
        let full = Self::get(&dir, &candidate.identity)?;
        let previous = (current.path != self.root).then_some(current.identity);
        store_pointer(
            &dir,
            &Pointer {
                schema: FORMAT,
                selected: full.identity.clone(),
                previous,
                pending: true,
            },
        )?;
        if let Err(error) = launch(&full) {
            let recovered = match before {
                Some(before) => store_pointer(&dir, &before),
                None => {
                    let path = dir.join(ACTIVE);
                    open_regular(&path)?;
                    fs::remove_file(path)
                }
            };
            if let Err(recovery) = recovered {
                return Err(io::Error::other(format!(
                    "candidate could not launch: {error}; previous pair retained but selection restore needs attention: {recovery}"
                )));
            }
            return Err(error);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Release explicitly: a fork-to-exec sibling can temporarily inherit the open file
        // description on Unix even though the descriptor closes on exec.
        let _ = self.0.unlock();
    }
}

pub fn lock_file(path: &Path) -> io::Result<Lock> {
    if present(path)? {
        open_regular(path)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    file.try_lock().map_err(io::Error::from)?;
    Ok(Lock(file))
}

fn load_pointer(dir: &Path) -> io::Result<Option<Pointer>> {
    let path = dir.join(ACTIVE);
    if !present(&path)? {
        return Ok(None);
    }
    let bytes = bounded_read(&path, MAX_META)?;
    let p: Pointer = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if p.schema != FORMAT
        || !hexadecimal(&p.selected, 64)
        || p.previous.as_ref().is_some_and(|p| !hexadecimal(p, 64))
        || p.previous.as_deref() == Some(p.selected.as_str())
    {
        return Err(invalid(
            "standalone selection has an invalid generation identity",
        ));
    }
    Ok(Some(p))
}

fn store_pointer(dir: &Path, pointer: &Pointer) -> io::Result<()> {
    dir_is_safe(dir)?;
    if present(&dir.join(ACTIVE))? {
        open_regular(&dir.join(ACTIVE))?;
    }
    let mut temp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut temp, pointer).map_err(io::Error::other)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(ACTIVE)).map_err(|e| e.error)?;
    Ok(())
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn dir_is_safe(path: &Path) -> io::Result<()> {
    let actual = fs::symlink_metadata(path)?;
    if !actual.is_dir() || link(&actual) || path.canonicalize()? != path {
        return Err(invalid(
            "standalone executable directory is not a direct directory",
        ));
    }
    Ok(())
}

fn open_regular(path: &Path) -> io::Result<File> {
    let actual = fs::symlink_metadata(path)?;
    if !actual.is_file() || link(&actual) {
        return Err(invalid(
            "standalone manifest or program is not a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if actual.nlink() != 1 {
            return Err(invalid("standalone file must not be hardlinked"));
        }
    }
    File::open(path)
}

fn copy_regular(source: &Path, dest: &Path, max: u64) -> io::Result<()> {
    let file = open_regular(source)?;
    let len = file.metadata()?.len();
    if len > max {
        return Err(invalid("update payload file exceeds the allowed size"));
    }
    let mut output = OpenOptions::new().create_new(true).write(true).open(dest)?;
    if io::copy(&mut file.take(max + 1), &mut output)? != len {
        return Err(invalid("update payload file changed during copy"));
    }
    output.sync_all()
}

fn copy_notices(source: &Path, dest: &Path, level: usize) -> io::Result<()> {
    if level > 4 {
        return Err(invalid("update license notices are nested too deeply"));
    }
    dir_is_safe(source)?;
    fs::create_dir(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = fs::symlink_metadata(entry.path())?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid license notice name"))?;
        if name.is_empty()
            || name.ends_with('.')
            || name
                .bytes()
                .any(|c| !c.is_ascii_alphanumeric() && !b"._-".contains(&c))
            || link(&kind)
        {
            return Err(invalid("invalid license notice path"));
        }
        let to = dest.join(&name);
        if kind.is_dir() {
            copy_notices(&entry.path(), &to, level + 1)?;
        } else if kind.is_file() && name.ends_with(".txt") {
            copy_regular(&entry.path(), &to, 4 * 1024 * 1024)?;
        } else {
            return Err(invalid(
                "update license directory contained an unexpected file",
            ));
        }
    }
    Ok(())
}

fn bounded_read(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_regular(path)?.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(invalid("standalone metadata too large"));
    }
    Ok(bytes)
}

fn file_hash(path: &Path) -> io::Result<String> {
    let mut file = open_regular(path)?;
    let len = file.metadata()?.len();
    if len == 0 || len > MAX_EXE {
        return Err(invalid("invalid standalone executable length"));
    }
    let mut hash = Sha256::new();
    let mut input = (&mut file).take(MAX_EXE + 1);
    let mut got = 0_u64;
    let mut bytes = [0_u8; 64 * 1024];
    loop {
        let n = input.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        got += n as u64;
        hash.update(&bytes[..n]);
    }
    if got != len {
        return Err(invalid("standalone executable changed size"));
    }
    Ok(crate::updater::hex(hash.finalize()))
}

fn digest(bytes: &[u8]) -> String {
    crate::updater::hex(Sha256::digest(bytes))
}

pub fn hexadecimal(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn invalid(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(path: &Path, version: u64) -> Pair {
        fs::create_dir(path).unwrap();
        let binary = |subsystem: u16| {
            let mut b = vec![0; 512];
            b[..2].copy_from_slice(b"MZ");
            b[0x3c..0x40].copy_from_slice(&128_u32.to_le_bytes());
            b[128..132].copy_from_slice(&0x4550_u32.to_le_bytes());
            b[132..134].copy_from_slice(&0x8664_u16.to_le_bytes());
            b[152..154].copy_from_slice(&0x20b_u16.to_le_bytes());
            b[220..222].copy_from_slice(&subsystem.to_le_bytes());
            b
        };
        let gui = binary(2);
        let core = binary(3);
        fs::write(path.join(GUI), &gui).unwrap();
        fs::write(path.join(CORE), &core).unwrap();
        fs::write(
            path.join(MANIFEST),
            serde_json::to_vec(&Manifest {
                schema: FORMAT,
                track: TRACK.to_owned(),
                profile_schema: PROFILE_SCHEMA,
                wire: OWNED_WIRE,
                version: Version::new(0, 2, version),
                source: "a".repeat(40),
                gui_sha256: digest(&gui),
                core_sha256: digest(&core),
            })
            .unwrap(),
        )
        .unwrap();
        Pair::verify(path).unwrap()
    }

    #[test]
    fn standalone_channel_does_not_accept_frontend_tags() {
        assert!(release_version("gpui-preview-99.0.0").is_none());
        assert!(release_version("v99.0.0").is_none());
        assert!(release_version("gpui-standalone-preview-v0.2.1").is_none());
        let version = release_version("gpui-standalone-preview-0.2.1").unwrap();
        assert_eq!(
            asset_name(&version),
            "Fucha-Standalone-Preview-0.2.1-windows-x64.zip"
        );
    }

    #[test]
    fn update_is_one_pointer_replacement_and_recovers_on_probe_or_launch_failure() {
        let temp = tempfile::tempdir().unwrap();
        let base = bundle(&temp.path().join("installed"), 0);
        let candidate = bundle(&temp.path().join("candidate"), 1);
        let next = bundle(&temp.path().join("next"), 2);
        let installed = Install::locate(&base.gui()).unwrap();
        let v = &candidate.manifest.version;
        fs::write(temp.path().join("tasks.json"), b"leave alone").unwrap();
        fs::write(candidate.path.join("SOURCE.txt"), b"corresponding source").unwrap();
        let notices = candidate.path.join("ThirdParty");
        fs::create_dir(&notices).unwrap();
        fs::write(notices.join("license.txt"), b"retained license").unwrap();

        let changed_identity = installed.activate(
            &candidate.path,
            v,
            &"b".repeat(64),
            |_| panic!("must not probe a changed manifest"),
            |_| panic!("must not launch a changed manifest"),
        );
        assert!(changed_identity.is_err());

        let failed = installed.activate(
            &candidate.path,
            v,
            &candidate.identity,
            |_| Err(invalid("no probe")),
            |_| panic!("must not launch"),
        );
        assert!(failed.is_err());
        assert_eq!(installed.selected().unwrap().identity, base.identity);
        let failed = installed.activate(
            &candidate.path,
            v,
            &candidate.identity,
            |_| Ok(()),
            |_| Err(invalid("no launch")),
        );
        assert!(failed.is_err());
        assert_eq!(installed.selected().unwrap().identity, base.identity);

        installed
            .activate(
                &candidate.path,
                v,
                &candidate.identity,
                |p| {
                    assert_eq!(p.identity, candidate.identity);
                    assert_eq!(installed.selected()?.identity, base.identity);
                    Ok(())
                },
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(
            installed.selected().unwrap().identity,
            base.identity,
            "ordinary shortcut falls back until live receipt"
        );
        let active = installed.selected_for(true).unwrap();
        assert_eq!(active.identity, candidate.identity);
        assert_eq!(
            fs::read(active.path.join("SOURCE.txt")).unwrap(),
            b"corresponding source"
        );
        assert_eq!(
            fs::read(active.path.join("ThirdParty").join("license.txt")).unwrap(),
            b"retained license"
        );

        installed.confirm_ready(&active.gui()).unwrap();
        assert_eq!(installed.selected().unwrap().identity, candidate.identity);
        assert_eq!(
            Install::locate(&active.gui()).unwrap().bundled_gui(),
            base.gui()
        );

        let fail_later = installed.activate(
            &next.path,
            &next.manifest.version,
            &next.identity,
            |_| Ok(()),
            |_| Err(invalid("no launch")),
        );
        assert!(fail_later.is_err());
        assert_eq!(installed.selected().unwrap().identity, candidate.identity);
        assert_eq!(
            fs::read(temp.path().join("tasks.json")).unwrap(),
            b"leave alone"
        );
        assert!(base.gui().is_file());
    }

    #[test]
    fn stable_host_entry_stays_at_root_across_pair_updates() {
        let temp = tempfile::tempdir().unwrap();
        let base = bundle(&temp.path().join("installed"), 0);
        let candidate = bundle(&temp.path().join("candidate"), 1);
        let installed = Install::locate(&base.gui()).unwrap();
        let stable_before = installed.stable_gui();
        assert_eq!(stable_before, base.gui());
        #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
        let startup_before = crate::autostart::startup_command(&stable_before).unwrap();
        installed
            .activate(
                &candidate.path,
                &candidate.manifest.version,
                &candidate.identity,
                |_| Ok(()),
                |_| Ok(()),
            )
            .unwrap();
        let active = installed.selected_for(true).unwrap();
        assert!(active.gui().starts_with(installed.root.join(ROOT)));
        installed.confirm_ready(&active.gui()).unwrap();
        let active_install = Install::locate(&active.gui()).unwrap();
        assert_eq!(active_install.stable_gui(), stable_before);
        #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
        assert_eq!(
            crate::autostart::startup_command(&active_install.stable_gui()).unwrap(),
            startup_before
        );
        assert!(stable_before.is_file());
        assert_eq!(
            active_install.selected().unwrap().identity,
            candidate.identity
        );
    }

    #[test]
    fn tampered_pair_is_not_selected_and_gate_rejects_second_publisher() {
        let temp = tempfile::tempdir().unwrap();
        let base = bundle(&temp.path().join("installed"), 0);
        let candidate = bundle(&temp.path().join("candidate"), 1);
        let installed = Install::locate(&base.gui()).unwrap();
        let v = &candidate.manifest.version;
        installed
            .activate(
                &candidate.path,
                v,
                &candidate.identity,
                |_| Ok(()),
                |_| Ok(()),
            )
            .unwrap();
        let active = installed.selected_for(true).unwrap();
        installed.confirm_ready(&active.gui()).unwrap();
        fs::write(active.path.join(CORE), b"wrong").unwrap();
        assert_eq!(installed.selected().unwrap().identity, base.identity);
        let lock = installed.root.join(ROOT).join(LOCK);
        let guard = lock_file(&lock).unwrap();
        assert!(lock_file(&lock).is_err());
        drop(guard);
        assert!(lock_file(&lock).is_ok());
    }
}

mod version_string {
    use semver::Version;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Version, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'a, D: Deserializer<'a>>(deserializer: D) -> Result<Version, D::Error> {
        let input = String::deserialize(deserializer)?;
        Version::parse(&input).map_err(serde::de::Error::custom)
    }
}
