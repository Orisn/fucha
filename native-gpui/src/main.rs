#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod chrome;
mod connection;
mod demo;
mod ipc;
mod model;
mod settings;
mod ui;
mod updater;

use gpui::{Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::{Root, Theme, ThemeMode};
use model::Mode;
use settings::Preferences;
use ui::Dashboard;

fn main() {
    updater::cleanup_after_update();
    let mode = Mode::parse(&std::env::args().skip(1).collect::<Vec<_>>()).unwrap_or_else(|hint| {
        eprintln!("{hint}");
        std::process::exit(2);
    });
    let (prefs, notice) = match mode {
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
