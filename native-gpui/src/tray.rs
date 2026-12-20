//! Windows system tray integration for the standalone edition.
//!
//! The tray icon is created and polled on the GPUI main thread. Events are delivered through
//! `tray-icon`'s global channels and converted into restore/exit actions here.
use std::cell::RefCell;
use tray_icon::{
    Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

pub const MENU_RESTORE: &str = "fucha-tray-restore";
pub const MENU_EXIT: &str = "fucha-tray-exit";
const TRAY_GUID: u128 = 0x4655_4348_415F_5354_414E_4441_4C4F_4E45;
const ICON_SIZE: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Restore,
    Exit,
}

thread_local! {
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

pub fn install() -> Result<(), String> {
    TRAY.with(|slot| {
        if slot.borrow().is_some() {
            return Ok(());
        }
        let restore = MenuItem::with_id(MENU_RESTORE, "恢复浮槎", true, None);
        let exit = MenuItem::with_id(MENU_EXIT, "退出浮槎", true, None);
        let menu = Menu::with_items(&[&restore, &exit])
            .map_err(|error| format!("无法创建托盘菜单：{error}"))?;
        let icon = Icon::from_rgba(icon_rgba(), ICON_SIZE, ICON_SIZE)
            .map_err(|error| format!("无法创建托盘图标：{error}"))?;
        let tray = TrayIconBuilder::new()
            .with_guid(TRAY_GUID)
            .with_tooltip("浮槎 · The Star Raft")
            .with_icon(icon)
            .with_menu(Box::new(menu))
            // Left double-click restores; right-click opens the menu.
            .with_menu_on_left_click(false)
            .with_menu_on_right_click(true)
            .build()
            .map_err(|error| format!("无法创建系统托盘图标：{error}"))?;
        *slot.borrow_mut() = Some(tray);
        Ok(())
    })
}

pub fn shutdown() {
    TRAY.with(|slot| {
        let tray = slot.borrow_mut().take();
        drop(tray);
    });
}

pub fn poll_events() -> Vec<TrayAction> {
    let mut actions = Vec::new();
    while let Ok(event) = TrayIconEvent::receiver().try_recv() {
        if let Some(action) = action_for_tray_event(&event) {
            actions.push(action);
        }
    }
    while let Ok(event) = MenuEvent::receiver().try_recv() {
        if let Some(action) = action_for_menu_id(event.id.0.as_str()) {
            actions.push(action);
        }
    }
    actions
}

fn action_for_menu_id(id: &str) -> Option<TrayAction> {
    match id {
        MENU_RESTORE => Some(TrayAction::Restore),
        MENU_EXIT => Some(TrayAction::Exit),
        _ => None,
    }
}

fn action_for_double_click(button: MouseButton) -> Option<TrayAction> {
    (button == MouseButton::Left).then_some(TrayAction::Restore)
}

fn action_for_tray_event(event: &TrayIconEvent) -> Option<TrayAction> {
    match event {
        TrayIconEvent::DoubleClick { button, .. } => action_for_double_click(*button),
        _ => None,
    }
}

fn icon_rgba() -> Vec<u8> {
    let size = ICON_SIZE as i32;
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let center = (size - 1) as f32 / 2.0;
    let radius = size as f32 * 0.44;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            if (dx * dx + dy * dy).sqrt() > radius {
                continue;
            }
            let index = ((y * size + x) * 4) as usize;
            let star = dx.abs() + dy.abs() <= radius * 0.58
                || (dx.abs() <= 1.5 && dy.abs() <= radius * 0.74)
                || (dy.abs() <= 1.5 && dx.abs() <= radius * 0.74);
            let color = if star {
                [0xf7, 0xf3, 0xe8, 255]
            } else {
                [0x20, 0x3b, 0x5a, 255]
            };
            pixels[index..index + 4].copy_from_slice(&color);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_actions_are_restore_and_explicit_exit() {
        assert_eq!(action_for_menu_id(MENU_RESTORE), Some(TrayAction::Restore));
        assert_eq!(action_for_menu_id(MENU_EXIT), Some(TrayAction::Exit));
        assert_eq!(action_for_menu_id("unknown"), None);
    }

    #[test]
    fn only_left_double_click_restores_the_window() {
        assert_eq!(
            action_for_double_click(MouseButton::Left),
            Some(TrayAction::Restore)
        );
        assert_eq!(action_for_double_click(MouseButton::Right), None);
        assert_eq!(action_for_double_click(MouseButton::Middle), None);
    }

    #[test]
    fn generated_tray_icon_is_valid_rgba() {
        let pixels = icon_rgba();
        assert_eq!(pixels.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] == 255));
        assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] == 0));
    }
}
