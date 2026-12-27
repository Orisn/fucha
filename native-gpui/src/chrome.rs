//! Tint the native Windows caption, never replace or intercept it.
use gpui::Window;

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Caption {
    background: u32,
    text: u32,
}

#[cfg(any(target_os = "windows", test))]
impl Caption {
    const SYSTEM: Self = Self {
        background: u32::MAX,
        text: u32::MAX,
    };

    const fn for_window(
        active: bool,
        high_contrast: bool,
        native_dark: bool,
        app_dark: bool,
    ) -> Self {
        if !active || high_contrast || native_dark != app_dark {
            // Keep inactive distinction, system contrast, and native glyph legibility.
            return Self::SYSTEM;
        }
        let (bg, text) = if app_dark {
            (0x192335, 0xf4f7fb)
        } else {
            (0xf3f6fa, 0x152337)
        };
        Self {
            background: colorref(bg),
            text: colorref(text),
        }
    }
}

#[cfg(any(target_os = "windows", test))]
const fn colorref(rgb: u32) -> u32 {
    (rgb & 0xff00) | ((rgb & 0xff) << 16) | ((rgb >> 16) & 0xff)
}

#[cfg(target_os = "windows")]
pub(crate) fn high_contrast() -> bool {
    use windows_sys::Win32::UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW},
    };
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: the correctly sized initialized struct is writable for this call.
    let known = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&raw mut contrast).cast(),
            0,
        )
    } != 0;
    !known || contrast.dwFlags & HCF_HIGHCONTRASTON != 0
}
#[cfg(not(target_os = "windows"))]
pub(crate) fn high_contrast() -> bool {
    false
}

#[cfg(target_os = "windows")]
pub(crate) fn sync(window: &Window, app_dark: bool) {
    use gpui::WindowAppearance;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::{
        Foundation::HWND,
        Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DwmSetWindowAttribute},
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(native) = handle.as_raw() else {
        return;
    };
    let hwnd = native.hwnd.get() as HWND;

    let high_contrast = high_contrast();
    let native_dark = matches!(
        window.appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    let caption = Caption::for_window(
        window.is_window_active(),
        high_contrast,
        native_dark,
        app_dark,
    );
    let set = |attribute: i32, value: u32| {
        // SAFETY: GPUI owns the HWND and lends it for this call. Each COLORREF
        // is a synchronous, pointer-to-u32 value as required by DWM.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute as u32,
                (&raw const value).cast(),
                size_of::<u32>() as u32,
            ) >= 0
        }
    };
    // These colors are optional on Windows 11. Older Windows builds reject
    // them; if only one succeeds, restore both instead of risking bad contrast.
    if !set(DWMWA_CAPTION_COLOR, caption.background) || !set(DWMWA_TEXT_COLOR, caption.text) {
        let _ = set(DWMWA_CAPTION_COLOR, Caption::SYSTEM.background);
        let _ = set(DWMWA_TEXT_COLOR, Caption::SYSTEM.text);
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn sync(_: &Window, _: bool) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_preserves_system_contrast_inactive_and_mixed_appearance() {
        for (active, contrast, os_dark, app_dark) in [
            (false, false, true, true),
            (true, true, false, false),
            (true, false, true, false),
            (true, false, false, true),
        ] {
            assert_eq!(
                Caption::for_window(active, contrast, os_dark, app_dark),
                Caption::SYSTEM
            );
        }
        assert_eq!(
            Caption::for_window(true, false, false, false).background,
            0x00faf6f3
        );
        assert_eq!(
            Caption::for_window(true, false, true, true).text,
            0x00fbf7f4
        );
    }
}
