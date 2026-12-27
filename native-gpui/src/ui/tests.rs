use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
use gpui_component::Root;

fn mount(cx: &mut TestAppContext, mode: Mode) -> (Entity<Dashboard>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        init(cx);
        cx.set_reduce_motion(true);
    });
    let mut dashboard = None;
    let (_, window) = cx.add_window_view(|w, cx| {
        let view = cx.new(|cx| {
            Dashboard::new(
                mode,
                Preferences::default(),
                String::new(),
                std::sync::Arc::new(crate::desktop::DesktopState::default()),
                w,
                cx,
            )
        });
        dashboard = Some(view.clone());
        Root::new(view, w, cx)
    });
    window.simulate_resize(size(px(1120.), px(744.)));
    window.run_until_parked();
    (dashboard.unwrap(), window)
}

fn click(cx: &mut VisualTestContext, name: &'static str) {
    let pos = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("control not rendered: {name}"))
        .center();
    cx.simulate_click(pos, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn offline_to_mock_to_new_download(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Offline);
    click(cx, "demo");
    click(cx, "toggle-1");
    view.read_with(cx, |v, _| {
        assert_eq!(v.list.downloads[0].status, Status::Stopped)
    });
    click(cx, "add");
    click(cx, "submit");
    view.read_with(cx, |v, _| {
        assert!(matches!(v.page, Page::Add) && !v.status.is_empty())
    });
    view.update_in(cx, |v, w, cx| {
        set(&v.url, "https://files.example.invalid/test.pdf", w, cx)
    });
    cx.run_until_parked();
    click(cx, "submit");
    view.read_with(cx, |v, _| {
        assert_eq!(v.mode, Mode::Demo);
        assert!(v.endpoint.is_none());
        assert!(matches!(v.page, Page::List));
        assert_eq!(v.list.downloads[0].file, "test.pdf");
    });
}

#[gpui::test]
fn confirmation_and_settings(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    click(cx, "more-3");
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(matches!(v.page, Page::Confirm { .. })));
    click(cx, "cancel");
    view.read_with(cx, |v, _| assert_eq!(v.list.downloads.len(), 7));
    click(cx, "more-3");
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    click(cx, "confirm");
    view.read_with(cx, |v, _| assert_eq!(v.list.downloads.len(), 6));
    click(cx, "settings");
    click(cx, "prefs-save");
    view.read_with(cx, |v, _| assert!(matches!(v.page, Page::List)));
}

#[gpui::test]
fn desktop_preferences_save_without_touching_real_settings(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Offline);
    view.update_in(cx, |view, _, cx| {
        view.draft_background_keep_alive = true;
        view.draft_startup = true;
        view.save(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.prefs.background_keep_alive);
        assert!(view.prefs.startup);
        assert!(view.desktop.background_keep_alive());
    });
    view.update_in(cx, |view, _, cx| {
        view.draft_background_keep_alive = false;
        view.draft_startup = false;
        view.save(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(!view.prefs.background_keep_alive);
        assert!(!view.prefs.startup);
        assert!(!view.desktop.background_keep_alive());
    });
}

#[gpui::test]
fn desktop_preferences_drafts_reset_when_settings_reopens(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    view.update_in(cx, |view, window, cx| view.settings(window, cx));
    cx.run_until_parked();
    view.update_in(cx, |view, _, cx| {
        view.draft_background_keep_alive = true;
        view.draft_startup = true;
        cx.notify();
    });
    view.update_in(cx, |view, window, cx| view.cancel_panel(window, cx));
    cx.run_until_parked();
    view.update_in(cx, |view, window, cx| view.settings(window, cx));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(!view.draft_background_keep_alive);
        assert!(!view.draft_startup);
        assert!(!view.prefs.background_keep_alive);
        assert!(!view.prefs.startup);
    });
}

#[cfg(feature = "standalone")]
#[gpui::test]
fn standalone_keeps_legacy_update_channel_disabled(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Offline);
    view.read_with(cx, |v, _| {
        assert!(!v.uses_legacy_update_channel());
        assert!(!v.auto_update_active());
    });
}

#[cfg(not(feature = "standalone"))]
#[gpui::test]
fn kit_auto_update_switch_saves_and_cancels_without_network(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Offline);
    cx.simulate_accessibility_activation();
    let open_and_toggle = |cx: &mut VisualTestContext| {
        view.update_in(cx, |v, w, cx| v.settings(w, cx));
        cx.run_until_parked();
        let focused = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| {
                w.draw(cx).clear(cx);
                let tree: serde_json::Value =
                    serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
                tree["gpui_focus"]
                    .as_str()
                    .is_some_and(|id| tree["nodes"][id]["aria"]["label"] == "自动更新")
            })
        };
        for _ in 0..18 {
            if focused(cx) {
                break;
            }
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
        }
        assert!(focused(cx), "Kit auto-update switch is keyboard accessible");
        let keystroke = cx.update(|_, cx| {
            gpui::Keystroke::parse_with_os("space", cx.platform_info().os).unwrap()
        });
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.run_until_parked();
    };

    open_and_toggle(cx);
    view.read_with(cx, |v, _| {
        assert!(v.prefs.auto_update && !v.draft_auto_update)
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(matches!(v.page, Page::List));
        assert!(v.prefs.auto_update);
    });
    open_and_toggle(cx);
    click(cx, "prefs-save");
    view.read_with(cx, |v, _| assert!(!v.prefs.auto_update));
    open_and_toggle(cx);
    click(cx, "prefs-save");
    view.read_with(cx, |v, _| {
        assert!(v.prefs.auto_update);
        assert!(matches!(&v.update, UpdateState::Idle));
        assert!(!v.auto_update_active());
    });
}

#[gpui::test]
fn kit_update_error_displays_without_starting_an_update(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Offline);
    view.update_in(cx, |v, w, cx| {
        v.settings(w, cx);
        v.update = UpdateState::Error("仅用于测试的失败".into());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("update-status").is_some());
    view.read_with(cx, |v, _| {
        assert!(matches!(&v.update, UpdateState::Error(_)));
        assert!(!v.auto_update_active());
    });
}

#[gpui::test]
fn filters_and_bulk_controls_at_minimum_size(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    cx.simulate_resize(size(px(900.), px(560.)));
    cx.run_until_parked();
    click(cx, "status-Downloading");
    view.read_with(cx, |v, _| {
        assert!(v.filter == Filter::Status(Status::Downloading))
    });
    click(cx, "全部暂停");
    view.read_with(cx, |v, _| assert_eq!(v.list.speed, 0));
    click(cx, "全部继续");
    view.read_with(cx, |v, _| assert!(v.list.speed > 0));
    click(cx, "清理已完成");
    click(cx, "confirm");
    view.read_with(cx, |v, _| assert_eq!(v.list.downloads.len(), 5));
    click(cx, "all");
    view.update_in(cx, |v, w, cx| set(&v.search, "studio", w, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("toggle-2").is_some());
    assert!(cx.debug_bounds("toggle-1").is_none());
}

fn paired(token: &str, list: List) -> Probe {
    let endpoint = serde_json::from_value(serde_json::json!({"port":9999,"token":token})).unwrap();
    Probe {
        result: Ok((Control::External(endpoint), list)),
        history: BrowserHistory {
            edge: EdgeHistory::Seen,
            browsers: vec!["Microsoft Edge".into()],
        },
    }
}

#[gpui::test]
fn reconnect_then_show_new_jobs_preserves_active_view_until_click(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    view.update_in(cx, |v, _, cx| {
        // Inject real wire-shaped snapshots; no live poll executes in this test.
        v.apply_probe(paired("test-one", demo::fixture()));
        v.filter = Filter::Status(Status::Error);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("recent").is_none());

    view.update_in(cx, |v, _, cx| {
        v.apply_probe(Probe {
            result: Err(Issue::Disconnected),
            history: BrowserHistory::default(),
        });
        assert_eq!(v.list.downloads.len(), 7);
        let mut list = demo::fixture();
        let mut new = list.downloads[0].clone();
        new.file = "Edge 测试.pdf".into();
        new.id = 99;
        list.downloads.push(new);
        v.apply_probe(paired("test-one", list));
        assert!(v.filter == Filter::Status(Status::Error));
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "recent");
    view.read_with(cx, |v, _| {
        assert_eq!(v.filter.indices(&v.list, "", &v.arrivals), [7])
    });
    assert!(cx.debug_bounds("toggle-99").is_some());

    view.update_in(cx, |v, _, cx| {
        v.apply_probe(paired("test-restarted", demo::fixture()));
        assert!(v.filter == Filter::All);
        assert_eq!(v.arrivals.count(), 0);
        cx.notify();
    });
}

#[gpui::test]
fn diagnostics_separate_explicit_api_off_and_edge_history(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Offline);
    assert!(cx.debug_bounds("edge-history").is_none());
    view.update_in(cx, |v, _, cx| {
        v.mode = Mode::Live;
        v.apply_probe(Probe {
            result: Err(Issue::ApiOff),
            history: BrowserHistory {
                edge: EdgeHistory::Seen,
                browsers: vec!["Microsoft Edge".into()],
            },
        });
        assert_eq!(v.issue, Some(Issue::ApiOff));
        assert_eq!(v.browser_history.edge, EdgeHistory::Seen);
        assert!(!v.ready());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("edge-history").is_some());
    assert!(cx.debug_bounds("retry").is_some());
    assert!(cx.debug_bounds("add").is_none());
    view.update_in(cx, |v, _, cx| {
        v.apply_probe(paired("test", demo::fixture()));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("add").is_some());
    click(cx, "settings");
    assert!(cx.debug_bounds("edge-history").is_some());
}

#[gpui::test]
fn escape_restores_list_query_and_focus_without_recreating_it(cx: &mut TestAppContext) {
    use gpui::Focusable as _;
    let (view, cx) = mount(cx, Mode::Demo);
    view.update_in(cx, |v, w, cx| {
        set(&v.search, "studio", w, cx);
        v.search.update(cx, |input, cx| input.focus(w, cx));
        v.add_page(w, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("panel-surface").is_some());
    assert!(cx.debug_bounds("toggle-2").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("panel-surface").is_none());
    assert!(cx.debug_bounds("toggle-2").is_some());
    cx.update(|w, cx| {
        let v = view.read(cx);
        assert_eq!(value(&v.search, cx), "studio");
        assert!(v.search.read(cx).focus_handle(cx).is_focused(w));
    });
}

#[gpui::test]
fn reduced_motion_can_be_saved_and_identical_snapshots_are_quiet(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    cx.simulate_resize(size(px(1120.), px(920.)));
    cx.update(|_, cx| cx.set_reduce_motion(false));
    cx.simulate_accessibility_activation();
    click(cx, "settings");
    let focused = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| {
            w.draw(cx).clear(cx);
            let tree: serde_json::Value =
                serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
            tree["gpui_focus"]
                .as_str()
                .is_some_and(|id| tree["nodes"][id]["aria"]["label"] == "减少动态效果")
        })
    };
    for _ in 0..18 {
        if focused(cx) {
            break;
        }
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
    }
    assert!(focused(cx), "Kit switch is labelled and reached by Tab");
    let keystroke =
        cx.update(|_, cx| gpui::Keystroke::parse_with_os("space", cx.platform_info().os).unwrap());
    // Kit synthesizes clicks from matching platform down/up events, not key bindings.
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.draft_reduce_motion, "Space activates the Kit switch");
        assert!(
            !v.prefs.reduced_motion,
            "draft is not persisted before Save"
        );
    });
    click(cx, "prefs-save");
    assert!(cx.debug_bounds("panel-surface").is_none());
    view.update_in(cx, |v, _, _| {
        assert!(v.prefs.reduced_motion);
        assert!(v.apply_probe(paired("fake", demo::fixture())));
        assert!(!v.apply_probe(paired("fake", demo::fixture())));
        let mut next = demo::fixture();
        demo::tick(&mut next);
        assert!(v.apply_probe(paired("fake", next)));
        assert_eq!(v.arrivals.count(), 0);
    });
}

#[gpui::test]
fn panel_settles_then_leaves_and_retains_list(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    let clock = cx.update(|_, cx| {
        cx.set_reduce_motion(false);
        cx.background_executor().clone()
    });
    click(cx, "add");
    let first = cx.debug_bounds("panel-surface").unwrap();
    clock.advance_clock(Duration::from_millis(80));
    cx.update(|w, cx| {
        w.simulate_next_frame(cx);
    });
    cx.run_until_parked();
    let middle = cx.debug_bounds("panel-surface").unwrap();
    assert!(middle.origin.x < first.origin.x, "{first:?} -> {middle:?}");
    clock.advance_clock(Duration::from_millis(150));
    cx.update(|w, cx| {
        w.simulate_next_frame(cx);
    });
    cx.run_until_parked();
    let settled = cx.debug_bounds("panel-surface").unwrap();
    assert!(
        settled.origin.x < middle.origin.x,
        "{middle:?} -> {settled:?}"
    );
    click(cx, "settings");
    view.read_with(cx, |v, _| assert!(matches!(v.page, Page::Add)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("panel-surface").is_some());
    view.read_with(cx, |v, _| assert!(v.closing));
    clock.advance_clock(Duration::from_millis(160));
    cx.run_until_parked();
    assert!(cx.debug_bounds("panel-surface").is_none());
    assert!(cx.debug_bounds("toggle-1").is_some());
}

#[gpui::test]
fn categories_can_be_selected_by_keyboard_inside_the_panel(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    click(cx, "add");
    click(cx, "category-picker");
    cx.simulate_keystrokes("down down down enter");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.category.as_deref(), Some("Documents"))
    });
    assert!(cx.debug_bounds("panel-surface").is_some());
}

#[gpui::test]
fn kit_progress_projects_real_value_and_unknown_total(cx: &mut TestAppContext) {
    use gpui::{
        Element as _, RenderOnce as _,
        accesskit::{Node, Role},
    };
    cx.update(|cx| {
        gpui_component::init(cx);
        init(cx);
    });
    let w = cx.add_empty_window();
    w.update(|window, cx| {
        let mut task = demo::fixture().downloads.remove(0);
        task.status = Status::Downloading;
        task.downloaded = 250;
        task.size = Some(1_000);
        let check = |task: &Download, window: &mut Window, cx: &mut App| {
            let progress = super::dashboard::download_progress(
                task,
                rgb(0x285c94).into(),
                0.04, // Painted lag is 4%; screen readers must still get the measured 25%.
                cx,
            );
            let mut node = Node::new(Role::ProgressIndicator);
            progress
                .render(window, cx)
                .into_element()
                .write_a11y_info(&mut node);
            node
        };
        let known = check(&task, window, cx);
        assert_eq!(
            known.label(),
            Some(format!("{} 下载进度", task.file).as_str())
        );
        assert_eq!(known.numeric_value(), Some(25.));
        assert_eq!(known.min_numeric_value(), Some(0.));
        assert_eq!(known.max_numeric_value(), Some(100.));
        task.size = None;
        assert_eq!(check(&task, window, cx).numeric_value(), None);
    });
}

#[gpui::test]
fn keyboard_can_open_row_menu_and_delete_keeps_confirmation(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    cx.simulate_accessibility_activation();
    let label = "天河延时摄影.mp4 · 更多操作";
    let focused = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| {
            w.draw(cx).clear(cx);
            let tree: serde_json::Value =
                serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
            tree["gpui_focus"]
                .as_str()
                .is_some_and(|id| tree["nodes"][id]["aria"]["label"] == label)
        })
    };
    for _ in 0..48 {
        if focused(cx) {
            break;
        }
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
    }
    assert!(
        focused(cx),
        "The labelled More button must be part of the keyboard tab order"
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(matches!(
            v.page,
            Page::Confirm {
                action: Action::Delete,
                ..
            }
        ));
        assert_eq!(v.list.downloads.len(), 7);
    });
}

#[gpui::test]
fn interrupted_inspector_does_not_restart_or_unmount_another_page(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    let clock = cx.update(|_, cx| {
        cx.set_reduce_motion(false);
        cx.background_executor().clone()
    });
    let frame = |cx: &mut VisualTestContext, ms: u64| {
        clock.advance_clock(Duration::from_millis(ms));
        cx.update(|w, cx| w.simulate_next_frame(cx));
        cx.run_until_parked();
        cx.debug_bounds("panel-surface").unwrap().origin.x
    };
    click(cx, "add");
    let entering = frame(cx, 60);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let leaving = frame(cx, 18);
    assert!(leaving >= entering);
    view.update_in(cx, |v, w, cx| v.open_panel(Page::Settings, w, cx));
    cx.run_until_parked();
    let returning = frame(cx, 12);
    assert!(
        returning <= leaving,
        "reopened from current paint, not the outside edge"
    );
    frame(cx, 190);
    view.read_with(cx, |v, _| {
        assert!(matches!(v.page, Page::Settings) && !v.closing)
    });
    assert!(cx.debug_bounds("prefs-save").is_some());
}

#[gpui::test]
fn action_feedback_never_delays_pause_resume_or_changes_filtered_tasks(cx: &mut TestAppContext) {
    let (view, cx) = mount(cx, Mode::Demo);
    cx.update(|_, cx| cx.set_reduce_motion(false));
    let id = view.read_with(cx, |v, _| v.list.downloads[0].id);
    for expected in [
        Status::Stopped,
        Status::Downloading,
        Status::Stopped,
        Status::Downloading,
    ] {
        click(cx, "toggle-1");
        view.read_with(cx, |v, _| {
            let d = v.list.downloads.iter().find(|d| d.id == id).unwrap();
            assert_eq!(d.status, expected);
            assert_eq!(v.list.downloads.len(), 7);
        });
    }
    click(cx, "status-Complete");
    click(cx, "all");
    view.read_with(cx, |v, _| assert!(v.filter == Filter::All));
}

#[gpui::test]
fn motion_preference_governs_real_kit_controls_and_releases_to_system(cx: &mut TestAppContext) {
    let (_, cx) = mount(cx, Mode::Demo);
    cx.update(|_, cx| {
        cx.set_reduce_motion(false);
        motion::preference(true, cx);
        assert!(cx.reduce_motion());
        motion::preference(true, cx);
        motion::preference(false, cx);
        // Windows high contrast is deliberately stricter than the user's switch.
        assert_eq!(cx.reduce_motion(), chrome::high_contrast());
        cx.set_reduce_motion(true);
        motion::preference(true, cx);
        motion::preference(false, cx);
        assert!(cx.reduce_motion(), "do not force animation over the OS");
    });
}

#[gpui::test]
fn long_virtual_queue_retains_identity_and_only_commands_the_clicked_download(
    cx: &mut TestAppContext,
) {
    let (view, cx) = mount(cx, Mode::Demo);
    view.update_in(cx, |v, _, cx| {
        let first = v.list.downloads[0].clone();
        v.list.downloads = (1..=1500)
            .map(|id| {
                let mut d = first.clone();
                d.id = id;
                d.file = format!("fixture-{id:04}.zip");
                d
            })
            .collect();
        cx.set_reduce_motion(false);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("toggle-1500").is_none(),
        "offscreen row is not mounted"
    );
    click(cx, "toggle-1");
    view.update_in(cx, |v, _, cx| {
        assert_eq!(
            v.list
                .downloads
                .iter()
                .filter(|d| d.status == Status::Stopped)
                .count(),
            1
        );
        v.scroll.scroll_to_item(1499, ScrollStrategy::Top);
        cx.notify()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("toggle-1").is_none());
    click(cx, "toggle-1500");
    view.update_in(cx, |v, w, cx| {
        assert_eq!(v.list.downloads[1499].status, Status::Stopped);
        set(&v.search, "fixture-1500", w, cx);
        v.top();
        cx.notify()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("toggle-1500").is_some());
    assert!(cx.debug_bounds("toggle-1").is_none());
    view.read_with(cx, |v, _| assert_eq!(v.list.downloads.len(), 1500));
}
