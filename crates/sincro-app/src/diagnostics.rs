use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(15 * 60);
const MAX_ATTEMPTS: usize = 8;
const MAX_STEPS: usize = 24;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Starting,
    Invite,
    Manual,
    Reconnect,
    Incoming,
    AdapterMissing,
    PortsReady,
    TcpUnavailable,
    QuicFailed,
    TcpFailed,
    RelayUnavailable,
    Incompatible,
    DiscoveryUnavailable,
    BindFailed,
    Connecting,
    Quic,
    Tcp,
    Iroh,
    Direct,
    Relay,
    Authenticated,
    AuthFailed,
    Queued,
    Written,
    QueueFailed,
    Received,
    Approved,
    WrongGroup,
    Rejected,
    Online,
    Timeout,
    Unreachable,
    StreamAnnounced,
    WatchRequested,
    ViewerAccepted,
    WatchAccepted,
    WatchRejected,
    VideoReceived,
    KeyframeRequested,
    Decoded,
    DecodeFailed,
    VideoTimeout,
    Disconnected,
}

impl Stage {
    fn label(self) -> &'static str {
        match self {
            Self::Starting => "Iniciando a rede",
            Self::Invite => "Entrada por convite",
            Self::Manual => "Conexão manual",
            Self::Reconnect => "Reconexão",
            Self::Incoming => "Conexão recebida",
            Self::AdapterMissing => "Adaptador indisponível",
            Self::PortsReady => "Portas abertas",
            Self::QuicFailed => "QUIC falhou",
            Self::TcpFailed => "A alternativa TCP falhou",
            Self::RelayUnavailable => "O serviço de encontro do Iroh ainda não respondeu",
            Self::Incompatible => "Versões do protocolo incompatíveis",
            Self::TcpUnavailable => "Porta TCP indisponível",
            Self::DiscoveryUnavailable => "Descoberta UDP indisponível",
            Self::BindFailed => "Falha ao abrir a porta",
            Self::Connecting => "Conectando",
            Self::Quic => "QUIC",
            Self::Tcp => "TLS/TCP",
            Self::Iroh => "Iroh",
            Self::Direct => "Conexão direta",
            Self::Relay => "Retransmissão",
            Self::Authenticated => "Identidade confirmada",
            Self::AuthFailed => "Falha de autenticação",
            Self::Queued => "Pedido na fila",
            Self::Written => "Pedido enviado",
            Self::QueueFailed => "Fila indisponível",
            Self::Received => "Pedido recebido pelo dono",
            Self::Approved => "Entrada aprovada",
            Self::WrongGroup => "O dono está em outro grupo",
            Self::Rejected => "Pedido recusado",
            Self::Online => "Presença confirmada",
            Self::Timeout => "Tempo de espera esgotado",
            Self::Unreachable => "Sem conexão com o outro computador",
            Self::StreamAnnounced => "Transmissão anunciada",
            Self::WatchRequested => "Pedido para assistir enviado",
            Self::ViewerAccepted => "Espectador autorizado",
            Self::WatchAccepted => "Pedido para assistir confirmado",
            Self::WatchRejected => "Pedido para assistir recusado",
            Self::VideoReceived => "Primeiro quadro recebido",
            Self::KeyframeRequested => "Solicitada imagem completa",
            Self::Decoded => "Imagem decodificada",
            Self::DecodeFailed => "Falha ao decodificar vídeo",
            Self::VideoTimeout => "Sem imagem após 15 segundos",
            Self::Disconnected => "Conexão encerrada",
        }
    }
}

struct Attempt {
    local_id: u64,
    internet: bool,
    started: Instant,
    reference: Option<(String, Instant)>,
    steps: VecDeque<(u64, Stage)>,
    id: Uuid,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

// Keep the preview and exported snapshot identical, even when new events arrive.
#[derive(Clone)]
pub struct Report {
    id: Uuid,
    body: String,
}

impl Report {
    pub fn as_str(&self) -> &str {
        &self.body
    }
}

#[derive(Default)]
pub struct Diagnostics {
    attempts: VecDeque<Attempt>,
    // Only the Windows check's fixed labels and port numbers, never raw shell output.
    pub firewall: Option<String>,
}

impl Diagnostics {
    pub fn record(&mut self, attempt: u64, internet: bool, stage: Stage) {
        let now = Instant::now();
        self.attempts.retain(|a| a.started.elapsed() < TTL);
        let mut current = self
            .attempts
            .iter()
            .position(|a| a.local_id == attempt && a.internet == internet)
            .and_then(|idx| self.attempts.remove(idx))
            .unwrap_or_else(|| Attempt {
                local_id: attempt,
                internet,
                started: now,
                reference: None,
                steps: VecDeque::new(),
                id: Uuid::new_v4(),
            });
        if current.steps.len() == MAX_STEPS {
            current.steps.pop_front();
        }
        current
            .steps
            .push_back((current.started.elapsed().as_millis() as u64, stage));
        self.attempts.push_front(current);
        self.attempts.truncate(MAX_ATTEMPTS);
        tracing::info!(attempt, internet, ?stage, "etapa de conexão");
    }

    pub fn correlate(&mut self, attempt: u64, reference: Uuid, issued_unix_secs: u64) {
        let Some(elapsed) = now_secs().checked_sub(issued_unix_secs) else {
            return;
        };
        if elapsed >= TTL.as_secs()
            || reference.get_version_num() != 4
            || reference.get_variant() != uuid::Variant::RFC4122
        {
            return;
        }
        if let Some(a) = self.attempts.iter_mut().find(|a| a.local_id == attempt) {
            // Never echo an identifier supplied by a peer verbatim.
            let digest = format!("{:x}", Sha256::digest(reference.as_bytes()));
            a.reference = Some((
                digest[..16].to_owned(),
                Instant::now() + (TTL - Duration::from_secs(elapsed)),
            ));
        }
    }

    pub fn summary(&self) -> String {
        let Some(a) = self.attempts.front().filter(|a| a.started.elapsed() < TTL) else {
            return "Nenhuma tentativa recente.".into();
        };
        let steps: Vec<_> = a
            .steps
            .iter()
            .skip(a.steps.len().saturating_sub(6))
            .map(|(_, stage)| stage.label())
            .collect();
        format!(
            "{} · {}",
            if a.internet { "Internet" } else { "VPN" },
            steps.join(" → ")
        )
    }

    pub fn preview(&self) -> Option<Report> {
        let attempts: Vec<_> = self
            .attempts
            .iter()
            .filter(|a| a.started.elapsed() < TTL)
            .map(|a| {
                let mut entry = json!({
                    "tentativa": a.id.simple().to_string(),
                    "modo": if a.internet { "Iroh" } else { "VPN" },
                    "etapas": a.steps.iter().map(|(ms, stage)| json!({
                        "ms": ms, "codigo": stage, "descricao": stage.label(),
                    })).collect::<Vec<_>>(),
                });
                if let Some((reference, expiry)) = &a.reference
                    && *expiry > Instant::now()
                {
                    entry["referencia_temporaria"] = json!(reference);
                }
                entry
            })
            .collect();
        if attempts.is_empty() {
            return None;
        }
        let snapshot = json!({
            "sincro": env!("CARGO_PKG_VERSION"),
            "sistema": "Windows",
            "regras_firewall_vpn": self.firewall,
            "tentativas_recentes": attempts,
        });
        Some(Report {
            id: Uuid::new_v4(),
            body: serde_json::to_string_pretty(&snapshot).ok()?,
        })
    }

    pub fn export(&self, report: &Report, dir: &Path) -> io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("diagnostico-{}.json", report.id));
        let mut file = std::fs::File::create_new(&path)?;
        file.write_all(report.body.as_bytes())?;
        file.sync_all()?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempts_are_separate_bounded_and_expire() {
        let mut d = Diagnostics::default();
        assert!(d.preview().is_none());
        d.record(1, true, Stage::Invite);
        d.record(2, false, Stage::Reconnect);
        d.record(1, true, Stage::Received);
        assert_eq!(d.attempts.len(), 2);
        assert_eq!(d.attempts[0].steps.len(), 2);
        assert_eq!(d.attempts[1].steps.len(), 1);
        assert_eq!(
            d.summary(),
            "Internet · Entrada por convite → Pedido recebido pelo dono"
        );
        for i in 0..=MAX_ATTEMPTS {
            for _ in 0..=MAX_STEPS {
                d.record(i as u64, true, Stage::Connecting);
            }
        }
        assert_eq!(d.attempts.len(), MAX_ATTEMPTS);
        for a in &mut d.attempts {
            assert_eq!(a.steps.len(), MAX_STEPS);
            a.started -= TTL;
        }
        assert!(d.preview().is_none());
    }

    #[test]
    fn exported_snapshot_is_sanitized_and_never_overwrites() {
        let mut d = Diagnostics::default();
        let id = Uuid::new_v4();
        d.record(7, true, Stage::Invite);
        for (reference, issued) in [
            (id, now_secs() - TTL.as_secs()),
            (id, u64::MAX),
            (Uuid::nil(), now_secs()),
        ] {
            d.correlate(7, reference, issued);
            assert!(
                !d.preview()
                    .unwrap()
                    .as_str()
                    .contains("referencia_temporaria")
            );
        }
        d.correlate(7, id, now_secs());
        let snapshot = d.preview().unwrap();
        d.record(7, true, Stage::Timeout);
        assert!(snapshot.as_str().contains("referencia_temporaria"));
        assert!(!snapshot.as_str().contains(&id.to_string()));
        assert!(!snapshot.as_str().contains(&id.simple().to_string()));
        assert!(!snapshot.as_str().contains("timeout"));
        let dir = std::env::temp_dir().join(format!("sincro-diag-{id}"));
        let path = d.export(&snapshot, &dir).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), snapshot.as_str());
        assert_eq!(
            d.export(&snapshot, &dir).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
