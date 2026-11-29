use thiserror::Error;

pub const VOICE_MAGIC: [u8; 2] = [0x4C, 0x43]; // "LC"
pub const VOICE_VERSION: u8 = 1;
pub const VOICE_HEADER_LEN: usize = 20;
pub const MAX_VOICE_PAYLOAD: usize = 1400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VoicePacketKind {
    Audio = 1,
    Keepalive = 2,
    KeepaliveAck = 3,
}

impl TryFrom<u8> for VoicePacketKind {
    type Error = VoicePacketError;

    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            1 => Ok(Self::Audio),
            2 => Ok(Self::Keepalive),
            3 => Ok(Self::KeepaliveAck),
            other => Err(VoicePacketError::UnknownKind(other)),
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum VoicePacketError {
    #[error("packet too short ({0} bytes)")]
    TooShort(usize),
    #[error("invalid magic bytes")]
    InvalidMagic,
    #[error("unsupported voice packet version {0}")]
    UnsupportedVersion(u8),
    #[error("unknown voice packet kind {0}")]
    UnknownKind(u8),
    #[error("payload exceeds maximum MTU ({0} > {MAX_VOICE_PAYLOAD})")]
    PayloadTooLarge(usize),
}

/// Fixed 20-byte binary voice frame header used identically on UDP and WebSocket binary fallback:
/// `[0..2]`   magic ("LC")
/// `[2]`      version (1)
/// `[3]`      kind (1=Audio, 2=Keepalive, 3=KeepaliveAck)
/// `[4..12]`  session_token (u64 BE; client->server auth, cleared to 0 on server->client fanout)
/// `[12..16]` speaker_id (u32 BE; authoritatively set by server on fanout)
/// `[16..18]` seq (u16 BE; monotonic packet sequence per speaker)
/// `[18..20]` flags / reserved (u16 BE; bit 0 = speech active)
/// `[20..]`   Opus frame payload (or 8-byte client timestamp for Keepalive/KeepaliveAck)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePacket {
    pub kind: VoicePacketKind,
    pub session_token: u64,
    pub speaker_id: u32,
    pub seq: u16,
    pub flags: u16,
    pub payload: Vec<u8>,
}

impl VoicePacket {
    pub fn encode(&self) -> Result<Vec<u8>, VoicePacketError> {
        if self.payload.len() > MAX_VOICE_PAYLOAD {
            return Err(VoicePacketError::PayloadTooLarge(self.payload.len()));
        }
        let mut out = Vec::with_capacity(VOICE_HEADER_LEN + self.payload.len());
        out.extend_from_slice(&VOICE_MAGIC);
        out.push(VOICE_VERSION);
        out.push(self.kind as u8);
        out.extend_from_slice(&self.session_token.to_be_bytes());
        out.extend_from_slice(&self.speaker_id.to_be_bytes());
        out.extend_from_slice(&self.seq.to_be_bytes());
        out.extend_from_slice(&self.flags.to_be_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, VoicePacketError> {
        if bytes.len() < VOICE_HEADER_LEN {
            return Err(VoicePacketError::TooShort(bytes.len()));
        }
        if bytes[0..2] != VOICE_MAGIC {
            return Err(VoicePacketError::InvalidMagic);
        }
        if bytes[2] != VOICE_VERSION {
            return Err(VoicePacketError::UnsupportedVersion(bytes[2]));
        }
        let kind = VoicePacketKind::try_from(bytes[3])?;
        let session_token = u64::from_be_bytes(bytes[4..12].try_into().unwrap());
        let speaker_id = u32::from_be_bytes(bytes[12..16].try_into().unwrap());
        let seq = u16::from_be_bytes(bytes[16..18].try_into().unwrap());
        let flags = u16::from_be_bytes(bytes[18..20].try_into().unwrap());
        let payload = bytes[VOICE_HEADER_LEN..].to_vec();
        if payload.len() > MAX_VOICE_PAYLOAD {
            return Err(VoicePacketError::PayloadTooLarge(payload.len()));
        }
        Ok(Self {
            kind,
            session_token,
            speaker_id,
            seq,
            flags,
            payload,
        })
    }

    pub fn keepalive(session_token: u64, ts_ms: u64) -> Self {
        Self {
            kind: VoicePacketKind::Keepalive,
            session_token,
            speaker_id: 0,
            seq: 0,
            flags: 0,
            payload: ts_ms.to_be_bytes().to_vec(),
        }
    }

    pub fn keepalive_ts_ms(&self) -> Option<u64> {
        if self.payload.len() == 8 {
            Some(u64::from_be_bytes(self.payload[..8].try_into().ok()?))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::{ClientEvent, ServerEvent};

    #[test]
    fn voice_packet_roundtrip() {
        let pkt = VoicePacket {
            kind: VoicePacketKind::Audio,
            session_token: 0x1122_3344_5566_7788,
            speaker_id: 42,
            seq: 9001,
            flags: 1,
            payload: vec![0xAA, 0xBB, 0xCC, 0xDD],
        };
        let encoded = pkt.encode().unwrap();
        assert_eq!(encoded.len(), VOICE_HEADER_LEN + 4);
        let decoded = VoicePacket::decode(&encoded).unwrap();
        assert_eq!(pkt, decoded);
    }

    #[test]
    fn keepalive_roundtrip() {
        let pkt = VoicePacket::keepalive(99, 1730000000123);
        let decoded = VoicePacket::decode(&pkt.encode().unwrap()).unwrap();
        assert_eq!(decoded.kind, VoicePacketKind::Keepalive);
        assert_eq!(decoded.session_token, 99);
        assert_eq!(decoded.keepalive_ts_ms(), Some(1730000000123));
    }

    #[test]
    fn rejects_corrupt_voice_packet() {
        assert_eq!(
            VoicePacket::decode(&[0u8; 4]),
            Err(VoicePacketError::TooShort(4))
        );
        let mut bad = VoicePacket::keepalive(1, 2).encode().unwrap();
        bad[0] = b'X';
        assert_eq!(VoicePacket::decode(&bad), Err(VoicePacketError::InvalidMagic));
    }

    #[test]
    fn ws_event_json_roundtrip() {
        let ev = ClientEvent::JoinVoice {
            channel_id: "ch-1".into(),
            muted: false,
            deafened: true,
        };
        let raw = serde_json::to_string(&ev).unwrap();
        let back: ClientEvent = serde_json::from_str(&raw).unwrap();
        match back {
            ClientEvent::JoinVoice {
                channel_id,
                muted,
                deafened,
            } => {
                assert_eq!(channel_id, "ch-1");
                assert!(!muted);
                assert!(deafened);
            }
            _ => panic!("wrong variant"),
        }

        let sev = ServerEvent::VoiceUserLeft {
            channel_id: "ch-1".into(),
            user_id: "u-1".into(),
            speaker_id: 7,
        };
        let sraw = serde_json::to_string(&sev).unwrap();
        assert!(sraw.contains("voice_user_left"));
    }
}
