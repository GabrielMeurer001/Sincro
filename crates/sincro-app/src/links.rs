use sincro_protocol::InviteToken;
use std::fs::{self, File};
use std::io;
use std::path::Path;

// A second URL activation hands off to the running window without opening its data store.
pub fn launch() -> io::Result<Option<File>> {
    let dir = sincro_win::local_app_data_dir();
    fs::create_dir_all(&dir)?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let link = match args.as_slice() {
        [flag, value] if flag == "--invite" => value.to_str().filter(|s| valid(s)),
        _ => None,
    };
    start(&dir, link)
}

fn valid(link: &str) -> bool {
    link.len() <= 2100
        && (link.starts_with(InviteToken::LINK_PREFIX)
            || link.starts_with(InviteToken::INTERNET_LINK))
        && InviteToken::decode_string(link).is_ok()
}

fn start(dir: &Path, link: Option<&str>) -> io::Result<Option<File>> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("instance.lock"))?;
    if let Some(link) = link {
        let tmp = dir.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        fs::write(&tmp, link)?;
        fs::rename(tmp, dir.join("invite.pending"))?;
    }
    // The updater starts the replacement just before the original process exits.
    for _ in 0..30 {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(fs::TryLockError::WouldBlock) if link.is_some() => return Ok(None),
            Err(fs::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(50))
            }
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
    Ok(None)
}

pub fn take(dir: &Path) -> Option<String> {
    let path = dir.join("invite.pending");
    let len = path.metadata().ok()?.len();
    let text = (len <= 2100)
        .then(|| fs::read_to_string(&path).ok())
        .flatten();
    fs::remove_file(path).ok()?;
    text.filter(|s| valid(s))
}

#[cfg(windows)]
pub fn register() -> io::Result<()> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let exe = std::env::current_exe()?;
    let command = format!("\"{}\" --invite \"%1\"", exe.display());
    let classes = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(
        r"Software\Classes",
        winreg::enums::KEY_READ | winreg::enums::KEY_WRITE,
    )?;
    let (key, disposition) = classes.create_subkey("sincro")?;
    if disposition == winreg::enums::REG_OPENED_EXISTING_KEY
        && key.get_value::<String, _>("").as_deref().ok() != Some("URL:Sincro")
    {
        return Err(io::Error::other(
            "O protocolo já pertence a outro aplicativo.",
        ));
    }
    key.set_value("", &"URL:Sincro")?;
    key.create_subkey(r"shell\open\command")?
        .0
        .set_value("", &command)?;
    key.set_value("URL Protocol", &"")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn link_is_delivered_once_to_the_running_instance() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let primary = start(&dir, None).unwrap().unwrap();
        let token = InviteToken {
            version: sincro_protocol::PROTOCOL_MAJOR,
            group_id: uuid::Uuid::new_v4(),
            group_name: "Amigos".into(),
            owner_id: sincro_protocol::PeerId::from_public_key(&[1; 32]),
            owner_public_key: [1; 32],
            route: sincro_protocol::InviteRoute::Vpn {
                addr: "26.1.2.3:45451".parse().unwrap(),
                tcp_port: 45452,
            },
        };
        let link = token.link().unwrap();
        assert!(start(&dir, Some(&link)).unwrap().is_none());
        assert_eq!(take(&dir), Some(link));
        assert_eq!(take(&dir), None);
        assert!(!valid("sincro://entrar/invalid?run=1"));
        drop(primary);
        fs::remove_dir_all(dir).unwrap();
    }
}
