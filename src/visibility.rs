//! Whether the user can see the window. A hidden window draws no frame.
//!
//! DX12 and winit report no occlusion on Windows, so the window is checked by hand. Every doubt
//! counts as visible: a wrong "hidden" freezes the terminal, a wrong "visible" only costs a frame.

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_HWNDPREV, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, IsIconic, IsWindowVisible, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TRANSPARENT,
};

/// Windows above this one in the z-order that are looked at, at most.
const MAX_ABOVE: usize = 256;

/// True if the window is on another virtual desktop, or fully under one opaque window.
pub fn hidden(hwnd: HWND, maximized: bool) -> bool {
    // SAFETY: plain Win32 queries on window handles; a stale handle only makes them fail.
    unsafe {
        if cloaked(hwnd) {
            return true;
        }
        let Some(mut own) = bounds(hwnd) else {
            return false;
        };
        // A maximized window overhangs its work area; the overhang shows nothing.
        if maximized && let Some(work) = work_area(hwnd) {
            own = RECT {
                left: own.left.max(work.left),
                top: own.top.max(work.top),
                right: own.right.min(work.right),
                bottom: own.bottom.min(work.bottom),
            };
        }
        let mut above = GetWindow(hwnd, GW_HWNDPREV);
        for _ in 0..MAX_ABOVE {
            if above.is_null() {
                return false;
            }
            if opaque(above) && bounds(above).is_some_and(|r| contains(&r, &own)) {
                return true;
            }
            above = GetWindow(above, GW_HWNDPREV);
        }
        false
    }
}

unsafe fn cloaked(hwnd: HWND) -> bool {
    let mut value: u32 = 0;
    let hr = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&raw mut value).cast(), size_of::<u32>() as u32) };
    hr >= 0 && value != 0
}

/// Visible frame, without the invisible resize borders.
unsafe fn bounds(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let hr = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&raw mut r).cast(), size_of::<RECT>() as u32) };
    (hr >= 0 && r.right > r.left && r.bottom > r.top).then_some(r)
}

unsafe fn work_area(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if monitor.is_null() {
            return None;
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        (GetMonitorInfoW(monitor, &mut info) != 0).then_some(info.rcWork)
    }
}

/// A shown window that paints all its frame. Layered, click-through and composition windows can
/// be see-through overlays: they never count.
unsafe fn opaque(hwnd: HWND) -> bool {
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || cloaked(hwnd) {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        ex & (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP) == 0
    }
}

fn contains(outer: &RECT, inner: &RECT) -> bool {
    outer.left <= inner.left && outer.top <= inner.top && outer.right >= inner.right && outer.bottom >= inner.bottom
}
