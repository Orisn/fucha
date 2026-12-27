use crate::{
    chrome,
    connection::{BrowserHistory, Control, EdgeHistory, Issue, Probe},
    demo,
    model::*,
    owned::{
        ArchiveState, LocationTarget, MagnetReview, MediaAdd, MediaKind, MediaTool,
        MediaToolsStatus, OWNED_FIRST_NON_FILE, Owned, ProxyMode, QueueMove, QueuePlan, RssRule,
        RssState, TorrentAdd, TorrentPreview, TorrentSelection, TransferSettings,
    },
    settings::Preferences,
    updater::{self, UpdateState},
};
use gpui::{
    App, Div, Entity, FocusHandle, Focusable as _, FontWeight, PathPromptOptions, ScrollStrategy,
    UniformListScrollHandle, Window, div, prelude::*, px, rgb, svg, uniform_list,
};
use gpui_component::{
    ActiveTheme, Disableable, Selectable, Sizable, Theme, ThemeMode,
    button::{Button as KitButton, ButtonCustomVariant, ButtonVariants},
    input::{Input, InputEvent, InputState},
};
use gpui_kit_assets::IconName;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
enum Page {
    #[default]
    List,
    Add,
    Torrent,
    Media,
    Rss,
    Archive(u64, String),
    QueueOrder(String),
    Settings,
    Confirm {
        action: Action,
        ids: Vec<u64>,
        title: String,
        detail: String,
    },
}

pub struct Dashboard {
    mode: Mode,
    page: Page,
    torrent_draft: Option<torrent::Draft>,
    torrent_loading: bool,
    torrent_magnet_pending: bool,
    torrent_magnet_nonce: u64,
    torrent_magnet_input: Entity<InputState>,
    #[cfg(feature = "edge-handoff")]
    draft_browser_takeover: bool,
    #[cfg(feature = "edge-handoff")]
    draft_browser_wake: bool,
    #[cfg(all(windows, feature = "standalone-distribution"))]
    browser_last_active: Instant,
    #[cfg(feature = "edge-handoff")]
    browser_note: String,
    #[cfg(feature = "edge-handoff")]
    browser_polling: bool,
    #[cfg(feature = "edge-handoff")]
    browser_heartbeat: bool,
    #[cfg(feature = "edge-handoff")]
    browser_heartbeat_at: Option<Instant>,
    panel_focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    closing: bool,
    panel_epoch: usize,
    draft_reduce_motion: bool,
    draft_auto_update: bool,
    draft_background_keep_alive: bool,
    draft_startup: bool,
    desktop: Arc<crate::desktop::DesktopState>,
    #[cfg_attr(
        not(all(target_os = "windows", feature = "standalone-distribution")),
        allow(dead_code)
    )]
    window_handle: gpui::AnyWindowHandle,
    transfer_draft: Option<TransferSettings>,
    transfer_busy: bool,
    transfer_note: String,
    media_status: Option<MediaToolsStatus>,
    media_kind: MediaKind,
    media_limit: u8,
    rss: Option<RssState>,
    archive: Option<ArchiveState>,
    archive_busy: bool,
    rss_selected: Option<u64>,
    rss_loading: bool,
    rss_url: Entity<InputState>,
    rss_include: Entity<InputState>,
    rss_exclude: Entity<InputState>,
    rss_episodes: Entity<InputState>,
    rss_regex: bool,
    queue_plan_draft: Option<QueuePlan>,
    queue_plan_start: Entity<InputState>,
    queue_plan_stop: Entity<InputState>,
    media_busy: bool,
    media_note: String,
    transfer_connections: Entity<InputState>,
    transfer_queue: Entity<InputState>,
    transfer_speed: Entity<InputState>,
    transfer_proxy: Entity<InputState>,
    list: List,
    filter: Filter,
    scroll: UniformListScrollHandle,
    search: Entity<InputState>,
    url: Entity<InputState>,
    name: Entity<InputState>,
    directory: Entity<InputState>,
    category: Option<String>,
    later: bool,
    prefs: Preferences,
    browser_history: BrowserHistory,
    arrivals: Arrivals,
    next_id: u64,
    endpoint: Option<Arc<Control>>,
    owned: Option<Arc<Owned>>,
    issue: Option<Issue>,
    status: String,
    polling: bool,
    submitting: bool,
    revision: u64,
    update: UpdateState,
    applying_update: Arc<std::sync::atomic::AtomicBool>,
}

fn row() -> Div {
    div().flex().items_center()
}
fn col() -> Div {
    div().flex().flex_col()
}
fn hint(text: impl Into<String>, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}
fn marine_primary(button: Button, enabled: bool, cx: &App) -> Button {
    button
        .custom(
            ButtonCustomVariant::new(cx)
                .color(rgb(0x203b5a).into())
                .foreground(rgb(0xffffff).into())
                .hover(rgb(0x2d4e73).into())
                .active(rgb(0x162c45).into()),
        )
        .when(enabled, |b| b.bg(rgb(0x203b5a)))
}
fn quiet_input(
    field: &Entity<InputState>,
    label: &'static str,
    disabled: bool,
    window: &Window,
    cx: &App,
) -> motion::Field {
    let focused = !disabled && field.read(cx).focus_handle(cx).is_focused(window);
    motion::Field::new(field, label, disabled, focused)
}

fn preview_theme(mode: ThemeMode, window: &mut Window, cx: &mut App) {
    Theme::change(mode, Some(window), cx);
    motion::configure(cx);
    chrome::sync(window, cx.theme().is_dark());
}
fn set(field: &Entity<InputState>, text: &str, window: &mut Window, cx: &mut App) {
    field.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx))
}
fn value(field: &Entity<InputState>, cx: &App) -> String {
    field.read(cx).value().trim().to_owned()
}

impl Dashboard {
    pub fn new(
        mode: Mode,
        prefs: Preferences,
        status: String,
        desktop: Arc<crate::desktop::DesktopState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let window_handle = window.window_handle();
        desktop.set_background_keep_alive(prefs.background_keep_alive);
        let mut input = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let search = input("搜索文件或地址");
        let url = input("https://…  或 magnet:?xt=…");
        let torrent_magnet_input = input("magnet:?xt=urn:btih:…");
        let name = input("留空则自动获取文件名");
        let directory = input("留空则使用默认下载目录");
        let transfer_connections = input("1–32");
        let transfer_queue = input("1–16");
        let transfer_speed = input("0 表示不限速");
        let transfer_proxy = input("http://代理地址:端口");
        let rss_url = input("https://…/feed.xml");
        let rss_include = input("留空则不限");
        let rss_exclude = input("留空则不限");
        let rss_episodes = input("例如 1x1-8");
        let queue_plan_start = input("例：22:00");
        let queue_plan_stop = input("可留空");
        cx.subscribe(&search, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.top();
                cx.notify();
            }
        })
        .detach();
        for field in [
            &search,
            &url,
            &name,
            &directory,
            &transfer_connections,
            &transfer_queue,
            &transfer_speed,
            &transfer_proxy,
            &rss_url,
            &rss_include,
            &rss_exclude,
            &rss_episodes,
            &queue_plan_start,
            &queue_plan_stop,
        ] {
            cx.subscribe(field, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Focus | InputEvent::Blur) {
                    cx.notify();
                }
            })
            .detach();
        }
        let list = if mode == Mode::Demo {
            demo::fixture()
        } else {
            List::default()
        };
        let next_id = list.downloads.iter().map(|d| d.id).max().unwrap_or(0) + 1;
        let mut view = Self {
            mode,
            page: Page::List,
            torrent_draft: None,
            torrent_loading: false,
            torrent_magnet_pending: false,
            torrent_magnet_nonce: 0,
            torrent_magnet_input,
            #[cfg(feature = "edge-handoff")]
            draft_browser_takeover: prefs.browser_takeover,
            #[cfg(feature = "edge-handoff")]
            draft_browser_wake: prefs.browser_wake_on_download,
            #[cfg(all(windows, feature = "standalone-distribution"))]
            browser_last_active: Instant::now(),
            #[cfg(feature = "edge-handoff")]
            browser_note: String::new(),
            #[cfg(feature = "edge-handoff")]
            browser_polling: false,
            #[cfg(feature = "edge-handoff")]
            browser_heartbeat: false,
            #[cfg(feature = "edge-handoff")]
            browser_heartbeat_at: None,
            panel_focus: cx.focus_handle(),
            previous_focus: None,
            closing: false,
            panel_epoch: 0,
            draft_reduce_motion: prefs.reduced_motion,
            draft_auto_update: prefs.auto_update,
            draft_background_keep_alive: prefs.background_keep_alive,
            draft_startup: prefs.startup,
            desktop,
            window_handle,
            transfer_draft: None,
            transfer_busy: false,
            transfer_note: String::new(),
            media_status: None,
            media_kind: MediaKind::Video,
            media_limit: 20,
            rss: None,
            archive: None,
            archive_busy: false,
            rss_selected: None,
            rss_loading: false,
            rss_url,
            rss_include,
            rss_exclude,
            rss_episodes,
            rss_regex: false,
            queue_plan_draft: None,
            queue_plan_start,
            queue_plan_stop,
            media_busy: false,
            media_note: String::new(),
            transfer_connections,
            transfer_queue,
            transfer_speed,
            transfer_proxy,
            list,
            filter: Filter::All,
            scroll: UniformListScrollHandle::default(),
            search,
            url,
            name,
            directory,
            category: None,
            later: false,
            prefs,
            browser_history: BrowserHistory::default(),
            arrivals: Arrivals::default(),
            next_id,
            endpoint: None,
            // UI tests inject a deterministic channel and never launch the test harness as a core.
            owned: (mode == Mode::Owned && !cfg!(test)).then(Owned::background),
            issue: None,
            status,
            polling: false,
            submitting: false,
            revision: 0,
            update: UpdateState::Idle,
            applying_update: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        if let Some(owned) = view.owned.clone() {
            // GPUI's app-quit callback only has 200 ms. Delay the native close until the
            // bounded companion shutdown has finished instead of killing a file flush.
            #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
            {
                let updating = view.applying_update.clone();
                let desktop = view.desktop.clone();
                window.on_window_should_close(cx, move |window, cx| {
                    let updating_now = updating.load(std::sync::atomic::Ordering::Acquire);
                    match desktop.close_action(updating_now) {
                        crate::desktop::CloseAction::Suppress => false,
                        crate::desktop::CloseAction::HideToTray => {
                            if crate::desktop::hide_window(window) {
                                desktop.set_hidden(true);
                                return false;
                            }
                            if !desktop.begin_shutdown() {
                                return false;
                            }
                            let handle = window.window_handle();
                            let owned = owned.clone();
                            let stop = cx
                                .background_executor()
                                .spawn(async move { owned.shutdown() });
                            cx.spawn(async move |cx| {
                                let _ = stop.await;
                                cx.update(|cx| {
                                    let _ =
                                        handle.update(cx, |_, window, _| window.remove_window());
                                });
                            })
                            .detach();
                            false
                        }
                        crate::desktop::CloseAction::ShutdownAndExit => {
                            if !desktop.begin_shutdown() {
                                return false;
                            }
                            let handle = window.window_handle();
                            let owned = owned.clone();
                            let stop = cx
                                .background_executor()
                                .spawn(async move { owned.shutdown() });
                            cx.spawn(async move |cx| {
                                let _ = stop.await;
                                cx.update(|cx| {
                                    let _ =
                                        handle.update(cx, |_, window, _| window.remove_window());
                                });
                            })
                            .detach();
                            false
                        }
                    }
                });
            }
            #[cfg(not(all(target_os = "windows", feature = "standalone-distribution")))]
            {
                let waiting = std::cell::Cell::new(false);
                let updating = view.applying_update.clone();
                window.on_window_should_close(cx, move |window, cx| {
                    if updating.load(std::sync::atomic::Ordering::Acquire) || waiting.replace(true)
                    {
                        return false;
                    }
                    let handle = window.window_handle();
                    let owned = owned.clone();
                    let stop = cx
                        .background_executor()
                        .spawn(async move { owned.shutdown() });
                    cx.spawn(async move |cx| {
                        let _ = stop.await;
                        cx.update(|cx| {
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                        });
                    })
                    .detach();
                    false
                });
            }
        }
        motion::preference(view.prefs.reduced_motion, cx);
        chrome::sync(window, cx.theme().is_dark());
        #[cfg(target_os = "windows")]
        {
            cx.observe_window_activation(window, |v, window, cx| {
                motion::preference(v.motion_override(), cx);
                chrome::sync(window, cx.theme().is_dark())
            })
            .detach();
            cx.observe_window_appearance(window, |v, window, cx| {
                motion::preference(v.motion_override(), cx);
                chrome::sync(window, cx.theme().is_dark())
            })
            .detach();
        }
        view.refresh(cx);
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if weak.update(cx, |view, cx| view.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        if view.updates_supported() && !view.desktop.is_browser_only() && !cfg!(test) {
            cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                if weak
                    .update(cx, |view, cx| view.maybe_auto_check(cx))
                    .is_err()
                {
                    return;
                }
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(24 * 60 * 60))
                        .await;
                    if weak
                        .update(cx, |view, cx| view.maybe_auto_check(cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        #[cfg(feature = "edge-handoff")]
        if view.mode == Mode::Owned && !cfg!(test) {
            cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                    if weak
                        .update(cx, |view, cx| view.tick_browser_handoff(cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
        if view.mode == Mode::Owned && !cfg!(test) {
            cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                    if weak.update(cx, |view, cx| view.tick_desktop(cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        view
    }
    fn tick(&mut self, cx: &mut Context<Self>) {
        match self.mode {
            Mode::Demo if self.list.speed > 0 => {
                demo::tick(&mut self.list);
                cx.notify();
            }
            Mode::Live | Mode::Owned => self.refresh(cx),
            _ => {}
        }
    }
    fn top(&self) {
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }
    fn ready(&self) -> bool {
        !self.submitting
            && !self.closing
            && (self.mode == Mode::Demo || (self.endpoint.is_some() && self.issue.is_none()))
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.mode, Mode::Live | Mode::Owned) || self.polling || self.submitting {
            return;
        }
        self.polling = true;
        // The stable dashboard keeps its refresh button interactive; connection
        // diagnostics and explicit retries repaint their temporary busy state.
        if self.endpoint.is_none() {
            cx.notify();
        }
        let revision = self.revision;
        let mode = self.mode;
        let owned = self.owned.clone();
        let task = cx.background_spawn(async move {
            match mode {
                Mode::Owned => match owned {
                    Some(client) => {
                        let probe = Probe::owned(client);
                        #[cfg(feature = "standalone-distribution")]
                        if probe.result.is_ok()
                            && crate::standalone_distribution::confirm_ordinary_core_start()
                                .is_err()
                        {
                            return Probe {
                                result: Err(Issue::OwnedUnavailable),
                                history: BrowserHistory::default(),
                            };
                        }
                        probe
                    }
                    None => Probe {
                        result: Err(Issue::OwnedUnavailable),
                        history: BrowserHistory::default(),
                    },
                },
                _ => Probe::check(),
            }
        });
        cx.spawn(async move |weak, cx| {
            let probe = task.await;
            let _ = weak.update(cx, |view, cx| {
                view.polling = false;
                // A refresh that began before a mutation cannot replace newer state.
                if revision != view.revision {
                    view.refresh(cx);
                    return;
                }
                if view.apply_probe(probe) || view.endpoint.is_none() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_probe(&mut self, probe: Probe) -> bool {
        let history_changed = self.browser_history != probe.history;
        self.browser_history = probe.history;
        match probe.result {
            Ok((endpoint, list)) => {
                let same_core = self.endpoint.as_deref() == Some(&endpoint);
                if self.endpoint.is_some() && !same_core {
                    if matches!(self.page, Page::Confirm { .. }) {
                        self.reset_panel();
                    }
                    self.status = "本机核心已切换，请重新核对任务".into();
                    self.filter = Filter::All;
                    self.top();
                }
                let issue_cleared = self.issue.take().is_some();
                let list_changed = self.list != list;
                if list_changed || !same_core {
                    if !same_core
                        || !self
                            .list
                            .downloads
                            .iter()
                            .map(|d| d.id)
                            .eq(list.downloads.iter().map(|d| d.id))
                    {
                        self.arrivals.observe(&self.list, &list, same_core);
                    }
                    self.list = list;
                }
                if !same_core {
                    self.endpoint = Some(Arc::new(endpoint));
                }
                history_changed || list_changed || issue_cleared || !same_core
            }
            Err(issue) => {
                let changed = self.issue != Some(issue);
                self.issue = Some(issue);
                history_changed || changed
            }
        }
    }

    fn execute(&mut self, cmd: Command, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        if self.mode == Mode::Demo {
            let result = demo::apply(&mut self.list, &mut self.next_id, &cmd);
            self.finish(result, cx);
        } else if let Some(ep) = self.endpoint.clone() {
            self.submitting = true;
            self.revision += 1;
            self.status = "正在提交…".into();
            cx.notify();
            let task = cx.background_spawn(async move { ep.send(&cmd) });
            cx.spawn(async move |weak, cx| {
                let result = task.await;
                let _ = weak.update(cx, |view, cx| view.finish(result, cx));
            })
            .detach();
        }
    }
    fn finish(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        self.submitting = false;
        match result {
            Ok(message) => {
                if matches!(self.page, Page::Add | Page::Torrent | Page::Media) {
                    self.filter = Filter::All;
                    self.top();
                }
                self.status = message;
                self.close_panel(cx);
            }
            Err(e) => self.status = e,
        }
        self.refresh(cx);
        cx.notify();
    }
    #[cfg(feature = "edge-handoff")]
    fn tick_browser_handoff(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Owned {
            return;
        }
        let Ok(inbox) = crate::edge_inbox::Inbox::user() else {
            self.browser_heartbeat = false;
            return;
        };
        let enabled = self.prefs.browser_takeover;
        if enabled {
            let now = Instant::now();
            if self
                .browser_heartbeat_at
                .is_none_or(|at| now.duration_since(at) >= Duration::from_millis(500))
                && inbox.touch_heartbeat().is_ok()
            {
                self.browser_heartbeat = true;
                self.browser_heartbeat_at = Some(now);
            }
        } else if self.browser_heartbeat {
            inbox.clear_heartbeat();
            self.browser_heartbeat = false;
            self.browser_heartbeat_at = None;
        }
        // Do not consume the offer before the verified core handshake or while quitting.
        if self.desktop.shutdown_started()
            || self.desktop.exit_requested()
            || (enabled && self.endpoint.is_none())
            || self.browser_polling
            || !inbox.has_requests().unwrap_or(false)
        {
            return;
        }
        #[cfg(all(windows, feature = "standalone-distribution"))]
        {
            self.browser_last_active = Instant::now();
        }
        self.browser_polling = true;
        let control = self.endpoint.clone();
        let task = cx.background_spawn(async move {
            let mut results = Vec::new();
            for _ in 0..8 {
                let Some((request, outcome)) = inbox
                    .service_one(|request| {
                        if !enabled {
                            return crate::edge_inbox::Outcome::Unavailable;
                        }
                        let Some(crate::connection::Control::Owned(control)) = control.as_deref()
                        else {
                            return crate::edge_inbox::Outcome::Unavailable;
                        };
                        let Ok(add) = crate::browser_integration::browser_add(request) else {
                            return crate::edge_inbox::Outcome::Refused;
                        };
                        let Ok(settings) = control.transfer_settings(None) else {
                            return crate::edge_inbox::Outcome::Unavailable;
                        };
                        if !crate::browser_integration::public_file_metadata(
                            &add.url,
                            &settings.proxy,
                        ) {
                            return crate::edge_inbox::Outcome::Refused;
                        }
                        match control.send(&Command::Add(add)) {
                            Ok(_) => crate::edge_inbox::Outcome::Accepted,
                            Err(_) => crate::edge_inbox::Outcome::Refused,
                        }
                    })
                    .ok()
                    .flatten()
                else {
                    break;
                };
                results.push((request.map(|r| r.filename), outcome));
            }
            results
        });
        cx.spawn(async move |weak, cx| {
            let results = task.await;
            let _ = weak.update(cx, |view, cx| {
                view.browser_polling = false;
                let accepted_count = results
                    .iter()
                    .filter(|(_, outcome)| *outcome == crate::edge_inbox::Outcome::Accepted)
                    .count();
                let accepted: Vec<_> = results
                    .iter()
                    .filter(|(_, outcome)| *outcome == crate::edge_inbox::Outcome::Accepted)
                    .filter_map(|(name, _)| name.clone())
                    .filter(|name| !name.is_empty())
                    .collect();
                let refused = results
                    .iter()
                    .filter(|(_, outcome)| *outcome == crate::edge_inbox::Outcome::Refused)
                    .count();
                if matches!(view.page, Page::List) {
                    if accepted_count > 0 {
                        view.status = if accepted.is_empty() {
                            "已从浏览器接管下载".into()
                        } else {
                            format!("已从浏览器接管下载：{}", accepted.join("、"))
                        };
                    } else if refused > 0 {
                        view.status = "核心未接收浏览器下载，浏览器将继续下载".into();
                    }
                }
                if accepted_count > 0 {
                    view.refresh(cx);
                } else if !results.is_empty() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    #[cfg(feature = "edge-handoff")]
    fn apply_browser_preference(&self, enabled: bool) -> Result<(), String> {
        let paths = crate::browser_integration::Paths::runtime()?;
        if enabled {
            crate::browser_integration::enable(&paths)
        } else {
            crate::browser_integration::disable(&paths)
        }
    }

    #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
    fn tick_desktop(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Owned {
            return;
        }
        if crate::standalone_distribution::take_restore_request() {
            self.restore_window(cx);
        }
        // A browser-only instance is transient unless normal tray keep-alive is enabled.
        if self.desktop.is_browser_only() && !self.desktop.background_keep_alive() {
            if self.browser_polling
                || self
                    .list
                    .downloads
                    .iter()
                    .any(|row| row.status == Status::Downloading)
            {
                self.browser_last_active = Instant::now();
            } else if self.browser_last_active.elapsed() >= Duration::from_secs(45)
                && !crate::edge_inbox::Inbox::user()
                    .is_ok_and(|i| i.has_requests().unwrap_or(false))
            {
                self.request_exit(cx);
                return;
            }
        }
        for action in crate::tray::poll_events() {
            match action {
                crate::tray::TrayAction::Restore => self.restore_window(cx),
                crate::tray::TrayAction::Exit => self.request_exit(cx),
            }
        }
    }

    #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
    fn restore_window(&mut self, cx: &mut Context<Self>) {
        let handle = self.window_handle;
        let desktop = self.desktop.clone();
        if handle
            .update(cx, |_, window, app| {
                crate::desktop::restore_window(window);
                window.refresh();
                app.activate(true);
            })
            .is_ok()
        {
            desktop.set_browser_only(false);
            desktop.set_hidden(false);
            cx.notify();
        }
    }

    #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
    fn request_exit(&mut self, cx: &mut Context<Self>) {
        if self
            .applying_update
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        self.desktop.request_exit();
        if !self.desktop.begin_shutdown() {
            return;
        }
        let handle = self.window_handle;
        if let Some(owned) = self.owned.clone() {
            let stop = cx
                .background_executor()
                .spawn(async move { owned.shutdown() });
            cx.spawn(async move |_, cx| {
                let _ = stop.await;
                cx.update(|cx| {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                });
            })
            .detach();
        } else {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    #[cfg(feature = "edge-handoff")]
    fn open_browser_extension(&mut self, cx: &mut Context<Self>) {
        match crate::browser_integration::open_extension_folder() {
            Ok(()) => self.browser_note = "已打开独立的浏览器扩展目录".into(),
            Err(error) => self.browser_note = error,
        }
        cx.notify();
    }

    fn default_directory(&self) -> String {
        if self.mode == Mode::Owned && !self.list.default_dir.is_empty() {
            self.list.default_dir.clone()
        } else {
            self.prefs.directory.clone()
        }
    }

    fn add_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_panel(Page::Add, window, cx);
        self.status.clear();
        self.later = false;
        self.category = match &self.filter {
            Filter::Category(k) => Some(k.clone()),
            _ => None,
        };
        set(&self.url, "", window, cx);
        set(&self.name, "", window, cx);
        set(&self.directory, &self.default_directory(), window, cx);
        self.url.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }
    fn submit_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let add = Add {
            url: value(&self.url, cx),
            name: value(&self.name, cx),
            dir: value(&self.directory, cx),
            category: self.category.clone(),
            later: self.later,
        };
        match add.validate() {
            Err(error) => {
                self.status = error;
                cx.notify();
                return;
            }
            Ok(url) if self.mode == Mode::Owned && url.scheme() == "magnet" => {
                self.status = "请在下方进入 BT 面板，核对后显式解析磁力链接".into();
                cx.notify();
                return;
            }
            Ok(_) => {}
        }
        if let Some(key) = &add.category
            && !self.list.categories.iter().any(|c| &c.key == key)
        {
            self.status = "此分类已不存在，请重新选择".into();
            cx.notify();
            return;
        }
        set(&self.search, "", window, cx);
        self.execute(Command::Add(add), cx);
    }
    fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft_reduce_motion = self.prefs.reduced_motion;
        self.draft_auto_update = self.prefs.auto_update;
        self.draft_background_keep_alive = self.prefs.background_keep_alive;
        self.draft_startup = self.prefs.startup;
        #[cfg(feature = "edge-handoff")]
        {
            self.draft_browser_takeover = self.prefs.browser_takeover;
            self.draft_browser_wake = self.prefs.browser_wake_on_download;
            self.browser_note.clear();
        }
        self.open_panel(Page::Settings, window, cx);
        self.status.clear();
        set(&self.directory, &self.default_directory(), window, cx);
        if self.mode == Mode::Owned {
            self.transfer_draft = None;
            self.transfer_busy = false;
            self.run_transfer_settings(None, window, cx);
        }
        cx.notify();
    }

    fn run_transfer_settings(
        &mut self,
        proposed: Option<TransferSettings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.owned.clone() else {
            return;
        };
        if self.transfer_busy || !matches!(self.page, Page::Settings) {
            return;
        }
        let saving = proposed.is_some();
        let epoch = self.panel_epoch;
        self.transfer_busy = true;
        self.transfer_note = if saving {
            "正在保存…"
        } else {
            "正在读取内置核心…"
        }
        .into();
        if saving {
            self.submitting = true;
            self.revision = self.revision.wrapping_add(1);
        }
        cx.notify();
        let background = cx.background_spawn(async move { client.transfer_settings(proposed) });
        cx.spawn_in(window, async move |weak, cx| {
            let result = background.await;
            let _ = weak.update_in(cx, |v, window, cx| {
                if saving {
                    v.submitting = false;
                }
                if v.panel_epoch != epoch || v.closing || !matches!(v.page, Page::Settings) {
                    cx.notify();
                    return;
                }
                v.transfer_busy = false;
                match result {
                    Ok(cfg) => {
                        set(
                            &v.transfer_connections,
                            &cfg.connections.to_string(),
                            window,
                            cx,
                        );
                        set(
                            &v.transfer_queue,
                            &cfg.queue_parallel.to_string(),
                            window,
                            cx,
                        );
                        set(
                            &v.transfer_speed,
                            &cfg.total_kib.unwrap_or(0).to_string(),
                            window,
                            cx,
                        );
                        if let ProxyMode::Manual(url) = &cfg.proxy {
                            set(&v.transfer_proxy, url, window, cx);
                        } else {
                            set(&v.transfer_proxy, "", window, cx);
                        }
                        v.transfer_draft = Some(cfg);
                        v.transfer_note = if saving {
                            "已保存到浮槎内置核心"
                        } else {
                            ""
                        }
                        .into();
                    }
                    Err(error) => v.transfer_note = error,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_transfer_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut draft) = self.transfer_draft.clone() else {
            return;
        };
        let n = |field: &Entity<InputState>| value(field, cx).parse::<u32>().ok();
        let (Some(connections), Some(queue_parallel), Some(speed)) = (
            n(&self.transfer_connections),
            n(&self.transfer_queue),
            n(&self.transfer_speed),
        ) else {
            self.transfer_note = "连接数、并发数和限速请填写整数".into();
            cx.notify();
            return;
        };
        draft.connections = connections;
        draft.queue_parallel = queue_parallel;
        draft.total_kib = (speed > 0).then_some(speed);
        if matches!(&draft.proxy, ProxyMode::Manual(_)) {
            draft.proxy = ProxyMode::Manual(value(&self.transfer_proxy, cx));
        }
        if !draft.numbers_valid() {
            self.transfer_note = "连接数 1–32，并发 1–16，限速填写 0–1048576 KiB/s".into();
            cx.notify();
            return;
        }
        self.run_transfer_settings(Some(draft), window, cx);
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        let was_auto_update = self.prefs.auto_update;
        #[cfg(feature = "edge-handoff")]
        let browser_takeover = self.draft_browser_takeover;
        #[cfg(not(feature = "edge-handoff"))]
        let browser_takeover = false;
        let prefs = Preferences {
            directory: value(&self.directory, cx),
            dark: cx.theme().is_dark(),
            reduced_motion: self.draft_reduce_motion,
            auto_update: self.draft_auto_update,
            browser_takeover,
            #[cfg(feature = "edge-handoff")]
            browser_wake_on_download: self.draft_browser_wake && browser_takeover,
            #[cfg(not(feature = "edge-handoff"))]
            browser_wake_on_download: false,
            background_keep_alive: self.draft_background_keep_alive,
            startup: self.draft_startup,
        };
        if let Err(e) = check_dir(&prefs.directory) {
            self.status = e;
            cx.notify();
            return;
        }
        if self.mode == Mode::Owned && prefs.directory != self.list.default_dir {
            let Some(client) = self.owned.clone() else {
                self.status = "内置核心尚未启动".into();
                cx.notify();
                return;
            };
            if self.submitting {
                return;
            }
            self.submitting = true;
            self.status = "正在保存默认下载目录…".into();
            cx.notify();
            let raw = prefs.directory.clone();
            let task = cx.background_spawn(async move {
                let saved = client.save_download_settings(raw)?;
                let mut prefs = prefs;
                prefs.directory = saved.default_dir.clone();
                Ok::<_, String>(prefs)
            });
            cx.spawn(async move |weak, cx| {
                let result = task.await;
                let _ = weak.update(cx, |view, cx| {
                    view.submitting = false;
                    match result {
                        Ok(prefs) => {
                            view.list.default_dir = prefs.directory.clone();
                            view.persist_preferences(prefs, was_auto_update, cx);
                        }
                        Err(error) => {
                            view.status = error;
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
            return;
        }
        self.persist_preferences(prefs, was_auto_update, cx);
    }

    fn persist_preferences(
        &mut self,
        prefs: Preferences,
        was_auto_update: bool,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "edge-handoff")]
        let browser_changed = prefs.browser_takeover != self.prefs.browser_takeover;
        #[cfg(feature = "edge-handoff")]
        if browser_changed
            && self.mode == Mode::Owned
            && !cfg!(test)
            && let Err(e) = self.apply_browser_preference(prefs.browser_takeover)
        {
            self.status = e;
            cx.notify();
            return;
        }
        #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
        let startup_changed = prefs.startup != self.prefs.startup;
        #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
        if startup_changed && self.mode == Mode::Owned && !cfg!(test) {
            let result = if prefs.startup {
                crate::autostart::enable()
            } else {
                crate::autostart::disable()
            };
            if let Err(e) = result {
                #[cfg(feature = "edge-handoff")]
                if browser_changed && self.mode == Mode::Owned && !cfg!(test) {
                    let _ = self.apply_browser_preference(self.prefs.browser_takeover);
                }
                self.status = e;
                cx.notify();
                return;
            }
        }
        let saved = if self.mode == Mode::Live {
            prefs.save()
        } else if self.mode == Mode::Owned || cfg!(feature = "standalone-distribution") {
            if cfg!(test) {
                Ok(())
            } else {
                prefs.save_owned()
            }
        } else if cfg!(test) {
            Ok(())
        } else {
            Preferences::save_auto_update(prefs.auto_update)
        };
        if let Err(e) = saved {
            #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
            if startup_changed && self.mode == Mode::Owned && !cfg!(test) {
                let _ = if self.prefs.startup {
                    crate::autostart::enable()
                } else {
                    crate::autostart::disable()
                };
            }
            #[cfg(feature = "edge-handoff")]
            if browser_changed && self.mode == Mode::Owned && !cfg!(test) {
                let _ = self.apply_browser_preference(self.prefs.browser_takeover);
            }
            self.status = e;
            cx.notify();
            return;
        }
        self.apply_saved_prefs(prefs, was_auto_update, cx);
        self.close_panel(cx);
        self.status = match self.mode {
            Mode::Live | Mode::Owned => "已保存原生端偏好".into(),
            Mode::Demo => "已保存本次模拟偏好；自动更新设置已保留".into(),
            Mode::Offline => "已保存本次离线偏好；自动更新设置已保留".into(),
        };
        cx.notify();
    }

    fn apply_saved_prefs(
        &mut self,
        prefs: Preferences,
        was_auto_update: bool,
        cx: &mut Context<Self>,
    ) {
        self.prefs = prefs;
        self.desktop
            .set_background_keep_alive(self.prefs.background_keep_alive);
        #[cfg(feature = "edge-handoff")]
        if self.prefs.browser_takeover {
            self.browser_heartbeat_at = None;
        } else {
            self.browser_heartbeat = false;
            self.browser_heartbeat_at = None;
        }
        if !was_auto_update && self.auto_update_active() {
            match self.update.clone() {
                UpdateState::Available(release) => self.start_update_download(release, cx),
                UpdateState::Idle | UpdateState::UpToDate | UpdateState::Error(_) => {
                    self.start_update_check(true, cx);
                }
                _ => {}
            }
        }
    }

    fn pick_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let epoch = self.panel_epoch;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择保存目录".into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = picker.await;
            let _ = weak.update_in(cx, |view, window, cx| {
                if view.panel_epoch != epoch
                    || view.closing
                    || !matches!(view.page, Page::Add | Page::Settings)
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(dir) = paths.first() {
                            set(&view.directory, &dir.to_string_lossy(), window, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => view.status = "无法打开目录选择器，请手动输入路径".into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn uses_legacy_update_channel(&self) -> bool {
        self.mode != Mode::Owned && !cfg!(feature = "standalone")
    }

    fn updates_supported(&self) -> bool {
        updater::is_supported()
            && (self.uses_legacy_update_channel() || self.uses_owned_update_channel())
    }

    fn uses_owned_update_channel(&self) -> bool {
        self.mode == Mode::Owned && cfg!(feature = "standalone-distribution")
    }

    fn auto_update_active(&self) -> bool {
        self.updates_supported() && self.mode != Mode::Offline && self.prefs.auto_update
    }

    fn maybe_auto_check(&mut self, cx: &mut Context<Self>) {
        if !self.auto_update_active() || self.update.is_busy() {
            return;
        }
        if matches!(
            self.update,
            UpdateState::Available(_) | UpdateState::Staged(..)
        ) {
            return;
        }
        self.start_update_check(true, cx);
    }

    fn start_update_check(&mut self, automatic: bool, cx: &mut Context<Self>) {
        if !self.updates_supported() || self.mode == Mode::Offline || self.update.is_busy() {
            return;
        }
        self.update = UpdateState::Checking;
        cx.notify();
        #[cfg(feature = "standalone-distribution")]
        let task = cx.background_spawn(async { updater::check_standalone() });
        #[cfg(not(feature = "standalone-distribution"))]
        let task = cx.background_spawn(async { updater::check_latest() });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |view, cx| match result {
                Ok(Some(release)) => {
                    view.update = UpdateState::Available(release.clone());
                    if automatic && view.auto_update_active() {
                        view.start_update_download(release, cx);
                    } else {
                        cx.notify();
                    }
                }
                Ok(None) => {
                    view.update = UpdateState::UpToDate;
                    cx.notify();
                }
                Err(error) => {
                    view.update = UpdateState::Error(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn start_update_download(&mut self, release: updater::Release, cx: &mut Context<Self>) {
        if !matches!(self.update, UpdateState::Available(_)) {
            return;
        }
        self.update = UpdateState::Downloading(release.clone());
        cx.notify();
        let task_release = release.clone();
        #[cfg(feature = "standalone-distribution")]
        let task = cx.background_spawn(async move { updater::stage_standalone(&task_release) });
        #[cfg(not(feature = "standalone-distribution"))]
        let task = cx.background_spawn(async move { updater::download_and_stage(&task_release) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |view, cx| {
                view.update = match result {
                    Ok(staged) => UpdateState::Staged(release, staged),
                    Err(error) => UpdateState::Error(error),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_staged_update(
        &mut self,
        release: updater::Release,
        staged: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.update.is_busy() {
            return;
        }
        #[cfg(feature = "standalone-distribution")]
        let Some(owned) = self.owned.clone() else {
            return;
        };
        self.update = UpdateState::Applying(release.clone());
        self.applying_update
            .store(true, std::sync::atomic::Ordering::Release);
        self.submitting = true;
        cx.notify();
        #[cfg(feature = "standalone-distribution")]
        let task = cx.background_spawn(async move {
            crate::standalone_distribution::activate(&staged, &release, &owned)
        });
        #[cfg(not(feature = "standalone-distribution"))]
        let task = {
            let args = std::env::args().skip(1).collect::<Vec<_>>();
            cx.background_spawn(async move {
                updater::apply_staged_and_restart(&staged, &release, &args)
            })
        };
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |view, cx| {
                view.applying_update
                    .store(false, std::sync::atomic::Ordering::Release);
                view.submitting = false;
                match result {
                    Ok(()) => {
                        view.status = "新版已验证，正在重启".into();
                        cx.notify();
                        cx.quit();
                    }
                    Err(error) => {
                        view.update = UpdateState::Error(error);
                        view.refresh(cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn update_action(&mut self, cx: &mut Context<Self>) {
        if !self.updates_supported() || self.mode == Mode::Offline {
            return;
        }
        match self.update.clone() {
            UpdateState::Idle | UpdateState::UpToDate | UpdateState::Error(_) => {
                self.start_update_check(false, cx);
            }
            UpdateState::Available(release) => self.start_update_download(release, cx),
            UpdateState::Staged(release, staged) => {
                self.apply_staged_update(release, staged, cx);
            }
            UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Applying(_) => {}
        }
    }

    fn update_footer_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        match &self.update {
            UpdateState::Available(release) => {
                let label = format!("下载更新 v{}", release.version);
                Some(
                    Button::new("footer-update-download")
                        .debug_selector(|| "footer-update-download".into())
                        .xsmall()
                        .label(label)
                        .on_click(cx.listener(|view, _, _, cx| view.update_action(cx))),
                )
            }
            UpdateState::Staged(release, _) => {
                let label = format!("重启更新 v{}", release.version);
                Some(
                    Button::new("footer-update-restart")
                        .debug_selector(|| "footer-update-restart".into())
                        .xsmall()
                        .primary()
                        .label(label)
                        .on_click(cx.listener(|view, _, _, cx| view.update_action(cx))),
                )
            }
            _ => None,
        }
    }
}

mod archives;
mod dashboard;
mod forms;
mod media;
mod motion;
use motion::Button;
mod panels;
mod queue_order;
mod rss;
mod torrent;
pub(crate) use panels::init;

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let desired = !matches!(self.page, Page::List) && !self.closing;
        let presentation = gpui_base::Presence::new("fucha-inspector", desired)
            .transition(
                gpui_base::Transition::new(if self.closing {
                    motion::EXIT
                } else {
                    motion::PANEL
                })
                .easing(gpui_base::Easing::EaseOut),
            )
            .sample(window, cx);
        if self.closing && !presentation.should_render() {
            self.reset_panel();
        }
        let panel_open = !matches!(self.page, Page::List);
        if !panel_open
            && let Some(focus) = self.previous_focus.take()
            && focus.is_rendered(window)
        {
            focus.focus(window, cx);
        }
        let body = if self.mode == Mode::Offline
            || (matches!(self.mode, Mode::Live | Mode::Owned) && self.endpoint.is_none())
        {
            self.connection(cx)
        } else {
            self.home(window, cx)
        };
        let panel = panel_open.then(|| self.panel(presentation.progress, window, cx));
        let mode = match self.mode {
            Mode::Demo => "模拟模式 · 不连接下载核心",
            Mode::Offline => "离线预览 · 不会连接本机核心",
            Mode::Live if self.issue.is_some() => self.issue.unwrap().title(),
            Mode::Live if self.endpoint.is_none() => "正在连接本机核心",
            Mode::Live => "已连接本机 MDM",
            Mode::Owned if self.issue.is_some() => self.issue.unwrap().title(),
            Mode::Owned if self.endpoint.is_none() => "正在启动浮槎内置核心",
            Mode::Owned => "浮槎内置核心 · 开发模式",
        };
        let update_button = self.update_footer_button(cx);
        col()
            .relative()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(body)
            .child(
                row()
                    .flex_shrink_0()
                    .h(px(36.))
                    .px_4()
                    .gap_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(hint(mode, cx).flex_shrink_0())
                    .child(div().flex_1().truncate().text_xs().when(
                        !self.status.is_empty(),
                        |el| {
                            el.child(motion::reveal(
                                "footer-notice",
                                div().truncate().child(
                                    gpui_component::live_region::LiveRegion::new(
                                        "fucha-action-result",
                                        self.status.clone(),
                                    ),
                                ),
                            ))
                        },
                    ))
                    .children(update_button)
                    .when(!self.status.is_empty() && !self.submitting, |el| {
                        el.child(
                            Button::new("clear")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip("关闭消息")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.status.clear();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .children(panel)
    }
}

#[cfg(all(test, debug_assertions))]
mod tests;
