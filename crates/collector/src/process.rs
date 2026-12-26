//! Turns process ids into apps a person would recognise.

use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, QueryDosDeviceW, VerQueryValueW,
};
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::core::{HSTRING, PWSTR};

/// Identifies an app across restarts and updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub key: String,
    pub path: String,
    pub service: Option<ServiceHost>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceHost {
    /// Short names, comma separated.
    pub names: String,
    pub display: String,
}

struct Entry {
    identity: Identity,
    /// While this is open Windows cannot give the id to another process.
    handle: Option<OwnedHandle>,
    exited: Option<Instant>,
}

#[derive(Default)]
pub struct Processes {
    known: HashMap<u32, Entry>,
    services: HashMap<u32, Vec<(String, String)>>,
    services_read: Option<Instant>,
    drives: Vec<(String, String)>,
}

impl Processes {
    /// Remembers a program from its start event, which also covers programs
    /// that exit before anyone can ask about them.
    pub fn started(&mut self, pid: u32, nt_path: &str) {
        let path = self.win32_path(nt_path);
        let opened = open(pid);
        let handle = opened.filter(|(_, now)| now.as_ref().is_none_or(|p| same_file(p, &path)));
        let service = self.service_host(pid, &path);
        let identity = identity(path, service);
        self.known.insert(
            pid,
            Entry {
                identity,
                handle: handle.map(|h| h.0),
                exited: None,
            },
        );
    }

    pub fn identify(&mut self, pid: u32) -> Identity {
        if matches!(pid, 0 | 4) {
            return identity("System".into(), None);
        }
        if let Some(entry) = self.known.get(&pid) {
            return entry.identity.clone();
        }
        let (handle, path) = match open(pid) {
            Some((handle, Some(path))) => (Some(handle), path),
            // Protected processes cannot be opened, but have a name.
            _ => match image_name(pid) {
                Some(nt_path) => (None, self.win32_path(&nt_path)),
                None => return identity("Unknown".into(), None),
            },
        };
        let service = self.service_host(pid, &path);
        let identity = identity(path, service);
        self.known.insert(
            pid,
            Entry {
                identity: identity.clone(),
                handle,
                exited: None,
            },
        );
        identity
    }

    /// Lets go of exited processes. Their last events can still be on the way,
    /// so entries linger for a few seconds.
    pub fn sweep(&mut self) {
        let now = Instant::now();
        self.known.retain(|_, entry| {
            let gone = match &entry.handle {
                Some(handle) => {
                    let handle = HANDLE(handle.as_raw_handle());
                    WAIT_OBJECT_0 == unsafe { WaitForSingleObject(handle, 0) }
                }
                None => true,
            };
            if !gone {
                return true;
            }
            let since = *entry.exited.get_or_insert(now);
            now - since < Duration::from_secs(5)
        });
    }

    fn service_host(&mut self, pid: u32, path: &str) -> Option<ServiceHost> {
        if !path.to_ascii_lowercase().ends_with(r"\svchost.exe") {
            return None;
        }
        let stale = self
            .services_read
            .is_none_or(|at| at.elapsed() > Duration::from_secs(2));
        if !self.services.contains_key(&pid) && stale {
            self.services = running_services().unwrap_or_default();
            self.services_read = Some(Instant::now());
        }
        let services = self.services.get(&pid)?;
        let names = services
            .iter()
            .map(|s| s.0.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let display = match services.as_slice() {
            [] => return None,
            [only] => only.1.clone(),
            [first, rest @ ..] => format!("{} +{}", first.1, rest.len()),
        };
        Some(ServiceHost { names, display })
    }

    /// `\Device\HarddiskVolume3\x.exe` to `C:\x.exe`.
    fn win32_path(&mut self, nt_path: &str) -> String {
        let find = |drives: &[(String, String)]| {
            drives.iter().find_map(|(device, letter)| {
                let rest = nt_path.strip_prefix(device.as_str())?;
                rest.starts_with('\\').then(|| format!("{letter}{rest}"))
            })
        };
        if let Some(path) = find(&self.drives) {
            return path;
        }
        self.drives = drive_letters();
        find(&self.drives).unwrap_or_else(|| nt_path.to_owned())
    }
}

fn same_file(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn open(pid: u32) -> Option<(OwnedHandle, Option<String>)> {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    let handle = unsafe { OpenProcess(access, false, pid) }.ok()?;
    let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let mut buffer = vec![0u16; 32 * 1024];
    let mut length = buffer.len() as u32;
    let result = unsafe {
        QueryFullProcessImageNameW(
            HANDLE(handle.as_raw_handle()),
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    let path = result
        .ok()
        .map(|()| String::from_utf16_lossy(&buffer[..length as usize]));
    Some((handle, path))
}

/// Asks the kernel for a process's NT image path without opening it.
fn image_name(pid: u32) -> Option<String> {
    #[repr(C)]
    struct ProcessIdInformation {
        pid: usize,
        length: u16,
        capacity: u16,
        buffer: *mut u16,
    }
    const SYSTEM_PROCESS_ID_INFORMATION: i32 = 88;
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(
            class: i32,
            information: *mut std::ffi::c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
    }
    let mut buffer = vec![0u16; 4096];
    let mut query = ProcessIdInformation {
        pid: pid as usize,
        length: 0,
        capacity: (buffer.len() * 2) as u16,
        buffer: buffer.as_mut_ptr(),
    };
    let status = unsafe {
        NtQuerySystemInformation(
            SYSTEM_PROCESS_ID_INFORMATION,
            (&raw mut query).cast(),
            size_of::<ProcessIdInformation>() as u32,
            std::ptr::null_mut(),
        )
    };
    let name = String::from_utf16_lossy(&buffer[..usize::from(query.length) / 2]);
    (status >= 0 && !name.is_empty()).then_some(name)
}

fn identity(path: String, service: Option<ServiceHost>) -> Identity {
    let mut key = stable_path(&path);
    if let Some(service) = &service {
        key.push('#');
        key.push_str(&service.names.to_lowercase());
    }
    Identity { key, path, service }
}

/// Blanks out version numbers that installers put in folder names, so an
/// update does not turn an app into a new one.
fn stable_path(path: &str) -> String {
    let store = path.to_ascii_lowercase().contains(r"\windowsapps\");
    path.to_lowercase()
        .split('\\')
        .map(|part| {
            let version = |text: &str| {
                text.contains('.')
                    && text
                        .split('.')
                        .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            };
            if part.strip_prefix("app-").is_some_and(version) {
                return "app-*".to_owned();
            }
            if store && part.contains("__") {
                // Name_1.2.3.4_x64__publisher
                let parts = part.split('_').map(|p| if version(p) { "*" } else { p });
                return parts.collect::<Vec<_>>().join("_");
            }
            part.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\\")
}

fn drive_letters() -> Vec<(String, String)> {
    ('A'..='Z')
        .filter_map(|letter| {
            let letter = format!("{letter}:");
            let mut target = [0u16; 512];
            let used = unsafe { QueryDosDeviceW(&HSTRING::from(&letter), Some(&mut target)) };
            let end = target.iter().position(|&unit| unit == 0)?;
            (used > 0).then(|| (String::from_utf16_lossy(&target[..end]), letter))
        })
        .collect()
}

/// Process id to (short name, display name) of the services inside it.
fn running_services() -> windows::core::Result<HashMap<u32, Vec<(String, String)>>> {
    let manager = unsafe { OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE)? };
    let mut found: HashMap<u32, Vec<(String, String)>> = HashMap::new();
    let mut buffer = vec![0u64; 32 * 1024];
    let mut resume = 0;
    loop {
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), buffer.len() * 8)
        };
        let (mut needed, mut count) = (0, 0);
        let result = unsafe {
            EnumServicesStatusExW(
                manager,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_ACTIVE,
                Some(bytes),
                &mut needed,
                &mut count,
                Some(&mut resume),
                None,
            )
        };
        let rows = buffer.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>();
        for row in unsafe { std::slice::from_raw_parts(rows, count as usize) } {
            let mut name = unsafe { row.lpServiceName.to_string() }.unwrap_or_default();
            let mut display = unsafe { row.lpDisplayName.to_string() }.unwrap_or_default();
            // Per-user services carry a random suffix for each sign-in.
            const USER_INSTANCE: u32 = 0x80;
            if row.ServiceStatusProcess.dwServiceType.0 & USER_INSTANCE != 0 {
                let base = name.rsplit_once('_').map(|(base, _)| base.to_owned());
                display = display
                    .rsplit_once('_')
                    .map_or(display.clone(), |(b, _)| b.to_owned());
                name = base.unwrap_or(name);
            }
            found
                .entry(row.ServiceStatusProcess.dwProcessId)
                .or_default()
                .push((name, display));
        }
        if result.is_ok() || count == 0 {
            break;
        }
    }
    _ = unsafe { CloseServiceHandle(manager) };
    for services in found.values_mut() {
        services.sort();
    }
    Ok(found)
}

/// The name to show: the service's, the file description, or the file name.
pub fn display_name(identity: &Identity) -> String {
    if let Some(service) = &identity.service {
        return service.display.clone();
    }
    let stem = identity.path.rsplit('\\').next().unwrap_or(&identity.path);
    let stem = stem
        .strip_suffix(".exe")
        .or(stem.strip_suffix(".EXE"))
        .unwrap_or(stem);
    file_description(&identity.path).unwrap_or_else(|| stem.to_owned())
}

fn file_description(path: &str) -> Option<String> {
    let path = HSTRING::from(path);
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0u64; size.div_ceil(8) as usize];
    unsafe { GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()) }.ok()?;
    let query = |name: &str| {
        let mut value = std::ptr::null_mut();
        let mut length = 0;
        let name = HSTRING::from(name);
        let ok = unsafe { VerQueryValueW(data.as_ptr().cast(), &name, &mut value, &mut length) };
        (ok.as_bool() && !value.is_null() && length > 0).then_some((value, length as usize))
    };
    let (languages, bytes) = query(r"\VarFileInfo\Translation")?;
    if bytes < 4 {
        return None;
    }
    let [language, codepage] = unsafe { languages.cast::<[u16; 2]>().read_unaligned() };
    let (text, units) = query(&format!(
        r"\StringFileInfo\{language:04x}{codepage:04x}\FileDescription"
    ))?;
    let text = unsafe { std::slice::from_raw_parts(text.cast::<u16>(), units) };
    let end = text
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(text.len());
    let text = String::from_utf16_lossy(&text[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Programs that move other apps' traffic. A process that owns the system
/// proxy port is treated as one too, whatever it is called.
pub fn is_known_carrier(path: &str) -> bool {
    const NAMES: &[&str] = &[
        "v2ray",
        "xray",
        "sing-box",
        "singbox",
        "clash",
        "mihomo",
        "verge-mihomo",
        "hysteria",
        "trojan",
        "trojan-go",
        "naive",
        "ss-local",
        "sslocal",
        "shadowsocks",
        "openvpn",
        "wireguard",
        "tailscaled",
        "warp-svc",
        "mullvad-daemon",
        "nordvpn-service",
        "expressvpnd",
        "protonvpnservice",
        "protonvpn.wireguardservice",
        "surfshark.service",
        "zerotier-one_x64",
        "tor",
        "psiphon-tunnel-core",
        "hiddifycli",
        "outline-ss-server",
        "vpnagent",
        "fortisslvpndaemon",
        "pangps",
        "softethervpnclient",
        "vpnclient_x64",
    ];
    let name = path.rsplit('\\').next().unwrap_or(path).to_lowercase();
    // Comes under many names: badvpn-tun2socks, go-tun2socks, tun2socks-windows-amd64.
    name.contains("tun2socks") || NAMES.contains(&name.strip_suffix(".exe").unwrap_or(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_do_not_change_the_key() {
        let discord = |v: &str| {
            stable_path(&format!(
                r"C:\Users\a\AppData\Local\Discord\app-{v}\Discord.exe"
            ))
        };
        assert_eq!(discord("1.0.9001"), discord("1.0.9002"));
        let spotify = |v: &str| {
            stable_path(&format!(
                r"C:\Program Files\WindowsApps\SpotifyAB.SpotifyMusic_{v}_x64__zpdnekdrzrea0\Spotify.exe"
            ))
        };
        assert_eq!(spotify("1.2.3.0"), spotify("1.3.0.0"));
        assert_ne!(
            stable_path(r"C:\app-one\a.exe"),
            stable_path(r"C:\app-two\a.exe")
        );
    }

    #[test]
    fn finds_carriers() {
        assert!(is_known_carrier(r"C:\tools\v2ray.exe"));
        assert!(is_known_carrier(r"C:\tools\tun2socks.exe"));
        assert!(is_known_carrier(r"C:\tools\badvpn-tun2socks.exe"));
        assert!(!is_known_carrier(r"C:\tun2socks\setup.exe"));
        assert!(!is_known_carrier(
            r"C:\Program Files\Tor Browser\firefox.exe"
        ));
    }

    #[test]
    fn identifies_this_process() {
        let mut processes = Processes::default();
        let me = processes.identify(std::process::id());
        assert!(me.path.to_lowercase().ends_with(".exe"));
        processes.sweep();
        assert_eq!(processes.identify(std::process::id()), me);
        assert_eq!(processes.identify(4).key, "system");
    }

    #[test]
    fn names_processes_that_cannot_be_opened() {
        let mut processes = Processes::default();
        let me = std::process::id();
        let path = processes.win32_path(&image_name(me).unwrap());
        assert!(same_file(&path, &processes.identify(me).path));
        // Service hosts are off limits to an ordinary user running this test.
        let hosts = running_services().unwrap();
        let named = hosts
            .keys()
            .filter(|&&pid| processes.identify(pid).key != "unknown")
            .count();
        assert_eq!(named, hosts.len());
        assert!(
            hosts
                .keys()
                .any(|&pid| processes.identify(pid).service.is_some())
        );
    }

    #[test]
    fn reads_services_and_descriptions() {
        assert!(!running_services().unwrap().is_empty());
        assert!(file_description(r"C:\Windows\explorer.exe").is_some());
    }
}
