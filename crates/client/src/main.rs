use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::{Context, Result};
use clap::Parser;
use cpal::traits::HostTrait;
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

struct JitterStream {
    decoder: VoiceCodec,
    packets: BTreeMap<u64, VoicePacket>,
    next_sequence: Option<u64>,
}

impl JitterStream {
    fn new() -> Result<Self> {
        Ok(Self {
            decoder: VoiceCodec::new().map_err(|error| anyhow::anyhow!(error.to_string()))?,
            packets: BTreeMap::new(),
            next_sequence: None,
        })
    }

    fn push(&mut self, packet: VoicePacket, output: &mut VecDeque<i16>) {
        if let Some(next) = self.next_sequence {
            if packet.sequence.saturating_sub(next) > 100 {
                self.packets.clear();
                self.next_sequence = Some(packet.sequence);
            }
        }
        self.packets.entry(packet.sequence).or_insert(packet);
        if self.next_sequence.is_none() && self.packets.len() >= 3 {
            self.next_sequence = self.packets.keys().next().copied();
        }

        while self.packets.len() >= 3 {
            let Some(sequence) = self.next_sequence else {
                break;
            };
            let samples = match self.packets.remove(&sequence) {
                Some(packet) => self.decoder.decode(&packet.payload),
                None => self.decoder.decode_loss(),
            };
            if let Ok(samples) = samples {
                output.extend(samples);
            }
            self.next_sequence = Some(sequence.wrapping_add(1));
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string()))
        .init();
    let args = Args::parse();
    if args.gui {
        #[cfg(windows)]
        {
            return gui::run(args);
        }
        #[cfg(not(windows))]
        anyhow::bail!("--gui поддерживается только в Windows");
    }
    run(args, Arc::new(AtomicBool::new(false))).await
}

pub(crate) async fn run(args: Args, stop: Arc<AtomicBool>) -> Result<()> {
    let certificate = fs::read(&args.ca_cert)
        .with_context(|| format!("reading CA certificate {}", args.ca_cert.display()))?;
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(certificate))
        .context("adding server certificate")?;
    let client_config = ClientConfig::with_root_certificates(Arc::new(roots))
        .context("creating QUIC client configuration")?;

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
        ServerControl::Pong => anyhow::bail!("сервер вернул неожиданный Pong"),
    };

    let audio = if args.no_audio {
        None
    } else {
        match start_audio() {
            Ok(audio) => {
                println!("Микрофон и устройство вывода подключены.");
                Some(audio)
            }
            Err(error) => {
                warn!(%error, "audio is unavailable; continuing without audio");
                None
            }
        }
    };

    println!("Голосовой сетевой слой активен. Для выхода нажмите Ctrl+C.");
    let playback_queue = audio.as_ref().map(|audio| audio.playback.clone());
    let receive_connection = connection.clone();
    let receive_stop = stop.clone();
    let receive_task = tokio::spawn(async move {
        let mut streams: HashMap<u32, JitterStream> = HashMap::new();
        loop {
            let received = tokio::select! {
                result = receive_connection.read_datagram() => result,
                _ = tokio::time::sleep(Duration::from_millis(100)), if receive_stop.load(Ordering::Relaxed) => break,
            };
            match received {
                Ok(data) => match VoicePacket::decode(&data) {
                    Ok(packet) => {
                        if let Some(queue) = &playback_queue {
                            let stream = match streams.entry(packet.sender_id) {
                                std::collections::hash_map::Entry::Occupied(entry) => {
                                    entry.into_mut()
                                }
                                std::collections::hash_map::Entry::Vacant(entry) => {
                                    match JitterStream::new() {
                                        Ok(stream) => entry.insert(stream),
                                        Err(error) => {
                                            warn!(%error, "failed to initialize jitter stream");
                                            continue;
                                        }
                                    }
                                }
                            };
                            if let Ok(mut output) = queue.lock() {
                                stream.push(packet.clone(), &mut output);
                                const MAX_BUFFER_SAMPLES: usize = 48_000 / 2;
                                while output.len() > MAX_BUFFER_SAMPLES {
                                    output.pop_front();
                                }
                            }
                        }
                        debug!(
                            sender_id = packet.sender_id,
                            sequence = packet.sequence,
                            bytes = packet.payload.len(),
                            "voice packet received"
                        );
                    }
                    Err(error) => warn!(%error, "invalid voice packet received"),
                },
                Err(error) => {
                    warn!(%error, "voice receive loop ended");
                    break;
                }
            }
        }
    });

    let send_task = audio.as_ref().map(|audio| {
        let capture_queue = audio.captured.clone();
        let send_connection = connection.clone();
        let push_to_talk = args.push_to_talk;
        let mute = args.mute;
        let stop = stop.clone();
        tokio::spawn(async move {
            let mut codec = match VoiceCodec::new() {
                Ok(codec) => codec,
                Err(error) => {
                    warn!(%error, "failed to initialize encoder");
                    return;
                }
            };
            let mut sequence = 0u64;
            let started = Instant::now();
            let mut tick = interval(Duration::from_millis(FRAME_DURATION_MS as u64 / 2));
            loop {
                tick.tick().await;
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let speaking = !mute && (!push_to_talk || ptt_pressed());
                let frame = capture_queue.lock().ok().and_then(|mut queue| {
                    if !speaking {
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
                    flags: if speaking { 1 } else { 0 },
                    payload,
                };
                sequence = sequence.wrapping_add(1);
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

    let stop_wait = stop.clone();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = async move {
            while !stop_wait.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        } => {},
        _ = receive_task => {},
    }
    stop.store(true, Ordering::Relaxed);
    if let Some(task) = send_task {
        task.abort();
    }
    endpoint.close(0u32.into(), b"client shutdown");
    Ok(())
}

fn start_audio() -> Result<AudioRuntime> {
    let host = default_host();
    let input = host.default_input_device().context("микрофон не найден")?;
    let output = host
        .default_output_device()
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
