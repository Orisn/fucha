use super::*;
use gpui::{Animation, AnimationExt as _, AnyElement, KeyBinding, Role, actions, rgba};
use gpui_component::FocusTrapElement as _;

const ENTER: Duration = Duration::from_millis(220);
const EXIT: Duration = Duration::from_millis(150);
actions!(fucha, [DismissPanel]);

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", DismissPanel, Some("FuchaPanel"))]);
}

// A quick initial response with a soft landing; no overshoot or repeated movement.
fn settle(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(4)
}
fn depart(t: f32) -> f32 {
    t * t
}

impl Dashboard {
    pub(super) fn open_panel(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.page, Page::List) {
            self.previous_focus = window.focused(cx);
        }
        self.panel_epoch = self.panel_epoch.wrapping_add(1);
        self.closing = false;
        self.page = page;
        self.panel_opened_at = (!self.reduced(cx)).then(|| cx.background_executor().now());
        self.panel_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn reset_panel(&mut self) {
        self.panel_epoch = self.panel_epoch.wrapping_add(1);
        self.closing = false;
        self.page = Page::List;
        self.panel_opened_at = None;
    }

    pub(super) fn reduced(&self, cx: &App) -> bool {
        cx.reduce_motion()
            || if matches!(self.page, Page::Settings) {
                self.draft_reduce_motion
            } else {
                self.prefs.reduced_motion
            }
    }

    pub(super) fn close_panel(&mut self, cx: &mut Context<Self>) {
        if matches!(self.page, Page::List) || self.closing {
            return;
        }
        if self.reduced(cx) {
            self.reset_panel();
        } else {
            self.closing = true;
            self.panel_exit_from = self.panel_opened_at.map_or(1.0, |start| {
                let elapsed = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(start);
                settle((elapsed.as_secs_f32() / ENTER.as_secs_f32()).clamp(0., 1.))
            });
            let epoch = self.panel_epoch;
            cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(EXIT).await;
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
        }
        if matches!(self.page, Page::Torrent) && self.torrent_magnet_pending {
            self.cancel_torrent_magnet(cx);
        }
        self.status.clear();
        self.close_panel(cx);
    }

    pub(super) fn panel(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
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
            .right(px(12.))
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
        let backdrop = div().absolute().inset_0().occlude().child(shade);
        let reduced = self.reduced(cx) || (!self.closing && self.panel_opened_at.is_none());
        let closing = self.closing;
        let exit_from = self.panel_exit_from;
        let animation = move || {
            if closing {
                Animation::new(EXIT).with_easing(depart)
            } else {
                Animation::new(ENTER).with_easing(settle)
            }
        };
        let body = if reduced {
            row().absolute().inset_0().child(backdrop).child(surface)
        } else {
            row()
                .absolute()
                .inset_0()
                .child(backdrop.with_animation(
                    ("backdrop", self.panel_epoch * 2 + usize::from(closing)),
                    animation(),
                    move |el, t| el.opacity(if closing { exit_from * (1.0 - t) } else { t }),
                ))
                .child(surface.with_animation(
                    ("panel-motion", self.panel_epoch * 2 + usize::from(closing)),
                    animation(),
                    move |el, t| {
                        let visibility = if closing { exit_from * (1.0 - t) } else { t };
                        el.right(px(12. - 22. * (1. - visibility)))
                            .opacity(0.86 + 0.14 * visibility)
                    },
                ))
        };
        div()
            .id("fucha-panel")
            .absolute()
            .inset_0()
            .occlude()
            .key_context("FuchaPanel")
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn motion_starts_and_lands_without_overshoot() {
        for f in [settle, depart] {
            let samples = (0..=100).map(|i| f(i as f32 / 100.)).collect::<Vec<_>>();
            assert_eq!(samples.first(), Some(&0.));
            assert_eq!(samples.last(), Some(&1.));
            assert!(samples.windows(2).all(|w| w[0] <= w[1]));
        }
        assert!(settle(0.25) > 0.5);
    }
}
