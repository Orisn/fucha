//! Explicit RSS workbench. Opening or adding a feed is offline; only Refresh fetches XML.
use super::*;

enum Request {
    Read,
    Add(String),
    Refresh(u64),
    Cancel,
    Remove(u64),
    Rule(u64, RssRule),
    Automatic(u64, Option<u16>, bool),
}
impl Dashboard {
    pub(super) fn open_rss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() || self.mode != Mode::Owned {
            return;
        }
        self.rss_loading = false;
        self.status.clear();
        self.open_panel(Page::Rss, window, cx);
        self.rss_request(Request::Read, cx);
    }
    fn pick_rss_feed(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(feed) = self
            .rss
            .as_ref()
            .and_then(|s| s.feeds.iter().find(|f| f.id == id))
        else {
            return;
        };
        self.rss_selected = Some(id);
        set(&self.rss_include, &feed.rule.include, window, cx);
        set(&self.rss_exclude, &feed.rule.exclude, window, cx);
        set(&self.rss_episodes, &feed.rule.episodes, window, cx);
        self.rss_regex = feed.rule.regex;
        self.status.clear();
        cx.notify();
    }
    fn rss_request(&mut self, request: Request, cx: &mut Context<Self>) {
        if self.rss_loading && !matches!(request, Request::Cancel) {
            return;
        }
        let Some(core) = self.owned.clone() else {
            return;
        };
        let epoch = self.panel_epoch;
        if matches!(request, Request::Cancel) {
            cx.background_spawn(async move { core.rss_cancel() })
                .detach();
            self.status = "已请求取消刷新。".into();
            cx.notify();
            return;
        }
        let mut monitor = matches!(request, Request::Refresh(_));
        let initial = matches!(request, Request::Read);
        self.rss_loading = true;
        self.status = if monitor {
            "正在刷新所选订阅…".into()
        } else {
            String::new()
        };
        cx.notify();
        let task = cx.background_spawn({
            let client = core.clone();
            async move {
                match request {
                    Request::Read => Ok(()),
                    Request::Add(link) => client.rss_subscribe(link),
                    Request::Refresh(id) => client.rss_refresh(id),
                    Request::Cancel => unreachable!(),
                    Request::Remove(id) => client.rss_remove(id),
                    Request::Rule(id, rule) => client.rss_rule(id, rule),
                    Request::Automatic(id, minutes, auto) => {
                        client.rss_automation(id, minutes, auto)
                    }
                }?;
                client.rss_snapshot()
            }
        });
        cx.spawn(async move |weak, cx| {
            let mut result = task.await;
            monitor |= initial && result.as_ref().is_ok_and(|s| s.busy.is_some());
            if monitor {
                for _ in 0..48 {
                    if !result.as_ref().is_ok_and(|s| s.busy.is_some()) {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    if !weak
                        .update(cx, |v, _| {
                            v.panel_epoch == epoch && matches!(v.page, Page::Rss)
                        })
                        .unwrap_or(false)
                    {
                        return;
                    }
                    let client = core.clone();
                    result = cx
                        .background_executor()
                        .spawn(async move { client.rss_snapshot() })
                        .await;
                }
            }
            let _ = weak.update_in(cx, |v, w, cx| {
                if v.panel_epoch != epoch || !matches!(v.page, Page::Rss) {
                    return;
                }
                v.rss_loading = false;
                match result {
                    Ok(state) => {
                        let busy = state.busy.is_some();
                        let choice = v
                            .rss_selected
                            .filter(|id| state.feeds.iter().any(|f| f.id == *id))
                            .or_else(|| state.feeds.first().map(|f| f.id));
                        let change = initial || v.rss_selected != choice;
                        v.rss = Some(state);
                        v.rss_selected = choice;
                        if change && let Some(id) = choice {
                            v.pick_rss_feed(id, w, cx);
                        }
                        v.status = if busy {
                            "刷新仍在进行；可取消，或稍后查看。".into()
                        } else {
                            String::new()
                        };
                    }
                    Err(e) => v.status = e,
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn save_rss_rule(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.rss_selected {
            let rule = RssRule {
                include: value(&self.rss_include, cx),
                exclude: value(&self.rss_exclude, cx),
                episodes: value(&self.rss_episodes, cx),
                regex: self.rss_regex,
            };
            self.rss_request(Request::Rule(id, rule), cx);
        }
    }
    pub(super) fn rss_form(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let busy = self.rss_loading || self.closing;
        let mut fields = col()
            .gap_4()
            .child(quiet_input(
                &self.rss_url,
                "公开 HTTPS 订阅地址",
                busy,
                window,
                cx,
            ))
            .child(
                row()
                    .gap_2()
                    .child(
                        Button::new("rss-subscribe")
                            .small()
                            .label("保存订阅（不上网）")
                            .disabled(busy)
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.rss_request(Request::Add(value(&v.rss_url, cx)), cx)
                            })),
                    )
                    .child(
                        Button::new("rss-reload")
                            .small()
                            .label("读取本地清单")
                            .disabled(busy)
                            .on_click(cx.listener(|v, _, _, cx| v.rss_request(Request::Read, cx))),
                    )
                    .when(
                        self.rss_loading || self.rss.as_ref().is_some_and(|s| s.busy.is_some()),
                        |r| {
                            r.child(
                                Button::new("rss-cancel-refresh")
                                    .small()
                                    .label("取消刷新")
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.rss_request(Request::Cancel, cx)
                                    })),
                            )
                        },
                    ),
            );
        if let Some(state) = &self.rss {
            fields = fields
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child("订阅"),
                )
                .child(col().gap_1().children(state.feeds.iter().map(|feed| {
                    let id = feed.id;
                    let selected = self.rss_selected == Some(id);
                    Button::new(("rss-id", id as usize))
                        .small()
                        .label(feed.name.clone())
                        .selected(selected)
                        .aria_selected(selected)
                        .disabled(busy)
                        .on_click(cx.listener(move |v, _, w, cx| v.pick_rss_feed(id, w, cx)))
                })));
            if state.feeds.is_empty() {
                fields = fields.child(hint("还没有订阅。保存地址后，选择刷新才会请求该站点。", cx));
            }
            if let Some(feed) = state.feeds.iter().find(|f| Some(f.id) == self.rss_selected) {
                let id = feed.id;
                let (interval, auto) = (feed.minutes, feed.auto_queue);
                let cached_status = match feed.error.as_deref() {
                    Some("rss-xml") => "不是可读取的 UTF-8 RSS / Atom；保留已有条目。",
                    Some("rss-size") => "超过 1 MiB；保留已有条目。",
                    Some(_) => "未能刷新；只接受公开 HTTPS，不跟随重定向。旧条目仍保留。",
                    None if feed.fetched => "显示最近一次成功刷新的条目。",
                    None => "尚未刷新。",
                };
                fields = fields
                    .child(hint(format!("{} · {cached_status}", feed.host), cx))
                    .child(
                        row()
                            .gap_2()
                            .child(
                                Button::new("rss-refresh-current")
                                    .small()
                                    .label("刷新该订阅")
                                    .disabled(busy || state.busy.is_some())
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.rss_request(Request::Refresh(id), cx)
                                    })),
                            )
                            .child(
                                Button::new("rss-remove-current")
                                    .small()
                                    .ghost()
                                    .label("取消订阅")
                                    .disabled(busy || state.busy.is_some())
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.rss_request(Request::Remove(id), cx)
                                    })),
                            ),
                    )
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("定时刷新"))
                    .child(hint("默认关闭。开启后，浮槎运行时按间隔刷新此地址，列出符合规则的新条目。显式直连可用时才会刷新。",cx))
                    .child(row().gap_2().children([(None,"关闭"),(Some(30),"每 30 分钟"),(Some(60),"每小时"),(Some(360),"每 6 小时")]
                         .into_iter().map(|(minutes,label)|Button::new(label).small().label(label)
                             .selected(feed.minutes==minutes).aria_selected(feed.minutes==minutes).disabled(busy)
                             .on_click(cx.listener(move |v,_,_,cx|v.rss_request(Request::Automatic(id,minutes,minutes.is_some()&&auto),cx))))))
                    .child(row().gap_2().child(
                        Button::new("rss-auto-queue").small().label(if auto {"关闭自动加入"}else{"允许同站种子加入待下载"})
                            .selected(auto).aria_selected(auto).disabled(busy||interval.is_none())
                            .on_click(cx.listener(move |v,_,_,cx|v.rss_request(Request::Automatic(id,interval,!auto),cx)))))
                    .child(hint("另开启后，仅把之后匹配的同站 HTTPS .torrent 加到待下载，默认选中其文件。不联系磁链/跨站来源，不自动开始。",cx))
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("筛选预览"))
                    .child(quiet_input(&self.rss_include, "标题包含", busy, window, cx))
                    .child(quiet_input(&self.rss_exclude, "标题排除", busy, window, cx))
                    .child(quiet_input(
                        &self.rss_episodes,
                        "集数筛选，例如 1x1-8",
                        busy,
                        window,
                        cx,
                    ))
                    .child(
                        row()
                            .gap_2()
                            .child(
                                Button::new("rss-regex")
                                    .small()
                                    .label("正则表达式")
                                    .selected(self.rss_regex)
                                    .aria_selected(self.rss_regex)
                                    .disabled(busy)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.rss_regex = !v.rss_regex;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("rss-rule-save")
                                    .small()
                                    .label("保存筛选（不下载）")
                                    .disabled(busy)
                                    .on_click(cx.listener(|v, _, _, cx| v.save_rss_rule(cx))),
                            ),
                    )
                    .child(col().gap_2().children(feed.articles.iter().enumerate().map(
                        |(idx, a)| {
                            let link = a.link.clone();
                            let bits = if a.automatically_queued {"已加入待下载"} else if a.unread_match && a.matches { "定时发现 · 符合筛选" } else if a.matches {
                                "符合筛选"
                            } else {
                                "未匹配"
                            };
                            row()
                                .gap_2()
                                .min_w_0()
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .child(div().truncate().child(a.title.clone()))
                                        .child(hint(format!("{bits} · {}", a.date), cx)),
                                )
                                .when(!a.link.is_empty(), |r| {
                                    r.child(
                                        Button::new(("rss-bt", idx))
                                            .small()
                                            .label("核对种子")
                                            .disabled(busy)
                                            .on_click(cx.listener(move |v, _, w, cx| {
                                                v.review_rss_torrent(&link, w, cx)
                                            })),
                                    )
                                })
                        },
                    )));
            }
        }
        super::forms::panel(
            "RSS 订阅",
            "可手动刷新，也可显式开启定时刷新。自动加入与下载开始是两件事。",
            fields,
            row().child(self.back(cx)),
            &self.status,
            self.panel_close(cx),
            cx,
        )
    }
}
