use super::*;
use std::{
    mem::zeroed,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    thread::JoinHandle,
};
use voicechat_support::{dpi::Layout, theme::Theme};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::Dialogs::*, Input::KeyboardAndMouse::EnableWindow, Shell::ShellExecuteW,
        WindowsAndMessaging::*,
    },
};

const THEME_SELECTOR: usize = 7;
const SET_ROOM_PASSWORD: usize = 8;
const DISABLE_ROOM_PASSWORD: usize = 9;
const COPY_INVITE: usize = 10;

struct State {
    theme: Theme,
    layout: Layout,
    folder: HWND,
    bind: HWND,
    username: HWND,
    password: HWND,
    room_password: HWND,
    invite_address: HWND,
    users: HWND,
    status: HWND,
    toggle: HWND,
    edits: Vec<HWND>,
    worker: Option<JoinHandle<Result<()>>>,
    closing: bool,
    stop: Arc<AtomicBool>,
    message: Arc<std::sync::Mutex<String>>,
}
pub fn run() -> Result<()> {
    let result = run_inner();
    if let Err(error) = &result {
        tracing::error!(%error, "server window failed");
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
fn run_inner() -> Result<()> {
    unsafe {
        let name = wide("VoicChatServerWindow");
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(null()),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as usize as HBRUSH,
            lpszClassName: name.as_ptr(),
            ..zeroed()
        };
        anyhow::ensure!(
            RegisterClassW(&class) != 0,
            "Не удалось зарегистрировать окно сервера"
        );
        let hwnd = CreateWindowExW(
            0,
            name.as_ptr(),
            wide("VoicChat — сервер").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            680,
            590,
            null_mut(),
            null_mut(),
            class.hInstance,
            null(),
        );
        anyhow::ensure!(!hwnd.is_null(), "Не удалось создать окно сервера");
        let state = create(hwnd)?;
        let state = Box::into_raw(Box::new(state));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
        (*state).layout.apply_current(hwnd);
        (*state).theme.apply(hwnd);
        SetTimer(hwnd, 1, 200, None);
        ShowWindow(hwnd, SW_SHOW);
        let mut msg: MSG = zeroed();
        loop {
            let result = GetMessageW(&mut msg, null_mut(), 0, 0);
            if result == 0 {
                break;
            }
            anyhow::ensure!(result != -1, "Ошибка обработки сообщений");
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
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
    let style = if class == "BUTTON" {
        style | BS_OWNERDRAW as u32
    } else {
        style
    };
    let h = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(text).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        rect.0,
        rect.1,
        rect.2,
        rect.3,
        parent,
        id as _,
        GetModuleHandleW(null()),
        null(),
    );
    anyhow::ensure!(!h.is_null(), "Не удалось создать элемент окна");
    SendMessageW(h, WM_SETFONT, GetStockObject(DEFAULT_GUI_FONT) as usize, 1);
    Ok(h)
}
unsafe fn create(hwnd: HWND) -> Result<State> {
    let theme = Theme::load("server");
    let default = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .context("Не найдена папка LOCALAPPDATA")?
        .join("VoicChat")
        .join("server-data");
    control(
        hwnd,
        "STATIC",
        "Папка данных сервера",
        0,
        (16, 18, 200, 22),
        0,
    )?;
    let folder = control(
        hwnd,
        "EDIT",
        &default.to_string_lossy(),
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
        (16, 44, 630, 26),
        0,
    )?;
    control(hwnd, "STATIC", "Слушать IP:порт", 0, (16, 86, 150, 22), 0)?;
    let bind = control(
        hwnd,
        "EDIT",
        "0.0.0.0:5000",
        WS_BORDER | WS_TABSTOP,
        (176, 82, 250, 26),
        0,
    )?;
    control(hwnd, "STATIC", "Тема", 0, (450, 86, 54, 22), 0)?;
    let theme_selector = control(
        hwnd,
        "COMBOBOX",
        "",
        WS_TABSTOP | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
        (510, 82, 136, 100),
        THEME_SELECTOR,
    )?;
    theme.setup_selector(theme_selector);
    let toggle = control(
        hwnd,
        "BUTTON",
        "Запустить сервер",
        WS_TABSTOP,
        (16, 122, 200, 32),
        1,
    )?;
    control(
        hwnd,
        "BUTTON",
        "Сохранить сертификат...",
        WS_TABSTOP,
        (230, 122, 230, 32),
        4,
    )?;
    control(
        hwnd,
        "BUTTON",
        "Папка данных",
        WS_TABSTOP,
        (474, 122, 172, 32),
        5,
    )?;
    control(hwnd, "STATIC", "Пользователь", 0, (16, 174, 130, 22), 0)?;
    let username = control(
        hwnd,
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
        (150, 170, 180, 26),
        0,
    )?;
    control(hwnd, "STATIC", "Пароль", 0, (344, 174, 70, 22), 0)?;
    let password = control(
        hwnd,
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | ES_PASSWORD as u32 | ES_AUTOHSCROLL as u32,
        (420, 170, 226, 26),
        0,
    )?;
    let add = control(
        hwnd,
        "BUTTON",
        "Добавить пользователя",
        WS_TABSTOP,
        (16, 210, 230, 30),
        2,
    )?;
    let remove = control(
        hwnd,
        "BUTTON",
        "Удалить выбранного",
        WS_TABSTOP,
        (260, 210, 220, 30),
        3,
    )?;
    control(
        hwnd,
        "BUTTON",
        "Журналы",
        WS_TABSTOP,
        (494, 210, 152, 30),
        6,
    )?;
    let users = control(
        hwnd,
        "LISTBOX",
        "",
        WS_BORDER | WS_TABSTOP | WS_VSCROLL,
        (16, 250, 630, 93),
        0,
    )?;
    control(hwnd, "STATIC", "Пароль комнаты", 0, (16, 358, 142, 22), 0)?;
    let room_password = control(
        hwnd,
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | (ES_PASSWORD | ES_AUTOHSCROLL) as u32,
        (166, 354, 185, 26),
        0,
    )?;
    let set_room_password = control(
        hwnd,
        "BUTTON",
        "Задать пароль",
        WS_TABSTOP,
        (360, 354, 135, 26),
        SET_ROOM_PASSWORD,
    )?;
    let disable_room_password = control(
        hwnd,
        "BUTTON",
        "Убрать пароль",
        WS_TABSTOP,
        (504, 354, 142, 26),
        DISABLE_ROOM_PASSWORD,
    )?;
    control(
        hwnd,
        "STATIC",
        "Адрес приглашения",
        0,
        (16, 394, 149, 22),
        0,
    )?;
    let invite_address = control(
        hwnd,
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
        (166, 390, 236, 26),
        0,
    )?;
    control(
        hwnd,
        "BUTTON",
        "Скопировать приглашение",
        WS_TABSTOP,
        (412, 390, 234, 28),
        COPY_INVITE,
    )?;
    control(hwnd, "STATIC", "Укажите IP:порт, по которому к вам подключаются участники.\r\nПароль комнаты передайте отдельно. Для смены пароля остановите сервер.", 0,
        (16, 429, 630, 55), 0)?;
    let status = control(
        hwnd,
        "EDIT",
        "Готово",
        WS_BORDER | ES_READONLY as u32 | ES_MULTILINE as u32 | WS_VSCROLL,
        (16, 486, 630, 76),
        0,
    )?;
    let state = State {
        theme,
        layout: Layout::capture(hwnd, 662, 577),
        folder,
        bind,
        username,
        password,
        room_password,
        invite_address,
        users,
        status,
        toggle,
        edits: vec![
            folder,
            bind,
            username,
            password,
            add,
            remove,
            room_password,
            set_room_password,
            disable_room_password,
        ],
        worker: None,
        closing: false,
        stop: Arc::new(AtomicBool::new(false)),
        message: Arc::new(std::sync::Mutex::new("Готово".into())),
    };
    refresh_users(&state)?;
    Ok(state)
}
unsafe fn refresh_users(state: &State) -> Result<()> {
    let users = read_users(&PathBuf::from(read_text(state.folder)).join("users.toml"))?;
    SendMessageW(state.users, LB_RESETCONTENT, 0, 0);
    for user in users.users {
        SendMessageW(
            state.users,
            LB_ADDSTRING,
            0,
            wide(&user.username).as_ptr() as isize,
        );
    }
    Ok(())
}
unsafe fn action(hwnd: HWND, state: &mut State, id: usize) -> Result<()> {
    if id == 6 {
        return voicechat_support::open_logs().map_err(Into::into);
    }
    let data_dir = PathBuf::from(read_text(state.folder));
    anyhow::ensure!(data_dir.is_absolute(), "Укажите полный путь к папке данных");
    match id {
        SET_ROOM_PASSWORD if state.worker.is_none() => {
            let password = read_text(state.room_password);
            guest::set_password(&data_dir, &password)?;
            set_text(state.room_password, "");
            *state.message.lock().unwrap() =
                "Пароль комнаты сохранён. Участники могут выбрать свои ники.".into();
        }
        DISABLE_ROOM_PASSWORD if state.worker.is_none() => {
            guest::disable(&data_dir)?;
            set_text(state.room_password, "");
            *state.message.lock().unwrap() =
                "Вход по паролю комнаты отключён. Индивидуальные учётные записи доступны.".into();
        }
        COPY_INVITE => {
            let address = read_text(state.invite_address)
                .trim()
                .parse()
                .context("Введите IP:порт для участников, например 192.168.1.30:5000")?;
            if state.worker.is_none() {
                init_server(&data_dir)?;
            }
            let certificate = fs::read(data_dir.join("server-cert.der"))
                .context("Чтение публичного сертификата")?;
            let invite = voicechat_protocol::Invitation {
                address,
                certificate,
            }
            .format()
            .context("Укажите фактический адрес подключения вместо 0.0.0.0")?;
            voicechat_support::clipboard::copy(hwnd, &invite)
                .context("Не удалось скопировать приглашение")?;
            *state.message.lock().unwrap() = "Приглашение скопировано. Отправьте его участнику, а пароль комнаты передайте отдельно.".into();
        }
        1 if state.worker.is_some() => {
            state.stop.store(true, Ordering::Relaxed);
            *state.message.lock().unwrap() = "Остановка...".into();
            EnableWindow(state.toggle, 0);
        }
        1 => {
            let bind = read_text(state.bind)
                .parse()
                .context("Введите IP:порт, например 0.0.0.0:5000")?;
            init_server(&data_dir)?;
            let args = RunArgs {
                bind,
                users_file: data_dir.join("users.toml"),
                data_dir,
            };
            state.stop = Arc::new(AtomicBool::new(false));
            let stop = state.stop.clone();
            let message = state.message.clone();
            *message.lock().unwrap() = "Запуск...".into();
            state.worker = Some(
                std::thread::Builder::new()
                    .name("voice-server".into())
                    .spawn(move || {
                        tokio::runtime::Builder::new_multi_thread()
                            .worker_threads(2)
                            .enable_all()
                            .build()?
                            .block_on(run_server(args, Some(message), async {
                                while !stop.load(Ordering::Relaxed) {
                                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                                }
                            }))
                    })?,
            );
            for &h in &state.edits {
                EnableWindow(h, 0);
            }
            set_text(state.toggle, "Остановить сервер");
        }
        2 if state.worker.is_none() => {
            let username = read_text(state.username).trim().to_owned();
            let password = read_text(state.password);
            anyhow::ensure!(
                !username.is_empty() && !password.is_empty(),
                "Введите имя и пароль"
            );
            init_server(&data_dir)?;
            manage_user(UserCommand::Add(UserAddArgs {
                username,
                password: Some(password),
                admin: false,
                users_file: data_dir.join("users.toml"),
            }))?;
            set_text(state.password, "");
            refresh_users(state)?;
            *state.message.lock().unwrap() =
                "Пользователь добавлен. Можно запустить сервер.".into();
        }
        3 if state.worker.is_none() => {
            let index = SendMessageW(state.users, LB_GETCURSEL, 0, 0);
            anyhow::ensure!(index >= 0, "Выберите пользователя в списке");
            let len = SendMessageW(state.users, LB_GETTEXTLEN, index as usize, 0);
            let mut name = vec![0u16; len as usize + 1];
            SendMessageW(
                state.users,
                LB_GETTEXT,
                index as usize,
                name.as_mut_ptr() as isize,
            );
            let username = String::from_utf16_lossy(&name[..len as usize]);
            if MessageBoxW(
                hwnd,
                wide(&format!("Удалить пользователя {username}?")).as_ptr(),
                wide("VoicChat").as_ptr(),
                MB_YESNO | MB_ICONQUESTION,
            ) == IDYES
            {
                manage_user(UserCommand::Remove(UserNameArgs {
                    username,
                    users_file: data_dir.join("users.toml"),
                }))?;
                refresh_users(state)?;
            }
        }
        4 => {
            init_server(&data_dir)?;
            let source = data_dir.join("server-cert.der");
            let mut path = vec![0u16; 32768];
            let initial = wide("server-cert.der");
            path[..initial.len()].copy_from_slice(&initial);
            let filter = wide("Сертификат (*.der)\0*.der\0\0");
            let ext = wide("der");
            let mut dialog: OPENFILENAMEW = zeroed();
            dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            dialog.hwndOwner = hwnd;
            dialog.lpstrFilter = filter.as_ptr();
            dialog.lpstrDefExt = ext.as_ptr();
            dialog.lpstrFile = path.as_mut_ptr();
            dialog.nMaxFile = path.len() as u32;
            dialog.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            if GetSaveFileNameW(&mut dialog) != 0 {
                let len = path.iter().position(|&c| c == 0).unwrap();
                let dest = PathBuf::from(String::from_utf16_lossy(&path[..len]));
                if dest != source {
                    fs::copy(source, &dest).context("Не удалось сохранить сертификат")?;
                }
                *state.message.lock().unwrap() =
                    "Сертификат сохранён. Передайте этот .der клиентам.".into();
            }
        }
        5 => {
            fs::create_dir_all(&data_dir)?;
            let result = ShellExecuteW(
                hwnd,
                wide("open").as_ptr(),
                wide(&data_dir.to_string_lossy()).as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
            anyhow::ensure!(result as isize > 32, "Не удалось открыть папку");
        }
        _ => {}
    }
    Ok(())
}
unsafe fn refresh(state: &mut State) {
    if state.worker.as_ref().is_some_and(|w| w.is_finished()) {
        let result = state.worker.take().unwrap().join();
        *state.message.lock().unwrap() = match result {
            Ok(Ok(())) => "Сервер остановлен".into(),
            Ok(Err(e)) => {
                tracing::error!(error = %e, "server stopped with error");
                format!("Ошибка: {e:#}")
            }
            Err(_) => "Ошибка фонового потока".into(),
        };
        for &h in &state.edits {
            EnableWindow(h, 1);
        }
        EnableWindow(state.toggle, 1);
        set_text(state.toggle, "Запустить сервер");
    }
    set_text(state.status, &state.message.lock().unwrap());
}
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    if msg == WM_NCDESTROY && !ptr.is_null() {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let state = Box::from_raw(ptr);
        state.stop.store(true, Ordering::Relaxed);
        return DefWindowProcW(hwnd, msg, w, l);
    }
    if !ptr.is_null() {
        if let Some(result) = (*ptr).theme.paint(hwnd, msg, w, l) {
            return result;
        }
        match msg {
            WM_DPICHANGED if l != 0 => {
                let suggested = *(l as *const windows_sys::Win32::Foundation::RECT);
                (*ptr).layout.apply(hwnd, (w & 0xffff) as u32, suggested);
                return 0;
            }
            WM_CLOSE if (*ptr).worker.is_some() => {
                let state = &mut *ptr;
                state.closing = true;
                state.stop.store(true, Ordering::Relaxed);
                *state.message.lock().unwrap() = "Остановка сервера...".into();
                EnableWindow(state.toggle, 0);
                return 0;
            }
            WM_COMMAND if w & 0xffff == THEME_SELECTOR && w >> 16 == CBN_SELCHANGE as usize => {
                if let Err(error) = (*ptr).theme.change(l as HWND) {
                    tracing::warn!(%error, "could not save server theme");
                }
                (*ptr).theme.apply(hwnd);
                return 0;
            }
            WM_COMMAND if w >> 16 == BN_CLICKED as usize => {
                if let Err(e) = action(hwnd, &mut *ptr, w & 0xffff) {
                    tracing::error!(error = %e, "server action failed");
                    *(*ptr).message.lock().unwrap() = format!("Ошибка: {e:#}");
                }
                return 0;
            }
            WM_TIMER => {
                refresh(&mut *ptr);
                if (*ptr).closing && (*ptr).worker.is_none() {
                    DestroyWindow(hwnd);
                }
                return 0;
            }
            _ => {}
        }
    }
    match msg {
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn server_window_creates_account_preserves_certificate_and_restarts() {
        unsafe {
            let dir = std::env::temp_dir().join(format!(
                "voicechat-server-gui-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let name = wide("VoicChatServerHiddenTest");
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: GetModuleHandleW(null()),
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
                680,
                590,
                null_mut(),
                null_mut(),
                class.hInstance,
                null(),
            );
            assert!(!hwnd.is_null());
            let mut state = create(hwnd).unwrap();
            set_text(state.folder, &dir.to_string_lossy());
            set_text(state.username, "alice");
            set_text(state.password, "test-password");
            action(hwnd, &mut state, 2).unwrap();
            assert!(read_text(state.password).is_empty());
            let cert = fs::read(dir.join("server-cert.der")).unwrap();
            init_server(&dir).unwrap();
            assert_eq!(cert, fs::read(dir.join("server-cert.der")).unwrap());
            assert_eq!(read_users(&dir.join("users.toml")).unwrap().users.len(), 1);
            set_text(state.bind, "127.0.0.1:0");
            for room_only in [false, true] {
                if room_only {
                    fs::remove_file(dir.join("users.toml")).unwrap();
                    set_text(state.room_password, "room-test-pass");
                    action(hwnd, &mut state, SET_ROOM_PASSWORD).unwrap();
                    assert!(read_text(state.room_password).is_empty());
                    let hash = guest::read_password(&dir).unwrap().unwrap();
                    assert!(!fs::read_to_string(dir.join("room.toml"))
                        .unwrap()
                        .contains("room-test-pass"));
                    assert!(verify_password("room-test-pass", &hash).unwrap());
                }
                action(hwnd, &mut state, 1).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !state.message.lock().unwrap().contains("UDP")
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    refresh(&mut state);
                }
                assert!(state.message.lock().unwrap().contains("UDP"));
                action(hwnd, &mut state, 1).unwrap();
                while state.worker.is_some() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    refresh(&mut state);
                }
                assert!(state.worker.is_none());
            }
            action(hwnd, &mut state, DISABLE_ROOM_PASSWORD).unwrap();
            assert!(guest::read_password(&dir).unwrap().is_none());
            DestroyWindow(hwnd);
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
unsafe fn read_text(h: HWND) -> String {
    let mut b = vec![0; GetWindowTextLengthW(h) as usize + 1];
    let n = GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32);
    String::from_utf16_lossy(&b[..n as usize])
}
unsafe fn set_text(h: HWND, s: &str) {
    if read_text(h) != s {
        SetWindowTextW(h, wide(s).as_ptr());
    }
}
