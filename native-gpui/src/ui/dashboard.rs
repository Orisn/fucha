use super::*;
use gpui::{Anchor, Hsla, relative};
use gpui_base::{
    Easing, LogicalStyledExt, Progress, ProgressIndicator, ProgressTrack, Transition, transition,
};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};

/// Assistive technology always gets the measured amount, independent of the painted fill.
pub(super) fn download_progress(task: &Download, tint: Hsla, paint: f32, cx: &App) -> Progress {
    let progress = task.progress();
    let fraction = progress.unwrap_or(0.);
    Progress::new(("download-progress", task.id))
        .accessibility_label(format!("{} 下载进度", task.file))
        .value(fraction * 100.)
        .indeterminate(progress.is_none())
        .relative()
        .w_full()
        .h(px(4.))
        .child(
            ProgressTrack::new()
                .absolute()
                .size_full()
                .rounded_full()
                .bg(cx.theme().tokens.progress_bar.opacity(0.16)),
        )
        .child(
            ProgressIndicator::new()
                .absolute()
                .top_0()
                .inset_s(px(0.), cx)
                .h_full()
                .rounded_full()
                .w(relative(motion::paint_fraction(progress, paint)))
                .bg(tint),
        )
}

pub(super) fn brand(cx: &App) -> Div {
    // Original BrandMark paths, rendered as two independent GPUI masks.
    let mast=br#"<svg viewBox="0 0 32 32" xmlns="http://www.w3.org/2000/svg"><path d="M5.5 23.2c3.2 2.4 17.8 2.4 21 0M16 11.2v12" stroke="black" stroke-width="2.2" stroke-linecap="round" fill="none"/></svg>"#;
    let star=br#"<svg viewBox="0 0 32 32" xmlns="http://www.w3.org/2000/svg"><path d="M16 2.8l1.5 3.4 3.4 1.5-3.4 1.5L16 12.6l-1.5-3.4-3.4-1.5 3.4-1.5L16 2.8z"/></svg>"#;
    row()
        .gap_2()
        .child(
            div()
                .relative()
                .size(px(38.))
                .rounded_lg()
                .bg(rgb(0x192335))
                .child(
                    svg()
                        .absolute()
                        .size_full()
                        .data(mast)
                        .text_color(rgb(0xffffff)),
                )
                .child(
                    svg()
                        .absolute()
                        .size_full()
                        .data(star)
                        .text_color(rgb(0xf3bd55)),
                ),
        )
        .child(
            col()
                .child(div().text_lg().font_weight(FontWeight::BOLD).child("浮槎"))
                .child(hint("年年八月，不失期。", cx)),
        )
}

impl Dashboard {
    fn nav(
        &self,
        id: String,
        filter: Filter,
        icon: IconName,
        count: usize,
        cx: &mut Context<Self>,
    ) -> Button {
        let active = filter == self.filter;
        let accent = if cx.theme().is_dark() {
            rgb(0x9bc4f7)
        } else {
            rgb(0x234f80)
        };
        let wash = if cx.theme().is_dark() {
            rgb(0x293b52)
        } else {
            rgb(0xe7effa)
        };
        let press = if cx.theme().is_dark() {
            rgb(0x344b65)
        } else {
            rgb(0xd6e4f7)
        };
        let subdued = cx.theme().muted_foreground;
        let label = filter.label(&self.list).to_string();
        Button::new(id.clone())
            .debug_selector(move || id)
            .ghost()
            .small()
            .w_full()
            .rounded(px(9.))
            .selected(active)
            .aria_selected(active)
            .accessibility_label(format!("{label}，{count} 项"))
            .active(move |s| s.bg(press))
            .selection(active, wash.into(), accent.into())
            .child(
                row()
                    .w_full()
                    .gap_2()
                    .child(div().flex_shrink_0().child(icon))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .when(active, |el| el.font_weight(FontWeight::SEMIBOLD))
                            .child(label),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if active { accent.into() } else { subdued })
                            .child(count.to_string()),
                    ),
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                if v.filter != filter {
                    v.filter = filter.clone();
                    v.top();
                    cx.notify();
                }
            }))
    }
    fn sidebar(&self, counts: &Counts, cx: &mut Context<Self>) -> Div {
        let mut nav = col().flex_shrink_0().gap_1().child(self.nav(
            "all".into(),
            Filter::All,
            IconName::Inbox,
            self.list.downloads.len(),
            cx,
        ));
        for s in Status::ALL {
            let icon = match s {
                Status::Downloading => IconName::ArrowDown,
                Status::Queued => IconName::Clock,
                Status::Stopped => IconName::Pause,
                Status::Complete => IconName::CircleCheck,
                _ => IconName::CircleAlert,
            };
            nav = nav.child(self.nav(
                format!("status-{s:?}"),
                Filter::Status(s),
                icon,
                counts.status(s),
                cx,
            ));
        }
        if !self.list.categories.is_empty() {
            nav = nav.child(hint("分类", cx).px_2().pt_4().pb_1());
            for cat in &self.list.categories {
                nav = nav.child(self.nav(
                    format!("cat-{}", cat.key),
                    Filter::Category(cat.key.clone()),
                    IconName::Folder,
                    counts.category(&cat.key),
                    cx,
                ));
            }
        }
        if !self.list.queues.is_empty() {
            nav = nav.child(hint("队列", cx).px_2().pt_4().pb_1());
            for (i, q) in self.list.queues.iter().enumerate() {
                let queue_name = q.name.clone();
                let cmd = Command::Queue {
                    start: !q.running,
                    name: q.name.clone(),
                };
                nav = nav.child(
                    row()
                        .gap_1()
                        .pl_2()
                        .child(div().truncate().flex_1().text_xs().child(format!(
                            "{} · {}",
                            q.label(),
                            q.ids.len()
                        )))
                        .child(
                            Button::new(("queue", i))
                                .ghost()
                                .small()
                                .disabled(!self.ready())
                                .tooltip(if q.running {
                                    "停止队列"
                                } else {
                                    "启动队列"
                                })
                                .icon(if q.running {
                                    IconName::Pause
                                } else {
                                    IconName::Play
                                })
                                .on_click(
                                    cx.listener(move |v, _, _, cx| v.execute(cmd.clone(), cx)),
                                ),
                        )
                        .when(self.mode == Mode::Owned, |r| {
                            r.child(
                                Button::new(("queue-order", i))
                                    .small()
                                    .ghost()
                                    .label("编排")
                                    .disabled(!self.ready())
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.show_queue_order(queue_name.clone(), w, cx)
                                    })),
                            )
                        }),
                );
            }
        }
        col()
            .w(px(198.))
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border)
            .child(div().p_4().child(brand(cx)))
            .child(
                col()
                    .id("navigation")
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h_0()
                    .px_3()
                    .pb_3()
                    .child(nav),
            )
            .child(
                row()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("settings")
                            .debug_selector(|| "settings".into())
                            .ghost()
                            .icon(IconName::Settings)
                            .disabled(self.submitting)
                            .label("设置")
                            .on_click(cx.listener(|v, _, w, cx| v.settings(w, cx))),
                    )
                    .child(
                        Button::new("refresh")
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .tooltip("刷新列表")
                            .disabled(self.submitting)
                            .on_click(cx.listener(|v, _, _, cx| {
                                if v.mode == Mode::Demo {
                                    v.status = "模拟列表已刷新".into();
                                    cx.notify();
                                } else {
                                    v.refresh(cx);
                                }
                            })),
                    ),
            )
    }
    fn summary(&self, counts: &Counts, cx: &App) -> Div {
        let metrics = [
            ("当前速度", speed(self.list.speed)),
            ("下载中", counts.status(Status::Downloading).to_string()),
            ("已完成", counts.status(Status::Complete).to_string()),
            (
                "可用空间",
                self.list.free.map(bytes).unwrap_or_else(|| "未知".into()),
            ),
        ];
        row()
            .h(px(46.))
            .flex_shrink_0()
            .rounded(px(10.))
            .border_1()
            .border_color(cx.theme().border)
            .child(
                row()
                    .h_full()
                    .w_full()
                    .children(metrics.into_iter().enumerate().map(|(i, (name, value))| {
                        row()
                            .h(px(20.))
                            .flex_1()
                            .min_w_0()
                            .justify_between()
                            .px_3()
                            .gap_2()
                            .when(i > 0, |el| el.border_l_1().border_color(cx.theme().border))
                            .child(hint(name, cx).flex_shrink_0())
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(value),
                            )
                    })),
            )
    }

    fn batch(&self, cx: &mut Context<Self>) -> Div {
        let mut result = row().gap_1().child(hint("全部任务", cx).pr_2());
        for (action, label) in [
            (Action::Pause, "全部暂停"),
            (Action::Start, "全部继续"),
            (Action::Remove, "清理已完成"),
        ] {
            let ids = self
                .list
                .downloads
                .iter()
                .filter(|d| match action {
                    Action::Pause => d.status == Status::Downloading,
                    Action::Start => matches!(d.status, Status::Stopped | Status::Error),
                    _ => d.status == Status::Complete,
                })
                .map(|d| d.id)
                .collect::<Vec<_>>();
            result = result.child(
                Button::new(label)
                    .debug_selector(move || label.into())
                    .small()
                    .ghost()
                    .label(label)
                    .disabled(!self.ready() || ids.is_empty())
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if action == Action::Remove {
                            v.open_panel(
                                Page::Confirm {
                                    action,
                                    ids: ids.clone(),
                                    title: format!("共 {} 条已完成记录", ids.len()),
                                    detail: "包含当前筛选范围以外的已完成任务。".into(),
                                },
                                w,
                                cx,
                            );
                        } else {
                            v.execute(Command::Act(action, ids.clone()), cx);
                        }
                    })),
            );
        }
        result
    }
    pub(super) fn home(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let counts = Counts::of(&self.list);
        let search = value(&self.search, cx);
        let indices = self.filter.indices(&self.list, &search, &self.arrivals);
        let header = row()
            .px_5()
            .py_4()
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.filter.label(&self.list).to_string()),
                    )
                    .child(hint(
                        format!(
                            "显示 {} 项，共 {} 项",
                            indices.len(),
                            self.list.downloads.len()
                        ),
                        cx,
                    )),
            )
            .when(self.arrivals.count() > 0, |el| {
                el.child(
                    Button::new("recent")
                        .debug_selector(|| "recent".into())
                        .small()
                        .when(self.filter == Filter::Recent, |b| b.primary())
                        .label(format!("本次新增 {}", self.arrivals.count()))
                        .tooltip("查看与当前 MDM 连接后新增的任务")
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.filter = Filter::Recent;
                            set(&v.search, "", w, cx);
                            v.top();
                            cx.notify();
                        })),
                )
            })
            .child(
                div().w(px(230.)).child(
                    quiet_input(&self.search, "搜索文件或地址", false, window, cx)
                        .prefix(IconName::Search),
                ),
            )
            .when(self.mode == Mode::Owned, |r| {
                r.child(
                    Button::new("open-rss")
                        .small()
                        .label("RSS")
                        .disabled(!self.ready())
                        .on_click(cx.listener(|v, _, w, cx| v.open_rss(w, cx))),
                )
            })
            .child(
                marine_primary(Button::new("add"), self.ready(), cx)
                    .debug_selector(|| "add".into())
                    .icon(IconName::Plus)
                    .label("添加下载")
                    .disabled(!self.ready())
                    .on_click(cx.listener(|v, _, w, cx| v.add_page(w, cx))),
            );
        let table = col()
            .flex_1()
            .min_h_0()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .overflow_hidden()
            .child(
                row()
                    .px_4()
                    .py_2()
                    .bg(cx.theme().muted)
                    .gap_3()
                    .child(hint("文件与来源", cx).flex_1())
                    .child(hint("进度", cx).w(px(153.)))
                    .child(hint("状态", cx).w(px(92.)))
                    .child(hint("操作", cx).w(px(112.))),
            );
        let table = if indices.is_empty() {
            table.child(motion::reveal(
                "empty-downloads",
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(IconName::Inbox)
                    .child(if search.is_empty() {
                        "这个分类还没有下载"
                    } else {
                        "没有匹配的下载"
                    })
                    .child(
                        Button::new("show-all")
                            .label("查看全部")
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.filter = Filter::All;
                                set(&v.search, "", w, cx);
                                v.top();
                                cx.notify();
                            })),
                    ),
            ))
        } else {
            table.child(
                uniform_list(
                    "downloads",
                    indices.len(),
                    cx.processor(move |view, range: std::ops::Range<usize>, win, cx| {
                        range
                            .filter_map(|i| {
                                indices.get(i).and_then(|&n| view.list.downloads.get(n))
                            })
                            .map(|item| view.download_row(item, win, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0(),
            )
        };
        row()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(self.sidebar(&counts, cx))
            .child(
                col().h_full().flex_1().min_w_0().child(header).child(
                    col()
                        .flex_1()
                        .min_h_0()
                        .px_5()
                        .py_4()
                        .gap_3()
                        .when_some(self.issue, |el, issue| {
                            el.child(motion::reveal(
                                "queue-error",
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().danger)
                                    .child(format!("{} · 暂停操作，正在自动重试", issue.title())),
                            ))
                        })
                        .child(self.summary(&counts, cx))
                        .child(self.batch(cx))
                        .child(table),
                ),
            )
    }

    fn download_row(
        &self,
        d: &Download,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = d.id;
        let progress = d.progress();
        // Virtualization scopes this state to mounted rows. First paint adopts the real value.
        // Use a separate identity for changed totals so restoring a task is not a fictitious transfer.
        let paint = if d.status == Status::Downloading
            && let Some(actual) = progress
        {
            transition(
                (
                    gpui::ElementId::from(("transfer-bar", id)),
                    d.size.unwrap_or(0).to_string(),
                ),
                actual,
                Transition::new(motion::SURFACE).easing(Easing::EaseOut),
                window,
                cx,
            )
        } else {
            progress.unwrap_or(0.)
        };
        let dark = cx.theme().is_dark();
        let tint = match d.status {
            Status::Complete => {
                if dark {
                    rgb(0x84d5a8)
                } else {
                    rgb(0x237344)
                }
            }
            Status::Error => {
                if dark {
                    rgb(0xffaba6)
                } else {
                    rgb(0xa33c34)
                }
            }
            Status::Downloading => {
                if dark {
                    rgb(0x9bc4f7)
                } else {
                    rgb(0x285c94)
                }
            }
            _ => cx.theme().muted_foreground.into(),
        };
        // State labels and hues change immediately; only the dot's emphasis settles.
        // Initial mounts/scrolls adopt the target instead of replaying a row entrance.
        let state_strength = match d.status {
            Status::Downloading | Status::Error => 1.0f32,
            Status::Complete => 0.92,
            Status::Queued => 0.82,
            Status::Stopped => 0.74,
            Status::Unknown => 0.70,
        };
        let dot = transition(
            (gpui::ElementId::from(("row-signal", id)), "strength"),
            state_strength,
            Transition::new(motion::TOUCH).easing(Easing::EaseOut),
            window,
            cx,
        );
        let size = d.size.map(bytes).unwrap_or_else(|| "未知".into());
        let reading = format!("{} / {size}", bytes(d.downloaded));
        let reading = progress
            .filter(|_| d.status != Status::Queued)
            .map_or(reading.clone(), |p| format!("{:.0}% · {reading}", p * 100.));
        let category = self
            .list
            .categories
            .iter()
            .find(|cat| cat.key == d.category)
            .map(Category::label)
            .unwrap_or(&d.category);
        let source = if category.is_empty() {
            d.source()
        } else {
            format!("{category} · {}", d.source())
        };
        let detail = match &d.added {
            Some(added) if !added.is_empty() => format!("{source} · {added}"),
            _ => source,
        };
        let more = Button::new(("more", id))
            .debug_selector(move || format!("more-{id}"))
            .ghost()
            .small()
            .icon(IconName::Ellipsis)
            .tooltip("更多操作")
            .accessibility_label(format!("{} · 更多操作", d.file))
            .disabled(!self.ready())
            .dropdown_menu_with_anchor(Anchor::TopRight, {
                let owner = cx.weak_entity();
                move |menu, _, cx| {
                    let data = owner
                        .read_with(cx, |v, _| {
                            let task = v.list.downloads.iter().find(|task| task.id == id)?;
                            let ordinary = id < OWNED_FIRST_NON_FILE;
                            let owned = v.mode == Mode::Owned;
                            Some((
                                owned,
                                owned && ordinary && task.status == Status::Complete,
                                if owned {
                                    ordinary
                                } else {
                                    v.mode == Mode::Live && Path::new(&task.path).is_absolute()
                                },
                                task.status,
                                v.endpoint.clone(),
                                owned
                                    && ordinary
                                    && task.status == Status::Complete
                                    && super::archives::supported_name(&task.file),
                            ))
                        })
                        .ok()
                        .flatten();
                    let Some((owned, can_open, can_reveal, status, endpoint, can_extract)) = data
                    else {
                        return menu.label("此任务已不在列表中");
                    };
                    let open = owner.clone();
                    let reveal = owner.clone();
                    let extraction = owner.clone();
                    let ep = endpoint.clone();
                    let menu = menu
                        .when(owned, |menu| {
                            let open = open.clone();
                            let ep = ep.clone();
                            menu.item(
                                PopupMenuItem::new("打开文件")
                                    .icon(IconName::Folder)
                                    .disabled(!can_open)
                                    .on_click(move |_, _, cx| {
                                        let _ = open.update(cx, |v, cx| v.open_row(id, &ep, cx));
                                    }),
                            )
                        })
                        .item(
                            PopupMenuItem::new("在文件夹中显示")
                                .icon(IconName::FolderOpen)
                                .disabled(!can_reveal)
                                .on_click(move |_, _, cx| {
                                    let _ = reveal.update(cx, |v, cx| v.reveal_row(id, &ep, cx));
                                }),
                        )
                        .when(can_extract, |m| {
                            m.item(
                                PopupMenuItem::new("解压到新目录")
                                    .icon(IconName::FolderOpen)
                                    .on_click(move |_, window, cx| {
                                        let _ = extraction
                                            .update(cx, |v, cx| v.show_archive(id, window, cx));
                                    }),
                            )
                        })
                        .separator();
                    [
                        (Action::Remove, IconName::ListMinus),
                        (Action::Delete, IconName::Trash),
                    ]
                    .into_iter()
                    .fold(menu, |menu, (action, icon)| {
                        let owner = owner.clone();
                        let endpoint = endpoint.clone();
                        let item = PopupMenuItem::new(action.label())
                            .icon(icon)
                            .disabled(!action.available(status))
                            .on_click(move |_, window, cx| {
                                let _ = owner.update(cx, |v, cx| {
                                    v.confirm_row(id, action, &endpoint, window, cx)
                                });
                            });
                        menu.item(if action == Action::Delete {
                            item.danger()
                        } else {
                            item
                        })
                    })
                }
            });
        let mut controls = row().w(px(112.)).justify_end().gap_2();
        if let Some(action) = d.status.action() {
            let label = match d.status {
                Status::Queued => "开始",
                Status::Error => "重试",
                _ => action.label(),
            };
            controls = controls.child(
                Button::new(("toggle", id))
                    .small()
                    .secondary()
                    .disabled(!self.ready())
                    .debug_selector(move || format!("toggle-{id}"))
                    .icon(if action == Action::Pause {
                        IconName::Pause
                    } else {
                        IconName::Play
                    })
                    .label(label)
                    .accessibility_label(format!("{label} {}", d.file))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.execute(Command::Act(action, vec![id]), cx)
                    })),
            );
        }
        row()
            .id(("download-row", id))
            .h(px(70.))
            .w_full()
            .gap_3()
            .px_4()
            .border_b_1()
            .border_color(cx.theme().border)
            .hover(|el| el.bg(cx.theme().muted))
            .child(
                col()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(d.file.clone()),
                    )
                    .child(
                        hint(d.error.clone().unwrap_or(detail), cx)
                            .when(d.error.is_some(), |el| el.text_color(tint))
                            .truncate(),
                    ),
            )
            .child(
                col()
                    .gap_2()
                    .w(px(153.))
                    .child(download_progress(d, tint.into(), paint, cx))
                    .child(hint(reading, cx).truncate()),
            )
            .child(
                col()
                    .w(px(92.))
                    .gap_1()
                    .child(
                        row()
                            .gap_1p5()
                            .text_xs()
                            .text_color(tint)
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(tint.opacity(dot))
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(d.status.label()),
                            ),
                    )
                    .when(d.speed > 0, |el| {
                        el.child(hint(speed(d.speed), cx).pl(px(12.)))
                    }),
            )
            .child(controls.child(more))
    }

    fn confirm_row(
        &mut self,
        id: u64,
        action: Action,
        expected: &Option<Arc<Control>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ready() || self.endpoint != *expected || !matches!(self.page, Page::List) {
            return;
        }
        let Some(d) = self
            .list
            .downloads
            .iter()
            .find(|task| task.id == id && action.available(task.status))
        else {
            self.status = "任务的状态已改变，请重新选择。".into();
            cx.notify();
            return;
        };
        self.open_panel(
            Page::Confirm {
                action,
                ids: vec![id],
                title: d.file.clone(),
                detail: d.path.clone(),
            },
            window,
            cx,
        );
    }

    fn open_row(&mut self, id: u64, expected: &Option<Arc<Control>>, cx: &mut Context<Self>) {
        if self.mode == Mode::Owned {
            self.locate_owned(id, expected, LocationTarget::Open, cx);
        }
    }

    fn reveal_row(&mut self, id: u64, expected: &Option<Arc<Control>>, cx: &mut Context<Self>) {
        if self.mode == Mode::Owned {
            self.locate_owned(id, expected, LocationTarget::Reveal, cx);
            return;
        }
        if !self.ready()
            || self.mode != Mode::Live
            || self.endpoint != *expected
            || !matches!(self.page, Page::List)
        {
            return;
        }
        if let Some(task) = self.list.downloads.iter().find(|task| task.id == id)
            && Path::new(&task.path).is_absolute()
        {
            cx.reveal_path(Path::new(&task.path));
        }
    }

    fn locate_owned(
        &mut self,
        id: u64,
        expected: &Option<Arc<Control>>,
        target: LocationTarget,
        cx: &mut Context<Self>,
    ) {
        if !self.ready()
            || self.mode != Mode::Owned
            || self.endpoint != *expected
            || !matches!(self.page, Page::List)
        {
            return;
        }
        let Some(client) = self.owned.clone() else {
            self.status = "内置核心尚未启动".into();
            cx.notify();
            return;
        };
        self.submitting = true;
        self.status = "正在确认文件位置…".into();
        cx.notify();
        let task = cx.background_spawn(async move { client.resolve_download(id, target) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |view, cx| {
                view.submitting = false;
                match result {
                    Ok(location) => {
                        let path = PathBuf::from(&location.path);
                        if !path.is_absolute() {
                            view.status = "内置核心返回的文件位置无效".into();
                        } else if location.directory {
                            cx.open_with_system(&path);
                            view.status = "已打开下载目录".into();
                        } else if target == LocationTarget::Open {
                            cx.open_with_system(&path);
                            view.status = "已打开文件".into();
                        } else {
                            if cfg!(test) {
                                cx.open_with_system(&path);
                            } else {
                                cx.reveal_path(&path);
                            }
                            view.status = "已在文件夹中显示".into();
                        }
                    }
                    Err(error) => view.status = error,
                }
                cx.notify();
            });
        })
        .detach();
    }
}
