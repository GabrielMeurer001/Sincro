use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::{fs, io::Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = sincro_win::local_app_data_dir().with_file_name("SincroPublisher");
    if !dir.is_absolute() {
        return Err("LocalAppData indisponível".into());
    }
    let path = dir.join("release.dpapi");
    let public = "crates/sincro-app/assets/release.pub";
    if std::env::args().nth(1).as_deref() == Some("init") {
        if std::path::Path::new(public).exists() {
            return Err("Chave pública já existe".into());
        }
        fs::create_dir_all(dir)?;
        let seed = rand::random::<[u8; 32]>();
        let encrypted = sincro_win::dpapi_protect(&seed)?;
        fs::File::create_new(path)?.write_all(&encrypted)?;
        fs::File::create_new(public)?
            .write_all(SigningKey::from_bytes(&seed).verifying_key().as_bytes())?;
        return Ok(());
    }
    let seed = sincro_win::dpapi_unprotect(&fs::read(path)?)?;
    let key = SigningKey::from_bytes(seed.as_slice().try_into()?);
    if fs::read(public)? != key.verifying_key().to_bytes() {
        return Err("Chave incorreta".into());
    }
    let exe = fs::read("dist/sincro.exe")?;
    let message = format!(
        "Sincro/windows-x64/v{}/sha256:{:x}",
        env!("CARGO_PKG_VERSION"),
        Sha256::digest(&exe)
    );
    let sig = key.sign(message.as_bytes());
    key.verifying_key()
        .verify_strict(message.as_bytes(), &sig)?;
    fs::write("dist/sincro.exe.sig", sig.to_bytes())?;
    Ok(())
}
