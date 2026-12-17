//! UI for explicitly acquiring verified helper executables. Merely opening settings never
//! contacts a publisher and no downloaded program is executed here.
use super::*;

impl Dashboard {
    pub(super) fn media_tools_form(&self, cx: &mut Context<Self>) -> Div {
        let mut fields = col().gap_2().child(hint(
            "仅在点击准备时连接工具发布源；只使用浮槎自己的组件，不寻找系统程序或旧 MDM 工具。",
            cx,
        ));
        if let Some(state) = &self.media_status {
            if !state.available {
                fields = fields.child(hint("独立媒体组件准备目前仅开放 Windows。", cx));
            }
            fields = fields.children(state.items.iter().map(|item| {
                let tool = item.tool;
                let name = match tool {
                    MediaTool::Video => "yt-dlp",
                    MediaTool::Gallery => "gallery-dl",
                    MediaTool::Ffmpeg => "FFmpeg",
                };
                let status = if item.busy {
                    "正在验证…".into()
                } else if let Some(v) = &item.version {
                    format!("已准备 {v}")
                } else {
                    "尚未准备".into()
                };
                row()
                    .gap_2()
                    .child(col().flex_1().child(name).child(hint(status, cx)))
                    .child(
                        Button::new(name)
                            .small()
                            .label("从发布源准备")
                            .disabled(
                                !state.available
                                    || state.busy
                                    || self.media_busy
                                    || self.submitting,
                            )
                            .on_click(
                                cx.listener(move |v, _, _, cx| v.media_action(Some(tool), cx)),
                            ),
                    )
            }));
        }
        fields
            .child(
                row()
                    .gap_2()
                    .child(
                        Button::new("read-media-tools")
                            .small()
                            .label("查看本地组件")
                            .disabled(self.media_busy || self.submitting)
                            .on_click(cx.listener(|v, _, _, cx| v.media_action(None, cx))),
                    )
                    .when(self.media_busy, |p| {
                        p.child(
                            Button::new("abort-media-tool")
                                .small()
                                .label("取消准备")
                                .on_click(cx.listener(|v, _, _, cx| v.stop_media_action(cx))),
                        )
                    }),
            )
            .when(!self.media_note.is_empty(), |f| {
                f.child(hint(self.media_note.clone(), cx))
            })
    }

    pub(super) fn stop_media_action(&mut self, cx: &mut Context<Self>) {
        if let Some(core) = self.owned.clone() {
            cx.background_spawn(async move {
                core.cancel_media_tool();
            })
            .detach();
        }
        self.media_note = "已请求取消；不会运行未验证的组件".into();
        cx.notify();
    }

    fn media_action(&mut self, selected: Option<MediaTool>, cx: &mut Context<Self>) {
        if self.mode != Mode::Owned || self.media_busy || self.submitting || self.closing {
            return;
        }
        let Some(core) = self.owned.clone() else {
            return;
        };
        self.media_busy = true;
        self.media_note = if selected.is_some() {
            "正在取得发布者的验证信息…".into()
        } else {
            "正在读取本地组件状态…".into()
        };
        cx.notify();
        let selected_for_setup = selected;
        let prepare = cx.background_spawn({
            let core = core.clone();
            async move {
                if let Some(tool) = selected_for_setup {
                    core.prepare_media_tool(tool)?;
                }
                core.media_tools_status()
            }
        });
        cx.spawn(async move |weak, cx| {
            let mut answer = prepare.await;
            let mut attempts = 0;
            // Poll the private companion only. The actual download remains cancellable
            // in the owned Core and will not outlive its shutdown.
            while selected.is_some() && answer.as_ref().is_ok_and(|s| s.busy) && attempts < 300 {
                attempts += 1;
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let client = core.clone();
                answer = cx
                    .background_executor()
                    .spawn(async move { client.media_tools_status() })
                    .await;
            }
            let _ = weak.update(cx, |v, cx| {
                v.media_busy = false;
                match answer {
                    Ok(state) => {
                        let outcome = selected.and_then(|tool| {
                            state
                                .items
                                .iter()
                                .find(|item| item.tool == tool)
                                .and_then(|row| row.notice.as_deref())
                        });
                        v.media_note = if state.busy {
                            "组件仍在准备，可再查看状态。".into()
                        } else {
                            match outcome {
                                Some("verified") => "已保存经验证的浮槎私有组件。".into(),
                                Some("cancelled") => "组件准备已取消。".into(),
                                Some("failed" | "receipt-failed") => {
                                    "组件准备未通过验证，旧组件未切换。".into()
                                }
                                _ => String::new(),
                            }
                        };
                        v.media_status = Some(state);
                    }
                    Err(error) => v.media_note = error,
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Dashboard {
    pub(super) fn media_job_form(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let busy = self.submitting || self.closing;
        let kind_rows = [(MediaKind::Video, "单个视频"), (MediaKind::Gallery, "图库")]
            .into_iter()
            .map(|(kind, label)| {
                Button::new(label)
                    .small()
                    .label(label)
                    .selected(self.media_kind == kind)
                    .aria_selected(self.media_kind == kind)
                    .disabled(busy)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.media_kind = kind;
                        cx.notify();
                    }))
            });
        let fields = col().gap_4()
            .child(hint("仅添加你有权下载的公开页面。不读取浏览器、Cookie 或登录状态，不支持受保护内容。",cx))
            .child(row().gap_2().children(kind_rows))
            .child(quiet_input(&self.url,"公开视频或图库 HTTPS 页面",busy,window,cx))
            .when(self.media_kind==MediaKind::Gallery, |p| {
                let limits = [20u8,50,100].into_iter().map(|n|
                    Button::new(("media-limit",n as usize)).small().label(format!("前 {n} 项")).selected(self.media_limit==n)
                        .disabled(busy).on_click(cx.listener(move |v,_,_,cx| { v.media_limit=n; cx.notify(); }))
                );
                p.child(row().gap_2().children(limits))
            })
            .child(hint("先在设置准备对应组件。保存不会连接网站；从列表手动开始。停止时保留已有文件，再试会使用新目录。",cx));
        let enabled = self.ready() && !busy && !value(&self.url, cx).is_empty();
        let buttons = row().gap_2().child(self.back(cx)).child(
            marine_primary(
                Button::new("save-media-task")
                    .label("保存任务（不上网）")
                    .disabled(!enabled),
                enabled,
                cx,
            )
            .on_click(cx.listener(|v, _, _, cx| v.submit_media(cx))),
        );
        super::forms::panel(
            "添加公开媒体",
            "直接从站点获取你有权下载的内容。",
            fields,
            buttons,
            &self.status,
            self.panel_close(cx),
            cx,
        )
    }
    fn submit_media(&mut self, cx: &mut Context<Self>) {
        let link = value(&self.url, cx);
        if !self.ready() || link.is_empty() {
            return;
        }
        let Some(core) = self.owned.clone() else {
            return;
        };
        let req = MediaAdd {
            url: link,
            kind: self.media_kind,
            limit: if self.media_kind == MediaKind::Gallery {
                self.media_limit
            } else {
                1
            },
        };
        self.submitting = true;
        self.revision = self.revision.wrapping_add(1);
        self.status = "正在保存媒体任务…".into();
        cx.notify();
        let task = cx.background_spawn(async move { core.add_media(req) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |v, cx| v.finish(result, cx));
        })
        .detach();
    }
}
