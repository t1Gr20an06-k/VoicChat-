#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use std::{
    collections::HashMap,
    fs,
    future::Future,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{bail, Context, Result};
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use clap::{Args, Parser, Subcommand};
use quinn::{Endpoint, ServerConfig};
use rand_core::OsRng;
use rcgen::generate_simple_self_signed;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{watch, Mutex, OwnedSemaphorePermit, Semaphore},
    time::{timeout, Duration},
};
use tracing::info;
use voicechat_protocol::{
    ClientControl, Participant, ServerControl, VoicePacket, PROTOCOL_VERSION, SESSION_REPLACED,
};

#[cfg(windows)]
mod gui;
mod login;

#[derive(Debug, Parser)]
#[command(
    name = "voice-server",
    version,
    about = "Minimal local VoicChat server"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Open the native server window.
    Gui,
    /// Create the server certificate and an empty users file.
    Init(InitArgs),
    /// Manage local user accounts.
    User {
        #[command(subcommand)]
        command: UserCommand,
    },
    /// Start the QUIC voice relay.
    Run(RunArgs),
}

#[derive(Debug, Args)]
struct InitArgs {
    #[arg(long, default_value = "server-data")]
    data_dir: PathBuf,
}

#[derive(Debug, Subcommand)]
enum UserCommand {
    Add(UserAddArgs),
    Remove(UserNameArgs),
    List(UserListArgs),
}

#[derive(Debug, Args)]
struct UserAddArgs {
    username: String,
    #[arg(long)]
    password: Option<String>,
    #[arg(long, default_value_t = false)]
    admin: bool,
    #[arg(long, default_value = "server-data/users.toml")]
    users_file: PathBuf,
}

#[derive(Debug, Args)]
struct UserNameArgs {
    username: String,
    #[arg(long, default_value = "server-data/users.toml")]
    users_file: PathBuf,
}

#[derive(Debug, Args)]
struct UserListArgs {
    #[arg(long, default_value = "server-data/users.toml")]
    users_file: PathBuf,
}

#[derive(Debug, Args)]
struct RunArgs {
    #[arg(long, default_value = "0.0.0.0:5000")]
    bind: SocketAddr,
    #[arg(long, default_value = "server-data/users.toml")]
    users_file: PathBuf,
    #[arg(long, default_value = "server-data")]
    data_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UserRecord {
    id: u32,
    username: String,
    password_hash: String,
    #[serde(default)]
    admin: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct UserFile {
    #[serde(default)]
    users: Vec<UserRecord>,
}

#[derive(Clone)]
struct ClientHandle {
    username: String,
    connection: quinn::Connection,
    session_takeover: bool,
}

const ROOM_CAPACITY: usize = 10;
const PENDING_LOGINS: usize = 32;
const SERVER_STOPPED: u32 = 0;

struct Room {
    clients: Mutex<HashMap<u32, ClientHandle>>,
    roster: watch::Sender<Vec<Participant>>,
}

impl Room {
    fn new() -> Self {
        Self {
            clients: Mutex::new(HashMap::new()),
            roster: watch::channel(Vec::new()).0,
        }
    }

    // Call while holding the room lock so snapshots are published in mutation order.
    fn publish(&self, clients: &HashMap<u32, ClientHandle>) {
        let mut users: Vec<_> = clients
            .iter()
            .map(|(id, client)| Participant {
                id: *id,
                username: client.username.clone(),
                session_id: client.connection.stable_id() as u64,
            })
            .collect();
        users.sort_by(|a, b| a.username.cmp(&b.username));
        self.roster.send_replace(users);
    }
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
    voicechat_support::init("server");

    #[cfg(windows)]
    if std::env::args_os().len() == 1 {
        return gui::run();
    }
    match Cli::parse().command {
        Command::Gui => {
            #[cfg(windows)]
            {
                gui::run()
            }
            #[cfg(not(windows))]
            {
                bail!("GUI requires Windows")
            }
        }
        Command::Init(args) => init_server(&args.data_dir),
        Command::User { command } => manage_user(command),
        Command::Run(args) => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?
            .block_on(run_server(args, None, async {
                let _ = tokio::signal::ctrl_c().await;
            })),
    }
}

fn init_server(data_dir: &Path) -> Result<()> {
    fs::create_dir_all(data_dir).with_context(|| format!("creating {}", data_dir.display()))?;
    let cert_path = data_dir.join("server-cert.der");
    let key_path = data_dir.join("server-key.der");
    anyhow::ensure!(
        cert_path.exists() == key_path.exists(),
        "Incomplete certificate/key pair; restore the missing file from backup"
    );
    if !cert_path.exists() {
        let cert = generate_simple_self_signed(vec!["localhost".into(), "voicechat".into()])
            .context("generating self-signed certificate")?;
        fs::write(&key_path, cert.key_pair.serialize_der())
            .context("writing server private key")?;
        fs::write(&cert_path, cert.cert.der().as_ref()).context("writing server certificate")?;
    }

    let users_file = data_dir.join("users.toml");
    if !users_file.exists() {
        write_users(&users_file, &UserFile::default())?;
    }

    println!("Сервер инициализирован в {}", data_dir.display());
    println!("Добавьте пользователя командой: voice-server user add <имя>");
    Ok(())
}

fn manage_user(command: UserCommand) -> Result<()> {
    match command {
        UserCommand::Add(args) => {
            anyhow::ensure!(
                !args.username.trim().is_empty() && args.username.len() <= 128,
                "Введите имя пользователя длиной до 128 байт"
            );
            let mut file = read_users(&args.users_file)?;
            if file.users.iter().any(|user| user.username == args.username) {
                bail!("пользователь уже существует: {}", args.username);
            }
            let password = match args.password {
                Some(password) if !password.is_empty() => password,
                _ => rpassword::prompt_password("Пароль: ").context("reading password")?,
            };
            if password.is_empty() {
                bail!("пароль не может быть пустым");
            }
            let password_hash = hash_password(&password)?;
            let id = file.users.iter().map(|user| user.id).max().unwrap_or(0) + 1;
            file.users.push(UserRecord {
                id,
                username: args.username.clone(),
                password_hash,
                admin: args.admin,
            });
            write_users(&args.users_file, &file)?;
            println!("Пользователь добавлен: {}", args.username);
        }
        UserCommand::Remove(args) => {
            let mut file = read_users(&args.users_file)?;
            let old_len = file.users.len();
            file.users.retain(|user| user.username != args.username);
            if file.users.len() == old_len {
                bail!("пользователь не найден: {}", args.username);
            }
            write_users(&args.users_file, &file)?;
            println!("Пользователь удалён: {}", args.username);
        }
        UserCommand::List(args) => {
            let file = read_users(&args.users_file)?;
            for user in file.users {
                println!(
                    "{}\t{}{}",
                    user.id,
                    user.username,
                    if user.admin { "\tadmin" } else { "" }
                );
            }
        }
    }
    Ok(())
}

async fn run_server(
    args: RunArgs,
    status: Option<Arc<std::sync::Mutex<String>>>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let users = read_users(&args.users_file)
        .with_context(|| format!("loading users from {}", args.users_file.display()))?;
    if users.users.is_empty() {
        bail!("Нет пользователей. Добавьте хотя бы одного пользователя перед запуском сервера.");
    }

    let cert = fs::read(args.data_dir.join("server-cert.der"))
        .context("reading server-cert.der; run voice-server init first")?;
    let key = fs::read(args.data_dir.join("server-key.der"))
        .context("reading server-key.der; run voice-server init first")?;
    let cert_chain = vec![CertificateDer::from(cert)];
    let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key));
    let server_config = ServerConfig::with_single_cert(cert_chain, private_key)
        .context("creating QUIC server configuration")?;
    let login = Arc::new(login::Login::new()?);
    let endpoint = Endpoint::server(server_config, args.bind).context("binding QUIC endpoint")?;
    if let Some(status) = status {
        *status.lock().unwrap() = format!(
            "Сервер запущен: {} (UDP). Оставьте это окно открытым.",
            endpoint.local_addr()?
        );
    }
    info!(address = %args.bind, "voice server listening");
    serve(endpoint, Arc::new(users), login, shutdown).await;
    Ok(())
}

async fn serve(
    endpoint: Endpoint,
    users: Arc<UserFile>,
    login: Arc<login::Login>,
    shutdown: impl Future<Output = ()>,
) {
    let room = Arc::new(Room::new());
    let pending = Arc::new(Semaphore::new(PENDING_LOGINS));
    tokio::pin!(shutdown);
    loop {
        let incoming = tokio::select! {
            biased;
            _ = &mut shutdown => break,
            incoming = endpoint.accept() => match incoming { Some(i) => i, None => break },
        };
        let Ok(slot) = pending.clone().try_acquire_owned() else {
            incoming.refuse();
            continue;
        };
        let (users, room, login) = (users.clone(), room.clone(), login.clone());
        tokio::spawn(async move {
            if let Err(error) = handle_connection(incoming, users, room, login, slot).await {
                tracing::debug!(%error, "connection closed before joining");
            }
        });
    }
    endpoint.close(SERVER_STOPPED.into(), b"server stopped");
    let _ = timeout(Duration::from_secs(3), endpoint.wait_idle()).await;
}

async fn reject(send: &mut quinn::SendStream, code: &str, message: &str) -> Result<()> {
    send_control(
        send,
        &ServerControl::Error {
            code: code.into(),
            message: message.into(),
        },
    )
    .await?;
    let _ = timeout(Duration::from_secs(2), send.stopped()).await;
    Ok(())
}

async fn handle_connection(
    incoming: quinn::Incoming,
    users: Arc<UserFile>,
    room: Arc<Room>,
    login: Arc<login::Login>,
    pending_slot: OwnedSemaphorePermit,
) -> Result<()> {
    let connection = timeout(Duration::from_secs(10), incoming).await??;
    let (mut send, hello) = timeout(Duration::from_secs(10), async {
        let (send, mut recv) = connection.accept_bi().await?;
        let data = recv.read_to_end(4096).await?;
        Ok::<_, anyhow::Error>((send, serde_json::from_slice::<ClientControl>(&data)?))
    })
    .await??;
    let ClientControl::Hello {
        protocol,
        username,
        password,
        session_takeover,
    } = hello
    else {
        return send_control(&mut send, &ServerControl::Pong).await;
    };
    if protocol != PROTOCOL_VERSION {
        return reject(
            &mut send,
            "protocol_mismatch",
            &format!("поддерживается протокол {PROTOCOL_VERSION}"),
        )
        .await;
    }
    let user = users.users.iter().find(|user| user.username == username);
    let verdict = login
        .verify(
            connection.remote_address().ip(),
            password,
            user.map(|u| u.password_hash.as_str()),
        )
        .await?;
    let user_id = match (verdict, user) {
        (login::Verdict::Accepted, Some(user)) => user.id,
        (login::Verdict::Throttled, _) => {
            return reject(
                &mut send,
                "login_throttled",
                "Слишком много попыток входа. Подождите 30 секунд.",
            )
            .await
        }
        (login::Verdict::Busy, _) => {
            return reject(
                &mut send,
                "server_busy",
                "Сервер проверяет другие подключения. Повторите попытку.",
            )
            .await
        }
        _ => {
            return reject(
                &mut send,
                "unauthorized",
                "неверное имя пользователя или пароль",
            )
            .await
        }
    };
    let connection_id = connection.stable_id();
    let admission = {
        let mut active = room.clients.lock().await;
        match active.get(&user_id) {
            // Legacy clients do not understand the replacement close code.
            Some(old) if !old.session_takeover || !session_takeover => {
                Err(("already_connected", "пользователь уже подключён"))
            }
            None if active.len() >= ROOM_CAPACITY => {
                Err(("room_full", "В комнате уже 10 участников"))
            }
            _ => {
                let old = active.insert(
                    user_id,
                    ClientHandle {
                        username: username.clone(),
                        connection: connection.clone(),
                        session_takeover,
                    },
                );
                room.publish(&active);
                Ok(old)
            }
        }
    };
    match admission {
        Ok(Some(old)) => old
            .connection
            .close(SESSION_REPLACED.into(), b"session replaced"),
        Ok(None) => {}
        Err((code, message)) => return reject(&mut send, code, message).await,
    }
    let welcome = ServerControl::Welcome {
        protocol: PROTOCOL_VERSION,
        user_id,
        username: username.clone(),
    };
    let admitted = timeout(Duration::from_secs(3), send_control(&mut send, &welcome)).await;
    drop(pending_slot);
    if matches!(admitted, Ok(Ok(()))) {
        info!(user = %username, id = user_id, "user connected");
        let roster = send_roster(&connection, room.roster.subscribe());
        let relay = relay_voice(&connection, &room, user_id);
        tokio::pin!(roster);
        tokio::pin!(relay);
        tokio::select! {
            _ = &mut relay => {},
            // Older clients may never read the roster; keep their voice relay alive.
            _ = &mut roster => { relay.await; },
        }
    }
    let mut active = room.clients.lock().await;
    if active
        .get(&user_id)
        .is_some_and(|client| client.connection.stable_id() == connection_id)
    {
        active.remove(&user_id);
        room.publish(&active);
    }
    info!(user = %username, "user disconnected");
    Ok(())
}

async fn send_roster(
    connection: &quinn::Connection,
    mut updates: watch::Receiver<Vec<Participant>>,
) {
    loop {
        let users = updates.borrow_and_update().clone();
        let names = users.iter().map(|p| p.username.clone()).collect();
        let result = timeout(Duration::from_secs(2), async {
            let mut stream = connection.open_uni().await?;
            send_control(&mut stream, &ServerControl::Participants { names, users }).await
        })
        .await;
        if !matches!(result, Ok(Ok(()))) || updates.changed().await.is_err() {
            break;
        }
    }
}

async fn relay_voice(connection: &quinn::Connection, room: &Room, user_id: u32) {
    while let Ok(data) = connection.read_datagram().await {
        match VoicePacket::decode(&data) {
            Ok(packet) if packet.sender_id == user_id => {
                let active = room.clients.lock().await;
                if !active
                    .get(&user_id)
                    .is_some_and(|client| client.connection.stable_id() == connection.stable_id())
                {
                    break;
                }
                // Sending a datagram is synchronous. Keep membership and forwarding ordered.
                for (id, recipient) in active.iter().filter(|(id, _)| **id != user_id) {
                    if let Err(error) = recipient.connection.send_datagram(data.clone()) {
                        tracing::debug!(recipient_id = id, %error, "failed to relay voice packet");
                    }
                }
            }
            _ => tracing::debug!(user_id, "discarded invalid voice datagram"),
        }
    }
}

async fn send_control(send: &mut quinn::SendStream, message: &ServerControl) -> Result<()> {
    send.write_all(&message.to_line()?)
        .await
        .context("writing control message")?;
    send.finish().context("finishing control stream")?;
    Ok(())
}

fn read_users(path: &Path) -> Result<UserFile> {
    if !path.exists() {
        return Ok(UserFile::default());
    }
    let content =
        fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&content).with_context(|| format!("parsing {}", path.display()))
}

fn write_users(path: &Path, users: &UserFile) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let content = toml::to_string_pretty(users).context("serializing users")?;
    fs::write(path, content).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| anyhow::anyhow!("hashing password: {error:?}"))
}

fn verify_password(password: &str, hash: &str) -> Result<bool> {
    let parsed = PasswordHash::new(hash)
        .map_err(|error| anyhow::anyhow!("invalid password hash: {error:?}"))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn relay_replaces_session_and_shutdown_notifies_clients() -> Result<()> {
        tokio::time::timeout(Duration::from_secs(30), async {
            let cert = generate_simple_self_signed(vec!["voicechat".into()])?;
            let config = ServerConfig::with_single_cert(
                vec![cert.cert.der().clone()],
                PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into(),
            )?;
            let server = Endpoint::server(config, "127.0.0.1:0".parse()?)?;
            let users = UserFile {
                users: vec![
                    UserRecord {
                        id: 1,
                        username: "alice".into(),
                        password_hash: hash_password("test")?,
                        admin: false,
                    },
                    UserRecord {
                        id: 2,
                        username: "bob".into(),
                        password_hash: hash_password("test")?,
                        admin: false,
                    },
                    UserRecord {
                        id: 3,
                        username: "charlie".into(),
                        password_hash: hash_password("test")?,
                        admin: false,
                    },
                ],
            };
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let accept = tokio::spawn(serve(
                server.clone(),
                Arc::new(users),
                Arc::new(login::Login::new()?),
                async {
                    let _ = stopped.await;
                },
            ));
            let mut roots = rustls::RootCertStore::empty();
            roots.add(cert.cert.der().clone())?;
            let mut endpoint = Endpoint::client("127.0.0.1:0".parse()?)?;
            endpoint.set_default_client_config(quinn::ClientConfig::with_root_certificates(
                Arc::new(roots),
            )?);
            async fn connect(endpoint: &Endpoint, address: SocketAddr, name: &str, password: &str) -> Result<(quinn::Connection, ServerControl)> {
                let conn = endpoint.connect(address, "voicechat")?.await?;
                let (mut send, mut recv) = conn.open_bi().await?;
                send.write_all(&ClientControl::Hello { protocol: PROTOCOL_VERSION, username: name.into(),
                    password: password.into(), session_takeover: true }.to_line()?).await?;
                send.finish()?;
                let reply = serde_json::from_slice(&recv.read_to_end(4096).await?)?;
                Ok((conn,reply))
            }
            let address = server.local_addr()?;
            let mut connections = Vec::new();
            for name in ["alice", "bob", "charlie"] {
                let (conn, reply) = connect(&endpoint, address, name, "test").await?;
                assert!(matches!(reply, ServerControl::Welcome { .. }));
                connections.push(conn);
            }
            async fn wait_roster(conn: &quinn::Connection, expected: &[&str]) -> Result<Vec<Participant>> {
                loop {
                    let mut stream = conn.accept_uni().await?;
                    let msg: ServerControl =
                        serde_json::from_slice(&stream.read_to_end(16384).await?)?;
                    if let ServerControl::Participants { names, users } = msg {
                        assert_eq!(
                            names,
                            users.iter().map(|p| p.username.clone()).collect::<Vec<_>>()
                        );
                        assert!(users.iter().all(|p| p.id > 0));
                        if names.iter().map(String::as_str).eq(expected.iter().copied()) {
                            return Ok(users);
                        }
                    }
                }
            }
            let initial = wait_roster(&connections[0], &["alice", "bob", "charlie"]).await?;
            for (index, conn) in connections[..2].iter().enumerate() {
                conn.send_datagram(
                    VoicePacket {
                        sender_id: index as u32 + 1,
                        sequence: 7,
                        timestamp: 140,
                        flags: 1,
                        payload: vec![1, 2, 3],
                    }
                    .encode()?
                    .into(),
                )?;
            }
            let mut heard = Vec::new();
            for _ in 0..2 {
                let packet = VoicePacket::decode(&connections[2].read_datagram().await?)?;
                assert_eq!(packet.payload, vec![1, 2, 3]);
                assert_eq!(packet.sequence, 7);
                heard.push(packet.sender_id);
            }
            heard.sort();
            assert_eq!(heard, vec![1, 2]);
            let (replacement, reply) = connect(&endpoint, address, "bob", "test").await?;
            assert!(matches!(reply, ServerControl::Welcome { user_id: 2, .. }));
            let old_close = timeout(Duration::from_secs(1), connections[1].closed()).await?;
            assert!(matches!(old_close, quinn::ConnectionError::ApplicationClosed(close) if close.error_code.into_inner() == u64::from(SESSION_REPLACED)));
            let updated = wait_roster(&connections[0], &["alice", "bob", "charlie"]).await?;
            assert_ne!(initial[1].session_id, updated[1].session_id);
            replacement.send_datagram(VoicePacket { sender_id: 2, sequence: 0, timestamp: 0, flags: 3, payload: vec![4] }.encode()?.into())?;
            let frame = VoicePacket::decode(&connections[2].read_datagram().await?)?;
            assert_eq!(frame.sender_id, 2);
            assert_eq!(frame.sequence, 0);
            replacement.close(0u32.into(), b"test");
            wait_roster(&connections[0], &["alice", "charlie"]).await?;
            for name in ["unknown", "alice", "alice", "unknown"] {
                let (_, reply) = connect(&endpoint, address, name, "wrong").await?;
                assert!(matches!(reply, ServerControl::Error { code, .. } if code == "unauthorized"));
            }
            let (_, reply) = connect(&endpoint, address, "alice", "test").await?;
            assert!(matches!(reply, ServerControl::Error { code, .. } if code == "login_throttled"));
            let _ = stop.send(());
            let stopped = timeout(Duration::from_secs(1), connections[0].closed()).await?;
            assert!(matches!(stopped, quinn::ConnectionError::ApplicationClosed(close) if close.reason.as_ref() == b"server stopped"));
            accept.await?;
            Ok::<(), anyhow::Error>(())
        })
        .await?
    }
}
