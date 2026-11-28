#![cfg(windows)]

use std::{
    ffi::c_void,
    mem::zeroed,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::Result;
use windows_sys::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{COLOR_WINDOW, HBRUSH},
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, LoadCursorW, PostQuitMessage,
        RegisterClassW, SendMessageW, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
        TranslateMessage, BS_DEFPUSHBUTTON, CW_USEDEFAULT, ES_AUTOHSCROLL, ES_PASSWORD,
        GWLP_USERDATA, IDC_ARROW, MSG, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_NCDESTROY, WNDCLASSW,
        WS_BORDER, WS_CHILD, WS_EX_CLIENTEDGE, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE,
    },
};

use crate::{run as client_run, Args};

const CONNECT_BUTTON: usize = 1;

struct GuiState {
    server: HWND,
    username: HWND,
    password: HWND,
    status: HWND,
    ca_cert: std::path::PathBuf,
    stop: Arc<AtomicBool>,
}

pub fn run(args: Args) -> Result<()> {
    let instance = unsafe { GetModuleHandleW(null()) };
    if instance.is_null() {
        anyhow::bail!("не удалось получить дескриптор приложения");
    }
    let class_name = wide("VoicChatWindow");
    let window_title = wide("VoicChat");
    let cursor = unsafe { LoadCursorW(null_mut(), IDC_ARROW) };
    let class = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: null_mut(),
        hCursor: cursor,
        hbrBackground: (COLOR_WINDOW + 1) as usize as HBRUSH,
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        anyhow::bail!("не удалось зарегистрировать окно");
    }

    let state = Box::new(GuiState {
        server: null_mut(),
        username: null_mut(),
        password: null_mut(),
        status: null_mut(),
        ca_cert: args.ca_cert.clone(),
        stop: Arc::new(AtomicBool::new(false)),
    });
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            430,
            280,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if hwnd.is_null() {
        anyhow::bail!("не удалось создать окно");
    }
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
    }
    create_controls(
        hwnd,
        instance,
        &args.server.to_string(),
        args.username.as_deref().unwrap_or_default(),
    )?;
    unsafe {
        ShowWindow(hwnd, 1);
    }

    let mut message: MSG = unsafe { zeroed() };
    loop {
        let result = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if result <= 0 {
            break;
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

fn create_controls(
    hwnd: HWND,
    instance: HINSTANCE,
    initial_server: &str,
    initial_username: &str,
) -> Result<()> {
    let label = |text: &str, y: i32| {
        let text = wide(text);
        unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                text.as_ptr(),
                WS_CHILD | WS_VISIBLE,
                20,
                y,
                100,
                24,
                hwnd,
                null_mut(),
                instance,
                null(),
            )
        }
    };
    label("Сервер", 22);
    label("Пользователь", 62);
    label("Пароль", 102);
    let server = edit(hwnd, instance, 125, 18, initial_server, false);
    let username = edit(hwnd, instance, 125, 58, initial_username, false);
    let password = edit(hwnd, instance, 125, 98, "", true);
    let button_text = wide("Подключиться");
    let button = unsafe {
        CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            button_text.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            125,
            140,
            150,
            30,
            hwnd,
            CONNECT_BUTTON as *mut c_void,
            instance,
            null(),
        )
    };
    let status = edit(hwnd, instance, 20, 190, "Готово", false);
    unsafe {
        SendMessageW(status, 0x00CF, 0, 0); // ES_READONLY
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GuiState;
        if !state.is_null() {
            (*state).server = server;
            (*state).username = username;
            (*state).password = password;
            (*state).status = status;
        }
    }
    if button.is_null()
        || server.is_null()
        || username.is_null()
        || password.is_null()
        || status.is_null()
    {
        anyhow::bail!("не удалось создать элементы интерфейса");
    }
    Ok(())
}

fn edit(parent: HWND, instance: HINSTANCE, x: i32, y: i32, value: &str, password: bool) -> HWND {
    let mut style = WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32;
    if password {
        style |= ES_PASSWORD as u32;
    }
    let value = wide(value);
    unsafe {
        CreateWindowExW(
            WS_EX_CLIENTEDGE,
            wide("EDIT").as_ptr(),
            value.as_ptr(),
            style,
            x,
            y,
            250,
            24,
            parent,
            null_mut(),
            instance,
            null(),
        )
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_COMMAND if (wparam & 0xffff) as usize == CONNECT_BUTTON => {
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GuiState;
            if !state_ptr.is_null() {
                let state = &*state_ptr;
                let server_text = read_text(state.server);
                let username = read_text(state.username);
                let password = read_text(state.password);
                let parsed = match server_text.parse() {
                    Ok(server) => server,
                    Err(_) => {
                        set_text(state.status, "Неверный адрес сервера");
                        return 0;
                    }
                };
                if username.is_empty() || password.is_empty() {
                    set_text(state.status, "Введите пользователя и пароль");
                    return 0;
                }
                set_text(state.status, "Подключение...");
                state.stop.store(false, Ordering::Relaxed);
                let args = Args {
                    server: parsed,
                    username: Some(username),
                    password: Some(password),
                    ca_cert: state.ca_cert.clone(),
                    bind: "0.0.0.0:0".parse().unwrap(),
                    no_audio: false,
                    push_to_talk: false,
                    mute: false,
                    gui: false,
                };
                let stop = state.stop.clone();
                std::thread::spawn(move || {
                    let runtime = match tokio::runtime::Runtime::new() {
                        Ok(runtime) => runtime,
                        Err(_) => return,
                    };
                    let _ = runtime.block_on(client_run(args, stop));
                });
            }
            0
        }
        WM_CLOSE => {
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GuiState;
            if !state_ptr.is_null() {
                (*state_ptr).stop.store(true, Ordering::Relaxed);
            }
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        WM_NCDESTROY => {
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut GuiState;
            if !state_ptr.is_null() {
                drop(Box::from_raw(state_ptr));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            DefWindowProcW(hwnd, message, wparam, _lparam)
        }
        _ => DefWindowProcW(hwnd, message, wparam, _lparam),
    }
}

unsafe fn read_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    let mut buffer = vec![0u16; len as usize + 1];
    let written = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
    String::from_utf16_lossy(&buffer[..written as usize])
}

unsafe fn set_text(hwnd: HWND, text: &str) {
    let text = wide(text);
    SetWindowTextW(hwnd, text.as_ptr());
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
