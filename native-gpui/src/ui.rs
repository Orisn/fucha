use crate::{
    chrome,
    connection::{BrowserHistory, Control, EdgeHistory, Issue, Probe},
    demo,
    model::*,
    owned::Owned,
    settings::Preferences,
};
use gpui::{
    App, Div, Entity, FocusHandle, Focusable as _, FontWeight, PathPromptOptions, ScrollStrategy,
    UniformListScrollHandle, Window, div, prelude::*, px, relative, rgb, svg, uniform_list,
};
use gpui_component::{
    ActiveTheme, Disableable, Selectable, Sizable, Theme, ThemeMode,
    button::{Button, ButtonCustomVariant, ButtonVariants},
    input::{Input, InputEvent, InputState},
};
use gpui_kit_assets::IconName;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
enum Page {
    #[default]
    List,
    Add,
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
    panel_focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    closing: bool,
    panel_epoch: usize,
    panel_opened_at: Option<Instant>,
    panel_exit_from: f32,
    draft_reduce_motion: bool,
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
) -> Input {
    let focused = !disabled && field.read(cx).focus_handle(cx).is_focused(window);
    Input::new(field)
        .aria_label(label)
        .cleanable(true)
        .disabled(disabled)
        .focus_bordered(false)
        // One strong color edge at a fixed width instead of a heavy outer glow.
        .when(focused, |input| {
            input.border_color(if cx.theme().is_dark() {
                rgb(0x86b9ef)
            } else {
                rgb(0x285b95)
            })
        })
}
fn preview_theme(mode: ThemeMode, window: &mut Window, cx: &mut App) {
    Theme::change(mode, Some(window), cx);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let search = input("搜索文件或地址");
        let url = input("https://…  或 magnet:?xt=…");
        let name = input("留空则自动获取文件名");
        let directory = input("留空则使用下载核心的分类目录");
        cx.subscribe(&search, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.top();
                cx.notify();
            }
        })
        .detach();
        for field in [&search, &url, &name, &directory] {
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
            panel_focus: cx.focus_handle(),
            previous_focus: None,
            closing: false,
            panel_epoch: 0,
            panel_opened_at: None,
            panel_exit_from: 1.0,
            draft_reduce_motion: prefs.reduced_motion,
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
            owned: (mode == Mode::Owned).then(Owned::background),
            issue: None,
            status,
            polling: false,
            submitting: false,
            revision: 0,
        };
        chrome::sync(window, cx.theme().is_dark());
        #[cfg(target_os = "windows")]
        {
            cx.observe_window_activation(window, |_, window, cx| {
                chrome::sync(window, cx.theme().is_dark())
            })
            .detach();
            cx.observe_window_appearance(window, |_, window, cx| {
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
                    Some(client) => Probe::owned(client),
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
                if matches!(self.page, Page::Add) {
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
        set(&self.directory, &self.prefs.directory, window, cx);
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
                self.status = "内置核心开发版暂不支持磁力链接".into();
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
        self.open_panel(Page::Settings, window, cx);
        self.status.clear();
        set(&self.directory, &self.prefs.directory, window, cx);
        cx.notify();
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        let prefs = Preferences {
            directory: value(&self.directory, cx),
            dark: cx.theme().is_dark(),
            reduced_motion: self.draft_reduce_motion,
        };
        if let Err(e) = check_dir(&prefs.directory) {
            self.status = e;
            cx.notify();
            return;
        }
        if self.mode == Mode::Live
            && let Err(e) = prefs.save()
        {
            self.status = e;
            cx.notify();
            return;
        }
        self.prefs = prefs;
        self.close_panel(cx);
        self.status = if self.mode == Mode::Live {
            "已保存原生端偏好"
        } else if self.mode == Mode::Owned {
            "已保存本次开发会话的界面偏好"
        } else {
            "已保存本次模拟偏好，退出后重置"
        }
        .into();
        cx.notify();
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
}

mod dashboard;
mod forms;
mod panels;
pub(crate) use panels::init;

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel_open = !matches!(self.page, Page::List);
        if !panel_open {
            if let Some(focus) = self.previous_focus.take()
                && focus.is_rendered(window)
            {
                focus.focus(window, cx);
            }
        }
        let body = if self.mode == Mode::Offline
            || (matches!(self.mode, Mode::Live | Mode::Owned) && self.endpoint.is_none())
        {
            self.connection(cx)
        } else {
            self.home(window, cx)
        };
        let panel = panel_open.then(|| self.panel(window, cx));
        let mode = match self.mode {
            Mode::Demo => "模拟模式 · 不会下载或写入磁盘",
            Mode::Offline => "离线预览 · 不会连接本机核心",
            Mode::Live if self.issue.is_some() => self.issue.unwrap().title(),
            Mode::Live if self.endpoint.is_none() => "正在连接本机核心",
            Mode::Live => "已连接本机 MDM",
            Mode::Owned if self.issue.is_some() => self.issue.unwrap().title(),
            Mode::Owned if self.endpoint.is_none() => "正在启动浮槎内置核心",
            Mode::Owned => "浮槎内置核心 · 开发模式",
        };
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
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .child(self.status.clone()),
                    )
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
