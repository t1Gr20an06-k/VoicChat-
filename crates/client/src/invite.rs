use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use ring::digest::{digest, SHA256};
use rustls::{pki_types::CertificateDer, RootCertStore};
use voicechat_protocol::Invitation;

pub fn import(text: &str) -> Result<(std::net::SocketAddr, PathBuf)> {
    let local = std::env::var_os("LOCALAPPDATA").context("Не найдена папка LOCALAPPDATA")?;
    let directory = PathBuf::from(local)
        .join("VoicChat")
        .join("trusted-servers");
    cache(text, &directory)
}

fn cache(text: &str, directory: &Path) -> Result<(std::net::SocketAddr, PathBuf)> {
    let invitation = Invitation::parse(text)?;
    RootCertStore::empty()
        .add(CertificateDer::from(invitation.certificate.as_slice()))
        .context("Сертификат в приглашении повреждён")?;
    let hash = digest(&SHA256, &invitation.certificate);
    let name: String = hash
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let path = directory.join(format!("{name}.der"));
    fs::create_dir_all(directory).context("Не удалось создать папку сертификатов")?;
    fs::write(&path, &invitation.certificate)
        .context("Не удалось сохранить сертификат приглашения")?;
    Ok((invitation.address, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_keeps_the_server_address_and_rejects_an_invalid_certificate() -> Result<()> {
        let directory = std::env::temp_dir().join(format!(
            "voicechat-invite-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let address = "192.0.2.1:5000".parse()?;
        let invalid = Invitation {
            address,
            certificate: vec![1, 2, 3],
        }
        .format()?;
        assert!(cache(&invalid, &directory).is_err());
        assert!(!directory.exists());
        let certificate = rcgen::generate_simple_self_signed(vec!["voicechat".into()])?
            .cert
            .der()
            .to_vec();
        let text = Invitation {
            address,
            certificate: certificate.clone(),
        }
        .format()?;
        let (parsed, path) = cache(&text, &directory)?;
        assert_eq!(parsed, address);
        assert_eq!(fs::read(path)?, certificate);
        fs::remove_dir_all(directory)?;
        Ok(())
    }
}
