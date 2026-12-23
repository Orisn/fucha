//! Shared desktop lifecycle state for standalone Windows tray keep-alive and safe exit.
#![cfg_attr(
    not(all(target_os = "windows", feature = "standalone-distribution")),
    allow(dead_code)
)]
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    Suppress,
    HideToTray,
    ShutdownAndExit,
}

#[derive(Default)]
pub struct DesktopState {
    background_keep_alive: AtomicBool,
    tray_available: AtomicBool,
    exit_requested: AtomicBool,
    shutdown_started: AtomicBool,
    hidden: AtomicBool,
    browser_only: AtomicBool,
}

impl DesktopState {
    pub fn set_background_keep_alive(&self, value: bool) {
        self.background_keep_alive.store(value, Ordering::Release);
    }

    pub fn background_keep_alive(&self) -> bool {
        self.background_keep_alive.load(Ordering::Acquire)
    }

    pub fn set_tray_available(&self, value: bool) {
        self.tray_available.store(value, Ordering::Release);
    }

    pub fn tray_available(&self) -> bool {
        self.tray_available.load(Ordering::Acquire)
    }

    pub fn request_exit(&self) {
        self.exit_requested.store(true, Ordering::Release);
    }

    pub fn exit_requested(&self) -> bool {
        self.exit_requested.load(Ordering::Acquire)
    }

    pub fn is_browser_only(&self) -> bool {
        self.browser_only.load(Ordering::Acquire)
    }
    pub fn set_browser_only(&self, value: bool) {
        self.browser_only.store(value, Ordering::Release);
    }

    pub fn set_hidden(&self, value: bool) {
        self.hidden.store(value, Ordering::Release);
    }

    #[cfg(test)]
    pub fn hidden(&self) -> bool {
        self.hidden.load(Ordering::Acquire)
    }

    pub fn shutdown_started(&self) -> bool {
        self.shutdown_started.load(Ordering::Acquire)
    }

    pub fn begin_shutdown(&self) -> bool {
        !self.shutdown_started.swap(true, Ordering::AcqRel)
    }

    pub fn close_action(&self, updating: bool) -> CloseAction {
        if updating || self.shutdown_started() {
            CloseAction::Suppress
        } else if self.exit_requested() {
            CloseAction::ShutdownAndExit
        } else if self.background_keep_alive() && self.tray_available() {
            CloseAction::HideToTray
        } else {
            CloseAction::ShutdownAndExit
        }
    }
}

#[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
mod native {
    use gpui::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, SW_HIDE, SW_RESTORE, SW_SHOW, ShowWindowAsync,
    };

    fn hwnd(window: &Window) -> Option<*mut core::ffi::c_void> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as *mut core::ffi::c_void),
            _ => None,
        }
    }

    pub fn hide(window: &Window) -> bool {
        let Some(hwnd) = hwnd(window) else {
            return false;
        };
        // SAFETY: `hwnd` comes from the live GPUI window handle on this thread.
        unsafe { ShowWindowAsync(hwnd, SW_HIDE) != 0 }
    }

    pub fn restore(window: &Window) {
        if let Some(hwnd) = hwnd(window) {
            // SAFETY: `hwnd` comes from the live GPUI window handle on this thread.
            let command = if unsafe { IsIconic(hwnd) } != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            // SAFETY: `hwnd` remains valid while the GPUI window is alive.
            unsafe {
                ShowWindowAsync(hwnd, command);
            }
        }
        window.activate_window();
    }
}

#[cfg(all(target_os = "windows", feature = "standalone-distribution"))]
pub use native::{hide as hide_window, restore as restore_window};

#[cfg(not(all(target_os = "windows", feature = "standalone-distribution")))]
pub fn hide_window(_: &gpui::Window) -> bool {
    false
}

#[cfg(not(all(target_os = "windows", feature = "standalone-distribution")))]
pub fn restore_window(_: &gpui::Window) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_preferences_close_to_safe_shutdown() {
        let state = DesktopState::default();
        assert_eq!(state.close_action(false), CloseAction::ShutdownAndExit);
        assert!(!state.background_keep_alive());
        assert!(!state.tray_available());
    }

    #[test]
    fn background_keep_alive_hides_only_with_a_tray() {
        let state = DesktopState::default();
        state.set_background_keep_alive(true);
        assert_eq!(state.close_action(false), CloseAction::ShutdownAndExit);
        state.set_tray_available(true);
        assert_eq!(state.close_action(false), CloseAction::HideToTray);
        state.set_background_keep_alive(false);
        assert_eq!(state.close_action(false), CloseAction::ShutdownAndExit);
    }

    #[test]
    fn explicit_exit_overrides_tray_hide_and_updates_suppress_close() {
        let state = DesktopState::default();
        state.set_background_keep_alive(true);
        state.set_tray_available(true);
        state.request_exit();
        assert_eq!(state.close_action(false), CloseAction::ShutdownAndExit);
        assert_eq!(state.close_action(true), CloseAction::Suppress);
        assert!(state.begin_shutdown());
        assert!(!state.begin_shutdown());
        assert_eq!(state.close_action(false), CloseAction::Suppress);
    }

    #[test]
    fn hidden_flag_tracks_tray_state() {
        let state = DesktopState::default();
        state.set_hidden(true);
        assert!(state.hidden());
        state.set_hidden(false);
        assert!(!state.hidden());
    }
}
