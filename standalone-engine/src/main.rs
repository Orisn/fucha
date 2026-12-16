//! Fucha-owned no-socket managed first-start harness, not a downloader.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    io::{self, BufRead, Read, Write},
    path::PathBuf,
    process::ExitCode,
};

mod profile;

#[allow(dead_code)]
#[path = "../../crates/engine/src"]
mod mdm_engine_slice {
    pub mod planner;
}
use mdm_engine_slice::planner;

const PROTOCOL: u8 = 1;
const MAX_FRAME: usize = 256;
const ENGINE_PIN: &str = "orisn/fucha@7a036f62f31dce0bfa7ef8bad5262b9e883744ac";

#[derive(Debug, PartialEq, Eq)]
enum Fault {
    Invocation,
    Profile,
    Protocol,
    Engine,
    Pipe,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Hello,
    Snapshot,
    Exit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    version: u8,
    op: Operation,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Reply {
    Hello {
        version: u8,
        engine_source: &'static str,
        mode: &'static str,
        credentials: &'static str,
        network: &'static str,
    },
    Snapshot {
        downloads: [(); 0],
        verified_synthetic_bytes: u64,
    },
    Bye,
}

fn args(mut args: impl Iterator<Item = OsString>) -> Result<PathBuf, Fault> {
    if args.next().as_deref() != Some("--managed-smoke".as_ref()) {
        return Err(Fault::Invocation);
    }
    let profile = PathBuf::from(args.next().ok_or(Fault::Invocation)?);
    if args.next().is_some() || !profile.is_absolute() {
        return Err(Fault::Invocation);
    }
    Ok(profile)
}

fn frame(input: &mut impl BufRead) -> Result<Operation, Fault> {
    let mut bytes = Vec::new();
    input
        .take(MAX_FRAME as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .map_err(|_| Fault::Pipe)?;
    if bytes.len() > MAX_FRAME || bytes.last() != Some(&b'\n') {
        return Err(Fault::Protocol);
    }
    let frame: Frame = serde_json::from_slice(&bytes).map_err(|_| Fault::Protocol)?;
    if frame.version != PROTOCOL {
        return Err(Fault::Protocol);
    }
    Ok(frame.op)
}

fn reply(output: &mut impl Write, message: Reply) -> Result<(), Fault> {
    serde_json::to_writer(&mut *output, &message).map_err(|_| Fault::Pipe)?;
    output.write_all(b"\n").map_err(|_| Fault::Pipe)?;
    output.flush().map_err(|_| Fault::Pipe)
}

fn smoke_engine() -> Result<u64, Fault> {
    use planner::{Claim, Planner};
    const SIZE: u64 = 16_384;
    const HALF: u64 = SIZE / 2;
    let mut planner = Planner::new(SIZE, 4_096);
    let first = planner.assign(1, None).ok_or(Fault::Engine)?;
    if first.from != 0 || first.to != SIZE || planner.claim(1, 0, 4_096) != Claim::Granted(4_096) {
        return Err(Fault::Engine);
    }
    let second = planner.assign(2, None).ok_or(Fault::Engine)?;
    if second.from != HALF
        || second.to != SIZE
        || planner.claim(2, HALF, HALF) != Claim::Granted(HALF)
        || planner.commit(2, SIZE) != Some(SIZE)
        || planner.commit(1, 4_096).is_some()
        || planner.claim(1, 4_096, 4_096) != Claim::Granted(4_096)
        || planner.commit(1, HALF) != Some(HALF)
        || !planner.is_complete()
        || planner.downloaded() != SIZE
    {
        return Err(Fault::Engine);
    }
    let restored = Planner::resume(SIZE, 4_096, &planner.save()).map_err(|_| Fault::Engine)?;
    if !restored.is_complete() || restored.downloaded() != SIZE {
        return Err(Fault::Engine);
    }
    Ok(restored.downloaded())
}

fn serve(
    _profile: profile::Profile,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), Fault> {
    if frame(&mut input)? != Operation::Hello {
        return Err(Fault::Protocol);
    }
    // This executable links no credential store, updates, app bootstrap or networking.
    reply(
        &mut output,
        Reply::Hello {
            version: PROTOCOL,
            engine_source: ENGINE_PIN,
            mode: "managed_smoke_only",
            credentials: "disabled",
            network: "none",
        },
    )?;
    if frame(&mut input)? != Operation::Snapshot {
        return Err(Fault::Protocol);
    }
    let bytes = smoke_engine()?;
    reply(
        &mut output,
        Reply::Snapshot {
            downloads: [],
            verified_synthetic_bytes: bytes,
        },
    )?;
    if frame(&mut input)? != Operation::Exit {
        return Err(Fault::Protocol);
    }
    reply(&mut output, Reply::Bye)
}

fn run() -> Result<(), Fault> {
    let requested = args(std::env::args_os().skip(1))?;
    // Resolve only the OS local-data directory, not MDM's data_dir()/portable discovery.
    let local_data = dirs::data_local_dir().ok_or(Fault::Profile)?;
    let profile = profile::Profile::validate(&local_data, &requested)?;
    serve(profile, io::stdin().lock(), io::stdout().lock())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // No file names, IPC values, supplied paths or data contents are reported.
            eprintln!("Fucha managed smoke stopped: {e:?}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
