//! Verified helper acquisition for Fucha's Windows-owned tools, never the old MDM tool store.
use crate::{Error, Installed};
use std::{fs, io, path::Path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tool {
    Video,
    Gallery,
    Ffmpeg,
}
impl Tool {
    pub fn folder(self) -> &'static str {
        match self {
            Self::Video => "yt-dlp",
            Self::Gallery => "gallery-dl",
            Self::Ffmpeg => "ffmpeg",
        }
    }
    fn executable(self) -> &'static str {
        match self {
            Self::Video => "yt-dlp.exe",
            Self::Gallery => "gallery-dl.exe",
            Self::Ffmpeg => "ffmpeg.exe",
        }
    }
}
fn refusal(text: &'static str) -> Error {
    Error::Io(io::Error::new(io::ErrorKind::InvalidInput, text))
}
fn normal(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}
fn strict_directory(p: &Path) -> Result<(), Error> {
    let meta = fs::symlink_metadata(p)?;
    if !meta.is_dir() || !normal(&meta) || p.canonicalize()? != p {
        return Err(refusal(
            "Media tooling needs an ordinary private staging directory",
        ));
    }
    Ok(())
}
fn valid_stage(stage: &Path, net: &mdm_engine::Options) -> Result<(), Error> {
    if !matches!(net.proxy, mdm_engine::Proxy::None) || !net.route.is_any() {
        return Err(refusal(
            "Media helper acquisition uses explicitly approved direct mode only",
        ));
    }
    strict_directory(stage)?;
    if fs::read_dir(stage)?.next().is_some() {
        return Err(refusal(
            "Media tooling will not adopt an existing helper or staging content",
        ));
    }
    Ok(())
}
fn verify_returned(stage: &Path, tool: Tool, installed: &Installed) -> Result<(), Error> {
    if installed.version.is_empty()
        || installed.version.len() > 64
        || !installed
            .version
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.')
        || installed.version.starts_with('.')
    {
        return Err(refusal("Unexpected helper version or installed path"));
    }
    let dir = stage.join(tool.folder());
    let generation = dir.join(&installed.version);
    strict_directory(&dir)?;
    strict_directory(&generation)?;
    let path = generation.join(tool.executable());
    let meta = fs::symlink_metadata(&path)?;
    if installed.exe != path
        || !meta.is_file()
        || !normal(&meta)
        || path.canonicalize()? != path
        || meta.len() == 0
    {
        return Err(refusal(
            "The verified helper is not in this isolated tool stage",
        ));
    }
    Ok(())
}

/// Explicit user-triggered tool acquisition into an empty per-attempt Fucha-owned folder.
/// Do not invoke at startup or to preview a media URL. The caller decides when to adopt
/// this staging generation after success; this function neither runs helpers nor reads
/// old MDM settings. Existing yy/gallery release-signature checks and FFmpeg publisher
/// checksum checks are used, including the existing native Windows packaging.
pub async fn install_windows_stage(
    stage: &Path,
    tool: Tool,
    net: &mdm_engine::Options,
) -> Result<Installed, Error> {
    if !cfg!(windows) {
        return Err(refusal(
            "Owned media tool provisioning here is Windows-only",
        ));
    }
    valid_stage(stage, net)?;
    let installed = match tool {
        Tool::Video => crate::install_scoped(stage, net, None, true).await,
        Tool::Gallery => crate::gallery::install_scoped(stage, net, None, true).await,
        Tool::Ffmpeg => crate::ffmpeg::install_scoped(stage, net, None, true).await,
    }?;
    verify_returned(stage, tool, &installed)?;
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_preexisting_or_proxied_stage_before_acquisition() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let mut opts = mdm_engine::Options::default();
        assert!(valid_stage(&root, &opts).is_ok());
        opts.proxy = mdm_engine::Proxy::System;
        assert!(valid_stage(&root, &opts).is_err());
        fs::write(root.join("chosen.json"), "never read this").unwrap();
        opts.proxy = mdm_engine::Proxy::None;
        assert!(valid_stage(&root, &opts).is_err());
    }
    #[test]
    fn never_accepts_a_helper_outside_the_exact_generation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let correct = root.join("yt-dlp/2026.12.17/yt-dlp.exe");
        fs::create_dir_all(correct.parent().unwrap()).unwrap();
        fs::write(&correct, b"offline test bytes, not executable").unwrap();
        let good = Installed {
            version: "2026.12.17".into(),
            exe: correct,
        };
        assert!(verify_returned(&root, Tool::Video, &good).is_ok());
        let foreign = Installed {
            exe: root.join("foreign.exe"),
            ..good.clone()
        };
        assert!(verify_returned(&root, Tool::Video, &foreign).is_err());
        let escaped = Installed {
            version: "..".into(),
            ..good
        };
        assert!(verify_returned(&root, Tool::Video, &escaped).is_err());
    }
}
