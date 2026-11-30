#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use std::{
    collections::HashMap,
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{bail, Context, Result};
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use bytes::Bytes;
use clap::{Args, Parser, Subcommand};
use quinn::{Endpoint, ServerConfig};
use rand_core::OsRng;
use rcgen::generate_simple_self_signed;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{info, warn};
use voicechat_protocol::{ClientControl, ServerControl, VoicePacket, PROTOCOL_VERSION};

#[cfg(windows)]
mod gui;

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
}

type Clients = Arc<Mutex<HashMap<u32, ClientHandle>>>;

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
            .block_on(run_server(args, None)),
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

async fn run_server(args: RunArgs, status: Option<Arc<std::sync::Mutex<String>>>) -> Result<()> {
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
    let endpoint = Endpoint::server(server_config, args.bind).context("binding QUIC endpoint")?;
    if let Some(status) = status {
        *status.lock().unwrap() = format!(
            "Сервер запущен: {} (UDP). Оставьте это окно открытым.",
            endpoint.local_addr()?
        );
    }
    let clients: Clients = Arc::new(Mutex::new(HashMap::new()));
    info!(address = %args.bind, "voice server listening");

    while let Some(connecting) = endpoint.accept().await {
        let users = users.clone();
        let clients = clients.clone();
        tokio::spawn(async move {
            if let Err(error) = handle_connection(connecting, users, clients).await {
                warn!(%error, "connection closed with error");
            }
        });
    }
    Ok(())
}

async fn handle_connection(
    connecting: quinn::Incoming,
    users: UserFile,
    clients: Clients,
) -> Result<()> {
    let timeout = std::time::Duration::from_secs(10);
    let connection = tokio::time::timeout(timeout, connecting)
        .await?
        .context("accepting QUIC connection")?;
    let (mut send, mut recv) = tokio::time::timeout(timeout, connection.accept_bi())
        .await?
        .context("accepting control stream")?;
    let data = tokio::time::timeout(timeout, recv.read_to_end(4096)).await??;
    let hello: ClientControl = serde_json::from_slice(&data).context("decoding hello")?;
    let (username, user_id) = match hello {
        ClientControl::Hello {
            protocol,
            username,
            password,
        } => {
            if protocol != PROTOCOL_VERSION {
                send_control(
                    &mut send,
                    &ServerControl::Error {
                        code: "protocol_mismatch".into(),
                        message: format!("поддерживается протокол {}", PROTOCOL_VERSION),
                    },
                )
                .await?;
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(2), send.stopped()).await;
                return Ok(());
            }
            let user = match users.users.iter().find(|user| user.username == username) {
                Some(user) => user,
                None => {
                    send_control(
                        &mut send,
                        &ServerControl::Error {
                            code: "unauthorized".into(),
                            message: "неверное имя пользователя или пароль".into(),
                        },
                    )
                    .await?;
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), send.stopped())
                        .await;
                    return Ok(());
                }
            };
            let hash = user.password_hash.clone();
            if !tokio::task::spawn_blocking(move || verify_password(&password, &hash)).await?? {
                send_control(
                    &mut send,
                    &ServerControl::Error {
                        code: "unauthorized".into(),
                        message: "неверное имя пользователя или пароль".into(),
                    },
                )
                .await?;
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(2), send.stopped()).await;
                return Ok(());
            }
            (user.username.clone(), user.id)
        }
        ClientControl::Ping => {
            send_control(&mut send, &ServerControl::Pong).await?;
            return Ok(());
        }
    };

    {
        let mut active = clients.lock().await;
        if active.len() >= 10 {
            send_control(
                &mut send,
                &ServerControl::Error {
                    code: "room_full".into(),
                    message: "В комнате уже 10 участников".into(),
                },
            )
            .await?;
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), send.stopped()).await;
            return Ok(());
        }
        if active.contains_key(&user_id) {
            send_control(
                &mut send,
                &ServerControl::Error {
                    code: "already_connected".into(),
                    message: "пользователь уже подключён".into(),
                },
            )
            .await?;
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), send.stopped()).await;
            return Ok(());
        }
        send_control(
            &mut send,
            &ServerControl::Welcome {
                protocol: PROTOCOL_VERSION,
                user_id,
                username: username.clone(),
            },
        )
        .await?;
        active.insert(
            user_id,
            ClientHandle {
                username: username.clone(),
                connection: connection.clone(),
            },
        );
    }

    info!(user = %username, id = user_id, "user connected");
    let roster_connection = connection.clone();
    let roster_clients = clients.clone();
    let roster = tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let mut users: Vec<_> = roster_clients
                .lock()
                .await
                .iter()
                .map(|(id, client)| voicechat_protocol::Participant {
                    id: *id,
                    username: client.username.clone(),
                    session_id: client.connection.stable_id() as u64,
                })
                .collect();
            users.sort_by(|a, b| a.username.cmp(&b.username));
            let names = users.iter().map(|p| p.username.clone()).collect();
            let result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                let mut stream = roster_connection.open_uni().await?;
                send_control(&mut stream, &ServerControl::Participants { names, users }).await
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                break;
            }
        }
    });
    loop {
        let data = match connection.read_datagram().await {
            Ok(data) => data,
            Err(error) => {
                warn!(user = %username, %error, "voice datagram receive failed");
                break;
            }
        };
        match VoicePacket::decode(&data) {
            Ok(packet) if packet.sender_id == user_id => {
                broadcast(&clients, user_id, data.to_vec()).await;
            }
            Ok(_) => warn!(user = %username, "discarded packet with wrong sender id"),
            Err(error) => warn!(user = %username, %error, "discarded malformed voice packet"),
        }
    }

    roster.abort();
    clients.lock().await.remove(&user_id);
    info!(user = %username, "user disconnected");
    Ok(())
}

async fn send_control(send: &mut quinn::SendStream, message: &ServerControl) -> Result<()> {
    send.write_all(&message.to_line()?)
        .await
        .context("writing control message")?;
    send.finish().context("finishing control stream")?;
    Ok(())
}

async fn broadcast(clients: &Clients, sender_id: u32, data: Vec<u8>) {
    let recipients: Vec<(u32, String, quinn::Connection)> = clients
        .lock()
        .await
        .iter()
        .filter(|(id, _)| **id != sender_id)
        .map(|(id, client)| (*id, client.username.clone(), client.connection.clone()))
        .collect();
    for (id, username, connection) in recipients {
        if let Err(error) = connection.send_datagram(Bytes::from(data.clone())) {
            warn!(recipient_id = id, recipient = %username, %error, "failed to relay voice packet");
        }
    }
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
    async fn three_clients_relay_two_speakers_and_update_roster() -> Result<()> {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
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
            let clients: Clients = Arc::new(Mutex::new(HashMap::new()));
            let accept_endpoint = server.clone();
            let accept = tokio::spawn(async move {
                while let Some(incoming) = accept_endpoint.accept().await {
                    let users = users.clone();
                    let clients = clients.clone();
                    tokio::spawn(async move { handle_connection(incoming, users, clients).await });
                }
            });
            let mut roots = rustls::RootCertStore::empty();
            roots.add(cert.cert.der().clone())?;
            let mut endpoint = Endpoint::client("127.0.0.1:0".parse()?)?;
            endpoint.set_default_client_config(quinn::ClientConfig::with_root_certificates(
                Arc::new(roots),
            )?);
            let mut connections = Vec::new();
            for name in ["alice", "bob", "charlie"] {
                let conn = endpoint.connect(server.local_addr()?, "voicechat")?.await?;
                let (mut send, mut recv) = conn.open_bi().await?;
                send.write_all(
                    &ClientControl::Hello {
                        protocol: PROTOCOL_VERSION,
                        username: name.into(),
                        password: "test".into(),
                    }
                    .to_line()?,
                )
                .await?;
                send.finish()?;
                let reply: ServerControl = serde_json::from_slice(&recv.read_to_end(4096).await?)?;
                assert!(matches!(reply, ServerControl::Welcome { .. }));
                connections.push(conn);
            }
            async fn wait_roster(conn: &quinn::Connection, expected: Vec<String>) -> Result<()> {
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
                        if names == expected {
                            return Ok(());
                        }
                    }
                }
            }
            wait_roster(
                &connections[0],
                vec!["alice".into(), "bob".into(), "charlie".into()],
            )
            .await?;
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
            connections[1].close(0u32.into(), b"test");
            wait_roster(&connections[0], vec!["alice".into(), "charlie".into()]).await?;
            endpoint.close(0u32.into(), b"test complete");
            server.close(0u32.into(), b"test complete");
            accept.abort();
            Ok::<(), anyhow::Error>(())
        })
        .await?
    }
}
