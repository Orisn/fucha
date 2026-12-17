//! GPUI form for a locally picked .torrent file. Preview/save is offline; only the
//! existing download-list Start button may trigger the companion's BitTorrent session.
use super::*;
use std::collections::BTreeSet;

enum Source {
    File(String),
    Magnet(u64),
}
pub(super) struct Draft {
    source: Source,
    meta: TorrentPreview,
    selected: BTreeSet<u32>,
}
impl Dashboard {
    pub(super) fn open_torrent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != Mode::Owned || self.submitting || self.closing {
            return;
        }
        self.torrent_draft = None;
        self.torrent_loading = false;
        self.torrent_magnet_pending = false;
        let from_add = if matches!(self.page, Page::Add) {
            value(&self.url, cx)
        } else {
            String::new()
        };
        let magnet = if from_add.to_ascii_lowercase().starts_with("magnet:?") {
            from_add
        } else {
            String::new()
        };
        set(&self.torrent_magnet_input, &magnet, window, cx);
        self.status.clear();
        self.open_panel(Page::Torrent, window, cx);
    }

    pub(super) fn review_rss_torrent(
        &mut self,
        link: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ready() || !matches!(self.page, Page::Rss) {
            return;
        }
        self.open_torrent(window, cx);
        set(&self.torrent_magnet_input, link, window, cx);
        self.status = "请确认种子来源，再开始读取文件清单。".into();
        cx.notify();
    }
    fn pick_torrent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.owned.clone() else {
            return;
        };
        if self.torrent_loading || self.submitting || self.closing {
            return;
        }
        self.torrent_loading = true;
        let epoch = self.panel_epoch;
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择本地 .torrent 文件".into()),
        });
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let result = match picked.await {
                Ok(Ok(Some(paths))) => {
                    let raw = paths.first().and_then(|p| p.to_str()).map(str::to_owned);
                    if let Some(path) = raw {
                        let request = path.clone();
                        Some(
                            cx.background_executor()
                                .spawn(async move {
                                    core.inspect_torrent(request).map(|meta| Draft {
                                        source: Source::File(path),
                                        selected: meta.files.iter().map(|f| f.index).collect(),
                                        meta,
                                    })
                                })
                                .await,
                        )
                    } else {
                        Some(Err("无法读取该本地文件路径".into()))
                    }
                }
                Ok(Ok(None)) => None,
                _ => Some(Err("无法打开本地文件选择器".into())),
            };
            let _ = weak.update_in(cx, |v, _, cx| {
                if v.panel_epoch != epoch || v.closing || !matches!(v.page, Page::Torrent) {
                    return;
                }
                v.torrent_loading = false;
                match result {
                    Some(Ok(draft)) => {
                        v.torrent_draft = Some(draft);
                        v.status = "请核对文件。保存任务不会连接网络。".into();
                    }
                    Some(Err(e)) => {
                        v.torrent_draft = None;
                        v.status = e;
                    }
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_torrent_magnet(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.owned.clone() else {
            return;
        };
        if self.torrent_loading || self.submitting || self.closing {
            return;
        }
        let link = value(&self.torrent_magnet_input, cx);
        if link.is_empty() {
            self.status = "请输入磁链或公开 HTTPS 种子地址".into();
            cx.notify();
            return;
        }
        let epoch = self.panel_epoch;
        self.torrent_magnet_nonce = self.torrent_magnet_nonce.wrapping_add(1).max(1);
        let nonce = self.torrent_magnet_nonce;
        self.torrent_draft = None;
        self.torrent_loading = true;
        self.torrent_magnet_pending = true;
        self.status = "正在从来源读取种子文件清单，尚未开始下载。".into();
        cx.notify();
        let initial = cx.background_spawn({
            let core = core.clone();
            async move { core.begin_magnet(nonce, link) }
        });
        cx.spawn(async move |weak, cx| {
            let result = if let Err(error) = initial.await {
                let client = core.clone();
                let _ = cx
                    .background_executor()
                    .spawn(async move {
                        client.cancel_magnet(nonce);
                    })
                    .await;
                Err(error)
            } else {
                let mut failures = 0;
                let mut loops = 0;
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(480))
                        .await;
                    loops += 1;
                    let keep = weak
                        .update(cx, |v, _| {
                            v.panel_epoch == epoch && !v.closing && v.torrent_magnet_pending
                        })
                        .unwrap_or(false);
                    if !keep {
                        let client = core.clone();
                        let _ = cx
                            .background_executor()
                            .spawn(async move {
                                client.cancel_magnet(nonce);
                            })
                            .await;
                        return;
                    }
                    if loops > 78 {
                        let client = core.clone();
                        let _ = cx
                            .background_executor()
                            .spawn(async move {
                                client.cancel_magnet(nonce);
                            })
                            .await;
                        break Err("读取文件清单超时，可重试".into());
                    }
                    let client = core.clone();
                    match cx
                        .background_executor()
                        .spawn(async move { client.review_magnet(nonce) })
                        .await
                    {
                        Ok(MagnetReview::Ready(meta)) => {
                            break Ok(Some(Draft {
                                source: Source::Magnet(nonce),
                                selected: meta.files.iter().map(|f| f.index).collect(),
                                meta,
                            }));
                        }
                        Ok(MagnetReview::Cancelled) => break Ok(None),
                        Ok(MagnetReview::Waiting) => failures = 0,
                        Err(error) => {
                            failures += 1;
                            if failures >= 3 {
                                break Err(error);
                            }
                        }
                    }
                }
            };
            let _ = weak.update(cx, |v, cx| {
                if v.panel_epoch != epoch || v.closing || !v.torrent_magnet_pending {
                    return;
                }
                v.torrent_loading = false;
                v.torrent_magnet_pending = false;
                match result {
                    Ok(Some(draft)) => {
                        v.torrent_draft = Some(draft);
                        v.status = "种子文件清单已就绪。核对并保存后，仍需手动开始。".into();
                    }
                    Ok(None) => v.status = "已取消解析。".into(),
                    Err(error) => v.status = error,
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_torrent_magnet(&mut self, cx: &mut Context<Self>) {
        if !self.torrent_magnet_pending {
            return;
        }
        self.torrent_magnet_pending = false;
        self.torrent_loading = false;
        self.status = "已请求取消，不会启动下载。".into();
        if let Some(core) = self.owned.clone() {
            let nonce = self.torrent_magnet_nonce;
            cx.background_spawn(async move {
                core.cancel_magnet(nonce);
            })
            .detach();
        }
        cx.notify();
    }

    fn submit_torrent(&mut self, cx: &mut Context<Self>) {
        if !self.ready() || self.torrent_loading {
            return;
        }
        let Some(core) = self.owned.clone() else {
            return;
        };
        let Some(draft) = &self.torrent_draft else {
            return;
        };
        if draft.selected.is_empty() {
            return;
        }
        let source = match &draft.source {
            Source::File(path) => Source::File(path.clone()),
            Source::Magnet(nonce) => Source::Magnet(*nonce),
        };
        let selected = TorrentSelection {
            sha256: draft.meta.sha256.clone(),
            selected: draft.selected.iter().copied().collect(),
        };
        self.submitting = true;
        self.revision = self.revision.wrapping_add(1);
        self.status = "正在保存 BT 任务…".into();
        cx.notify();
        let task = cx.background_spawn(async move {
            match source {
                Source::File(path) => core.add_torrent(TorrentAdd {
                    path,
                    sha256: selected.sha256,
                    selected: selected.selected,
                }),
                Source::Magnet(nonce) => core.save_magnet(nonce, selected),
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |v, cx| v.finish(result, cx));
        })
        .detach();
    }

    pub(super) fn torrent_form(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let busy = self.torrent_loading || self.submitting || self.closing;
        let choose = Button::new("choose-torrent")
            .label(if self.torrent_loading {
                "正在读取…"
            } else {
                "选择本地种子文件"
            })
            .disabled(busy)
            .on_click(cx.listener(|v, _, w, cx| v.pick_torrent(w, cx)));
        let mut fields = col()
            .gap_4()
            .child(choose)
            .child(quiet_input(
                &self.torrent_magnet_input,
                "磁力链接 / 公开 HTTPS 种子地址",
                busy,
                window,
                cx,
            ))
            .child(
                row()
                    .gap_2()
                    .child(
                        Button::new("resolve-magnet")
                            .small()
                            .label("读取文件清单")
                            .disabled(busy)
                            .on_click(cx.listener(|v, _, _, cx| v.begin_torrent_magnet(cx))),
                    )
                    .when(self.torrent_magnet_pending, |el| {
                        el.child(
                            Button::new("cancel-magnet")
                                .small()
                                .label("取消解析")
                                .on_click(cx.listener(|v, _, _, cx| v.cancel_torrent_magnet(cx))),
                        )
                    }),
            )
            .child(hint(
                "预览会联系该种子站点或磁链的来源，但不会下载文件。保存后仍由你点击开始。",
                cx,
            ));
        if let Some(draft) = &self.torrent_draft {
            let total = draft
                .meta
                .files
                .iter()
                .filter(|f| draft.selected.contains(&f.index))
                .fold(0u64, |n, f| n.saturating_add(f.bytes));
            let title = draft.meta.name.clone();
            fields = fields
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(hint(
                    format!(
                        "已选 {} / {} 项 · {} KiB",
                        draft.selected.len(),
                        draft.meta.files.len(),
                        total.div_ceil(1024)
                    ),
                    cx,
                ))
                .child(
                    row()
                        .gap_2()
                        .child(
                            Button::new("torrent-all")
                                .small()
                                .label("全选")
                                .disabled(busy)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    if let Some(d) = &mut v.torrent_draft {
                                        d.selected = d.meta.files.iter().map(|f| f.index).collect();
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("torrent-none")
                                .small()
                                .label("清空")
                                .disabled(busy)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    if let Some(d) = &mut v.torrent_draft {
                                        d.selected.clear();
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .children(draft.meta.files.iter().map(|entry| {
                    let index = entry.index;
                    let selected = draft.selected.contains(&index);
                    row()
                        .gap_3()
                        .min_w_0()
                        .child(
                            Button::new(("torrent-file", index as usize))
                                .small()
                                .label(if selected { "已选" } else { "选择" })
                                .disabled(busy)
                                .when(selected, |x| x.primary())
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if let Some(d) = &mut v.torrent_draft {
                                        if !d.selected.remove(&index) {
                                            d.selected.insert(index);
                                        }
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .child(div().truncate().child(entry.name.clone()))
                                .child(hint(format!("{} KiB", entry.bytes.div_ceil(1024)), cx)),
                        )
                }));
        }
        let enabled = self.ready()
            && !busy
            && self
                .torrent_draft
                .as_ref()
                .is_some_and(|d| !d.selected.is_empty());
        super::forms::panel(
            "添加 BT 任务",
            "使用浮槎自有的下载目录；不会覆写普通文件。",
            fields,
            row().gap_2().child(self.back(cx)).child(
                marine_primary(Button::new("save-torrent"), enabled, cx)
                    .label("保存种子任务")
                    .disabled(!enabled)
                    .on_click(cx.listener(|v, _, _, cx| v.submit_torrent(cx))),
            ),
            &self.status,
            self.panel_close(cx),
            cx,
        )
    }
}
