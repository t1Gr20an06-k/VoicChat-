#![cfg(windows)]
use crate::{session::Session, Args, PttKey};
use anyhow::{Context, Result};
use std::{
    ffi::c_void,
    mem::zeroed,
    ptr::{null, null_mut},
    sync::{atomic::Ordering, Arc},
    thread::JoinHandle,
};
use voicechat_support::{dpi::Layout, theme::Theme};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{GetStockObject, COLOR_WINDOW, DEFAULT_GUI_FONT, HBRUSH},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
};
const CONNECT: usize = 1;
const MUTE: usize = 2;
const PTT: usize = 3;
const PEOPLE: usize = 4;
const VOLUME: usize = 5;
const BROWSE: usize = 6;
const AUDIO_TEST: usize = 7;
const LOGS: usize = 8;
const NOISE_REDUCTION: usize = 9;
const THEME_SELECTOR: usize = 10;
const PTT_KEY: usize = 11;
const PASTE_INVITE: usize = 12;

struct State {
    theme: Theme,
    layout: Layout,
    fields: Vec<HWND>,
    button: HWND,
    mute: HWND,
    ptt: HWND,
    ptt_key: HWND,
    noise_reduction: HWND,
    status: HWND,
    people: HWND,
    volume: HWND,
    displayed: Vec<voicechat_protocol::Participant>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    session: Arc<Session>,
    worker: Option<JoinHandle<Result<()>>>,
    no_audio: bool,
    test_button: HWND,
    testing_audio: bool,
}
pub fn run(args: Args) -> Result<()> {
    let result = run_inner(args);
    if let Err(error) = &result {
        tracing::error!(%error, "client window failed");
        unsafe {
            MessageBoxW(
                null_mut(),
                wide(&format!("{error:#}")).as_ptr(),
                wide("VoicChat").as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    result
}
fn run_inner(args: Args) -> Result<()> {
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
            650,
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
        let state = Box::into_raw(Box::new(state));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
        (*state).layout.apply_current(hwnd);
        (*state).theme.apply(hwnd);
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
            // While PTT is active, avoid dispatching its key as a UI shortcut too.
            let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !state.is_null()
                && (*state).worker.is_some()
                && !(*state).testing_audio
                && (&(*state).session).ptt.load(Ordering::Relaxed)
                && matches!(
                    message.message,
                    WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
                )
                && message.wParam == (&(*state).session).ptt_key.load(Ordering::Relaxed) as usize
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
    let style = if class == "BUTTON" && style & BS_TYPEMASK as u32 == BS_PUSHBUTTON as u32 {
        style | BS_OWNERDRAW as u32
    } else {
        style
    };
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
    let theme = Theme::load("client");
    let host = voicechat_audio::default_host();
    let inputs = voicechat_audio::input_devices(&host).unwrap_or_default();
    let outputs = voicechat_audio::output_devices(&host).unwrap_or_default();
    let mut fields = Vec::new();
    for (index, (label, value)) in [
        ("Сервер IP:порт", args.server.to_string()),
        (
            "Ваш ник или логин",
            args.username.clone().unwrap_or_default(),
        ),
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
            (
                150,
                y,
                match index {
                    0 => 236,
                    3 => 330,
                    _ => 430,
                },
                26,
            ),
            0,
        )?);
    }
    control(
        hwnd,
        "BUTTON",
        "Вставить приглашение",
        WS_TABSTOP,
        (396, 18, 184, 26),
        PASTE_INVITE,
    )?;
    control(
        hwnd,
        "BUTTON",
        "Обзор...",
        WS_TABSTOP,
        (486, 126, 94, 26),
        BROWSE,
    )?;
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
            WS_TABSTOP
                | WS_VSCROLL
                | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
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
        SendMessageW(combo, CB_SETITEMHEIGHT, usize::MAX, 20);
        SendMessageW(combo, CB_SETITEMHEIGHT, 0, 20);
        fields.push(combo);
    }
    let mute = control(
        hwnd,
        "BUTTON",
        "Выключить микрофон",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        (16, 242, 168, 26),
        MUTE,
    )?;
    let ptt = control(
        hwnd,
        "BUTTON",
        "Говорить по клавише (PTT)",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        (190, 242, 200, 26),
        PTT,
    )?;
    let noise_reduction = control(
        hwnd,
        "BUTTON",
        "Шумоподавление",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        (400, 242, 180, 26),
        NOISE_REDUCTION,
    )?;
    SendMessageW(mute, BM_SETCHECK, args.mute as usize, 0);
    SendMessageW(ptt, BM_SETCHECK, args.push_to_talk as usize, 0);
    SendMessageW(
        noise_reduction,
        BM_SETCHECK,
        args.noise_reduction as usize,
        0,
    );
    let button = control(
        hwnd,
        "BUTTON",
        "Подключиться",
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        (16, 280, 180, 32),
        CONNECT,
    )?;
    let test_button = control(
        hwnd,
        "BUTTON",
        "Проверить микрофон",
        WS_TABSTOP,
        (210, 280, 220, 32),
        AUDIO_TEST,
    )?;
    control(
        hwnd,
        "BUTTON",
        "Журналы",
        WS_TABSTOP,
        (446, 280, 134, 32),
        LOGS,
    )?;
    control(hwnd, "STATIC", "Участники", 0, (16, 326, 150, 24), 0)?;
    control(hwnd, "STATIC", "Клавиша PTT", 0, (174, 326, 100, 22), 0)?;
    let ptt_key = control(
        hwnd,
        "COMBOBOX",
        "",
        WS_TABSTOP | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
        (274, 318, 105, 176),
        PTT_KEY,
    )?;
    for (_, label) in PttKey::CHOICES {
        SendMessageW(ptt_key, CB_ADDSTRING, 0, wide(label).as_ptr() as isize);
    }
    SendMessageW(ptt_key, CB_SETITEMHEIGHT, usize::MAX, 20);
    SendMessageW(ptt_key, CB_SETITEMHEIGHT, 0, 20);
    let index = PttKey::CHOICES
        .iter()
        .position(|(key, _)| *key == args.ptt_key)
        .unwrap_or(0);
    SendMessageW(ptt_key, CB_SETCURSEL, index, 0);
    control(hwnd, "STATIC", "Тема", 0, (390, 326, 55, 22), 0)?;
    let theme_selector = control(
        hwnd,
        "COMBOBOX",
        "",
        WS_TABSTOP | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
        (450, 318, 130, 100),
        THEME_SELECTOR,
    )?;
    theme.setup_selector(theme_selector);
    let people = control(
        hwnd,
        "LISTBOX",
        "",
        WS_BORDER | WS_TABSTOP | LBS_NOTIFY as u32 | WS_VSCROLL,
        (16, 350, 564, 100),
        PEOPLE,
    )?;
    control(
        hwnd,
        "STATIC",
        "Громкость выбранного, %",
        0,
        (16, 464, 210, 24),
        0,
    )?;
    let volume = control(
        hwnd,
        "EDIT",
        "100",
        WS_BORDER | WS_TABSTOP | ES_NUMBER as u32,
        (230, 460, 65, 26),
        0,
    )?;
    control(
        hwnd,
        "BUTTON",
        "Применить (0–200)",
        WS_TABSTOP,
        (310, 460, 190, 28),
        VOLUME,
    )?;
    let status = control(
        hwnd,
        "EDIT",
        "Готово",
        WS_BORDER | ES_READONLY as u32 | ES_MULTILINE as u32 | WS_VSCROLL,
        (16, 500, 564, 92),
        0,
    )?;
    Ok(State {
        theme,
        layout: Layout::capture(hwnd, 600, 610),
        fields,
        button,
        mute,
        ptt,
        ptt_key,
        noise_reduction,
        status,
        people,
        volume,
        displayed: Vec::new(),
        inputs,
        outputs,
        session: Arc::new(Session::default()),
        worker: None,
        no_audio: args.no_audio,
        test_button,
        testing_audio: false,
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
        ptt_key: selected_ptt_key(state.ptt_key),
        no_audio: state.no_audio,
        gui: false,
        audio_test: false,
        noise_reduction: checked(state.noise_reduction),
    };
    anyhow::ensure!(
        !args.username.as_ref().unwrap().is_empty() && !args.password.as_ref().unwrap().is_empty(),
        "Введите свой ник или логин и пароль от администратора"
    );
    if !cfg!(test) {
        crate::settings::save(&args).context("Cannot save client settings")?;
    }
    let session = Arc::new(Session::default());
    session.mute.store(args.mute, Ordering::Relaxed);
    session.ptt.store(args.push_to_talk, Ordering::Relaxed);
    session.ptt_key.store(args.ptt_key.vk(), Ordering::Relaxed);
    session
        .noise_reduction
        .store(args.noise_reduction, Ordering::Relaxed);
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
    EnableWindow(state.test_button, 0);
    Ok(())
}
unsafe fn test_audio(state: &mut State) -> Result<()> {
    if state.worker.is_some() {
        if state.testing_audio {
            state.session.stop.store(true, Ordering::Relaxed);
            EnableWindow(state.test_button, 0);
        }
        return Ok(());
    }
    let input = selected(state.fields[4], &state.inputs);
    let output = selected(state.fields[5], &state.outputs);
    let session = Arc::new(Session::default());
    session
        .noise_reduction
        .store(checked(state.noise_reduction), Ordering::Relaxed);
    session.status("Запуск проверки микрофона...");
    state.session = session.clone();
    state.worker = Some(
        std::thread::Builder::new()
            .name("audio-test".into())
            .spawn(move || {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()?
                    .block_on(crate::local_audio_test(input, output, session))
            })?,
    );
    state.testing_audio = true;
    for &field in &state.fields {
        EnableWindow(field, 0);
    }
    EnableWindow(state.button, 0);
    EnableWindow(state.mute, 0);
    EnableWindow(state.ptt, 0);
    set_text(state.test_button, "Остановить проверку");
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
            Ok(Err(error)) => {
                tracing::error!(%error, "client session failed");
                format!("Ошибка: {error:#}")
            }
            Err(_) => "Ошибка фонового потока".into(),
        };
        state.session.status(status);
        state.session.view.lock().unwrap().participants.clear();
        for &field in &state.fields {
            EnableWindow(field, 1);
        }
        EnableWindow(state.button, 1);
        EnableWindow(state.test_button, 1);
        EnableWindow(state.mute, 1);
        EnableWindow(state.ptt, 1);
        state.testing_audio = false;
        set_text(state.test_button, "Проверить микрофон");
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
    if state.displayed != view.participants {
        let index = SendMessageW(state.people, LB_GETCURSEL, 0, 0);
        let previous = state.displayed.get(index as usize).map(|p| p.id);
        SendMessageW(state.people, LB_RESETCONTENT, 0, 0);
        for person in &view.participants {
            SendMessageW(
                state.people,
                LB_ADDSTRING,
                0,
                wide(&person.username).as_ptr() as isize,
            );
        }
        state.displayed = view.participants.clone();
        let selected = state
            .displayed
            .iter()
            .position(|p| Some(p.id) == previous)
            .unwrap_or(0);
        SendMessageW(state.people, LB_SETCURSEL, selected, 0);
        let gain = state
            .displayed
            .get(selected)
            .and_then(|p| view.volumes.get(&p.id))
            .copied()
            .unwrap_or(1.0);
        set_text(state.volume, &format!("{:.0}", gain * 100.0));
    }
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
        if let Some(result) = (*ptr).theme.paint(hwnd, message, wparam, lparam) {
            return result;
        }
        match message {
            WM_DPICHANGED if lparam != 0 => {
                let suggested = *(lparam as *const windows_sys::Win32::Foundation::RECT);
                (*ptr)
                    .layout
                    .apply(hwnd, (wparam & 0xffff) as u32, suggested);
                return 0;
            }
            WM_COMMAND if wparam & 0xffff == PTT_KEY && wparam >> 16 == CBN_SELCHANGE as usize => {
                let state = &*ptr;
                state
                    .session
                    .ptt_key
                    .store(selected_ptt_key(state.ptt_key).vk(), Ordering::Relaxed);
                return 0;
            }
            WM_COMMAND
                if wparam & 0xffff == THEME_SELECTOR && wparam >> 16 == CBN_SELCHANGE as usize =>
            {
                if let Err(error) = (*ptr).theme.change(lparam as HWND) {
                    tracing::warn!(%error, "could not save client theme");
                }
                (*ptr).theme.apply(hwnd);
                return 0;
            }
            WM_COMMAND if wparam & 0xffff == PEOPLE && wparam >> 16 == LBN_SELCHANGE as usize => {
                let state = &mut *ptr;
                let index = SendMessageW(state.people, LB_GETCURSEL, 0, 0);
                if let Some(person) = state.displayed.get(index as usize) {
                    let gain = state
                        .session
                        .view
                        .lock()
                        .unwrap()
                        .volumes
                        .get(&person.id)
                        .copied()
                        .unwrap_or(1.0);
                    set_text(state.volume, &format!("{:.0}", gain * 100.0));
                }
                return 0;
            }
            WM_TIMER => {
                refresh(&mut *ptr);
                return 0;
            }
            WM_COMMAND if wparam >> 16 == BN_CLICKED as usize => {
                let state = &mut *ptr;
                match wparam & 0xffff {
                    PASTE_INVITE if state.worker.is_none() => {
                        let result = voicechat_support::clipboard::paste(hwnd)
                            .context("Не удалось прочитать буфер обмена")
                            .and_then(|text| crate::invite::import(&text));
                        match result {
                            Ok((address, certificate)) => {
                                set_text(state.fields[0], &address.to_string());
                                set_text(state.fields[3], &certificate.to_string_lossy());
                                set_text(state.fields[2], "");
                                state.session.status("Приглашение принято. Придумайте ник и введите пароль от администратора.");
                                windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(
                                    state.fields[1],
                                );
                            }
                            Err(error) => state
                                .session
                                .status(format!("Ошибка приглашения: {error:#}")),
                        }
                    }
                    LOGS => {
                        if let Err(error) = voicechat_support::open_logs() {
                            tracing::error!(%error, "cannot open logs");
                            state
                                .session
                                .status(format!("Не удалось открыть журналы: {error}"));
                        }
                    }
                    AUDIO_TEST => {
                        if let Err(error) = test_audio(state) {
                            tracing::error!(%error, "microphone test failed");
                            state.session.status(format!("Ошибка: {error:#}"));
                        }
                    }
                    BROWSE if state.worker.is_none() => {
                        use windows_sys::Win32::UI::Controls::Dialogs::*;
                        let mut path = vec![0u16; 32768];
                        let filter = wide("Сертификат сервера (*.der)\0*.der\0\0");
                        let mut dialog: OPENFILENAMEW = zeroed();
                        dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
                        dialog.hwndOwner = hwnd;
                        dialog.lpstrFilter = filter.as_ptr();
                        dialog.lpstrFile = path.as_mut_ptr();
                        dialog.nMaxFile = path.len() as u32;
                        dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
                        if GetOpenFileNameW(&mut dialog) != 0 {
                            let len = path.iter().position(|&c| c == 0).unwrap_or(path.len());
                            set_text(state.fields[3], &String::from_utf16_lossy(&path[..len]));
                        }
                    }
                    VOLUME => {
                        let index = SendMessageW(state.people, LB_GETCURSEL, 0, 0);
                        if let Some(person) = state.displayed.get(index as usize) {
                            match read_text(state.volume).parse::<u32>() {
                                Ok(value) if value <= 200 => {
                                    state
                                        .session
                                        .view
                                        .lock()
                                        .unwrap()
                                        .volumes
                                        .insert(person.id, value as f32 / 100.0);
                                }
                                _ => {
                                    MessageBoxW(
                                        hwnd,
                                        wide("Введите громкость от 0 до 200 процентов").as_ptr(),
                                        wide("VoicChat").as_ptr(),
                                        MB_OK | MB_ICONINFORMATION,
                                    );
                                }
                            }
                        }
                    }
                    CONNECT => {
                        if let Err(error) = connect(state) {
                            tracing::error!(%error, "connection setup failed");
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
                    NOISE_REDUCTION => state
                        .session
                        .noise_reduction
                        .store(checked(state.noise_reduction), Ordering::Relaxed),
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
unsafe fn selected_ptt_key(hwnd: HWND) -> PttKey {
    let index = SendMessageW(hwnd, CB_GETCURSEL, 0, 0);
    PttKey::CHOICES
        .get(index as usize)
        .map(|(key, _)| *key)
        .unwrap_or_default()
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
            SendMessageW((*ptr).noise_reduction, BM_SETCHECK, 1, 0);
            SendMessageW(hwnd, WM_COMMAND, NOISE_REDUCTION, 0);
            assert!((&(*ptr).session).noise_reduction.load(Ordering::Relaxed));
            (&(*ptr).session).view.lock().unwrap().participants =
                vec![voicechat_protocol::Participant {
                    id: 42,
                    username: "alice".into(),
                    session_id: 1,
                }];
            refresh(&mut *ptr);
            set_text((*ptr).volume, "35");
            SendMessageW(hwnd, WM_COMMAND, VOLUME, 0);
            assert_eq!(
                (&(*ptr).session).view.lock().unwrap().volumes.get(&42),
                Some(&0.35)
            );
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
            // Exercise the test button without opening a real microphone.
            let missing = "VoicChat nonexistent test microphone";
            (&mut (*ptr).inputs).push(missing.into());
            let index = SendMessageW(
                (&(*ptr).fields)[4],
                CB_ADDSTRING,
                0,
                wide(missing).as_ptr() as isize,
            );
            SendMessageW((&(*ptr).fields)[4], CB_SETCURSEL, index as usize, 0);
            test_audio(&mut *ptr).unwrap();
            assert!((*ptr).testing_audio);
            assert!((&(*ptr).session).noise_reduction.load(Ordering::Relaxed));
            SendMessageW((*ptr).noise_reduction, BM_SETCHECK, 0, 0);
            SendMessageW(hwnd, WM_COMMAND, NOISE_REDUCTION, 0);
            assert!(!(&(*ptr).session).noise_reduction.load(Ordering::Relaxed));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while (*ptr).worker.is_some() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
                refresh(&mut *ptr);
            }
            assert!((*ptr).worker.is_none());
            assert!(!(*ptr).testing_audio);
            assert!(read_text((*ptr).status).contains("микрофон не найден"));
            assert_eq!(read_text((*ptr).test_button), "Проверить микрофон");
            DestroyWindow(hwnd);
        }
    }
}
