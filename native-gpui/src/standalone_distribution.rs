//! Native release launcher and verified update activation. Compiled only for the dedicated
//! standalone distribution; the legacy GPUI preview and acceptance binaries cannot enter here.
use crate::{owned::Owned, pair_updates as pairs, updater::Release};
use gpui::{App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, size};
use semver::Version;
use std::{
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const VERIFY: &str = "--fucha-verify-standalone-pair";
const PROBE: &str = "--fucha-probe-installed-pair";
const DEFERRED: &str = "--fucha-start-after-update";
pub const STARTUP_FLAG: &str = "--fucha-startup";
pub const BROWSER_WAKE_FLAG: &str = "--fucha-browser-wake";
const RESTORE_FILE: &str = "restore.request";

pub fn version() -> Result<Version, String> {
    option_env!("FUCHA_STANDALONE_VERSION")
        .and_then(|v| Version::parse(v).ok())
        .ok_or_else(|| "独立版构建没有有效的发布版本".to_owned())
}

fn source() -> Result<&'static str, String> {
    option_env!("FUCHA_STANDALONE_SOURCE")
        .filter(|value| pairs::hexadecimal(value, 40))
        .ok_or_else(|| "独立版构建没有有效的源码标识".to_owned())
}

fn expected(path: &Path) -> Result<pairs::Pair, String> {
    let dir = path.parent().ok_or("找不到独立版程序目录")?;
    let pair = pairs::Pair::verify_release(dir, &version()?).map_err(|e| e.to_string())?;
    if pair.manifest.source != source()? {
        return Err("独立版清单的源码标识与界面不匹配".into());
    }
    Ok(pair)
}

#[derive(Debug)]
pub enum Startup {
    AlreadyForwarded,
    Primary {
        guard: pairs::Lock,
        startup: bool,
        browser_wake: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum ExistingInstance {
    ExitSilently,
    RequestRestore,
}

fn existing_instance_action(startup_requested: bool) -> ExistingInstance {
    if startup_requested {
        ExistingInstance::ExitSilently
    } else {
        ExistingInstance::RequestRestore
    }
}

fn strip_startup_flag(args: &mut Vec<String>) -> bool {
    let before = args.len();
    args.retain(|arg| arg != STARTUP_FLAG);
    args.len() != before
}

pub fn startup(args: &mut Vec<String>) -> Result<Startup, String> {
    let current = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| e.to_string())?;
    let _expected_pair = expected(&current)?;
    if args.as_slice() == [VERIFY] {
        return Ok(Startup::AlreadyForwarded);
    }
    if args.as_slice() == [PROBE] {
        if run_probe_window() {
            return Ok(Startup::AlreadyForwarded);
        }
        return Err("新版界面未成功打开".into());
    }

    let deferred = args.as_slice() == [DEFERRED];
    if deferred {
        args.clear();
    }
    let browser_wake = !deferred && args.as_slice() == [BROWSER_WAKE_FLAG];
    if browser_wake {
        args.clear();
    }
    let startup_requested = !deferred && strip_startup_flag(args);
    let install = pairs::Install::locate(&current).map_err(|e| e.to_string())?;
    let selected = install
        .selected_for(deferred)
        .map_err(|e| e.to_string())?
        .gui();
    if current != selected {
        if deferred {
            return Err("这份待确认程序已不是选定的浮槎版本".into());
        }
        let mut command = start_command(&selected);
        if browser_wake {
            command.arg(BROWSER_WAKE_FLAG);
        } else if startup_requested {
            command.arg(STARTUP_FLAG);
        }
        command.args(args).spawn().map_err(|e| e.to_string())?;
        return Ok(Startup::AlreadyForwarded);
    }

    // This global GUI gate coordinates both the installed shortcut and any portable copy using
    // the same owned profile. Core has its own lock. Only a validated restart can wait for it.
    let product_dir = private_product_dir()?;
    let guard_path = product_dir.join("standalone-gui.lock");
    let deadline = Instant::now() + Duration::from_secs(if deferred { 15 } else { 0 });
    loop {
        match pairs::lock_file(&guard_path) {
            Ok(guard) => {
                let _ = clear_restore_request_at(&product_dir);
                return Ok(Startup::Primary {
                    guard,
                    startup: startup_requested,
                    browser_wake,
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(75));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && !deferred => {
                if existing_instance_action(startup_requested || browser_wake)
                    == ExistingInstance::RequestRestore
                    && let Err(error) = write_restore_request_at(&product_dir)
                {
                    eprintln!("Fucha could not request existing window restore: {error}");
                }
                return Ok(Startup::AlreadyForwarded);
            }
            Err(e) => return Err(format!("无法锁定浮槎独立版：{e}")),
        }
    }
}

pub fn confirm_ordinary_core_start() -> Result<(), String> {
    static CONFIRMED: OnceLock<()> = OnceLock::new();
    if CONFIRMED.get().is_some() {
        return Ok(());
    }
    let current = std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .map_err(|e| e.to_string())?;
    let install = pairs::Install::locate(&current).map_err(|e| e.to_string())?;
    install.confirm_ready(&current).map_err(|e| e.to_string())?;
    let _ = CONFIRMED.set(());
    Ok(())
}

pub fn activate(staged: &Path, release: &Release, owned: &Owned) -> Result<(), String> {
    if !crate::updater::is_supported() || cfg!(debug_assertions) {
        return Err("请在 Windows x64 独立版发布构建验证更新".into());
    }
    if pairs::release_version(&release.tag).as_ref() != Some(&release.version) {
        return Err("更新不属于浮槎独立版渠道".into());
    }
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let install = pairs::Install::locate(&current).map_err(|e| e.to_string())?;
    // Verify the staged pair before closing the user's real Core session.
    let cache = private_standalone_cache()?;
    let actual = staged.canonicalize().map_err(|e| e.to_string())?;
    let identity = actual
        .file_name()
        .and_then(|p| p.to_str())
        .and_then(|name| name.strip_prefix("verified-"))
        .and_then(|name| name.split_once('-').map(|(digest, _)| digest))
        .filter(|digest| pairs::hexadecimal(digest, 64))
        .ok_or("没有找到本次校验对应的独立版清单标识")?;
    if actual.parent() != Some(cache.as_path()) {
        return Err("只接受本次校验后放在独立版缓存中的文件".into());
    }
    let verified =
        pairs::Pair::verify_release(&actual, &release.version).map_err(|e| e.to_string())?;
    if verified.identity() != identity {
        return Err("暂存的两个程序不再匹配本次校验".into());
    }
    if !owned.shutdown() {
        return Err("内置核心没有干净退出；旧版没有改动，更新未安装".into());
    }
    let result = install.activate(
        &actual,
        &release.version,
        identity,
        |candidate| {
            // The previous GUI owns both probe processes separately; a timeout cannot leave a
            // renderer process that still owns a grandchild or a lock on the old profile.
            Owned::validate_sibling_for_update(&candidate.gui(), &candidate.manifest.source)?;
            let mut command = start_command(&candidate.gui());
            command.arg(PROBE);
            wait_probe(command.spawn()?)
        },
        |candidate| {
            // The old app keeps the single-instance lock until this update callback finishes
            // and it exits. The new ordinary GUI waits on exactly that lock, not on a timer
            // guessing whether the previous process has closed or completed a write.
            let mut command = start_command(&candidate.gui());
            command.arg(DEFERRED);
            command.spawn().map(|_| ())
        },
    );
    if let Err(error) = result {
        owned.restart_after_clean_shutdown();
        return Err(format!("独立版更新未安装：{error}"));
    }
    Ok(())
}

/// Triggered only after the permitted native request is validated and queued. Use the
/// verified installed executable, never the URL, a user-supplied command or a Run key.
#[cfg(windows)]
pub fn wake_for_browser() -> io::Result<bool> {
    let gui_lock = private_product_dir()
        .map_err(io::Error::other)?
        .join("standalone-gui.lock");
    match pairs::lock_file(&gui_lock) {
        Ok(guard) => drop(guard),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false), // already open
        Err(e) => return Err(e),
    }
    let current = std::env::current_exe()?;
    // startup() in the child revalidates the pair and routes to the selected version.
    // It also checks the actual permission and saved opt-in again before starting the core.
    // Chromium owns these pipes. Null child stdio alone still lets Windows inherit
    // the original handles; the browser then cannot observe EOF until the idle worker dies.
    // This native host handles a single offer and never needs inheritable stdio again.
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        if !handle.is_null()
            && handle != INVALID_HANDLE_VALUE
            && unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    start_command(&current).arg(BROWSER_WAKE_FLAG).spawn()?;
    Ok(true)
}

fn start_command(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    if let Some(directory) = exe.parent() {
        command.current_dir(directory);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn wait_probe(mut child: std::process::Child) -> io::Result<()> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(25) {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(io::Error::other("新版程序的窗口或 Core 配对未通过")),
            Ok(None) => thread::sleep(Duration::from_millis(60)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(io::ErrorKind::TimedOut.into())
}

fn write_restore_request_at(dir: &Path) -> io::Result<()> {
    let path = dir.join(RESTORE_FILE);
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => {
            file.write_all(b"restore\n")?;
            file.flush()
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

fn take_restore_request_at(dir: &Path) -> io::Result<bool> {
    match fs::remove_file(dir.join(RESTORE_FILE)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn clear_restore_request_at(dir: &Path) -> io::Result<()> {
    match fs::remove_file(dir.join(RESTORE_FILE)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg_attr(
    not(all(target_os = "windows", feature = "standalone-distribution")),
    allow(dead_code)
)]
pub fn take_restore_request() -> bool {
    let Ok(dir) = private_product_dir() else {
        return false;
    };
    take_restore_request_at(&dir).unwrap_or(false)
}

#[cfg_attr(
    not(all(target_os = "windows", feature = "standalone-distribution")),
    allow(dead_code)
)]
pub fn clear_restore_request() -> Result<(), String> {
    let base = dirs::data_local_dir().ok_or("找不到当前用户的本地数据目录")?;
    let product = base.join("Fucha");
    match fs::symlink_metadata(&product) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
        Ok(_) => {}
    }
    let product = private_product_dir()?;
    clear_restore_request_at(&product).map_err(|error| error.to_string())
}

fn private_product_dir() -> Result<PathBuf, String> {
    let base = dirs::data_local_dir()
        .ok_or("找不到当前用户的本地数据目录")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !base.is_absolute() {
        return Err("当前用户的本地数据目录不是绝对路径".into());
    }
    own_dir(&base, "Fucha")
}

pub fn private_standalone_cache() -> Result<PathBuf, String> {
    own_dir(&private_product_dir()?, "standalone-update-cache-v1")
}

fn own_dir(parent: &Path, name: &str) -> Result<PathBuf, String> {
    let path = parent.join(name);
    #[allow(unused_mut)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.to_string()),
    }
    let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("独立版数据目录不是普通目录".into());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 {
            return Err("独立版数据目录必须是每用户私有".into());
        }
    }
    if !meta.is_dir()
        || meta.file_type().is_symlink()
        || path.canonicalize().map_err(|e| e.to_string())? != path
    {
        return Err("独立版数据目录不能使用重解析点或链接".into());
    }
    Ok(path)
}

struct ProbeView(Arc<AtomicBool>);
impl Render for ProbeView {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let drawn = self.0.clone();
        window.on_next_frame(move |window, cx| {
            drawn.store(true, Ordering::Release);
            window.remove_window();
            cx.quit();
        });
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child("正在验证新版浮槎…")
    }
}

fn run_probe_window() -> bool {
    let drawn = Arc::new(AtomicBool::new(false));
    let checkpoint = drawn.clone();
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(320.), px(140.)), cx);
        let open = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |_, cx| cx.new(|_| ProbeView(checkpoint)),
        );
        cx.spawn(async move |cx| {
            let result = open.await;
            cx.update(|cx| {
                if result.is_err() {
                    cx.quit();
                } else {
                    cx.activate(true);
                }
            });
        })
        .detach();
    });
    drawn.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_flag_is_stripped_before_mode_parsing() {
        let mut args = vec![STARTUP_FLAG.to_owned()];
        assert!(strip_startup_flag(&mut args));
        assert!(args.is_empty());

        let mut mixed = vec![STARTUP_FLAG.to_owned(), "--offline".to_owned()];
        assert!(strip_startup_flag(&mut mixed));
        assert_eq!(mixed, ["--offline"]);

        let mut plain = vec!["--owned-dev".to_owned()];
        assert!(!strip_startup_flag(&mut plain));
        assert_eq!(plain, ["--owned-dev"]);
    }

    #[test]
    fn startup_second_launch_exits_silently_while_normal_launch_requests_restore() {
        assert_eq!(
            existing_instance_action(true),
            ExistingInstance::ExitSilently
        );
        assert_eq!(
            existing_instance_action(false),
            ExistingInstance::RequestRestore
        );
    }

    #[test]
    fn restore_request_marker_is_idempotent_and_consumed_once() {
        let temp = tempfile::tempdir().unwrap();
        assert!(!take_restore_request_at(temp.path()).unwrap());
        write_restore_request_at(temp.path()).unwrap();
        write_restore_request_at(temp.path()).unwrap();
        assert!(take_restore_request_at(temp.path()).unwrap());
        assert!(!take_restore_request_at(temp.path()).unwrap());
        clear_restore_request_at(temp.path()).unwrap();
    }

    #[test]
    fn restore_request_can_be_cleared_after_writing() {
        let temp = tempfile::tempdir().unwrap();
        write_restore_request_at(temp.path()).unwrap();
        clear_restore_request_at(temp.path()).unwrap();
        assert!(!temp.path().join(RESTORE_FILE).exists());
        clear_restore_request_at(temp.path()).unwrap();
    }
}
