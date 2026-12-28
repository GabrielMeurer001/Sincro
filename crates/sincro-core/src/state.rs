use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use sincro_protocol::{
    ApprovedMember, GroupId, GroupManifestBody, MAX_FIXED_ROOMS, MAX_GROUP_MEMBERS, MAX_TEMP_ROOMS,
    MAX_VIEWERS_PER_PUBLISHER, PeerId, ProtocolError, RoomDefinition, RoomId, RoomKind, SessionId,
    SignedGroupManifest, StreamId, StreamInfo, VideoPreset, validate_name,
};
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use thiserror::Error;
use uuid::Uuid;

pub const HEARTBEAT_INTERVAL_MS: u64 = 3_000;
pub const PEER_SUSPECT_MS: u64 = 9_000;
pub const PEER_OFFLINE_MS: u64 = 15_000;
pub const TEMP_ROOM_EMPTY_GRACE_MS: u64 = 15_000;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("grupo não configurado")]
    NoGroup,
    #[error("somente o proprietário do grupo pode realizar esta ação")]
    OwnerRequired,
    #[error("par não autorizado no grupo")]
    UnauthorizedPeer,
    #[error("sala não encontrada")]
    RoomNotFound,
    #[error("usuário não está nesta sala")]
    NotInRoom,
    #[error("transmissão não encontrada")]
    StreamNotFound,
    #[error("transição de estado inválida: {0}")]
    InvalidTransition(&'static str),
    #[error("limite atingido: {0}")]
    LimitReached(&'static str),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppPhase {
    Booting,
    SetupRequired,
    Ready,
    Closing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerStatus {
    Unknown,
    PendingTrust,
    Authenticating,
    Online,
    Suspect,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharePhase {
    Idle,
    Selecting,
    Starting,
    Streaming(StreamInfo),
    Stopping,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewPhase {
    Idle,
    Subscribing(StreamId),
    Buffering(StreamId),
    Playing(StreamId),
    Ended(String),
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct PeerRuntime {
    pub peer_id: PeerId,
    pub nickname: String,
    pub status: PeerStatus,
    pub endpoint: Option<SocketAddr>,
    pub tcp_port: u16,
    pub rtt_ms: Option<u32>,
    pub last_heartbeat_ms: u64,
    pub active_room: Option<RoomId>,
    pub session_id: Option<SessionId>,
    pub publishing: Option<StreamInfo>,
}

#[derive(Debug, Clone)]
pub struct TempRoomRuntime {
    pub definition: RoomDefinition,
    pub participants: BTreeSet<PeerId>,
    pub empty_since_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct PendingApplicant {
    pub peer_id: PeerId,
    pub public_key: [u8; 32],
    pub nickname: String,
    pub requested_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct ManifestUpdateResult {
    pub updated: bool,
    pub revoked_peers: Vec<PeerId>,
}

#[derive(Debug, Clone)]
pub struct RoomClosedEvent {
    pub room_id: RoomId,
    pub room_name: String,
    pub reason: String,
}

pub struct CoreState {
    pub phase: AppPhase,
    pub local_peer_id: PeerId,
    pub local_public_key: [u8; 32],
    pub local_nickname: String,
    pub local_session_id: SessionId,
    pub manifest: Option<SignedGroupManifest>,
    pub peers: BTreeMap<PeerId, PeerRuntime>,
    pub pending_applicants: BTreeMap<PeerId, PendingApplicant>,
    pub temp_rooms: BTreeMap<RoomId, TempRoomRuntime>,
    pub active_room: Option<RoomId>,
    pub share_phase: SharePhase,
    pub view_phase: ViewPhase,
    pub local_subscribers: BTreeSet<PeerId>,
    pub config_epoch: u32,
}

impl CoreState {
    pub fn new(local_public_key: [u8; 32], nickname: String) -> Self {
        let local_peer_id = PeerId::from_public_key(&local_public_key);
        Self {
            phase: AppPhase::Booting,
            local_peer_id,
            local_public_key,
            local_nickname: nickname,
            local_session_id: Uuid::new_v4(),
            manifest: None,
            peers: BTreeMap::new(),
            pending_applicants: BTreeMap::new(),
            temp_rooms: BTreeMap::new(),
            active_room: None,
            share_phase: SharePhase::Idle,
            view_phase: ViewPhase::Idle,
            local_subscribers: BTreeSet::new(),
            config_epoch: 1,
        }
    }

    pub fn is_owner(&self) -> bool {
        self.manifest
            .as_ref()
            .is_some_and(|m| m.body.owner_id == self.local_peer_id)
    }

    pub fn group_id(&self) -> Option<GroupId> {
        self.manifest.as_ref().map(|m| m.body.group_id)
    }

    pub fn create_new_group(
        &mut self,
        group_name: &str,
        owner_key: &SigningKey,
        now_unix: u64,
    ) -> Result<SignedGroupManifest, CoreError> {
        let group_name = validate_name(group_name)?;
        let nickname = validate_name(&self.local_nickname)?;
        let group_id = Uuid::new_v4();
        let default_rooms = ["Geral", "Jogos", "Desenvolvimento"]
            .into_iter()
            .map(|name| RoomDefinition {
                room_id: Uuid::new_v4(),
                group_id,
                name: name.to_string(),
                kind: RoomKind::Fixed,
                leader: self.local_peer_id,
                revision: 1,
            })
            .collect();

        let body = GroupManifestBody {
            schema_version: 1,
            group_id,
            group_name,
            owner_id: self.local_peer_id,
            owner_public_key: self.local_public_key,
            revision: 1,
            members: vec![ApprovedMember {
                peer_id: self.local_peer_id,
                public_key: self.local_public_key,
                nickname,
                approved_at_unix: now_unix,
            }],
            fixed_rooms: default_rooms,
            removed_rooms: BTreeMap::new(),
            updated_at_unix: now_unix,
        };
        let signed = SignedGroupManifest::sign(body, owner_key)?;
        self.manifest = Some(signed.clone());
        self.phase = AppPhase::Ready;
        Ok(signed)
    }

    pub fn apply_manifest(
        &mut self,
        incoming: SignedGroupManifest,
    ) -> Result<ManifestUpdateResult, CoreError> {
        incoming.verify()?;
        if let Some(current) = &self.manifest {
            if incoming.body.group_id != current.body.group_id {
                return Err(CoreError::UnauthorizedPeer);
            }
            if incoming.body.owner_public_key != current.body.owner_public_key {
                return Err(CoreError::UnauthorizedPeer);
            }
            if incoming.body.revision <= current.body.revision {
                return Ok(ManifestUpdateResult {
                    updated: false,
                    revoked_peers: Vec::new(),
                });
            }
        }

        let old_members: BTreeSet<PeerId> = self
            .manifest
            .as_ref()
            .map(|m| m.body.members.iter().map(|u| u.peer_id).collect())
            .unwrap_or_default();
        let new_members: BTreeSet<PeerId> =
            incoming.body.members.iter().map(|u| u.peer_id).collect();
        let revoked_peers: Vec<PeerId> = old_members.difference(&new_members).copied().collect();

        for &revoked in &revoked_peers {
            self.peers.remove(&revoked);
            self.local_subscribers.remove(&revoked);
        }

        // If the local node itself was revoked, stop local sharing and viewing immediately.
        if !new_members.contains(&self.local_peer_id) {
            self.force_stop_share_and_view("Acesso revogado pelo proprietário do grupo");
            self.active_room = None;
        }

        // If our active fixed room was removed by tombstone, leave it cleanly.
        if let Some(active) = self.active_room
            && incoming.body.removed_rooms.contains_key(&active)
        {
            self.force_stop_share_and_view("Sala removida pelo proprietário");
            self.active_room = None;
        }

        // Sync known peer entries for approved members.
        for member in &incoming.body.members {
            if member.peer_id == self.local_peer_id {
                continue;
            }
            self.peers
                .entry(member.peer_id)
                .and_modify(|p| p.nickname = member.nickname.clone())
                .or_insert_with(|| PeerRuntime {
                    peer_id: member.peer_id,
                    nickname: member.nickname.clone(),
                    status: PeerStatus::Offline,
                    endpoint: None,
                    tcp_port: sincro_protocol::DEFAULT_TCP_FALLBACK_PORT,
                    rtt_ms: None,
                    last_heartbeat_ms: 0,
                    active_room: None,
                    session_id: None,
                    publishing: None,
                });
            self.pending_applicants.remove(&member.peer_id);
        }

        self.temp_rooms
            .retain(|_, t| incoming.is_member_approved(t.definition.leader));
        if self.active_room.is_some_and(|id| {
            !self.temp_rooms.contains_key(&id)
                && !incoming.body.fixed_rooms.iter().any(|r| r.room_id == id)
        }) {
            self.active_room = None;
            self.force_stop_share_and_view("Sala encerrada");
        }
        self.manifest = Some(incoming);
        if self.phase == AppPhase::SetupRequired {
            self.phase = AppPhase::Ready;
        }
        Ok(ManifestUpdateResult {
            updated: true,
            revoked_peers,
        })
    }

    pub fn record_applicant(
        &mut self,
        peer_id: PeerId,
        public_key: [u8; 32],
        nickname: String,
        now_ms: u64,
    ) -> Result<(), CoreError> {
        if !self.is_owner() {
            return Err(CoreError::OwnerRequired);
        }
        if peer_id != PeerId::from_public_key(&public_key) {
            return Err(CoreError::UnauthorizedPeer);
        }
        let nickname = validate_name(&nickname)?;
        if self.pending_applicants.len() >= 16 && !self.pending_applicants.contains_key(&peer_id) {
            return Err(CoreError::LimitReached("pedidos pendentes de aprovação"));
        }
        self.pending_applicants.insert(
            peer_id,
            PendingApplicant {
                peer_id,
                public_key,
                nickname,
                requested_at_ms: now_ms,
            },
        );
        Ok(())
    }

    pub fn approve_member(
        &mut self,
        peer_id: PeerId,
        public_key: [u8; 32],
        nickname: &str,
        owner_key: &SigningKey,
        now_unix: u64,
    ) -> Result<SignedGroupManifest, CoreError> {
        if !self.is_owner() {
            return Err(CoreError::OwnerRequired);
        }
        let nickname = validate_name(nickname)?;
        let mut body = self
            .manifest
            .as_ref()
            .ok_or(CoreError::NoGroup)?
            .body
            .clone();
        if let Some(existing) = body.members.iter_mut().find(|m| m.peer_id == peer_id) {
            existing.nickname = nickname;
            existing.public_key = public_key;
        } else {
            if body.members.len() >= MAX_GROUP_MEMBERS {
                return Err(CoreError::LimitReached("máximo de 5 membros no grupo"));
            }
            body.members.push(ApprovedMember {
                peer_id,
                public_key,
                nickname,
                approved_at_unix: now_unix,
            });
        }
        body.revision += 1;
        body.updated_at_unix = now_unix;
        let signed = SignedGroupManifest::sign(body, owner_key)?;
        self.apply_manifest(signed.clone())?;
        Ok(signed)
    }

    pub fn revoke_member(
        &mut self,
        peer_id: PeerId,
        owner_key: &SigningKey,
        now_unix: u64,
    ) -> Result<SignedGroupManifest, CoreError> {
        if !self.is_owner() {
            return Err(CoreError::OwnerRequired);
        }
        if peer_id == self.local_peer_id {
            return Err(CoreError::InvalidTransition(
                "proprietário não pode revogar a si mesmo",
            ));
        }
        let mut body = self
            .manifest
            .as_ref()
            .ok_or(CoreError::NoGroup)?
            .body
            .clone();
        body.members.retain(|m| m.peer_id != peer_id);
        for room in &mut body.fixed_rooms {
            if room.leader == peer_id {
                room.leader = body.owner_id;
                room.revision = body.revision + 1;
            }
        }
        body.revision += 1;
        body.updated_at_unix = now_unix;
        let signed = SignedGroupManifest::sign(body, owner_key)?;
        self.apply_manifest(signed.clone())?;
        Ok(signed)
    }

    pub fn create_fixed_room(
        &mut self,
        name: &str,
        owner_key: &SigningKey,
        now_unix: u64,
    ) -> Result<(RoomDefinition, SignedGroupManifest), CoreError> {
        if !self.is_owner() {
            return Err(CoreError::OwnerRequired);
        }
        let name = validate_name(name)?;
        let mut body = self
            .manifest
            .as_ref()
            .ok_or(CoreError::NoGroup)?
            .body
            .clone();
        if body.fixed_rooms.len() >= MAX_FIXED_ROOMS {
            return Err(CoreError::LimitReached("máximo de 32 salas fixas"));
        }
        let next_rev = body.revision + 1;
        let room = RoomDefinition {
            room_id: Uuid::new_v4(),
            group_id: body.group_id,
            name,
            kind: RoomKind::Fixed,
            leader: self.local_peer_id,
            revision: next_rev,
        };
        body.fixed_rooms.push(room.clone());
        body.revision = next_rev;
        body.updated_at_unix = now_unix;
        let signed = SignedGroupManifest::sign(body, owner_key)?;
        self.apply_manifest(signed.clone())?;
        Ok((room, signed))
    }

    pub fn rename_fixed_room(
        &mut self,
        room_id: RoomId,
        new_name: &str,
        owner_key: &SigningKey,
        now_unix: u64,
    ) -> Result<SignedGroupManifest, CoreError> {
        if !self.is_owner() {
            return Err(CoreError::OwnerRequired);
        }
        let new_name = validate_name(new_name)?;
        let mut body = self
            .manifest
            .as_ref()
            .ok_or(CoreError::NoGroup)?
            .body
            .clone();
        let next_rev = body.revision + 1;
        let room = body
            .fixed_rooms
            .iter_mut()
            .find(|r| r.room_id == room_id)
            .ok_or(CoreError::RoomNotFound)?;
        room.name = new_name;
        room.revision = next_rev;
        body.revision = next_rev;
        body.updated_at_unix = now_unix;
        let signed = SignedGroupManifest::sign(body, owner_key)?;
        self.apply_manifest(signed.clone())?;
        Ok(signed)
    }

    pub fn delete_fixed_room(
        &mut self,
        room_id: RoomId,
        owner_key: &SigningKey,
        now_unix: u64,
    ) -> Result<SignedGroupManifest, CoreError> {
        if !self.is_owner() {
            return Err(CoreError::OwnerRequired);
        }
        let mut body = self
            .manifest
            .as_ref()
            .ok_or(CoreError::NoGroup)?
            .body
            .clone();
        let before = body.fixed_rooms.len();
        body.fixed_rooms.retain(|r| r.room_id != room_id);
        if body.fixed_rooms.len() == before {
            return Err(CoreError::RoomNotFound);
        }
        let next_rev = body.revision + 1;
        body.removed_rooms.insert(room_id, next_rev);
        body.revision = next_rev;
        body.updated_at_unix = now_unix;
        let signed = SignedGroupManifest::sign(body, owner_key)?;
        self.apply_manifest(signed.clone())?;
        Ok(signed)
    }

    pub fn create_temp_room(
        &mut self,
        name: &str,
        now_ms: u64,
    ) -> Result<RoomDefinition, CoreError> {
        let group_id = self.group_id().ok_or(CoreError::NoGroup)?;
        let name = validate_name(name)?;
        if self.temp_rooms.len() >= MAX_TEMP_ROOMS {
            return Err(CoreError::LimitReached("máximo de 16 salas temporárias"));
        }
        let def = RoomDefinition {
            room_id: Uuid::new_v4(),
            group_id,
            name,
            kind: RoomKind::Temporary,
            leader: self.local_peer_id,
            revision: 1,
        };
        let mut participants = BTreeSet::new();
        participants.insert(self.local_peer_id);
        self.temp_rooms.insert(
            def.room_id,
            TempRoomRuntime {
                definition: def.clone(),
                participants,
                empty_since_ms: None,
            },
        );
        let _ = self.join_room(def.room_id, now_ms);
        Ok(def)
    }

    pub fn register_remote_temp_room(
        &mut self,
        room: RoomDefinition,
        now_ms: u64,
    ) -> Result<(), CoreError> {
        let manifest = self.manifest.as_ref().ok_or(CoreError::NoGroup)?;
        if room.group_id != manifest.body.group_id || room.kind != RoomKind::Temporary {
            return Err(CoreError::UnauthorizedPeer);
        }
        if !manifest.is_member_approved(room.leader) {
            return Err(CoreError::UnauthorizedPeer);
        }
        if manifest
            .body
            .fixed_rooms
            .iter()
            .any(|r| r.room_id == room.room_id)
            || room.revision == u64::MAX
        {
            return Err(CoreError::UnauthorizedPeer);
        }
        validate_name(&room.name)?;
        if self.temp_rooms.len() >= MAX_TEMP_ROOMS && !self.temp_rooms.contains_key(&room.room_id) {
            return Err(CoreError::LimitReached("máximo de 16 salas temporárias"));
        }
        self.temp_rooms.entry(room.room_id).or_insert_with(|| {
            let mut participants = BTreeSet::new();
            participants.insert(room.leader);
            TempRoomRuntime {
                definition: room,
                participants,
                empty_since_ms: Some(now_ms),
            }
        });
        Ok(())
    }

    pub fn room(&self, id: RoomId) -> Option<&RoomDefinition> {
        self.manifest
            .as_ref()?
            .body
            .fixed_rooms
            .iter()
            .find(|r| r.room_id == id)
            .or_else(|| self.temp_rooms.get(&id).map(|r| &r.definition))
    }

    pub fn present(&self, id: PeerId, room: RoomId) -> bool {
        self.manifest
            .as_ref()
            .is_some_and(|m| m.is_member_approved(id))
            && if id == self.local_peer_id {
                self.active_room == Some(room)
            } else {
                self.peers
                    .get(&id)
                    .is_some_and(|p| p.status == PeerStatus::Online && p.active_room == Some(room))
            }
    }

    pub fn can_stop(&self, from: PeerId, id: RoomId, revision: u64, stream: StreamId) -> bool {
        self.room(id)
            .is_some_and(|r| r.leader == from && r.revision == revision)
            && self.present(from, id)
            && self.active_room == Some(id)
            && self
                .active_local_stream()
                .is_some_and(|s| s.room_id == id && s.stream_id == stream)
    }

    pub fn transfer_leader(
        &mut self,
        from: PeerId,
        id: RoomId,
        revision: u64,
        next: PeerId,
        key: &SigningKey,
        now: u64,
    ) -> Result<Option<SignedGroupManifest>, CoreError> {
        let room = self.room(id).ok_or(CoreError::RoomNotFound)?;
        if room.leader != from
            || room.revision != revision
            || from == next
            || !self.present(from, id)
            || !self.present(next, id)
        {
            return Err(CoreError::UnauthorizedPeer);
        }
        if let Some(temp) = self.temp_rooms.get_mut(&id) {
            temp.definition.revision =
                revision.checked_add(1).ok_or(CoreError::UnauthorizedPeer)?;
            temp.definition.leader = next;
            return Ok(None);
        }
        if !self.is_owner() {
            return Err(CoreError::OwnerRequired);
        }
        let mut body = self
            .manifest
            .as_ref()
            .ok_or(CoreError::NoGroup)?
            .body
            .clone();
        let room = body
            .fixed_rooms
            .iter_mut()
            .find(|r| r.room_id == id)
            .ok_or(CoreError::RoomNotFound)?;
        body.revision += 1;
        room.leader = next;
        room.revision = body.revision;
        body.updated_at_unix = now;
        let signed = SignedGroupManifest::sign(body, key)?;
        self.apply_manifest(signed.clone())?;
        Ok(Some(signed))
    }

    pub fn room_exists(&self, room_id: RoomId) -> bool {
        self.manifest
            .as_ref()
            .is_some_and(|m| m.body.fixed_rooms.iter().any(|r| r.room_id == room_id))
            || self.temp_rooms.contains_key(&room_id)
    }

    /// Joins a room. IMPORTANT: Joining NEVER initiates screen capture!
    pub fn join_room(
        &mut self,
        room_id: RoomId,
        now_ms: u64,
    ) -> Result<Option<RoomClosedEvent>, CoreError> {
        if !self.room_exists(room_id) {
            return Err(CoreError::RoomNotFound);
        }
        let closed = if self.active_room != Some(room_id) {
            self.leave_room(now_ms)
        } else {
            None
        };
        self.active_room = Some(room_id);
        if let Some(tr) = self.temp_rooms.get_mut(&room_id) {
            tr.participants.insert(self.local_peer_id);
            tr.empty_since_ms = None;
        }
        Ok(closed)
    }

    /// Leaves the active room, stopping any active share or viewer playback.
    /// In P0, if the local user is the coordinator of a temp room, that room closes.
    pub fn leave_room(&mut self, now_ms: u64) -> Option<RoomClosedEvent> {
        let prev = self.active_room.take()?;
        self.force_stop_share_and_view("Saiu da sala");

        if let Some(tr) = self.temp_rooms.get_mut(&prev) {
            tr.participants.remove(&self.local_peer_id);
            if tr.definition.leader == self.local_peer_id {
                let name = tr.definition.name.clone();
                self.temp_rooms.remove(&prev);
                return Some(RoomClosedEvent {
                    room_id: prev,
                    room_name: name,
                    reason: "Coordenador saiu da sala temporária".into(),
                });
            }
            if tr.participants.is_empty() {
                tr.empty_since_ms = Some(now_ms);
            }
        }
        None
    }

    pub fn close_temp_room(&mut self, room_id: RoomId, reason: &str) {
        self.temp_rooms.remove(&room_id);
        if self.active_room == Some(room_id) {
            self.active_room = None;
            self.force_stop_share_and_view(reason);
        }
    }

    pub fn set_peer_online(
        &mut self,
        peer_id: PeerId,
        nickname: String,
        endpoint: Option<SocketAddr>,
        tcp_port: u16,
        session_id: SessionId,
        now_ms: u64,
    ) -> Result<(), CoreError> {
        let manifest = self.manifest.as_ref().ok_or(CoreError::NoGroup)?;
        if !manifest.is_member_approved(peer_id) {
            return Err(CoreError::UnauthorizedPeer);
        }
        let entry = self.peers.entry(peer_id).or_insert_with(|| PeerRuntime {
            peer_id,
            nickname: nickname.clone(),
            status: PeerStatus::Online,
            endpoint,
            tcp_port,
            rtt_ms: None,
            last_heartbeat_ms: now_ms,
            active_room: None,
            session_id: Some(session_id),
            publishing: None,
        });
        entry.nickname = nickname;
        entry.status = PeerStatus::Online;
        if endpoint.is_some() {
            entry.endpoint = endpoint;
        }
        entry.tcp_port = tcp_port;
        entry.last_heartbeat_ms = now_ms;
        entry.session_id = Some(session_id);
        Ok(())
    }

    pub fn record_peer_heartbeat(&mut self, peer_id: PeerId, rtt_ms: Option<u32>, now_ms: u64) {
        if let Some(peer) = self.peers.get_mut(&peer_id) {
            peer.status = PeerStatus::Online;
            peer.last_heartbeat_ms = now_ms;
            if let Some(r) = rtt_ms {
                peer.rtt_ms = Some(r);
            }
        }
    }

    pub fn set_peer_room(
        &mut self,
        peer_id: PeerId,
        room_id: Option<RoomId>,
        now_ms: u64,
    ) -> Option<RoomClosedEvent> {
        let prev_room = self.peers.get(&peer_id).and_then(|p| p.active_room);
        if prev_room == room_id {
            return None;
        }
        if let Some(peer) = self.peers.get_mut(&peer_id) {
            peer.active_room = room_id;
            if prev_room != room_id {
                peer.publishing = None;
            }
        }
        if prev_room != room_id {
            self.local_subscribers.remove(&peer_id);
        }

        let mut closed = None;
        if let Some(old_id) = prev_room
            && let Some(tr) = self.temp_rooms.get_mut(&old_id)
        {
            tr.participants.remove(&peer_id);
            if tr.definition.leader == peer_id {
                let name = tr.definition.name.clone();
                self.temp_rooms.remove(&old_id);
                if self.active_room == Some(old_id) {
                    self.active_room = None;
                    self.force_stop_share_and_view("Coordenador saiu da sala temporária");
                }
                closed = Some(RoomClosedEvent {
                    room_id: old_id,
                    room_name: name,
                    reason: "Coordenador saiu da sala temporária".into(),
                });
            } else if tr.participants.is_empty() {
                tr.empty_since_ms = Some(now_ms);
            }
        }
        if let Some(new_id) = room_id
            && let Some(tr) = self.temp_rooms.get_mut(&new_id)
        {
            tr.participants.insert(peer_id);
            tr.empty_since_ms = None;
        }
        closed
    }

    pub fn set_peer_stream(&mut self, peer_id: PeerId, stream: Option<StreamInfo>) {
        if let Some(peer) = self.peers.get_mut(&peer_id) {
            let ended_id = match (&peer.publishing, &stream) {
                (Some(old), None) => Some(old.stream_id),
                (Some(old), Some(new)) if old.stream_id != new.stream_id => Some(old.stream_id),
                _ => None,
            };
            peer.publishing = stream;
            if let Some(old_stream_id) = ended_id
                && self.currently_viewing_stream() == Some(old_stream_id)
            {
                self.view_phase = ViewPhase::Ended("Transmissão encerrada pelo emissor".into());
            }
        }
    }

    /// Periodic tick: updates peer heartbeat states (Suspect / Offline) and expires empty/orphaned temp rooms.
    pub fn tick(&mut self, now_ms: u64) -> Vec<RoomClosedEvent> {
        let mut newly_offline = Vec::new();
        for peer in self.peers.values_mut() {
            if matches!(peer.status, PeerStatus::Online | PeerStatus::Suspect) {
                let elapsed = now_ms.saturating_sub(peer.last_heartbeat_ms);
                if elapsed >= PEER_OFFLINE_MS {
                    peer.status = PeerStatus::Offline;
                    peer.active_room = None;
                    peer.publishing = None;
                    newly_offline.push(peer.peer_id);
                } else if elapsed >= PEER_SUSPECT_MS {
                    peer.status = PeerStatus::Suspect;
                }
            }
        }
        for peer_id in &newly_offline {
            self.local_subscribers.remove(peer_id);
        }

        let mut closed = Vec::new();
        let mut to_remove = Vec::new();
        for (&room_id, tr) in &mut self.temp_rooms {
            for peer_id in &newly_offline {
                tr.participants.remove(peer_id);
            }
            if newly_offline.contains(&tr.definition.leader) {
                to_remove.push((
                    room_id,
                    tr.definition.name.clone(),
                    "Coordenador desconectou".to_string(),
                ));
                continue;
            }
            if tr.participants.is_empty() {
                let since = *tr.empty_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= TEMP_ROOM_EMPTY_GRACE_MS {
                    to_remove.push((
                        room_id,
                        tr.definition.name.clone(),
                        "Sala temporária vazia encerrada".to_string(),
                    ));
                }
            } else {
                tr.empty_since_ms = None;
            }
        }
        for (room_id, room_name, reason) in to_remove {
            self.temp_rooms.remove(&room_id);
            if self.active_room == Some(room_id) {
                self.active_room = None;
                self.force_stop_share_and_view(&reason);
            }
            closed.push(RoomClosedEvent {
                room_id,
                room_name,
                reason,
            });
        }
        closed
    }

    pub fn begin_selecting_source(&mut self) -> Result<(), CoreError> {
        if self.active_room.is_none() {
            return Err(CoreError::NotInRoom);
        }
        if !matches!(self.share_phase, SharePhase::Idle | SharePhase::Failed(_)) {
            return Err(CoreError::InvalidTransition(
                "já existe uma transmissão em andamento",
            ));
        }
        self.share_phase = SharePhase::Selecting;
        Ok(())
    }

    pub fn cancel_selecting_source(&mut self) {
        if self.share_phase == SharePhase::Selecting {
            self.share_phase = SharePhase::Idle;
        }
    }

    pub fn start_local_share(
        &mut self,
        preset: VideoPreset,
        width: u32,
        height: u32,
        source_label: String,
    ) -> Result<StreamInfo, CoreError> {
        let room_id = self.active_room.ok_or(CoreError::NotInRoom)?;
        if !matches!(
            self.share_phase,
            SharePhase::Idle | SharePhase::Selecting | SharePhase::Starting | SharePhase::Failed(_)
        ) {
            return Err(CoreError::InvalidTransition(
                "já está transmitindo uma tela",
            ));
        }
        self.config_epoch = self.config_epoch.wrapping_add(1).max(1);
        let info = StreamInfo {
            stream_id: Uuid::new_v4(),
            room_id,
            publisher_id: self.local_peer_id,
            preset,
            width,
            height,
            fps: preset.target_fps(),
            config_epoch: self.config_epoch,
            source_label,
        };
        self.local_subscribers.clear();
        self.share_phase = SharePhase::Streaming(info.clone());
        Ok(info)
    }

    pub fn stop_local_share(&mut self) -> Option<StreamInfo> {
        self.local_subscribers.clear();
        let prev = std::mem::replace(&mut self.share_phase, SharePhase::Idle);
        match prev {
            SharePhase::Streaming(info) => Some(info),
            _ => None,
        }
    }

    pub fn active_local_stream(&self) -> Option<&StreamInfo> {
        match &self.share_phase {
            SharePhase::Streaming(info) => Some(info),
            _ => None,
        }
    }

    pub fn authorize_viewer_subscribe(
        &mut self,
        viewer_id: PeerId,
        stream_id: StreamId,
        room_id: RoomId,
    ) -> Result<(), CoreError> {
        let manifest = self.manifest.as_ref().ok_or(CoreError::NoGroup)?;
        if !manifest.is_member_approved(viewer_id) {
            return Err(CoreError::UnauthorizedPeer);
        }
        let info = self
            .active_local_stream()
            .ok_or(CoreError::StreamNotFound)?;
        if info.stream_id != stream_id || info.room_id != room_id {
            return Err(CoreError::StreamNotFound);
        }
        let peer_room = self.peers.get(&viewer_id).and_then(|p| p.active_room);
        if peer_room != Some(room_id) {
            return Err(CoreError::NotInRoom);
        }
        if !self.local_subscribers.contains(&viewer_id)
            && self.local_subscribers.len() >= MAX_VIEWERS_PER_PUBLISHER
        {
            return Err(CoreError::LimitReached(
                "máximo de 4 espectadores por transmissão",
            ));
        }
        self.local_subscribers.insert(viewer_id);
        Ok(())
    }

    pub fn remove_viewer_subscriber(&mut self, viewer_id: PeerId) {
        self.local_subscribers.remove(&viewer_id);
    }

    pub fn start_viewing(&mut self, stream_id: StreamId) -> Result<PeerId, CoreError> {
        let room_id = self.active_room.ok_or(CoreError::NotInRoom)?;
        let publisher = self
            .peers
            .values()
            .find(|p| {
                p.active_room == Some(room_id)
                    && p.publishing
                        .as_ref()
                        .is_some_and(|s| s.stream_id == stream_id)
            })
            .map(|p| p.peer_id)
            .ok_or(CoreError::StreamNotFound)?;
        self.view_phase = ViewPhase::Subscribing(stream_id);
        Ok(publisher)
    }

    pub fn stop_viewing(&mut self) -> Option<StreamId> {
        let prev = self.currently_viewing_stream();
        self.view_phase = ViewPhase::Idle;
        prev
    }

    pub fn currently_viewing_stream(&self) -> Option<StreamId> {
        match self.view_phase {
            ViewPhase::Subscribing(id) | ViewPhase::Buffering(id) | ViewPhase::Playing(id) => {
                Some(id)
            }
            _ => None,
        }
    }

    /// Invoked on VPN loss, authorization loss, or room exit.
    /// Capture MUST stop and never auto-resume on reconnect.
    pub fn on_vpn_disconnected(&mut self) {
        self.force_stop_share_and_view(
            "Conexão VPN interrompida; compartilhe novamente ao reconectar",
        );
        for peer in self.peers.values_mut() {
            peer.status = PeerStatus::Offline;
            peer.active_room = None;
            peer.publishing = None;
        }
    }

    fn force_stop_share_and_view(&mut self, reason: &str) {
        self.local_subscribers.clear();
        if !matches!(self.share_phase, SharePhase::Idle) {
            self.share_phase = SharePhase::Idle;
        }
        if self.currently_viewing_stream().is_some() {
            self.view_phase = ViewPhase::Ended(reason.to_string());
        }
    }

    pub fn participants_in_room(
        &self,
        room_id: RoomId,
    ) -> Vec<(PeerId, String, Option<StreamInfo>)> {
        let mut list = Vec::new();
        if self.active_room == Some(room_id) {
            list.push((
                self.local_peer_id,
                self.local_nickname.clone(),
                self.active_local_stream().cloned(),
            ));
        }
        for peer in self.peers.values() {
            if peer.status != PeerStatus::Offline && peer.active_room == Some(room_id) {
                list.push((peer.peer_id, peer.nickname.clone(), peer.publishing.clone()));
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;

    #[test]
    fn moderation_requires_current_leader_room_revision_and_stream() {
        let key = SigningKey::generate(&mut OsRng);
        let mut app = CoreState::new(key.verifying_key().to_bytes(), "Dono".into());
        let me = app.local_peer_id;
        let id = app
            .create_new_group("Grupo", &key, 1)
            .unwrap()
            .body
            .fixed_rooms[0]
            .room_id;
        let pk = SigningKey::generate(&mut OsRng).verifying_key().to_bytes();
        let other = PeerId::from_public_key(&pk);
        app.approve_member(other, pk, "Outra", &key, 2).unwrap();
        app.join_room(id, 1).unwrap();
        assert!(app.transfer_leader(me, id, 1, other, &key, 3).is_err());
        app.set_peer_online(other, "Outra".into(), None, 0, Uuid::new_v4(), 2)
            .unwrap();
        app.set_peer_room(other, Some(id), 2);
        let stream = app
            .start_local_share(VideoPreset::Fluido, 1920, 1080, "Tela".into())
            .unwrap();
        assert_eq!(stream.fps, 60);
        assert!(!app.can_stop(other, id, 1, stream.stream_id));
        app.transfer_leader(me, id, 1, other, &key, 3)
            .unwrap()
            .unwrap()
            .verify()
            .unwrap();
        let rev = app.room(id).unwrap().revision;
        assert!(app.is_owner() && app.can_stop(other, id, rev, stream.stream_id));
        assert!(!app.can_stop(other, id, 1, stream.stream_id));
        assert!(!app.can_stop(other, id, rev, Uuid::new_v4()));
        assert!(app.transfer_leader(me, id, 1, other, &key, 4).is_err());
        app.revoke_member(other, &key, 5).unwrap();
        assert_eq!(app.room(id).unwrap().leader, me);
        assert!(!app.can_stop(other, id, rev, stream.stream_id));
    }

    #[test]
    fn temporary_leader_survives_repeat_presence_and_creator_exit() {
        let key = SigningKey::generate(&mut OsRng);
        let mut app = CoreState::new(key.verifying_key().to_bytes(), "Dono".into());
        app.create_new_group("Grupo", &key, 1).unwrap();
        let pk = SigningKey::generate(&mut OsRng).verifying_key().to_bytes();
        let other = PeerId::from_public_key(&pk);
        app.approve_member(other, pk, "Outra", &key, 2).unwrap();
        let id = app.create_temp_room("Jogo", 1).unwrap().room_id;
        app.set_peer_online(other, "Outra".into(), None, 0, Uuid::new_v4(), 2)
            .unwrap();
        app.set_peer_room(other, Some(id), 2);
        app.transfer_leader(app.local_peer_id, id, 1, other, &key, 3)
            .unwrap();
        app.set_peer_room(other, Some(id), 4);
        assert!(app.leave_room(5).is_none());
        assert_eq!(app.room(id).unwrap().leader, other);
        assert!(app.set_peer_room(other, None, 6).is_some());
    }

    #[test]
    fn fixed_room_crud_tombstone_and_owner_only() {
        let owner_key = SigningKey::generate(&mut OsRng);
        let friend_key = SigningKey::generate(&mut OsRng);
        let mut owner = CoreState::new(owner_key.verifying_key().to_bytes(), "Gabriel".into());
        let mut friend = CoreState::new(friend_key.verifying_key().to_bytes(), "Amigo".into());

        let m1 = owner.create_new_group("Amigos", &owner_key, 100).unwrap();
        assert_eq!(m1.body.fixed_rooms.len(), 3);

        let friend_id = friend.local_peer_id;
        let m2 = owner
            .approve_member(friend_id, friend.local_public_key, "Amigo", &owner_key, 101)
            .unwrap();
        friend.apply_manifest(m2.clone()).unwrap();

        // Non-owner cannot edit catalog.
        assert!(matches!(
            friend.create_fixed_room("Invasao", &friend_key, 102),
            Err(CoreError::OwnerRequired)
        ));

        // Owner creates, renames, and deletes a room.
        let (created, m3) = owner.create_fixed_room("Estudo", &owner_key, 103).unwrap();
        let m4 = owner
            .rename_fixed_room(created.room_id, "Estudo Rust", &owner_key, 104)
            .unwrap();
        let m5 = owner
            .delete_fixed_room(created.room_id, &owner_key, 105)
            .unwrap();

        friend.apply_manifest(m5).unwrap();
        assert!(!friend.room_exists(created.room_id));

        // Replaying older manifest m3/m4 must NOT resurrect deleted room.
        assert!(!friend.apply_manifest(m3).unwrap().updated);
        assert!(!friend.apply_manifest(m4).unwrap().updated);
        assert!(!friend.room_exists(created.room_id));
    }

    #[test]
    fn joining_room_never_starts_capture_and_vpn_loss_stops_share() {
        let owner_key = SigningKey::generate(&mut OsRng);
        let mut owner = CoreState::new(owner_key.verifying_key().to_bytes(), "Gabriel".into());
        let m1 = owner.create_new_group("Amigos", &owner_key, 100).unwrap();
        let room_id = m1.body.fixed_rooms[0].room_id;

        owner.join_room(room_id, 1000).unwrap();
        assert_eq!(owner.share_phase, SharePhase::Idle);

        let stream = owner
            .start_local_share(VideoPreset::Leve, 1280, 720, "Monitor 1".into())
            .unwrap();
        assert!(owner.active_local_stream().is_some());
        assert_eq!(stream.room_id, room_id);

        owner.on_vpn_disconnected();
        assert_eq!(owner.share_phase, SharePhase::Idle);
        assert!(owner.local_subscribers.is_empty());
    }

    #[test]
    fn temp_room_closes_on_coordinator_leave_and_empty_grace_period() {
        let owner_key = SigningKey::generate(&mut OsRng);
        let mut owner = CoreState::new(owner_key.verifying_key().to_bytes(), "Gabriel".into());
        owner.create_new_group("Amigos", &owner_key, 100).unwrap();

        let temp = owner.create_temp_room("Projeto da noite", 1000).unwrap();
        assert!(owner.room_exists(temp.room_id));
        let closed = owner
            .leave_room(2000)
            .expect("coordinator leave closes P0 temp room");
        assert_eq!(closed.room_id, temp.room_id);
        assert!(!owner.room_exists(temp.room_id));
    }

    #[test]
    fn revocation_stops_local_share_and_drops_viewer_authorization() {
        let owner_key = SigningKey::generate(&mut OsRng);
        let friend_key = SigningKey::generate(&mut OsRng);
        let mut owner = CoreState::new(owner_key.verifying_key().to_bytes(), "Gabriel".into());
        let mut friend = CoreState::new(friend_key.verifying_key().to_bytes(), "Amigo".into());

        owner.create_new_group("Amigos", &owner_key, 100).unwrap();
        let m2 = owner
            .approve_member(
                friend.local_peer_id,
                friend.local_public_key,
                "Amigo",
                &owner_key,
                101,
            )
            .unwrap();
        let room_id = m2.body.fixed_rooms[0].room_id;
        friend.apply_manifest(m2).unwrap();

        owner.join_room(room_id, 1000).unwrap();
        owner
            .set_peer_online(
                friend.local_peer_id,
                "Amigo".into(),
                None,
                45452,
                Uuid::new_v4(),
                1000,
            )
            .unwrap();
        owner.set_peer_room(friend.local_peer_id, Some(room_id), 1000);

        let stream = owner
            .start_local_share(VideoPreset::Leve, 1280, 720, "Monitor 1".into())
            .unwrap();
        owner
            .authorize_viewer_subscribe(friend.local_peer_id, stream.stream_id, room_id)
            .unwrap();
        assert!(owner.local_subscribers.contains(&friend.local_peer_id));

        let m3 = owner
            .revoke_member(friend.local_peer_id, &owner_key, 102)
            .unwrap();
        assert!(!owner.local_subscribers.contains(&friend.local_peer_id));
        assert!(
            owner
                .authorize_viewer_subscribe(friend.local_peer_id, stream.stream_id, room_id)
                .is_err()
        );

        friend.apply_manifest(m3).unwrap();
        assert!(friend.active_room.is_none());
    }
}
