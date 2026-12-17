//! Queue planning is deliberately separate from the existing Start Queue button.
use super::*;

impl Dashboard {
    pub(super) fn show_queue_order(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ready() || self.mode != Mode::Owned {
            return;
        }
        self.status.clear();
        self.queue_plan_draft = None;
        self.open_panel(Page::QueueOrder(name.clone()), window, cx);
        self.read_queue_plan(name, cx);
    }
    fn edit_queue(&mut self, id: u64, name: String, change: QueueMove, cx: &mut Context<Self>) {
        if !self.ready() || self.closing {
            return;
        }
        let Some(core) = self.owned.clone() else {
            return;
        };
        self.submitting = true;
        self.revision = self.revision.wrapping_add(1);
        self.status = "正在保存队列顺序…".into();
        cx.notify();
        let task = cx.background_spawn(async move { core.edit_queue(id, name, change) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |v, cx| {
                v.submitting = false;
                v.status = result
                    .err()
                    .unwrap_or_else(|| "已保存。没有启动下载。".into());
                v.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn read_queue_plan(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(core) = self.owned.clone() else {
            return;
        };
        let generation = self.panel_epoch;
        let request = cx.background_spawn(async move { core.queue_plan(name) });
        cx.spawn(async move |weak, cx| {
            let result = request.await;
            let _ = weak.update_in(cx, |v, w, cx| {
                if v.panel_epoch != generation || v.closing {
                    return;
                }
                match result {
                    Ok(plan) => {
                        set(&v.queue_plan_start, &clock_text(plan.start), w, cx);
                        set(&v.queue_plan_stop, &clock_text(plan.stop), w, cx);
                        v.queue_plan_draft = Some(plan);
                    }
                    Err(e) => v.status = e,
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn save_queue_schedule(&mut self, disable: bool, cx: &mut Context<Self>) {
        if !self.ready() || self.closing {
            return;
        }
        let (Page::QueueOrder(name), Some(core), Some(mut plan)) = (
            &self.page,
            self.owned.clone(),
            self.queue_plan_draft.clone(),
        ) else {
            return;
        };
        let name = name.clone();
        if disable {
            plan.start = None;
            plan.stop = None;
        } else {
            let start = parse_time(&value(&self.queue_plan_start, cx));
            let stop = parse_time(&value(&self.queue_plan_stop, cx));
            let (Some(start), Some(stop)) = (start, stop) else {
                self.status = "时间请用 24 小时制 HH:MM，例如 22:30。".into();
                cx.notify();
                return;
            };
            if start.is_none() {
                self.status = "启用计划前先填写开始时间；关闭可用专用按钮。".into();
                cx.notify();
                return;
            }
            plan.start = start;
            plan.stop = stop;
        }
        self.submitting = true;
        self.status = "正在保存队列计划…".into();
        cx.notify();
        let after = name.clone();
        let request = cx.background_spawn(async move { core.save_queue_plan(name, plan) });
        cx.spawn(async move |weak, cx| {
            let result = request.await;
            let _ = weak.update(cx, |v, cx| {
                v.submitting = false;
                match result {
                    Ok(()) => {
                        v.status = if disable {
                            "队列计时已关闭。".into()
                        } else {
                            "计划已保存。到点才启动；现在不会开始下载。".into()
                        };
                        v.read_queue_plan(after, cx);
                    }
                    Err(e) => v.status = e,
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn schedule_fields(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let Some(plan) = self.queue_plan_draft.as_ref() else {
            return col().child(hint("正在读取本地队列计划。", cx));
        };
        let locked = self.submitting
            || self.closing
            || matches!(&self.page,Page::QueueOrder(name) if self.list.queues.iter().any(|q|&q.name==name&&q.running));
        col().gap_2().child(div().text_sm().font_weight(FontWeight::MEDIUM).child("下载时间"))
            .child(hint("浮槎运行时按电脑本地时间启动。停止时间每天生效（含手动运行的队列）；不会唤醒或关闭电脑。",cx))
            .child(row().gap_2()
                 .child(col().flex_1().child(hint("开始 HH:MM",cx)).child(quiet_input(&self.queue_plan_start,"开始时间",locked,window,cx)))
                 .child(col().flex_1().child(hint("停止 HH:MM",cx)).child(quiet_input(&self.queue_plan_stop,"停止时间",locked,window,cx))))
            .child(row().gap_1().children(["日","一","二","三","四","五","六"].into_iter().enumerate().map(|(i,label)|
                Button::new(("queue-day",i)).small().label(label).selected(plan.days[i]).aria_selected(plan.days[i]).disabled(locked)
                    .on_click(cx.listener(move |v,_,_,cx|{if let Some(p)=&mut v.queue_plan_draft {p.days[i]=!p.days[i];}cx.notify();})))))
            .child(row().gap_2().child(Button::new("enable-queue-plan").small().label("保存并启用计划").disabled(locked)
                .on_click(cx.listener(|v,_,_,cx|v.save_queue_schedule(false,cx))))
                .child(Button::new("disable-queue-plan").small().ghost().label("关闭计划").disabled(locked||plan.start.is_none())
                .on_click(cx.listener(|v,_,_,cx|v.save_queue_schedule(true,cx)))))
    }
    pub(super) fn queue_order_panel(
        &self,
        name: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut fields = col().gap_4().child(self.schedule_fields(window, cx));
        if let Some(q) = self.list.queues.iter().find(|q| q.name == name) {
            let active = q.running;
            let busy = active || self.submitting || self.closing;
            let size = q.ids.len();
            fields =
                fields
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!("{} · {size} 项", q.label())),
                    )
                    .when(active, |p| {
                        p.child(hint("请先停止队列，才能调整成员或顺序。", cx))
                    })
                    .when(size == 0, |p| {
                        p.child(hint("队列为空，可从下面加入普通下载。", cx))
                    })
                    .child(col().gap_2().children(q.ids.iter().enumerate().filter_map(
                        |(i, id)| {
                            let row_item = self.list.downloads.iter().find(|d| d.id == *id)?;
                            let id = *id;
                            let make = |key, label: String, kind, disabled| {
                                let target = name.to_owned();
                                Button::new((key, id as usize))
                                    .small()
                                    .label(label)
                                    .disabled(disabled)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.edit_queue(id, target.clone(), kind, cx)
                                    }))
                            };
                            let texts = (i + 1, row_item.file.clone(), row_item.status.label());
                            Some(
                                row()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .child(format!("{}. {}", texts.0, texts.1)),
                                            )
                                            .child(hint(texts.2, cx)),
                                    )
                                    .child(make(
                                        "queue-earlier",
                                        "上移".into(),
                                        QueueMove::Earlier,
                                        busy || i == 0 || row_item.status == Status::Downloading,
                                    ))
                                    .child(make(
                                        "queue-later",
                                        "下移".into(),
                                        QueueMove::Later,
                                        busy || i + 1 == size
                                            || row_item.status == Status::Downloading,
                                    ))
                                    .child(make(
                                        "queue-detach",
                                        "移出".into(),
                                        QueueMove::Detach,
                                        busy || row_item.status == Status::Downloading,
                                    )),
                            )
                        },
                    )));
            let pending: Vec<_> = self
                .list
                .downloads
                .iter()
                .filter(|d| {
                    d.id < OWNED_FIRST_NON_FILE
                        && !q.ids.contains(&d.id)
                        && matches!(d.status, Status::Queued | Status::Stopped | Status::Error)
                        && !self
                            .list
                            .queues
                            .iter()
                            .any(|q| q.running && q.ids.contains(&d.id))
                })
                .collect();
            fields = fields
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child("可加入的普通文件"),
                )
                .when(pending.is_empty(), |p| {
                    p.child(hint("没有可加入的任务。", cx))
                })
                .child(col().gap_2().children(pending.into_iter().map(|d| {
                    let id = d.id;
                    let target = name.to_owned();
                    let from = self
                        .list
                        .queues
                        .iter()
                        .find(|source| source.ids.contains(&id));
                    row()
                        .gap_2()
                        .min_w_0()
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(d.file.clone()))
                                .when_some(from, |p, queue| {
                                    p.child(hint(format!("当前：{}", queue.label()), cx))
                                }),
                        )
                        .child(
                            Button::new(("queue-append", id as usize))
                                .small()
                                .label(if from.is_some() {
                                    "移入此队列"
                                } else {
                                    "加入"
                                })
                                .disabled(busy)
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.edit_queue(id, target.clone(), QueueMove::Append, cx)
                                })),
                        )
                })));
        } else {
            fields = fields.child(hint("找不到队列。", cx));
        }
        super::forms::panel(
            "队列编排",
            "调整普通任务的队列归属和顺序，不影响文件。不自动开始。",
            fields,
            row().child(self.back(cx)),
            &self.status,
            self.panel_close(cx),
            cx,
        )
    }
}

fn clock_text(at: Option<u16>) -> String {
    at.map(|n| format!("{:02}:{:02}", n / 60, n % 60))
        .unwrap_or_default()
}
fn parse_time(text: &str) -> Option<Option<u16>> {
    if text.is_empty() {
        return Some(None);
    }
    let (h, m) = text.split_once(':')?;
    if h.len() != 2 || m.len() != 2 || !text.bytes().all(|b| b.is_ascii_digit() || b == b':') {
        return None;
    }
    let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
    (h < 24 && m < 60).then_some(Some(h * 60 + m))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clock_input_is_strict_and_empty_can_disable() {
        assert_eq!(parse_time("22:30"), Some(Some(1350)));
        assert_eq!(parse_time(""), Some(None));
        for s in ["7:0", "31:59", "15:99", "09:4e", "09:25:1"] {
            assert!(parse_time(s).is_none(), "{s}");
        }
    }
}
