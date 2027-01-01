use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum VpnState {
    NotInstalled,
    InstalledStopped,
    Starting,
    AdapterDown,
    AdapterReady,
    PeerConnected,
    Error(String),
}

impl VpnState {
    pub fn label_pt(&self) -> String {
        match self {
            Self::NotInstalled => "Radmin VPN não detectado".into(),
            Self::InstalledStopped => "Radmin instalado, mas parado".into(),
            Self::Starting => "Iniciando Radmin VPN...".into(),
            Self::AdapterDown => "Adaptador VPN inativo ou sem rede".into(),
            Self::AdapterReady => "Adaptador VPN pronto (aguardando amigos)".into(),
            Self::PeerConnected => "Conectado com amigos na VPN".into(),
            Self::Error(msg) => format!("Erro VPN: {msg}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadminInstallInfo {
    pub installed: bool,
    pub exe_path: Option<PathBuf>,
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkAdapterInfo {
    pub friendly_name: String,
    pub description: String,
    pub ipv4: Ipv4Addr,
    pub luid: u64,
    pub is_up: bool,
    pub looks_like_radmin: bool,
    pub looks_like_vpn: bool,
}

pub struct VpnProvider;

impl VpnProvider {
    /// Queries only rules specific to this executable. A matching rule cannot prove reachability.
    #[cfg(windows)]
    pub fn firewall_status(adapter: &str, quic: u16, tcp: u16, discovery: u16) -> String {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        use std::time::{Duration, Instant};
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{FOLDERID_System, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

        const UNKNOWN: &str = "Firewall · Não foi possível verificar as regras.";
        const CHECK: &str = r#"
$ErrorActionPreference = 'Stop'
$WarningPreference = 'SilentlyContinue'
$profiles = @(Get-NetConnectionProfile | Where-Object InterfaceAlias -eq $env:SINCRO_INTERFACE)
if ($profiles.Count -ne 1) { exit 1 }
$category = [string]$profiles[0].NetworkCategory
if ($category -eq 'DomainAuthenticated') { $category = 'Domain' }
$policy = Get-NetFirewallProfile -Name $category -PolicyStore ActiveStore
if ($policy.Enabled -eq 'False') { 'OFF'; exit }
if ($policy.AllowInboundRules -eq 'False') { 'POLICY'; exit }
$rules = Get-NetFirewallApplicationFilter -PolicyStore ActiveStore |
    Where-Object Program -eq $env:SINCRO_EXE | Get-NetFirewallRule |
    Where-Object { $_.Enabled -eq 'True' -and $_.Direction -eq 'Inbound' -and
        ($_.Profile -eq 'Any' -or ([string]$_.Profile -split ',\s*') -contains $category) }
$state = @{ UDP = @{}; TCP = @{} }
foreach ($rule in $rules) {
    $aliases = ($rule | Get-NetFirewallInterfaceFilter).InterfaceAlias
    if ($aliases -notcontains 'Any' -and $aliases -notcontains $env:SINCRO_INTERFACE) { continue }
    $filter = $rule | Get-NetFirewallPortFilter
    foreach ($protocol in 'UDP','TCP') {
        if ($filter.Protocol -notin @('Any', $protocol)) { continue }
        foreach ($port in $env:SINCRO_PORTS -split ',') {
            if ($filter.LocalPort -notcontains 'Any' -and $filter.LocalPort -notcontains $port) { continue }
            if ($state[$protocol][$port] -ne 'Block') { $state[$protocol][$port] = [string]$rule.Action }
        }
    }
}
$q, $t, $d = $env:SINCRO_PORTS -split ','
"$($state.UDP[$q])|$($state.TCP[$t])|$($state.UDP[$d])"
"#;
        let Ok(exe) = std::env::current_exe() else {
            return UNKNOWN.into();
        };
        // SAFETY: the system folder path is copied before freeing the shell allocation once.
        let system = unsafe {
            let Ok(ptr) = SHGetKnownFolderPath(&FOLDERID_System, KF_FLAG_DEFAULT, None) else {
                return UNKNOWN.into();
            };
            let path = ptr.to_string().map(PathBuf::from);
            CoTaskMemFree(Some(ptr.0.cast()));
            path
        };
        let Ok(system) = system else {
            return UNKNOWN.into();
        };
        let powershell = system.join(r"WindowsPowerShell\v1.0");
        // Pass data as environment values, never as PowerShell source or wildcard patterns.
        let Ok(mut child) = Command::new(powershell.join("powershell.exe"))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                CHECK,
            ])
            .env("PSModulePath", powershell.join("Modules"))
            .env("SINCRO_INTERFACE", adapter)
            .env("SINCRO_EXE", exe)
            .env("SINCRO_PORTS", format!("{quic},{tcp},{discovery}"))
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
        else {
            return UNKNOWN.into();
        };
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if start.elapsed() < Duration::from_secs(12) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return UNKNOWN.into();
                }
            }
        }
        let Ok(out) = child.wait_with_output() else {
            return UNKNOWN.into();
        };
        if !out.status.success() {
            return UNKNOWN.into();
        }
        match String::from_utf8_lossy(&out.stdout).trim() {
            "OFF" => "Firewall · Desativado neste perfil.".into(),
            "POLICY" => "Firewall · O perfil ignora regras de entrada.".into(),
            result => {
                let mut entries = result.split('|');
                let mut checks = vec![];
                for (label, port) in [("QUIC", quic), ("TCP", tcp), ("Descoberta", discovery)] {
                    let state = match entries.next() {
                        Some("Allow") => "permissão",
                        Some("Block") => "possível bloqueio",
                        Some("") => "sem regra específica",
                        _ => return UNKNOWN.into(),
                    };
                    if port != 0 {
                        checks.push(format!("{label} {port} · {state}"));
                    }
                }
                if checks.is_empty() || entries.next().is_some() {
                    return UNKNOWN.into();
                }
                format!(
                    "Regras do firewall para este executável · {}",
                    checks.join(" / ")
                )
            }
        }
    }

    /// Detects Radmin VPN via standard Windows uninstall metadata and verified install paths.
    /// Never searches arbitrary executables on PATH and never reads private Radmin config files.
    pub fn inspect_installation(custom_path: Option<&str>) -> RadminInstallInfo {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(custom) = custom_path
            && !custom.trim().is_empty()
        {
            candidates.push(PathBuf::from(custom.trim()));
        }

        #[cfg(windows)]
        {
            if let Some(reg_dir) = find_radmin_install_dir_from_registry() {
                candidates.push(reg_dir.join("RvRvpnGui.exe"));
                candidates.push(reg_dir.join("RadminVPN.exe"));
            }
        }

        candidates.push(PathBuf::from(
            r"C:\Program Files (x86)\Radmin VPN\RvRvpnGui.exe",
        ));
        candidates.push(PathBuf::from(r"C:\Program Files\Radmin VPN\RvRvpnGui.exe"));

        let exe_path = candidates.into_iter().find(|p| is_verified_exe(p));
        let running = is_radmin_running();

        RadminInstallInfo {
            installed: exe_path.is_some() || running,
            exe_path,
            running,
        }
    }

    /// Launches the verified Radmin VPN client if not already running.
    /// Never kills or shuts down Radmin when Sincro closes.
    pub fn open_client(custom_path: Option<&str>) -> Result<bool, String> {
        let info = Self::inspect_installation(custom_path);
        if info.running {
            return Ok(false);
        }
        let Some(exe) = info.exe_path else {
            return Err(
                "Executável do Radmin VPN não encontrado. Instale pelo site oficial ou informe o caminho."
                    .into(),
            );
        };
        Command::new(&exe).spawn().map_err(|e| {
            format!(
                "Não foi possível abrir o Radmin VPN ({}): {e}",
                exe.display()
            )
        })?;
        Ok(true)
    }

    /// Enumerates IPv4 adapters via Windows `GetAdaptersAddresses`.
    /// Does not depend on a fixed IP prefix or friendly name alone.
    pub fn enumerate_adapters() -> Result<Vec<NetworkAdapterInfo>, String> {
        #[cfg(windows)]
        {
            enumerate_adapters_windows()
        }
        #[cfg(not(windows))]
        {
            Ok(Vec::new())
        }
    }

    /// Consult the Windows route table without sending any network packets.
    pub fn internet_ipv4(adapters: &[NetworkAdapterInfo]) -> Option<Ipv4Addr> {
        #[cfg(windows)]
        {
            use windows::Win32::NetworkManagement::{
                IpHelper::{ConvertInterfaceIndexToLuid, GetBestInterface},
                Ndis::NET_LUID_LH,
            };
            let mut index = 0;
            let mut luid = NET_LUID_LH::default();
            // SAFETY: both outputs are initialized stack values, valid for these synchronous calls.
            let id = unsafe {
                if GetBestInterface(u32::from_ne_bytes([1, 1, 1, 1]), &mut index) != 0
                    || ConvertInterfaceIndexToLuid(index, &mut luid).is_err()
                {
                    return None;
                }
                luid.Value
            };
            adapters
                .iter()
                .find(|a| a.luid == id && a.is_up && !a.looks_like_vpn)
                .map(|a| a.ipv4)
        }
        #[cfg(not(windows))]
        {
            let _ = adapters;
            None
        }
    }

    /// Picks the best adapter matching saved preferences, else a detected Radmin adapter if unambiguous.
    pub fn select_adapter<'a>(
        adapters: &'a [NetworkAdapterInfo],
        saved_name: Option<&str>,
        saved_ip: Option<&str>,
    ) -> Option<&'a NetworkAdapterInfo> {
        if let Some(ip_str) = saved_ip
            && let Ok(ip) = ip_str.parse::<Ipv4Addr>()
            && let Some(found) = adapters
                .iter()
                .find(|a| a.is_up && a.looks_like_vpn && a.ipv4 == ip)
        {
            return Some(found);
        }
        if let Some(name) = saved_name
            && let Some(found) = adapters
                .iter()
                .find(|a| a.is_up && a.looks_like_vpn && a.friendly_name.eq_ignore_ascii_case(name))
        {
            return Some(found);
        }
        let radmin_up: Vec<&NetworkAdapterInfo> = adapters
            .iter()
            .filter(|a| a.is_up && a.looks_like_radmin)
            .collect();
        if radmin_up.len() == 1 {
            return Some(radmin_up[0]);
        }
        None
    }

    pub fn compute_state(
        install: &RadminInstallInfo,
        selected_adapter: Option<&NetworkAdapterInfo>,
        has_connected_peers: bool,
    ) -> VpnState {
        if let Some(adapter) = selected_adapter {
            if adapter.is_up {
                if has_connected_peers {
                    return VpnState::PeerConnected;
                }
                return VpnState::AdapterReady;
            }
            return VpnState::AdapterDown;
        }
        if !install.installed {
            return VpnState::NotInstalled;
        }
        if !install.running {
            return VpnState::InstalledStopped;
        }
        VpnState::AdapterDown
    }
}

fn is_verified_exe(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

#[cfg(windows)]
fn find_radmin_install_dir_from_registry() -> Option<PathBuf> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
        RegQueryValueExW,
    };
    use windows::core::PCWSTR;

    let roots = [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ];
    for root in roots {
        let wide_root: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
        let mut hkey = HKEY::default();
        // SAFETY: Registry handle opened with KEY_READ and closed before returning.
        unsafe {
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wide_root.as_ptr()),
                Some(0),
                KEY_READ,
                &mut hkey,
            )
            .is_err()
            {
                continue;
            }
            let mut idx = 0u32;
            let mut name_buf = [0u16; 256];
            loop {
                let mut name_len = name_buf.len() as u32;
                let res = RegEnumKeyExW(
                    hkey,
                    idx,
                    Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                );
                if res.is_err() {
                    break;
                }
                idx += 1;
                let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let sub_wide: Vec<u16> = sub_name.encode_utf16().chain(Some(0)).collect();
                let mut sub_key = HKEY::default();
                if RegOpenKeyExW(
                    hkey,
                    PCWSTR(sub_wide.as_ptr()),
                    Some(0),
                    KEY_READ,
                    &mut sub_key,
                )
                .is_ok()
                {
                    let display = read_reg_sz(sub_key, "DisplayName").unwrap_or_default();
                    let lower = display.to_ascii_lowercase();
                    if lower.contains("radmin vpn")
                        && !lower.contains("radmin server")
                        && let Some(loc) = read_reg_sz(sub_key, "InstallLocation")
                    {
                        let _ = RegCloseKey(sub_key);
                        let _ = RegCloseKey(hkey);
                        let p = PathBuf::from(loc.trim_matches('"'));
                        if p.is_dir() {
                            return Some(p);
                        }
                    }
                    let _ = RegCloseKey(sub_key);
                }
            }
            let _ = RegCloseKey(hkey);
        }
    }

    unsafe fn read_reg_sz(hkey: HKEY, value_name: &str) -> Option<String> {
        let wide: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
        let mut kind = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
        let mut len = 0u32;
        // SAFETY: Caller passes an open registry handle with KEY_READ.
        unsafe {
            if RegQueryValueExW(
                hkey,
                PCWSTR(wide.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut len),
            )
            .is_err()
                || kind != REG_SZ
                || len < 2
            {
                return None;
            }
            let mut buf = vec![0u16; (len as usize).div_ceil(2)];
            if RegQueryValueExW(
                hkey,
                PCWSTR(wide.as_ptr()),
                None,
                Some(&mut kind),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut len),
            )
            .is_err()
            {
                return None;
            }
            let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..nul]))
        }
    }

    None
}

#[cfg(windows)]
fn is_radmin_running() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: Toolhelp snapshot handle is checked and closed before exit.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let nul = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..nul]).to_ascii_lowercase();
                if name == "rvrvpngui.exe" || name == "rvcontrolsvc.exe" || name == "radminvpn.exe"
                {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

#[cfg(not(windows))]
fn is_radmin_running() -> bool {
    false
}

#[cfg(windows)]
fn enumerate_adapters_windows() -> Result<Vec<NetworkAdapterInfo>, String> {
    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut buf_len = 16 * 1024u32;
    let mut buf = vec![0u8; buf_len as usize];

    // SAFETY: `GetAdaptersAddresses` writes linked structures into our aligned backing buffer;
    // pointers stay valid while `buf` is alive.
    unsafe {
        let mut ret = GetAdaptersAddresses(
            AF_INET.0 as u32,
            flags,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut buf_len,
        );
        if ret == ERROR_BUFFER_OVERFLOW.0 {
            buf.resize(buf_len as usize, 0);
            ret = GetAdaptersAddresses(
                AF_INET.0 as u32,
                flags,
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut buf_len,
            );
        }
        if ret != NO_ERROR.0 {
            return Err(format!("GetAdaptersAddresses falhou com código {ret}"));
        }

        let mut results = Vec::new();
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let adapter = &*cur;
            let friendly_name = adapter.FriendlyName.to_string().unwrap_or_default();
            let description = adapter.Description.to_string().unwrap_or_default();
            let is_up = adapter.OperStatus == IfOperStatusUp;
            let luid = adapter.Luid.Value;

            let lower_f = friendly_name.to_ascii_lowercase();
            let lower_d = description.to_ascii_lowercase();
            let looks_like_radmin = lower_f.contains("radmin")
                || lower_d.contains("radmin")
                || lower_d.contains("famatech");
            let looks_like_vpn = looks_like_radmin
                || lower_f.contains("vpn")
                || lower_f.contains("tailscale")
                || lower_f.contains("zerotier")
                || lower_d.contains("wintun")
                || lower_d.contains("wireguard")
                || lower_d.contains("vpn");

            let mut unicast = adapter.FirstUnicastAddress;
            while !unicast.is_null() {
                let ua = &*unicast;
                let sa = ua.Address.lpSockaddr;
                if !sa.is_null() && (*sa).sa_family == AF_INET {
                    let sin = &*(sa as *const SOCKADDR_IN);
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                    if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() {
                        results.push(NetworkAdapterInfo {
                            friendly_name: friendly_name.clone(),
                            description: description.clone(),
                            ipv4: ip,
                            luid,
                            is_up,
                            looks_like_radmin,
                            looks_like_vpn,
                        });
                    }
                }
                unicast = ua.Next;
            }
            cur = adapter.Next;
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_ethernet_is_never_a_vpn() {
        let lan = NetworkAdapterInfo {
            friendly_name: "Ethernet".into(),
            description: String::new(),
            ipv4: Ipv4Addr::new(192, 168, 0, 5),
            luid: 1,
            is_up: true,
            looks_like_radmin: false,
            looks_like_vpn: false,
        };
        assert!(
            VpnProvider::select_adapter(&[lan], Some("Ethernet"), Some("192.168.0.5")).is_none()
        );
    }

    #[test]
    fn enumerate_adapters_runs_on_windows() {
        let adapters = VpnProvider::enumerate_adapters().expect("enumerate adapters");
        // Any active Windows workstation has at least one non-loopback IPv4 adapter.
        assert!(!adapters.is_empty());
    }
}
