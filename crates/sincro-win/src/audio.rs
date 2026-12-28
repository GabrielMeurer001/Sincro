use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use wasapi::{AudioClient, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT},
    System::{
        Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Application {
    pub pid: u32,
    pub name: String,
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: The wrapper exclusively owns a successful snapshot or process handle.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn applications() -> Vec<Application> {
    let mut processes = BTreeMap::new();
    // SAFETY: Toolhelp initializes a sized entry. The snapshot lives through enumeration.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return vec![];
        };
        let snapshot = Handle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot.0, &mut entry).is_err() {
            return vec![];
        }
        loop {
            let end = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase();
            processes.insert(entry.th32ProcessID, (entry.th32ParentProcessID, name));
            if Process32NextW(snapshot.0, &mut entry).is_err() {
                break;
            }
        }
    }
    let mut roots = Vec::new();
    for (&pid, (parent, name)) in &processes {
        if pid == std::process::id()
            || !name.ends_with(".exe")
            || processes.get(parent).is_some_and(|(_, n)| n == name)
        {
            continue;
        }
        roots.push(Application {
            pid,
            name: name.clone(),
        });
    }
    roots.sort_by_key(|a| (!a.name.starts_with("discord"), a.name.clone()));
    roots
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
struct Apartment;
impl Apartment {
    fn new() -> Result<Self> {
        // SAFETY: Called once on a dedicated worker, dropped after its WASAPI objects.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Balanced with successful initialization on this thread.
        unsafe {
            CoUninitialize();
        }
    }
}

fn format() -> WaveFormat {
    WaveFormat::new(16, 16, SampleType::Int, 48000, 2, None)
}

pub enum Source {
    Computer,
    Except(Application),
    Only(Application),
}

pub fn capture(source: &Source, stop: &AtomicBool, mut send: impl FnMut(&[u8])) -> Result<()> {
    let _apt = Apartment::new()?;
    let (target, include) = match source {
        Source::Computer => (None, false),
        Source::Except(app) => (Some(app), false),
        Source::Only(app) => (Some(app), true),
    };
    let pid = target.map_or(std::process::id(), |a| a.pid);
    // SAFETY: Synchronization only. The handle pins the process identity until capture ends.
    let handle = Handle(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid)? });
    if let Some(app) = target {
        let apps = applications();
        if !apps.contains(app) || apps.iter().filter(|a| a.name == app.name).count() != 1 {
            return Err("Aplicativo encerrado ou com várias instâncias independentes".into());
        }
    }
    let mut client = AudioClient::new_application_loopback_client(pid, include).join()?;
    client.initialize_client(
        &format(),
        Direction::Capture,
        StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: 0,
        },
        None,
    )?;
    let event = client.set_get_eventhandle()?;
    let input = client.get_audiocaptureclient()?;
    let mut data = [0u8; 19200];
    client.start_stream()?;
    while !stop.load(Ordering::Acquire) {
        let _ = event.wait_for_event(40);
        // SAFETY: A nonblocking wait on the owned handle never accesses process memory.
        if unsafe { WaitForSingleObject(handle.0, 0) } != WAIT_TIMEOUT {
            return Err("O aplicativo selecionado fechou".into());
        }
        if input.get_next_packet_size()?.unwrap_or_default() == 0 {
            continue;
        }
        let (frames, info) = input.read_from_device(&mut data)?;
        if info.flags.silent {
            continue;
        }
        for chunk in data[..frames as usize * 4].chunks(3840) {
            if !stop.load(Ordering::Acquire) && !chunk.is_empty() {
                send(chunk);
            }
        }
    }
    client.stop_stream()?;
    Ok(())
}

pub fn playback(rx: std::sync::mpsc::Receiver<Vec<u8>>) -> Result<()> {
    let _apt = Apartment::new()?;
    let device = DeviceEnumerator::new()?.get_default_device(Direction::Render)?;
    let mut client = device.get_iaudioclient()?;
    client.initialize_client(
        &format(),
        Direction::Render,
        StreamMode::PollingShared {
            autoconvert: true,
            buffer_duration_hns: 600_000,
        },
        None,
    )?;
    let output = client.get_audiorenderclient()?;
    client.start_stream()?;
    while let Ok(packet) = rx.recv() {
        for _ in 0..10 {
            if client.get_available_space_in_frames()? as usize >= packet.len() / 4 {
                output.write_to_device(&packet, None)?;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    client.stop_stream()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_filter_never_falls_back_to_the_full_mix() {
        let missing = Application {
            pid: u32::MAX,
            name: "missing.exe".into(),
        };
        assert!(
            capture(&Source::Only(missing), &AtomicBool::new(true), |_| panic!(
                "unexpected sound"
            ))
            .is_err()
        );
    }

    #[test]
    #[ignore = "requires running Discord and Windows audio"]
    fn activate_discord_filters_without_reading_samples() {
        let discord = applications()
            .into_iter()
            .find(|a| a.name == "discord.exe")
            .expect("Discord running");
        for source in [Source::Except(discord.clone()), Source::Only(discord)] {
            capture(&source, &AtomicBool::new(true), |_| {
                panic!("unexpected sample")
            })
            .unwrap();
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        tx.send(vec![0u8; 1920]).unwrap();
        drop(tx);
        playback(rx).unwrap();
    }
}
