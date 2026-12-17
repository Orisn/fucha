//! Run only when Edge launches the explicitly enrolled, per-user native messaging host.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#[path = "../edge_inbox.rs"]
mod edge_inbox;
use std::{io, process::ExitCode};

fn main() -> ExitCode {
    let mut args = std::env::args();
    let _ = args.next();
    let Some(origin) = args.next() else {
        return ExitCode::FAILURE;
    };
    if let Some(parent) = args.next() {
        if !parent.strip_prefix("--parent-window=").is_some_and(|v| {
            !v.is_empty() && v.len() <= 20 && v.bytes().all(|b| b.is_ascii_digit())
        }) {
            return ExitCode::FAILURE;
        }
    }
    if args.next().is_some() {
        return ExitCode::FAILURE;
    }
    let Ok(inbox) = edge_inbox::Inbox::user() else {
        return ExitCode::FAILURE;
    };
    if edge_inbox::serve(
        &inbox,
        &origin,
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
    )
    .is_ok()
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
