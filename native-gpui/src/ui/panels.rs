use super::*;
use gpui::{AnyElement, KeyBinding, Role, actions, rgba};
use gpui_component::FocusTrapElement as _;

actions!(fucha, [DismissPanel]);

pub(crate) fn init(cx: &mut App) {
    motion::configure(cx);
    cx.bind_keys([KeyBinding::new("escape", DismissPanel, Some("FuchaPanel"))]);
}

impl Dashboard {
    pub(super) fn open_panel(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.page, Page::List) {
            self.previous_focus = window.focused(cx);
        }
        self.panel_epoch = self.panel_epoch.wrapping_add(1);
        self.closing = false;
        self.page = page;
        self.panel_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn reset_panel(&mut self) {
        self.panel_epoch = self.panel_epoch.wrapping_add(1);
        self.closing = false;
        self.page = Page::List;
    }

    pub(super) fn motion_override(&self) -> bool {
        if matches!(self.page, Page::Settings) {
            self.draft_reduce_motion
        } else {
            self.prefs.reduced_motion
        }
    }
    pub(super) fn reduced(&self, cx: &App) -> bool {
        self.motion_override() || cx.reduce_motion()
    }

    pub(super) fn close_panel(&mut self, cx: &mut Context<Self>) {
        if matches!(self.page, Page::List) || self.closing {
            return;
        }
        if self.reduced(cx) {
            self.reset_panel();
        } else {
            self.closing = true;
            let epoch = self.panel_epoch;
            cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(motion::EXIT).await;
                let _ = weak.update(cx, |view, cx| {
                    if view.closing && view.panel_epoch == epoch {
                        view.reset_panel();
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn cancel_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting || self.closing {
            return;
        }
        if matches!(self.page, Page::Settings) {
            let mode = if self.prefs.dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            preview_theme(mode, window, cx);
            motion::preference(self.prefs.reduced_motion, cx);
        }
        if matches!(self.page, Page::Torrent) && self.torrent_magnet_pending {
            self.cancel_torrent_magnet(cx);
        }
        self.status.clear();
        self.close_panel(cx);
    }

    pub(super) fn panel(
        &self,
        visibility: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, body) = match &self.page {
            Page::List => unreachable!("panel is only mounted for a form or confirmation"),
            Page::Add => ("添加下载", self.add_form(window, cx)),
            Page::Torrent => ("添加 BT 任务", self.torrent_form(window, cx)),
            Page::Media => ("添加公开媒体", self.media_job_form(window, cx)),
            Page::Rss => ("RSS 订阅", self.rss_form(window, cx)),
            Page::Archive(id, file) => ("解压到新目录", self.archive_panel(*id, file, cx)),
            Page::QueueOrder(name) => ("队列编排", self.queue_order_panel(name, window, cx)),
            Page::Settings => ("设置", self.settings_form(window, cx)),
            Page::Confirm {
                action,
                ids,
                title,
                detail,
            } => (
                action.label(),
                self.confirm(*action, ids, title, detail, cx),
            ),
        };
        let confirming = matches!(self.page, Page::Confirm { .. });
        let width = px(if confirming { 462. } else { 512. })
            .min((window.viewport_size().width - px(36.)).max(px(0.)));
        let surface = col()
            .id("panel-surface")
            .debug_selector(|| "panel-surface".into())
            .absolute()
            .right(px(12. - 12. * (1. - visibility)))
            .opacity(0.92 + 0.08 * visibility)
            .top(px(12.))
            .bottom(px(12.))
            .w(width)
            .rounded(px(18.))
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_xl()
            .occlude()
            .role(Role::Dialog)
            .aria_label(title)
            .a11y_synthetic_children(|node| node.parent_node().set_modal())
            .child(body)
            .when(self.closing, |el| {
                el.child(div().absolute().inset_0().occlude())
            });
        let shade = div().absolute().inset_0().bg(if cx.theme().is_dark() {
            rgba(0x00000090)
        } else {
            rgba(0x13203342)
        });
        let backdrop = div()
            .absolute()
            .inset_0()
            .occlude()
            .child(shade.opacity(visibility));
        let body = row().absolute().inset_0().child(backdrop).child(surface);
        div()
            .id("fucha-panel")
            .absolute()
            .inset_0()
            .occlude()
            .key_context("FuchaPanel")
            .when(self.closing, |el| {
                el.capture_key_down(|_, _, cx| cx.stop_propagation())
                    .capture_key_up(|_, _, cx| cx.stop_propagation())
            })
            .track_focus(&self.panel_focus)
            .focus_trap("fucha-panel-trap", &self.panel_focus)
            .on_action(cx.listener(|view, _: &DismissPanel, window, cx| {
                view.cancel_panel(window, cx);
                cx.stop_propagation();
            }))
            .child(body)
            .into_any_element()
    }
}
