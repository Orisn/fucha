//! Native release launcher and verified update activation. Compiled only for the dedicated
//! standalone distribution; the legacy GPUI preview and acceptance binaries cannot enter here.
use crate::{owned::Owned, pair_updates as pairs, updater::Release};
use gpui::{App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, size};
use semver::Version;
use std::{
    fs, io,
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
    Primary(pairs::Lock),
}

pub fn startup(args: &mut Vec<String>) -> Result<Startup, String> {
    let current = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| e.to_string())?;
    let _expected_pair = expected(&current)?;
    if args.as_slice() == [VERIFY] {
        return Ok(Startup::AlreadyForwarded);
    }
    #[cfg(feature = "standalone-rehearsal")]
    if args.as_slice() == [PROBE, crate::update_rehearsal::PROBE_REJECT] {
        crate::update_rehearsal::candidate_action(
            &_expected_pair,
            crate::update_rehearsal::PROBE_REJECT,
        )?;
        return Err("rehearsal candidate deliberately refused after real Core probe".into());
    }
    if args.as_slice() == [PROBE] {
        if run_probe_window() {
            return Ok(Startup::AlreadyForwarded);
        }
        return Err("新版界面未成功打开".into());
    }

    #[cfg(feature = "standalone-rehearsal")]
    let early_exit = args.as_slice() == [DEFERRED, crate::update_rehearsal::EXIT_EARLY];
    #[cfg(not(feature = "standalone-rehearsal"))]
    let early_exit = false;
    let deferred = args.as_slice() == [DEFERRED] || early_exit;
    if deferred {
        args.clear();
    }
    let install = pairs::Install::locate(&current).map_err(|e| e.to_string())?;
    let selected = install
        .selected_for(deferred)
        .map_err(|e| e.to_string())?
        .gui();
    if current != selected {
        if deferred {
            return Err("这份待确认程序已不是选定的浮槎版本".into());
        }
        start_command(&selected)
            .args(args)
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(Startup::AlreadyForwarded);
    }

    // This global GUI gate coordinates both the installed shortcut and any portable copy using
    // the same owned profile. Core has its own lock. Only a validated restart can wait for it.
    let guard_path = private_product_dir()?.join("standalone-gui.lock");
    let deadline = Instant::now() + Duration::from_secs(if deferred { 15 } else { 0 });
    loop {
        match pairs::lock_file(&guard_path) {
            Ok(guard) => {
                #[cfg(feature = "standalone-rehearsal")]
                if early_exit {
                    crate::update_rehearsal::candidate_action(
                        &_expected_pair,
                        crate::update_rehearsal::EXIT_EARLY,
                    )?;
                    return Err(
                        "rehearsal candidate deliberately stopped before ordinary Core handshake"
                            .into(),
                    );
                }
                return Ok(Startup::Primary(guard));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(75));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && !deferred => {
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
            #[cfg(feature = "standalone-rehearsal")]
            crate::update_rehearsal::prepare_probe(&mut command);
            wait_probe(command.spawn()?)
        },
        |candidate| {
            // The old app keeps the single-instance lock until this update callback finishes
            // and it exits. The new ordinary GUI waits on exactly that lock, not on a timer
            // guessing whether the previous process has closed or completed a write.
            let mut command = start_command(&candidate.gui());
            command.arg(DEFERRED);
            #[cfg(feature = "standalone-rehearsal")]
            crate::update_rehearsal::prepare_launch(&mut command);
            command.spawn().map(|_| ())
        },
    );
    if let Err(error) = result {
        owned.restart_after_clean_shutdown();
        return Err(format!("独立版更新未安装：{error}"));
    }
    Ok(())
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
