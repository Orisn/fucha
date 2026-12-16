use crate::{
    demo,
    ipc::{self, Endpoint},
    model::*,
    settings::Preferences,
};
use gpui::{
    App, Div, Entity, FontWeight, PathPromptOptions, ScrollStrategy, UniformListScrollHandle,
    Window, div, prelude::*, px, relative, rgb, svg, uniform_list,
};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, Theme, ThemeMode,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
};
use gpui_kit_assets::IconName;
use std::{path::Path, sync::Arc, time::Duration};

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
    browsers: Vec<String>,
    next_id: u64,
    endpoint: Option<Arc<Endpoint>>,
    error: Option<String>,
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
        let list = if mode == Mode::Demo {
            demo::fixture()
        } else {
            List::default()
        };
        let next_id = list.downloads.iter().map(|d| d.id).max().unwrap_or(0) + 1;
        let mut view = Self {
            mode,
            page: Page::List,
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
            browsers: Vec::new(),
            next_id,
            endpoint: None,
            error: None,
            status,
            polling: false,
            submitting: false,
            revision: 0,
        };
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
            Mode::Live => self.refresh(cx),
            _ => {}
        }
    }
    fn top(&self) {
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }
    fn ready(&self) -> bool {
        !self.submitting
            && (self.mode == Mode::Demo || (self.endpoint.is_some() && self.error.is_none()))
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Live || self.polling || self.submitting {
            return;
        }
        self.polling = true;
        let revision = self.revision;
        let task = cx.background_spawn(async {
            let endpoint = Endpoint::read()?;
            endpoint.snapshot().map(|list| (endpoint, list))
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |view, cx| {
                view.polling = false;
                // A refresh that began before a mutation cannot replace newer state.
                if revision != view.revision {
                    view.refresh(cx);
                    return;
                }
                match result {
                    Ok((endpoint, list)) => {
                        if view.endpoint.as_deref().is_some_and(|ep| ep != &endpoint) {
                            if matches!(view.page, Page::Confirm { .. }) {
                                view.page = Page::List;
                            }
                            view.status = "本机核心已切换，请重新核对任务".into();
                            view.filter = Filter::All;
                        }
                        view.endpoint = Some(Arc::new(endpoint));
                        view.error = None;
                        view.list = list;
                    }
                    Err(error) => {
                        view.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
                self.page = Page::List;
                self.status = message;
            }
            Err(e) => self.status = e,
        }
        self.refresh(cx);
        cx.notify();
    }
    fn add_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Add;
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
        if let Err(error) = add.validate() {
            self.status = error;
            cx.notify();
            return;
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
        self.page = Page::Settings;
        self.status.clear();
        set(&self.directory, &self.prefs.directory, window, cx);
        if self.mode == Mode::Live {
            let task = cx.background_spawn(async { ipc::browsers() });
            cx.spawn(async move |weak, cx| {
                let browsers = task.await;
                let _ = weak.update(cx, |view, cx| {
                    view.browsers = browsers;
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        let prefs = Preferences {
            directory: value(&self.directory, cx),
            dark: cx.theme().is_dark(),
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
        self.page = Page::List;
        self.status = if self.mode == Mode::Live {
            "已保存原生端偏好"
        } else {
            "已保存本次模拟偏好，退出后重置"
        }
        .into();
        cx.notify();
    }

    fn pick_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择保存目录".into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = picker.await;
            let _ = weak.update_in(cx, |view, window, cx| {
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

impl Render for Dashboard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.page {
            Page::List
                if self.mode == Mode::Offline
                    || (self.mode == Mode::Live && self.endpoint.is_none()) =>
            {
                self.connection(cx)
            }
            Page::List => self.home(cx),
            Page::Add => self.add_form(cx),
            Page::Settings => self.settings_form(cx),
            Page::Confirm {
                action,
                ids,
                title,
                detail,
            } => self.confirm(*action, ids, title, detail, cx),
        };
        let mode = match self.mode {
            Mode::Demo => "模拟模式 · 不会下载或写入磁盘",
            Mode::Offline => "离线预览 · 不会连接本机核心",
            Mode::Live if self.error.is_some() => "连接中断 · 自动重试中",
            Mode::Live if self.endpoint.is_none() => "正在连接本机核心",
            Mode::Live => "本机核心 · 已连接",
        };
        col()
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
    }
}

#[cfg(all(test, debug_assertions))]
mod tests;
