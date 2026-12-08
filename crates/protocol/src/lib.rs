use serde::{Deserialize, Serialize};
use thiserror::Error;

mod invite;
pub use invite::Invitation;

pub const PROTOCOL_VERSION: u16 = 2;
pub const SESSION_REPLACED: u32 = 1;
pub const VOICE_MAGIC: [u8; 2] = *b"VC";
pub const VOICE_HEADER_LEN: usize = 2 + 1 + 4 + 8 + 8 + 1 + 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub id: u32,
    pub username: String,
    pub session_id: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientControl {
    Hello {
        protocol: u16,
        username: String,
        password: String,
        #[serde(default)]
        session_takeover: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_token: Option<[u8; 32]>,
    },
    Ping,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerControl {
    Welcome {
        protocol: u16,
        user_id: u32,
        username: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_token: Option<[u8; 32]>,
    },
    Error {
        code: String,
        message: String,
    },
    Pong,
    Participants {
        names: Vec<String>,
        users: Vec<Participant>,
    },
}

impl ClientControl {
    pub fn to_line(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut data = serde_json::to_vec(self)?;
        data.push(b'\n');
        Ok(data)
    }
}

impl ServerControl {
    pub fn to_line(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut data = serde_json::to_vec(self)?;
        data.push(b'\n');
        Ok(data)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePacket {
    pub sender_id: u32,
    pub sequence: u64,
    pub timestamp: u64,
    pub flags: u8,
    pub payload: Vec<u8>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PacketError {
    #[error("voice packet is too short")]
    TooShort,
    #[error("invalid voice packet magic")]
    InvalidMagic,
    #[error("unsupported voice packet version: {0}")]
    UnsupportedVersion(u8),
    #[error("voice payload length does not match packet size")]
    InvalidLength,
}

impl VoicePacket {
    pub fn encode(&self) -> Result<Vec<u8>, PacketError> {
        if self.payload.len() > u16::MAX as usize {
            return Err(PacketError::InvalidLength);
        }

        let mut data = Vec::with_capacity(VOICE_HEADER_LEN + self.payload.len());
        data.extend_from_slice(&VOICE_MAGIC);
        data.push(PROTOCOL_VERSION as u8);
        data.extend_from_slice(&self.sender_id.to_be_bytes());
        data.extend_from_slice(&self.sequence.to_be_bytes());
        data.extend_from_slice(&self.timestamp.to_be_bytes());
        data.push(self.flags);
        data.extend_from_slice(&(self.payload.len() as u16).to_be_bytes());
        data.extend_from_slice(&self.payload);
        Ok(data)
    }

    pub fn decode(data: &[u8]) -> Result<Self, PacketError> {
        if data.len() < VOICE_HEADER_LEN {
            return Err(PacketError::TooShort);
        }
        if data[0..2] != VOICE_MAGIC {
            return Err(PacketError::InvalidMagic);
        }
        if data[2] != PROTOCOL_VERSION as u8 {
            return Err(PacketError::UnsupportedVersion(data[2]));
        }

        let sender_id = u32::from_be_bytes(data[3..7].try_into().unwrap());
        let sequence = u64::from_be_bytes(data[7..15].try_into().unwrap());
        let timestamp = u64::from_be_bytes(data[15..23].try_into().unwrap());
        let flags = data[23];
        let payload_len = u16::from_be_bytes(data[24..26].try_into().unwrap()) as usize;
        if data.len() != VOICE_HEADER_LEN + payload_len {
            return Err(PacketError::InvalidLength);
        }

        Ok(Self {
            sender_id,
            sequence,
            timestamp,
            flags,
            payload: data[VOICE_HEADER_LEN..].to_vec(),
        })
    }
}

pub fn encode_control<T: Serialize>(message: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_packet_round_trips() {
        let packet = VoicePacket {
            sender_id: 42,
            sequence: 7,
            timestamp: 1234,
            flags: 1,
            payload: vec![1, 2, 3, 4],
        };
        let encoded = packet.encode().unwrap();
        assert_eq!(VoicePacket::decode(&encoded).unwrap(), packet);
    }

    #[test]
    fn invalid_length_is_rejected() {
        let packet = VoicePacket {
            sender_id: 1,
            sequence: 1,
            timestamp: 1,
            flags: 0,
            payload: vec![1],
        };
        let mut encoded = packet.encode().unwrap();
        encoded.pop();
        assert_eq!(
            VoicePacket::decode(&encoded),
            Err(PacketError::InvalidLength)
        );
    }
}
