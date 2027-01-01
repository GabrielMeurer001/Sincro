pub mod control;
pub mod discovery;
pub mod media;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use thiserror::Error;
use uuid::Uuid;

pub const PROTOCOL_MAJOR: u16 = 1;
pub const PROTOCOL_MINOR: u16 = 4;
pub const IROH_VIDEO_MINOR: u16 = 4;
pub const INVITE_RECEIPT_MINOR: u16 = 3;
pub const OPUS_MINOR: u16 = 2;
pub const OPUS_PACKET_BYTES: usize = 320;

pub const MAX_GROUP_MEMBERS: usize = 5;
pub const MAX_VIEWERS_PER_PUBLISHER: usize = 4;
pub const MAX_CONTROL_PAYLOAD_BYTES: usize = 64 * 1024;
pub const MAX_FIXED_ROOMS: usize = 32;
pub const MAX_TEMP_ROOMS: usize = 16;
pub const MAX_NAME_CHARS: usize = 48;
pub const MAX_ACCESS_UNIT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PENDING_REASSEMBLY_FRAMES: usize = 8;
pub const DEFAULT_REASSEMBLY_DEADLINE_MS: u64 = 200;
pub const MIN_KEYFRAME_INTERVAL_MS: u64 = 500;

pub const DEFAULT_DISCOVERY_PORT: u16 = 45450;
pub const DEFAULT_QUIC_PORT: u16 = 45451;
pub const DEFAULT_TCP_FALLBACK_PORT: u16 = 45452;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("cabeçalho mágico inválido")]
    InvalidMagic,
    #[error(
        "versão de protocolo incompatível: recebida {got_major}.{got_minor}, esperada {expected_major}.x"
    )]
    IncompatibleVersion {
        got_major: u16,
        got_minor: u16,
        expected_major: u16,
    },
    #[error("payload excede limite máximo ({size} > {limit} bytes)")]
    PayloadTooLarge { size: usize, limit: usize },
    #[error("dados incompletos ou truncados")]
    Truncated,
    #[error("nome inválido: deve ter entre 1 e {MAX_NAME_CHARS} caracteres imprimíveis")]
    InvalidName,
    #[error("chave pública ou assinatura inválida")]
    InvalidSignature,
    #[error("limite do grupo ou catálogo excedido: {0}")]
    LimitExceeded(&'static str),
    #[error("erro de serialização: {0}")]
    Codec(String),
    #[error("fragmento de mídia inválido: {0}")]
    InvalidFragment(&'static str),
}

pub type GroupId = Uuid;
pub type RoomId = Uuid;
pub type StreamId = Uuid;
pub type SessionId = Uuid;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PeerId(pub [u8; 16]);

impl PeerId {
    pub fn from_public_key(pub_key: &[u8; 32]) -> Self {
        let hash = blake3::hash(pub_key);
        let mut id = [0u8; 16];
        id.copy_from_slice(&hash.as_bytes()[..16]);
        Self(id)
    }

    pub fn fingerprint(&self) -> String {
        format_fingerprint(&self.0)
    }
}

impl fmt::Debug for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PeerId({})", self.fingerprint())
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.fingerprint())
    }
}

pub fn format_fingerprint(bytes: &[u8]) -> String {
    bytes
        .chunks(2)
        .take(8)
        .map(|chunk| chunk.iter().map(|b| format!("{b:02X}")).collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

pub fn validate_name(name: &str) -> Result<String, ProtocolError> {
    let trimmed = name.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > MAX_NAME_CHARS {
        return Err(ProtocolError::InvalidName);
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(ProtocolError::InvalidName);
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoomKind {
    Fixed,
    Temporary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum VideoPreset {
    Economico,
    Leve,
    #[default]
    Padrao,
    Fluido,
}

impl VideoPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Economico => "Econômico (480p · 20 fps)",
            Self::Leve => "Leve (720p · 30 fps)",
            Self::Padrao => "Padrão (1080p · 30 fps)",
            Self::Fluido => "Fluido (1080p · 60 fps)",
        }
    }

    pub fn max_dimensions(self) -> (u32, u32) {
        match self {
            Self::Economico => (854, 480),
            Self::Leve => (1280, 720),
            Self::Padrao => (1920, 1080),
            Self::Fluido => (1920, 1080),
        }
    }

    pub fn target_fps(self) -> u32 {
        match self {
            Self::Economico => 20,
            Self::Leve => 30,
            Self::Padrao => 30,
            Self::Fluido => 60,
        }
    }

    pub fn target_bitrate_bps(self) -> u32 {
        match self {
            Self::Economico => 1_200_000,
            Self::Leve => 2_500_000,
            Self::Padrao => 4_000_000,
            Self::Fluido => 6_000_000,
        }
    }

    pub fn max_bitrate_bps(self) -> u32 {
        match self {
            Self::Economico => 2_000_000,
            Self::Leve => 4_000_000,
            Self::Padrao => 6_000_000,
            Self::Fluido => 9_000_000,
        }
    }

    /// Computes even target dimensions preserving aspect ratio without upscaling.
    pub fn fit_even_dimensions(self, src_w: u32, src_h: u32) -> (u32, u32) {
        let (max_w, max_h) = self.max_dimensions();
        if src_w == 0 || src_h == 0 {
            return (max_w & !1, max_h & !1);
        }
        let scale = f64::min(
            1.0,
            f64::min(max_w as f64 / src_w as f64, max_h as f64 / src_h as f64),
        );
        let w = ((src_w as f64 * scale).round() as u32).max(2) & !1;
        let h = ((src_h as f64 * scale).round() as u32).max(2) & !1;
        (w, h)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomDefinition {
    pub room_id: RoomId,
    pub group_id: GroupId,
    pub name: String,
    pub kind: RoomKind,
    // Preserve JSON compatibility and the original signed postcard field order.
    #[serde(rename = "created_by")]
    pub leader: PeerId,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub stream_id: StreamId,
    pub room_id: RoomId,
    pub publisher_id: PeerId,
    pub preset: VideoPreset,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub config_epoch: u32,
    pub source_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedMember {
    pub peer_id: PeerId,
    pub public_key: [u8; 32],
    pub nickname: String,
    pub approved_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupManifestBody {
    pub schema_version: u16,
    pub group_id: GroupId,
    pub group_name: String,
    pub owner_id: PeerId,
    pub owner_public_key: [u8; 32],
    pub revision: u64,
    pub members: Vec<ApprovedMember>,
    pub fixed_rooms: Vec<RoomDefinition>,
    /// Tombstones of removed fixed rooms (`room_id -> revision_removed`) so old manifests never resurrect them.
    pub removed_rooms: BTreeMap<RoomId, u64>,
    pub updated_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedGroupManifest {
    pub body: GroupManifestBody,
    pub signature: Vec<u8>,
}

impl SignedGroupManifest {
    pub fn close(&self, key: &SigningKey, now: u64) -> Result<Self, ProtocolError> {
        self.verify()?;
        let mut body = self.body.clone();
        body.revision = u64::MAX;
        body.updated_at_unix = now;
        body.group_name = "Encerrado".into();
        body.members.clear();
        body.fixed_rooms.clear();
        body.removed_rooms.clear();
        Self::sign(body, key)
    }

    pub fn is_closed(&self) -> bool {
        self.body.revision == u64::MAX
            && self.body.members.is_empty()
            && self.body.fixed_rooms.is_empty()
    }

    pub fn closes(&self, group: &Self) -> bool {
        self.is_closed()
            && self.body.group_id == group.body.group_id
            && self.body.owner_public_key == group.body.owner_public_key
            && self.verify().is_ok()
    }

    pub fn sign(body: GroupManifestBody, owner_key: &SigningKey) -> Result<Self, ProtocolError> {
        let expected_pub = owner_key.verifying_key().to_bytes();
        if body.owner_public_key != expected_pub
            || body.owner_id != PeerId::from_public_key(&expected_pub)
        {
            return Err(ProtocolError::InvalidSignature);
        }
        Self::validate_limits(&body)?;
        let bytes = postcard::to_stdvec(&body).map_err(|e| ProtocolError::Codec(e.to_string()))?;
        let sig = owner_key.sign(&bytes);
        Ok(Self {
            body,
            signature: sig.to_bytes().to_vec(),
        })
    }

    pub fn verify(&self) -> Result<(), ProtocolError> {
        Self::validate_limits(&self.body)?;
        if self.body.owner_id != PeerId::from_public_key(&self.body.owner_public_key) {
            return Err(ProtocolError::InvalidSignature);
        }
        let vk = VerifyingKey::from_bytes(&self.body.owner_public_key)
            .map_err(|_| ProtocolError::InvalidSignature)?;
        let sig_arr: [u8; 64] = self
            .signature
            .as_slice()
            .try_into()
            .map_err(|_| ProtocolError::InvalidSignature)?;
        let sig = Signature::from_bytes(&sig_arr);
        let bytes =
            postcard::to_stdvec(&self.body).map_err(|e| ProtocolError::Codec(e.to_string()))?;
        vk.verify(&bytes, &sig)
            .map_err(|_| ProtocolError::InvalidSignature)?;

        for m in &self.body.members {
            if m.peer_id != PeerId::from_public_key(&m.public_key) {
                return Err(ProtocolError::InvalidSignature);
            }
            validate_name(&m.nickname)?;
        }
        for r in &self.body.fixed_rooms {
            if r.group_id != self.body.group_id
                || r.kind != RoomKind::Fixed
                || !self.is_member_approved(r.leader)
            {
                return Err(ProtocolError::InvalidSignature);
            }
            validate_name(&r.name)?;
        }
        Ok(())
    }

    fn validate_limits(body: &GroupManifestBody) -> Result<(), ProtocolError> {
        validate_name(&body.group_name)?;
        if body.members.len() > MAX_GROUP_MEMBERS {
            return Err(ProtocolError::LimitExceeded("membros no grupo"));
        }
        if body.fixed_rooms.len() > MAX_FIXED_ROOMS {
            return Err(ProtocolError::LimitExceeded("salas fixas no catálogo"));
        }
        Ok(())
    }

    pub fn is_member_approved(&self, peer_id: PeerId) -> bool {
        self.body.members.iter().any(|m| m.peer_id == peer_id)
    }

    pub fn member_public_key(&self, peer_id: PeerId) -> Option<[u8; 32]> {
        self.body
            .members
            .iter()
            .find(|m| m.peer_id == peer_id)
            .map(|m| m.public_key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteRoute {
    Vpn { addr: SocketAddr, tcp_port: u16 },
    Iroh { reference: Uuid, issued: u64 },
}

/// Shareable invite token — never contains Radmin credentials or private keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteToken {
    pub version: u16,
    pub group_id: GroupId,
    pub group_name: String,
    pub owner_id: PeerId,
    pub owner_public_key: [u8; 32],
    pub route: InviteRoute,
}

impl InviteToken {
    pub const LINK_PREFIX: &'static str = "sincro://entrar/";

    pub const WEB_LINK: &'static str = "https://gabrielmeurer001.github.io/Sincro/#";
    pub const INTERNET_LINK: &'static str = "sincro://internet/";

    pub fn link(&self) -> Result<String, ProtocolError> {
        Ok(self
            .encode_string()?
            .replacen("SINCRO1:", Self::LINK_PREFIX, 1)
            .replacen("SINCRO2:", Self::INTERNET_LINK, 1))
    }

    pub fn encode_string(&self) -> Result<String, ProtocolError> {
        // The tuple preserves the exact postcard layout of VPN invites from 0.3.4.
        let header = (
            self.version,
            self.group_id,
            &self.group_name,
            self.owner_id,
            self.owner_public_key,
        );
        let (prefix, data) = match self.route {
            InviteRoute::Vpn { addr, tcp_port } => {
                ("SINCRO1:", postcard::to_stdvec(&(header, addr, tcp_port)))
            }
            InviteRoute::Iroh { reference, issued } => (
                "SINCRO2:",
                postcard::to_stdvec(&(header, reference, issued)),
            ),
        };
        let raw = data.map_err(|e| ProtocolError::Codec(e.to_string()))?;
        Ok(format!("{prefix}{}", URL_SAFE_NO_PAD.encode(raw)))
    }

    pub fn decode_string(input: &str) -> Result<Self, ProtocolError> {
        let input = input.trim();
        let trimmed = input.strip_prefix(Self::WEB_LINK).unwrap_or(input);
        let (internet, b64) = if let Some(s) = trimmed
            .strip_prefix("SINCRO2:")
            .or_else(|| trimmed.strip_prefix(Self::INTERNET_LINK))
        {
            (true, s)
        } else {
            (
                false,
                trimmed
                    .strip_prefix("SINCRO1:")
                    .or_else(|| trimmed.strip_prefix(Self::LINK_PREFIX))
                    .ok_or(ProtocolError::InvalidMagic)?,
            )
        };
        if b64.len() > 2048 {
            return Err(ProtocolError::PayloadTooLarge {
                size: b64.len(),
                limit: 2048,
            });
        }
        let raw = URL_SAFE_NO_PAD
            .decode(b64)
            .map_err(|e| ProtocolError::Codec(e.to_string()))?;
        let ((version, group_id, group_name, owner_id, owner_public_key), tail) =
            postcard::take_from_bytes(&raw).map_err(|e| ProtocolError::Codec(e.to_string()))?;
        let route = if internet {
            let ((reference, issued), rest): ((Uuid, u64), _) =
                postcard::take_from_bytes(tail).map_err(|e| ProtocolError::Codec(e.to_string()))?;
            if !rest.is_empty() || reference.get_version_num() != 4 {
                return Err(ProtocolError::InvalidMagic);
            }
            InviteRoute::Iroh { reference, issued }
        } else {
            let ((addr, tcp_port), rest): ((SocketAddr, u16), _) =
                postcard::take_from_bytes(tail).map_err(|e| ProtocolError::Codec(e.to_string()))?;
            if !rest.is_empty()
                || !addr.is_ipv4()
                || addr.ip().is_unspecified()
                || addr.ip().is_multicast()
                || addr.port() == 0
            {
                return Err(ProtocolError::InvalidMagic);
            }
            InviteRoute::Vpn { addr, tcp_port }
        };
        let token = Self {
            version,
            group_id,
            group_name,
            owner_id,
            owner_public_key,
            route,
        };
        if token.version != PROTOCOL_MAJOR {
            return Err(ProtocolError::IncompatibleVersion {
                got_major: token.version,
                got_minor: 0,
                expected_major: PROTOCOL_MAJOR,
            });
        }
        if token.owner_id != PeerId::from_public_key(&token.owner_public_key) {
            return Err(ProtocolError::InvalidSignature);
        }
        validate_name(&token.group_name)?;
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn manifest_sign_verify_and_tamper_rejection() {
        let key = SigningKey::generate(&mut OsRng);
        let pub_bytes = key.verifying_key().to_bytes();
        let owner_id = PeerId::from_public_key(&pub_bytes);
        let group_id = Uuid::new_v4();
        let body = GroupManifestBody {
            schema_version: 1,
            group_id,
            group_name: "Amigos".into(),
            owner_id,
            owner_public_key: pub_bytes,
            revision: 1,
            members: vec![ApprovedMember {
                peer_id: owner_id,
                public_key: pub_bytes,
                nickname: "Gabriel".into(),
                approved_at_unix: 100,
            }],
            fixed_rooms: vec![RoomDefinition {
                room_id: Uuid::new_v4(),
                group_id,
                name: "Geral".into(),
                kind: RoomKind::Fixed,
                leader: owner_id,
                revision: 1,
            }],
            removed_rooms: BTreeMap::new(),
            updated_at_unix: 100,
        };
        let mut signed = SignedGroupManifest::sign(body, &key).unwrap();
        assert!(signed.verify().is_ok());

        signed.body.group_name = "Alterado".into();
        assert!(matches!(
            signed.verify(),
            Err(ProtocolError::InvalidSignature)
        ));
    }

    #[test]
    fn invite_roundtrip_and_tamper_rejected() {
        let key = SigningKey::generate(&mut OsRng);
        let pub_bytes = key.verifying_key().to_bytes();
        let token = InviteToken {
            version: PROTOCOL_MAJOR,
            group_id: Uuid::new_v4(),
            group_name: "Noite de Jogos".into(),
            owner_id: PeerId::from_public_key(&pub_bytes),
            owner_public_key: pub_bytes,
            route: InviteRoute::Vpn {
                addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(26, 10, 20, 30)), 45451),
                tcp_port: DEFAULT_TCP_FALLBACK_PORT,
            },
        };
        let encoded = token.encode_string().unwrap();
        let decoded = InviteToken::decode_string(&encoded).unwrap();
        assert_eq!(token, decoded);
        let link = token.link().unwrap();
        assert!(link.starts_with("sincro://entrar/"));
        assert_eq!(InviteToken::decode_string(&link).unwrap(), token);
        assert!(InviteToken::decode_string(&format!("{link}?extra=1")).is_err());
        assert!(InviteToken::decode_string(&format!("{link}AAAA")).is_err());

        let old = postcard::to_stdvec(&(
            token.version,
            token.group_id,
            &token.group_name,
            token.owner_id,
            token.owner_public_key,
            "26.10.20.30:45451".parse::<SocketAddr>().unwrap(),
            DEFAULT_TCP_FALLBACK_PORT,
        ))
        .unwrap();
        assert_eq!(encoded, format!("SINCRO1:{}", URL_SAFE_NO_PAD.encode(old)));
        let direct = InviteToken {
            route: InviteRoute::Iroh {
                reference: Uuid::new_v4(),
                issued: 123,
            },
            ..token
        };
        let link = direct.link().unwrap();
        assert!(link.starts_with(InviteToken::INTERNET_LINK));
        assert_eq!(InviteToken::decode_string(&link).unwrap(), direct);
        let web = format!(
            "https://gabrielmeurer001.github.io/Sincro/#{}",
            direct.encode_string().unwrap()
        );
        assert_eq!(InviteToken::decode_string(&web).unwrap(), direct);
        assert!(InviteToken::decode_string(&web.replace("github.io", "example.org")).is_err());
        assert!(InviteToken::decode_string(&link.replace("internet", "entrar")).is_err());
        assert!(InviteToken::decode_string("INVALID:abc").is_err());
        assert!(InviteToken::decode_string(&format!("SINCRO1:{}", "A".repeat(3000))).is_err());
    }

    #[test]
    fn preset_dimensions_even_and_never_upscale() {
        assert_eq!(
            VideoPreset::Padrao.fit_even_dimensions(1920, 1080),
            (1920, 1080)
        );
        assert_eq!(
            VideoPreset::Leve.fit_even_dimensions(1920, 1080),
            (1280, 720)
        );
        assert_eq!(
            VideoPreset::Padrao.fit_even_dimensions(1366, 768),
            (1366, 768)
        );
        let (w, h) = VideoPreset::Economico.fit_even_dimensions(1920, 1080);
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
        assert!(w <= 854 && h <= 480);
    }
}
