use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sincro_protocol::{
    DEFAULT_DISCOVERY_PORT, DEFAULT_QUIC_PORT, DEFAULT_TCP_FALLBACK_PORT, PeerId,
    SignedGroupManifest, VideoPreset,
};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const SETTINGS_SCHEMA_VERSION: u16 = 1;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("O grupo mudou. Confira a lista e tente novamente.")]
    GroupChanged,
    #[error("erro de E/S em {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("arquivo corrompido em {path} (preservado sem sobrescrever): {reason}")]
    Corrupted { path: PathBuf, reason: String },
    #[error("erro de proteção criptográfica local: {0}")]
    SecretProtection(String),
}

pub trait SecretProtector {
    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>, String>;
    fn unprotect(&self, ciphertext: &[u8]) -> Result<Vec<u8>, String>;
}

/// Fallback/test protector that stores bytes tagged for non-Windows/unit tests.
pub struct PlainTestProtector;

impl SecretProtector for PlainTestProtector {
    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = b"TEST".to_vec();
        out.extend_from_slice(plaintext);
        Ok(out)
    }

    fn unprotect(&self, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        ciphertext
            .strip_prefix(b"TEST")
            .map(|s| s.to_vec())
            .ok_or_else(|| "cabeçalho de teste inválido".to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub schema_version: u16,
    pub nickname: String,
    pub language: String,
    pub default_preset: VideoPreset,
    pub selected_adapter_name: Option<String>,
    pub selected_adapter_ip: Option<String>,
    pub launch_radmin_on_start: bool,
    pub radmin_custom_path: Option<String>,
    pub discovery_port: u16,
    pub quic_port: u16,
    pub tcp_fallback_port: u16,
    pub enable_udp_discovery: bool,
    pub capture_cursor: bool,
    #[serde(default)]
    pub internet_groups: std::collections::BTreeSet<sincro_protocol::GroupId>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            nickname: "Amigo".into(),
            language: "pt-BR".into(),
            default_preset: VideoPreset::Padrao,
            selected_adapter_name: None,
            selected_adapter_ip: None,
            launch_radmin_on_start: false,
            radmin_custom_path: None,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            quic_port: DEFAULT_QUIC_PORT,
            tcp_fallback_port: DEFAULT_TCP_FALLBACK_PORT,
            enable_udp_discovery: true,
            capture_cursor: true,
            internet_groups: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StoredPeerEntry {
    pub nickname: String,
    pub quic_addr: Option<SocketAddr>,
    pub tcp_port: u16,
    pub last_seen_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StoredPeers {
    pub schema_version: u16,
    pub peers: BTreeMap<String, StoredPeerEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClosedGroup {
    pub proof: SignedGroupManifest,
    pub contacts: Vec<[u8; 32]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IdentityDiskRecord {
    version: u16,
    public_key: [u8; 32],
    protected_secret_key: Vec<u8>,
}

pub struct DataStore {
    root: PathBuf,
}

impl DataStore {
    pub fn new(root: PathBuf) -> Result<Self, StorageError> {
        fs::create_dir_all(&root).map_err(|source| StorageError::Io {
            path: root.clone(),
            source,
        })?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub fn identity_path(&self) -> PathBuf {
        self.root.join("identity.bin")
    }

    pub fn group_path(&self) -> PathBuf {
        self.root.join("group.json")
    }

    pub fn peers_path(&self) -> PathBuf {
        self.root.join("peers.json")
    }

    pub fn load_settings(&self) -> Result<Option<AppSettings>, StorageError> {
        load_json_checked(&self.settings_path())
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), StorageError> {
        save_json_atomic(&self.settings_path(), settings)
    }

    pub fn load_group(&self) -> Result<Option<SignedGroupManifest>, StorageError> {
        let maybe: Option<SignedGroupManifest> = load_json_checked(&self.group_path())?;
        if let Some(ref m) = maybe {
            m.verify().map_err(|e| StorageError::Corrupted {
                path: self.group_path(),
                reason: format!("assinatura do manifesto inválida: {e}"),
            })?;
        }
        Ok(maybe)
    }

    fn saved_path(&self, id: uuid::Uuid) -> PathBuf {
        self.root.join(format!("group-{id}.json"))
    }

    pub fn delete_saved(&self, group: &SignedGroupManifest) -> Result<(), StorageError> {
        let path = self.saved_path(group.body.group_id);
        if load_json_checked(&path)?.as_ref() != Some(group) {
            return Err(StorageError::GroupChanged);
        }
        fs::remove_file(&path).map_err(|source| StorageError::Io { path, source })
    }

    pub fn record_closure(
        &self,
        group: &SignedGroupManifest,
        proof: SignedGroupManifest,
        active: bool,
    ) -> Result<ClosedGroup, StorageError> {
        let path = if active {
            self.group_path()
        } else {
            self.saved_path(group.body.group_id)
        };
        if !proof.closes(group) || load_json_checked(&path)?.as_ref() != Some(group) {
            return Err(StorageError::GroupChanged);
        }
        let closed = ClosedGroup {
            proof,
            contacts: group.body.members.iter().map(|m| m.public_key).collect(),
        };
        // Persist the signed decision first so a crash cannot reopen the old copy.
        save_json_atomic(&self.closure_path(group), &closed)?;
        if let Err(err) = fs::remove_file(&path) {
            tracing::warn!("Grupo encerrado, mas a cópia anterior não pôde ser removida: {err}");
        }
        Ok(closed)
    }

    fn closure_path(&self, group: &SignedGroupManifest) -> PathBuf {
        self.root.join(format!(
            "closed-{}-{}.json",
            group.body.group_id, group.body.owner_id
        ))
    }

    pub fn closed_groups(&self) -> Result<Vec<ClosedGroup>, StorageError> {
        let io = |source| StorageError::Io {
            path: self.root.clone(),
            source,
        };
        let mut closed = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(io)? {
            let path = entry.map_err(io)?.path();
            if path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with("closed-") && s.ends_with(".json"))
                && let Some(record) = load_json_checked::<ClosedGroup>(&path)?
                && path == self.closure_path(&record.proof)
                && record.proof.is_closed()
                && record.proof.verify().is_ok()
                && record.contacts.len() <= sincro_protocol::MAX_GROUP_MEMBERS
            {
                closed.push(record);
            }
        }
        Ok(closed)
    }

    // group.json is the active group, including installations from 0.1.0.
    pub fn park_group(&self, manifest: &SignedGroupManifest) -> Result<(), StorageError> {
        let path = self.saved_path(manifest.body.group_id);
        self.save_group(manifest)?;
        fs::rename(self.group_path(), &path).map_err(|source| StorageError::Io { path, source })
    }

    pub fn saved_groups(&self, local: PeerId) -> Result<Vec<SignedGroupManifest>, StorageError> {
        let io = |source| StorageError::Io {
            path: self.root.clone(),
            source,
        };
        let mut groups = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(io)? {
            let path = entry.map_err(io)?.path();
            if path.extension().is_none_or(|e| e != "json")
                || !path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with("group-"))
            {
                continue;
            }
            if let Ok(Some(m)) = load_json_checked::<SignedGroupManifest>(&path)
                && path == self.saved_path(m.body.group_id)
                && m.verify().is_ok()
                && m.is_member_approved(local)
                && !self.closure_path(&m).try_exists().map_err(io)?
            {
                groups.push(m);
            }
        }
        groups.sort_by(|a, b| a.body.group_name.cmp(&b.body.group_name));
        Ok(groups)
    }

    pub fn activate_saved(&self, id: uuid::Uuid) -> Result<(), StorageError> {
        let path = self.group_path();
        if path.try_exists().map_err(|source| StorageError::Io {
            path: path.clone(),
            source,
        })? {
            return Err(StorageError::Corrupted {
                path,
                reason: "Já existe um grupo ativo no disco".into(),
            });
        }
        fs::rename(self.saved_path(id), &path).map_err(|source| StorageError::Io { path, source })
    }

    pub fn save_group(&self, manifest: &SignedGroupManifest) -> Result<(), StorageError> {
        save_json_atomic(&self.group_path(), manifest)
    }

    pub fn load_peers(&self) -> Result<StoredPeers, StorageError> {
        Ok(
            load_json_checked(&self.peers_path())?.unwrap_or_else(|| StoredPeers {
                schema_version: 1,
                peers: BTreeMap::new(),
            }),
        )
    }

    pub fn save_peers(&self, peers: &StoredPeers) -> Result<(), StorageError> {
        save_json_atomic(&self.peers_path(), peers)
    }

    pub fn load_or_create_identity(
        &self,
        protector: &dyn SecretProtector,
    ) -> Result<SigningKey, StorageError> {
        let path = self.identity_path();
        if path.exists() {
            let bytes = fs::read(&path).map_err(|source| StorageError::Io {
                path: path.clone(),
                source,
            })?;
            let rec: IdentityDiskRecord =
                serde_json::from_slice(&bytes).map_err(|e| StorageError::Corrupted {
                    path: path.clone(),
                    reason: e.to_string(),
                })?;
            let raw_secret = protector
                .unprotect(&rec.protected_secret_key)
                .map_err(StorageError::SecretProtection)?;
            let arr: [u8; 32] = raw_secret.try_into().map_err(|_| StorageError::Corrupted {
                path: path.clone(),
                reason: "chave privada com tamanho inválido".into(),
            })?;
            let key = SigningKey::from_bytes(&arr);
            if key.verifying_key().to_bytes() != rec.public_key {
                return Err(StorageError::Corrupted {
                    path,
                    reason: "chave pública não corresponde à chave privada".into(),
                });
            }
            return Ok(key);
        }

        let key = SigningKey::generate(&mut OsRng);
        let protected = protector
            .protect(&key.to_bytes())
            .map_err(StorageError::SecretProtection)?;
        let rec = IdentityDiskRecord {
            version: 1,
            public_key: key.verifying_key().to_bytes(),
            protected_secret_key: protected,
        };
        let bytes = serde_json::to_vec_pretty(&rec).map_err(|e| StorageError::Corrupted {
            path: path.clone(),
            reason: e.to_string(),
        })?;
        write_atomic_with_backup(&path, &bytes)?;
        Ok(key)
    }
}

fn load_json_checked<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, StorageError> {
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(path).map_err(|source| StorageError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| StorageError::Corrupted {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })
}

fn save_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), StorageError> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| StorageError::Corrupted {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })?;
    write_atomic_with_backup(path, &bytes)
}

/// Atomic file replacement with `.bak` preservation.
pub fn write_atomic_with_backup(path: &Path, data: &[u8]) -> Result<(), StorageError> {
    let tmp = path.with_extension("tmp");
    let bak = path.with_extension("bak");

    {
        let mut f = File::create(&tmp).map_err(|source| StorageError::Io {
            path: tmp.clone(),
            source,
        })?;
        f.write_all(data).map_err(|source| StorageError::Io {
            path: tmp.clone(),
            source,
        })?;
        f.sync_all().map_err(|source| StorageError::Io {
            path: tmp.clone(),
            source,
        })?;
    }

    if path.exists() {
        let _ = fs::copy(path, &bak);
    }
    fs::rename(&tmp, path).map_err(|source| StorageError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_peer_survives_reopening_legacy_empty_cache() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let store = DataStore::new(dir.clone()).unwrap();
        fs::write(store.peers_path(), r#"{"schema_version":1,"peers":{}}"#).unwrap();
        let mut cache = store.load_peers().unwrap();
        let id = PeerId([7; 16]).fingerprint();
        let addr = "26.1.2.3:45451".parse().unwrap();
        cache.peers.insert(
            id.clone(),
            StoredPeerEntry {
                quic_addr: Some(addr),
                tcp_port: 45452,
                ..Default::default()
            },
        );
        store.save_peers(&cache).unwrap();
        let restored = store.load_peers().unwrap();
        assert_eq!(restored.peers[&id].quic_addr, Some(addr));
        assert_eq!(restored.peers[&id].tcp_port, 45452);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn switch_groups_keeps_legacy_manifest_and_only_one_active() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let store = DataStore::new(dir.clone()).unwrap();
        let key = store.load_or_create_identity(&PlainTestProtector).unwrap();
        let mut core = crate::CoreState::new(key.verifying_key().to_bytes(), "Teste".into());
        let first = core.create_new_group("A", &key, 1).unwrap();
        store.save_group(&first).unwrap();
        store
            .park_group(&store.load_group().unwrap().unwrap())
            .unwrap();
        let second = core.create_new_group("B", &key, 2).unwrap();
        store.park_group(&second).unwrap();
        assert!(store.load_group().unwrap().is_none());
        assert_eq!(store.saved_groups(core.local_peer_id).unwrap().len(), 2);
        store.activate_saved(first.body.group_id).unwrap();
        assert!(store.activate_saved(second.body.group_id).is_err());
        assert_eq!(
            store.load_group().unwrap().unwrap().body.group_id,
            first.body.group_id
        );
        assert_eq!(
            store.saved_groups(core.local_peer_id).unwrap()[0]
                .body
                .group_id,
            second.body.group_id
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_settings_keep_vpn_until_each_group_opts_in() {
        let mut old = serde_json::to_value(AppSettings::default()).unwrap();
        old.as_object_mut().unwrap().remove("internet_groups");
        let mut settings: AppSettings = serde_json::from_value(old).unwrap();
        assert!(settings.internet_groups.is_empty());
        let group = sincro_protocol::GroupId::new_v4();
        settings.internet_groups.insert(group);
        let restored: AppSettings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert!(restored.internet_groups.contains(&group));
        assert!(
            !restored
                .internet_groups
                .contains(&sincro_protocol::GroupId::new_v4())
        );
    }

    #[test]
    fn atomic_storage_and_corruption_detection() {
        let dir = std::env::temp_dir().join(format!("sincro-test-{}", uuid::Uuid::new_v4()));
        let store = DataStore::new(dir.clone()).unwrap();

        let key1 = store.load_or_create_identity(&PlainTestProtector).unwrap();
        let key2 = store.load_or_create_identity(&PlainTestProtector).unwrap();
        assert_eq!(
            key1.verifying_key().to_bytes(),
            key2.verifying_key().to_bytes()
        );

        let settings = AppSettings {
            nickname: "Gabriel".into(),
            ..AppSettings::default()
        };
        store.save_settings(&settings).unwrap();
        assert_eq!(store.load_settings().unwrap().unwrap().nickname, "Gabriel");

        // Corrupt settings.json and ensure it reports Corrupted without silently overwriting.
        fs::write(store.settings_path(), b"{broken json").unwrap();
        assert!(matches!(
            store.load_settings(),
            Err(StorageError::Corrupted { .. })
        ));
        let _ = fs::remove_dir_all(dir);
    }
}
