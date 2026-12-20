//! Explicit public-media jobs for the owned Fucha runtime. These do not use the legacy
//! process builders, configuration, cookies, browser state, plugins or proxy discovery.
use std::{
    io,
    path::Path,
    process::{Command, Stdio},
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Gallery,
}

// Check the initial address, not an egress control for the helpers' later HTTPS requests.
pub fn public_page(raw: &str) -> Option<url::Url> {
    let text = raw.trim();
    if text.len() > 2048 || text.is_empty() || text.chars().any(|c| c.is_control() || c == '\\') {
        return None;
    }
    let mut url = url::Url::parse(text).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.domain()?;
    let tld = host.rsplit_once('.')?.1;
    if host.ends_with('.')
        || !tld.bytes().all(|b| b.is_ascii_alphabetic())
        || matches!(
            tld,
            "local" | "localhost" | "test" | "onion" | "internal" | "invalid" | "lan" | "example"
        )
    {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

fn malformed() -> io::Error {
    io::ErrorKind::InvalidInput.into()
}

fn command(
    kind: Kind,
    exe: &Path,
    output: &Path,
    tmp: &Path,
    address: &str,
    limit: u8,
) -> io::Result<Command> {
    let url = public_page(address).ok_or_else(malformed)?;
    if !exe.is_absolute()
        || !output.is_absolute()
        || !tmp.is_absolute()
        || !(1..=100).contains(&limit)
    {
        return Err(malformed());
    }
    let mut c = Command::new(exe);
    c.current_dir(output)
        .env_clear()
        .env("HOME", tmp)
        .env("USERPROFILE", tmp)
        .env("APPDATA", tmp)
        .env("LOCALAPPDATA", tmp)
        .env("TEMP", tmp)
        .env("TMP", tmp)
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Neither PATH nor process-wide proxy/CA/plugin/debug environment is inherited.
        for key in ["SystemRoot", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                c.env(key, value);
            }
        }
        c.creation_flags(0x0800_0000);
    }
    match kind {
        Kind::Video => {
            // Single non-DRM progressive HTTPS format. No FFmpeg/JS/system discovery
            // is needed, no merging/captions/pipeline exec. Abort after one item.
            c.args([
                "--ignore-config",
                "--no-plugin-dirs",
                "--no-remote-components",
                "--no-js-runtimes",
                "--no-cookies",
                "--no-cookies-from-browser",
                "--no-cache-dir",
                "--no-exec",
                "--no-update",
                "--no-playlist",
                "--playlist-items",
                "1",
                "--no-overwrites",
                "--no-mtime",
                "--fixup",
                "never",
                "--socket-timeout",
                "20",
                "--proxy",
                "",
                "--windows-filenames",
                "-f",
                "b[protocol=https]",
                "-o",
                "%(title).150B [%(id).50B].%(ext)s",
            ]);
        }
        Kind::Gallery => {
            c.args([
                "--config-ignore",
                "--no-input",
                "--no-colors",
                "--windows-filenames",
                "--no-postprocessors",
                "--filter",
                "extension in ('jpg','jpeg','png','gif','webp','avif')",
                "--restrict-filenames",
                "windows+",
                "--sleep",
                "1",
                "--http-timeout",
                "20",
                "-o",
                "extractor.netrc=false",
                "-o",
                "extractor.cookies=null",
                "-o",
                "extractor.module-sources=[null]",
                "-o",
                "extractor.ytdl.enabled=false",
                "-o",
                "extractor.postprocessors=[]",
                "-o",
                "extractor.proxy-env=false",
                "-o",
                "downloader.proxy=null",
                "--range",
            ]);
            c.arg(format!("1-{limit}"));
            c.args(["--directory", "."]);
        }
    }
    c.arg("--")
        .arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(c)
}

// The supervisor must be inside the Windows Job before reaching this method. Never pass an
// arbitrary helper path from any user-facing request; the caller revalidates the receipt.
pub fn run_verified(
    kind: Kind,
    exe: &Path,
    output: &Path,
    tmp: &Path,
    address: &str,
    limit: u8,
) -> io::Result<bool> {
    if !cfg!(windows) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(command(kind, exe, output, tmp, address, limit)?
        .status()?
        .success())
}

pub struct Gate {
    child: std::process::Child,
    #[cfg(windows)]
    job: Option<win32job::Job>,
}
impl Gate {
    /// The same Rust executable's inert worker waits for the full bounded request. No helper
    /// can start before successful Job assignment and the request being handed over.
    pub fn start(payload: &[u8]) -> io::Result<Self> {
        #[cfg(not(windows))]
        {
            let _ = payload;
            Err(io::ErrorKind::Unsupported.into())
        }
        #[cfg(windows)]
        {
            use std::{
                io::Write as _,
                os::windows::{io::AsRawHandle as _, process::CommandExt as _},
            };
            let mut info = win32job::ExtendedLimitInfo::new();
            info.limit_kill_on_job_close();
            let job = win32job::Job::create_with_limit_info(&info)
                .map_err(|_| io::Error::other("owned media job not available"))?;
            let mut child = Command::new(std::env::current_exe()?)
                .arg("--fucha-owned-media-worker")
                .creation_flags(0x0800_0000)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            if job.assign_process(child.as_raw_handle() as isize).is_err() {
                // Close the gate first; no payload was sent.
                drop(child.stdin.take());
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other("owned media job could not be assigned"));
            }
            let mut gate = Self {
                child,
                job: Some(job),
            };
            gate.child
                .stdin
                .take()
                .ok_or_else(malformed)?
                .write_all(payload)?;
            Ok(gate)
        }
    }
    pub fn finished(&mut self) -> io::Result<Option<bool>> {
        Ok(self.child.try_wait()?.map(|status| status.success()))
    }
    pub fn stop(&mut self) {
        #[cfg(windows)]
        drop(self.job.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Drop for Gate {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_initial_public_plain_https_pages() {
        assert_eq!(
            public_page("https://media.example.org/a?v=1#scroll")
                .unwrap()
                .as_str(),
            "https://media.example.org/a?v=1"
        );
        for banned in [
            "http://media.example.org/a",
            "https://@localhost",
            "https://user:pass@media.example.org/",
            "https://127.0.0.1/a",
            "https://[::1]/a",
            "https://svc.internal/a",
            "https://media.example.org:1443/a",
            "https://media.example.org/a\nx",
            "https://media.example.org\\..",
            "gallery-dl:https://media.example.org/a",
        ] {
            assert!(public_page(banned).is_none(), "{banned}");
        }
    }
    #[test]
    fn flags_and_url_are_fixed_without_shell_or_inherited_secrets() {
        let base = std::env::current_dir().unwrap();
        for kind in [Kind::Video, Kind::Gallery] {
            let c = command(
                kind,
                &base.join("receipt.exe"),
                &base,
                &base,
                "https://media.example.org/x?v=a&feature=b",
                9,
            )
            .unwrap();
            let args: Vec<_> = c.get_args().map(|x| x.to_str().unwrap()).collect();
            assert_eq!(
                &args[args.len() - 2..],
                &["--", "https://media.example.org/x?v=a&feature=b"]
            );
            for k in [
                "--cookies",
                "--cookies-from-browser",
                "--exec",
                "--update",
                "--allow-unplayable-formats",
            ] {
                assert!(!args.contains(&k));
            }
            match kind {
                Kind::Video => assert!(
                    args.windows(2)
                        .any(|a| a[0] == "--proxy" && a[1].is_empty())
                ),
                Kind::Gallery => assert!(
                    args.windows(2)
                        .any(|a| a[0] == "-o" && a[1] == "extractor.proxy-env=false")
                ),
            }
            assert!(
                c.get_envs()
                    .all(|(k, _)| !k.to_string_lossy().to_ascii_lowercase().contains("proxy"))
            );
            assert_eq!(c.get_current_dir(), Some(base.as_path()));
        }
    }
}
