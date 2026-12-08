use super::*;
use std::sync::atomic::AtomicUsize;

static NEXT_TEST_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

async fn exercise(error_reply: bool, wrong_certificate: bool) -> Result<()> {
    let cert = rcgen::generate_simple_self_signed(vec!["voicechat".into()])?;
    let config = quinn::ServerConfig::with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into(),
    )?;
    let endpoint = Endpoint::server(config, "127.0.0.1:0".parse()?)?;
    let folder = std::env::temp_dir().join(format!(
        "voicechat-reconnect-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos(),
        NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&folder)?;
    let cert_path = folder.join("cert.der");
    let trusted = if wrong_certificate {
        rcgen::generate_simple_self_signed(vec!["voicechat".into()])?
    } else {
        cert
    };
    fs::write(&cert_path, trusted.cert.der().as_ref())?;
    let session = Arc::new(Session::default());
    session.mute.store(true, Ordering::Relaxed);
    session.view.lock().unwrap().volumes.insert(9, 0.4);
    let count = Arc::new(AtomicUsize::new(0));
    let server_count = count.clone();
    let server_session = session.clone();
    let accept = endpoint.clone();
    let server = tokio::spawn(async move {
        while let Some(incoming) = accept.accept().await {
            let number = server_count.fetch_add(1, Ordering::Relaxed) + 1;
            let connection = match incoming.await {
                Ok(connection) => connection,
                Err(_) if wrong_certificate => break,
                Err(error) => return Err(error.into()),
            };
            let (mut send, mut recv) = connection.accept_bi().await?;
            let _: ClientControl = serde_json::from_slice(&recv.read_to_end(4096).await?)?;
            let response = if error_reply {
                ServerControl::Error {
                    code: "unauthorized".into(),
                    message: "invalid credentials".into(),
                }
            } else {
                ServerControl::Welcome {
                    protocol: PROTOCOL_VERSION,
                    user_id: 1,
                    username: "test".into(),
                    resume_token: None,
                }
            };
            send.write_all(&response.to_line()?).await?;
            send.finish()?;
            let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
            if error_reply {
                break;
            }
            tokio::time::timeout(Duration::from_secs(2), async {
                while !server_session.connected.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
            if number == 1 {
                connection.close(0u32.into(), b"restart");
            } else {
                server_session.stop.store(true, Ordering::Relaxed);
                let _ = connection.closed().await;
                break;
            }
        }
        Ok::<(), anyhow::Error>(())
    });
    let args = Args::parse_from([
        "client",
        "--server",
        &endpoint.local_addr()?.to_string(),
        "--username",
        "test",
        "--password",
        "test",
        "--no-audio",
        "--ca-cert",
        cert_path.to_str().unwrap(),
    ]);
    let result = tokio::time::timeout(Duration::from_secs(8), run(args, session.clone())).await?;
    if wrong_certificate {
        let error = result.unwrap_err();
        assert!(!reconnect::is_retryable(&error), "{error:#}");
        assert_eq!(count.load(Ordering::Relaxed), 1);
    } else if error_reply {
        assert!(format!("{:#}", result.unwrap_err()).contains("unauthorized"));
        assert_eq!(count.load(Ordering::Relaxed), 1);
    } else {
        result?;
        assert_eq!(count.load(Ordering::Relaxed), 2);
        assert!(session.mute.load(Ordering::Relaxed));
        assert_eq!(session.view.lock().unwrap().volumes.get(&9), Some(&0.4));
    }
    endpoint.close(0u32.into(), b"test complete");
    tokio::time::timeout(Duration::from_secs(2), server).await???;
    fs::remove_dir_all(folder)?;
    Ok(())
}
#[tokio::test]
async fn real_quic_reconnects_after_peer_closes_and_preserves_controls() -> Result<()> {
    exercise(false, false).await
}
#[tokio::test]
async fn real_quic_invalid_credentials_stop_without_retry() -> Result<()> {
    exercise(true, false).await
}

#[tokio::test]
async fn real_quic_wrong_certificate_is_not_retried() -> Result<()> {
    exercise(false, true).await
}
