use crate::tls::{
    IdentityCert, TrustStore, build_identity_cert, build_quinn_client_config,
    build_quinn_server_config, build_rustls_client_config, build_rustls_server_config,
    extract_ed25519_pubkey,
};
use bytes::Bytes;
use ed25519_dalek::SigningKey;
use quinn::{Connection, Endpoint};
use rustls::pki_types::ServerName;
use sincro_protocol::control::{
    CONTROL_HEADER_LEN, ControlEnvelope, ControlMessage, decode_control_payload,
    encode_control_frame, parse_control_header,
};
use sincro_protocol::discovery::{DISCOVERY_PACKET_LEN, DiscoveryAnnouncement};
use sincro_protocol::media::{
    FLAG_HAS_SPS_PPS, FLAG_IDR, FrameReassembler, MEDIA_HEADER_LEN, MediaFragmentHeader,
    ReassembledFrame, fragment_access_unit,
};
use sincro_protocol::{GroupId, MAX_ACCESS_UNIT_BYTES, PeerId, StreamId};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream, UdpSocket};
use tokio::sync::{Mutex, mpsc};
use tokio_rustls::{TlsAcceptor, TlsConnector};

mod transport;
use transport::Quic;

const MAX_OUTBOUND_VIDEO_QUEUE: usize = 4;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("endereço de bind inválido (proibido 0.0.0.0)")]
    ForbiddenUnspecifiedBind,
    #[error("erro de rede/E/S: {0}")]
    Io(String),
    #[error("erro TLS/certificado: {0}")]
    Tls(String),
    #[error("erro de protocolo: {0}")]
    Protocol(String),
}

#[derive(Debug, Clone)]
pub struct NetConfig {
    pub bind_ip: Ipv4Addr,
    pub quic_port: u16,
    pub tcp_fallback_port: u16,
    pub discovery_port: u16,
    pub enable_udp_discovery: bool,
    pub group_id: Option<GroupId>,
}

#[derive(Debug)]
pub enum NetEvent {
    PeerConnected {
        peer_id: PeerId,
        public_key: [u8; 32],
        remote_addr: SocketAddr,
        transport: &'static str,
        max_datagram_size: Option<usize>,
    },
    PeerDisconnected {
        peer_id: PeerId,
        reason: String,
    },
    ControlReceived {
        from: PeerId,
        from_public_key: [u8; 32],
        remote_ip: IpAddr,
        protocol_minor: u16,
        message: ControlMessage,
    },
    VideoFrameReceived {
        from: PeerId,
        frame: ReassembledFrame,
        needs_keyframe: bool,
    },
    DiscoveryHint {
        peer_id: PeerId,
        addr: SocketAddr,
        tcp_port: u16,
    },
    ConnectFailed {
        expected_key: Option<[u8; 32]>,
        stage: &'static str,
        reason: String,
    },
    Diagnostic {
        stage: &'static str,
        reason: String,
    },
    RouteChanged {
        peer_id: PeerId,
        transport: &'static str,
    },
    InviteWritten {
        peer_id: PeerId,
    },
    InviteDropped {
        peer_id: PeerId,
    },
    Error(String),
}

#[derive(Debug)]
pub enum NetCommand {
    ClosureContacts(Vec<[u8; 32]>),
    ConnectIroh {
        expected_key: [u8; 32],
    },
    ConnectPeer {
        addr: SocketAddr,
        expected_key: Option<[u8; 32]>,
        tcp_fallback: Option<SocketAddr>,
    },
    SendControl {
        to: PeerId,
        message: ControlMessage,
    },
    BroadcastControl {
        message: ControlMessage,
    },
    /// Fan-out a single encoded H.264 access unit (`Arc<Bytes>`) to selected viewers.
    FanoutVideo {
        viewers: Vec<PeerId>,
        stream_id: StreamId,
        epoch: u32,
        frame_seq: u64,
        capture_pts_us: u64,
        is_idr: bool,
        has_sps_pps: bool,
        access_unit: Arc<Bytes>,
    },
    SetActiveViewStream {
        stream_id: Option<StreamId>,
    },
    DisconnectPeer {
        peer_id: PeerId,
        reason: String,
    },
    UpdateTrust {
        approved_keys: Vec<[u8; 32]>,
        allow_applicants: bool,
        group_id: Option<GroupId>,
    },
    Shutdown,
}

#[derive(Clone)]
struct PeerTransportHandle {
    public_key: [u8; 32],
    control_tx: mpsc::Sender<ControlPacket>,
    video_tx: mpsc::Sender<OutboundVideoPacket>,
    quic_conn: Option<Quic>,
}

#[derive(Clone)]
struct OutboundVideoPacket {
    stream_id: StreamId,
    epoch: u32,
    frame_seq: u64,
    capture_pts_us: u64,
    flags: u8,
    data: Arc<Bytes>,
}

pub struct PeerNode {
    pub local_peer_id: PeerId,
    pub quic_addr: SocketAddr,
    pub tcp_addr: Option<SocketAddr>,
    pub discovery_addr: Option<SocketAddr>,
    cmd_tx: mpsc::Sender<NetCommand>,
    event_rx: mpsc::Receiver<NetEvent>,
}

#[derive(Clone)]
struct ControlPacket {
    frame: Vec<u8>,
    invite: bool,
}

fn diagnostic(events: &mpsc::Sender<NetEvent>, stage: &'static str, reason: impl ToString) {
    let _ = events.try_send(NetEvent::Diagnostic {
        stage,
        reason: reason.to_string(),
    });
}

enum Listener {
    Vpn(Endpoint, IdentityCert),
    Internet(iroh::Endpoint),
}

#[derive(Clone)]
struct Sessions {
    local_peer_id: PeerId,
    trust: Arc<TrustStore>,
    peers: Arc<Mutex<HashMap<PeerId, PeerTransportHandle>>>,
    reasm: Arc<Mutex<Option<FrameReassembler>>>,
    events: mpsc::Sender<NetEvent>,
}

impl Sessions {
    fn new(local_peer_id: PeerId, trust: Arc<TrustStore>) -> (Self, mpsc::Receiver<NetEvent>) {
        let (events, rx) = mpsc::channel(512);
        (
            Self {
                local_peer_id,
                trust,
                events,
                peers: Default::default(),
                reasm: Default::default(),
            },
            rx,
        )
    }
}

impl PeerNode {
    pub async fn start_iroh(
        signing_key: SigningKey,
        bind_ip: Ipv4Addr,
        initial_approved_keys: Vec<[u8; 32]>,
        allow_invite_applicants: bool,
    ) -> Result<Self, NetError> {
        let trust = TrustStore::new(initial_approved_keys, allow_invite_applicants);
        let (ep, quic_addr) = transport::internet_endpoint(&signing_key, bind_ip).await?;
        let (sessions, events) = Sessions::new(PeerId::from_public_key(ep.id().as_bytes()), trust);
        transport::accept_internet(ep.clone(), sessions.clone());
        Ok(Self::run(
            Listener::Internet(ep),
            sessions,
            events,
            Default::default(),
            quic_addr,
            (None, None),
        ))
    }

    /// Starts a QUIC + authenticated TLS/TCP fallback node bound strictly to `config.bind_ip`.
    /// Binding to `0.0.0.0` is unconditionally rejected.
    pub async fn start(
        signing_key: SigningKey,
        config: NetConfig,
        initial_approved_keys: Vec<[u8; 32]>,
        allow_invite_applicants: bool,
    ) -> Result<Self, NetError> {
        if config.bind_ip.is_unspecified() {
            return Err(NetError::ForbiddenUnspecifiedBind);
        }

        let id = build_identity_cert(&signing_key).map_err(NetError::Tls)?;
        let trust = TrustStore::new(initial_approved_keys, allow_invite_applicants);
        let server_cfg = build_quinn_server_config(&id, trust.clone()).map_err(NetError::Tls)?;
        let bind_addr = SocketAddr::new(IpAddr::V4(config.bind_ip), config.quic_port);

        let endpoint = Endpoint::server(server_cfg, bind_addr)
            .map_err(|e| NetError::Io(format!("bind QUIC em {bind_addr}: {e}")))?;
        let quic_addr = endpoint
            .local_addr()
            .map_err(|e| NetError::Io(e.to_string()))?;

        // Optional authenticated TLS/TCP fallback listener on the same VPN IPv4.
        let tcp_bind = SocketAddr::new(IpAddr::V4(config.bind_ip), config.tcp_fallback_port);
        let (sessions, event_rx) = Sessions::new(id.peer_id, trust.clone());
        let event_tx = sessions.events.clone();
        let tcp_listener = match TcpListener::bind(tcp_bind).await {
            Ok(listener) => Some(listener),
            Err(e) => {
                diagnostic(&event_tx, "tcp_bind", e);
                None
            }
        };
        let tcp_addr = tcp_listener.as_ref().and_then(|l| l.local_addr().ok());
        let mut discovery_addr = None;
        let group_slot = Arc::new(Mutex::new(config.group_id));

        // Spawn QUIC accept loop.
        {
            let endpoint = endpoint.clone();
            let sessions = sessions.clone();
            tokio::spawn(async move {
                while let Some(incoming) = endpoint.accept().await {
                    let sessions = sessions.clone();
                    tokio::spawn(async move {
                        match incoming.await {
                            Ok(conn) => {
                                handle_quic_connection(Quic::Vpn(conn), false, sessions).await
                            }
                            Err(e) => diagnostic(&sessions.events, "quic_auth", e),
                        }
                    });
                }
            });
        }

        // Spawn authenticated TLS/TCP fallback accept loop if bound.
        if let Some(listener) = tcp_listener {
            let tls_srv = build_rustls_server_config(&id, trust.clone()).map_err(NetError::Tls)?;
            let acceptor = TlsAcceptor::from(Arc::new(tls_srv));
            let peers = sessions.peers.clone();
            let ev_tx = event_tx.clone();
            tokio::spawn(async move {
                while let Ok((stream, remote_addr)) = listener.accept().await {
                    let acceptor = acceptor.clone();
                    let peers = peers.clone();
                    let ev_tx = ev_tx.clone();
                    tokio::spawn(async move {
                        match tokio::time::timeout(Duration::from_secs(4), acceptor.accept(stream))
                            .await
                        {
                            Ok(Ok(tls_stream)) => {
                                handle_tcp_tls_server(tls_stream, remote_addr, peers, ev_tx).await
                            }
                            Ok(Err(e)) => diagnostic(&ev_tx, "tcp_auth", e),
                            Err(_) => diagnostic(
                                &ev_tx,
                                "tcp_auth",
                                "Tempo de autenticação TCP esgotado.",
                            ),
                        }
                    });
                }
            });
        }

        // Spawn optional signed UDP discovery loop strictly on the chosen adapter IPv4.
        if config.enable_udp_discovery && config.discovery_port != 0 {
            let disc_bind = SocketAddr::new(IpAddr::V4(config.bind_ip), config.discovery_port);
            match UdpSocket::bind(disc_bind).await.and_then(|s| {
                s.set_broadcast(true)?;
                Ok(s)
            }) {
                Err(e) => diagnostic(&event_tx, "udp_bind", e),
                Ok(sock) => {
                    discovery_addr = Some(disc_bind);
                    let sock = Arc::new(sock);
                    let sock_rx = sock.clone();
                    let ev_tx = event_tx.clone();
                    let trust_rx = trust.clone();
                    let local_peer_id = id.peer_id;
                    let group_rx = group_slot.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 256];
                        while let Ok((len, src)) = sock_rx.recv_from(&mut buf).await {
                            if len != DISCOVERY_PACKET_LEN {
                                continue;
                            }
                            if let Ok((ann, sig)) =
                                DiscoveryAnnouncement::decode_unverified(&buf[..len])
                            {
                                if ann.peer_id == local_peer_id {
                                    continue;
                                }
                                let current_group = *group_rx.lock().await;
                                if current_group != Some(ann.group_id) {
                                    continue;
                                }
                                let Some(key) = trust_rx.approved_peer_key(ann.peer_id) else {
                                    continue;
                                };
                                if ann.verify_with_public_key(&sig, &key).is_err() {
                                    continue;
                                }
                                let _ = ev_tx
                                    .send(NetEvent::DiscoveryHint {
                                        peer_id: ann.peer_id,
                                        addr: SocketAddr::new(src.ip(), ann.quic_port),
                                        tcp_port: ann.tcp_port,
                                    })
                                    .await;
                            }
                        }
                    });

                    let sock_tx = sock;
                    let key_tx = signing_key.clone();
                    let local_peer_id = id.peer_id;
                    let quic_port = quic_addr.port();
                    let tcp_port = tcp_addr
                        .map(|a| a.port())
                        .unwrap_or(config.tcp_fallback_port);
                    let disc_port = config.discovery_port;
                    let group_tx = group_slot.clone();
                    let broadcast_ip = subnet_broadcast_guess(config.bind_ip);
                    tokio::spawn(async move {
                        let mut interval = tokio::time::interval(Duration::from_secs(5));
                        loop {
                            interval.tick().await;
                            let Some(group_id) = *group_tx.lock().await else {
                                continue;
                            };
                            let now_unix = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs();
                            let ann = DiscoveryAnnouncement {
                                group_id,
                                peer_id: local_peer_id,
                                quic_port,
                                tcp_port,
                                timestamp_unix: now_unix,
                            };
                            let pkt = ann.encode_signed(&key_tx);
                            let target = SocketAddr::new(IpAddr::V4(broadcast_ip), disc_port);
                            let _ = sock_tx.send_to(&pkt, target).await;
                        }
                    });
                }
            }
        }
        Ok(Self::run(
            Listener::Vpn(endpoint, id),
            sessions,
            event_rx,
            group_slot,
            quic_addr,
            (tcp_addr, discovery_addr),
        ))
    }

    fn run(
        listener: Listener,
        sessions: Sessions,
        event_rx: mpsc::Receiver<NetEvent>,
        group_slot: Arc<Mutex<Option<GroupId>>>,
        quic_addr: SocketAddr,
        (tcp_addr, discovery_addr): (Option<SocketAddr>, Option<SocketAddr>),
    ) -> Self {
        let (cmd_tx, mut cmd_rx) = mpsc::channel(256);
        let local_peer_id = sessions.local_peer_id;
        let trust = sessions.trust.clone();
        let peers = sessions.peers.clone();
        let ev_tx = sessions.events.clone();
        let reasm = sessions.reasm.clone();
        let msg_seq = AtomicU64::new(1);
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    NetCommand::ClosureContacts(keys) => trust.set_closure_contacts(keys),
                    NetCommand::ConnectIroh { expected_key } => {
                        if let Listener::Internet(ep) = &listener {
                            tokio::spawn(transport::dial_internet(
                                ep.clone(),
                                expected_key,
                                sessions.clone(),
                            ));
                        }
                    }
                    NetCommand::ConnectPeer {
                        addr,
                        expected_key,
                        tcp_fallback,
                    } => {
                        let Listener::Vpn(ep, id) = &listener else {
                            continue;
                        };
                        let ep = ep.clone();
                        let id_c = id.clone();
                        let trust_c = trust.clone();
                        let peers_c = peers.clone();
                        let sessions = sessions.clone();
                        let ev_c = ev_tx.clone();
                        tokio::spawn(async move {
                            let quic_res = async {
                                let client_cfg =
                                    build_quinn_client_config(&id_c, trust_c.clone(), expected_key)
                                        .map_err(NetError::Tls)?;
                                let connecting = ep
                                    .connect_with(client_cfg, addr, "sincro.local")
                                    .map_err(|e| NetError::Io(e.to_string()))?;
                                tokio::time::timeout(Duration::from_secs(4), connecting)
                                    .await
                                    .map_err(|_| NetError::Io("timeout QUIC".into()))?
                                    .map_err(|e| NetError::Io(e.to_string()))
                            }
                            .await;

                            match quic_res {
                                Ok(conn) => {
                                    handle_quic_connection(Quic::Vpn(conn), true, sessions).await;
                                }
                                Err(quic_err) => {
                                    let (stage, reason) = if let Some(tcp_addr) = tcp_fallback {
                                        tracing::info!(err=%quic_err,"QUIC indisponível, tentando TLS/TCP");
                                        let Err(tcp_err) = connect_tcp_tls_fallback(
                                            tcp_addr,
                                            match quic_addr.ip() {
                                                IpAddr::V4(ip) => ip,
                                                IpAddr::V6(_) => return,
                                            },
                                            &id_c,
                                            trust_c,
                                            expected_key,
                                            peers_c,
                                            ev_c.clone(),
                                        )
                                        .await
                                        else {
                                            return;
                                        };
                                        (
                                            if matches!(tcp_err, NetError::Tls(_)) {
                                                "tcp_auth"
                                            } else {
                                                "tcp_connect"
                                            },
                                            format!("Falha QUIC ({quic_err}) e TCP ({tcp_err})"),
                                        )
                                    } else {
                                        (
                                            "quic_connect",
                                            format!("Falha ao conectar via QUIC: {quic_err}"),
                                        )
                                    };
                                    let _ = ev_c
                                        .send(NetEvent::ConnectFailed {
                                            expected_key,
                                            stage,
                                            reason,
                                        })
                                        .await;
                                }
                            }
                        });
                    }
                    NetCommand::SendControl { to, message } => {
                        let audio = matches!(
                            message,
                            ControlMessage::Audio { .. } | ControlMessage::Opus { .. }
                        );
                        let invite = matches!(message, ControlMessage::MemberInvite { .. });
                        let encoded = encode_control_frame(&ControlEnvelope {
                            message_id: msg_seq.fetch_add(1, Ordering::Relaxed),
                            message,
                        });
                        let handle = peers.lock().await.get(&to).cloned();
                        let sent = match (handle, encoded) {
                            (Some(h), Ok(frame))
                                if !audio
                                    || (trust.is_approved(&h.public_key)
                                        && h.control_tx.capacity() > 16) =>
                            {
                                h.control_tx
                                    .try_send(ControlPacket { frame, invite })
                                    .is_ok()
                            }
                            _ => false,
                        };
                        if !sent && invite {
                            let _ = ev_tx.send(NetEvent::InviteDropped { peer_id: to }).await;
                        } else if !sent && !audio {
                            diagnostic(
                                &ev_tx,
                                "control_queue",
                                "Canal de controle indisponível ou cheio.",
                            );
                        }
                    }
                    NetCommand::BroadcastControl { message } => {
                        let id_num = msg_seq.fetch_add(1, Ordering::Relaxed);
                        if let Ok(frame) = encode_control_frame(&ControlEnvelope {
                            message_id: id_num,
                            message,
                        }) {
                            for h in peers
                                .lock()
                                .await
                                .values()
                                .filter(|h| trust.is_approved(&h.public_key))
                            {
                                if h.control_tx
                                    .try_send(ControlPacket {
                                        frame: frame.clone(),
                                        invite: false,
                                    })
                                    .is_err()
                                {
                                    diagnostic(&ev_tx, "control_queue", "Fila de controle cheia.");
                                }
                            }
                        }
                    }
                    NetCommand::FanoutVideo {
                        viewers,
                        stream_id,
                        epoch,
                        frame_seq,
                        capture_pts_us,
                        is_idr,
                        has_sps_pps,
                        access_unit,
                    } => {
                        let mut flags = 0u8;
                        if is_idr {
                            flags |= FLAG_IDR;
                        }
                        if has_sps_pps {
                            flags |= FLAG_HAS_SPS_PPS;
                        }
                        let pkt = OutboundVideoPacket {
                            stream_id,
                            epoch,
                            frame_seq,
                            capture_pts_us,
                            flags,
                            data: access_unit,
                        };
                        let guard = peers.lock().await;
                        for viewer in viewers {
                            if let Some(h) = guard.get(&viewer)
                                && trust.is_approved(&h.public_key)
                            {
                                // Non-blocking try_send: slow viewer drops frames instead of blocking encoder/other viewers.
                                let _ = h.video_tx.try_send(pkt.clone());
                            }
                        }
                    }
                    NetCommand::SetActiveViewStream { stream_id } => {
                        let mut guard = reasm.lock().await;
                        *guard = stream_id.map(FrameReassembler::new);
                    }
                    NetCommand::DisconnectPeer { peer_id, reason } => {
                        if let Some(h) = peers.lock().await.remove(&peer_id)
                            && let Some(conn) = h.quic_conn
                        {
                            conn.close(0, reason.as_bytes());
                        }
                    }
                    NetCommand::UpdateTrust {
                        approved_keys,
                        allow_applicants,
                        group_id,
                    } => {
                        trust.replace_approved(approved_keys);
                        trust.set_allow_invite_applicants(allow_applicants);
                        *group_slot.lock().await = group_id;
                    }
                    NetCommand::Shutdown => break,
                }
            }
            match listener {
                Listener::Vpn(ep, _) => ep.close(0u32.into(), b"shutdown"),
                Listener::Internet(ep) => ep.close().await,
            }
        });
        Self {
            local_peer_id,
            quic_addr,
            tcp_addr,
            discovery_addr,
            cmd_tx,
            event_rx,
        }
    }

    pub fn command_sender(&self) -> mpsc::Sender<NetCommand> {
        self.cmd_tx.clone()
    }

    pub async fn send_command(&self, cmd: NetCommand) -> Result<(), NetError> {
        self.cmd_tx
            .send(cmd)
            .await
            .map_err(|_| NetError::Io("canal de comandos fechado".into()))
    }

    pub async fn recv_event(&mut self) -> Option<NetEvent> {
        self.event_rx.recv().await
    }

    pub fn try_recv_event(&mut self) -> Option<NetEvent> {
        self.event_rx.try_recv().ok()
    }
}

fn subnet_broadcast_guess(ip: Ipv4Addr) -> Ipv4Addr {
    let o = ip.octets();
    // Standard /24 broadcast on the selected interface; Radmin /8 or /24 still only routes within bound adapter.
    Ipv4Addr::new(o[0], o[1], o[2], 255)
}

fn peer_pubkey_from_quic(conn: &Connection) -> Option<[u8; 32]> {
    let identity = conn.peer_identity()?;
    let certs = identity
        .downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
        .ok()?;
    let first = certs.first()?;
    extract_ed25519_pubkey(first).ok()
}

async fn handle_quic_connection(conn: Quic, is_outbound: bool, sessions: Sessions) {
    let Sessions {
        local_peer_id,
        trust,
        peers,
        reasm: active_reassembler,
        events: event_tx,
    } = sessions;
    let Some((remote_pubkey, remote_addr)) = conn.identity() else {
        conn.close(1, b"missing-ed25519-cert");
        return;
    };
    let remote_peer_id = PeerId::from_public_key(&remote_pubkey);
    let Ok(Some((send_stream, recv_stream))) =
        tokio::time::timeout(Duration::from_secs(4), conn.control(is_outbound)).await
    else {
        conn.close(1, b"bad-stream-preface");
        let stage = match conn {
            Quic::Vpn(_) => "quic_auth",
            Quic::Internet(_) => "iroh_auth",
        };
        let reason = "O outro computador não confirmou o canal autenticado.";
        if is_outbound {
            let _ = event_tx
                .send(NetEvent::ConnectFailed {
                    expected_key: Some(remote_pubkey),
                    stage,
                    reason: reason.into(),
                })
                .await;
        } else {
            diagnostic(&event_tx, stage, reason);
        }
        return;
    };

    let (control_tx, mut control_rx) = mpsc::channel::<ControlPacket>(64);
    let (video_tx, mut video_rx) = mpsc::channel::<OutboundVideoPacket>(MAX_OUTBOUND_VIDEO_QUEUE);
    let session = control_tx.downgrade();

    {
        let mut guard = peers.lock().await;
        // Choose the same initiator on both ends, atomically with registration.
        if guard.contains_key(&remote_peer_id) && is_outbound != (local_peer_id > remote_peer_id) {
            conn.close(0, b"duplicate-connection");
            return;
        }
        if let Some(old) = guard.insert(
            remote_peer_id,
            PeerTransportHandle {
                public_key: remote_pubkey,
                control_tx,
                video_tx,
                quic_conn: Some(conn.clone()),
            },
        ) && let Some(old_conn) = old.quic_conn
        {
            old_conn.close(0, b"replaced");
        }
    }

    let transport = conn.transport();
    let _ = event_tx
        .send(NetEvent::PeerConnected {
            peer_id: remote_peer_id,
            public_key: remote_pubkey,
            remote_addr,
            transport,
            max_datagram_size: conn.max_datagram_size(),
        })
        .await;

    let mut send_s = send_stream;
    let write_events = event_tx.clone();
    let writer_task = tokio::spawn(async move {
        while let Some(packet) = control_rx.recv().await {
            let success = send_s.write_all(&packet.frame).await.is_ok();
            if packet.invite {
                report_invite(&write_events, remote_peer_id, success).await;
            }
            if !success {
                break;
            }
        }
    });

    let route_task = conn.watch_route(transport, remote_peer_id, event_tx.clone());

    // Iroh peers on protocol 1.4 use a separate ordered stream so one missing fragment cannot erase the IDR.
    let reliable_video = Arc::new(AtomicBool::new(false));
    let reliable = reliable_video.clone();
    let conn_v = conn.clone();
    let video_writer_task = tokio::spawn(async move {
        let mut video = None;
        while let Some(pkt) = video_rx.recv().await {
            if let Quic::Internet(c) = &conn_v
                && video.is_none()
                && reliable.load(Ordering::Acquire)
            {
                let Ok(stream) = c.open_uni().await else {
                    break;
                };
                let _ = stream.set_priority(-1);
                video = Some(stream);
            }
            let mtu = if video.is_some() {
                MAX_ACCESS_UNIT_BYTES + MEDIA_HEADER_LEN
            } else {
                conn_v.max_datagram_size().unwrap_or(1150).min(1200)
            };
            if let Ok(frags) = fragment_access_unit(
                pkt.stream_id,
                pkt.epoch,
                pkt.frame_seq,
                pkt.capture_pts_us,
                pkt.flags,
                pkt.data.as_ref(),
                mtu,
            ) {
                for frag in frags {
                    if let Some(stream) = video.as_mut() {
                        if stream.write_all(&frag).await.is_err() {
                            return;
                        }
                    } else if !conn_v.send_datagram(frag) {
                        break;
                    }
                }
            }
        }
    });

    // Keep accepting datagrams from older peers until the first video stream opens.
    let conn_d = conn.clone();
    let reasm_d = active_reassembler.clone();
    let ev_d = event_tx.clone();
    let media_trust = trust.clone();
    let video_reader_task = tokio::spawn(async move {
        let mut video: Option<iroh::endpoint::RecvStream> = None;
        loop {
            let dgram = if let Some(stream) = &mut video {
                let mut header = [0; MEDIA_HEADER_LEN];
                if stream.read_exact(&mut header).await.is_err()
                    || !media_trust.is_approved(&remote_pubkey)
                {
                    return;
                }
                let Ok(meta) = MediaFragmentHeader::parse_header(&header) else {
                    return;
                };
                if meta.fragment_count != 1 {
                    return;
                }
                let mut packet = vec![0; MEDIA_HEADER_LEN + meta.frame_size as usize];
                packet[..MEDIA_HEADER_LEN].copy_from_slice(&header);
                if stream
                    .read_exact(&mut packet[MEDIA_HEADER_LEN..])
                    .await
                    .is_err()
                {
                    return;
                }
                Bytes::from(packet)
            } else if let Quic::Internet(c) = &conn_d {
                tokio::select! {
                    result = c.accept_uni() => {
                        let Ok(stream) = result else { return };
                        video = Some(stream);
                        continue;
                    }
                    result = c.read_datagram() => {
                        let Ok(packet) = result else { return };
                        packet
                    }
                }
            } else {
                let Some(packet) = conn_d.read_datagram().await else {
                    return;
                };
                packet
            };
            if !media_trust.is_approved(&remote_pubkey) {
                continue;
            }
            if let Some(reasm) = reasm_d.lock().await.as_mut()
                && let Ok(outcome) = reasm.push_datagram(&dgram, Instant::now())
                && let Some(frame) = outcome.completed
            {
                let _ = ev_d
                    .send(NetEvent::VideoFrameReceived {
                        from: remote_peer_id,
                        frame,
                        needs_keyframe: outcome.needs_keyframe,
                    })
                    .await;
            }
        }
    });

    // Control reader loop (validates 12-byte header BEFORE allocating payload).
    let mut recv_s = recv_stream;
    let incoming_iroh = !is_outbound && matches!(conn, Quic::Internet(_));
    let mut context_seen = false;
    let mut request_seen = false;
    let disconnect_reason = loop {
        let mut hdr = [0u8; CONTROL_HEADER_LEN];
        let header = recv_s.read_exact(&mut hdr);
        let result = if incoming_iroh && !request_seen && !trust.is_approved(&remote_pubkey) {
            match tokio::time::timeout(Duration::from_secs(15), header).await {
                Ok(result) => result,
                Err(_) => break "pedido de entrada ausente".into(),
            }
        } else {
            header.await
        };
        if let Err(e) = result {
            break format!("stream fechado: {e}");
        }
        let len = match parse_control_header(&hdr) {
            Ok(n) => n,
            Err(e) => break format!("cabeçalho inválido: {e}"),
        };
        let pending = incoming_iroh && !trust.is_approved(&remote_pubkey);
        if pending && len > 1024 {
            break "pedido de entrada excede o limite".into();
        }
        let mut payload = vec![0u8; len];
        match tokio::time::timeout(Duration::from_secs(10), recv_s.read_exact(&mut payload)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => break format!("payload truncado: {e}"),
            Err(_) => break "tempo de leitura do controle esgotado".into(),
        }
        match decode_control_payload(&payload) {
            Ok(env) => {
                // An applicant may submit one request. A former member may request a signed closure.
                if pending {
                    match &env.message {
                        ControlMessage::InviteContext { .. } if !context_seen && !request_seen => {
                            context_seen = true
                        }
                        ControlMessage::MemberInvite { .. } | ControlMessage::Hello { .. }
                            if !request_seen =>
                        {
                            request_seen = true
                        }
                        _ => break "controle não autorizado antes da aprovação".into(),
                    }
                }
                let minor = u16::from_le_bytes([hdr[6], hdr[7]]);
                reliable_video.store(
                    minor >= sincro_protocol::IROH_VIDEO_MINOR,
                    Ordering::Release,
                );
                if event_tx
                    .send(NetEvent::ControlReceived {
                        from: remote_peer_id,
                        from_public_key: remote_pubkey,
                        remote_ip: remote_addr.ip(),
                        protocol_minor: minor,
                        message: env.message,
                    })
                    .await
                    .is_err()
                {
                    break "receptor encerrado".into();
                }
            }
            Err(e) => break format!("mensagem inválida: {e}"),
        }
    };

    if let Some(task) = route_task {
        task.abort();
    }
    writer_task.abort();
    video_writer_task.abort();
    video_reader_task.abort();
    finish_session(
        &peers,
        remote_peer_id,
        session,
        &event_tx,
        disconnect_reason,
    )
    .await;
}

async fn report_invite(events: &mpsc::Sender<NetEvent>, peer_id: PeerId, success: bool) {
    let _ = events
        .send(if success {
            NetEvent::InviteWritten { peer_id }
        } else {
            NetEvent::InviteDropped { peer_id }
        })
        .await;
}

async fn finish_session(
    peers: &Mutex<HashMap<PeerId, PeerTransportHandle>>,
    peer_id: PeerId,
    session: mpsc::WeakSender<ControlPacket>,
    event_tx: &mpsc::Sender<NetEvent>,
    reason: String,
) {
    // A superseded reader must not take the current session offline.
    let mut guard = peers.lock().await;
    if let Some(current) = guard.get(&peer_id)
        && !session
            .upgrade()
            .is_some_and(|tx| tx.same_channel(&current.control_tx))
    {
        return;
    }
    guard.remove(&peer_id);
    drop(guard);
    let _ = event_tx
        .send(NetEvent::PeerDisconnected { peer_id, reason })
        .await;
}

/// Authenticated TLS/TCP fallback: framed control (`0x01`) + bounded video (`0x02`).
async fn connect_tcp_tls_fallback(
    addr: SocketAddr,
    bind_ip: Ipv4Addr,
    id: &IdentityCert,
    trust: Arc<TrustStore>,
    expected_key: Option<[u8; 32]>,
    peers: Arc<Mutex<HashMap<PeerId, PeerTransportHandle>>>,
    event_tx: mpsc::Sender<NetEvent>,
) -> Result<(), NetError> {
    let tls_cfg = build_rustls_client_config(id, trust, expected_key).map_err(NetError::Tls)?;
    let connector = TlsConnector::from(Arc::new(tls_cfg));
    let socket = TcpSocket::new_v4().map_err(|e| NetError::Io(e.to_string()))?;
    socket
        .bind(SocketAddr::from((bind_ip, 0)))
        .map_err(|e| NetError::Io(e.to_string()))?;
    let tcp = tokio::time::timeout(Duration::from_secs(4), socket.connect(addr))
        .await
        .map_err(|_| NetError::Io("timeout TCP".into()))?
        .map_err(|e| NetError::Io(e.to_string()))?;
    let server_name =
        ServerName::try_from("sincro.local").map_err(|e| NetError::Tls(e.to_string()))?;
    let tls = tokio::time::timeout(Duration::from_secs(4), connector.connect(server_name, tcp))
        .await
        .map_err(|_| NetError::Tls("timeout TLS".into()))?
        .map_err(|e| NetError::Tls(e.to_string()))?;
    let peer_key = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .ok_or("sem certificado do servidor")
        .and_then(|c| extract_ed25519_pubkey(c).map_err(|_| "chave não Ed25519"))
        .map_err(|e| NetError::Tls(e.into()))?;
    run_tcp_tls_session(tls, addr, peer_key, peers, event_tx).await;
    Ok(())
}

async fn handle_tcp_tls_server(
    tls: tokio_rustls::server::TlsStream<TcpStream>,
    remote_addr: SocketAddr,
    peers: Arc<Mutex<HashMap<PeerId, PeerTransportHandle>>>,
    event_tx: mpsc::Sender<NetEvent>,
) {
    let Some(peer_key) = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .and_then(|c| extract_ed25519_pubkey(c).ok())
    else {
        return;
    };
    run_tcp_tls_session(tls, remote_addr, peer_key, peers, event_tx).await;
}

async fn run_tcp_tls_session<S>(
    stream: S,
    remote_addr: SocketAddr,
    remote_pubkey: [u8; 32],
    peers: Arc<Mutex<HashMap<PeerId, PeerTransportHandle>>>,
    event_tx: mpsc::Sender<NetEvent>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let remote_peer_id = PeerId::from_public_key(&remote_pubkey);
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (control_tx, mut control_rx) = mpsc::channel::<ControlPacket>(64);
    let (video_tx, mut video_rx) = mpsc::channel::<OutboundVideoPacket>(2);
    let session = control_tx.downgrade();

    peers.lock().await.insert(
        remote_peer_id,
        PeerTransportHandle {
            public_key: remote_pubkey,
            control_tx,
            video_tx,
            quic_conn: None,
        },
    );

    let _ = event_tx
        .send(NetEvent::PeerConnected {
            peer_id: remote_peer_id,
            public_key: remote_pubkey,
            remote_addr,
            transport: "TLS/TCP",
            max_datagram_size: None,
        })
        .await;

    let write_events = event_tx.clone();
    let write_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(ctrl) = control_rx.recv() => {
                    let success=writer.write_u8(1).await.is_ok() && writer.write_all(&ctrl.frame).await.is_ok();
                    if ctrl.invite {report_invite(&write_events,remote_peer_id,success).await;}
                    if !success {break;}
                }
                Some(pkt) = video_rx.recv() => {
                    let len = pkt.data.len();
                    if len > MAX_ACCESS_UNIT_BYTES {
                        continue;
                    }
                    let mut hdr = Vec::with_capacity(42);
                    hdr.push(2u8);
                    hdr.extend_from_slice(pkt.stream_id.as_bytes());
                    hdr.extend_from_slice(&pkt.epoch.to_le_bytes());
                    hdr.extend_from_slice(&pkt.frame_seq.to_le_bytes());
                    hdr.extend_from_slice(&pkt.capture_pts_us.to_le_bytes());
                    hdr.push(pkt.flags);
                    hdr.extend_from_slice(&(len as u32).to_le_bytes());
                    if writer.write_all(&hdr).await.is_err() || writer.write_all(pkt.data.as_ref()).await.is_err() {
                        break;
                    }
                }
                else => break,
            }
        }
    });

    let reason = loop {
        let Ok(kind) = reader.read_u8().await else {
            break "conexão TLS/TCP encerrada".to_string();
        };
        if kind == 1 {
            let mut hdr = [0u8; CONTROL_HEADER_LEN];
            if reader.read_exact(&mut hdr).await.is_err() {
                break "cabeçalho controle TCP truncado".into();
            }
            let Ok(len) = parse_control_header(&hdr) else {
                break "cabeçalho controle TCP inválido".into();
            };
            let mut buf = vec![0u8; len];
            if reader.read_exact(&mut buf).await.is_err() {
                break "payload controle TCP truncado".into();
            }
            if let Ok(env) = decode_control_payload(&buf) {
                let _ = event_tx
                    .send(NetEvent::ControlReceived {
                        from: remote_peer_id,
                        from_public_key: remote_pubkey,
                        remote_ip: remote_addr.ip(),
                        protocol_minor: u16::from_le_bytes([hdr[6], hdr[7]]),
                        message: env.message,
                    })
                    .await;
            }
        } else if kind == 2 {
            let mut meta = [0u8; 41];
            if reader.read_exact(&mut meta).await.is_err() {
                break "metadados vídeo TCP truncados".into();
            }
            let stream_id = uuid::Uuid::from_bytes(meta[0..16].try_into().unwrap_or([0; 16]));
            let epoch = u32::from_le_bytes(meta[16..20].try_into().unwrap_or([0; 4]));
            let frame_seq = u64::from_le_bytes(meta[20..28].try_into().unwrap_or([0; 8]));
            let capture_pts_us = u64::from_le_bytes(meta[28..36].try_into().unwrap_or([0; 8]));
            let flags = meta[36];
            let len = u32::from_le_bytes(meta[37..41].try_into().unwrap_or([0; 4])) as usize;
            if len == 0 || len > MAX_ACCESS_UNIT_BYTES {
                break "frame TCP excede limite".into();
            }
            let mut buf = vec![0u8; len];
            if reader.read_exact(&mut buf).await.is_err() {
                break "frame TCP truncado".into();
            }
            let _ = event_tx
                .send(NetEvent::VideoFrameReceived {
                    from: remote_peer_id,
                    frame: ReassembledFrame {
                        stream_id,
                        epoch,
                        frame_seq,
                        capture_pts_us,
                        is_idr: (flags & FLAG_IDR) != 0,
                        data: Bytes::from(buf),
                    },
                    needs_keyframe: false,
                })
                .await;
        } else {
            break "tipo de quadro desconhecido no fallback TCP".into();
        }
    };

    write_task.abort();
    finish_session(&peers, remote_peer_id, session, &event_tx, reason).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;

    fn loopback_cfg() -> NetConfig {
        NetConfig {
            bind_ip: Ipv4Addr::LOCALHOST,
            quic_port: 0,
            tcp_fallback_port: 0,
            discovery_port: 0,
            enable_udp_discovery: false,
            group_id: Some(uuid::Uuid::new_v4()),
        }
    }

    #[tokio::test]
    async fn unspecified_bind_is_rejected() {
        let key = SigningKey::generate(&mut OsRng);
        assert!(matches!(
            PeerNode::start_iroh(key.clone(), Ipv4Addr::UNSPECIFIED, vec![], false).await,
            Err(NetError::ForbiddenUnspecifiedBind)
        ));
        let cfg = NetConfig {
            bind_ip: Ipv4Addr::UNSPECIFIED,
            quic_port: 0,
            tcp_fallback_port: 0,
            discovery_port: 0,
            enable_udp_discovery: false,
            group_id: None,
        };
        assert!(matches!(
            PeerNode::start(key, cfg, vec![], false).await,
            Err(NetError::ForbiddenUnspecifiedBind)
        ));
    }

    #[tokio::test]
    async fn unavailable_optional_ports_are_reported_without_disabling_quic() {
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let config = NetConfig {
            tcp_fallback_port: tcp.local_addr().unwrap().port(),
            discovery_port: udp.local_addr().unwrap().port(),
            enable_udp_discovery: true,
            ..loopback_cfg()
        };
        let mut node = PeerNode::start(SigningKey::generate(&mut OsRng), config, vec![], false)
            .await
            .unwrap();
        assert!(node.tcp_addr.is_none() && node.discovery_addr.is_none());
        assert_ne!(node.quic_addr.port(), 0);
        assert!(matches!(
            node.try_recv_event(),
            Some(NetEvent::Diagnostic {
                stage: "tcp_bind",
                ..
            })
        ));
        assert!(matches!(
            node.try_recv_event(),
            Some(NetEvent::Diagnostic {
                stage: "udp_bind",
                ..
            })
        ));
    }

    fn invite(applicant_public_key: [u8; 32]) -> ControlMessage {
        ControlMessage::MemberInvite {
            group_id: uuid::Uuid::new_v4(),
            applicant_peer_id: PeerId::from_public_key(&applicant_public_key),
            applicant_public_key,
            nickname: "Bia".into(),
        }
    }

    #[tokio::test]
    async fn an_invite_without_a_session_is_reported_as_dropped() {
        let key = SigningKey::generate(&mut OsRng);
        let message = invite(key.verifying_key().to_bytes());
        let mut node = PeerNode::start(key, loopback_cfg(), vec![], false)
            .await
            .unwrap();
        node.send_command(NetCommand::SendControl {
            to: node.local_peer_id,
            message,
        })
        .await
        .unwrap();
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(2),node.recv_event()).await.unwrap(), Some(NetEvent::InviteDropped{peer_id}) if peer_id==node.local_peer_id)
        );
    }

    #[tokio::test]
    async fn replacing_a_connection_keeps_the_new_control_channel() {
        let a = SigningKey::generate(&mut OsRng);
        let b = SigningKey::generate(&mut OsRng);
        let keys = vec![a.verifying_key().to_bytes(), b.verifying_key().to_bytes()];
        let mut low = PeerNode::start(a, loopback_cfg(), keys.clone(), false)
            .await
            .unwrap();
        let mut high = PeerNode::start(b, loopback_cfg(), keys, false)
            .await
            .unwrap();
        if low.local_peer_id > high.local_peer_id {
            std::mem::swap(&mut low, &mut high);
        }
        for reverse in [false, true] {
            let (client, server) = if reverse {
                (&mut high, &mut low)
            } else {
                (&mut low, &mut high)
            };
            client
                .send_command(NetCommand::ConnectPeer {
                    addr: server.quic_addr,
                    expected_key: None,
                    tcp_fallback: None,
                })
                .await
                .unwrap();
            for node in [client, server] {
                let event = tokio::time::timeout(Duration::from_secs(2), node.recv_event())
                    .await
                    .unwrap();
                assert!(
                    matches!(event, Some(NetEvent::PeerConnected { .. })),
                    "{event:?}"
                );
            }
        }
        for reverse in [true, false] {
            let (sender, receiver) = if reverse {
                (&high, &mut low)
            } else {
                (&low, &mut high)
            };
            sender
                .send_command(NetCommand::SendControl {
                    to: receiver.local_peer_id,
                    message: ControlMessage::Ping {
                        nonce: 1,
                        sent_at_ms: 1,
                    },
                })
                .await
                .unwrap();
            let event = tokio::time::timeout(Duration::from_secs(2), receiver.recv_event())
                .await
                .unwrap();
            assert!(
                matches!(
                    event,
                    Some(NetEvent::ControlReceived {
                        message: ControlMessage::Ping { .. },
                        ..
                    })
                ),
                "{event:?}"
            );
        }
    }

    #[tokio::test]
    async fn trusted_peers_connect_exchange_control_and_video_while_unknown_rejected() {
        check_authenticated_quic(false).await;
    }

    #[tokio::test]
    async fn iroh_checks_identity_and_exchanges_control_and_video_without_public_services() {
        check_authenticated_quic(true).await;
    }

    #[tokio::test]
    async fn iroh_applicant_can_request_membership_but_cannot_send_room_control() {
        let owner_key = SigningKey::generate(&mut OsRng);
        let guest_key = SigningKey::generate(&mut OsRng);
        let owner_public = owner_key.verifying_key().to_bytes();
        let guest_public = guest_key.verifying_key().to_bytes();
        let mut owner = PeerNode::start_iroh(owner_key, Ipv4Addr::LOCALHOST, vec![], true)
            .await
            .unwrap();
        let mut guest = PeerNode::start_iroh(guest_key, Ipv4Addr::LOCALHOST, vec![], false)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5),async {
            guest.send_command(NetCommand::ConnectIroh{expected_key:owner_public}).await.unwrap();
            assert!(matches!(owner.recv_event().await,Some(NetEvent::PeerConnected{..})));
            assert!(matches!(guest.recv_event().await,Some(NetEvent::PeerConnected{..})));
            let to=owner.local_peer_id;
            guest.send_command(NetCommand::SendControl{to,message:invite(guest_public)}).await.unwrap();
            assert!(matches!(owner.recv_event().await,Some(NetEvent::ControlReceived{message:ControlMessage::MemberInvite{..},..})));
            guest.send_command(NetCommand::SendControl{to,message:ControlMessage::RoomLeave{room_id:uuid::Uuid::new_v4()}}).await.unwrap();
            assert!(matches!(owner.recv_event().await,Some(NetEvent::PeerDisconnected{peer_id,..}) if peer_id==guest.local_peer_id));
        }).await.unwrap();
    }

    async fn check_authenticated_quic(internet: bool) {
        let k_a = SigningKey::generate(&mut OsRng);
        let k_b = SigningKey::generate(&mut OsRng);
        let k_intruder = SigningKey::generate(&mut OsRng);
        let pub_a = k_a.verifying_key().to_bytes();
        let pub_b = k_b.verifying_key().to_bytes();

        let start = |key, keys| async move {
            if internet {
                PeerNode::start_iroh(key, Ipv4Addr::LOCALHOST, keys, false)
                    .await
                    .unwrap()
            } else {
                PeerNode::start(key, loopback_cfg(), keys, false)
                    .await
                    .unwrap()
            }
        };
        let mut node_a = start(k_a, vec![pub_a, pub_b]).await;
        let mut node_b = start(k_b, vec![pub_a, pub_b]).await;
        let mut intruder = start(k_intruder, vec![pub_a]).await;
        assert_eq!(node_a.local_peer_id, PeerId::from_public_key(&pub_a));
        assert_eq!(node_a.quic_addr.ip(), Ipv4Addr::LOCALHOST);

        let addr = node_a.quic_addr;
        let dial = || {
            if internet {
                NetCommand::ConnectIroh {
                    expected_key: pub_a,
                }
            } else {
                NetCommand::ConnectPeer {
                    addr,
                    expected_key: Some(pub_a),
                    tcp_fallback: None,
                }
            }
        };
        // Unknown key must be refused before the authenticated channel is announced.
        intruder.send_command(dial()).await.unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(3), intruder.recv_event())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(ev, NetEvent::ConnectFailed {expected_key:Some(key), ..} if key==pub_a));

        // Trusted peer B connects to A.
        node_b.send_command(dial()).await.unwrap();

        // Wait for both sides to see PeerConnected.
        let mut a_connected = false;
        let mut b_connected = false;
        for _ in 0..10 {
            if !a_connected
                && let Ok(Some(NetEvent::PeerConnected {
                    peer_id, transport, ..
                })) = tokio::time::timeout(Duration::from_secs(2), node_a.recv_event()).await
            {
                assert_eq!(transport, if internet { "Iroh direto" } else { "QUIC" });
                assert_eq!(peer_id, node_b.local_peer_id);
                a_connected = true;
            }
            if !b_connected
                && let Ok(Some(NetEvent::PeerConnected { peer_id, .. })) =
                    tokio::time::timeout(Duration::from_secs(2), node_b.recv_event()).await
            {
                assert_eq!(peer_id, node_a.local_peer_id);
                b_connected = true;
            }
            if a_connected && b_connected {
                break;
            }
        }
        assert!(a_connected && b_connected);

        node_b
            .send_command(NetCommand::SendControl {
                to: node_a.local_peer_id,
                message: invite(pub_b),
            })
            .await
            .unwrap();
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(2),node_b.recv_event()).await.unwrap(),Some(NetEvent::InviteWritten{peer_id}) if peer_id==node_a.local_peer_id)
        );
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(2),node_a.recv_event()).await.unwrap(),Some(NetEvent::ControlReceived{from_public_key,message:ControlMessage::MemberInvite{..},..}) if from_public_key==pub_b)
        );

        // A large Iroh IDR exceeds the datagram send buffer. VPN still uses fragments.
        let stream_id = uuid::Uuid::new_v4();
        node_b
            .send_command(NetCommand::SetActiveViewStream {
                stream_id: Some(stream_id),
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let fake_au = Arc::new(Bytes::from(vec![
            0x5Au8;
            if internet { 2_000_000 } else { 24_000 }
        ]));
        node_a
            .send_command(NetCommand::FanoutVideo {
                viewers: vec![node_b.local_peer_id],
                stream_id,
                epoch: 1,
                frame_seq: 1,
                capture_pts_us: 1234,
                is_idr: true,
                has_sps_pps: true,
                access_unit: fake_au.clone(),
            })
            .await
            .unwrap();

        let received = tokio::time::timeout(Duration::from_secs(3), node_b.recv_event())
            .await
            .unwrap()
            .unwrap();
        match received {
            NetEvent::VideoFrameReceived { frame, .. } => {
                assert!(frame.is_idr);
                assert!(frame.data == *fake_au);
            }
            other => panic!("esperava VideoFrameReceived, veio {other:?}"),
        }

        let _ = node_a.send_command(NetCommand::Shutdown).await;
        let _ = node_b.send_command(NetCommand::Shutdown).await;
        let _ = intruder.send_command(NetCommand::Shutdown).await;
    }

    #[tokio::test]
    async fn revoked_peer_is_disconnected_and_rejected_on_reconnect() {
        let k_owner = SigningKey::generate(&mut OsRng);
        let k_member = SigningKey::generate(&mut OsRng);
        let pub_owner = k_owner.verifying_key().to_bytes();
        let pub_member = k_member.verifying_key().to_bytes();

        let mut owner =
            PeerNode::start(k_owner, loopback_cfg(), vec![pub_owner, pub_member], false)
                .await
                .unwrap();
        let mut member =
            PeerNode::start(k_member, loopback_cfg(), vec![pub_owner, pub_member], false)
                .await
                .unwrap();

        member
            .send_command(NetCommand::ConnectPeer {
                addr: owner.quic_addr,
                expected_key: Some(pub_owner),
                tcp_fallback: None,
            })
            .await
            .unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(3), owner.recv_event())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(ev, NetEvent::PeerConnected { .. }));

        assert!(matches!(
            member.recv_event().await,
            Some(NetEvent::PeerConnected { .. })
        ));
        let stream_id = uuid::Uuid::new_v4();
        let audio = ControlMessage::Opus {
            stream_id,
            packet: Bytes::from_static(&[1; 320]),
        };
        owner
            .send_command(NetCommand::SendControl {
                to: member.local_peer_id,
                message: audio.clone(),
            })
            .await
            .unwrap();
        let received = tokio::time::timeout(Duration::from_secs(2), member.recv_event())
            .await
            .unwrap();
        assert!(
            matches!(received,Some(NetEvent::ControlReceived{message:ControlMessage::Opus{stream_id:id,packet},..}) if id==stream_id && packet.as_ref()==[1;320])
        );
        // Revoke member on owner and disconnect.
        owner
            .send_command(NetCommand::UpdateTrust {
                approved_keys: vec![pub_owner],
                allow_applicants: false,
                group_id: None,
            })
            .await
            .unwrap();
        owner
            .send_command(NetCommand::SendControl {
                to: member.local_peer_id,
                message: audio,
            })
            .await
            .unwrap();
        owner
            .send_command(NetCommand::BroadcastControl {
                message: ControlMessage::Ping {
                    nonce: 8,
                    sent_at_ms: 1,
                },
            })
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(200), member.recv_event())
                .await
                .is_err()
        );
        owner
            .send_command(NetCommand::DisconnectPeer {
                peer_id: member.local_peer_id,
                reason: "revoked".into(),
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        while member.try_recv_event().is_some() {}

        // Member tries to reconnect -> must fail!
        member
            .send_command(NetCommand::ConnectPeer {
                addr: owner.quic_addr,
                expected_key: Some(pub_owner),
                tcp_fallback: None,
            })
            .await
            .unwrap();
        let ev2 = tokio::time::timeout(Duration::from_secs(3), member.recv_event())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(ev2, NetEvent::ConnectFailed {expected_key:Some(key), ..} if key==pub_owner)
        );

        let _ = owner.send_command(NetCommand::Shutdown).await;
        let _ = member.send_command(NetCommand::Shutdown).await;
    }

    #[tokio::test]
    async fn authenticated_tcp_tls_fallback_transports_control_and_video() {
        let k_a = SigningKey::generate(&mut OsRng);
        let k_b = SigningKey::generate(&mut OsRng);
        let pub_a = k_a.verifying_key().to_bytes();
        let pub_b = k_b.verifying_key().to_bytes();

        let mut node_a = PeerNode::start(k_a, loopback_cfg(), vec![pub_a, pub_b], false)
            .await
            .unwrap();
        let mut node_b = PeerNode::start(k_b, loopback_cfg(), vec![pub_a, pub_b], false)
            .await
            .unwrap();
        let tcp_a = node_a.tcp_addr.expect("tcp fallback listener bound");

        // Point QUIC to an unused closed port (1) so node_b falls back to authenticated TLS/TCP.
        node_b
            .send_command(NetCommand::ConnectPeer {
                addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1),
                expected_key: Some(pub_a),
                tcp_fallback: Some(tcp_a),
            })
            .await
            .unwrap();

        let ev_a = tokio::time::timeout(Duration::from_secs(8), node_a.recv_event())
            .await
            .unwrap()
            .unwrap();
        match ev_a {
            NetEvent::PeerConnected { transport, .. } => assert_eq!(transport, "TLS/TCP"),
            other => panic!("esperava TLS/TCP PeerConnected, veio {other:?}"),
        }
        let ev_b = tokio::time::timeout(Duration::from_secs(3), node_b.recv_event())
            .await
            .unwrap()
            .unwrap();
        match ev_b {
            NetEvent::PeerConnected { transport, .. } => assert_eq!(transport, "TLS/TCP"),
            other => panic!("esperava TLS/TCP PeerConnected no cliente, veio {other:?}"),
        }

        let stream_id = uuid::Uuid::new_v4();
        let au = Arc::new(Bytes::from(vec![0x33u8; 8_192]));
        node_a
            .send_command(NetCommand::FanoutVideo {
                viewers: vec![node_b.local_peer_id],
                stream_id,
                epoch: 1,
                frame_seq: 1,
                capture_pts_us: 55,
                is_idr: true,
                has_sps_pps: true,
                access_unit: au,
            })
            .await
            .unwrap();

        let rx = tokio::time::timeout(Duration::from_secs(3), node_b.recv_event())
            .await
            .unwrap()
            .unwrap();
        match rx {
            NetEvent::VideoFrameReceived { frame, .. } => {
                assert!(frame.is_idr);
                assert_eq!(frame.data.len(), 8_192);
            }
            other => panic!("esperava VideoFrameReceived via TLS/TCP, veio {other:?}"),
        }

        let _ = node_a.send_command(NetCommand::Shutdown).await;
        let _ = node_b.send_command(NetCommand::Shutdown).await;
    }
}
