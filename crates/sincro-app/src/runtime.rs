use crate::diagnostics::{Diagnostics, Stage};
use crate::video_view::VideoSlot;
use bytes::Bytes;
use ed25519_dalek::SigningKey;
use rand::Rng;
use sincro_core::{
    AppPhase, AppSettings, ClosedGroup, CoreState, DataStore, HEARTBEAT_INTERVAL_MS, PeerStatus,
    SecretProtector, StoredPeerEntry, StoredPeers, ViewPhase,
};
use sincro_net::{NetCommand, NetConfig, NetEvent, PeerNode};
use sincro_protocol::control::{ControlMessage, PeerEndpointInfo, RoomParticipantInfo};
use sincro_protocol::{
    GroupId, InviteRoute, InviteToken, MIN_KEYFRAME_INTERVAL_MS, PROTOCOL_MAJOR, PROTOCOL_MINOR,
    PeerId, RoomId, SignedGroupManifest, StreamId, StreamInfo, VideoPreset,
};
use sincro_win::codec::RelayProfile;
use sincro_win::{
    CaptureSession, CaptureSource, H264Decoder, H264Encoder, MftDescriptor, NetworkAdapterInfo,
    RadminInstallInfo, VpnProvider, VpnState, dpapi_protect, dpapi_unprotect, list_h264_decoders,
    list_h264_encoders, local_app_data_dir,
};
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

pub struct WindowsDpapiProtector;

impl SecretProtector for WindowsDpapiProtector {
    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        dpapi_protect(plaintext)
    }
    fn unprotect(&self, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        dpapi_unprotect(ciphertext)
    }
}

#[derive(Debug, Clone, Default)]
pub struct MediaMetrics {
    pub encoder_name: String,
    pub encoder_hardware: bool,
    pub decoder_name: String,
    pub decoder_hardware: bool,
    pub tx_fps: f32,
    pub tx_format: Option<(u32, u32)>,
    pub tx_kbps: u32,
    pub rx_fps: f32,
    pub rx_width: u32,
    pub rx_height: u32,
    pub rx_frames_decoded: u64,
    decode_failed: bool,
    pub rx_frames_dropped: u64,
    pub rx_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ToastMessage {
    pub text: String,
    pub is_error: bool,
    pub created_at: Instant,
}

#[derive(Default)]
struct RelayQuality {
    current: Option<RelayProfile>,
    recovered_since: Option<Instant>,
}

impl RelayQuality {
    fn update(&mut self, rtt_ms: u32, now: Instant) -> Option<RelayProfile> {
        let requested = match rtt_ms {
            0 => None,
            1..=850 => Some(RelayProfile::Desktop),
            851..=1700 => Some(RelayProfile::Reduced),
            _ => Some(RelayProfile::Minimum),
        };
        // Reduce traffic immediately, but wait for three stable heartbeats before raising it.
        if requested.is_some() && requested < self.current {
            let since = self.recovered_since.get_or_insert(now);
            if now.duration_since(*since) < Duration::from_millis(3 * HEARTBEAT_INTERVAL_MS) {
                return self.current;
            }
        }
        self.recovered_since = None;
        self.current = requested;
        requested
    }
}

struct PublisherHandle {
    stop_flag: Arc<AtomicBool>,
    force_idr: Arc<AtomicBool>,
    relay_rtt_ms: Arc<AtomicU32>,
    local_preview: Arc<AtomicBool>,
    subscribers: Arc<Mutex<Vec<(PeerId, bool)>>>,
    join: Option<JoinHandle<()>>,
    audio: Option<JoinHandle<Result<(), String>>>,
    audio_stop: Arc<AtomicBool>,
}

impl PublisherHandle {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.audio_stop.store(true, Ordering::Release);
        if let Some(j) = self.audio.take() {
            let _ = j.join();
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for PublisherHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

struct DecoderWorker {
    tx: std::sync::mpsc::SyncSender<DecoderInput>,
    join: Option<JoinHandle<()>>,
}

enum DecoderInput {
    Frame { data: Bytes, is_idr: bool },
    Flush,
    Stop,
}

impl DecoderWorker {
    fn spawn(slot: Arc<VideoSlot>, metrics: Arc<Mutex<MediaMetrics>>) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<DecoderInput>(8);
        let join = std::thread::Builder::new()
            .name("sincro-h264-decoder".into())
            .spawn(move || {
                let mut decoder: Option<H264Decoder> = None;
                let mut waiting_idr = true;
                let mut fps_window_start = Instant::now();
                let mut fps_counter = 0u32;

                while let Ok(msg) = rx.recv() {
                    match msg {
                        DecoderInput::Stop => break,
                        DecoderInput::Flush => {
                            if let Some(dec) = decoder.as_mut() {
                                dec.flush();
                            }
                            waiting_idr = true;
                        }
                        DecoderInput::Frame { data, is_idr } => {
                            if waiting_idr && !is_idr {
                                if let Ok(mut m) = metrics.lock() {
                                    m.rx_frames_dropped += 1;
                                }
                                continue;
                            }
                            if decoder.is_none() {
                                match H264Decoder::new() {
                                    Ok(dec) => {
                                        if let Ok(mut m) = metrics.lock() {
                                            m.decoder_name = dec.name().to_string();
                                            m.decoder_hardware = dec.is_hardware();
                                        }
                                        decoder = Some(dec);
                                    }
                                    Err(e) => {
                                        tracing::error!(err = %e, "falha ao inicializar decoder H.264");
                                        if let Ok(mut m) = metrics.lock() {
                                            m.decode_failed = true;
                                        }
                                        continue;
                                    }
                                }
                            }
                            if is_idr {
                                waiting_idr = false;
                            }
                            if let Some(dec) = decoder.as_mut() {
                                match dec.decode_annex_b(&data) {
                                    Ok(frames) => {
                                        for f in frames {
                                            slot.put_rgba(f.width, f.height, &f.rgba);
                                            fps_counter += 1;
                                            if let Ok(mut m) = metrics.lock() {
                                                m.rx_width = f.width;
                                                m.rx_height = f.height;
                                                m.rx_frames_decoded += 1;
                                                m.rx_bytes += data.len() as u64;
                                                let elapsed = fps_window_start.elapsed().as_secs_f32();
                                                if elapsed >= 1.0 {
                                                    m.rx_fps = fps_counter as f32 / elapsed;
                                                    fps_counter = 0;
                                                    fps_window_start = Instant::now();
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        tracing::warn!(err = %e, "erro ao decodificar frame H.264; aguardando IDR");
                                        if let Ok(mut m) = metrics.lock() {
                                            m.decode_failed = true;
                                        }
                                        dec.flush();
                                        waiting_idr = true;
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .ok();
        Self { tx, join }
    }

    fn push_frame(&self, data: Bytes, is_idr: bool) {
        let _ = self.tx.try_send(DecoderInput::Frame { data, is_idr });
    }

    fn flush(&self) {
        let _ = self.tx.try_send(DecoderInput::Flush);
    }

    fn stop(&mut self) {
        let _ = self.tx.send(DecoderInput::Stop);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for DecoderWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(PartialEq, Clone, Copy)]
pub enum JoinStatus {
    Connecting,
    Queued,
    Sent,
    Received,
    Failed,
}

pub struct AppController {
    rt: Option<Runtime>,
    pub saved_groups: Vec<sincro_protocol::SignedGroupManifest>,
    closed_groups: Vec<ClosedGroup>,
    store: DataStore,
    signing_key: SigningKey,
    pub settings: AppSettings,
    stored_peers: Option<StoredPeers>,
    pub core: CoreState,
    pub radmin_info: RadminInstallInfo,
    pub adapters: Vec<NetworkAdapterInfo>,
    pub active_adapter: Option<NetworkAdapterInfo>,
    pub vpn_state: VpnState,
    pub diagnostics: Diagnostics,
    pub firewall_check: Option<JoinHandle<(Ipv4Addr, String)>>,
    pub internet: bool,
    pub routes: BTreeMap<PeerId, &'static str>,
    pub join_error: &'static str,
    internet_ip: Option<Ipv4Addr>,
    attempt: u64,
    attempts: BTreeMap<PeerId, u64>,
    pub available_encoders: LazyLock<Vec<MftDescriptor>>,
    pub available_decoders: LazyLock<Vec<MftDescriptor>>,
    pub video_slot: Arc<VideoSlot>,
    pub metrics: Arc<Mutex<MediaMetrics>>,
    pub toasts: Vec<ToastMessage>,
    pub config_warning: Option<String>,
    pub local_preview_enabled: bool,
    pub pending_invite_sent: Option<InviteToken>,
    pub join_status: JoinStatus,
    join_started: Instant,
    pub viewer_publisher: Option<PeerId>,
    pub share_sources: Vec<CaptureSource>,

    net: Option<PeerNode>,
    net_cmd: Option<mpsc::Sender<NetCommand>>,
    publisher: Option<PublisherHandle>,
    decoder: Option<DecoderWorker>,
    opus_peers: BTreeSet<PeerId>,
    playback: Option<std::sync::mpsc::SyncSender<(sincro_win::audio::Packet, u8)>>,
    pub muted: bool,
    pub volume: u8,
    _log_guard: Option<sincro_core::LogGuard>,
    started_at: Instant,
    last_tick: Instant,
    last_heartbeat_sent: Instant,
    last_adapter_check: Instant,
    watch_started: Instant,
    last_keyframe_req_sent: Instant,
    last_keyframe_req_received: BTreeMap<PeerId, Instant>,
    reconnect_backoff: BTreeMap<PeerId, (Instant, u64)>,
    ping_nonce: u64,
    pending_pings: BTreeMap<u64, (PeerId, Instant)>,
}

impl AppController {
    pub fn init() -> Result<Self, String> {
        let data_dir = local_app_data_dir();
        let store = DataStore::new(data_dir).map_err(|e| e.to_string())?;
        let mut controller = Self::load(store)?;
        controller._log_guard = sincro_core::init_logging(&controller.store.logs_dir());

        if !controller.internet
            && controller.settings.launch_radmin_on_start
            && controller.radmin_info.installed
            && !controller.radmin_info.running
        {
            let _ = controller.launch_radmin();
        }
        if controller.core.manifest.is_some() || controller.has_closure_contacts() {
            controller.restart_network();
        }
        Ok(controller)
    }

    fn load(store: DataStore) -> Result<Self, String> {
        let mut config_warning = None;
        let settings = match store.load_settings() {
            Ok(Some(s)) => s,
            Ok(None) => AppSettings::default(),
            Err(e) => {
                config_warning = Some(format!(
                    "Configuração anterior inválida foi preservada em disco: {e}. Ajuste e salve novamente."
                ));
                AppSettings::default()
            }
        };

        let signing_key = store
            .load_or_create_identity(&WindowsDpapiProtector)
            .map_err(|e| format!("Erro na identidade local (DPAPI): {e}"))?;
        let pub_key = signing_key.verifying_key().to_bytes();

        let stored_peers = store
            .load_peers()
            .map_err(|err| {
                config_warning = Some(format!("Endereços de reconexão indisponíveis: {err}"));
            })
            .ok();
        let mut core = CoreState::new(pub_key, settings.nickname.clone());
        let mut closed_groups = store.closed_groups().map_err(|err| err.to_string())?;

        match store.load_group() {
            Ok(Some(m)) if m.is_closed() || closed_groups.iter().any(|c| c.proof.closes(&m)) => {
                if m.is_closed() && !closed_groups.iter().any(|c| c.proof.closes(&m)) {
                    closed_groups.push(
                        store
                            .record_closure(&m, m.clone(), true)
                            .map_err(|e| e.to_string())?,
                    );
                } else {
                    std::fs::remove_file(store.group_path()).map_err(|e| e.to_string())?;
                }
                config_warning = Some("O dono encerrou o grupo anterior.".into());
                core.phase = AppPhase::SetupRequired;
            }
            Ok(Some(manifest)) => {
                if let Err(e) = core.apply_manifest(manifest) {
                    config_warning = Some(format!("Manifesto local inválido: {e}"));
                    core.phase = AppPhase::SetupRequired;
                } else {
                    core.phase = AppPhase::Ready;
                }
            }
            Ok(None) => {
                core.phase = AppPhase::SetupRequired;
            }
            Err(e) => {
                config_warning = Some(format!("Manifesto local corrompido (preservado): {e}"));
                core.phase = AppPhase::SetupRequired;
            }
        }

        let internet = core
            .group_id()
            .is_some_and(|id| settings.internet_groups.contains(&id))
            || (core.manifest.is_none()
                && closed_groups
                    .iter()
                    .any(|c| settings.internet_groups.contains(&c.proof.body.group_id)));
        if !internet {
            Self::restore_endpoints(&mut core, stored_peers.as_ref());
        }

        let radmin_info = VpnProvider::inspect_installation(settings.radmin_custom_path.as_deref());
        let adapters = VpnProvider::enumerate_adapters().unwrap_or_default();
        let active_adapter = VpnProvider::select_adapter(
            &adapters,
            settings.selected_adapter_name.as_deref(),
            settings.selected_adapter_ip.as_deref(),
        )
        .cloned();
        let vpn_state = VpnProvider::compute_state(&radmin_info, active_adapter.as_ref(), false);

        let video_slot = VideoSlot::new();
        let metrics = Arc::new(Mutex::new(MediaMetrics::default()));

        let mut controller = Self {
            rt: None,
            saved_groups: Vec::new(),
            closed_groups,
            store,
            signing_key,
            settings,
            stored_peers,
            core,
            radmin_info,
            internet_ip: VpnProvider::internet_ipv4(&adapters),
            adapters,
            internet,
            diagnostics: Diagnostics::default(),
            firewall_check: None,
            join_error: "",
            routes: BTreeMap::new(),
            attempt: 0,
            attempts: BTreeMap::new(),
            active_adapter,
            vpn_state,
            available_encoders: LazyLock::new(|| list_h264_encoders().unwrap_or_default()),
            available_decoders: LazyLock::new(|| list_h264_decoders().unwrap_or_default()),
            video_slot,
            metrics,
            toasts: Vec::new(),
            config_warning,
            local_preview_enabled: false,
            pending_invite_sent: None,
            join_status: JoinStatus::Connecting,
            join_started: Instant::now(),
            viewer_publisher: None,
            share_sources: Vec::new(),
            net: None,
            net_cmd: None,
            publisher: None,
            decoder: None,
            opus_peers: BTreeSet::new(),
            playback: None,
            muted: false,
            volume: 100,
            _log_guard: None,
            started_at: Instant::now(),
            last_tick: Instant::now(),
            last_heartbeat_sent: Instant::now(),
            last_adapter_check: Instant::now(),
            watch_started: Instant::now(),
            last_keyframe_req_sent: Instant::now() - Duration::from_secs(10),
            last_keyframe_req_received: BTreeMap::new(),
            reconnect_backoff: BTreeMap::new(),
            ping_nonce: 1,
            pending_pings: BTreeMap::new(),
        };

        if controller.core.manifest.is_none() {
            controller.refresh_saved_groups();
        }

        Ok(controller)
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.store.logs_dir()
    }

    pub fn take_invite_link(&self) -> Option<String> {
        crate::links::take(self.store.root())
    }

    pub fn now_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    pub fn now_unix() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    pub fn push_toast(&mut self, text: impl Into<String>, is_error: bool) {
        let text = text.into();
        if is_error {
            tracing::warn!("{text}");
        } else {
            tracing::info!("{text}");
        }
        self.toasts.push(ToastMessage {
            text,
            is_error,
            created_at: Instant::now(),
        });
        if self.toasts.len() > 6 {
            self.toasts.remove(0);
        }
    }

    pub fn refresh_vpn(&mut self) {
        let prev_ip = self.bind_ip();
        self.radmin_info =
            VpnProvider::inspect_installation(self.settings.radmin_custom_path.as_deref());
        self.adapters = VpnProvider::enumerate_adapters().unwrap_or_default();
        self.active_adapter = VpnProvider::select_adapter(
            &self.adapters,
            self.settings.selected_adapter_name.as_deref(),
            self.settings.selected_adapter_ip.as_deref(),
        )
        .cloned();
        self.internet_ip = VpnProvider::internet_ipv4(&self.adapters);
        let new_ip = self.bind_ip();
        let any_online = !self.internet
            && self
                .core
                .peers
                .values()
                .any(|p| p.status == PeerStatus::Online);
        self.vpn_state =
            VpnProvider::compute_state(&self.radmin_info, self.active_adapter.as_ref(), any_online);

        if prev_ip != new_ip
            && (self.core.manifest.is_some()
                || self.pending_invite_sent.is_some()
                || self.has_closure_contacts())
        {
            if self.core.active_local_stream().is_some() {
                self.push_toast("Rede alterada. A transmissão foi interrompida. Confirme a fonte para voltar a transmitir.",true);
            }
            if self.pending_invite_sent.is_some() {
                self.retry_join();
            } else {
                self.restart_network();
            }
        }
    }

    fn begin_attempt(&mut self, peer: Option<PeerId>, stage: Stage) {
        self.attempt = self.attempt.wrapping_add(1);
        if let Some(peer) = peer {
            self.attempts.insert(peer, self.attempt);
        }
        self.diagnostics.record(self.attempt, self.internet, stage);
    }

    fn record(&mut self, peer: PeerId, stage: Stage) {
        let attempt = self.attempts.get(&peer).copied().unwrap_or(self.attempt);
        self.diagnostics.record(attempt, self.internet, stage);
    }

    pub fn bind_ip(&self) -> Option<Ipv4Addr> {
        if self.internet {
            self.internet_ip
        } else {
            self.active_adapter.as_ref().map(|a| a.ipv4)
        }
    }

    pub fn network_status(&self) -> String {
        if let Some(node) = &self.net {
            if self.internet {
                return format!(
                    "Iroh · UDP {} · {} amigo(s) online",
                    node.quic_addr.port(),
                    self.core
                        .peers
                        .values()
                        .filter(|p| p.status == PeerStatus::Online)
                        .count()
                );
            }
            let discovery = if !self.settings.enable_udp_discovery {
                "desligada".into()
            } else {
                node.discovery_addr
                    .map_or("indisponível".into(), |s| s.port().to_string())
            };
            format!(
                "VPN · QUIC {} · TCP {} · descoberta UDP {}",
                node.quic_addr.port(),
                node.tcp_addr
                    .map_or("indisponível".into(), |s| s.port().to_string()),
                discovery
            )
        } else if self.bind_ip().is_none() {
            if self.internet {
                "Sem interface de internet disponível.".into()
            } else {
                self.vpn_state.label_pt()
            }
        } else {
            "Sem sessão de rede ativa.".into()
        }
    }

    pub fn check_firewall(&mut self) {
        let Some(adapter) = &self.active_adapter else {
            return;
        };
        if self.internet || self.firewall_check.is_some() || adapter.ipv4.is_loopback() {
            return;
        }
        let name = adapter.friendly_name.clone();
        let ip = adapter.ipv4;
        let s = &self.settings;
        let (quic, tcp, udp) = (
            s.quic_port,
            s.tcp_fallback_port,
            if s.enable_udp_discovery {
                s.discovery_port
            } else {
                0
            },
        );
        self.diagnostics.firewall = None;
        self.firewall_check = Some(std::thread::spawn(move || {
            (ip, VpnProvider::firewall_status(&name, quic, tcp, udp))
        }));
    }

    pub fn network_started(&self) -> bool {
        self.net.is_some()
    }

    fn remember_mode(&mut self, group: GroupId) -> bool {
        let mut new = self.settings.clone();
        if self.internet {
            new.internet_groups.insert(group);
        } else {
            new.internet_groups.remove(&group);
        }
        if let Err(err) = self.store.save_settings(&new) {
            self.push_toast(format!("Falha ao salvar modo de conexão: {err}"), true);
            return false;
        }
        self.settings = new;
        true
    }

    pub fn switch_network(&mut self, internet: bool) {
        let Some(group) = self.core.group_id() else {
            return;
        };
        if self.internet == internet {
            return;
        }
        self.internet = internet;
        if !self.remember_mode(group) {
            self.internet = !internet;
            return;
        }
        for p in self.core.peers.values_mut() {
            p.endpoint = None;
        }
        if !internet {
            Self::restore_endpoints(&mut self.core, self.stored_peers.as_ref());
        }
        self.restart_network();
    }

    pub fn select_adapter_manually(&mut self, adapter: NetworkAdapterInfo) {
        if !adapter.is_up || !adapter.looks_like_vpn {
            self.push_toast("Escolha um adaptador VPN ativo.", true);
            return;
        }
        self.settings.selected_adapter_name = Some(adapter.friendly_name.clone());
        self.settings.selected_adapter_ip = Some(adapter.ipv4.to_string());
        self.active_adapter = Some(adapter);
        let _ = self.store.save_settings(&self.settings);
        self.restart_network();
        self.refresh_vpn();
    }

    pub fn launch_radmin(&mut self) -> Result<(), String> {
        match VpnProvider::open_client(self.settings.radmin_custom_path.as_deref()) {
            Ok(true) => {
                self.vpn_state = VpnState::Starting;
                self.push_toast("Radmin VPN iniciado. Conecte-se à rede do grupo.", false);
                Ok(())
            }
            Ok(false) => {
                self.push_toast("Radmin VPN já está em execução.", false);
                Ok(())
            }
            Err(e) => {
                self.push_toast(e.clone(), true);
                Err(e)
            }
        }
    }

    pub fn restart_network(&mut self) {
        if self.net.is_some() {
            self.stop_local_share_internal(false);
            self.stop_viewing();
            self.core.on_network_disconnected();
            self.core.pending_applicants.clear();
        }
        self.shutdown_network();
        self.diagnostics.firewall = None;
        self.begin_attempt(None, Stage::Starting);
        let Some(ip) = self.bind_ip() else {
            self.diagnostics
                .record(self.attempt, self.internet, Stage::AdapterMissing);
            self.push_toast(self.network_status(), true);
            return;
        };
        let approved_keys = self.approved_public_keys();
        let allow_applicants = self.core.is_owner();
        let cfg = NetConfig {
            bind_ip: ip,
            quic_port: self.settings.quic_port,
            tcp_fallback_port: self.settings.tcp_fallback_port,
            discovery_port: self.settings.discovery_port,
            enable_udp_discovery: self.settings.enable_udp_discovery,
            group_id: self.core.group_id(),
        };
        let key = self.signing_key.clone();
        let rt = match Runtime::new() {
            Ok(rt) => rt,
            Err(e) => {
                self.push_toast(format!("Erro ao iniciar rede: {e}"), true);
                return;
            }
        };
        let result = if self.internet {
            rt.block_on(PeerNode::start_iroh(
                key,
                ip,
                approved_keys,
                allow_applicants,
            ))
        } else {
            rt.block_on(PeerNode::start(key, cfg, approved_keys, allow_applicants))
        };
        match result {
            Ok(node) => {
                self.diagnostics
                    .record(self.attempt, self.internet, Stage::PortsReady);
                tracing::info!(internet = self.internet, "Transporte local iniciado");
                self.net_cmd = Some(node.command_sender());
                self.sync_closure_contacts();
                self.rt = Some(rt);
                self.net = Some(node);
                self.connect_known_peers();
            }
            Err(e) => {
                self.diagnostics
                    .record(self.attempt, self.internet, Stage::BindFailed);
                if !self.internet {
                    self.vpn_state = VpnState::Error(e.to_string());
                }
                self.push_toast(
                    format!(
                        "Não foi possível abrir portas em {}: {e}. Verifique se outra instância está rodando ou ajuste as portas em Configurações.",
                        ip
                    ),
                    true,
                );
            }
        }
    }

    fn shutdown_network(&mut self) {
        if let Some(cmd) = self.net_cmd.take() {
            let _ = cmd.try_send(NetCommand::Shutdown);
        }
        self.net = None;
        self.routes.clear();
        self.attempts.clear();
        self.reconnect_backoff.clear();
        self.pending_pings.clear();
        self.opus_peers.clear();
        // End listeners and outstanding connections before binding another group.
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_secs(1));
        }
    }

    fn approved_public_keys(&self) -> Vec<[u8; 32]> {
        self.core
            .manifest
            .as_ref()
            .map(|m| m.body.members.iter().map(|u| u.public_key).collect())
            .unwrap_or_default()
    }

    fn closures_in_mode(&self) -> impl Iterator<Item = &ClosedGroup> {
        self.closed_groups.iter().filter(|c| {
            self.settings
                .internet_groups
                .contains(&c.proof.body.group_id)
                == self.internet
        })
    }

    fn has_closure_contacts(&self) -> bool {
        self.closures_in_mode()
            .flat_map(|c| &c.contacts)
            .any(|k| *k != self.core.local_public_key)
    }

    fn sync_closure_contacts(&self) {
        if let Some(cmd) = &self.net_cmd {
            let keys = self
                .closures_in_mode()
                .flat_map(|c| &c.contacts)
                .copied()
                .filter(|key| *key != self.core.local_public_key)
                .collect();
            let _ = cmd.try_send(NetCommand::ClosureContacts(keys));
        }
    }

    fn sync_network_trust(&self) {
        if let Some(cmd) = &self.net_cmd {
            let _ = cmd.try_send(NetCommand::UpdateTrust {
                approved_keys: self.approved_public_keys(),
                allow_applicants: self.core.is_owner(),
                group_id: self.core.group_id(),
            });
        }
    }

    pub fn save_settings(&mut self) {
        self.core.local_nickname = self.settings.nickname.trim().to_string();
        if let Err(e) = self.store.save_settings(&self.settings) {
            self.push_toast(format!("Erro ao salvar configurações: {e}"), true);
        } else {
            self.push_toast("Configurações salvas.", false);
        }
    }

    fn refresh_saved_groups(&mut self) {
        self.saved_groups = match self.store.saved_groups(self.core.local_peer_id) {
            Ok(groups) => groups,
            Err(err) => {
                self.push_toast(format!("Erro ao listar grupos: {err}"), true);
                Vec::new()
            }
        };
    }

    pub fn home(&mut self) {
        if let Some(group) = &self.core.manifest
            && let Err(err) = self.store.park_group(group)
        {
            self.push_toast(format!("Não foi possível guardar o grupo: {err}"), true);
            return;
        }
        self.leave_room();
        self.shutdown_network();
        self.pending_invite_sent = None;
        self.core = CoreState::new(
            self.signing_key.verifying_key().to_bytes(),
            self.settings.nickname.clone(),
        );
        self.core.phase = AppPhase::SetupRequired;
        self.opus_peers.clear();
        self.pending_pings.clear();
        self.reconnect_backoff.clear();
        self.last_keyframe_req_received.clear();
        self.viewer_publisher = None;
        self.decoder = None;
        self.video_slot.clear();
        self.share_sources.clear();
        self.toasts.clear();
        if let Ok(mut metrics) = self.metrics.lock() {
            *metrics = MediaMetrics::default();
        }
        self.refresh_saved_groups();
        if self.has_closure_contacts() {
            self.restart_network();
        }
    }

    pub fn delete_saved(&mut self, id: GroupId, everyone: bool) {
        let Some(group) = self.saved_groups.iter().find(|m| m.body.group_id == id) else {
            return;
        };
        if self.core.manifest.is_some() || self.pending_invite_sent.is_some() {
            self.push_toast(
                "Volte ao início e cancele o pedido pendente antes de apagar.",
                true,
            );
            return;
        }
        let result = if everyone {
            let Ok(proof) = group.close(&self.signing_key, Self::now_unix()) else {
                self.push_toast("Só o dono pode encerrar este grupo.", true);
                return;
            };
            self.store
                .record_closure(group, proof, false)
                .map(|closed| self.closed_groups.push(closed))
        } else {
            self.store.delete_saved(group)
        };
        self.refresh_saved_groups();
        match result {
            Err(err) => self.push_toast(format!("Não foi possível apagar o grupo. {err}"), true),
            Ok(()) if everyone => {
                self.internet = self.settings.internet_groups.contains(&id);
                if self.has_closure_contacts() {
                    self.restart_network();
                }
                self.push_toast(
                    "Grupo encerrado. Os amigos receberão o aviso ao se reconectar.",
                    false,
                );
            }
            Ok(()) => self.push_toast("Grupo apagado deste PC.", false),
        }
    }

    fn receive_closure(&mut self, proof: SignedGroupManifest) {
        let Some(group) = &self.core.manifest else {
            return;
        };
        if !proof.closes(group) {
            return;
        }
        let name = group.body.group_name.clone();
        let result = self.store.record_closure(group, proof, true);
        self.core.manifest = None;
        if let Ok(closed) = &result {
            self.closed_groups.push(closed.clone());
        }
        self.home();
        match result {
            Ok(_) => self.push_toast(format!("O dono encerrou “{name}”."), false),
            Err(err) => self.push_toast(
                format!("Grupo encerrado, mas houve uma falha ao salvar. {err}"),
                true,
            ),
        }
    }

    fn restore_endpoints(core: &mut CoreState, stored: Option<&StoredPeers>) {
        let Some(stored) = stored else { return };
        for (id, peer) in &mut core.peers {
            if let Some(entry) = stored.peers.get(&id.fingerprint()) {
                peer.endpoint = entry.quic_addr;
                peer.tcp_port = entry.tcp_port;
            }
        }
    }

    pub fn open_saved(&mut self, index: usize) {
        let Some(group) = self.saved_groups.get(index) else {
            return;
        };
        let mut core = CoreState::new(
            self.signing_key.verifying_key().to_bytes(),
            self.settings.nickname.clone(),
        );
        core.phase = AppPhase::SetupRequired;
        if let Err(err) = core.apply_manifest(group.clone()) {
            self.push_toast(err.to_string(), true);
            return;
        }
        if let Err(err) = self.store.activate_saved(group.body.group_id) {
            self.push_toast(format!("Não foi possível abrir o grupo: {err}"), true);
            return;
        }
        self.internet = self.settings.internet_groups.contains(&group.body.group_id);
        if !self.internet {
            Self::restore_endpoints(&mut core, self.stored_peers.as_ref());
        }
        self.pending_invite_sent = None;
        self.core = core;
        self.saved_groups.clear();
        self.restart_network();
    }

    pub fn create_group(&mut self, group_name: &str, nickname: &str) {
        self.settings.nickname = nickname.trim().to_string();
        self.core.local_nickname = self.settings.nickname.clone();
        match self
            .core
            .create_new_group(group_name, &self.signing_key, Self::now_unix())
        {
            Ok(manifest) => {
                if !self.remember_mode(manifest.body.group_id) {
                    self.core.manifest = None;
                    self.core.phase = AppPhase::SetupRequired;
                    return;
                }
                if let Err(e) = self.store.save_group(&manifest) {
                    self.push_toast(format!("Falha ao guardar o grupo. {e}"), true);
                }
                self.pending_invite_sent = None;
                self.saved_groups.clear();
                self.restart_network();
                self.push_toast(
                    format!(
                        "Grupo '{}' criado com 3 salas fixas.",
                        manifest.body.group_name
                    ),
                    false,
                );
            }
            Err(e) => self.push_toast(format!("Erro ao criar grupo: {e}"), true),
        }
    }

    fn tcp_listen_port(&self) -> u16 {
        self.net
            .as_ref()
            .and_then(|node| node.tcp_addr)
            .map(|addr| addr.port())
            .unwrap_or(self.settings.tcp_fallback_port)
    }

    pub fn invite(&self) -> Result<InviteToken, String> {
        let manifest = self.core.manifest.as_ref().ok_or("Nenhum grupo ativo")?;
        let node = self
            .net
            .as_ref()
            .ok_or("Conecte o Sincro à rede para convidar.")?;
        let route = if self.internet {
            InviteRoute::Iroh {
                reference: uuid::Uuid::new_v4(),
                issued: Self::now_unix(),
            }
        } else {
            let (addr, tcp_port) = if self.core.is_owner() {
                (node.quic_addr, self.tcp_listen_port())
            } else {
                self.core
                    .peers
                    .get(&manifest.body.owner_id)
                    .filter(|p| p.status == PeerStatus::Online)
                    .and_then(|p| p.endpoint.map(|ep| (ep, p.tcp_port)))
                    .ok_or("O dono precisa abrir este grupo para receber pedidos.")?
            };
            InviteRoute::Vpn { addr, tcp_port }
        };
        Ok(InviteToken {
            version: PROTOCOL_MAJOR,
            group_id: manifest.body.group_id,
            group_name: manifest.body.group_name.clone(),
            owner_id: manifest.body.owner_id,
            owner_public_key: manifest.body.owner_public_key,
            route,
        })
    }

    pub fn join_with_invite(&mut self, invite_str: &str, nickname: &str) {
        let token = match InviteToken::decode_string(invite_str) {
            Ok(t) => t,
            Err(e) => {
                self.push_toast(format!("Convite inválido: {e}"), true);
                return;
            }
        };
        if self.closed_groups.iter().any(|c| {
            c.proof.body.group_id == token.group_id
                && c.proof.body.owner_public_key == token.owner_public_key
        }) {
            self.push_toast("O dono já encerrou este grupo.", true);
            return;
        }
        if token.owner_id == self.core.local_peer_id {
            if let Some(index) = self.saved_groups.iter().position(|m| {
                m.body.group_id == token.group_id && m.body.owner_id == token.owner_id
            }) {
                self.open_saved(index);
            } else {
                self.push_toast("Este convite é seu. Abra o grupo que você criou.", true);
            }
            return;
        }
        let Ok(nickname) = sincro_protocol::validate_name(nickname) else {
            self.push_toast("Use um apelido de 1 a 48 caracteres.", true);
            return;
        };
        if self.core.manifest.is_some() {
            self.home();
            if self.core.manifest.is_some() {
                return;
            }
        }
        self.settings.nickname = nickname.clone();
        self.core.local_nickname = nickname;
        let _ = self.store.save_settings(&self.settings);
        self.internet = matches!(token.route, InviteRoute::Iroh { .. });
        self.pending_invite_sent = Some(token);
        self.retry_join();
    }

    pub fn retry_join(&mut self) {
        self.restart_network();
        let Some(token) = &self.pending_invite_sent else {
            return;
        };
        self.join_started = Instant::now();
        self.join_status = JoinStatus::Connecting;
        self.join_error = "";
        let (owner, key, route) = (token.owner_id, token.owner_public_key, token.route);
        self.begin_attempt(Some(owner), Stage::Invite);
        let command = match route {
            InviteRoute::Vpn { addr, tcp_port } => NetCommand::ConnectPeer {
                addr,
                expected_key: Some(key),
                tcp_fallback: Some(SocketAddr::new(addr.ip(), tcp_port)),
            },
            InviteRoute::Iroh { reference, issued } => {
                self.diagnostics.correlate(self.attempt, reference, issued);
                NetCommand::ConnectIroh { expected_key: key }
            }
        };
        if self.net_cmd.is_none() {
            self.join_status = JoinStatus::Failed;
            self.join_error = if self.internet {
                "O transporte Iroh não iniciou. Confira a conexão com a internet."
            } else {
                "A rede VPN não iniciou. Confira o adaptador e as portas."
            };
        } else if !self.submit(command) {
            self.fail_invite(
                owner,
                Stage::QueueFailed,
                "O pedido não entrou na fila de conexão. Tente de novo.",
            );
        } else {
            self.record(owner, Stage::Connecting);
        }
    }

    fn submit(&self, command: NetCommand) -> bool {
        self.net_cmd
            .as_ref()
            .is_some_and(|cmd| cmd.try_send(command).is_ok())
    }

    fn fail_invite(&mut self, peer: PeerId, stage: Stage, reason: &'static str) {
        self.record(peer, stage);
        if self
            .pending_invite_sent
            .as_ref()
            .is_some_and(|t| t.owner_id == peer)
            && self.join_status != JoinStatus::Failed
        {
            self.join_status = JoinStatus::Failed;
            self.join_error = reason;
            if matches!(stage, Stage::Unreachable | Stage::Timeout) {
                self.check_firewall();
            }
        }
    }

    pub fn connect_manual_ip(&mut self, ip_text: &str) {
        if self.internet {
            return;
        }
        let trimmed = ip_text.trim();
        let addr: SocketAddr = if trimmed.contains(':') {
            match trimmed.parse() {
                Ok(a) => a,
                Err(_) => {
                    self.push_toast(
                        "Endereço inválido. Use IP (ex.: 26.x.x.x) ou IP:porta.",
                        true,
                    );
                    return;
                }
            }
        } else {
            match trimmed.parse::<Ipv4Addr>() {
                Ok(ip) => SocketAddr::new(IpAddr::V4(ip), self.settings.quic_port),
                Err(_) => {
                    self.push_toast("IPv4 inválido. Exemplo: 26.10.20.30", true);
                    return;
                }
            }
        };
        self.begin_attempt(None, Stage::Manual);
        let tcp_fallback = SocketAddr::new(addr.ip(), self.settings.tcp_fallback_port);
        if self.submit(NetCommand::ConnectPeer {
            addr,
            expected_key: None,
            tcp_fallback: Some(tcp_fallback),
        }) {
            self.push_toast("Tentando conexão autenticada…", false);
        } else {
            self.diagnostics
                .record(self.attempt, false, Stage::QueueFailed);
            self.push_toast("Rede inativa ou fila indisponível.", true);
        }
    }

    fn connect_known_peers(&mut self) {
        if self.net_cmd.is_none() {
            return;
        }
        let now = Instant::now();
        let targets: Vec<_> = self
            .core
            .peers
            .values()
            .filter(|p| p.status == PeerStatus::Offline && (self.internet || p.endpoint.is_some()))
            .filter(|p| {
                self.reconnect_backoff
                    .get(&p.peer_id)
                    .is_none_or(|(due, _)| now >= *due)
            })
            .map(|p| (p.peer_id, p.endpoint, p.tcp_port))
            .collect();
        for (peer, addr, tcp_port) in targets {
            let Some(key) = self
                .core
                .manifest
                .as_ref()
                .and_then(|m| m.member_public_key(peer))
            else {
                continue;
            };
            let cmd = if self.internet {
                NetCommand::ConnectIroh { expected_key: key }
            } else if let Some(addr) = addr {
                NetCommand::ConnectPeer {
                    addr,
                    expected_key: Some(key),
                    tcp_fallback: Some(SocketAddr::new(addr.ip(), tcp_port)),
                }
            } else {
                continue;
            };
            self.begin_attempt(Some(peer), Stage::Reconnect);
            if !self.submit(cmd) {
                self.record(peer, Stage::QueueFailed);
            }
            let delay = self
                .reconnect_backoff
                .get(&peer)
                .map_or(2, |(_, secs)| (secs * 2).min(15));
            let jitter = rand::thread_rng().gen_range(0..500);
            self.reconnect_backoff.insert(
                peer,
                (
                    // Keep a second dial from overlapping an outstanding handshake.
                    now + Duration::from_secs(15) + Duration::from_millis(jitter),
                    delay,
                ),
            );
        }
    }

    pub fn approve_applicant(&mut self, peer_id: PeerId) {
        let Some(app) = self.core.pending_applicants.remove(&peer_id) else {
            return;
        };
        match self.core.approve_member(
            app.peer_id,
            app.public_key,
            &app.nickname,
            &self.signing_key,
            Self::now_unix(),
        ) {
            Ok(manifest) => {
                let _ = self.store.save_group(&manifest);
                self.record(peer_id, Stage::Approved);
                self.sync_network_trust();
                self.sync_publisher_subscribers();
                if let Some(cmd) = &self.net_cmd {
                    let _ = cmd.try_send(NetCommand::SendControl {
                        to: peer_id,
                        message: ControlMessage::MemberApproved {
                            manifest: manifest.clone(),
                        },
                    });
                    let _ = cmd.try_send(NetCommand::BroadcastControl {
                        message: ControlMessage::GroupManifest { manifest },
                    });
                }
                self.push_toast(
                    format!("Membro '{}' aprovado no grupo.", app.nickname),
                    false,
                );
            }
            Err(e) => {
                self.reject_applicant(peer_id);
                self.push_toast(format!("Erro ao aprovar membro: {e}"), true);
            }
        }
    }

    pub fn reject_applicant(&mut self, peer_id: PeerId) {
        self.record(peer_id, Stage::Rejected);
        self.core.pending_applicants.remove(&peer_id);
        if let Some(cmd) = &self.net_cmd {
            let _ = cmd.try_send(NetCommand::DisconnectPeer {
                peer_id,
                reason: "Pedido recusado".into(),
            });
        }
    }

    pub fn revoke_member(&mut self, peer_id: PeerId) {
        match self
            .core
            .revoke_member(peer_id, &self.signing_key, Self::now_unix())
        {
            Ok(manifest) => {
                let _ = self.store.save_group(&manifest);
                self.sync_network_trust();
                self.sync_publisher_subscribers();
                if let Some(cmd) = &self.net_cmd {
                    let _ = cmd.try_send(NetCommand::BroadcastControl {
                        message: ControlMessage::GroupManifest { manifest },
                    });
                    let _ = cmd.try_send(NetCommand::DisconnectPeer {
                        peer_id,
                        reason: "Membro revogado".into(),
                    });
                }
                self.push_toast("Acesso do membro revogado e propagado.", false);
            }
            Err(e) => self.push_toast(format!("Erro ao revogar membro: {e}"), true),
        }
    }

    pub fn create_fixed_room(&mut self, name: &str) {
        match self
            .core
            .create_fixed_room(name, &self.signing_key, Self::now_unix())
        {
            Ok((room, manifest)) => {
                let _ = self.store.save_group(&manifest);
                self.broadcast_control(ControlMessage::GroupManifest { manifest });
                self.push_toast(format!("Sala fixa '{}' criada.", room.name), false);
            }
            Err(e) => self.push_toast(format!("Erro ao criar sala fixa: {e}"), true),
        }
    }

    pub fn rename_fixed_room(&mut self, room_id: RoomId, new_name: &str) {
        match self
            .core
            .rename_fixed_room(room_id, new_name, &self.signing_key, Self::now_unix())
        {
            Ok(manifest) => {
                let _ = self.store.save_group(&manifest);
                self.broadcast_control(ControlMessage::GroupManifest { manifest });
                self.push_toast("Sala fixa renomeada.", false);
            }
            Err(e) => self.push_toast(format!("Erro ao renomear sala: {e}"), true),
        }
    }

    pub fn delete_fixed_room(&mut self, room_id: RoomId) {
        match self
            .core
            .delete_fixed_room(room_id, &self.signing_key, Self::now_unix())
        {
            Ok(manifest) => {
                let _ = self.store.save_group(&manifest);
                self.broadcast_control(ControlMessage::GroupManifest { manifest });
                self.push_toast("Sala fixa excluída.", false);
            }
            Err(e) => self.push_toast(format!("Erro ao excluir sala: {e}"), true),
        }
    }

    pub fn pass_leader(&mut self, next: PeerId) {
        let Some(id) = self.core.active_room else {
            return;
        };
        let Some(room) = self.core.room(id) else {
            return;
        };
        if room.leader != self.core.local_peer_id || !self.core.present(next, id) {
            return;
        }
        let revision = room.revision;
        let msg = ControlMessage::TransferLeader {
            room_id: id,
            revision,
            next,
        };
        if self.core.temp_rooms.contains_key(&id) {
            if self.apply_leader(self.core.local_peer_id, id, revision, next) {
                self.broadcast_control(msg);
            }
        } else if self.core.is_owner() {
            self.apply_leader(self.core.local_peer_id, id, revision, next);
        } else if let Some(owner) = self.core.manifest.as_ref().map(|m| m.body.owner_id) {
            if self
                .core
                .peers
                .get(&owner)
                .is_some_and(|p| p.status == PeerStatus::Online)
            {
                self.send_control(owner, msg);
                self.push_toast("Transferência solicitada ao dono do grupo.", false);
            } else {
                self.push_toast(
                    "O dono do grupo precisa estar online para alterar salas fixas.",
                    true,
                );
            }
        }
    }

    fn apply_leader(&mut self, from: PeerId, room: RoomId, revision: u64, next: PeerId) -> bool {
        match self.core.transfer_leader(
            from,
            room,
            revision,
            next,
            &self.signing_key,
            Self::now_unix(),
        ) {
            Ok(Some(manifest)) => {
                if let Err(e) = self.store.save_group(&manifest) {
                    self.push_toast(format!("Não foi possível salvar a liderança: {e}"), true);
                }
                self.broadcast_control(ControlMessage::GroupManifest { manifest });
            }
            Ok(None) => {}
            Err(_) => return false,
        }
        if self.core.active_room == Some(room) {
            self.push_toast("Liderança da sala transferida.", false);
        }
        true
    }

    pub fn cut_stream(&self, target: PeerId) {
        if let Some(id) = self.core.active_room
            && let Some(room) = self.core.room(id)
            && room.leader == self.core.local_peer_id
            && self.core.present(target, id)
            && let Some(info) = self
                .core
                .peers
                .get(&target)
                .and_then(|p| p.publishing.as_ref())
            && info.room_id == id
        {
            self.send_control(
                target,
                ControlMessage::StopBroadcast {
                    room_id: id,
                    revision: room.revision,
                    stream_id: info.stream_id,
                },
            );
        }
    }

    pub fn create_temp_room(&mut self, name: &str) {
        match self.core.create_temp_room(name, self.now_ms()) {
            Ok(def) => {
                self.stop_local_share();
                self.stop_viewing();
                self.broadcast_control(ControlMessage::RoomCreated { room: def.clone() });
                self.broadcast_presence();
                self.push_toast(format!("Sala temporária '{}' criada.", def.name), false);
            }
            Err(e) => self.push_toast(format!("Erro ao criar sala temporária: {e}"), true),
        }
    }

    pub fn join_room(&mut self, room_id: RoomId) {
        let prev_stream = self.core.active_local_stream().cloned();
        if prev_stream.is_some() {
            self.stop_local_share();
        }
        self.stop_viewing();
        match self.core.join_room(room_id, self.now_ms()) {
            Ok(closed_opt) => {
                if let Some(closed) = closed_opt {
                    self.broadcast_control(ControlMessage::RoomClosed {
                        room_id: closed.room_id,
                        reason: closed.reason,
                    });
                }
                self.broadcast_control(ControlMessage::RoomJoin {
                    room_id,
                    session_id: self.core.local_session_id,
                });
                self.broadcast_presence();
            }
            Err(e) => self.push_toast(format!("Não foi possível entrar na sala: {e}"), true),
        }
    }

    pub fn leave_room(&mut self) {
        let prev_room = self.core.active_room;
        self.stop_local_share();
        self.stop_viewing();
        if let Some(closed) = self.core.leave_room(self.now_ms()) {
            self.broadcast_control(ControlMessage::RoomClosed {
                room_id: closed.room_id,
                reason: closed.reason.clone(),
            });
            self.push_toast(
                format!(
                    "Sala temporária '{}' encerrada ({}).",
                    closed.room_name, closed.reason
                ),
                false,
            );
        } else if let Some(room_id) = prev_room {
            self.broadcast_control(ControlMessage::RoomLeave { room_id });
        }
        self.broadcast_presence();
    }

    pub fn refresh_capture_sources(&mut self) {
        self.share_sources.clear();
        match CaptureSession::list_sources() {
            Ok(sources) => self.share_sources = sources,
            Err(e) => self.push_toast(format!("Falha ao listar telas/janelas: {e}"), true),
        }
    }

    /// Explicitly starts WGC capture + single H.264 encoder ONLY after user picks source and clicks Confirm.
    pub fn start_local_share(
        &mut self,
        source: CaptureSource,
        preset: VideoPreset,
        sound: Option<sincro_win::audio::Source>,
    ) {
        let cursor = self.settings.capture_cursor;
        self.start_publisher(source, preset, sound, move |source| {
            let capture = CaptureSession::start(source, cursor, preset.target_fps())?;
            Ok((capture.slot(), capture))
        });
    }

    fn start_publisher<T>(
        &mut self,
        source: CaptureSource,
        preset: VideoPreset,
        sound: Option<sincro_win::audio::Source>,
        start_capture: impl FnOnce(
            &CaptureSource,
        ) -> Result<(Arc<sincro_win::LatestFrameSlot>, T), String>
        + Send
        + 'static,
    ) {
        if self.core.active_room.is_none() {
            self.push_toast("Entre em uma sala antes de compartilhar sua tela.", true);
            return;
        }
        self.stop_local_share();

        let (w, h) = preset.fit_even_dimensions(
            if source.width > 0 { source.width } else { 1920 },
            if source.height > 0 {
                source.height
            } else {
                1080
            },
        );
        let info = match self
            .core
            .start_local_share(preset, w, h, source.name.clone())
        {
            Ok(i) => i,
            Err(e) => {
                self.push_toast(format!("Não foi possível iniciar transmissão: {e}"), true);
                return;
            }
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let force_idr = Arc::new(AtomicBool::new(true));
        let local_preview = Arc::new(AtomicBool::new(
            self.local_preview_enabled && self.core.currently_viewing_stream().is_none(),
        ));
        let subscribers = Arc::new(Mutex::new(Vec::<(PeerId, bool)>::new()));

        let stop_c = stop_flag.clone();
        let idr_c = force_idr.clone();
        let relay_rtt_ms = Arc::new(AtomicU32::new(0));
        let relay_c = relay_rtt_ms.clone();
        if let Ok(mut m) = self.metrics.lock() {
            m.tx_format = None;
            m.tx_fps = 0.0;
            m.tx_kbps = 0;
        }
        let preview_c = local_preview.clone();
        let subs_c = subscribers.clone();
        let net_cmd = self.net_cmd.clone();
        let preview_slot = self.video_slot.clone();
        let metrics = self.metrics.clone();
        let stream_id = info.stream_id;
        let config_epoch = info.config_epoch;

        let join = std::thread::Builder::new()
            .name("sincro-wgc-publisher".into())
            .spawn(move || {
                let (slot, _capture) = match start_capture(&source) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::error!(err = %e, "falha ao iniciar WGC");
                        return;
                    }
                };
                let mut encoder = match H264Encoder::new(preset, true) {
                    Ok(enc) => enc,
                    Err(e) => {
                        tracing::error!(err = %e, "falha ao abrir encoder H.264");
                        return;
                    }
                };
                if let Ok(mut m) = metrics.lock() {
                    m.encoder_name = encoder.name().to_string();
                    m.encoder_hardware = encoder.is_hardware();
                }

                let started = Instant::now();
                let mut seq = 1u64;
                let mut quality = RelayQuality::default();
                let mut latest = None;
                let mut last_input = Instant::now() - Duration::from_secs(1);
                let mut fps_win = Instant::now();
                let mut frames_in_win = 0u32;
                let mut bytes_in_win = 0usize;

                while !stop_c.load(Ordering::Acquire) {
                    if slot.is_closed() {
                        tracing::info!("fonte de captura fechada pelo sistema");
                        break;
                    }

                    let current_subs: Vec<PeerId> = subs_c
                        .lock()
                        .map(|g| g.iter().map(|(id, _)| *id).collect())
                        .unwrap_or_default();
                    let want_preview = preview_c.load(Ordering::Acquire);

                    // WGC may only produce one frame for a static window. Keep the latest for late viewers.
                    if current_subs.is_empty() && !want_preview {
                        std::thread::sleep(Duration::from_millis(40));
                        continue;
                    }
                    let previous = quality.current;
                    let profile = quality.update(relay_c.load(Ordering::Acquire), Instant::now());
                    if profile != previous {
                        drop(encoder);
                        let next = if let Some(rate) = profile {
                            H264Encoder::for_relay(preset, rate)
                        } else {
                            H264Encoder::new(preset, true)
                        };
                        match next {
                            Ok(enc) => {
                                encoder = enc;
                                fps_win = Instant::now();
                                frames_in_win = 0;
                                bytes_in_win = 0;
                                if let Ok(mut m) = metrics.lock() {
                                    m.encoder_name = encoder.name().to_string();
                                    m.encoder_hardware = encoder.is_hardware();
                                }
                            }
                            Err(err) => {
                                tracing::error!(%err, "falha ao adaptar vídeo à rota");
                                break;
                            }
                        }
                    }
                    if let Some(rate) = profile {
                        let interval = Duration::from_secs_f64(1.0 / f64::from(rate.fps()));
                        if let Some(wait) = interval.checked_sub(last_input.elapsed()) {
                            std::thread::sleep(wait);
                            continue;
                        }
                    }
                    if let Some(frame) = slot.wait_frame(Duration::from_millis(40)) {
                        latest = Some(frame);
                    } else if current_subs.is_empty()
                        || last_input.elapsed() < Duration::from_millis(200)
                    {
                        continue;
                    }
                    let Some(frame) = latest.as_ref() else {
                        continue;
                    };
                    if slot.is_closed() || stop_c.load(Ordering::Acquire) {
                        break;
                    }
                    last_input = Instant::now();

                    if idr_c.swap(false, Ordering::AcqRel) {
                        encoder.request_keyframe();
                    }

                    match encoder.encode_bgra(&frame.bgra, frame.width, frame.height) {
                        Ok(aus) => {
                            for au in aus {
                                if let Ok(mut m) = metrics.lock() {
                                    m.tx_format = Some((
                                        au.height,
                                        profile.map_or(preset.target_fps(), RelayProfile::fps),
                                    ));
                                }
                                let shared = Arc::new(au.data);
                                bytes_in_win += shared.len();
                                frames_in_win += 1;

                                if !current_subs.is_empty()
                                    && let Some(cmd) = &net_cmd
                                {
                                    let _ = cmd.try_send(NetCommand::FanoutVideo {
                                        viewers: current_subs.clone(),
                                        stream_id,
                                        epoch: config_epoch,
                                        frame_seq: seq,
                                        capture_pts_us: started.elapsed().as_micros() as u64,
                                        is_idr: au.is_idr,
                                        has_sps_pps: au.has_sps_pps,
                                        access_unit: shared.clone(),
                                    });
                                }

                                seq += 1;
                            }
                            if want_preview && preview_c.load(Ordering::Acquire) {
                                let (w, h, bgra) = encoder.preview_bgra(frame);
                                preview_slot.put_bgra(w, h, bgra);
                            }
                        }
                        Err(e) => {
                            tracing::warn!(err = %e, "erro no encoder H.264");
                        }
                    }

                    let elapsed = fps_win.elapsed().as_secs_f32();
                    if elapsed >= 1.0 {
                        if let Ok(mut m) = metrics.lock() {
                            m.tx_fps = frames_in_win as f32 / elapsed;
                            m.tx_kbps = ((bytes_in_win as f32 * 8.0) / elapsed / 1000.0) as u32;
                        }
                        frames_in_win = 0;
                        bytes_in_win = 0;
                        fps_win = Instant::now();
                    }
                }
            })
            .ok();

        if join.is_none() {
            self.core.stop_local_share();
            self.push_toast("Não foi possível iniciar a captura.", true);
            return;
        }
        let audio_stop = Arc::new(AtomicBool::new(false));
        let audio = if let (Some(sound), Some(cmd)) = (sound, self.net_cmd.clone()) {
            let stop = audio_stop.clone();
            let listeners = subscribers.clone();
            match std::thread::Builder::new()
                .name("sincro-som".into())
                .spawn(move || {
                    sincro_win::audio::capture(&sound, &stop, |encoded, raw| {
                        if let Ok(ids) = listeners.lock()
                            && !ids.is_empty()
                        {
                            let packet = Bytes::copy_from_slice(encoded);
                            for &(to, opus) in ids.iter() {
                                if cmd.capacity() > 32 {
                                    let _ = cmd.try_send(NetCommand::SendControl {
                                        to,
                                        message: if opus {
                                            ControlMessage::Opus {
                                                stream_id,
                                                packet: packet.clone(),
                                            }
                                        } else {
                                            ControlMessage::Audio {
                                                stream_id,
                                                pcm: Bytes::copy_from_slice(raw),
                                            }
                                        },
                                    });
                                }
                            }
                        }
                    })
                    .map_err(|e| e.to_string())
                }) {
                Ok(handle) => Some(handle),
                Err(e) => {
                    self.push_toast(format!("O som não iniciou: {e}"), true);
                    None
                }
            }
        } else {
            None
        };
        self.publisher = Some(PublisherHandle {
            audio,
            audio_stop,
            stop_flag,
            force_idr,
            relay_rtt_ms,
            local_preview,
            subscribers,
            join,
        });

        self.broadcast_control(ControlMessage::StreamAnnounce { info: info.clone() });
        self.push_toast(
            format!(
                "Transmitindo '{}' ({}).",
                info.source_label,
                info.preset.label()
            ),
            false,
        );
    }

    pub fn sending_audio(&self) -> bool {
        self.publisher
            .as_ref()
            .is_some_and(|p| p.audio.is_some() && !p.audio_stop.load(Ordering::Acquire))
    }

    pub fn stop_audio(&self) {
        if let Some(p) = &self.publisher {
            p.audio_stop.store(true, Ordering::Release);
        }
    }

    pub fn set_local_preview(&mut self, enabled: bool) {
        self.local_preview_enabled = enabled;
        if !enabled && self.core.currently_viewing_stream().is_none() {
            self.video_slot.clear();
        }
    }

    pub fn stop_local_share(&mut self) {
        self.stop_local_share_internal(true);
    }

    fn stop_local_share_internal(&mut self, announce: bool) {
        if let Some(mut handle) = self.publisher.take() {
            handle.stop();
        }
        if let Some(prev) = self.core.stop_local_share()
            && announce
        {
            self.broadcast_control(ControlMessage::StreamEnded {
                stream_id: prev.stream_id,
                room_id: prev.room_id,
            });
            self.push_toast("Transmissão encerrada.", false);
        }
        if self.core.currently_viewing_stream().is_none() {
            self.video_slot.clear();
        }
    }

    pub fn watch_stream(&mut self, stream_id: StreamId) {
        self.stop_viewing();
        let Some(room_id) = self.core.active_room else {
            return;
        };
        match self.core.start_viewing(stream_id) {
            Ok(publisher_id) => {
                if let Some(p) = &self.publisher {
                    p.local_preview.store(false, Ordering::Release);
                }
                self.viewer_publisher = Some(publisher_id);
                self.decoder = None;
                self.video_slot.clear();
                self.watch_started = Instant::now();
                self.last_keyframe_req_sent =
                    self.watch_started - Duration::from_millis(MIN_KEYFRAME_INTERVAL_MS);
                if let Ok(mut m) = self.metrics.lock() {
                    m.rx_frames_decoded = 0;
                    m.decode_failed = false;
                    m.rx_fps = 0.;
                }
                if self.submit(NetCommand::SetActiveViewStream {
                    stream_id: Some(stream_id),
                }) && self.submit(NetCommand::SendControl {
                    to: publisher_id,
                    message: ControlMessage::SubscribeStream { stream_id, room_id },
                }) {
                    self.record(publisher_id, Stage::WatchRequested);
                } else {
                    self.record(publisher_id, Stage::QueueFailed);
                    self.stop_viewing();
                    self.core.view_phase = ViewPhase::Failed(
                        "Não foi possível pedir o vídeo. Tente assistir de novo.".into(),
                    );
                }
            }
            Err(e) => self.push_toast(format!("Erro ao assistir transmissão: {e}"), true),
        }
    }

    fn request_keyframe(&mut self, from: PeerId, stream_id: StreamId) {
        if self.last_keyframe_req_sent.elapsed() < Duration::from_millis(MIN_KEYFRAME_INTERVAL_MS) {
            return;
        }
        self.last_keyframe_req_sent = Instant::now();
        if self.submit(NetCommand::SendControl {
            to: from,
            message: ControlMessage::KeyframeRequest {
                stream_id,
                reason: "aguardando imagem completa".into(),
            },
        }) {
            self.record(from, Stage::KeyframeRequested);
        }
    }

    fn check_first_picture(&mut self) {
        let Some(from) = self.viewer_publisher else {
            return;
        };
        let (ViewPhase::Subscribing(stream_id) | ViewPhase::Buffering(stream_id)) =
            self.core.view_phase
        else {
            return;
        };
        let Ok(mut metrics) = self.metrics.lock() else {
            return;
        };
        let decoded = metrics.rx_frames_decoded > 0;
        let failed = std::mem::take(&mut metrics.decode_failed);
        drop(metrics);
        if failed {
            self.record(from, Stage::DecodeFailed);
        }
        if decoded {
            self.core.view_phase = ViewPhase::Playing(stream_id);
            self.record(from, Stage::Decoded);
        } else if self.watch_started.elapsed() >= Duration::from_secs(15) {
            self.record(from, Stage::VideoTimeout);
            let message = if self.decoder.is_some() {
                "O vídeo chegou, mas não abriu."
            } else {
                "Nenhuma imagem chegou."
            };
            self.stop_viewing();
            self.core.view_phase = ViewPhase::Failed(format!("{message} Tente assistir de novo."));
        } else if matches!(self.core.view_phase, ViewPhase::Buffering(_))
            && self.last_keyframe_req_sent.elapsed() >= Duration::from_secs(2)
        {
            self.request_keyframe(from, stream_id);
        }
    }

    pub fn stop_viewing(&mut self) {
        self.playback = None;
        if let Some(stream_id) = self.core.stop_viewing() {
            if let Some(pub_id) = self.viewer_publisher.take() {
                self.send_control(pub_id, ControlMessage::Unsubscribe { stream_id });
            }
            if let Some(cmd) = &self.net_cmd {
                let _ = cmd.try_send(NetCommand::SetActiveViewStream { stream_id: None });
            }
            self.decoder = None;
            if !self.local_preview_enabled {
                self.video_slot.clear();
            }
        }
    }

    fn send_control(&self, to: PeerId, message: ControlMessage) {
        if let Some(cmd) = &self.net_cmd {
            let _ = cmd.try_send(NetCommand::SendControl { to, message });
        }
    }

    fn broadcast_control(&self, message: ControlMessage) {
        if let Some(cmd) = &self.net_cmd {
            let _ = cmd.try_send(NetCommand::BroadcastControl { message });
        }
    }

    fn broadcast_presence(&self) {
        self.broadcast_control(ControlMessage::PresenceUpdate {
            peer_id: self.core.local_peer_id,
            nickname: self.core.local_nickname.clone(),
            active_room: self.core.active_room,
        });
    }

    fn stop_if_isolated(&mut self) {
        if self.core.active_local_stream().is_some()
            && self
                .core
                .peers
                .values()
                .all(|p| p.status == PeerStatus::Offline)
        {
            self.stop_local_share_internal(false);
            self.push_toast(
                "Todos os amigos desconectaram. Confirme a fonte para voltar a transmitir.",
                true,
            );
        }
    }

    fn sync_publisher_subscribers(&self) {
        if let Some(pub_h) = &self.publisher
            && let Ok(mut g) = pub_h.subscribers.lock()
        {
            // A pending ping also captures a growing delay before its reply arrives.
            let relay_rtt = self
                .core
                .local_subscribers
                .iter()
                .filter(|id| matches!(self.routes.get(*id).copied(), Some("Iroh relay" | "Iroh")))
                .map(|id| {
                    let last = self
                        .core
                        .peers
                        .get(id)
                        .and_then(|peer| peer.rtt_ms)
                        .unwrap_or(1);
                    self.pending_pings
                        .values()
                        .filter(|(peer, _)| peer == id)
                        .map(|(_, at)| at.elapsed().as_millis() as u32)
                        .fold(last.max(1), u32::max)
                })
                .max()
                .unwrap_or(0);
            pub_h.relay_rtt_ms.store(relay_rtt, Ordering::Release);
            *g = self
                .core
                .local_subscribers
                .iter()
                .map(|id| (*id, self.opus_peers.contains(id)))
                .collect();
        }
    }

    /// Called on every UI frame (non-blocking) to drain network events and run periodic timers.
    pub fn poll(&mut self) {
        if self
            .firewall_check
            .as_ref()
            .is_some_and(|job| job.is_finished())
            && let Some(job) = self.firewall_check.take()
            && let Ok((ip, status)) = job.join()
            && !self.internet
            && self.bind_ip() == Some(ip)
        {
            self.diagnostics.firewall = Some(status);
        }
        if let Some(token) = &self.pending_invite_sent
            && matches!(
                self.join_status,
                JoinStatus::Connecting | JoinStatus::Queued | JoinStatus::Sent
            )
            && self.join_started.elapsed() > Duration::from_secs(15)
        {
            self.fail_invite(token.owner_id, Stage::Timeout, match self.join_status {
                JoinStatus::Sent => "O pedido saiu deste PC, mas não houve confirmação de recebimento.",
                JoinStatus::Queued => "O pedido ficou na fila. Tente conectar novamente.",
                _ => "Nenhuma conexão confirmada em 15 segundos. Confira se o dono abriu o grupo."
            });
        }
        // Expire old toasts.
        self.toasts
            .retain(|t| t.created_at.elapsed() < Duration::from_secs(7));

        // Limit work per UI tick without retaining a second batch of video frames.
        for _ in 0..128 {
            let Some(ev) = self.net.as_mut().and_then(PeerNode::try_recv_event) else {
                break;
            };
            self.handle_net_event(ev);
        }

        if let Some(p) = &self.publisher {
            p.local_preview.store(
                self.local_preview_enabled && self.core.currently_viewing_stream().is_none(),
                Ordering::Release,
            );
        }
        self.check_first_picture();
        if self.decoder.is_some() && self.core.currently_viewing_stream().is_none() {
            self.decoder = None;
            if !self.local_preview_enabled {
                self.video_slot.clear();
            }
        }

        // Check if publisher capture thread stopped because window/monitor closed.
        if let Some(pub_h) = &self.publisher
            && pub_h.join.as_ref().is_some_and(|j| j.is_finished())
        {
            self.stop_local_share();
            self.push_toast(
                "A fonte capturada foi fechada; transmissão encerrada.",
                false,
            );
        }

        // Periodic 1s core tick.
        if self.last_tick.elapsed() >= Duration::from_secs(1) {
            self.last_tick = Instant::now();
            let now_ms = self.now_ms();
            let active: Vec<_> = self
                .core
                .peers
                .values()
                .filter(|p| p.status != PeerStatus::Offline)
                .map(|p| p.peer_id)
                .collect();
            let closed = self.core.tick(now_ms);
            for peer in active {
                if self
                    .core
                    .peers
                    .get(&peer)
                    .is_some_and(|p| p.status == PeerStatus::Offline)
                {
                    self.record(peer, Stage::Timeout);
                    self.routes.remove(&peer);
                    self.submit(NetCommand::DisconnectPeer {
                        peer_id: peer,
                        reason: "sem resposta".into(),
                    });
                    self.stop_if_isolated();
                }
            }
            for ev in closed {
                self.push_toast(
                    format!("Sala '{}' encerrada: {}", ev.room_name, ev.reason),
                    false,
                );
            }
            self.sync_publisher_subscribers();
            let any_online = !self.internet
                && self
                    .core
                    .peers
                    .values()
                    .any(|p| p.status == PeerStatus::Online);
            self.vpn_state = VpnProvider::compute_state(
                &self.radmin_info,
                self.active_adapter.as_ref(),
                any_online,
            );
        }

        // Heartbeat every 3s + exponential reconnect to known offline peers.
        if self.last_heartbeat_sent.elapsed() >= Duration::from_millis(HEARTBEAT_INTERVAL_MS) {
            self.last_heartbeat_sent = Instant::now();
            let online_ids: Vec<PeerId> = self
                .core
                .peers
                .values()
                .filter(|p| matches!(p.status, PeerStatus::Online | PeerStatus::Suspect))
                .map(|p| p.peer_id)
                .collect();
            for peer_id in online_ids {
                self.ping_nonce = self.ping_nonce.wrapping_add(1);
                let nonce = self.ping_nonce;
                self.pending_pings.insert(nonce, (peer_id, Instant::now()));
                self.send_control(
                    peer_id,
                    ControlMessage::Ping {
                        nonce,
                        sent_at_ms: self.now_ms(),
                    },
                );
            }
            // Prune stale pings.
            self.pending_pings
                .retain(|_, (_, at)| at.elapsed() < Duration::from_secs(20));

            self.connect_known_peers();
        }

        if self.publisher.is_some() && self.core.active_local_stream().is_none() {
            self.stop_local_share_internal(false);
        }
        if let Some(p) = self.publisher.as_mut()
            && p.audio.as_ref().is_some_and(|a| a.is_finished())
            && let Some(thread) = p.audio.take()
            && !matches!(thread.join(), Ok(Ok(())))
        {
            self.push_toast(
                "Som interrompido. Verifique o aplicativo selecionado e reinicie o compartilhamento.",
                true,
            );
        }
        if self.muted || self.core.currently_viewing_stream().is_none() || self.sending_audio() {
            self.playback = None;
        }

        // Monitor network adapter changes every 5s.
        if self.last_adapter_check.elapsed() >= Duration::from_secs(5) {
            self.last_adapter_check = Instant::now();
            self.refresh_vpn();
        }
    }

    fn handle_net_event(&mut self, ev: NetEvent) {
        match ev {
            NetEvent::PeerConnected {
                peer_id,
                public_key,
                transport,
                ..
            } => {
                self.reconnect_backoff
                    .insert(peer_id, (Instant::now() + Duration::from_secs(15), 2));
                if !self.attempts.contains_key(&peer_id) {
                    self.begin_attempt(Some(peer_id), Stage::Incoming);
                }
                self.routes.insert(peer_id, transport);
                if transport == "TLS/TCP"
                    && self
                        .pending_invite_sent
                        .as_ref()
                        .is_some_and(|t| t.owner_id == peer_id)
                {
                    self.record(peer_id, Stage::QuicFailed);
                }
                self.record(
                    peer_id,
                    match transport {
                        "QUIC" => Stage::Quic,
                        "TLS/TCP" => Stage::Tcp,
                        "Iroh direto" => Stage::Direct,
                        "Iroh relay" => Stage::Relay,
                        _ => Stage::Iroh,
                    },
                );
                self.record(peer_id, Stage::Authenticated);
                if let Some(invite) = &self.pending_invite_sent
                    && invite.owner_public_key == public_key
                    && invite.owner_id == peer_id
                {
                    if let InviteRoute::Iroh { reference, issued } = invite.route {
                        self.send_control(
                            peer_id,
                            ControlMessage::InviteContext { reference, issued },
                        );
                    }
                    if self.submit(NetCommand::SendControl {
                        to: peer_id,
                        message: ControlMessage::MemberInvite {
                            group_id: invite.group_id,
                            applicant_peer_id: self.core.local_peer_id,
                            applicant_public_key: self.core.local_public_key,
                            nickname: self.core.local_nickname.clone(),
                        },
                    }) {
                        self.join_status = JoinStatus::Queued;
                        self.record(peer_id, Stage::Queued);
                    } else {
                        self.fail_invite(
                            peer_id,
                            Stage::QueueFailed,
                            "A conexão abriu, mas a fila não aceitou o pedido.",
                        );
                    }
                    return;
                }
                if let Some(manifest) = &self.core.manifest
                    && manifest.is_member_approved(peer_id)
                {
                    let quic_port = self
                        .net
                        .as_ref()
                        .map(|n| n.quic_addr.port())
                        .unwrap_or(self.settings.quic_port);
                    self.send_control(
                        peer_id,
                        ControlMessage::Hello {
                            protocol_major: PROTOCOL_MAJOR,
                            protocol_minor: PROTOCOL_MINOR,
                            group_id: manifest.body.group_id,
                            peer_id: self.core.local_peer_id,
                            session_id: self.core.local_session_id,
                            nickname: self.core.local_nickname.clone(),
                            quic_port,
                            tcp_port: self.tcp_listen_port(),
                            manifest_revision: manifest.body.revision,
                            supports_datagrams: transport != "TLS/TCP",
                        },
                    );
                }
            }
            NetEvent::PeerDisconnected { peer_id, reason } => {
                self.core.pending_applicants.remove(&peer_id);
                self.reconnect_backoff.remove(&peer_id);
                self.routes.remove(&peer_id);
                self.fail_invite(
                    peer_id,
                    Stage::Disconnected,
                    "A conexão com o dono foi encerrada.",
                );
                self.attempts.remove(&peer_id);
                self.opus_peers.remove(&peer_id);
                self.core.set_peer_room(peer_id, None, self.now_ms());
                let was_connected = self
                    .core
                    .peers
                    .get(&peer_id)
                    .is_some_and(|p| p.status != PeerStatus::Offline);
                if let Some(peer) = self.core.peers.get_mut(&peer_id) {
                    peer.status = PeerStatus::Offline;
                    peer.active_room = None;
                    peer.publishing = None;
                }
                self.core.remove_viewer_subscriber(peer_id);
                self.sync_publisher_subscribers();
                if was_connected {
                    self.stop_if_isolated();
                }
                if self.viewer_publisher == Some(peer_id) {
                    self.viewer_publisher = None;
                    self.core.view_phase =
                        ViewPhase::Ended(format!("Emissor desconectado ({reason})"));
                }
            }
            NetEvent::ControlReceived {
                from,
                from_public_key,
                remote_ip,
                protocol_minor,
                message,
            } => {
                self.handle_control_message(
                    from,
                    from_public_key,
                    remote_ip,
                    protocol_minor,
                    message,
                );
            }
            NetEvent::VideoFrameReceived {
                from,
                frame,
                needs_keyframe,
            } => {
                if self.viewer_publisher != Some(from)
                    || self.core.currently_viewing_stream() != Some(frame.stream_id)
                {
                    return;
                }
                if self.decoder.is_none() {
                    self.record(from, Stage::VideoReceived);
                }
                if needs_keyframe || (self.decoder.is_none() && !frame.is_idr) {
                    if let Some(decoder) = &self.decoder {
                        decoder.flush();
                    }
                    self.request_keyframe(from, frame.stream_id);
                }
                self.decoder
                    .get_or_insert_with(|| {
                        DecoderWorker::spawn(self.video_slot.clone(), self.metrics.clone())
                    })
                    .push_frame(frame.data, frame.is_idr);
            }
            NetEvent::DiscoveryHint {
                peer_id,
                addr,
                tcp_port,
            } => {
                // Only connect if peer is already approved in our manifest and currently offline.
                let is_approved_offline = self
                    .core
                    .manifest
                    .as_ref()
                    .is_some_and(|m| m.is_member_approved(peer_id))
                    && self
                        .core
                        .peers
                        .get(&peer_id)
                        .is_none_or(|p| p.status == PeerStatus::Offline);
                if is_approved_offline
                    && !self.internet
                    && self
                        .reconnect_backoff
                        .get(&peer_id)
                        .is_none_or(|(due, _)| Instant::now() >= *due)
                {
                    self.begin_attempt(Some(peer_id), Stage::Reconnect);
                    self.reconnect_backoff
                        .insert(peer_id, (Instant::now() + Duration::from_secs(15), 2));
                    let expected = self
                        .core
                        .manifest
                        .as_ref()
                        .and_then(|m| m.member_public_key(peer_id));
                    if let Some(cmd) = &self.net_cmd {
                        let _ = cmd.try_send(NetCommand::ConnectPeer {
                            addr,
                            expected_key: expected,
                            tcp_fallback: Some(SocketAddr::new(addr.ip(), tcp_port)),
                        });
                    }
                }
            }
            NetEvent::InviteWritten { peer_id } => {
                if self
                    .pending_invite_sent
                    .as_ref()
                    .is_some_and(|t| t.owner_id == peer_id)
                    && self.join_status == JoinStatus::Queued
                {
                    self.join_status = JoinStatus::Sent;
                    self.record(peer_id, Stage::Written);
                }
            }
            NetEvent::InviteDropped { peer_id } => {
                self.fail_invite(
                    peer_id,
                    Stage::QueueFailed,
                    "O pedido não pôde ser enviado. Tente novamente.",
                );
            }
            NetEvent::RouteChanged { peer_id, transport } => {
                if let Some(route) = self.routes.get_mut(&peer_id) {
                    *route = transport;
                    self.sync_publisher_subscribers();
                    self.record(
                        peer_id,
                        match transport {
                            "Iroh direto" => Stage::Direct,
                            "Iroh relay" => Stage::Relay,
                            _ => Stage::Iroh,
                        },
                    );
                }
            }
            NetEvent::ConnectFailed {
                expected_key,
                stage,
                reason,
            } => {
                let (event, text) = if stage.ends_with("_auth") {
                    (
                        Stage::AuthFailed,
                        "Não foi possível confirmar a identidade do dono. Confira o convite.",
                    )
                } else if self.internet {
                    (
                        Stage::Unreachable,
                        "O Iroh não conseguiu chegar ao dono. Confira a internet e se o grupo está aberto.",
                    )
                } else {
                    (
                        Stage::Unreachable,
                        "Conexão pela VPN sem sucesso. Confiram se estão na mesma rede e se o dono abriu o grupo.",
                    )
                };
                tracing::warn!(stage,%reason,"falha de conexão");
                if let Some(key) = expected_key {
                    let peer = PeerId::from_public_key(&key);
                    if !self.routes.contains_key(&peer) {
                        if stage.starts_with("tcp_") {
                            self.record(peer, Stage::QuicFailed);
                            self.record(
                                peer,
                                if stage == "tcp_connect" {
                                    Stage::TcpFailed
                                } else {
                                    Stage::Tcp
                                },
                            );
                        }
                        self.fail_invite(peer, event, text);
                        if let Some((due, delay)) = self.reconnect_backoff.get_mut(&peer) {
                            *due = Instant::now() + Duration::from_secs(*delay);
                        }
                    }
                } else {
                    self.diagnostics.record(self.attempt, self.internet, event);
                    self.push_toast(text, true);
                }
            }
            NetEvent::Diagnostic { stage, reason } => {
                tracing::warn!(stage,%reason,"diagnóstico de rede");
                let stage = match stage {
                    "tcp_bind" => Stage::TcpUnavailable,
                    "udp_bind" => Stage::DiscoveryUnavailable,
                    "control_queue" => Stage::QueueFailed,
                    s if s.ends_with("_auth") => Stage::AuthFailed,
                    "iroh_relay" => Stage::RelayUnavailable,
                    "quic_connect" => Stage::QuicFailed,
                    _ => Stage::Unreachable,
                };
                self.diagnostics.record(self.attempt, self.internet, stage);
            }
            NetEvent::Error(msg) => self.push_toast(msg, true),
        }
    }

    fn handle_control_message(
        &mut self,
        from: PeerId,
        from_pubkey: [u8; 32],
        remote_ip: IpAddr,
        frame_minor: u16,
        message: ControlMessage,
    ) {
        if let ControlMessage::Hello { group_id, .. }
        | ControlMessage::MemberInvite { group_id, .. } = &message
            && let Some(closed) = self
                .closures_in_mode()
                .find(|c| c.proof.body.group_id == *group_id && c.contacts.contains(&from_pubkey))
        {
            self.send_control(
                from,
                ControlMessage::GroupManifest {
                    manifest: closed.proof.clone(),
                },
            );
            return;
        }
        let is_approved = self
            .core
            .manifest
            .as_ref()
            .is_some_and(|m| m.member_public_key(from) == Some(from_pubkey));

        match message {
            ControlMessage::InviteContext { reference, issued } => {
                if self.internet
                    && self.core.is_owner()
                    && let Some(id) = self.attempts.get(&from)
                {
                    self.diagnostics.correlate(*id, reference, issued);
                }
                return;
            }
            ControlMessage::InviteReceived { group_id } => {
                if self
                    .pending_invite_sent
                    .as_ref()
                    .is_some_and(|i| i.owner_public_key == from_pubkey && i.group_id == group_id)
                    && matches!(self.join_status, JoinStatus::Queued | JoinStatus::Sent)
                {
                    self.join_status = JoinStatus::Received;
                    self.record(from, Stage::Received);
                }
                return;
            }
            ControlMessage::GroupManifest { manifest } if manifest.is_closed() => {
                if is_approved {
                    self.receive_closure(manifest);
                } else if self.pending_invite_sent.as_ref().is_some_and(|i| {
                    i.owner_public_key == from_pubkey && i.group_id == manifest.body.group_id
                }) && manifest.body.owner_public_key == from_pubkey
                    && manifest.verify().is_ok()
                {
                    if let Some(group) = self.saved_groups.iter().find(|g| manifest.closes(g)) {
                        match self.store.record_closure(group, manifest, false) {
                            Ok(closed) => self.closed_groups.push(closed),
                            Err(err) => {
                                self.push_toast(err.to_string(), true);
                                return;
                            }
                        }
                    }
                    self.home();
                    self.push_toast("O dono encerrou este grupo.", true);
                }
                return;
            }
            ControlMessage::Error { code, .. }
                if self
                    .pending_invite_sent
                    .as_ref()
                    .is_some_and(|i| i.owner_public_key == from_pubkey) =>
            {
                if code == "GROUP" {
                    self.fail_invite(
                        from,
                        Stage::WrongGroup,
                        "O dono está em outro grupo. Peça para abrir o grupo deste convite.",
                    );
                } else {
                    self.fail_invite(
                        from,
                        Stage::Rejected,
                        "O dono não aceitou o pedido de entrada.",
                    );
                }
                self.push_toast(if code == "GROUP" {
                    "O dono está em outro grupo. Peça para abrir o grupo do convite e tente de novo."
                } else {
                    "O dono não conseguiu receber o pedido."
                }, true);
                return;
            }
            ControlMessage::MemberInvite {
                group_id,
                applicant_peer_id,
                applicant_public_key,
                nickname,
            } => {
                if applicant_peer_id != from || applicant_public_key != from_pubkey {
                    return;
                }
                self.record(from, Stage::Received);
                if self.core.group_id() != Some(group_id) || !self.core.is_owner() {
                    self.record(from, Stage::WrongGroup);
                    self.send_control(
                        from,
                        ControlMessage::Error {
                            code: "GROUP".into(),
                            message: "Peça ao dono para abrir o grupo deste convite.".into(),
                        },
                    );
                    return;
                }
                if let Some(manifest) = &self.core.manifest
                    && manifest.member_public_key(from) == Some(from_pubkey)
                {
                    self.send_control(
                        from,
                        ControlMessage::MemberApproved {
                            manifest: manifest.clone(),
                        },
                    );
                    return;
                }
                if self
                    .core
                    .record_applicant(from, from_pubkey, nickname.clone(), self.now_ms())
                    .is_ok()
                {
                    if frame_minor >= sincro_protocol::INVITE_RECEIPT_MINOR {
                        self.send_control(from, ControlMessage::InviteReceived { group_id });
                    }
                    self.push_toast(
                        format!(
                            "Novo pedido de entrada de '{}' ({}). Confira o fingerprint para aprovar.",
                            nickname,
                            from.fingerprint()
                        ),
                        false,
                    );
                }
                return;
            }
            ControlMessage::MemberApproved { manifest } => {
                if let Some(invite) = &self.pending_invite_sent
                    && from == invite.owner_id
                    && from_pubkey == invite.owner_public_key
                    && manifest.is_member_approved(self.core.local_peer_id)
                    && manifest.body.group_id == invite.group_id
                    && manifest.body.owner_public_key == invite.owner_public_key
                {
                    if let Some(existing) = self
                        .saved_groups
                        .iter()
                        .find(|g| g.body.group_id == invite.group_id)
                        && (existing.body.owner_public_key != invite.owner_public_key
                            || manifest.body.revision < existing.body.revision)
                    {
                        self.fail_invite(
                            from,
                            Stage::Rejected,
                            "Convite incompatível com o grupo salvo.",
                        );
                        self.push_toast(
                            "O convite não corresponde à versão salva deste grupo.",
                            true,
                        );
                        return;
                    }
                    match self.core.apply_manifest(manifest.clone()) {
                        Ok(_) => {
                            let saved = self.store.save_group(&manifest);
                            if saved.is_ok()
                                && let Some(existing) = self
                                    .saved_groups
                                    .iter()
                                    .find(|g| g.body.group_id == invite.group_id)
                            {
                                let _ = self.store.delete_saved(existing);
                            }
                            if let InviteRoute::Vpn { addr, tcp_port } = invite.route {
                                self.remember_peer_endpoint(
                                    from,
                                    SocketAddr::new(remote_ip, addr.port()),
                                    tcp_port,
                                );
                            }
                            self.remember_mode(manifest.body.group_id);
                            self.record(from, Stage::Approved);
                            self.saved_groups.clear();
                            self.pending_invite_sent = None;
                            self.sync_network_trust();
                            if let Err(e) = saved {
                                self.push_toast(format!("Falha ao guardar o grupo. {e}"), true);
                            }
                            self.push_toast(
                                format!(
                                    "Aprovado no grupo '{}'! Salas sincronizadas.",
                                    manifest.body.group_name
                                ),
                                false,
                            );
                            // Re-initiate normal Hello now that we hold the signed manifest.
                            let quic_port = self
                                .net
                                .as_ref()
                                .map(|n| n.quic_addr.port())
                                .unwrap_or(self.settings.quic_port);
                            self.send_control(
                                from,
                                ControlMessage::Hello {
                                    protocol_major: PROTOCOL_MAJOR,
                                    protocol_minor: PROTOCOL_MINOR,
                                    group_id: manifest.body.group_id,
                                    peer_id: self.core.local_peer_id,
                                    session_id: self.core.local_session_id,
                                    nickname: self.core.local_nickname.clone(),
                                    quic_port,
                                    tcp_port: self.tcp_listen_port(),
                                    manifest_revision: manifest.body.revision,
                                    supports_datagrams: true,
                                },
                            );
                        }
                        Err(e) => self.push_toast(format!("Manifesto rejeitado: {e}"), true),
                    }
                }
                return;
            }
            _ => {}
        }

        if !is_approved {
            tracing::warn!(peer = %from, "mensagem de controle descartada de par não aprovado");
            return;
        }

        // An approved friend can be in a different group on the same connection mode.
        if !matches!(
            message,
            ControlMessage::Hello { .. }
                | ControlMessage::HelloAck { .. }
                | ControlMessage::Error { .. }
        ) && !self
            .core
            .peers
            .get(&from)
            .is_some_and(|p| p.status != PeerStatus::Offline)
        {
            return;
        }
        let now_ms = self.now_ms();
        match message {
            ControlMessage::Hello {
                protocol_major,
                protocol_minor,
                group_id,
                peer_id,
                session_id,
                nickname,
                quic_port,
                tcp_port,
                manifest_revision,
                ..
            } => {
                if protocol_major != PROTOCOL_MAJOR {
                    self.record(from, Stage::Incompatible);
                    self.send_control(
                        from,
                        ControlMessage::Error {
                            code: "VERSION".into(),
                            message: format!("Versão incompatível (esperada {PROTOCOL_MAJOR}.x)"),
                        },
                    );
                    return;
                }
                let Some(manifest) = self.core.manifest.clone() else {
                    return;
                };
                if group_id != manifest.body.group_id || peer_id != from {
                    self.record(from, Stage::WrongGroup);
                    self.submit(NetCommand::DisconnectPeer {
                        peer_id: from,
                        reason: "grupo incompatível".into(),
                    });
                    return;
                }
                if protocol_minor >= sincro_protocol::OPUS_MINOR {
                    self.opus_peers.insert(from);
                } else {
                    self.opus_peers.remove(&from);
                }
                // The TCP source port can be ephemeral. Only Hello advertises the listening ports.
                let ep = SocketAddr::new(remote_ip, quic_port);
                let _ = self.core.set_peer_online(
                    from,
                    nickname,
                    (!self.internet).then_some(ep),
                    tcp_port,
                    session_id,
                    now_ms,
                );
                self.remember_peer_endpoint(from, ep, tcp_port);
                self.reconnect_backoff.remove(&from);
                self.record(from, Stage::Online);
                self.send_control(
                    from,
                    ControlMessage::HelloAck {
                        protocol_major: PROTOCOL_MAJOR,
                        protocol_minor: PROTOCOL_MINOR,
                        accepted: true,
                        reason: None,
                        group_id: manifest.body.group_id,
                        peer_id: self.core.local_peer_id,
                        session_id: self.core.local_session_id,
                        nickname: self.core.local_nickname.clone(),
                        manifest_revision: manifest.body.revision,
                        supports_datagrams: true,
                    },
                );
                self.sync_state_with_peer(from, manifest_revision);
            }
            ControlMessage::HelloAck {
                protocol_major,
                protocol_minor,
                group_id,
                peer_id,
                accepted,
                reason,
                session_id,
                nickname,
                manifest_revision,
                ..
            } => {
                if protocol_major != PROTOCOL_MAJOR
                    || self.core.group_id() != Some(group_id)
                    || peer_id != from
                {
                    return;
                }
                if !accepted {
                    self.record(from, Stage::Rejected);
                    self.push_toast(
                        format!(
                            "Conexão recusada pelo par: {}",
                            reason.unwrap_or_else(|| "não autorizado".into())
                        ),
                        true,
                    );
                    return;
                }
                if protocol_minor >= sincro_protocol::OPUS_MINOR {
                    self.opus_peers.insert(from);
                } else {
                    self.opus_peers.remove(&from);
                }
                let ep = self.core.peers.get(&from).and_then(|p| p.endpoint);
                let tcp = self
                    .core
                    .peers
                    .get(&from)
                    .map(|p| p.tcp_port)
                    .unwrap_or(self.settings.tcp_fallback_port);
                let _ = self
                    .core
                    .set_peer_online(from, nickname, ep, tcp, session_id, now_ms);
                self.reconnect_backoff.remove(&from);
                self.record(from, Stage::Online);
                self.sync_state_with_peer(from, manifest_revision);
            }
            ControlMessage::Ping { nonce, sent_at_ms } => {
                self.core.record_peer_heartbeat(from, None, now_ms);
                self.send_control(
                    from,
                    ControlMessage::Pong {
                        nonce,
                        echo_sent_at_ms: sent_at_ms,
                    },
                );
            }
            ControlMessage::Pong { nonce, .. } => {
                if self
                    .pending_pings
                    .get(&nonce)
                    .is_some_and(|(id, _)| *id == from)
                    && let Some((_, at)) = self.pending_pings.remove(&nonce)
                {
                    self.core.record_peer_heartbeat(
                        from,
                        Some(at.elapsed().as_millis() as u32),
                        now_ms,
                    );
                }
            }
            ControlMessage::GroupManifest { manifest } => {
                match self.core.apply_manifest(manifest.clone()) {
                    Ok(res) if res.updated => {
                        let _ = self.store.save_group(&manifest);
                        self.sync_network_trust();
                        self.sync_publisher_subscribers();
                        for revoked in res.revoked_peers {
                            if let Some(cmd) = &self.net_cmd {
                                let _ = cmd.try_send(NetCommand::DisconnectPeer {
                                    peer_id: revoked,
                                    reason: "revogado".into(),
                                });
                            }
                        }
                        // Propagate newer manifest to other connected peers.
                        self.broadcast_control(ControlMessage::GroupManifest { manifest });
                    }
                    _ => {}
                }
            }
            ControlMessage::GroupManifestRequest { known_revision, .. } => {
                if let Some(m) = &self.core.manifest
                    && m.body.revision > known_revision
                {
                    self.send_control(
                        from,
                        ControlMessage::GroupManifest {
                            manifest: m.clone(),
                        },
                    );
                }
            }
            ControlMessage::PeerSnapshot { peers } => {
                for ep in peers {
                    if ep.peer_id == self.core.local_peer_id {
                        continue;
                    }
                    if self
                        .core
                        .manifest
                        .as_ref()
                        .is_some_and(|m| m.is_member_approved(ep.peer_id))
                    {
                        self.remember_peer_endpoint(ep.peer_id, ep.quic_addr, ep.tcp_port);
                    }
                }
            }
            ControlMessage::PeerAnnounce { endpoint } => {
                if endpoint.peer_id != self.core.local_peer_id
                    && self
                        .core
                        .manifest
                        .as_ref()
                        .is_some_and(|m| m.is_member_approved(endpoint.peer_id))
                {
                    self.remember_peer_endpoint(
                        endpoint.peer_id,
                        endpoint.quic_addr,
                        endpoint.tcp_port,
                    );
                }
            }
            msg @ (ControlMessage::Audio { stream_id, .. }
            | ControlMessage::Opus { stream_id, .. }) => {
                if self.muted
                    || self.sending_audio()
                    || self.viewer_publisher != Some(from)
                    || self.core.currently_viewing_stream() != Some(stream_id)
                    || !self
                        .core
                        .active_room
                        .is_some_and(|id| self.core.present(from, id))
                {
                    return;
                }
                use sincro_win::audio::Packet;
                let packet = match msg {
                    ControlMessage::Audio { pcm, .. } => Packet::Pcm(pcm),
                    ControlMessage::Opus { packet, .. } => Packet::Opus(packet),
                    _ => return,
                };
                let tx = self.playback.get_or_insert_with(|| {
                    let (tx, rx) = std::sync::mpsc::sync_channel(8);
                    std::thread::spawn(move || {
                        if let Err(err) = sincro_win::audio::playback(rx) {
                            tracing::warn!(%err,"saída de som indisponível");
                        }
                    });
                    tx
                });
                if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) =
                    tx.try_send((packet, self.volume))
                {
                    self.muted = true;
                    self.push_toast(
                        "Não foi possível reproduzir o som. Verifique a saída de áudio.",
                        true,
                    );
                }
            }
            ControlMessage::StopBroadcast {
                room_id,
                revision,
                stream_id,
            } => {
                if self.core.can_stop(from, room_id, revision, stream_id) {
                    self.stop_local_share();
                    self.push_toast("O líder da sala encerrou sua transmissão.", false);
                }
            }
            ControlMessage::TransferLeader {
                room_id,
                revision,
                next,
            } => {
                self.apply_leader(from, room_id, revision, next);
            }
            ControlMessage::RoomCreated { room } => {
                if room.leader != from {
                    return;
                }
                let _ = self.core.register_remote_temp_room(room, now_ms);
            }
            ControlMessage::RoomSnapshot { temp_rooms } => {
                for r in temp_rooms.into_iter().filter(|r| r.leader == from) {
                    let _ = self.core.register_remote_temp_room(r, now_ms);
                }
            }
            ControlMessage::RoomJoin { room_id, .. } => {
                if !self.core.room_exists(room_id) {
                    return;
                }
                let _ = self.core.set_peer_room(from, Some(room_id), now_ms);
                let participants = self
                    .core
                    .participants_in_room(room_id)
                    .into_iter()
                    .map(|(peer_id, nickname, publishing)| RoomParticipantInfo {
                        peer_id,
                        nickname,
                        session_id: self.core.local_session_id,
                        publishing,
                    })
                    .collect();
                self.send_control(
                    from,
                    ControlMessage::RoomJoinAck {
                        room_id,
                        accepted: true,
                        reason: None,
                        participants,
                    },
                );
            }
            ControlMessage::RoomLeave { .. } => {
                let _ = self.core.set_peer_room(from, None, now_ms);
                self.sync_publisher_subscribers();
            }
            ControlMessage::RoomClosed { room_id, reason } => {
                if !self
                    .core
                    .temp_rooms
                    .get(&room_id)
                    .is_some_and(|t| t.definition.leader == from)
                {
                    return;
                }
                self.core.close_temp_room(room_id, &reason);
                self.sync_publisher_subscribers();
            }
            ControlMessage::PresenceUpdate {
                peer_id,
                nickname,
                active_room,
            } => {
                if peer_id == from {
                    if let Some(p) = self.core.peers.get_mut(&from) {
                        p.nickname = nickname;
                        p.last_heartbeat_ms = now_ms;
                    }
                    let _ = self.core.set_peer_room(from, active_room, now_ms);
                    self.sync_publisher_subscribers();
                }
            }
            ControlMessage::StreamAnnounce { info } => {
                if info.publisher_id == from && self.core.present(from, info.room_id) {
                    self.record(from, Stage::StreamAnnounced);
                    self.core.set_peer_stream(from, Some(info));
                }
            }
            ControlMessage::StreamEnded { stream_id, room_id } => {
                if self
                    .core
                    .peers
                    .get(&from)
                    .and_then(|p| p.publishing.as_ref())
                    .is_some_and(|s| s.stream_id == stream_id && s.room_id == room_id)
                {
                    self.core.set_peer_stream(from, None);
                }
            }
            ControlMessage::SubscribeStream { stream_id, room_id } => {
                match self
                    .core
                    .authorize_viewer_subscribe(from, stream_id, room_id)
                {
                    Ok(()) => {
                        self.record(from, Stage::ViewerAccepted);
                        self.sync_publisher_subscribers();
                        if let Some(pub_h) = &self.publisher {
                            pub_h.force_idr.store(true, Ordering::Release);
                        }
                        self.send_control(
                            from,
                            ControlMessage::SubscribeAck {
                                stream_id,
                                accepted: true,
                                reason: None,
                            },
                        );
                    }
                    Err(e) => {
                        self.send_control(
                            from,
                            ControlMessage::SubscribeAck {
                                stream_id,
                                accepted: false,
                                reason: Some(e.to_string()),
                            },
                        );
                    }
                }
            }
            ControlMessage::SubscribeAck {
                stream_id,
                accepted,
                reason,
            } => {
                if self.viewer_publisher == Some(from)
                    && self.core.currently_viewing_stream() == Some(stream_id)
                {
                    if accepted {
                        self.record(from, Stage::WatchAccepted);
                        if matches!(self.core.view_phase, ViewPhase::Subscribing(_)) {
                            self.core.view_phase = ViewPhase::Buffering(stream_id);
                        }
                    } else {
                        self.record(from, Stage::WatchRejected);
                        self.stop_viewing();
                        self.core.view_phase = ViewPhase::Failed(
                            reason.unwrap_or_else(|| "Assinatura recusada".into()),
                        );
                    }
                }
            }
            ControlMessage::Unsubscribe { .. } => {
                self.core.remove_viewer_subscriber(from);
                self.sync_publisher_subscribers();
            }
            ControlMessage::KeyframeRequest { stream_id, .. } => {
                let is_active_stream = self
                    .core
                    .active_local_stream()
                    .is_some_and(|s| s.stream_id == stream_id);
                if is_active_stream && self.core.local_subscribers.contains(&from) {
                    let allow = self.last_keyframe_req_received.get(&from).is_none_or(|t| {
                        t.elapsed() >= Duration::from_millis(MIN_KEYFRAME_INTERVAL_MS)
                    });
                    if allow {
                        self.last_keyframe_req_received.insert(from, Instant::now());
                        if let Some(pub_h) = &self.publisher {
                            pub_h.force_idr.store(true, Ordering::Release);
                        }
                    }
                }
            }
            ControlMessage::Error { code, message } => {
                self.push_toast(format!("Erro do par [{code}]: {message}"), true);
            }
            ControlMessage::RoomJoinAck { .. }
            | ControlMessage::RoomParticipantSnapshot { .. }
            | ControlMessage::StreamConfig { .. }
            | ControlMessage::ReceiverReport { .. }
            | ControlMessage::MemberInvite { .. }
            | ControlMessage::InviteContext { .. }
            | ControlMessage::InviteReceived { .. }
            | ControlMessage::MemberApproved { .. } => {}
        }
    }

    fn sync_state_with_peer(&self, peer_id: PeerId, remote_manifest_rev: u64) {
        if let Some(manifest) = &self.core.manifest {
            if manifest.body.revision > remote_manifest_rev {
                self.send_control(
                    peer_id,
                    ControlMessage::GroupManifest {
                        manifest: manifest.clone(),
                    },
                );
            } else if manifest.body.revision < remote_manifest_rev {
                self.send_control(
                    peer_id,
                    ControlMessage::GroupManifestRequest {
                        group_id: manifest.body.group_id,
                        known_revision: manifest.body.revision,
                    },
                );
            }
        }
        // Gossip known approved endpoints.
        let gossip: Vec<PeerEndpointInfo> = self
            .core
            .peers
            .values()
            .filter_map(|p| {
                p.endpoint.map(|quic_addr| PeerEndpointInfo {
                    peer_id: p.peer_id,
                    nickname: p.nickname.clone(),
                    quic_addr,
                    tcp_port: p.tcp_port,
                    last_seen_unix: Self::now_unix(),
                })
            })
            .collect();
        if !self.internet && !gossip.is_empty() {
            self.send_control(peer_id, ControlMessage::PeerSnapshot { peers: gossip });
        }
        // Share active temp rooms + own presence + own active stream.
        let temp_rooms: Vec<_> = self
            .core
            .temp_rooms
            .values()
            .filter(|t| t.definition.leader == self.core.local_peer_id)
            .map(|t| t.definition.clone())
            .collect();
        if !temp_rooms.is_empty() {
            self.send_control(peer_id, ControlMessage::RoomSnapshot { temp_rooms });
        }
        self.send_control(
            peer_id,
            ControlMessage::PresenceUpdate {
                peer_id: self.core.local_peer_id,
                nickname: self.core.local_nickname.clone(),
                active_room: self.core.active_room,
            },
        );
        if let Some(stream) = self.core.active_local_stream() {
            self.send_control(
                peer_id,
                ControlMessage::StreamAnnounce {
                    info: stream.clone(),
                },
            );
        }
    }

    fn remember_peer_endpoint(&mut self, peer_id: PeerId, quic_addr: SocketAddr, tcp_port: u16) {
        if self.internet {
            return;
        }
        if let Some(p) = self.core.peers.get_mut(&peer_id) {
            p.endpoint = Some(quic_addr);
            p.tcp_port = tcp_port;
            let nick = p.nickname.clone();
            let Some(stored) = &mut self.stored_peers else {
                return;
            };
            stored.peers.insert(
                peer_id.fingerprint(),
                StoredPeerEntry {
                    nickname: nick,
                    quic_addr: Some(quic_addr),
                    tcp_port,
                    last_seen_unix: Self::now_unix(),
                },
            );
            if let Err(err) = self.store.save_peers(stored) {
                self.push_toast(
                    format!("Erro ao guardar endereço para reconexão: {err}"),
                    true,
                );
            }
        }
    }

    pub fn shutdown(&mut self) {
        self.core.phase = AppPhase::Closing;
        self.stop_local_share();
        self.stop_viewing();
        if let Some(room_id) = self.core.active_room {
            self.broadcast_control(ControlMessage::RoomLeave { room_id });
        }
        self.shutdown_network();
        self.decoder = None;
        let _ = self.store.save_settings(&self.settings);
        // IMPORTANT: NEVER close or kill Radmin VPN on exit.
    }

    pub fn available_streams_in_active_room(&self) -> Vec<(String, StreamInfo, bool)> {
        let Some(room_id) = self.core.active_room else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(local) = self.core.active_local_stream()
            && local.room_id == room_id
        {
            out.push((
                format!("{} (você)", self.core.local_nickname),
                local.clone(),
                true,
            ));
        }
        for peer in self.core.peers.values() {
            if peer.status != PeerStatus::Offline
                && peer.active_room == Some(room_id)
                && let Some(s) = &peer.publishing
            {
                out.push((peer.nickname.clone(), s.clone(), false));
            }
        }
        out
    }

    pub fn room_participant_count(&self, room_id: RoomId) -> usize {
        let mut set = BTreeSet::new();
        if self.core.active_room == Some(room_id) {
            set.insert(self.core.local_peer_id);
        }
        for p in self.core.peers.values() {
            if p.status != PeerStatus::Offline && p.active_room == Some(room_id) {
                set.insert(p.peer_id);
            }
        }
        set.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vpn_port(token: &InviteToken) -> u16 {
        let InviteRoute::Vpn { addr, .. } = token.route else {
            panic!("esperado convite VPN")
        };
        addr.port()
    }

    fn local_app(dir: PathBuf) -> AppController {
        let mut app = AppController::load(DataStore::new(dir).unwrap()).unwrap();
        app.internet_ip = Some(Ipv4Addr::LOCALHOST);
        app.active_adapter = Some(NetworkAdapterInfo {
            friendly_name: "loopback".into(),
            description: String::new(),
            ipv4: Ipv4Addr::LOCALHOST,
            luid: 0,
            is_up: true,
            looks_like_radmin: false,
            looks_like_vpn: false,
        });
        app.settings.enable_udp_discovery = false;
        app.settings.quic_port = 0;
        app.settings.tcp_fallback_port = 0;
        app
    }

    fn exchange_until(
        a: &mut AppController,
        b: &mut AppController,
        done: impl Fn(&CoreState, &CoreState) -> bool,
    ) {
        let start = Instant::now();
        while !done(&a.core, &b.core) {
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "peers: {:?} / {:?}",
                a.core.peers,
                b.core.peers
            );
            for app in [&mut *a, &mut *b] {
                while let Some(event) = app.net.as_mut().unwrap().try_recv_event() {
                    app.handle_net_event(event);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    #[ignore = "inicializa a verificação de atualização do aplicativo"]
    fn group_buttons_at_minimum_window_size() {
        use eframe::App;
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut ctrl = local_app(dir.clone());
        ctrl.create_group("Teste", "Ana");
        ctrl.home();
        let local = ctrl.core.local_peer_id;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = crate::ui::SincroApp::new(&cc, ctrl);
        let mut frame = eframe::Frame::_new_kittest();
        let mut draw = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760., 500.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            )
        };
        let mut click = |label: &str| {
            draw(vec![]);
            let tree = draw(vec![]).platform_output.accesskit_update.unwrap();
            let rect = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(label))
                .unwrap_or_else(|| {
                    panic!(
                        "Faltou {label}. {:?}",
                        tree.nodes
                            .iter()
                            .filter_map(|(_, n)| n.label())
                            .collect::<Vec<_>>()
                    )
                })
                .1
                .bounds()
                .unwrap();
            assert!(
                rect.x0 >= 0. && rect.x1 <= 760. && rect.y1 <= 500.,
                "{label} {rect:?}"
            );
            let pos = egui::pos2(
                (rect.x0 + rect.x1) as f32 / 2.,
                (rect.y0 + rect.y1) as f32 / 2.,
            );
            draw(vec![egui::Event::PointerMoved(pos)]);
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            draw(vec![press(true)]);
            draw(vec![press(false)])
        };
        click("Apagar “Teste” · Só você · VPN");
        click("Cancelar");
        click("Teste");
        click("Convidar amigos");
        for (label, prefix) in [
            (
                "Copiar link",
                "https://gabrielmeurer001.github.io/Sincro/#SINCRO1:",
            ),
            ("Copiar código", "SINCRO1:"),
        ] {
            let output = click(label);
            assert!(output.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s.starts_with(prefix) && InviteToken::decode_string(s).is_ok())));
        }
        click("Fechar");
        click("Início: encerra a transmissão e volta aos seus grupos");
        click("Apagar “Teste” · Só você · VPN");
        click("Apagar deste PC");
        let store = DataStore::new(dir.clone()).unwrap();
        assert!(store.saved_groups(local).unwrap().is_empty());
        assert!(store.load_group().unwrap().is_none());
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_delete_only_removes_the_confirmed_copy() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut app = local_app(dir.clone());
        app.active_adapter = None;
        app.create_group("Amigos", "Ana");
        let first = app.core.group_id().unwrap();
        app.home();
        app.create_group("Amigos", "Ana");
        let second = app.core.group_id().unwrap();
        app.delete_saved(first, false);
        assert_eq!(app.core.group_id(), Some(second));
        app.home();
        assert_eq!(app.saved_groups.len(), 2);
        app.delete_saved(first, false);
        let app = local_app(dir.clone());
        assert_eq!(app.saved_groups.len(), 1);
        assert_eq!(app.saved_groups[0].body.group_id, second);
        assert!(app.closed_groups.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_peer_or_full_queue_never_confirms_an_invite() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut guest = local_app(dir.clone());
        let key = SigningKey::generate(&mut rand::rngs::OsRng)
            .verifying_key()
            .to_bytes();
        let owner = PeerId::from_public_key(&key);
        guest.pending_invite_sent = Some(InviteToken {
            version: PROTOCOL_MAJOR,
            group_name: "Teste".into(),
            group_id: uuid::Uuid::new_v4(),
            owner_id: owner,
            owner_public_key: key,
            route: InviteRoute::Vpn {
                addr: "127.0.0.1:45451".parse().unwrap(),
                tcp_port: 45452,
            },
        });
        guest.handle_net_event(NetEvent::ConnectFailed {
            expected_key: Some([9; 32]),
            stage: "tcp_connect",
            reason: "par diferente".into(),
        });
        assert!(guest.join_status == JoinStatus::Connecting);
        let (tx, _rx) = mpsc::channel(1);
        tx.try_send(NetCommand::Shutdown).unwrap();
        guest.net_cmd = Some(tx);
        guest.handle_net_event(NetEvent::PeerConnected {
            peer_id: owner,
            public_key: key,
            remote_addr: "127.0.0.1:45451".parse().unwrap(),
            transport: "QUIC",
            max_datagram_size: Some(1200),
        });
        assert!(guest.join_status == JoinStatus::Failed);
        assert!(guest.join_error.contains("fila"));
        guest.handle_net_event(NetEvent::InviteWritten { peer_id: owner });
        assert!(guest.join_status == JoinStatus::Failed);
        assert!(
            !guest
                .diagnostics
                .preview()
                .unwrap()
                .as_str()
                .contains("127.0.0.1")
        );
        guest.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "usa o retransmissor público n0 com duas identidades descartáveis"]
    fn iroh_rendezvous_with_temporary_profiles() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut owner = AppController::load(DataStore::new(dir.join("one")).unwrap()).unwrap();
        let mut guest = AppController::load(DataStore::new(dir.join("two")).unwrap()).unwrap();
        assert!(
            owner.internet_ip.is_some(),
            "Sem interface IPv4 com rota de internet"
        );
        owner.internet = true;
        owner.create_group("Teste", "A");
        let invite = owner.invite().unwrap().link().unwrap();
        let b = guest.core.local_peer_id;
        let a = owner.core.local_peer_id;
        std::thread::sleep(Duration::from_secs(3));
        guest.join_with_invite(&invite, "B");
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(24) {
            owner.poll();
            guest.poll();
            if owner.core.pending_applicants.contains_key(&b) {
                owner.approve_applicant(b);
            }
            if owner
                .core
                .peers
                .get(&b)
                .is_some_and(|p| p.status == PeerStatus::Online)
                && guest
                    .core
                    .peers
                    .get(&a)
                    .is_some_and(|p| p.status == PeerStatus::Online)
            {
                break;
            }
            if guest.join_status == JoinStatus::Failed && start.elapsed() > Duration::from_secs(12)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let ok = owner
            .core
            .peers
            .get(&b)
            .is_some_and(|p| p.status == PeerStatus::Online)
            && guest
                .core
                .peers
                .get(&a)
                .is_some_and(|p| p.status == PeerStatus::Online);
        eprintln!(
            "Dono {} · Convidado {} · {:?} · {}",
            owner.diagnostics.summary(),
            guest.diagnostics.summary(),
            guest.routes.get(&a),
            guest.join_error
        );
        owner.shutdown();
        guest.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(ok, "Os dois perfis não confirmaram presença.");
    }

    #[test]
    #[ignore = "usa H.264 do Windows e dois perfis temporários, sem capturar a tela"]
    fn iroh_watch_decodes_a_static_screen() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut viewer = local_app(dir.join("viewer"));
        let mut host = local_app(dir.join("host"));
        // Keep both test endpoints on loopback through the adapter refresh timer.
        viewer.last_adapter_check = Instant::now() + Duration::from_secs(30);
        host.last_adapter_check = viewer.last_adapter_check;
        let a = viewer.core.local_peer_id;
        let b = host.core.local_peer_id;
        viewer.internet = true;
        viewer.create_group("Teste", "A");
        host.join_with_invite(&viewer.invite().unwrap().link().unwrap(), "B");
        exchange_until(&mut viewer, &mut host, |v, _| {
            v.pending_applicants.contains_key(&b)
        });
        viewer.approve_applicant(b);
        exchange_until(&mut viewer, &mut host, |v, h| {
            v.peers
                .get(&b)
                .is_some_and(|p| p.status == PeerStatus::Online)
                && h.peers
                    .get(&a)
                    .is_some_and(|p| p.status == PeerStatus::Online)
        });
        let room = viewer.core.manifest.as_ref().unwrap().body.fixed_rooms[0].room_id;
        viewer.join_room(room);
        host.join_room(room);
        exchange_until(&mut viewer, &mut host, |v, h| {
            v.present(b, room) && h.present(a, room)
        });
        host.local_preview_enabled = false;
        host.handle_net_event(NetEvent::RouteChanged {
            peer_id: a,
            transport: "Iroh relay",
        });
        let slot = sincro_win::LatestFrameSlot::new();
        // Thin strokes like those in a desktop font. Downscaling to 480p erases these.
        let mut bgra = vec![160; 1920 * 1080 * 4];
        for y in 200..216 {
            for x in 300..460 {
                let index = (y * 1920 + x) * 4;
                bgra[index..index + 3].fill(if x % 4 < 2 { 240 } else { 16 });
            }
        }
        slot.put(sincro_win::CapturedFrame {
            width: 1920,
            height: 1080,
            bgra,
            captured_at: Instant::now(),
        });
        let source = CaptureSource {
            kind: sincro_win::SourceKind::Monitor,
            handle: 0,
            name: "Teste".into(),
            width: 1920,
            height: 1080,
            is_primary: false,
        };
        host.start_publisher(source, VideoPreset::Padrao, None, move |_| Ok((slot, ())));
        let stream_id = host.core.active_local_stream().unwrap().stream_id;
        exchange_until(&mut viewer, &mut host, |v, _| {
            v.peers[&b].publishing.is_some()
        });
        std::thread::sleep(Duration::from_millis(300));
        viewer.watch_stream(stream_id);
        for (route, rtt, expected) in [
            ("Iroh relay", 479, 1080),
            ("Iroh relay", 1200, 720),
            ("Iroh relay", 2200, 480),
            ("Iroh direto", 20, 1080),
        ] {
            host.core.peers.get_mut(&a).unwrap().rtt_ms = Some(rtt);
            host.handle_net_event(NetEvent::RouteChanged {
                peer_id: a,
                transport: route,
            });
            let start = Instant::now();
            loop {
                viewer.poll();
                host.poll();
                if let Some(image) = viewer.video_slot.take()
                    && image.size[1] == expected
                {
                    let sample = |x: usize| {
                        image.pixels[(208 * image.size[1] / 1080) * image.size[0]
                            + x * image.size[0] / 1920]
                            .r() as i32
                    };
                    let contrast = (300..460)
                        .step_by(4)
                        .map(|x| sample(x) - sample(x + 2))
                        .sum::<i32>()
                        / 40;
                    println!("{route} {:?} contraste {contrast}", image.size);
                    assert_eq!(image.size[1], expected);
                    if expected == 1080 {
                        assert!(contrast > 120);
                    }
                    assert!(image.pixels[0].r() > 110);
                    println!(
                        "{route} simulado, imagem {:?}, {:?}",
                        image.size,
                        start.elapsed()
                    );
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(6),
                    "{} / {}",
                    host.diagnostics.summary(),
                    viewer.diagnostics.summary()
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        viewer.poll();
        assert!(matches!(viewer.core.view_phase, ViewPhase::Playing(_)));
        assert!(
            viewer.diagnostics.summary().contains("Imagem decodificada"),
            "{}",
            viewer.diagnostics.summary()
        );
        host.shutdown();
        viewer.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn relay_waits_for_stable_latency_before_upgrading() {
        let mut rate = RelayQuality::default();
        let now = Instant::now();
        assert_eq!(rate.update(479, now), Some(RelayProfile::Desktop));
        assert_eq!(rate.update(1200, now), Some(RelayProfile::Reduced));
        assert_eq!(
            rate.update(479, now + Duration::from_secs(2)),
            Some(RelayProfile::Reduced)
        );
        assert_eq!(
            rate.update(479, now + Duration::from_secs(12)),
            Some(RelayProfile::Desktop)
        );
        assert_eq!(
            rate.update(2200, now + Duration::from_secs(13)),
            Some(RelayProfile::Minimum)
        );
        assert_eq!(rate.update(0, now + Duration::from_secs(14)), None);
    }

    #[test]
    fn missing_idr_does_not_count_as_playback() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut viewer = local_app(dir.clone());
        let from = PeerId::from_public_key(&[7; 32]);
        let stream_id = uuid::Uuid::new_v4();
        viewer.viewer_publisher = Some(from);
        viewer.core.view_phase = ViewPhase::Buffering(stream_id);
        let (tx, mut rx) = mpsc::channel(4);
        viewer.net_cmd = Some(tx);
        viewer.handle_net_event(NetEvent::VideoFrameReceived {
            from,
            frame: sincro_protocol::media::ReassembledFrame {
                stream_id,
                epoch: 1,
                frame_seq: 2,
                capture_pts_us: 0,
                is_idr: false,
                data: Bytes::from_static(&[1]),
            },
            needs_keyframe: false,
        });
        viewer.poll();
        assert!(matches!(viewer.core.view_phase, ViewPhase::Buffering(_)));
        assert!(matches!(
            rx.try_recv(),
            Ok(NetCommand::SendControl {
                message: ControlMessage::KeyframeRequest { .. },
                ..
            })
        ));
        viewer.poll();
        assert!(rx.try_recv().is_err());
        viewer.watch_started -= Duration::from_secs(16);
        viewer.poll();
        assert!(matches!(viewer.core.view_phase, ViewPhase::Failed(_)));
        assert!(viewer.diagnostics.summary().contains("Sem imagem"));
        viewer.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn iroh_invite_reopen_and_switch_to_vpn_preserves_group_and_identity() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut owner = local_app(dir.join("owner"));
        let mut guest = local_app(dir.join("guest"));
        owner.active_adapter = None;
        guest.active_adapter = None;
        owner.internet = true;
        owner.create_group("Internet", "Ana");
        let invite = owner.invite().unwrap();
        let a = owner.core.local_peer_id;
        let b = guest.core.local_peer_id;
        assert!(matches!(invite.route, InviteRoute::Iroh { .. }));
        guest.join_with_invite(&invite.link().unwrap(), "Bia");
        exchange_until(&mut owner, &mut guest, |o, _| {
            o.pending_applicants.contains_key(&b)
        });
        let reference = |app: &AppController| {
            let snapshot = app.diagnostics.preview().unwrap();
            let data: serde_json::Value = serde_json::from_str(snapshot.as_str()).unwrap();
            data["tentativas_recentes"][0]["referencia_temporaria"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(reference(&owner), reference(&guest));
        owner.approve_applicant(b);
        let online = |o: &CoreState, g: &CoreState| {
            o.peers
                .get(&b)
                .is_some_and(|p| p.status == PeerStatus::Online)
                && g.peers
                    .get(&a)
                    .is_some_and(|p| p.status == PeerStatus::Online)
        };
        exchange_until(&mut owner, &mut guest, online);
        assert!(owner.core.peers[&b].endpoint.is_none());
        assert!(guest.store.load_peers().unwrap().peers.is_empty());
        assert!(guest.routes[&a].starts_with("Iroh"));
        owner.shutdown();
        guest.shutdown();
        let mut owner = local_app(dir.join("owner"));
        let mut guest = local_app(dir.join("guest"));
        assert!(owner.internet && guest.internet);
        owner.restart_network();
        guest.restart_network();
        exchange_until(&mut owner, &mut guest, online);
        let room = owner.core.manifest.as_ref().unwrap().body.fixed_rooms[0].room_id;
        owner.join_room(room);
        guest.join_room(room);
        exchange_until(&mut owner, &mut guest, |o, g| {
            o.present(b, room) && g.present(a, room)
        });
        guest.home();
        owner.switch_network(false);
        let vpn = owner.invite().unwrap();
        assert_eq!(vpn.group_id, invite.group_id);
        assert_eq!(vpn.owner_public_key, invite.owner_public_key);
        guest.join_with_invite(&vpn.encode_string().unwrap(), "Bia");
        exchange_until(&mut owner, &mut guest, online);
        assert!(!guest.internet && !owner.internet);
        assert!(!guest.settings.internet_groups.contains(&invite.group_id));
        assert!(owner.core.pending_applicants.is_empty());
        owner.shutdown();
        guest.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn iroh_members_reconnect_without_owner_and_receive_closure_later() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut owner = local_app(dir.join("owner"));
        let mut first = local_app(dir.join("first"));
        let mut second = local_app(dir.join("second"));
        owner.internet = true;
        owner.create_group("Internet", "Ana");
        let invite = owner.invite().unwrap();
        let a = first.core.local_peer_id;
        let b = second.core.local_peer_id;
        for app in [&mut first, &mut second] {
            let id = app.core.local_peer_id;
            app.join_with_invite(&invite.encode_string().unwrap(), "Membro");
            exchange_until(&mut owner, app, |o, _| {
                o.pending_applicants.contains_key(&id)
            });
            owner.approve_applicant(id);
            exchange_until(&mut owner, app, |o, g| {
                g.manifest.is_some() && o.peers[&id].status == PeerStatus::Online
            });
        }
        exchange_until(&mut owner, &mut first, |_, g| g.peers.contains_key(&b));
        owner.home();
        first.home();
        second.home();
        first.open_saved(0);
        second.open_saved(0);
        exchange_until(&mut first, &mut second, |f, s| {
            f.peers[&b].status == PeerStatus::Online && s.peers[&a].status == PeerStatus::Online
        });
        first.home();
        second.home();
        owner.delete_saved(invite.group_id, true);
        first.open_saved(0);
        exchange_until(&mut owner, &mut first, |_, f| f.manifest.is_none());
        assert!(
            first
                .closed_groups
                .iter()
                .any(|c| c.proof.body.group_id == invite.group_id)
        );
        owner.shutdown();
        first.shutdown();
        second.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wrong_group_never_confirms_receipt_and_retry_reaches_owner() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut owner = local_app(root.join("owner"));
        let mut guest = local_app(root.join("guest"));
        owner.create_group("Primeiro", "Ana");
        let token = owner.invite().unwrap();
        owner.home();
        owner.settings.quic_port = vpn_port(&token);
        owner.create_group("Segundo", "Ana");
        guest.join_with_invite(&token.link().unwrap(), "Bia");
        for expected in [JoinStatus::Failed, JoinStatus::Received] {
            let start = Instant::now();
            while guest.join_status != expected {
                assert!(start.elapsed() < Duration::from_secs(4));
                owner.poll();
                guest.poll();
                std::thread::sleep(Duration::from_millis(5));
            }
            if expected == JoinStatus::Failed {
                assert!(owner.core.pending_applicants.is_empty());
                owner.home();
                owner.open_saved(0);
                guest.retry_join();
            }
        }
        assert!(
            owner
                .core
                .pending_applicants
                .contains_key(&guest.core.local_peer_id)
        );
        assert!(guest.core.manifest.is_none());
        owner.shutdown();
        guest.shutdown();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn closure_requires_owner_and_reaches_a_returning_member() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut owner = local_app(root.join("owner"));
        let mut guest = local_app(root.join("guest"));
        owner.create_group("Teste", "Ana");
        let invite = owner.invite().unwrap();
        let id = invite.group_id;
        let b = guest.core.local_peer_id;
        guest.join_with_invite(&invite.link().unwrap(), "Bia");
        exchange_until(&mut owner, &mut guest, |o, _| {
            o.pending_applicants.contains_key(&b)
        });
        owner.approve_applicant(b);
        exchange_until(&mut owner, &mut guest, |o, g| {
            g.group_id() == Some(id) && o.peers[&b].status == PeerStatus::Online
        });
        let group = guest.core.manifest.clone().unwrap();
        assert!(group.close(&guest.signing_key, 1).is_err());
        let mut forged = group.close(&owner.signing_key, 1).unwrap();
        forged.signature[0] ^= 1;
        guest.receive_closure(forged);
        assert_eq!(guest.core.group_id(), Some(id));
        guest.home();
        guest.delete_saved(id, true);
        assert_eq!(guest.saved_groups.len(), 1);
        guest.shutdown();
        owner.home();
        owner.settings.quic_port = vpn_port(&invite);
        owner.delete_saved(id, true);
        assert!(owner.saved_groups.is_empty());
        owner.shutdown();

        let mut owner = local_app(root.join("owner"));
        owner.settings.quic_port = vpn_port(&invite);
        owner.restart_network();
        let mut guest = local_app(root.join("guest"));
        guest.open_saved(0);
        assert_eq!(guest.core.group_id(), Some(id));
        exchange_until(&mut owner, &mut guest, |_, g| g.manifest.is_none());
        assert!(guest.saved_groups.is_empty());
        assert!(guest.store.load_group().unwrap().is_none());
        guest.shutdown();
        owner.shutdown();
        let mut guest = local_app(root.join("guest"));
        guest.join_with_invite(&invite.link().unwrap(), "Bia");
        assert!(guest.pending_invite_sent.is_none());
        assert_eq!(guest.closed_groups.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invite_then_reopen_without_udp_discovery() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut owner = local_app(root.join("owner"));
        let mut guest = local_app(root.join("guest"));
        owner.create_group("Amigos", "Ana");
        let invite = owner.invite().unwrap().link().unwrap();
        let a = owner.core.local_peer_id;
        let b = guest.core.local_peer_id;
        guest.join_with_invite(&invite, "Bia");
        exchange_until(&mut owner, &mut guest, |o, _| {
            o.pending_applicants.contains_key(&b)
        });
        assert!(owner.store.load_peers().unwrap().peers.is_empty());
        let start = Instant::now();
        while guest.join_status != JoinStatus::Received {
            assert!(start.elapsed() < Duration::from_secs(3));
            guest.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        owner.approve_applicant(b);
        let online = |o: &CoreState, g: &CoreState| {
            o.peers
                .get(&b)
                .is_some_and(|p| p.status == PeerStatus::Online)
                && g.peers
                    .get(&a)
                    .is_some_and(|p| p.status == PeerStatus::Online)
        };
        exchange_until(&mut owner, &mut guest, online);
        assert_eq!(guest.invite().unwrap(), owner.invite().unwrap());
        let owner_addr = owner.net.as_ref().unwrap().quic_addr;
        let guest_addr = guest.net.as_ref().unwrap().quic_addr;
        let owner_tcp = owner.net.as_ref().unwrap().tcp_addr.unwrap().port();
        let guest_tcp = guest.net.as_ref().unwrap().tcp_addr.unwrap().port();
        owner.shutdown();
        guest.shutdown();

        let mut owner = local_app(root.join("owner"));
        let mut guest = local_app(root.join("guest"));
        assert_eq!(owner.core.peers[&b].endpoint, Some(guest_addr));
        assert_eq!(guest.core.peers[&a].endpoint, Some(owner_addr));
        assert_eq!(guest.core.peers[&a].tcp_port, owner_tcp);
        assert_eq!(owner.core.peers[&b].tcp_port, guest_tcp);
        owner.settings.quic_port = owner_addr.port();
        guest.settings.quic_port = guest_addr.port();
        owner.restart_network();
        guest.restart_network();
        exchange_until(&mut owner, &mut guest, online);
        let room = owner.core.manifest.as_ref().unwrap().body.fixed_rooms[0].room_id;
        owner.join_room(room);
        guest.join_room(room);
        exchange_until(&mut owner, &mut guest, |o, g| {
            o.present(b, room) && g.present(a, room)
        });

        guest.home();
        owner.home();
        owner.settings.quic_port = 0;
        owner.open_saved(0);
        guest.join_with_invite(&owner.invite().unwrap().encode_string().unwrap(), "Bia");
        exchange_until(&mut owner, &mut guest, online);
        assert_eq!(
            guest.core.peers[&a].endpoint,
            Some(owner.net.as_ref().unwrap().quic_addr)
        );
        assert!(owner.core.pending_applicants.is_empty());
        owner.shutdown();
        guest.shutdown();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires Windows Media Foundation"]
    fn synthetic_preview_1080p() {
        let mut encoder = H264Encoder::new(VideoPreset::Fluido, true).unwrap();
        let mut frame = sincro_win::CapturedFrame {
            width: 1920,
            height: 1080,
            bgra: vec![128; 1920 * 1080 * 4],
            captured_at: Instant::now(),
        };
        let slot = VideoSlot::new();
        let mut outputs = 0;
        let start = Instant::now();
        for i in 0..120 {
            let offset = i * 1920 * 4;
            frame.bgra[offset..offset + 1920 * 4].fill(225);
            outputs += encoder
                .encode_bgra(&frame.bgra, frame.width, frame.height)
                .unwrap()
                .len();
            let (w, h, buf) = encoder.preview_bgra(&frame);
            slot.put_bgra(w, h, buf);
            let image = slot.take().unwrap();
            assert_eq!(image.size, [1920, 1080]);
            assert_eq!(image.pixels[i * 1920].r(), 225);
        }
        assert!(outputs > 0);
        println!(
            "{outputs} saídas em {:?}, encoder {}",
            start.elapsed(),
            encoder.name()
        );
    }

    #[test]
    fn decoder_shutdown_with_full_queue() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        tx.try_send(DecoderInput::Flush).unwrap();
        let join = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            assert!(matches!(rx.recv(), Ok(DecoderInput::Flush)));
            assert!(matches!(
                rx.recv_timeout(Duration::from_secs(2)),
                Ok(DecoderInput::Stop)
            ));
        });
        let mut worker = DecoderWorker { tx, join: None };
        worker.stop();
        join.join().unwrap();
    }
}
