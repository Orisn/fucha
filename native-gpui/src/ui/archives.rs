use super::*;

impl Dashboard {
    pub(super) fn show_archive(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() || self.mode != Mode::Owned {
            return;
        }
        let Some(file) = self
            .list
            .downloads
            .iter()
            .find(|d| d.id == id && d.status == Status::Complete)
            .map(|d| d.file.clone())
        else {
            return;
        };
        self.archive = None;
        self.archive_busy = false;
        self.status.clear();
        self.open_panel(Page::Archive(id, file), window, cx);
        self.extract_action(None, cx);
    }
    fn extract_action(&mut self, action: Option<bool>, cx: &mut Context<Self>) {
        let (Page::Archive(id, _), Some(core)) = (&self.page, self.owned.clone()) else {
            return;
        };
        let id = *id;
        if self.archive_busy {
            if action == Some(false) {
                cx.background_spawn(async move { core.archive_cancel(id) })
                    .detach();
                self.status = "已请求停止解压。".into();
                cx.notify();
            }
            return;
        }
        self.archive_busy = true;
        let epoch = self.panel_epoch;
        let first = cx.background_spawn({
            let core = core.clone();
            async move {
                match action {
                    Some(true) => core.archive_begin(id),
                    Some(false) => core.archive_cancel(id),
                    None => core.archive_status(),
                }
            }
        });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let mut response = first.await;
            while response
                .as_ref()
                .is_ok_and(|s| s.state == "working" && s.id == Some(id))
            {
                let current = weak
                    .update(cx, |v, cx| {
                        if v.panel_epoch != epoch || v.closing {
                            return false;
                        }
                        v.archive = response.as_ref().ok().cloned();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !current {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let reader = core.clone();
                response = cx
                    .background_executor()
                    .spawn(async move { reader.archive_status() })
                    .await;
            }
            let _ = weak.update(cx, |v, cx| {
                if v.panel_epoch != epoch || v.closing {
                    return;
                }
                v.archive_busy = false;
                match response {
                    Ok(a) => {
                        v.status = if a.id == Some(id) && a.state == "failed" {
                            crate::owned::archive_error(a.code.as_deref()).into()
                        } else {
                            String::new()
                        };
                        v.archive = Some(a);
                    }
                    Err(e) => v.status = e,
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn archive_panel(&self, id: u64, file: &str, cx: &mut Context<Self>) -> Div {
        let current = self.archive.as_ref().filter(|a| a.id == Some(id));
        let running = current.is_some_and(|a| a.state == "working");
        let mut fields=col().gap_4().child(div().font_weight(FontWeight::MEDIUM).child(file.to_owned()))
            .child(hint("使用浮槎内置解码器，写入新的专用目录。保留原档，不会自动打开文件。支持未加密的 ZIP、TAR、GZ 和 XZ；不调用系统解压程序。",cx));
        if let Some(a) = current
            && a.state == "done"
        {
            fields = fields
                .child(hint(
                    format!(
                        "已解压 {} 项，忽略 {} 项。",
                        a.files.unwrap_or(0),
                        a.skipped.unwrap_or(0)
                    ),
                    cx,
                ))
                .when_some(a.folder.clone(), |p, dir| {
                    p.child(div().text_sm().child(dir))
                });
        }
        let buttons = row().gap_2().child(self.back(cx)).child(if running {
            Button::new("archive-stop")
                .label("停止解压")
                .on_click(cx.listener(|v, _, _, cx| v.extract_action(Some(false), cx)))
        } else {
            let enabled = !self.archive_busy && !self.closing;
            marine_primary(
                Button::new("archive-start")
                    .label("开始解压")
                    .disabled(!enabled),
                enabled,
                cx,
            )
            .on_click(cx.listener(|v, _, _, cx| v.extract_action(Some(true), cx)))
        });
        super::forms::panel(
            "解压到新目录",
            "仅操作这条已完成的浮槎下载。",
            fields,
            buttons,
            &self.status,
            self.panel_close(cx),
            cx,
        )
    }
}

pub(super) fn supported_name(name: &str) -> bool {
    let s = name.to_ascii_lowercase();
    [".zip", ".tar", ".gz", ".tgz", ".xz", ".txz"]
        .iter()
        .any(|suffix| s.ends_with(suffix))
}
