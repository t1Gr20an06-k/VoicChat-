use std::{io, mem::size_of, ptr, slice};

use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND},
    System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT},
};

struct Clipboard;

impl Clipboard {
    unsafe fn open(window: HWND) -> io::Result<Self> {
        if OpenClipboard(window) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

/// `window` must be a live window on the current thread.
pub unsafe fn copy(window: HWND, text: &str) -> io::Result<()> {
    let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let _clipboard = Clipboard::open(window)?;
    let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * size_of::<u16>());
    if memory.is_null() {
        return Err(io::Error::last_os_error());
    }
    let bytes = GlobalLock(memory).cast::<u16>();
    if bytes.is_null() {
        let error = io::Error::last_os_error();
        GlobalFree(memory);
        return Err(error);
    }
    ptr::copy_nonoverlapping(text.as_ptr(), bytes, text.len());
    GlobalUnlock(memory);
    if EmptyClipboard() == 0 || SetClipboardData(CF_UNICODETEXT as u32, memory).is_null() {
        let error = io::Error::last_os_error();
        GlobalFree(memory);
        return Err(error);
    }
    // Windows owns the memory after a successful SetClipboardData.
    Ok(())
}

/// `window` must be a live window on the current thread.
pub unsafe fn paste(window: HWND) -> io::Result<String> {
    let _clipboard = Clipboard::open(window)?;
    let memory = GetClipboardData(CF_UNICODETEXT as u32);
    if memory.is_null() {
        return Err(io::Error::other("В буфере обмена нет текста"));
    }
    let capacity = GlobalSize(memory) / size_of::<u16>();
    if capacity == 0 {
        return Err(io::Error::other("Буфер обмена пуст"));
    }
    let data = GlobalLock(memory).cast::<u16>();
    if data.is_null() {
        return Err(io::Error::last_os_error());
    }
    let text = slice::from_raw_parts(data, capacity.min(8192));
    let result = text
        .iter()
        .position(|&value| value == 0)
        .and_then(|len| String::from_utf16(&text[..len]).ok())
        .ok_or_else(|| io::Error::other("Приглашение слишком большое или повреждено"));
    GlobalUnlock(memory);
    result
}
