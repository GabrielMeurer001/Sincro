use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};

const REPO: &str = "repos/GabrielMeurer001/Sincro/releases";
const LIMIT: u64 = 64 * 1024 * 1024;
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    size: u64,
    digest: Option<String>,
}

pub struct Update {
    pub version: Version,
    asset: Asset,
    signature_id: u64,
    private: bool,
}

fn select(data: &[u8], private: bool, current: &str) -> io::Result<Option<Update>> {
    let release: Release = serde_json::from_slice(data)?;
    let version = Version::parse(
        release
            .tag_name
            .strip_prefix('v')
            .unwrap_or(&release.tag_name),
    )
    .map_err(io::Error::other)?;
    if release.draft
        || release.prerelease
        || !version.pre.is_empty()
        || version
            .cmp_precedence(&Version::parse(current).map_err(io::Error::other)?)
            .is_le()
    {
        return Ok(None);
    }
    let signature_id = release
        .assets
        .iter()
        .find(|a| a.name == "sincro.exe.sig" && a.size == 64)
        .ok_or_else(|| io::Error::other("Assinatura da versão ausente"))?
        .id;
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == "sincro.exe" && (1..=LIMIT).contains(&a.size))
        .ok_or_else(|| io::Error::other("Executável ausente ou acima de 64 MiB."))?;
    let hash = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .unwrap_or_default();
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::other("SHA-256 ausente na versão publicada."));
    }
    Ok(Some(Update {
        version,
        asset,
        signature_id,
        private,
    }))
}

// Only fixed GitHub API paths and numeric asset IDs are accepted. Never forward a token to a redirect.
fn fetch(asset: Option<u64>, private: bool, limit: u64, out: &mut impl Write) -> io::Result<u64> {
    let (endpoint, accept) = match asset {
        None => (
            format!("{REPO}/latest"),
            "Accept: application/vnd.github+json",
        ),
        Some(id) => (
            format!("{REPO}/assets/{id}"),
            "Accept: application/octet-stream",
        ),
    };
    let mut cmd = if private {
        let mut gh = Command::new(r"C:\Program Files\GitHub CLI\gh.exe");
        gh.env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .args(["api", "--hostname", "github.com", "-H", accept, &endpoint]);
        gh
    } else {
        let mut curl = Command::new(r"C:\Windows\System32\curl.exe");
        curl.args([
            "-q",
            "--silent",
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "4",
            "--connect-timeout",
            "5",
            "--max-time",
            if asset.is_some() { "150" } else { "12" },
            "-H",
            accept,
            "--user-agent",
            "Sincro-Updater",
            &format!("https://api.github.com/{endpoint}"),
        ]);
        curl
    };
    let mut child = cmd
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("Sem resposta"))?;
    let result = io::copy(&mut pipe.by_ref().take(limit + 1), out);
    drop(pipe);
    if !matches!(result,Ok(n) if n<=limit) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let n = result?;
    if !status.success() || n > limit {
        return Err(io::Error::other("Falha ao consultar o GitHub."));
    }
    Ok(n)
}

fn latest(current: &str) -> io::Result<Option<Update>> {
    let mut data = Vec::new();
    let private = fetch(None, false, 1024 * 1024, &mut data).is_err();
    if private {
        data.clear();
        fetch(None, true, 1024 * 1024, &mut data)?;
    }
    select(&data, private, current)
}

fn verify(file: &Path, asset: &Asset) -> io::Result<()> {
    let mut f = File::open(file)?;
    let mut hash = Sha256::new();
    let n = io::copy(&mut f, &mut hash)?;
    let digest = format!("sha256:{:x}", hash.finalize());
    if n != asset.size || asset.digest.as_ref() != Some(&digest) {
        return Err(io::Error::other(
            "O arquivo recebido não corresponde ao publicado.",
        ));
    }
    Ok(())
}

struct Download(PathBuf);
impl Drop for Download {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn verify_signature(
    key: &[u8; 32],
    version: &Version,
    digest: &str,
    signature: &[u8],
) -> io::Result<()> {
    let message = format!("Sincro/windows-x64/v{version}/{digest}");
    let key = ed25519_dalek::VerifyingKey::from_bytes(key).map_err(io::Error::other)?;
    let sig = ed25519_dalek::Signature::from_slice(signature).map_err(io::Error::other)?;
    key.verify_strict(message.as_bytes(), &sig)
        .map_err(io::Error::other)
}

impl Update {
    fn download(&self, exe: &Path) -> io::Result<Download> {
        let mut signature = Vec::with_capacity(64);
        fetch(Some(self.signature_id), self.private, 64, &mut signature)?;
        verify_signature(
            include_bytes!("../assets/release.pub"),
            &self.version,
            self.asset
                .digest
                .as_deref()
                .ok_or_else(|| io::Error::other("SHA-256 ausente"))?,
            &signature,
        )?;
        let path = exe.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut file = File::create_new(&path)?;
        let download = Download(path);
        let result = fetch(
            Some(self.asset.id),
            self.private,
            self.asset.size,
            &mut file,
        );
        file.sync_all()?;
        drop(file);
        result?;
        verify(&download.0, &self.asset)?;
        Ok(download)
    }
}

fn replace(exe: &Path, download: Download) -> io::Result<()> {
    let backup = exe.with_extension("exe.anterior");
    fs::rename(exe, &backup)?;
    if let Err(err) = fs::rename(&download.0, exe) {
        fs::rename(backup, exe)?;
        return Err(err);
    }
    Ok(())
}

enum State {
    Current,
    Available(Update),
    Downloading,
    Failed,
    Ready(Download, Asset),
}

pub struct Updater {
    task: Option<JoinHandle<io::Result<State>>>,
    state: State,
    pub message: String,
    restart: Option<PathBuf>,
}

impl Updater {
    pub fn new() -> Self {
        let mut updater = Self {
            task: None,
            state: State::Current,
            message: String::new(),
            restart: None,
        };
        updater.check();
        updater
    }
    pub fn check(&mut self) {
        if self.task.is_some() || matches!(self.state, State::Ready(..)) {
            return;
        }
        self.message = "Consultando o GitHub…".into();
        self.task = Some(thread::spawn(|| {
            Ok(latest(CURRENT)?.map_or(State::Current, State::Available))
        }));
    }

    pub fn show(&mut self, ctx: &egui::Context, busy: bool) {
        if self.task.as_ref().is_some_and(|t| t.is_finished())
            && let Some(handle) = self.task.take()
        {
            let downloading = matches!(self.state, State::Downloading);
            match handle.join() {
                Ok(Ok(state)) => {
                    self.message = match &state {
                        State::Current => "Você já está na versão mais recente.".into(),
                        State::Available(u) => format!("Versão {} disponível.", u.version),
                        State::Ready(..) => "Download verificado.".into(),
                        State::Downloading | State::Failed => String::new(),
                    };
                    self.state = state;
                }
                _ if downloading => {
                    self.state = State::Failed;
                    self.message = "Falha ao baixar ou verificar o arquivo.".into();
                }
                _ => {
                    self.message =
                        "Não foi possível verificar. Confira a internet e o acesso ao repositório."
                            .into()
                }
            }
        }
        if matches!(self.state, State::Current) {
            return;
        }
        use crate::style::{self, Dialog, Face, Reply};
        let label = match &self.state {
            State::Available(update) => format!("Baixar versão {}", update.version),
            State::Ready(..) => "Instalar e reiniciar".into(),
            _ => String::new(),
        };
        let waiting = self.task.is_some();
        let reply = Dialog {
            id: "atualizacao",
            title: "Atualização do Sincro",
            detail: "Seus grupos e ajustes continuam aqui.",
            color: style::MINT,
            faces: &[Face::Bear],
            cancel: "Agora não",
            action: (!label.is_empty() && !waiting).then_some((label.as_str(), !busy)),
        }
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 6.;
            ui.label(style::strong(&self.message, 16.));
            if busy {
                let text = style::muted("Pare de transmitir ou assistir antes de atualizar.", 15.);
                ui.label(text.color(style::WARN));
            }
            if waiting {
                ui.spinner();
            } else if matches!(self.state, State::Available(_)) {
                ui.label(style::muted(
                    "O Sincro vai baixar a versão, conferir o arquivo e pedir para reiniciar.",
                    15.,
                ));
            }
            ui.add_space(10.);
        });
        // Fechar durante o download não o cancela, então a janela fica até ele terminar.
        if waiting {
            return;
        }
        match reply {
            Reply::Stay => {}
            Reply::Close => {
                self.state = State::Current;
                self.message = "Verificação adiada.".into();
            }
            Reply::Confirm => self.advance(ctx),
        }
    }

    fn advance(&mut self, ctx: &egui::Context) {
        match std::mem::replace(&mut self.state, State::Downloading) {
            State::Available(update) => {
                self.message = "Baixando e verificando…".into();
                self.task = Some(thread::spawn(move || {
                    update
                        .download(&std::env::current_exe()?)
                        .map(|file| State::Ready(file, update.asset))
                }));
            }
            State::Ready(download, asset) => {
                self.state = State::Current;
                let installed = verify(&download.0, &asset)
                    .and_then(|()| std::env::current_exe())
                    .and_then(|exe| replace(&exe, download).map(|()| exe));
                match installed {
                    Ok(exe) => {
                        self.restart = Some(exe);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    Err(_) => {
                        self.state = State::Failed;
                        self.message =
                            "Não foi possível instalar nesta pasta. Confira as permissões.".into();
                    }
                }
            }
            other => self.state = other,
        }
    }

    pub fn restart_if_needed(&self) {
        if let Some(exe) = &self.restart
            && let Err(e) = Command::new(exe).spawn()
        {
            tracing::error!(%e,"Falha ao reiniciar. Restaurando o executável anterior.");
            if fs::rename(exe.with_extension("exe.anterior"), exe).is_ok() {
                let _ = Command::new(exe).spawn();
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_releases_only_and_no_downgrade() {
        let mut json = serde_json::json!({"tag_name":"v0.10.0","draft":false,"prerelease":false,
            "assets":[{"name":"sincro.exe","size":8,"digest":format!("sha256:{}","1".repeat(64)),"id":42},{"name":"sincro.exe.sig","size":64,"id":43}]});
        let check = |j: &serde_json::Value, v| select(j.to_string().as_bytes(), false, v);
        assert!(check(&json, "0.9.9").unwrap().is_some());
        assert!(check(&json, "0.10.0").unwrap().is_none());
        assert!(check(&json, "1.0.0").unwrap().is_none());
        json["prerelease"] = true.into();
        assert!(check(&json, "0.9.9").unwrap().is_none());
        json["prerelease"] = false.into();
        let mut unsigned = json.clone();
        unsigned["assets"].as_array_mut().unwrap().pop();
        assert!(check(&unsigned, "0.9.9").is_err());
        json["assets"][0]["digest"] = serde_json::Value::Null;
        assert!(check(&json, "0.9.9").is_err());
    }

    #[test]
    fn signature_binds_version_and_digest() {
        use ed25519_dalek::{Signer, SigningKey};
        let key = SigningKey::from_bytes(&[7; 32]);
        let public = key.verifying_key().to_bytes();
        let sig = key.sign(b"Sincro/windows-x64/v1.0.0/sha256:abc").to_bytes();
        let version = Version::new(1, 0, 0);
        assert!(verify_signature(&public, &version, "sha256:abc", &sig).is_ok());
        assert!(verify_signature(&public, &version, "sha256:xyz", &sig).is_err());
        assert!(verify_signature(&public, &Version::new(1, 0, 1), "sha256:abc", &sig).is_err());
        assert!(verify_signature(&public, &version, "sha256:abc", &[0; 64]).is_err());
    }

    #[test]
    fn integrity_and_replacement_with_rollback() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("sincro.exe");
        let temp = dir.join("novo.tmp");
        let backup = exe.with_extension("exe.anterior");
        fs::write(&exe, b"old").unwrap();
        fs::write(&temp, b"bad").unwrap();
        let asset = Asset {
            id: 1,
            name: "sincro.exe".into(),
            size: 3,
            digest: Some(format!("sha256:{:x}", Sha256::digest(b"new"))),
        };
        assert!(verify(&temp, &asset).is_err());
        fs::write(&temp, b"new").unwrap();
        verify(&temp, &asset).unwrap();
        replace(&exe, Download(temp.clone())).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert!(replace(&exe, Download(temp)).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        fs::remove_file(exe).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    #[ignore = "requires signed portable release"]
    fn local_signature() {
        let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist");
        let digest = format!(
            "sha256:{:x}",
            Sha256::digest(fs::read(dist.join("sincro.exe")).unwrap())
        );
        verify_signature(
            include_bytes!("../assets/release.pub"),
            &Version::parse(CURRENT).unwrap(),
            &digest,
            &fs::read(dist.join("sincro.exe.sig")).unwrap(),
        )
        .unwrap();
    }
    #[test]
    #[ignore = "requires a published GitHub Release"]
    fn github_roundtrip() {
        let update = latest("0.0.0").unwrap().unwrap();
        let exe = std::env::temp_dir().join("sincro-check.exe");
        let downloaded = update.download(&exe).unwrap();
        assert_eq!(&fs::read(&downloaded.0).unwrap()[..2], b"MZ");
        assert!(latest(CURRENT).unwrap().is_none());
    }
}
