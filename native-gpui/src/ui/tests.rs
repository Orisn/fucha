use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
use gpui_component::Root;

fn mount(cx: &mut TestAppContext, mode: Mode) -> (Entity<Dashboard>, &mut VisualTestContext) {
    cx.update(gpui_component::init);
    let mut dashboard = None;
    let (_, window) = cx.add_window_view(|w, cx| {
        let view = cx.new(|cx| Dashboard::new(mode, Preferences::default(), String::new(), w, cx));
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
    click(cx, "Delete-3");
    view.read_with(cx, |v, _| assert!(matches!(v.page, Page::Confirm { .. })));
    click(cx, "cancel");
    view.read_with(cx, |v, _| assert_eq!(v.list.downloads.len(), 7));
    click(cx, "Delete-3");
    click(cx, "confirm");
    view.read_with(cx, |v, _| assert_eq!(v.list.downloads.len(), 6));
    click(cx, "settings");
    click(cx, "prefs-save");
    view.read_with(cx, |v, _| assert!(matches!(v.page, Page::List)));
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
