use crate::{
    GroupId, MAX_CONTROL_PAYLOAD_BYTES, PROTOCOL_MAJOR, PROTOCOL_MINOR, PeerId, ProtocolError,
    RoomDefinition, RoomId, SessionId, SignedGroupManifest, StreamId, StreamInfo, VideoPreset,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

pub const CONTROL_MAGIC: [u8; 4] = *b"SNC1";
pub const CONTROL_HEADER_LEN: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlEnvelope {
    pub message_id: u64,
    pub message: ControlMessage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerEndpointInfo {
    pub peer_id: PeerId,
    pub nickname: String,
    pub quic_addr: SocketAddr,
    pub tcp_port: u16,
    pub last_seen_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomParticipantInfo {
    pub peer_id: PeerId,
    pub nickname: String,
    pub session_id: SessionId,
    pub publishing: Option<StreamInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiverReportData {
    pub stream_id: StreamId,
    pub epoch: u32,
    pub bytes_received: u64,
    pub frames_decoded: u64,
    pub frames_dropped: u64,
    pub rtt_ms: u32,
    pub queue_age_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlMessage {
    Hello {
        protocol_major: u16,
        protocol_minor: u16,
        group_id: GroupId,
        peer_id: PeerId,
        session_id: SessionId,
        nickname: String,
        quic_port: u16,
        tcp_port: u16,
        manifest_revision: u64,
        supports_datagrams: bool,
    },
    HelloAck {
        protocol_major: u16,
        protocol_minor: u16,
        accepted: bool,
        reason: Option<String>,
        group_id: GroupId,
        peer_id: PeerId,
        session_id: SessionId,
        nickname: String,
        manifest_revision: u64,
        supports_datagrams: bool,
    },
    Error {
        code: String,
        message: String,
    },
    Ping {
        nonce: u64,
        sent_at_ms: u64,
    },
    Pong {
        nonce: u64,
        echo_sent_at_ms: u64,
    },
    PeerAnnounce {
        endpoint: PeerEndpointInfo,
    },
    PeerSnapshot {
        peers: Vec<PeerEndpointInfo>,
    },
    MemberInvite {
        group_id: GroupId,
        applicant_peer_id: PeerId,
        applicant_public_key: [u8; 32],
        nickname: String,
    },
    MemberApproved {
        manifest: SignedGroupManifest,
    },
    GroupManifest {
        manifest: SignedGroupManifest,
    },
    GroupManifestRequest {
        group_id: GroupId,
        known_revision: u64,
    },
    RoomCreated {
        room: RoomDefinition,
    },
    RoomSnapshot {
        temp_rooms: Vec<RoomDefinition>,
    },
    RoomJoin {
        room_id: RoomId,
        session_id: SessionId,
    },
    RoomJoinAck {
        room_id: RoomId,
        accepted: bool,
        reason: Option<String>,
        participants: Vec<RoomParticipantInfo>,
    },
    RoomLeave {
        room_id: RoomId,
    },
    RoomClosed {
        room_id: RoomId,
        reason: String,
    },
    PresenceUpdate {
        peer_id: PeerId,
        nickname: String,
        active_room: Option<RoomId>,
    },
    RoomParticipantSnapshot {
        room_id: RoomId,
        participants: Vec<RoomParticipantInfo>,
    },
    StreamAnnounce {
        info: StreamInfo,
    },
    StreamEnded {
        stream_id: StreamId,
        room_id: RoomId,
    },
    SubscribeStream {
        stream_id: StreamId,
        room_id: RoomId,
    },
    SubscribeAck {
        stream_id: StreamId,
        accepted: bool,
        reason: Option<String>,
    },
    Unsubscribe {
        stream_id: StreamId,
    },
    StreamConfig {
        stream_id: StreamId,
        config_epoch: u32,
        preset: VideoPreset,
        width: u32,
        height: u32,
        fps: u32,
        sps_pps_annex_b: Vec<u8>,
    },
    KeyframeRequest {
        stream_id: StreamId,
        reason: String,
    },
    ReceiverReport {
        report: ReceiverReportData,
    },
    Audio {
        stream_id: StreamId,
        pcm: bytes::Bytes,
    },
    TransferLeader {
        room_id: RoomId,
        revision: u64,
        next: PeerId,
    },
    StopBroadcast {
        room_id: RoomId,
        revision: u64,
        stream_id: StreamId,
    },
    Opus {
        stream_id: StreamId,
        packet: bytes::Bytes,
    },
    InviteReceived {
        group_id: GroupId,
    },
    // Only sent on Iroh sessions. Older VPN peers never receive this variant.
    InviteContext {
        reference: uuid::Uuid,
        issued: u64,
    },
}

pub fn encode_control_frame(env: &ControlEnvelope) -> Result<Vec<u8>, ProtocolError> {
    let payload = postcard::to_stdvec(env).map_err(|e| ProtocolError::Codec(e.to_string()))?;
    if payload.len() > MAX_CONTROL_PAYLOAD_BYTES {
        return Err(ProtocolError::PayloadTooLarge {
            size: payload.len(),
            limit: MAX_CONTROL_PAYLOAD_BYTES,
        });
    }
    let mut out = Vec::with_capacity(CONTROL_HEADER_LEN + payload.len());
    out.extend_from_slice(&CONTROL_MAGIC);
    out.extend_from_slice(&PROTOCOL_MAJOR.to_le_bytes());
    out.extend_from_slice(&PROTOCOL_MINOR.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Validates the 12-byte control header BEFORE allocating payload storage.
pub fn parse_control_header(header: &[u8; CONTROL_HEADER_LEN]) -> Result<usize, ProtocolError> {
    if header[0..4] != CONTROL_MAGIC {
        return Err(ProtocolError::InvalidMagic);
    }
    let major = u16::from_le_bytes([header[4], header[5]]);
    let minor = u16::from_le_bytes([header[6], header[7]]);
    if major != PROTOCOL_MAJOR {
        return Err(ProtocolError::IncompatibleVersion {
            got_major: major,
            got_minor: minor,
            expected_major: PROTOCOL_MAJOR,
        });
    }
    let len = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if len == 0 || len > MAX_CONTROL_PAYLOAD_BYTES {
        return Err(ProtocolError::PayloadTooLarge {
            size: len,
            limit: MAX_CONTROL_PAYLOAD_BYTES,
        });
    }
    Ok(len)
}

pub fn decode_control_payload(payload: &[u8]) -> Result<ControlEnvelope, ProtocolError> {
    if payload.len() > MAX_CONTROL_PAYLOAD_BYTES {
        return Err(ProtocolError::PayloadTooLarge {
            size: payload.len(),
            limit: MAX_CONTROL_PAYLOAD_BYTES,
        });
    }
    let env: ControlEnvelope =
        postcard::from_bytes(payload).map_err(|e| ProtocolError::Codec(e.to_string()))?;
    if let ControlMessage::Audio { pcm, .. } = &env.message
        && (pcm.is_empty() || pcm.len() > 3840 || !pcm.len().is_multiple_of(4))
    {
        return Err(ProtocolError::LimitExceeded("áudio PCM"));
    }
    if let ControlMessage::Opus { packet, .. } = &env.message
        && packet.len() != crate::OPUS_PACKET_BYTES
    {
        return Err(ProtocolError::LimitExceeded("áudio Opus"));
    }
    Ok(env)
}

pub fn decode_control_frame(frame: &[u8]) -> Result<ControlEnvelope, ProtocolError> {
    if frame.len() < CONTROL_HEADER_LEN {
        return Err(ProtocolError::Truncated);
    }
    let header: [u8; CONTROL_HEADER_LEN] = frame[..CONTROL_HEADER_LEN]
        .try_into()
        .map_err(|_| ProtocolError::Truncated)?;
    let len = parse_control_header(&header)?;
    if frame.len() < CONTROL_HEADER_LEN + len {
        return Err(ProtocolError::Truncated);
    }
    decode_control_payload(&frame[CONTROL_HEADER_LEN..CONTROL_HEADER_LEN + len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_packet_size() {
        for size in [0, 319, 320, 321] {
            let frame = encode_control_frame(&ControlEnvelope {
                message_id: 1,
                message: ControlMessage::Opus {
                    stream_id: uuid::Uuid::new_v4(),
                    packet: bytes::Bytes::from(vec![0; size]),
                },
            })
            .unwrap();
            assert_eq!(decode_control_frame(&frame).is_ok(), size == 320);
        }
    }

    #[test]
    fn pcm_requires_complete_stereo_frames_and_at_most_twenty_ms() {
        for size in [0, 3, 4, 1920, 3840, 3844] {
            let frame = encode_control_frame(&ControlEnvelope {
                message_id: 1,
                message: ControlMessage::Audio {
                    stream_id: uuid::Uuid::new_v4(),
                    pcm: bytes::Bytes::from(vec![0u8; size]),
                },
            })
            .unwrap();
            assert_eq!(
                decode_control_frame(&frame).is_ok(),
                matches!(size, 4 | 1920 | 3840)
            );
        }
    }

    #[test]
    fn control_frame_roundtrip_and_limits() {
        let env = ControlEnvelope {
            message_id: 42,
            message: ControlMessage::Ping {
                nonce: 99,
                sent_at_ms: 12345,
            },
        };
        let bytes = encode_control_frame(&env).unwrap();
        let decoded = decode_control_frame(&bytes).unwrap();
        assert_eq!(decoded.message_id, 42);
    }

    #[test]
    fn control_header_rejects_bad_magic_version_and_oversize_before_alloc() {
        let bad_magic = [0u8; CONTROL_HEADER_LEN];
        assert!(matches!(
            parse_control_header(&bad_magic),
            Err(ProtocolError::InvalidMagic)
        ));

        let mut bad_ver = [0u8; CONTROL_HEADER_LEN];
        bad_ver[..4].copy_from_slice(&CONTROL_MAGIC);
        bad_ver[4..6].copy_from_slice(&2u16.to_le_bytes());
        bad_ver[8..12].copy_from_slice(&16u32.to_le_bytes());
        assert!(matches!(
            parse_control_header(&bad_ver),
            Err(ProtocolError::IncompatibleVersion { got_major: 2, .. })
        ));

        let mut huge = [0u8; CONTROL_HEADER_LEN];
        huge[..4].copy_from_slice(&CONTROL_MAGIC);
        huge[4..6].copy_from_slice(&1u16.to_le_bytes());
        huge[8..12].copy_from_slice(&((MAX_CONTROL_PAYLOAD_BYTES + 1) as u32).to_le_bytes());
        assert!(matches!(
            parse_control_header(&huge),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));
    }
}
