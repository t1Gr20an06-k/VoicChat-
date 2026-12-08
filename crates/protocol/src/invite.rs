use std::net::SocketAddr;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use thiserror::Error;

const PREFIX: &str = "VOICCHAT1:";
const CERT_LIMIT: usize = 4096;
const TEXT_LIMIT: usize = 6000;

#[derive(Debug, PartialEq, Eq)]
pub struct Invitation {
    pub address: SocketAddr,
    pub certificate: Vec<u8>,
}

#[derive(Debug, Error)]
#[error("Недействительное приглашение VoicChat")]
pub struct InvalidInvitation;

impl Invitation {
    pub fn format(&self) -> Result<String, InvalidInvitation> {
        if !self.valid() {
            return Err(InvalidInvitation);
        }
        let mut data = self.address.to_string().into_bytes();
        data.push(0);
        data.extend_from_slice(&self.certificate);
        Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(data)))
    }

    pub fn parse(text: &str) -> Result<Self, InvalidInvitation> {
        let text = text.trim();
        if text.len() > TEXT_LIMIT {
            return Err(InvalidInvitation);
        }
        let body = text.strip_prefix(PREFIX).ok_or(InvalidInvitation)?;
        let data = URL_SAFE_NO_PAD
            .decode(body)
            .map_err(|_| InvalidInvitation)?;
        let split = data
            .iter()
            .position(|byte| *byte == 0)
            .ok_or(InvalidInvitation)?;
        let address = std::str::from_utf8(&data[..split])
            .map_err(|_| InvalidInvitation)?
            .parse()
            .map_err(|_| InvalidInvitation)?;
        let invite = Self {
            address,
            certificate: data[split + 1..].to_vec(),
        };
        if !invite.valid() {
            return Err(InvalidInvitation);
        }
        Ok(invite)
    }

    fn valid(&self) -> bool {
        let ip = self.address.ip();
        self.address.port() != 0
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && ip != std::net::IpAddr::V4(std::net::Ipv4Addr::BROADCAST)
            && (1..=CERT_LIMIT).contains(&self.certificate.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitation_preserves_address_and_binary_certificate() {
        for address in ["192.168.1.30:5000", "[2001:db8::1]:5000"] {
            let invite = Invitation {
                address: address.parse().unwrap(),
                certificate: vec![48, 0, 255, 13],
            };
            assert_eq!(
                Invitation::parse(&format!("\n{}\n", invite.format().unwrap())).unwrap(),
                invite
            );
        }
        assert!(Invitation::parse("https://example.com/").is_err());
        assert!(Invitation {
            address: "0.0.0.0:5000".parse().unwrap(),
            certificate: vec![48]
        }
        .format()
        .is_err());
        assert!(Invitation::parse(&"A".repeat(TEXT_LIMIT + 1)).is_err());
    }
}
