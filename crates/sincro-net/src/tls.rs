use ed25519_dalek::SigningKey;
use ed25519_dalek::pkcs8::EncodePrivateKey;
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{IdleTimeout, TransportConfig};
use rcgen::{CertificateParams, DistinguishedName, KeyPair, PKCS_ED25519};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName as RustlsDn, SignatureScheme,
};
use sincro_protocol::PeerId;
use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use x509_parser::prelude::FromDer;

pub const ALPN_SINCRO: &[u8] = b"sincro/1";
const ED25519_OID: &str = "1.3.101.112";

pub struct IdentityCert {
    pub cert: CertificateDer<'static>,
    pub key: PrivatePkcs8KeyDer<'static>,
    pub public_key: [u8; 32],
    pub peer_id: PeerId,
}

impl Clone for IdentityCert {
    fn clone(&self) -> Self {
        Self {
            cert: self.cert.clone(),
            key: self.key.clone_key(),
            public_key: self.public_key,
            peer_id: self.peer_id,
        }
    }
}

/// Builds a self-signed X.509 certificate backed directly by the persistent Ed25519 `SigningKey`.
pub fn build_identity_cert(signing_key: &SigningKey) -> Result<IdentityCert, String> {
    let pkcs8 = signing_key
        .to_pkcs8_der()
        .map_err(|e| format!("to_pkcs8_der: {e}"))?;
    let key_der = PrivatePkcs8KeyDer::from(pkcs8.as_bytes().to_vec());
    let priv_der = PrivateKeyDer::Pkcs8(key_der.clone_key());
    let key_pair = KeyPair::from_der_and_sign_algo(&priv_der, &PKCS_ED25519)
        .map_err(|e| format!("rcgen KeyPair: {e}"))?;

    let public_key = signing_key.verifying_key().to_bytes();
    let peer_id = PeerId::from_public_key(&public_key);

    let mut params = CertificateParams::new(vec!["sincro.local".to_string()])
        .map_err(|e| format!("CertificateParams: {e}"))?;
    let mut dn = DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, peer_id.fingerprint());
    params.distinguished_name = dn;

    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("self_signed: {e}"))?;

    Ok(IdentityCert {
        cert: cert.der().clone(),
        key: key_der,
        public_key,
        peer_id,
    })
}

/// Extracts and validates the raw 32-byte Ed25519 public key from a DER X.509 certificate.
pub fn extract_ed25519_pubkey(cert: &CertificateDer<'_>) -> Result<[u8; 32], rustls::Error> {
    let (_, parsed) = x509_parser::certificate::X509Certificate::from_der(cert.as_ref())
        .map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadEncoding))?;
    let spki = parsed.public_key();
    if spki.algorithm.algorithm.to_id_string() != ED25519_OID {
        return Err(rustls::Error::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        ));
    }
    let raw = spki.subject_public_key.as_ref();
    let key: [u8; 32] = raw
        .try_into()
        .map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadEncoding))?;
    Ok(key)
}

/// Dynamic trust policy backed by the signed group manifest.
#[derive(Debug, Default)]
pub struct TrustStore {
    approved_keys: RwLock<BTreeSet<[u8; 32]>>,
    closure_contacts: RwLock<BTreeSet<[u8; 32]>>,
    allow_invite_applicants: RwLock<bool>,
}

impl TrustStore {
    pub fn new(
        initial_keys: impl IntoIterator<Item = [u8; 32]>,
        allow_invite_applicants: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            approved_keys: RwLock::new(initial_keys.into_iter().collect()),
            closure_contacts: RwLock::default(),
            allow_invite_applicants: RwLock::new(allow_invite_applicants),
        })
    }

    pub fn replace_approved(&self, keys: impl IntoIterator<Item = [u8; 32]>) {
        if let Ok(mut g) = self.approved_keys.write() {
            *g = keys.into_iter().collect();
        }
    }

    pub fn set_allow_invite_applicants(&self, allow: bool) {
        if let Ok(mut g) = self.allow_invite_applicants.write() {
            *g = allow;
        }
    }

    pub fn is_approved(&self, pub_key: &[u8; 32]) -> bool {
        self.approved_keys.read().is_ok_and(|g| g.contains(pub_key))
    }

    pub(crate) fn set_closure_contacts(&self, keys: Vec<[u8; 32]>) {
        if let Ok(mut contacts) = self.closure_contacts.write() {
            *contacts = keys.into_iter().collect();
        }
    }

    pub fn allows_applicant_handshake(&self) -> bool {
        self.allow_invite_applicants.read().is_ok_and(|g| *g)
    }

    pub(crate) fn allows_incoming(&self, key: &[u8; 32]) -> bool {
        self.is_approved(key)
            || self.allows_applicant_handshake()
            || self
                .closure_contacts
                .read()
                .is_ok_and(|keys| keys.contains(key))
    }

    pub(crate) fn approved_peer_key(&self, id: PeerId) -> Option<[u8; 32]> {
        self.approved_keys
            .read()
            .ok()?
            .iter()
            .find(|key| PeerId::from_public_key(key) == id)
            .copied()
    }
}

#[allow(deprecated)]
fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn build_transport_config() -> Arc<TransportConfig> {
    let mut cfg = TransportConfig::default();
    cfg.keep_alive_interval(Some(Duration::from_secs(3)));
    cfg.max_idle_timeout(Some(
        IdleTimeout::try_from(Duration::from_secs(15)).expect("idle timeout"),
    ));
    cfg.datagram_receive_buffer_size(Some(2 * 1024 * 1024));
    cfg.datagram_send_buffer_size(2 * 1024 * 1024);
    cfg.max_concurrent_bidi_streams(4u32.into());
    cfg.max_concurrent_uni_streams(2u32.into());
    Arc::new(cfg)
}

#[derive(Debug)]
struct MutualClientVerifier {
    trust: Arc<TrustStore>,
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for MutualClientVerifier {
    fn root_hint_subjects(&self) -> &[RustlsDn] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        let pub_key = extract_ed25519_pubkey(end_entity)?;
        // Former contacts may request a signed closure, never receive live broadcasts.
        if self.trust.allows_incoming(&pub_key) {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct PinnedServerVerifier {
    expected_key: Option<[u8; 32]>,
    trust: Arc<TrustStore>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let pub_key = extract_ed25519_pubkey(end_entity)?;
        if let Some(expected) = self.expected_key {
            if pub_key == expected {
                return Ok(ServerCertVerified::assertion());
            }
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        if self.trust.is_approved(&pub_key) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub fn build_rustls_server_config(
    id: &IdentityCert,
    trust: Arc<TrustStore>,
) -> Result<rustls::ServerConfig, String> {
    let provider = crypto_provider();
    let verifier = Arc::new(MutualClientVerifier {
        trust,
        provider: provider.clone(),
    });
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![id.cert.clone()],
            PrivateKeyDer::Pkcs8(id.key.clone_key()),
        )
        .map_err(|e| e.to_string())?;
    tls.alpn_protocols = vec![ALPN_SINCRO.to_vec()];
    Ok(tls)
}

pub fn build_rustls_client_config(
    id: &IdentityCert,
    trust: Arc<TrustStore>,
    expected_server_key: Option<[u8; 32]>,
) -> Result<rustls::ClientConfig, String> {
    let provider = crypto_provider();
    let verifier = Arc::new(PinnedServerVerifier {
        expected_key: expected_server_key,
        trust,
        provider: provider.clone(),
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(
            vec![id.cert.clone()],
            PrivateKeyDer::Pkcs8(id.key.clone_key()),
        )
        .map_err(|e| e.to_string())?;
    tls.alpn_protocols = vec![ALPN_SINCRO.to_vec()];
    Ok(tls)
}

pub fn build_quinn_server_config(
    id: &IdentityCert,
    trust: Arc<TrustStore>,
) -> Result<quinn::ServerConfig, String> {
    let tls = build_rustls_server_config(id, trust)?;
    let quic_tls = QuicServerConfig::try_from(tls).map_err(|e| e.to_string())?;
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(quic_tls));
    cfg.transport_config(build_transport_config());
    Ok(cfg)
}

pub fn build_quinn_client_config(
    id: &IdentityCert,
    trust: Arc<TrustStore>,
    expected_server_key: Option<[u8; 32]>,
) -> Result<quinn::ClientConfig, String> {
    let tls = build_rustls_client_config(id, trust, expected_server_key)?;
    let quic_tls = QuicClientConfig::try_from(tls).map_err(|e| e.to_string())?;
    let mut cfg = quinn::ClientConfig::new(Arc::new(quic_tls));
    cfg.transport_config(build_transport_config());
    Ok(cfg)
}
