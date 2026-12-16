use super::*;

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
            .when(active, |b| b.bg(wash).text_color(accent))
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
                        ),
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
    fn stats(&self, counts: &Counts, cx: &App) -> Div {
        let list = &self.list;
        let count = |s| counts.status(s).to_string();
        let entries = [
            ("当前速度", speed(list.speed), IconName::ArrowDown),
            ("下载中", count(Status::Downloading), IconName::LoaderCircle),
            ("已完成", count(Status::Complete), IconName::CircleCheck),
            (
                "可用空间",
                list.free.map(bytes).unwrap_or_else(|| "未知".into()),
                IconName::HardDrive,
            ),
        ];
        row()
            .gap_3()
            .children(entries.into_iter().map(|(label, value, icon)| {
                col()
                    .gap_1()
                    .rounded_lg()
                    .flex_1()
                    .border_1()
                    .border_color(cx.theme().border)
                    .px_4()
                    .py_3()
                    .child(
                        row()
                            .gap_2()
                            .text_color(cx.theme().muted_foreground)
                            .child(icon)
                            .child(hint(label, cx)),
                    )
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(value),
                    )
            }))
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
    pub(super) fn home(&self, cx: &mut Context<Self>) -> Div {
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
                    Input::new(&self.search)
                        .prefix(IconName::Search)
                        .cleanable(true),
                ),
            )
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
                    .child(hint("状态", cx).w(px(80.)))
                    .child(hint("操作", cx).w(px(134.))),
            );
        let table = if indices.is_empty() {
            table.child(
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
            )
        } else {
            table.child(
                uniform_list(
                    "downloads",
                    indices.len(),
                    cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|i| {
                                indices.get(i).and_then(|&n| view.list.downloads.get(n))
                            })
                            .map(|item| view.download_row(item, cx))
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
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().danger)
                                    .child(format!("{} · 暂停操作，正在自动重试", issue.title())),
                            )
                        })
                        .child(self.stats(&counts, cx))
                        .child(self.batch(cx))
                        .child(table),
                ),
            )
    }

    fn download_row(&self, d: &Download, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = d.id;
        let progress = d.progress();
        let tint = match d.status {
            Status::Complete => cx.theme().success,
            Status::Error => cx.theme().danger,
            Status::Downloading => {
                if cx.theme().is_dark() {
                    rgb(0x82baff).into()
                } else {
                    rgb(0x2765ac).into()
                }
            }
            _ => cx.theme().muted_foreground,
        };
        let sizes = if let Some(n) = d.size {
            format!("{} / {}", bytes(d.downloaded), bytes(n))
        } else {
            format!("{} / 未知", bytes(d.downloaded))
        };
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
            format!("{} · {}", category, d.source())
        };
        let detail = match &d.added {
            Some(added) if !added.is_empty() => format!("{source} · {added}"),
            _ => source,
        };
        let mut actions = row().w(px(134.)).justify_end().gap_1();
        if let Some(action) = d.status.action() {
            actions = actions.child(
                Button::new(("toggle", id))
                    .ghost()
                    .small()
                    .disabled(!self.ready())
                    .debug_selector(move || format!("toggle-{id}"))
                    .icon(if action == Action::Pause {
                        IconName::Pause
                    } else {
                        IconName::Play
                    })
                    .tooltip(if d.status == Status::Queued {
                        "立即开始"
                    } else {
                        action.label()
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.execute(Command::Act(action, vec![id]), cx)
                    })),
            );
        }
        let path = d.path.clone();
        actions = actions.child(
            Button::new(("reveal", id))
                .ghost()
                .small()
                .icon(IconName::FolderOpen)
                .tooltip(if self.mode == Mode::Live {
                    "在文件夹中显示"
                } else {
                    "模拟模式下没有实际文件"
                })
                .disabled(
                    !self.ready() || self.mode != Mode::Live || !Path::new(&path).is_absolute(),
                )
                .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(Path::new(&path)))),
        );
        for (action, icon) in [
            (Action::Remove, IconName::ListMinus),
            (Action::Delete, IconName::Trash),
        ] {
            let file = d.file.clone();
            let path = d.path.clone();
            actions = actions.child(
                Button::new(format!("{action:?}-{id}"))
                    .debug_selector(move || format!("{action:?}-{id}"))
                    .ghost()
                    .small()
                    .icon(icon)
                    .tooltip(if action.available(d.status) {
                        action.label()
                    } else {
                        "请先暂停任务"
                    })
                    .disabled(!self.ready() || !action.available(d.status))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.open_panel(
                            Page::Confirm {
                                action,
                                ids: vec![id],
                                title: file.clone(),
                                detail: path.clone(),
                            },
                            w,
                            cx,
                        );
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
                            .font_weight(FontWeight::MEDIUM)
                            .child(d.file.clone()),
                    )
                    .child(
                        hint(d.error.clone().unwrap_or(detail), cx)
                            .when(d.error.is_some(), |el| el.text_color(cx.theme().danger))
                            .truncate(),
                    ),
            )
            .child(
                col()
                    .gap_2()
                    .w(px(153.))
                    .child(
                        row().h(px(5.)).rounded_full().bg(cx.theme().muted).child(
                            div()
                                .h_full()
                                .rounded_full()
                                .w(relative(progress.unwrap_or(0.)))
                                .bg(tint),
                        ),
                    )
                    .child(hint(sizes, cx).truncate()),
            )
            .child(
                col()
                    .w(px(80.))
                    .gap_1()
                    .text_xs()
                    .child(
                        div()
                            .text_color(tint)
                            .font_weight(FontWeight::MEDIUM)
                            .child(if d.speed > 0 {
                                progress
                                    .map(|p| format!("{} {:.0}%", d.status.label(), p * 100.))
                                    .unwrap_or_else(|| d.status.label().to_owned())
                            } else {
                                d.status.label().to_owned()
                            }),
                    )
                    .child(hint(
                        if d.speed > 0 {
                            speed(d.speed)
                        } else {
                            progress
                                .map(|p| format!("{:.0}%", 100. * p))
                                .unwrap_or_else(|| "—".into())
                        },
                        cx,
                    )),
            )
            .child(actions)
    }
}
