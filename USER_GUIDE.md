# VoicChat — инструкция пользователя

Эта инструкция предназначена для текущей тестовой версии VoicChat под Windows 10/11.

В проекте используются два файла:

- `voicechat-server.exe` — запускается на компьютере администратора;
- `voicechat-client.exe` — запускается каждым подключающимся пользователем.

VoicChat не использует облачный сервер. Для подключения в одной локальной сети достаточно IP-адреса компьютера администратора. Для подключения из другой сети потребуется проброс UDP-порта или общая VPN-сеть.

## Инструкция для администратора

### 1. Подготовьте файлы

Скопируйте `voicechat-server.exe` в отдельную папку, например:

```text
C:\VoicChat\
└── voicechat-server.exe
```

Откройте PowerShell в этой папке.

### 2. Инициализируйте сервер

Выполните:

```powershell
.\voicechat-server.exe init --data-dir server-data
```

После этого появятся:

```text
server-data\server-cert.der  # сертификат, его нужно передать клиентам
server-data\server-key.der   # секретный ключ, никому не передавать
server-data\users.toml       # список пользователей
```

Файл `server-key.der` нельзя копировать на клиентские компьютеры или публиковать.

### 3. Добавьте пользователей

Добавление пользователя с запросом пароля:

```powershell
.\voicechat-server.exe user add ivan --users-file server-data\users.toml
```

Добавление пользователя с паролем в команде:

```powershell
.\voicechat-server.exe user add ivan --password "СложныйПароль" --users-file server-data\users.toml
```

Пароли сохраняются в `users.toml` не в открытом виде, а как Argon2id-хэши.

Посмотреть пользователей:

```powershell
.\voicechat-server.exe user list --users-file server-data\users.toml
```

Удалить пользователя:

```powershell
.\voicechat-server.exe user remove ivan --users-file server-data\users.toml
```

### 4. Запустите сервер

Для стандартного порта `5000`:

```powershell
.\voicechat-server.exe run `
  --bind 0.0.0.0:5000 `
  --users-file server-data\users.toml `
  --data-dir server-data
```

Окно PowerShell с сервером должно оставаться открытым. Для остановки нажмите `Ctrl+C`.

Если сервер слушает другой порт, например `5500`, используйте одинаковый порт при запуске клиента:

```powershell
.\voicechat-server.exe run `
  --bind 0.0.0.0:5500 `
  --users-file server-data\users.toml `
  --data-dir server-data
```

### 5. Настройте Windows Firewall

Для стандартного порта откройте PowerShell от имени администратора и выполните:

```powershell
New-NetFirewallRule `
  -DisplayName "VoicChat UDP 5000" `
  -Direction Inbound `
  -Protocol UDP `
  -LocalPort 5000 `
  -Action Allow
```

Если выбран другой порт, замените `5000` на него.

### 6. Передайте данные клиентам

Каждому пользователю передайте:

- `voicechat-client.exe`;
- файл `server-data\server-cert.der`;
- адрес сервера и порт;
- его имя пользователя и пароль.

Не передавайте:

- `server-key.der`;
- весь каталог `server-data` без необходимости;
- файл `users.toml`.

## Подключение пользователя

### Вариант A: через минимальное окно Windows

Положите `voicechat-client.exe` и `server-cert.der` в одну папку. Запустите:

```powershell
.\voicechat-client.exe --gui --ca-cert .\server-cert.der
```

В окне укажите:

1. адрес сервера, например `192.168.1.25:5000`;
2. имя пользователя;
3. пароль;
4. нажмите «Подключиться».

Для сервера на этом же компьютере можно использовать `127.0.0.1:5000`.

### Вариант B: через командную строку

```powershell
.\voicechat-client.exe `
  --server 192.168.1.25:5000 `
  --username ivan `
  --password "СложныйПароль" `
  --ca-cert .\server-cert.der
```

Для выхода нажмите `Ctrl+C`.

### Push-to-talk и mute

Говорить только при удержании пробела:

```powershell
.\voicechat-client.exe `
  --server 192.168.1.25:5000 `
  --username ivan `
  --password "СложныйПароль" `
  --ca-cert .\server-cert.der `
  --push-to-talk
```

Подключиться с выключенным микрофоном:

```powershell
.\voicechat-client.exe `
  --server 192.168.1.25:5000 `
  --username ivan `
  --password "СложныйПароль" `
  --ca-cert .\server-cert.der `
  --mute
```

Проверить только сетевое подключение без микрофона и динамиков:

```powershell
.\voicechat-client.exe `
  --server 192.168.1.25:5000 `
  --username ivan `
  --password "СложныйПароль" `
  --ca-cert .\server-cert.der `
  --no-audio
```

## Подключение из другой сети

### Если сервер имеет публичный IP

1. На роутере перенаправьте UDP-порт `5000` на компьютер с сервером.
2. Разрешите этот порт в Windows Firewall.
3. Передайте клиентам внешний адрес, например `203.0.113.10:5000`.
4. Используйте этот адрес в параметре `--server` или в GUI.

### Если сервер находится за CGNAT

Обычный проброс порта может не работать. В этом случае компьютеры должны находиться в общей VPN-сети. Приложение не предоставляет собственный VPN и не выполняет автоматический NAT traversal.

## Частые ошибки

### `неверное имя пользователя или пароль`

Проверьте имя и пароль. Администратор может пересоздать пользователя:

```powershell
.\voicechat-server.exe user remove ivan --users-file server-data\users.toml
.\voicechat-server.exe user add ivan --users-file server-data\users.toml
```

После изменения пользователей перезапустите сервер.

### `connection refused` или `failed to connect`

Проверьте:

- запущен ли `voicechat-server.exe`;
- правильный ли IP-адрес и порт;
- открыт ли UDP-порт в firewall;
- доступен ли сервер из сети;
- совпадает ли порт в `--bind` сервера и `--server` клиента.

### Ошибка сертификата

Клиент должен использовать файл `server-cert.der` именно от этого сервера. Если администратор повторно выполнил `init` и сертификат изменился, нужно передать клиентам новый файл.

### Микрофон или звук не работает

Проверьте разрешения Windows и устройства по умолчанию. Текущий аудиомодуль ожидает частоту 48 кГц. Для проверки сети запустите клиент с `--no-audio`.

## Ограничения текущей версии

- одна голосовая комната;
- нет текстового чата и передачи файлов;
- нет установщика;
- GUI пока содержит только подключение и статус;
- для финального качества нужно собрать клиент с настоящим Opus;
- текущая версия предназначена для проверки прототипа и тестирования на реальных компьютерах.

## Сборка версии с Opus

В окружении разработчика должен быть установлен CMake. После этого из корня проекта выполните:

```powershell
cargo build --release --workspace --features voicechat-client/opus-codec
```

Готовые файлы будут находиться в `target\release\`.
