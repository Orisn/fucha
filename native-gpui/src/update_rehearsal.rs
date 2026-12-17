//! Nonpublishing Windows acceptance only. This module is absent from release binaries.
use crate::{
    pair_updates::{self, Pair},
    standalone_distribution,
    updater::{self, Release},
};
use semver::Version;
use serde::Deserialize;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

pub const START: &str = "--fucha-rehearsal-update";
pub const PROBE_REJECT: &str = "--fucha-rehearsal-probe-reject";
pub const EXIT_EARLY: &str = "--fucha-rehearsal-exit-before-receipt";
pub const VERSION_A: &str = "0.2.0-preview.1";
pub const VERSION_B: &str = "0.2.0-preview.2";
pub const DIRECTORY: &str = "fucha-standalone-rehearsal";
const ARCHIVE: &str = "candidate.zip";
const PLAN_FILE: &str = "plan.json";
const MANIFEST_LIMIT: u64 = 32 * 1024;
const ZIP_LIMIT: u64 = 256 * 1024 * 1024;

static ACTIVE: OnceLock<Plan> = OnceLock::new();

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Case {
    ChecksumMismatch,
    ProbeReject,
    ExitBeforeReceipt,
    Success,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema: u32,
    source: String,
    version: String,
    sha256: String,
    size: u64,
    case: Case,
}
impl Plan {
    fn parse(bytes: &[u8], source: &str) -> Result<Self, String> {
        let plan: Plan =
            serde_json::from_slice(bytes).map_err(|_| "invalid rehearsal plan JSON")?;
        if plan.schema != 1
            || !pair_updates::hexadecimal(&plan.source, 40)
            || plan.source != source
            || plan.version != VERSION_B
            || !pair_updates::hexadecimal(&plan.sha256, 64)
            || plan.size == 0
            || plan.size > ZIP_LIMIT
        {
            return Err(
                "rehearsal plan does not pin the fixed candidate and exact artifact".into(),
            );
        }
        let zero = plan.sha256.bytes().all(|b| b == b'0');
        if zero != (plan.case == Case::ChecksumMismatch) {
            return Err("only the checksum-negative case may use the fixed bad digest".into());
        }
        Ok(plan)
    }
    fn load() -> Result<Self, String> {
        let p = folder()?.join(PLAN_FILE);
        let mut bytes = Vec::new();
        fs::File::open(regular(&p)?)
            .map_err(|e| e.to_string())?
            .take(MANIFEST_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MANIFEST_LIMIT {
            return Err("rehearsal plan is too large".into());
        }
        let source = option_env!("FUCHA_STANDALONE_SOURCE")
            .ok_or("rehearsal build needs the exact source SHA")?;
        Self::parse(&bytes, source)
    }
}

pub fn enter(args: &mut Vec<String>) -> Result<bool, String> {
    if args.as_slice() != [START] {
        return Ok(false);
    }
    if standalone_distribution::version()?.to_string() != VERSION_A {
        return Err("rehearsal update may only start from the fixed A installer".into());
    }
    ACTIVE
        .set(Plan::load()?)
        .map_err(|_| "only one rehearsal intake per GUI process")?;
    args.clear();
    Ok(true)
}

pub fn active() -> bool {
    ACTIVE.get().is_some()
}

pub fn stage() -> Result<(PathBuf, Release), String> {
    let plan = ACTIVE.get().ok_or("no reviewed rehearsal plan")?;
    let directory = folder()?;
    let path = regular(&directory.join(ARCHIVE))?;
    if path.parent() != Some(directory.as_path()) {
        return Err("only the fixed runner artifact can be read".into());
    }
    let version = Version::parse(VERSION_B).expect("defined constant");
    let cache = standalone_distribution::private_standalone_cache()?;
    let staged =
        updater::stage_verified_pair_zip(&path, &cache, &version, plan.size, &plan.sha256)?;
    // The ordinary apply transaction only uses stage identity/version. Network selectors are disabled
    // in this build; this internal metadata must not be passed to the production HTTP entry point.
    let release = Release {
        tag: format!("{}{version}", pair_updates::TAG_PREFIX),
        asset_name: pair_updates::asset_name(&version),
        version,
        asset_url: String::new(),
        asset_size: Some(plan.size),
        digest: Some(plan.sha256.clone()),
        checksums_url: None,
    };
    Ok((staged, release))
}

pub fn prepare_probe(command: &mut Command) {
    if ACTIVE
        .get()
        .is_some_and(|plan| plan.case == Case::ProbeReject)
    {
        command.arg(PROBE_REJECT);
    }
}

pub fn prepare_launch(command: &mut Command) {
    if ACTIVE
        .get()
        .is_some_and(|plan| plan.case == Case::ExitBeforeReceipt)
    {
        command.arg(EXIT_EARLY);
    }
}

pub fn candidate_action(pair: &Pair, flag: &str) -> Result<(), String> {
    let plan = Plan::load()?;
    if pair.manifest.version.to_string() != VERSION_B || pair.manifest.source != plan.source {
        return Err("candidate fault injection rejected outside the fixed B rehearsal pair".into());
    }
    match (plan.case, flag) {
        (Case::ProbeReject, PROBE_REJECT) => record(Marker::BRejectedBeforeWindow),
        (Case::ExitBeforeReceipt, EXIT_EARLY) => record(Marker::BExitedBeforeReceipt),
        _ => Err("candidate fault flag does not match the locked rehearsal case".into()),
    }
}

#[derive(Clone, Copy)]
pub enum Marker {
    StageRejected,
    StageReady,
    TimedOut,
    ActivationRejected,
    RestartRequested,
    BRejectedBeforeWindow,
    BExitedBeforeReceipt,
}

pub fn record(marker: Marker) -> Result<(), String> {
    let dir = folder()?;
    let action = match marker {
        Marker::StageRejected => "stage-rejected",
        Marker::StageReady => "stage-ready",
        Marker::TimedOut => "core-wait-timeout",
        Marker::ActivationRejected => "activation-rejected",
        Marker::RestartRequested => "restart-requested",
        Marker::BRejectedBeforeWindow => "b-rejected-before-window",
        Marker::BExitedBeforeReceipt => "b-exited-before-receipt",
    };
    let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    writeln!(tmp, "{action}").map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist_noclobber(dir.join(format!("proof-{action}.txt")))
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn folder() -> Result<PathBuf, String> {
    if !updater::is_supported()
        || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return Err("rehearsal is restricted to a disposable hosted Windows CI job".into());
    }
    let base = std::env::var_os("RUNNER_TEMP")
        .map(PathBuf::from)
        .ok_or("runner temp missing")?;
    if !base.is_absolute() {
        return Err("runner temp must be absolute".into());
    }
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    let directory = base.join(DIRECTORY);
    let meta = fs::symlink_metadata(&directory).map_err(|e| e.to_string())?;
    if !meta.is_dir()
        || reparse(&meta)
        || directory.canonicalize().map_err(|e| e.to_string())? != directory
    {
        return Err("rehearsal folder is not a direct runner-owned directory".into());
    }
    Ok(directory)
}

fn reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn regular(path: &Path) -> Result<PathBuf, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || reparse(&meta) || path.canonicalize().map_err(|e| e.to_string())? != path
    {
        return Err("rehearsal input must be a direct local file".into());
    }
    Ok(path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plan_fixes_version_source_hash_case_and_refuses_arbitrary_path() {
        let source = "a".repeat(40);
        let mut plan = json!({"schema":1,"source":source,"version":VERSION_B,
            "sha256":"b".repeat(64),"size":512_u64,"case":"success"});
        let parse =
            |plan: &serde_json::Value| Plan::parse(&serde_json::to_vec(plan).unwrap(), &source);
        assert!(parse(&plan).is_ok());
        plan["url"] = "https://example.invalid/".into();
        assert!(parse(&plan).is_err());
        plan.as_object_mut().unwrap().remove("url");
        plan["version"] = VERSION_A.into();
        assert!(parse(&plan).is_err());
        plan["version"] = VERSION_B.into();
        plan["sha256"] = "0".repeat(64).into();
        assert!(parse(&plan).is_err());
        plan["case"] = "checksum_mismatch".into();
        assert!(parse(&plan).is_ok());
        plan["source"] = "c".repeat(40).into();
        assert!(parse(&plan).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn plan_and_archive_inputs_reject_links() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        fs::write(base.join("real"), b"data").unwrap();
        std::os::unix::fs::symlink(base.join("real"), base.join(ARCHIVE)).unwrap();
        assert!(regular(&base.join("real")).is_ok());
        assert!(regular(&base.join(ARCHIVE)).is_err());
    }
}
