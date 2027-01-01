//! Older Windows 10 builds read the system-DPI manifest entry. Keep
//! User32's per-window DPI functions optional so the loader can start us.
use std::{mem::transmute, ptr::null_mut, sync::LazyLock};
use windows_sys::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::Gdi::{GetDC, GetDeviceCaps, LOGPIXELSX, ReleaseDC},
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
        UI::WindowsAndMessaging::{AdjustWindowRectEx, WINDOW_EX_STYLE, WINDOW_STYLE},
    },
    core::{BOOL, s, w},
};

type ReadDpi = unsafe extern "system" fn(HWND) -> u32;
type Adjust =
    unsafe extern "system" fn(*mut RECT, WINDOW_STYLE, BOOL, WINDOW_EX_STYLE, u32) -> BOOL;
type Export = unsafe extern "system" fn() -> isize;

enum Metrics {
    Monitor(ReadDpi, Adjust),
    System(u32),
}

static METRICS: LazyLock<Metrics> =
    LazyLock::new(|| Metrics::per_monitor().unwrap_or_else(Metrics::system));

impl Metrics {
    fn per_monitor() -> Option<Self> {
        // SAFETY: User32 is a required import for the lifetime of this
        // process. Both named exports use the WinUser.h signatures above.
        // Only use the pair together so client and frame units agree.
        unsafe {
            let user = GetModuleHandleW(w!("user32.dll"));
            if user.is_null() {
                return None;
            }
            let read = GetProcAddress(user, s!("GetDpiForWindow"))?;
            let adjust = GetProcAddress(user, s!("AdjustWindowRectExForDpi"))?;
            Some(Self::Monitor(
                transmute::<Export, ReadDpi>(read),
                transmute::<Export, Adjust>(adjust),
            ))
        }
    }

    fn system() -> Self {
        // A system-aware process keeps the same logical DPI across
        // monitors. Read it once and release the screen DC on this thread.
        unsafe {
            let dc = GetDC(null_mut());
            if dc.is_null() {
                return Self::System(96);
            }
            let value = GetDeviceCaps(dc, LOGPIXELSX as i32);
            ReleaseDC(null_mut(), dc);
            Self::System(value.max(96) as u32)
        }
    }

    fn dpi(&self, window: HWND) -> u32 {
        match self {
            Self::Monitor(read, _) => unsafe { read(window) }.max(96),
            Self::System(value) => *value,
        }
    }

    fn adjust(&self, rect: &mut RECT, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, dpi: u32) -> BOOL {
        unsafe {
            match self {
                Self::Monitor(_, adjust) => adjust(rect, style, 0, ex, dpi),
                Self::System(_) => AdjustWindowRectEx(rect, style, 0, ex),
            }
        }
    }
}

pub fn window_dpi(window: HWND) -> u32 {
    METRICS.dpi(window)
}

pub(super) fn adjust(rect: &mut RECT, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, dpi: u32) {
    METRICS.adjust(rect, style, ex, dpi);
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetDesktopWindow, WS_OVERLAPPEDWINDOW, WS_POPUP,
    };

    #[test]
    fn system_dpi_and_available_monitor_api_keep_the_requested_client_area() {
        let window = unsafe { GetDesktopWindow() };
        for metrics in [Some(Metrics::system()), Metrics::per_monitor()]
            .into_iter()
            .flatten()
        {
            let dpi = metrics.dpi(window);
            assert!(dpi >= 96);
            let mut rect = RECT {
                right: 526,
                bottom: 550,
                ..Default::default()
            };
            assert_ne!(metrics.adjust(&mut rect, WS_POPUP, 0, dpi), 0);
            assert_eq!(
                (rect.left, rect.top, rect.right, rect.bottom),
                (0, 0, 526, 550)
            );
            assert_ne!(metrics.adjust(&mut rect, WS_OVERLAPPEDWINDOW, 0, dpi), 0);
            assert!(rect.right - rect.left >= 526);
            assert!(rect.bottom - rect.top > 550);
        }
    }
}
