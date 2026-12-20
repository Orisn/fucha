#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(feature = "edge-handoff")]
mod browser_integration;
mod chrome;
mod connection;
mod demo;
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
            match browser_integration::uninstall_cleanup() {
                Ok(()) => std::process::exit(0),
                Err(error) => {
                    eprintln!("Fucha uninstall cleanup failed: {error}");
                    std::process::exit(1);
                }
            }
        }
    }
    #[cfg(feature = "standalone-distribution")]
    let args_and_guard = {
        let mut args = args;
        let action = standalone_distribution::startup(&mut args).unwrap_or_else(|hint| {
            eprintln!("{hint}");
            std::process::exit(2)
        });
        match action {
            standalone_distribution::Startup::AlreadyForwarded => return,
            standalone_distribution::Startup::Primary(guard) => (args, guard),
        }
    };
    #[cfg(feature = "standalone-distribution")]
    let (args, _standalone_instance) = args_and_guard;
    let mode = Mode::parse(&args).unwrap_or_else(|hint| {
        eprintln!("{hint}");
        std::process::exit(2);
    });
    if mode != Mode::Owned && !cfg!(feature = "standalone") {
        updater::cleanup_after_update();
    }
    let (prefs, notice) = match mode {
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
    gpui_platform::application()
        .with_assets(gpui_kit_assets::AllAssets)
        .run(move |cx| {
            gpui_component::init(cx);
            ui::init(cx);
            gpui_component::set_locale("zh-CN");
            if prefs.dark {
                Theme::change(ThemeMode::Dark, None, cx);
            }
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
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title("浮槎  ·  The Star Raft");
                    let view = cx.new(|cx| Dashboard::new(mode, prefs, notice, window, cx));
                    cx.activate(true);
                    cx.new(|cx| Root::new(view, window, cx))
                },
            )
            .detach_and_log_err(cx);
        });
}
