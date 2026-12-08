use std::{
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Foundation::{BOOL, HWND, RECT},
    Graphics::Gdi::*,
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    UI::WindowsAndMessaging::*,
};

pub struct Layout {
    client_width: i32,
    client_height: i32,
    controls: Vec<Control>,
    font: HFONT,
}

struct Control {
    hwnd: HWND,
    rect: RECT,
    dropdown_height: Option<i32>,
}

impl Layout {
    /// Record the initial control positions in the application's 96 DPI design units.
    pub unsafe fn capture(window: HWND, client_width: i32, client_height: i32) -> Self {
        let mut controls = Vec::new();
        let mut child = GetWindow(window, GW_CHILD);
        while !child.is_null() {
            let mut rect: RECT = zeroed();
            if GetWindowRect(child, &mut rect) != 0 {
                MapWindowPoints(null_mut(), window, (&mut rect as *mut RECT).cast(), 2);
                let mut class = [0; 16];
                let len = GetClassNameW(child, class.as_mut_ptr(), class.len() as i32);
                let is_combo = class[..len as usize]
                    .iter()
                    .copied()
                    .eq("ComboBox".encode_utf16());
                let dropdown_height = is_combo.then(|| {
                    let mut dropdown: RECT = zeroed();
                    SendMessageW(
                        child,
                        CB_GETDROPPEDCONTROLRECT,
                        0,
                        (&mut dropdown as *mut RECT) as isize,
                    );
                    (dropdown.bottom - dropdown.top).max(100)
                });
                controls.push(Control {
                    hwnd: child,
                    rect,
                    dropdown_height,
                });
            }
            child = GetWindow(child, GW_HWNDNEXT);
        }
        Self {
            client_width,
            client_height,
            controls,
            font: null_mut(),
        }
    }

    pub unsafe fn apply_current(&mut self, window: HWND) {
        let mut rect: RECT = zeroed();
        GetWindowRect(window, &mut rect);
        self.apply(window, window_dpi(window), rect);
    }

    /// Use the suggested monitor and origin. Keep the whole window reachable on small screens.
    pub unsafe fn apply(&mut self, window: HWND, dpi: u32, suggested: RECT) {
        let mut nonclient: RECT = zeroed();
        let style = GetWindowLongW(window, GWL_STYLE) as u32;
        let exstyle = GetWindowLongW(window, GWL_EXSTYLE) as u32;
        adjust_window_rect(&mut nonclient, style, exstyle, dpi);
        let extra_width = nonclient.right - nonclient.left;
        let extra_height = nonclient.bottom - nonclient.top;
        let mut monitor: MONITORINFO = zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        let area = MonitorFromRect(&suggested, MONITOR_DEFAULTTONEAREST);
        let have_area = GetMonitorInfoW(area, &mut monitor) != 0;
        let effective = if have_area {
            let available_width = monitor.rcWork.right - monitor.rcWork.left - extra_width;
            let available_height = monitor.rcWork.bottom - monitor.rcWork.top - extra_height;
            (dpi as i32)
                .min(available_width * 96 / self.client_width)
                .min(available_height * 96 / self.client_height)
                .max(32)
        } else {
            dpi as i32
        };
        let width = scale(self.client_width, effective) + extra_width;
        let height = scale(self.client_height, effective) + extra_height;
        let (x, y) = if have_area {
            (
                suggested.left.clamp(
                    monitor.rcWork.left,
                    (monitor.rcWork.right - width).max(monitor.rcWork.left),
                ),
                suggested.top.clamp(
                    monitor.rcWork.top,
                    (monitor.rcWork.bottom - height).max(monitor.rcWork.top),
                ),
            )
        } else {
            (suggested.left, suggested.top)
        };
        let face: Vec<_> = "Segoe UI".encode_utf16().chain(Some(0)).collect();
        let font = CreateFontW(
            -scale(12, effective),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            0,
            0,
            face.as_ptr(),
        );
        let display_font = if font.is_null() {
            GetStockObject(DEFAULT_GUI_FONT) as usize
        } else {
            font as usize
        };
        for control in &self.controls {
            let rect = control.rect;
            SendMessageW(control.hwnd, WM_SETFONT, display_font, 0);
            if control.dropdown_height.is_some() {
                SendMessageW(
                    control.hwnd,
                    CB_SETITEMHEIGHT,
                    usize::MAX,
                    scale(20, effective) as isize,
                );
                SendMessageW(
                    control.hwnd,
                    CB_SETITEMHEIGHT,
                    0,
                    scale(20, effective) as isize,
                );
            }
            SetWindowPos(
                control.hwnd,
                null_mut(),
                scale(rect.left, effective),
                scale(rect.top, effective),
                scale(rect.right - rect.left, effective),
                scale(
                    control.dropdown_height.unwrap_or(rect.bottom - rect.top),
                    effective,
                ),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
            );
        }
        if !self.font.is_null() {
            DeleteObject(self.font);
        }
        self.font = font;
        SetWindowPos(
            window,
            null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        RedrawWindow(
            window,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        if !self.font.is_null() {
            unsafe {
                DeleteObject(self.font);
            }
        }
    }
}

fn scale(value: i32, dpi: i32) -> i32 {
    (value * dpi + 48) / 96
}

unsafe fn window_dpi(window: HWND) -> u32 {
    let user32 = GetModuleHandleW(windows_sys::w!("user32.dll"));
    if let Some(address) = GetProcAddress(user32, windows_sys::s!("GetDpiForWindow")) {
        let get_dpi: unsafe extern "system" fn(HWND) -> u32 = std::mem::transmute(address);
        return get_dpi(window).max(96);
    }
    let dc = GetDC(window);
    if dc.is_null() {
        return 96;
    }
    let dpi = GetDeviceCaps(dc, LOGPIXELSX as i32);
    ReleaseDC(window, dc);
    dpi.max(96) as u32
}

unsafe fn adjust_window_rect(rect: &mut RECT, style: u32, exstyle: u32, dpi: u32) {
    let user32 = GetModuleHandleW(windows_sys::w!("user32.dll"));
    if let Some(address) = GetProcAddress(user32, windows_sys::s!("AdjustWindowRectExForDpi")) {
        let adjust: unsafe extern "system" fn(*mut RECT, u32, BOOL, u32, u32) -> BOOL =
            std::mem::transmute(address);
        if adjust(rect, style, 0, exstyle, dpi) != 0 {
            return;
        }
    }
    AdjustWindowRectEx(rect, style, 0, exstyle);
}
