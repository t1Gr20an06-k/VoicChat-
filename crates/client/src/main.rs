#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use std::sync::atomic::Ordering;
use std::{
    collections::VecDeque,
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::{Context, Result};
use clap::Parser;
use quinn::{ClientConfig, Endpoint};
use rustls::pki_types::CertificateDer;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    time::{interval, Duration},
};
use tracing::{debug, info, warn};
use voicechat_audio::{default_host, AudioCapture, AudioPlayback, VoiceCodec, FRAME_DURATION_MS};
use voicechat_protocol::{ClientControl, ServerControl, VoicePacket, PROTOCOL_VERSION};

#[cfg(windows)]
mod gui;
mod mixer;
mod session;
mod settings;
use session::Session;

struct AbortTask(tokio::task::AbortHandle);
impl Drop for AbortTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug, Parser)]
#[command(name = "voice-client", version, about = "Minimal VoicChat client")]
struct Args {
    #[arg(long, default_value = "127.0.0.1:5000")]
    server: SocketAddr,
    #[arg(long)]
    username: Option<String>,
    #[arg(long)]
    password: Option<String>,
    #[arg(long, default_value = "server-data/server-cert.der")]
    ca_cert: PathBuf,
    #[arg(long, default_value = "0.0.0.0:0")]
    bind: SocketAddr,
    #[arg(
        long,
        help = "Имя микрофона; по умолчанию используется устройство Windows"
    )]
    input_device: Option<String>,
    #[arg(
        long,
        help = "Имя устройства вывода; по умолчанию используется устройство Windows"
    )]
    output_device: Option<String>,
    #[arg(
        long,
        default_value_t = false,
        help = "Не открывать микрофон и динамики"
    )]
    no_audio: bool,
    #[arg(
        long,
        default_value_t = false,
        help = "Говорить только при удержании пробела"
    )]
    push_to_talk: bool,
    #[arg(
        long,
        default_value_t = false,
        help = "Подключиться с выключенным микрофоном"
    )]
    mute: bool,
    #[arg(
        long,
        default_value_t = false,
        help = "Открыть минимальное окно Windows"
    )]
    gui: bool,
}

struct AudioRuntime {
    _capture: AudioCapture,
    _playback: AudioPlayback,
    captured: Arc<Mutex<VecDeque<Vec<i16>>>>,
    playback: Arc<Mutex<VecDeque<i16>>>,
}

fn main() -> Result<()> {
    #[cfg(windows)]
    if std::env::args_os().len() > 1 {
        unsafe {
            windows_sys::Win32::System::Console::AttachConsole(
                windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string()))
        .init();
    let mut args = Args::parse();
    if std::env::args_os().len() == 1 {
        settings::load(&mut args);
    }
    if args.gui || std::env::args_os().len() == 1 {
        #[cfg(windows)]
        {
            return gui::run(args);
        }
        #[cfg(not(windows))]
        anyhow::bail!("--gui поддерживается только в Windows");
    }
    let session = Arc::new(Session::default());
    session.mute.store(args.mute, Ordering::Relaxed);
    session.ptt.store(args.push_to_talk, Ordering::Relaxed);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(run(args, session))
}

pub(crate) async fn run(args: Args, session: Arc<Session>) -> Result<()> {
    tokio::select! {
        result = run_inner(args, session.clone()) => result,
        _ = session.cancelled() => Ok(()),
    }
}

async fn run_inner(args: Args, session: Arc<Session>) -> Result<()> {
    session.status("Подключение...");
    let certificate = fs::read(&args.ca_cert)
        .with_context(|| format!("reading CA certificate {}", args.ca_cert.display()))?;
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(certificate))
        .context("adding server certificate")?;
    let mut client_config = ClientConfig::with_root_certificates(Arc::new(roots))
        .context("creating QUIC client configuration")?;
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(Duration::from_secs(5)));
    client_config.transport_config(Arc::new(transport));

    let mut endpoint = Endpoint::client(args.bind).context("binding local client endpoint")?;
    endpoint.set_default_client_config(client_config);
    let connection = endpoint
        .connect(args.server, "voicechat")?
        .await
        .context("connecting to voice server")?;
    info!(server = %args.server, "connected to voice server");

    let (mut send, recv) = connection
        .open_bi()
        .await
        .context("opening control stream")?;
    let hello = ClientControl::Hello {
        protocol: PROTOCOL_VERSION,
        username: args.username.context("укажите --username")?,
        password: args.password.context("укажите --password")?,
    };
    send.write_all(&hello.to_line()?)
        .await
        .context("sending hello")?;
    send.finish().context("finishing hello")?;

    let mut reader = BufReader::new(recv);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .await
        .context("reading server response")?;
    let response: ServerControl =
        serde_json::from_str(line.trim()).context("decoding server response")?;
    let user_id = match response {
        ServerControl::Welcome {
            user_id, username, ..
        } => {
            println!("Подключено: {} (id {})", username, user_id);
            user_id
        }
        ServerControl::Error { code, message } => {
            anyhow::bail!("{}: {}", code, message);
        }
        _ => anyhow::bail!("неожиданный ответ сервера"),
    };

    let audio = if args.no_audio {
        None
    } else {
        let audio = start_audio(args.input_device.as_deref(), args.output_device.as_deref())?;
        println!("Микрофон и устройство вывода подключены.");
        Some(audio)
    };
    session.status(if args.no_audio {
        "Подключено (без аудио)"
    } else {
        "Подключено · Opus"
    });
    let roster_connection = connection.clone();
    let roster_session = session.clone();
    let roster_task = tokio::spawn(async move {
        while let Ok(mut stream) = roster_connection.accept_uni().await {
            let data = match tokio::time::timeout(
                Duration::from_secs(3),
                stream.read_to_end(16_384),
            )
            .await
            {
                Ok(Ok(data)) => data,
                _ => break,
            };
            if let Ok(ServerControl::Participants { users, .. }) = serde_json::from_slice(&data) {
                let mut view = roster_session.view.lock().unwrap();
                view.participants = users;
                view.roster_received = true;
            }
        }
    });
    let _roster_guard = AbortTask(roster_task.abort_handle());

    println!("Голосовой сетевой слой активен. Для выхода нажмите Ctrl+C.");
    let playback_queue = audio.as_ref().map(|audio| audio.playback.clone());
    let receive_connection = connection.clone();
    let receive_session = session.clone();
    let receive_task = tokio::spawn(async move {
        let mut mixer = mixer::Mixer::default();
        let mut tick = interval(Duration::from_millis(FRAME_DURATION_MS as u64));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = receive_session.cancelled() => break,
                _ = tick.tick(), if playback_queue.is_some() => {
                    let view = receive_session.view.lock().unwrap();
                    if view.roster_received {
                        mixer.synchronize(&view.participants);
                    }
                    let frame = mixer.render(Instant::now(), &view.volumes);
                    drop(view);
                    if let Some(queue) = &playback_queue {
                        mixer::enqueue(&mut queue.lock().unwrap(), frame);
                    }
                }
                received = receive_connection.read_datagram() => match received {
                    Ok(data) => match VoicePacket::decode(&data) {
                        Ok(packet) => {
                            debug!(sender_id = packet.sender_id, sequence = packet.sequence, "voice packet received");
                            if playback_queue.is_some() {
                                if let Err(error) = mixer.push(packet, Instant::now()) {
                                    warn!(%error, "failed to buffer voice");
                                }
                            }
                        }
                        Err(error) => warn!(%error, "invalid voice packet received"),
                    },
                    Err(error) => { warn!(%error, "voice receive loop ended"); break; }
                }
            }
        }
    });
    let _receive_guard = AbortTask(receive_task.abort_handle());

    let send_task = audio.as_ref().map(|audio| {
        let capture_queue = audio.captured.clone();
        let send_connection = connection.clone();
        let session = session.clone();
        tokio::spawn(async move {
            let mut codec = match VoiceCodec::new() {
                Ok(codec) => codec,
                Err(error) => {
                    warn!(%error, "failed to initialize encoder");
                    return;
                }
            };
            let mut sequence = 0u64;
            let mut talk_start = true;
            let started = Instant::now();
            let mut tick = interval(Duration::from_millis(FRAME_DURATION_MS as u64 / 2));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                if session.stop.load(Ordering::Relaxed) {
                    break;
                }
                let speaking = !session.mute.load(Ordering::Relaxed)
                    && (!session.ptt.load(Ordering::Relaxed) || ptt_pressed());
                let frame = capture_queue.lock().ok().and_then(|mut queue| {
                    if !speaking {
                        talk_start = true;
                        queue.clear();
                        None
                    } else {
                        queue.pop_front()
                    }
                });
                let Some(frame) = frame else { continue };
                let payload = match codec.encode(&frame) {
                    Ok(payload) => payload,
                    Err(error) => {
                        warn!(%error, "failed to encode voice frame");
                        continue;
                    }
                };
                let packet = VoicePacket {
                    sender_id: user_id,
                    sequence,
                    timestamp: started.elapsed().as_millis() as u64,
                    flags: if talk_start { 3 } else { 1 },
                    payload,
                };
                sequence = sequence.wrapping_add(1);
                talk_start = false;
                match packet.encode() {
                    Ok(data) => {
                        if let Err(error) = send_connection.send_datagram(data.into()) {
                            warn!(%error, "failed to send voice packet");
                            break;
                        }
                    }
                    Err(error) => warn!(%error, "failed to serialize voice packet"),
                }
            }
        })
    });

    let _send_guard = send_task
        .as_ref()
        .map(|task| AbortTask(task.abort_handle()));
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = async {
            loop {
                session.view.lock().unwrap().rtt_ms = connection.rtt().as_millis();
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        } => {},
        _ = receive_task => { anyhow::bail!("Соединение с сервером закрыто"); },
    }
    session.stop.store(true, Ordering::Relaxed);
    if let Some(task) = send_task {
        task.abort();
    }
    endpoint.close(0u32.into(), b"client shutdown");
    Ok(())
}

fn start_audio(input_name: Option<&str>, output_name: Option<&str>) -> Result<AudioRuntime> {
    let host = default_host();
    let input = voicechat_audio::input_device(&host, input_name).context("микрофон не найден")?;
    let output = voicechat_audio::output_device(&host, output_name)
        .context("устройство вывода не найдено")?;
    let captured = Arc::new(Mutex::new(VecDeque::new()));
    let playback = Arc::new(Mutex::new(VecDeque::new()));
    let capture_stream =
        AudioCapture::start(&input, captured.clone()).context("запуск микрофона")?;
    let playback_stream =
        AudioPlayback::start(&output, playback.clone()).context("запуск вывода")?;
    Ok(AudioRuntime {
        _capture: capture_stream,
        _playback: playback_stream,
        captured,
        playback,
    })
}

#[cfg(windows)]
fn ptt_pressed() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { GetAsyncKeyState(0x20) < 0 }
}

#[cfg(not(windows))]
fn ptt_pressed() -> bool {
    true
}
