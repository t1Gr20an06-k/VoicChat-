#![cfg(windows)]
use crate::{session::Session, Args};
use anyhow::{Context, Result};
use std::{
    ffi::c_void,
    mem::zeroed,
    ptr::{null, null_mut},
    sync::{atomic::Ordering, Arc},
    thread::JoinHandle,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{GetStockObject, COLOR_WINDOW, DEFAULT_GUI_FONT, HBRUSH},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
};
const CONNECT: usize = 1;
const MUTE: usize = 2;
const PTT: usize = 3;

struct State {
    fields: Vec<HWND>,
    button: HWND,
    mute: HWND,
    ptt: HWND,
    status: HWND,
    people: HWND,
    inputs: Vec<String>,
    outputs: Vec<String>,
    session: Arc<Session>,
    worker: Option<JoinHandle<Result<()>>>,
    no_audio: bool,
}
pub fn run(args: Args) -> Result<()> {
    unsafe {
        let instance = GetModuleHandleW(null());
        let class_name = wide("VoicChatWindow");
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as usize as HBRUSH,
            lpszClassName: class_name.as_ptr(),
            ..zeroed()
        };
        anyhow::ensure!(
            RegisterClassW(&class) != 0,
            "Не удалось зарегистрировать окно"
        );
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("VoicChat").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            620,
            600,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        anyhow::ensure!(!hwnd.is_null(), "Не удалось создать окно");
        let state = match create(hwnd, &args) {
            Ok(state) => state,
            Err(error) => {
                DestroyWindow(hwnd);
                return Err(error);
            }
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(Box::new(state)) as isize);
        SetTimer(hwnd, 1, 200, None);
        ShowWindow(hwnd, SW_SHOW);
        let mut message: MSG = zeroed();
        loop {
            let result = GetMessageW(&mut message, null_mut(), 0, 0);
            if result == -1 {
                anyhow::bail!("Ошибка обработки сообщений Windows");
            }
            if result == 0 {
                break;
            }
            // Space is the global PTT key while connected; do not also let it
            // activate the focused Disconnect button or toggle a checkbox.
            let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !state.is_null()
                && (*state).worker.is_some()
                && matches!(message.message, WM_KEYDOWN | WM_KEYUP | WM_CHAR)
                && message.wParam == 0x20
            {
                continue;
            }
            if IsDialogMessageW(hwnd, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    Ok(())
}
unsafe fn control(
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
    rect: (i32, i32, i32, i32),
    id: usize,
) -> Result<HWND> {
    let hwnd = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(text).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        rect.0,
        rect.1,
        rect.2,
        rect.3,
        parent,
        id as *mut c_void,
        GetModuleHandleW(null()),
        null(),
    );
    anyhow::ensure!(!hwnd.is_null(), "Не удалось создать элемент {class}");
    SendMessageW(
        hwnd,
        WM_SETFONT,
        GetStockObject(DEFAULT_GUI_FONT) as usize,
        1,
    );
    Ok(hwnd)
}
unsafe fn create(hwnd: HWND, args: &Args) -> Result<State> {
    let host = voicechat_audio::default_host();
    let inputs = voicechat_audio::input_devices(&host)?;
    let outputs = voicechat_audio::output_devices(&host)?;
    let mut fields = Vec::new();
    for (index, (label, value)) in [
        ("Сервер IP:порт", args.server.to_string()),
        ("Пользователь", args.username.clone().unwrap_or_default()),
        ("Пароль", args.password.clone().unwrap_or_default()),
        (
            "Сертификат .der",
            args.ca_cert.to_string_lossy().into_owned(),
        ),
    ]
    .iter()
    .enumerate()
    {
        let y = 18 + index as i32 * 36;
        control(hwnd, "STATIC", label, 0, (16, y + 4, 130, 24), 0)?;
        fields.push(control(
            hwnd,
            "EDIT",
            value,
            WS_BORDER
                | WS_TABSTOP
                | ES_AUTOHSCROLL as u32
                | if index == 2 { ES_PASSWORD as u32 } else { 0 },
            (150, y, 430, 26),
            0,
        )?);
    }
    for (index, (label, values, requested)) in [
        ("Микрофон", &inputs, args.input_device.as_ref()),
        ("Вывод звука", &outputs, args.output_device.as_ref()),
    ]
    .iter()
    .enumerate()
    {
        let y = 162 + index as i32 * 36;
        control(hwnd, "STATIC", label, 0, (16, y + 4, 130, 24), 0)?;
        let combo = control(
            hwnd,
            "COMBOBOX",
            "",
            WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
            (150, y, 430, 220),
            0,
        )?;
        SendMessageW(
            combo,
            CB_ADDSTRING,
            0,
            wide("По умолчанию Windows").as_ptr() as isize,
        );
        for name in values.iter() {
            SendMessageW(combo, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
        }
        let selected = requested
            .and_then(|name| values.iter().position(|item| item == name))
            .map_or(0, |i| i + 1);
        SendMessageW(combo, CB_SETCURSEL, selected, 0);
        fields.push(combo);
    }
    let mute = control(
        hwnd,
        "BUTTON",
        "Выключить микрофон",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        (16, 242, 230, 26),
        MUTE,
    )?;
    let ptt = control(
        hwnd,
        "BUTTON",
        "Говорить по пробелу (PTT)",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        (270, 242, 300, 26),
        PTT,
    )?;
    SendMessageW(mute, BM_SETCHECK, args.mute as usize, 0);
    SendMessageW(ptt, BM_SETCHECK, args.push_to_talk as usize, 0);
    let button = control(
        hwnd,
        "BUTTON",
        "Подключиться",
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        (16, 280, 180, 32),
        CONNECT,
    )?;
    control(hwnd, "STATIC", "Участники", 0, (16, 326, 150, 24), 0)?;
    let people = control(
        hwnd,
        "EDIT",
        "",
        WS_BORDER | ES_READONLY as u32 | ES_MULTILINE as u32 | WS_VSCROLL,
        (16, 350, 564, 100),
        0,
    )?;
    let status = control(
        hwnd,
        "EDIT",
        "Готово",
        WS_BORDER | ES_READONLY as u32 | ES_MULTILINE as u32 | WS_VSCROLL,
        (16, 462, 564, 82),
        0,
    )?;
    Ok(State {
        fields,
        button,
        mute,
        ptt,
        status,
        people,
        inputs,
        outputs,
        session: Arc::new(Session::default()),
        worker: None,
        no_audio: args.no_audio,
    })
}
unsafe fn selected(hwnd: HWND, values: &[String]) -> Option<String> {
    let index = SendMessageW(hwnd, CB_GETCURSEL, 0, 0);
    if index <= 0 {
        None
    } else {
        values.get(index as usize - 1).cloned()
    }
}
unsafe fn connect(state: &mut State) -> Result<()> {
    if state.worker.is_some() {
        state.session.stop.store(true, Ordering::Relaxed);
        set_text(state.status, "Отключение...");
        EnableWindow(state.button, 0);
        return Ok(());
    }
    let args = Args {
        server: read_text(state.fields[0])
            .trim()
            .parse()
            .context("Введите IP:порт сервера")?,
        username: Some(read_text(state.fields[1])),
        password: Some(read_text(state.fields[2])),
        ca_cert: read_text(state.fields[3]).into(),
        bind: "0.0.0.0:0".parse().unwrap(),
        input_device: selected(state.fields[4], &state.inputs),
        output_device: selected(state.fields[5], &state.outputs),
        mute: checked(state.mute),
        push_to_talk: checked(state.ptt),
        no_audio: state.no_audio,
        gui: false,
    };
    anyhow::ensure!(
        !args.username.as_ref().unwrap().is_empty() && !args.password.as_ref().unwrap().is_empty(),
        "Введите пользователя и пароль"
    );
    let session = Arc::new(Session::default());
    session.mute.store(args.mute, Ordering::Relaxed);
    session.ptt.store(args.push_to_talk, Ordering::Relaxed);
    session.status("Подключение...");
    state.session = session.clone();
    state.worker = Some(
        std::thread::Builder::new()
            .name("voice-session".into())
            .spawn(move || {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()?
                    .block_on(crate::run(args, session))
            })?,
    );
    for &field in &state.fields {
        EnableWindow(field, 0);
    }
    set_text(state.button, "Отключиться");
    Ok(())
}
unsafe fn refresh(state: &mut State) {
    if state
        .worker
        .as_ref()
        .is_some_and(|worker| worker.is_finished())
    {
        let result = state.worker.take().unwrap().join();
        let status = match result {
            Ok(Ok(())) => "Отключено".into(),
            Ok(Err(error)) => format!("Ошибка: {error:#}"),
            Err(_) => "Ошибка фонового потока".into(),
        };
        state.session.status(status);
        state.session.view.lock().unwrap().participants.clear();
        for &field in &state.fields {
            EnableWindow(field, 1);
        }
        EnableWindow(state.button, 1);
        set_text(state.button, "Подключиться");
    }
    let view = state.session.view.lock().unwrap();
    if !view.status.is_empty() {
        let status = if state.worker.is_some() && view.rtt_ms > 0 {
            format!("{} · RTT {} мс", view.status, view.rtt_ms)
        } else {
            view.status.clone()
        };
        set_text(state.status, &status);
    }
    set_text(state.people, &view.participants.join("\r\n"));
}
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    if message == WM_NCDESTROY && !ptr.is_null() {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let state = Box::from_raw(ptr);
        state.session.stop.store(true, Ordering::Relaxed);
        drop(state);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    if !ptr.is_null() {
        match message {
            WM_TIMER => {
                refresh(&mut *ptr);
                return 0;
            }
            WM_COMMAND if wparam >> 16 == BN_CLICKED as usize => {
                let state = &mut *ptr;
                match wparam & 0xffff {
                    CONNECT => {
                        if let Err(error) = connect(state) {
                            state.session.status(format!("Ошибка: {error:#}"));
                        }
                    }
                    MUTE => state
                        .session
                        .mute
                        .store(checked(state.mute), Ordering::Relaxed),
                    PTT => state
                        .session
                        .ptt
                        .store(checked(state.ptt), Ordering::Relaxed),
                    _ => {}
                }
                return 0;
            }
            _ => {}
        }
    }
    match message {
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}
unsafe fn checked(hwnd: HWND) -> bool {
    SendMessageW(hwnd, BM_GETCHECK, 0, 0) == 1
}
unsafe fn read_text(hwnd: HWND) -> String {
    let mut text = vec![0; GetWindowTextLengthW(hwnd) as usize + 1];
    let count = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
    String::from_utf16_lossy(&text[..count as usize])
}
unsafe fn set_text(hwnd: HWND, text: &str) {
    if read_text(hwnd) != text {
        SetWindowTextW(hwnd, wide(text).as_ptr());
    }
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[test]
    fn hidden_window_settings_error_and_retry() {
        unsafe {
            let instance = GetModuleHandleW(null());
            let name = wide("VoicChatHiddenTest");
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: name.as_ptr(),
                ..zeroed()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let hwnd = CreateWindowExW(
                0,
                name.as_ptr(),
                name.as_ptr(),
                0,
                0,
                0,
                620,
                600,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            assert!(!hwnd.is_null());
            let args = Args::parse_from([
                "client",
                "--gui",
                "--no-audio",
                "--username",
                "test",
                "--password",
                "test",
                "--ca-cert",
                "missing-gui-test-cert.der",
            ]);
            let state = Box::new(create(hwnd, &args).unwrap());
            let ptr = Box::into_raw(state);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
            assert!(selected((&(*ptr).fields)[4], &(*ptr).inputs).is_none());
            SendMessageW((*ptr).mute, BM_SETCHECK, 1, 0);
            SendMessageW(hwnd, WM_COMMAND, MUTE, 0);
            assert!((&(*ptr).session).mute.load(Ordering::Relaxed));
            SendMessageW((*ptr).ptt, BM_SETCHECK, 1, 0);
            SendMessageW(hwnd, WM_COMMAND, PTT, 0);
            assert!((&(*ptr).session).ptt.load(Ordering::Relaxed));
            for _ in 0..2 {
                connect(&mut *ptr).unwrap();
                assert!(read_text((*ptr).button).contains("Отключиться"));
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while (*ptr).worker.is_some() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    refresh(&mut *ptr);
                }
                assert!((*ptr).worker.is_none());
                assert!(read_text((*ptr).status).contains("missing-gui-test-cert.der"));
                assert_eq!(read_text((*ptr).button), "Подключиться");
            }
            DestroyWindow(hwnd);
        }
    }
}
