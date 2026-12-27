use super::*;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{alert::Alert, switch::Switch};

pub(super) fn panel(
    title: &'static str,
    subtitle: &str,
    fields: Div,
    buttons: Div,
    status: &str,
    close: Button,
    cx: &App,
) -> Div {
    col()
        .size_full()
        .child(
            row()
                .flex_shrink_0()
                .px_6()
                .py_5()
                .gap_4()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .gap_1()
                        .child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(hint(subtitle, cx)),
                )
                .child(close),
        )
        .child(
            col()
                .id("form-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .py_5()
                .px_6()
                .child(fields),
        )
        .child(
            col()
                .gap_2()
                .flex_shrink_0()
                .px_6()
                .py_4()
                .border_t_1()
                .border_color(cx.theme().border)
                .when(!status.is_empty(), |el| {
                    el.child(motion::reveal("panel-status", hint(status, cx)))
                })
                .child(row().justify_end().child(buttons)),
        )
}

fn group(title: &'static str, ctrl: impl IntoElement) -> Div {
    col()
        .gap_2()
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .child(ctrl)
}

impl Dashboard {
    fn update_summary(&self) -> String {
        match &self.update {
            UpdateState::Idle => {
                format!("当前版本 v{}，尚未检查更新。", updater::displayed_version())
            }
            UpdateState::Checking => "正在检查 GitHub Releases…".into(),
            UpdateState::UpToDate => {
                format!("当前版本 v{}，已是最新版本。", updater::displayed_version())
            }
            UpdateState::Available(release) => format!(
                "发现新版本 v{}（当前 v{}）。",
                release.version,
                updater::displayed_version()
            ),
            UpdateState::Downloading(release) => {
                format!("正在下载并校验 v{}…", release.version)
            }
            UpdateState::Staged(release, _) => {
                format!("新版本 v{} 已下载并校验，可以重启更新。", release.version)
            }
            UpdateState::Applying(release) => {
                format!("正在安装 v{}，程序即将重启…", release.version)
            }
            UpdateState::Error(error) => format!("更新失败：{error}"),
        }
    }

    fn update_action_label(&self) -> String {
        match &self.update {
            UpdateState::Checking => "正在检查…".into(),
            UpdateState::Downloading(release) => format!("正在下载 v{}…", release.version),
            UpdateState::Applying(release) => format!("正在安装 v{}…", release.version),
            UpdateState::Staged(release, _) => format!("重启并更新 v{}", release.version),
            UpdateState::Available(_) => "下载更新".into(),
            UpdateState::Idle | UpdateState::UpToDate | UpdateState::Error(_) => "检查更新".into(),
        }
    }

    pub(super) fn back(&self, cx: &mut Context<Self>) -> Button {
        Button::new("cancel")
            .debug_selector(|| "cancel".into())
            .label("取消")
            .disabled(self.submitting)
            .on_click(cx.listener(|v, _, w, cx| v.cancel_panel(w, cx)))
    }
    pub(super) fn panel_close(&self, cx: &mut Context<Self>) -> Button {
        Button::new("dismiss-panel")
            .small()
            .ghost()
            .icon(IconName::Close)
            .accessibility_label("关闭面板")
            .tooltip("关闭面板 (Esc)")
            .disabled(self.submitting || self.closing)
            .on_click(cx.listener(|v, _, w, cx| v.cancel_panel(w, cx)))
    }

    fn dir_field(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        group(
            "保存目录",
            row()
                .gap_2()
                .child(div().flex_1().min_w_0().child(quiet_input(
                    &self.directory,
                    "保存目录",
                    self.submitting,
                    window,
                    cx,
                )))
                .when(matches!(self.mode, Mode::Live | Mode::Owned), |line| {
                    line.child(
                        Button::new("choose")
                            .icon(IconName::FolderOpen)
                            .label("选择")
                            .disabled(self.submitting)
                            .on_click(cx.listener(|v, _, w, cx| v.pick_dir(w, cx))),
                    )
                }),
        )
    }
    fn update_notice(&self) -> Div {
        let summary = self.update_summary();
        let status = div().debug_selector(|| "update-status".into());
        match &self.update {
            UpdateState::Error(_) => {
                status.child(Alert::error("update-alert", summary).title("更新遇到问题"))
            }
            UpdateState::Staged(..) => {
                status.child(Alert::success("update-alert", summary).title("更新包已就绪"))
            }
            UpdateState::Available(_) => {
                status.child(Alert::info("update-alert", summary).title("发现新版"))
            }
            _ => status.child(summary),
        }
    }

    fn transfers_form(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let mut controls = col().gap_3();
        if let Some(cfg) = &self.transfer_draft {
            let busy = self.transfer_busy || self.submitting || self.closing;
            let kind = match &cfg.proxy {
                ProxyMode::Direct => 0,
                ProxyMode::System => 1,
                ProxyMode::Manual(_) => 2,
            };
            controls = controls
                .child(group("每任务连接数", quiet_input(&self.transfer_connections, "每任务连接数", busy, window, cx)))
                .child(group("每队列同时下载数", quiet_input(&self.transfer_queue, "每队列同时下载数", busy, window, cx)))
                .child(group("普通文件总限速（KiB/s，0 不限）", quiet_input(&self.transfer_speed, "总限速", busy, window, cx)))
                .child(group("代理", row().gap_2().children(
                    ["直连", "跟随系统", "手动"].into_iter().enumerate().map(|(id, label)| {
                        Button::new(("proxy", id)).label(label).small().disabled(busy)
                            .when(id == kind, |b| b.primary())
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(cfg) = &mut v.transfer_draft {
                                    cfg.proxy = match id { 1 => ProxyMode::System,
                                        2 => ProxyMode::Manual(String::new()), _ => ProxyMode::Direct };
                                }
                                cx.notify();
                            }))
                    })
                )))
                .when(kind == 2, |el| el.child(quiet_input(&self.transfer_proxy, "代理地址", busy, window, cx)))
                .child(Switch::new("ftp-passive").label("FTP 被动模式").checked(cfg.ftp_passive)
                    .disabled(busy)
                    .on_change(cx.listener(|v, yes, _, cx| {
                        if let Some(cfg) = &mut v.transfer_draft { cfg.ftp_passive = *yes; }
                        cx.notify();
                    })))
                .child(hint("总限速即时生效；代理和连接数用于之后启动的任务。FTP 仅接受直连，不会绕过所选代理。", cx))
                .child(Button::new("save-transfers").primary().small().label("应用传输设置")
                    .disabled(busy).on_click(cx.listener(|v, _, w, cx| v.save_transfer_form(w, cx))));
        } else if !self.transfer_busy {
            controls = controls.child(
                Button::new("reload-transfers")
                    .small()
                    .label("重新读取传输设置")
                    .on_click(cx.listener(|v, _, w, cx| v.run_transfer_settings(None, w, cx))),
            );
        }
        controls.when(!self.transfer_note.is_empty(), |el| {
            el.child(hint(self.transfer_note.clone(), cx))
        })
    }

    #[cfg(feature = "edge-handoff")]
    fn browser_settings(&self, cx: &mut Context<Self>) -> Div {
        if self.mode == Mode::Owned && cfg!(feature = "standalone-distribution") {
            col()
                .gap_2()
                .child(
                    Switch::new("browser-takeover-toggle")
                        .label("启用 Edge / Chrome 下载接管")
                        .checked(self.draft_browser_takeover)
                        .disabled(self.submitting || self.closing)
                        .on_change(cx.listener(|view, checked, _, cx| {
                            view.draft_browser_takeover = *checked;
                            cx.notify();
                        })),
                )
                .child(
                    Switch::new("browser-wake-on-download")
                        .label("关闭窗口后，允许下载临时唤起浮槎")
                        .checked(self.draft_browser_wake && self.draft_browser_takeover)
                        .disabled(!self.draft_browser_takeover || self.submitting || self.closing)
                        .on_change(cx.listener(|view, checked, _, cx| {
                            view.draft_browser_wake = *checked;
                            cx.notify();
                        })),
                )
                .child(hint(
                    "仅在接管下载时启动到托盘，不更改开机启动。未启用托盘保活时，下载结束并空闲后会自动退出。", cx,
                ))
                .child(hint(
                    "保存后仅登记浮槎自己的原生宿主，不改动 MDM、浏览器扩展或登录数据。",
                    cx,
                ))
                .child(hint(
                    format!(
                        "扩展目录：{}",
                        crate::browser_integration::Paths::extension_display_path()
                    ),
                    cx,
                ))
                .child(
                    Button::new("open-browser-extension")
                        .small()
                        .label("打开扩展目录")
                        .disabled(self.submitting || self.closing)
                        .on_click(cx.listener(|view, _, _, cx| view.open_browser_extension(cx))),
                )
                .child(hint(
                    "首次使用请在 Edge 或 Chrome 扩展管理页开启开发者模式，加载上述目录中的解压缩扩展，再保存并启用。宿主不可用或核心拒绝时，浏览器会继续下载。",
                    cx,
                ))
                .when(!self.browser_note.is_empty(), |col| {
                    col.child(hint(self.browser_note.clone(), cx))
                })
        } else {
            col().child(hint(
                if self.mode == Mode::Owned {
                    "当前构建未接入独立浏览器接管，不会改动原有扩展。"
                } else {
                    "模拟或离线模式不会读取本机扩展联络记录。"
                },
                cx,
            ))
        }
    }

    #[cfg(not(feature = "edge-handoff"))]
    fn browser_settings(&self, cx: &mut Context<Self>) -> Div {
        col().child(hint(
            if self.mode == Mode::Owned {
                "当前构建未接入独立浏览器接管，不会改动原有扩展。"
            } else {
                "模拟或离线模式不会读取本机扩展联络记录。"
            },
            cx,
        ))
    }

    #[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
    fn desktop_settings(&self, cx: &mut Context<Self>) -> Div {
        col()
            .gap_2()
            .child(
                Switch::new("background-keep-alive-toggle")
                    .label("关闭窗口后继续在托盘运行")
                    .checked(self.draft_background_keep_alive)
                    .disabled(self.submitting || self.closing)
                    .on_change(cx.listener(|view, checked, _, cx| {
                        view.draft_background_keep_alive = *checked;
                        cx.notify();
                    })),
            )
            .child(hint(
                "默认关闭。开启后点击关闭只隐藏窗口，下载与浏览器接管继续运行；请用托盘菜单“退出浮槎”安全关闭内置核心。",
                cx,
            ))
            .child(
                Switch::new("startup-toggle")
                    .label("登录 Windows 时自动启动")
                    .checked(self.draft_startup)
                    .disabled(self.submitting || self.closing)
                    .on_change(cx.listener(|view, checked, _, cx| {
                        view.draft_startup = *checked;
                        cx.notify();
                    })),
            )
            .child(hint(
                "默认关闭。启动项指向稳定入口 fucha-gpui.exe 并带 --fucha-startup，隐藏启动到托盘；更新后路径保持不变。",
                cx,
            ))
            .when(!self.desktop.tray_available(), |el| {
                el.child(hint(
                    "当前系统托盘不可用；关闭窗口仍会安全退出内置核心，开机启动会直接显示窗口。",
                    cx,
                ))
            })
    }

    #[cfg(not(all(target_os = "windows", feature = "standalone-distribution")))]
    fn desktop_settings(&self, _cx: &mut Context<Self>) -> Div {
        col()
    }

    pub(super) fn settings_form(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let dark = cx.theme().is_dark();
        let fields = col()
            .gap_5()
            .child(self.dir_field(window, cx))
            .child(hint(
                if self.mode == Mode::Owned {
                    "此默认下载目录由浮槎独立核心保存；添加页可只为下一次下载临时改目录，不会改动旧 MDM 数据。"
                } else {
                    "仅在原生端新建任务时预填此目录。留空时按下载核心的分类规则保存。"
                },
                cx,
            ))
            .when(self.mode == Mode::Owned, |el| el
                .child(group("下载核心 · 传输", self.transfers_form(window, cx)))
                .child(group("媒体组件准备", self.media_tools_form(cx))))
            .child(group(
                "版本与更新",
                col()
                    .gap_2()
                    .child(
                        Switch::new("update-auto")
                            .label("自动更新")
                            .checked(self.draft_auto_update)
                            .disabled(self.submitting || (cfg!(feature = "standalone") && !self.uses_owned_update_channel()))
                            .on_change(cx.listener(|view, enabled, _, cx| {
                                view.draft_auto_update = *enabled;
                                cx.notify();
                            })),
                    )
                    .child(hint(
                        if self.mode == Mode::Owned || cfg!(feature = "standalone") {
                            "独立版开发构建不使用旧版预览更新通道。"
                        } else if !self.updates_supported() {
                            "自动更新目前仅支持 Windows x64 预览版。"
                        } else if self.mode == Mode::Offline {
                            "离线模式不会访问网络；自动更新会在模拟或连接模式中生效。"
                        } else if !self.draft_auto_update {
                            "关闭后只在点击“检查更新”时访问 GitHub。"
                        } else {
                            "启动 3 秒后及每 24 小时检查 GitHub Releases；发现新版本后自动下载并校验，由你确认重启安装。"
                        },
                        cx,
                    ))
                    .child(self.update_notice())
                    .child(
                        row()
                            .gap_2()
                            .child(
                                Button::new("update-action")
                                    .debug_selector(|| "update-action".into())
                                    .label(self.update_action_label())
                                    .small()
                                    .disabled(
                                        !self.updates_supported()
                                            || self.update.is_busy()
                                            || self.mode == Mode::Offline,
                                    )
                                    .when(
                                        matches!(
                                            &self.update,
                                            UpdateState::Available(_) | UpdateState::Staged(..)
                                        ),
                                        |button| button.primary(),
                                    )
                                    .on_click(cx.listener(|view, _, _, cx| view.update_action(cx))),
                            )
                            .child(hint("通过 GitHub Releases 获取 Windows x64 更新。", cx)),
                    ),
            ))
            .child(group(
                "外观",
                row()
                    .gap_2()
                    .child(
                        Button::new("theme-light")
                            .label("浅色")
                            .icon(IconName::Sun)
                            .when(!dark, |b| b.primary())
                            .on_click(cx.listener(|_, _, w, cx| {
                                preview_theme(ThemeMode::Light, w, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("theme-dark")
                            .label("深色")
                            .icon(IconName::Moon)
                            .when(dark, |b| b.primary())
                            .on_click(cx.listener(|_, _, w, cx| {
                                preview_theme(ThemeMode::Dark, w, cx);
                                cx.notify();
                            })),
                    ),
            ))
            .child(group(
                "界面动效",
                col()
                    .gap_2()
                    .child(
                        Switch::new("motion-toggle")
                            .label("减少动态效果")
                            .checked(self.draft_reduce_motion)
                            .disabled(self.submitting)
                            .on_change(cx.listener(|view, checked, _, cx| {
                                view.draft_reduce_motion = *checked;
                                motion::preference(*checked, cx);
                                cx.notify();
                            })),
                    )
                    .child(hint("开启后按钮、筛选、进度反馈与面板切换均即时完成；关闭时仍遵循系统偏好。", cx)),
            ))
            .when(self.mode == Mode::Live, |el| {
                let state = self.issue.map(Issue::title).unwrap_or_else(|| {
                    if self.endpoint.is_some() {
                        "已连接本机 MDM"
                    } else {
                        "正在连接…"
                    }
                });
                el.child(group(
                    "MDM 连接",
                    col().gap_2().child(state).child(self.edge_summary(cx)),
                ))
            })
            .when(self.mode != Mode::Live, |el| {
                el.child(group("浏览器接管", self.browser_settings(cx)))
            })
            .when(
                self.mode == Mode::Owned
                    && cfg!(all(target_os = "windows", feature = "standalone-distribution")),
                |el| el.child(group("后台与启动", self.desktop_settings(cx))),
            )
            .child(hint(
                if self.mode == Mode::Owned {
                    "传输设置只由浮槎自己的内置核心读取。"
                } else {
                    "浮槎原生端不会启动或重启外部下载核心，也不会更改 MDM 设置。"
                },
                cx,
            ));
        let actions = row()
            .gap_2()
            .child(
                Button::new("prefs-back")
                    .label("取消")
                    .on_click(cx.listener(|v, _, w, cx| v.cancel_panel(w, cx))),
            )
            .child(
                marine_primary(Button::new("prefs-save"), !self.closing, cx)
                    .debug_selector(|| "prefs-save".into())
                    .label("保存偏好")
                    .disabled(self.submitting)
                    .on_click(cx.listener(|v, _, _, cx| v.save(cx))),
            );
        panel(
            "设置",
            "原生端偏好",
            fields,
            actions,
            &self.status,
            self.panel_close(cx),
            cx,
        )
    }
    pub(super) fn add_form(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let selection = self.category.as_ref().map_or("自动识别", |key| {
            self.list
                .categories
                .iter()
                .find(|category| &category.key == key)
                .map_or("分类已不可用", Category::label)
        });
        let categories = Button::new("category-picker")
            .debug_selector(|| "category-picker".into())
            .label(selection.to_owned())
            .accessibility_label(format!("分类：{selection}"))
            .dropdown_caret(true)
            .disabled(self.submitting)
            .dropdown_menu({
                let owner = cx.weak_entity();
                move |menu, _, cx| {
                    let choices = owner
                        .read_with(cx, |v, _| {
                            let mut choices =
                                vec![(None, "自动识别".to_owned(), v.category.is_none())];
                            choices.extend(v.list.categories.iter().map(|cat| {
                                let key = Some(cat.key.clone());
                                let selected = v.category == key;
                                (key, cat.label().to_owned(), selected)
                            }));
                            choices
                        })
                        .unwrap_or_default();
                    choices
                        .into_iter()
                        .fold(menu, |menu, (key, label, selected)| {
                            let owner = owner.clone();
                            menu.item(PopupMenuItem::new(label).checked(selected).on_click(
                                move |_, _, cx| {
                                    let _ = owner.update(cx, |v, cx| {
                                        if !v.submitting
                                            && !v.closing
                                            && matches!(v.page, Page::Add)
                                            && key.as_ref().is_none_or(|k| {
                                                v.list.categories.iter().any(|c| &c.key == k)
                                            })
                                        {
                                            v.category = key.clone();
                                            cx.notify();
                                        }
                                    });
                                },
                            ))
                        })
                }
            });
        let fields = col()
            .gap_4()
            .child(group(
                "下载地址",
                quiet_input(&self.url, "下载地址", self.submitting, window, cx),
            ))
            .child(group(
                "另存为",
                quiet_input(&self.name, "另存为", self.submitting, window, cx),
            ))
            .child(self.dir_field(window, cx))
            .child(group("分类", row().w_full().child(categories)))
            .child(group(
                "开始时间",
                row().gap_2().children(
                    [(false, "立即下载"), (true, "稍后下载 · 加入主队列")]
                        .into_iter()
                        .map(|(later, title)| {
                            Button::new(title)
                                .label(title)
                                .small()
                                .disabled(self.submitting)
                                .when(later == self.later, |b| b.primary())
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.later = later;
                                    cx.notify();
                                }))
                        }),
                ),
            ))
            .when(self.mode == Mode::Owned, |el| {
                el.child(
                    Button::new("open-torrent")
                        .small()
                        .label("打开 BT 任务（种子 / 磁链）")
                        .disabled(self.submitting || self.closing)
                        .on_click(cx.listener(|v, _, w, cx| v.open_torrent(w, cx))),
                )
                .child(
                    Button::new("open-public-media")
                        .small()
                        .label("添加公开视频 / 图库")
                        .disabled(self.submitting || self.closing || !cfg!(windows))
                        .on_click(cx.listener(|v, _, w, cx| v.open_panel(Page::Media, w, cx))),
                )
            })
            .when_some(self.issue, |el, issue| el.child(hint(issue.guidance(), cx)));
        let buttons = row().gap_2().child(self.back(cx)).child(
            marine_primary(Button::new("submit"), self.ready(), cx)
                .debug_selector(|| "submit".to_string())
                .disabled(!self.ready())
                .label(if self.mode == Mode::Demo {
                    "添加模拟任务"
                } else if self.later {
                    "加入队列"
                } else {
                    "开始下载"
                })
                .on_click(cx.listener(|v, _, w, cx| v.submit_add(w, cx))),
        );
        panel(
            "添加下载",
            if self.mode == Mode::Owned {
                "支持 HTTP、HTTPS、FTP；种子或磁链请打开 BT 任务面板。"
            } else {
                "支持 HTTP、HTTPS、FTP 和磁力链接。"
            },
            fields,
            buttons,
            &self.status,
            self.panel_close(cx),
            cx,
        )
    }
    pub(super) fn confirm(
        &self,
        action: Action,
        ids: &[u64],
        title: &str,
        detail: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let valid = ids.iter().all(|id| {
            self.list
                .downloads
                .iter()
                .any(|d| d.id == *id && action.available(d.status))
        });
        let ids = ids.to_vec();
        let fields = col()
            .gap_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_owned()),
            )
            .child(div().child(detail.to_owned()))
            .when(!self.ready() || !valid, |el| {
                el.child(hint("任务状态已改变或正在等待核心响应。", cx))
            });
        let buttons =
            row().gap_2().child(self.back(cx)).child(
                Button::new("confirm")
                    .debug_selector(|| "confirm".into())
                    .danger()
                    .disabled(!self.ready() || !valid)
                    .label(if action == Action::Delete {
                        "确认删除文件"
                    } else {
                        "确认移除记录"
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.execute(Command::Act(action, ids.clone()), cx)
                    })),
            );
        let detail = match (self.mode, action) {
            (Mode::Owned, Action::Delete) => {
                "删除与任务身份一致的完成文件及可确认归属的续传数据；替换、链接或无法验证的文件会保留并跳过。此操作不可撤销。"
            }
            (Mode::Owned, _) => {
                "从列表移除任务记录；已完成的下载文件保留，仅清理可确认属于该任务的续传数据。"
            }
            (_, Action::Delete) => "同时从磁盘删除文件，此操作不可撤销。",
            _ => "仅从下载列表移除，磁盘上的文件不会删除。",
        };
        panel(
            action.label(),
            detail,
            fields,
            buttons,
            &self.status,
            self.panel_close(cx),
            cx,
        )
    }
    fn edge_summary(&self, cx: &App) -> Div {
        let state = self.browser_history.edge;
        col()
            .debug_selector(|| "edge-history".into())
            .gap_1()
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("Microsoft Edge · {}", state.label())),
            )
            .child(hint(
                "仅表示该 MDM 数据目录中的历史记录，不代表扩展现在能接管下载。",
                cx,
            ))
            .when(state == EdgeHistory::NotSeen, |el| {
                el.child(hint(
                    "可在 Edge 的扩展页面确认 MDM 扩展已启用，再点一下浏览器工具栏上的 MDM 图标。",
                    cx,
                ))
            })
            .when(!self.browser_history.browsers.is_empty(), |el| {
                el.child(hint(
                    format!(
                        "曾联络的浏览器：{}",
                        self.browser_history.browsers.join(" · ")
                    ),
                    cx,
                ))
            })
    }

    pub(super) fn connection(&self, cx: &mut Context<Self>) -> Div {
        let offline = self.mode == Mode::Offline;
        let owned = self.mode == Mode::Owned;
        let (title, message) = if offline {
            ("尚未连接下载核心", "这是离线预览，不会访问任何本机核心。")
        } else if let Some(issue) = self.issue {
            (issue.title(), issue.guidance())
        } else if owned {
            (
                "正在启动浮槎内置核心…",
                "只连接同目录的浮槎核心，不会查找旧 MDM。",
            )
        } else {
            (
                "正在连接本机 MDM…",
                "浮槎通过当前机器上的 MDM 读取下载列表。",
            )
        };
        let content = col()
            .gap_4()
            .w_full()
            .max_w(px(514.))
            .child(super::dashboard::brand(cx))
            .child(
                col()
                    .gap_2()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(hint(message, cx)),
            )
            .when(offline, |el| {
                el.child(
                    Button::new("demo")
                        .debug_selector(|| "demo".into())
                        .primary()
                        .label("进入模拟模式")
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.mode = Mode::Demo;
                            v.list = demo::fixture();
                            v.next_id = v.list.downloads.len() as u64 + 1;
                            v.maybe_auto_check(cx);
                            cx.notify();
                        })),
                )
            })
            .when(!offline, |el| {
                el.child(
                    col()
                        .gap_3()
                        .pt_4()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .when(!owned, |col| col.child(self.edge_summary(cx)))
                        .child(
                            row()
                                .gap_3()
                                .child(
                                    Button::new("retry")
                                        .debug_selector(|| "retry".into())
                                        .icon(IconName::RefreshCw)
                                        .label("重新检查")
                                        .disabled(self.polling)
                                        .on_click(cx.listener(|v, _, _, cx| v.refresh(cx))),
                                )
                                .child(hint(
                                    if owned {
                                        "进程退出后请重启浮槎"
                                    } else {
                                        "也会自动重试连接"
                                    },
                                    cx,
                                )),
                        ),
                )
            });
        col()
            .flex_1()
            .items_center()
            .justify_center()
            .px_6()
            .child(content)
    }
}
