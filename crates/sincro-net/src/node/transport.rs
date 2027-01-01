use super::*;
use crate::tls::ALPN_SINCRO;
use iroh::{EndpointAddr, EndpointId, RelayMode, SecretKey, endpoint::presets};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;

// The shared relay is the rendezvous. No endpoint addresses are published to a DNS directory.
fn rendezvous() -> iroh::RelayUrl {
    iroh::defaults::prod::default_na_east_relay().url
}

// Loopback probes must be able to dial by key without reaching any public service.
#[cfg(any(test, feature = "test-loopback"))]
static LOOPBACK: std::sync::LazyLock<iroh::address_lookup::memory::MemoryLookup> =
    std::sync::LazyLock::new(Default::default);

pub(super) async fn internet_endpoint(
    key: &SigningKey,
    ip: Ipv4Addr,
) -> Result<(iroh::Endpoint, SocketAddr), NetError> {
    if ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() {
        return Err(NetError::ForbiddenUnspecifiedBind);
    }
    let builder = iroh::Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr(SocketAddr::from((ip, 0)))
        .map_err(|e| NetError::Io(e.to_string()))?
        .secret_key(SecretKey::from_bytes(&key.to_bytes()))
        .alpns(vec![ALPN_SINCRO.to_vec()]);
    let ep = if ip.is_loopback() {
        #[cfg(not(any(test, feature = "test-loopback")))]
        return Err(NetError::Io(
            "Loopback disponível apenas para testes.".into(),
        ));
        #[cfg(any(test, feature = "test-loopback"))]
        builder
            .relay_mode(RelayMode::Disabled)
            .address_lookup(LOOPBACK.clone())
    } else {
        builder.relay_mode(RelayMode::custom([rendezvous()]))
    }
    .bind()
    .await
    .map_err(|e| NetError::Io(e.to_string()))?;
    let sockets = ep.bound_sockets();
    if sockets.len() != 1 || sockets[0].ip() != ip {
        ep.close().await;
        return Err(NetError::Io(
            "Iroh não usou apenas o adaptador escolhido".into(),
        ));
    }
    #[cfg(any(test, feature = "test-loopback"))]
    if ip.is_loopback() {
        LOOPBACK.set_endpoint_info(EndpointAddr::new(ep.id()).with_ip_addr(sockets[0]));
    }
    Ok((ep, sockets[0]))
}

pub(super) fn accept_internet(ep: iroh::Endpoint, state: Sessions) {
    if !ep.bound_sockets().iter().any(|s| s.ip().is_loopback()) {
        let ep = ep.clone();
        let tx = state.events.clone();
        tokio::spawn(async move {
            if timeout(Duration::from_secs(10), ep.online()).await.is_err() {
                diagnostic(&tx, "iroh_relay", "O retransmissor ainda não respondeu.");
            }
        });
    }
    tokio::spawn(async move {
        // Bound the number of incoming handshakes and sessions, including pending applicants.
        let slots = Arc::new(tokio::sync::Semaphore::new(12));
        while let Some(incoming) = ep.accept().await {
            let Ok(permit) = slots.clone().try_acquire_owned() else {
                incoming.refuse();
                continue;
            };
            let state = state.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let Ok(Ok(conn)) = timeout(Duration::from_secs(8), async { incoming.await }).await
                else {
                    diagnostic(
                        &state.events,
                        "iroh_auth",
                        "A autenticação Iroh não foi concluída.",
                    );
                    return;
                };
                if conn.alpn() != ALPN_SINCRO
                    || !state.trust.allows_incoming(conn.remote_id().as_bytes())
                {
                    conn.close(1u32.into(), b"not-authorized");
                    diagnostic(
                        &state.events,
                        "iroh_auth",
                        "Identidade sem permissão para conectar.",
                    );
                    return;
                }
                handle_quic_connection(Quic::Internet(conn), false, state).await;
            });
        }
    });
}

pub(super) async fn dial_internet(ep: iroh::Endpoint, expected_key: [u8; 32], state: Sessions) {
    let result = async {
        let id = EndpointId::from_bytes(&expected_key).map_err(|_| "Chave Iroh inválida.")?;
        let mut addr = EndpointAddr::new(id);
        if !ep.bound_sockets().iter().any(|s| s.ip().is_loopback()) {
            addr = addr.with_relay_url(rendezvous());
        }
        let conn = timeout(Duration::from_secs(10), ep.connect(addr, ALPN_SINCRO))
            .await
            .map_err(|_| "Sem resposta na conexão Iroh.")?
            .map_err(|_| "Não foi possível conectar ao amigo pelo Iroh.")?;
        if conn.remote_id() != id {
            conn.close(1u32.into(), b"identity-mismatch");
            return Err("Identidade Iroh diferente da esperada.");
        }
        Ok(conn)
    }
    .await;
    match result {
        Ok(conn) => handle_quic_connection(Quic::Internet(conn), true, state).await,
        Err(reason) => {
            let _ = state
                .events
                .send(NetEvent::ConnectFailed {
                    expected_key: Some(expected_key),
                    stage: "iroh_connect",
                    reason: reason.into(),
                })
                .await;
        }
    }
}

#[derive(Clone)]
pub(super) enum Quic {
    Vpn(Connection),
    Internet(iroh::endpoint::Connection),
}

type Streams = (
    Box<dyn AsyncWrite + Unpin + Send>,
    Box<dyn AsyncRead + Unpin + Send>,
);

fn route(path: &iroh::endpoint::Path<'_>) -> &'static str {
    if path.is_ip() {
        "Iroh direto"
    } else if path.is_relay() {
        "Iroh relay"
    } else {
        "Iroh"
    }
}

impl Quic {
    pub(super) fn identity(&self) -> Option<([u8; 32], SocketAddr)> {
        match self {
            Self::Vpn(c) => Some((peer_pubkey_from_quic(c)?, c.remote_address())),
            // No routable VPN address exists for an Iroh session.
            Self::Internet(c) => Some((*c.remote_id().as_bytes(), (Ipv4Addr::LOCALHOST, 0).into())),
        }
    }

    pub(super) fn transport(&self) -> &'static str {
        match self {
            Self::Vpn(_) => "QUIC",
            Self::Internet(c) => c
                .paths()
                .iter()
                .find(|p| p.is_selected())
                .map_or("Iroh", |p| route(&p)),
        }
    }

    pub(super) fn watch_route(
        &self,
        mut last: &'static str,
        peer_id: PeerId,
        events: mpsc::Sender<NetEvent>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let Self::Internet(conn) = self else {
            return None;
        };
        let conn = conn.clone();
        Some(tokio::spawn(async move {
            let mut paths = conn.paths_stream();
            while let Some(path) = paths
                .wait_any(|p| p.is_selected() && route(p) != last)
                .await
            {
                last = route(&path);
                if events
                    .send(NetEvent::RouteChanged {
                        peer_id,
                        transport: last,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }))
    }

    pub(super) async fn control(&self, outgoing: bool) -> Option<Streams> {
        let (mut send, mut recv): Streams = match self {
            Self::Vpn(c) => {
                let (s, r) = if outgoing {
                    c.open_bi().await
                } else {
                    c.accept_bi().await
                }
                .ok()?;
                (Box::new(s), Box::new(r))
            }
            Self::Internet(c) => {
                let (s, r) = if outgoing {
                    c.open_bi().await
                } else {
                    c.accept_bi().await
                }
                .ok()?;
                (Box::new(s), Box::new(r))
            }
        };
        // A peer must acknowledge the preface before we announce an authenticated session.
        if outgoing {
            send.write_all(b"SNC0").await.ok()?;
        }
        let mut preface = [0u8; 4];
        recv.read_exact(&mut preface).await.ok()?;
        if &preface != b"SNC0" {
            return None;
        }
        if !outgoing {
            send.write_all(b"SNC0").await.ok()?;
        }
        Some((send, recv))
    }

    pub(super) fn close(&self, code: u32, reason: &[u8]) {
        match self {
            Self::Vpn(c) => c.close(code.into(), reason),
            Self::Internet(c) => c.close(code.into(), reason),
        }
    }
    pub(super) fn max_datagram_size(&self) -> Option<usize> {
        match self {
            Self::Vpn(c) => c.max_datagram_size(),
            Self::Internet(c) => c.max_datagram_size(),
        }
    }
    pub(super) fn send_datagram(&self, frag: Bytes) -> bool {
        match self {
            Self::Vpn(c) => c.send_datagram(frag).is_ok(),
            Self::Internet(c) => c.send_datagram(frag).is_ok(),
        }
    }
    pub(super) async fn read_datagram(&self) -> Option<Bytes> {
        match self {
            Self::Vpn(c) => c.read_datagram().await.ok(),
            Self::Internet(c) => c.read_datagram().await.ok(),
        }
    }
}
