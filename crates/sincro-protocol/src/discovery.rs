use crate::{GroupId, PROTOCOL_MAJOR, PeerId, ProtocolError};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use uuid::Uuid;

pub const DISCOVERY_MAGIC: [u8; 4] = *b"SND1";
pub const DISCOVERY_PACKET_LEN: usize = 4 + 2 + 16 + 16 + 2 + 2 + 8 + 64; // 114 bytes

/// Signed UDP discovery hint. Contains NO nicknames, room names or secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryAnnouncement {
    pub group_id: GroupId,
    pub peer_id: PeerId,
    pub quic_port: u16,
    pub tcp_port: u16,
    pub timestamp_unix: u64,
}

impl DiscoveryAnnouncement {
    fn payload_bytes(&self) -> [u8; 50] {
        let mut buf = [0u8; 50];
        buf[0..4].copy_from_slice(&DISCOVERY_MAGIC);
        buf[4..6].copy_from_slice(&PROTOCOL_MAJOR.to_le_bytes());
        buf[6..22].copy_from_slice(self.group_id.as_bytes());
        buf[22..38].copy_from_slice(&self.peer_id.0);
        buf[38..40].copy_from_slice(&self.quic_port.to_le_bytes());
        buf[40..42].copy_from_slice(&self.tcp_port.to_le_bytes());
        buf[42..50].copy_from_slice(&self.timestamp_unix.to_le_bytes());
        buf
    }

    pub fn encode_signed(&self, key: &SigningKey) -> [u8; DISCOVERY_PACKET_LEN] {
        let payload = self.payload_bytes();
        let sig = key.sign(&payload);
        let mut out = [0u8; DISCOVERY_PACKET_LEN];
        out[..50].copy_from_slice(&payload);
        out[50..114].copy_from_slice(&sig.to_bytes());
        out
    }

    pub fn decode_unverified(buf: &[u8]) -> Result<(Self, [u8; 64]), ProtocolError> {
        if buf.len() != DISCOVERY_PACKET_LEN {
            return Err(ProtocolError::Truncated);
        }
        if buf[0..4] != DISCOVERY_MAGIC {
            return Err(ProtocolError::InvalidMagic);
        }
        let major = u16::from_le_bytes([buf[4], buf[5]]);
        if major != PROTOCOL_MAJOR {
            return Err(ProtocolError::IncompatibleVersion {
                got_major: major,
                got_minor: 0,
                expected_major: PROTOCOL_MAJOR,
            });
        }
        let group_bytes: [u8; 16] = buf[6..22]
            .try_into()
            .map_err(|_| ProtocolError::Truncated)?;
        let peer_bytes: [u8; 16] = buf[22..38]
            .try_into()
            .map_err(|_| ProtocolError::Truncated)?;
        let quic_port = u16::from_le_bytes([buf[38], buf[39]]);
        let tcp_port = u16::from_le_bytes([buf[40], buf[41]]);
        let timestamp_unix = u64::from_le_bytes(
            buf[42..50]
                .try_into()
                .map_err(|_| ProtocolError::Truncated)?,
        );
        let sig: [u8; 64] = buf[50..114]
            .try_into()
            .map_err(|_| ProtocolError::Truncated)?;
        Ok((
            Self {
                group_id: Uuid::from_bytes(group_bytes),
                peer_id: PeerId(peer_bytes),
                quic_port,
                tcp_port,
                timestamp_unix,
            },
            sig,
        ))
    }

    pub fn verify_with_public_key(
        &self,
        sig_bytes: &[u8; 64],
        pub_key: &[u8; 32],
    ) -> Result<(), ProtocolError> {
        if self.peer_id != PeerId::from_public_key(pub_key) {
            return Err(ProtocolError::InvalidSignature);
        }
        let vk = VerifyingKey::from_bytes(pub_key).map_err(|_| ProtocolError::InvalidSignature)?;
        let sig = Signature::from_bytes(sig_bytes);
        vk.verify(&self.payload_bytes(), &sig)
            .map_err(|_| ProtocolError::InvalidSignature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;

    #[test]
    fn discovery_sign_and_verify() {
        let key = SigningKey::generate(&mut OsRng);
        let pub_bytes = key.verifying_key().to_bytes();
        let ann = DiscoveryAnnouncement {
            group_id: Uuid::new_v4(),
            peer_id: PeerId::from_public_key(&pub_bytes),
            quic_port: 45451,
            tcp_port: 45452,
            timestamp_unix: 1_700_000_000,
        };
        let pkt = ann.encode_signed(&key);
        let (decoded, sig) = DiscoveryAnnouncement::decode_unverified(&pkt).unwrap();
        assert_eq!(decoded, ann);
        assert!(decoded.verify_with_public_key(&sig, &pub_bytes).is_ok());

        let other = SigningKey::generate(&mut OsRng);
        assert!(
            decoded
                .verify_with_public_key(&sig, &other.verifying_key().to_bytes())
                .is_err()
        );
    }
}
