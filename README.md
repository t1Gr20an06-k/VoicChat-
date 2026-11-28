# VoicChat

Лёгкий локальный голосовой чат для Windows 10/11 с минимальным интерфейсом и без облачной инфраструктуры. Сервер ретранслирует зашифрованные голосовые datagram-пакеты, а клиенты декодируют и смешивают звук локально. Целевой размер голосовой комнаты — до 10 одновременных участников.

Подробная инструкция для администратора и пользователей находится в [USER_GUIDE.md](USER_GUIDE.md).

## Быстрый запуск

Из корня проекта:

```powershell
cargo build --workspace
.\target\debug\voicechat-server.exe init --data-dir server-data
.\target\debug\voicechat-server.exe user add admin --admin
.\target\debug\voicechat-server.exe run
```

Скопируйте `server-data/server-cert.der` на клиентский компьютер безопасным способом и подключитесь:

```powershell
.\target\debug\voicechat-client.exe `
  --server 127.0.0.1:5000 `
  --username admin `
  --password "пароль" `
  --ca-cert server-data/server-cert.der
```

Для проверки сетевого слоя без микрофона и динамиков добавьте `--no-audio`. Для push-to-talk используется пробел:

```powershell
.\target\debug\voicechat-client.exe ... --push-to-talk
```

На Windows можно открыть минимальное окно подключения:

```powershell
.\target\debug\voicechat-client.exe --gui --ca-cert server-data/server-cert.der
```

## Opus

Аудиомодуль содержит рабочий интерфейс Opus и тестовый однобайтный PCM fallback для окружений без CMake. Для релизной сборки с настоящим Opus установите CMake и соберите:

```powershell
cargo build --workspace --features voicechat-client/opus-codec
```

Без этой feature проект собирается без native libopus, но fallback не предназначен для финального качества речи.

## Удалённые подключения

Приложение не использует облако. Для подключения из другой сети компьютер с сервером должен быть доступен по IP/порту, либо участники должны находиться в общей VPN-сети. Для первой настройки используйте один UDP-порт, указанный параметром `--bind`.

## Состав проекта

- `crates/protocol` — управляющие сообщения и бинарный формат голосовых пакетов.
- `crates/server` — QUIC-сервер, авторизация, пользователи и ретрансляция.
- `crates/client` — консольный клиент, сетевой слой, push-to-talk и аудиопотоки.
- `crates/audio` — CPAL/WASAPI, Opus-интерфейс и локальный fallback.
- `AGENT.md` — зафиксированный план и ограничения первой версии.
