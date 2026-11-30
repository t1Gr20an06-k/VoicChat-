use std::{fs, io, mem::size_of, path::PathBuf, ptr::null};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{Dwm::*, Gdi::*},
    UI::{Controls::*, Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
};

const BACKGROUND: u32 = rgb(31, 33, 37);
const FIELD: u32 = rgb(44, 47, 53);
const TEXT: u32 = rgb(241, 243, 246);
const DIM_TEXT: u32 = rgb(161, 168, 179);
const BORDER: u32 = rgb(103, 113, 127);
const FOCUS: u32 = rgb(136, 186, 247);
const SELECTION: u32 = rgb(49, 78, 114);

const fn rgb(red: u32, green: u32, blue: u32) -> u32 {
    red | (green << 8) | (blue << 16)
}

pub struct Theme {
    dark: bool,
    path: Option<PathBuf>,
    background: HBRUSH,
    field: HBRUSH,
}

impl Theme {
    pub fn load(role: &str) -> Self {
        let path = std::env::var_os("LOCALAPPDATA").map(|dir| {
            PathBuf::from(dir)
                .join("VoicChat")
                .join(format!("{role}-theme.txt"))
        });
        let dark = path
            .as_ref()
            .and_then(|path| fs::read_to_string(path).ok())
            .is_some_and(|saved| saved.trim() == "dark");
        unsafe {
            Self {
                dark,
                path,
                background: CreateSolidBrush(BACKGROUND),
                field: CreateSolidBrush(FIELD),
            }
        }
    }

    pub unsafe fn setup_selector(&self, selector: HWND) {
        for label in ["Светлая", "Тёмная"] {
            let wide: Vec<_> = label.encode_utf16().chain(Some(0)).collect();
            SendMessageW(selector, CB_ADDSTRING, 0, wide.as_ptr() as isize);
        }
        SendMessageW(selector, CB_SETITEMHEIGHT, usize::MAX, 20);
        SendMessageW(selector, CB_SETITEMHEIGHT, 0, 20);
        SendMessageW(selector, CB_SETCURSEL, self.dark as usize, 0);
    }

    pub unsafe fn change(&mut self, selector: HWND) -> io::Result<()> {
        match SendMessageW(selector, CB_GETCURSEL, 0, 0) {
            0 => self.dark = false,
            1 => self.dark = true,
            _ => return Ok(()),
        }
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        if let Some(path) = &self.path {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, if self.dark { "dark\n" } else { "light\n" })?;
        }
        Ok(())
    }

    /// Apply to a window belonging to the current GUI thread.
    pub unsafe fn apply(&self, hwnd: HWND) {
        let system_default = u32::MAX;
        for (attr, value) in [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(self.dark)),
            (
                DWMWA_CAPTION_COLOR,
                if self.dark {
                    BACKGROUND
                } else {
                    system_default
                },
            ),
            (
                DWMWA_TEXT_COLOR,
                if self.dark { TEXT } else { system_default },
            ),
        ] {
            DwmSetWindowAttribute(
                hwnd,
                attr as u32,
                (&value as *const u32).cast(),
                size_of::<u32>() as u32,
            );
        }
        RedrawWindow(
            hwnd,
            null(),
            std::ptr::null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME,
        );
    }

    /// Handle painting messages from the main window and its standard controls.
    pub unsafe fn paint(
        &self,
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        if message == WM_DRAWITEM && lparam != 0 {
            return self.draw_item(&*(lparam as *const DRAWITEMSTRUCT));
        }
        if !self.dark || self.background.is_null() || self.field.is_null() {
            return None;
        }
        let dc = wparam as HDC;
        match message {
            WM_ERASEBKGND => {
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                if GetClientRect(hwnd, &mut rect) != 0 {
                    FillRect(dc, &rect, self.background);
                }
                Some(1)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let control = lparam as HWND;
                let label = message == WM_CTLCOLORBTN
                    || (message == WM_CTLCOLORSTATIC && is_label(control));
                let (color, brush) = if label {
                    (BACKGROUND, self.background)
                } else {
                    (FIELD, self.field)
                };
                SetTextColor(
                    dc,
                    if IsWindowEnabled(control) != 0 {
                        TEXT
                    } else {
                        DIM_TEXT
                    },
                );
                SetBkColor(dc, color);
                Some(brush as LRESULT)
            }
            _ => None,
        }
    }

    unsafe fn draw_item(&self, item: &DRAWITEMSTRUCT) -> Option<LRESULT> {
        let button = item.CtlType == ODT_BUTTON;
        if !button && item.CtlType != ODT_COMBOBOX {
            return None;
        }
        let dc = item.hDC;
        let selected = item.itemState & ODS_SELECTED != 0;
        let focused = item.itemState & ODS_FOCUS != 0;
        let disabled = item.itemState & ODS_DISABLED != 0;
        let (fill, text, border) = if self.dark {
            (
                if selected { SELECTION } else { FIELD },
                if disabled { DIM_TEXT } else { TEXT },
                if focused { FOCUS } else { BORDER },
            )
        } else {
            (
                GetSysColor(if selected {
                    COLOR_HIGHLIGHT
                } else if button {
                    COLOR_BTNFACE
                } else {
                    COLOR_WINDOW
                }),
                GetSysColor(if disabled {
                    COLOR_GRAYTEXT
                } else if selected {
                    COLOR_HIGHLIGHTTEXT
                } else if button {
                    COLOR_BTNTEXT
                } else {
                    COLOR_WINDOWTEXT
                }),
                GetSysColor(if focused {
                    COLOR_HIGHLIGHT
                } else {
                    COLOR_BTNSHADOW
                }),
            )
        };
        let saved = SaveDC(dc);
        let brush = GetStockObject(DC_BRUSH) as HBRUSH;
        SetDCBrushColor(dc, fill);
        FillRect(dc, &item.rcItem, brush);
        if button || focused {
            SetDCBrushColor(dc, border);
            FrameRect(dc, &item.rcItem, brush);
        }
        let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HGDIOBJ;
        if !font.is_null() {
            SelectObject(dc, font);
        }
        SetTextColor(dc, text);
        SetBkMode(dc, TRANSPARENT as i32);
        let label = if button {
            let mut buffer = vec![0u16; GetWindowTextLengthW(item.hwndItem) as usize + 1];
            let count = GetWindowTextW(item.hwndItem, buffer.as_mut_ptr(), buffer.len() as i32);
            buffer.truncate(count as usize);
            buffer
        } else if item.itemID != u32::MAX {
            let index = item.itemID as usize;
            let length = SendMessageW(item.hwndItem, CB_GETLBTEXTLEN, index, 0);
            if length < 0 {
                Vec::new()
            } else {
                let mut buffer = vec![0u16; length as usize + 1];
                let count = SendMessageW(
                    item.hwndItem,
                    CB_GETLBTEXT,
                    index,
                    buffer.as_mut_ptr() as isize,
                );
                buffer.truncate(count.max(0) as usize);
                buffer
            }
        } else {
            Vec::new()
        };
        if !label.is_empty() {
            let mut rect = item.rcItem;
            rect.left += 6;
            rect.right -= 6;
            let align = if button { DT_CENTER } else { DT_LEFT };
            DrawTextW(
                dc,
                label.as_ptr(),
                label.len() as i32,
                &mut rect,
                align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
        if saved != 0 {
            RestoreDC(dc, saved);
        }
        Some(1)
    }
}

impl Drop for Theme {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.background);
            DeleteObject(self.field);
        }
    }
}

unsafe fn is_label(hwnd: HWND) -> bool {
    let mut name = [0u16; 16];
    let len = GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32);
    let static_class = [b'S', b't', b'a', b't', b'i', b'c'].map(u16::from);
    name[..len as usize] == static_class
}
