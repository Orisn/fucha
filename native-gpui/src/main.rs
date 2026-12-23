#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
mod autostart;
#[cfg(feature = "edge-handoff")]
mod browser_integration;
mod chrome;
mod connection;
mod demo;
mod desktop;
#[cfg(feature = "edge-handoff")]
mod edge_inbox;
mod ipc;
mod model;
mod owned;
#[cfg(any(feature = "standalone-distribution", test))]
mod pair_updates;
mod settings;
#[cfg(feature = "standalone-distribution")]
mod standalone_distribution;
#[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
mod tray;
mod ui;
mod updater;
#[cfg(feature = "edge-handoff")]
mod win_registry;

use gpui::{Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::{Root, Theme, ThemeMode};
use model::Mode;
use settings::Preferences;
use ui::Dashboard;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(feature = "edge-handoff")]
    {
        // Chromium launches the registered native host with the extension origin as argv[1].
        // Handle it before GUI single-instance locking so host processes never collide with the
        // running desktop window or its owned core.
        if edge_inbox::is_native_host_invocation(&args) {
            match edge_inbox::run_native_host(&args) {
                Ok(()) => std::process::exit(0),
                Err(error) => {
                    eprintln!("Fucha browser native host failed: {error}");
                    std::process::exit(1);
                }
            }
        }
        if args.as_slice() == [browser_integration::UNINSTALL_FLAG] {
            let mut errors = Vec::new();
            if let Err(error) = browser_integration::uninstall_cleanup() {
                errors.push(error);
            }
            #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
            {
                if let Err(error) = autostart::uninstall_cleanup() {
                    errors.push(error);
                }
                if let Err(error) = standalone_distribution::clear_restore_request() {
                    errors.push(error);
                }
            }
            if errors.is_empty() {
                std::process::exit(0);
            }
            eprintln!("Fucha uninstall cleanup failed: {}", errors.join("；"));
            std::process::exit(1);
        }
    }
    #[cfg(feature = "standalone-distribution")]
    let (args, _standalone_instance, startup_requested, browser_wake) = {
        let mut args = args;
        let action = standalone_distribution::startup(&mut args).unwrap_or_else(|hint| {
            eprintln!("{hint}");
            std::process::exit(2)
        });
        match action {
            standalone_distribution::Startup::AlreadyForwarded => return,
            standalone_distribution::Startup::Primary {
                guard,
                startup,
                browser_wake,
            } => (args, guard, startup, browser_wake),
        }
    };
    #[cfg(not(feature = "standalone-distribution"))]
    let (startup_requested, browser_wake) = (false, false);
    let mode = Mode::parse(&args).unwrap_or_else(|hint| {
        eprintln!("{hint}");
        std::process::exit(2);
    });
    if mode != Mode::Owned && !cfg!(feature = "standalone") {
        updater::cleanup_after_update();
    }
    #[allow(unused_mut)]
    let (prefs, mut notice) = match mode {
        _ if mode == Mode::Owned || cfg!(feature = "standalone-distribution") => {
            match Preferences::load_owned() {
                Ok(prefs) => (prefs, String::new()),
                Err(error) => (
                    Preferences {
                        auto_update: false,
                        ..Default::default()
                    },
                    error,
                ),
            }
        }
        Mode::Live => match Preferences::load() {
            Ok(prefs) => (prefs, String::new()),
            Err(error) => (Preferences::default(), error),
        },
        _ => (
            Preferences {
                auto_update: Preferences::load_auto_update(),
                ..Default::default()
            },
            String::new(),
        ),
    };
    #[cfg(all(windows, feature = "standalone-distribution"))]
    {
        if browser_wake
            && (!prefs.browser_wake_allowed()
                || !edge_inbox::Inbox::user().is_ok_and(|i| i.has_requests().unwrap_or(false)))
        {
            return;
        }
        // No registration changes during wake. On an ordinary launch, replace only our
        // own payload/manifest so an in-app update from the old stable bootstrap works.
        if mode == Mode::Owned
            && prefs.browser_takeover
            && !browser_wake
            && let Err(e) = browser_integration::refresh_owned_installation()
        {
            notice = format!("浏览器组件未更新：{e}");
        }
    }
    gpui_platform::application()
        .with_assets(gpui_kit_assets::AllAssets)
        .run(move |cx| {
            gpui_component::init(cx);
            ui::init(cx);
            gpui_component::set_locale("zh-CN");
            if prefs.dark {
                Theme::change(ThemeMode::Dark, None, cx);
            }
            let desktop = std::sync::Arc::new(desktop::DesktopState::default());
            #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
            let tray_ready = if mode == Mode::Owned {
                match tray::install() {
                    Ok(()) => {
                        desktop.set_tray_available(true);
                        true
                    }
                    Err(error) => {
                        eprintln!("Fucha tray unavailable: {error}");
                        false
                    }
                }
            } else {
                false
            };
            #[cfg(not(all(target_os = "windows", feature = "standalone-distribution")))]
            let tray_ready = false;
            // A browser offer must never bring a window to the foreground. If no tray
            // is available, fall back instead of creating an invisible, uncontrollable session.
            if browser_wake && !tray_ready {
                cx.quit();
                return;
            }
            let hide_on_start = browser_wake || (startup_requested && tray_ready);
            desktop.set_browser_only(browser_wake);
            desktop.set_background_keep_alive(prefs.background_keep_alive);
            desktop.set_hidden(hide_on_start);
            #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
            cx.on_app_quit(|_| {
                tray::shutdown();
                async {}
            })
            .detach();
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1120.), px(744.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(900.), px(560.))),
                    show: !hide_on_start,
                    focus: !hide_on_start,
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title("浮槎  ·  The Star Raft");
                    let view = cx
                        .new(|cx| Dashboard::new(mode, prefs, notice, desktop.clone(), window, cx));
                    if !hide_on_start {
                        cx.activate(true);
                    }
                    cx.new(|cx| Root::new(view, window, cx))
                },
            )
            .detach_and_log_err(cx);
        });
}
