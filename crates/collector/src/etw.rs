//! Real-time Windows event tracing: who sent how much to whom, which programs
//! started, and which names were looked up. Needs admin rights but no driver.

use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use netsnitch_protocol::{Protocol, Traffic};
use windows::Win32::Foundation::{ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::*;
use windows::core::{GUID, HSTRING, PWSTR};

const KERNEL_NETWORK: GUID = GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);
const KERNEL_PROCESS: GUID = GUID::from_u128(0x22fb2cd6_0e7b_422b_a0c7_2fad1fd0e716);
const DNS_CLIENT: GUID = GUID::from_u128(0x1c95126e_7eea_49a9_a3fe_a378b03ddb4d);

const KEYWORD_IPV4_IPV6: u64 = 0x30;
const KEYWORD_PROCESS: u64 = 0x10;
const PROCESS_START: u16 = 1;
const DNS_QUERY_DONE: u16 = 3008;

/// One direction-less flow, addresses exactly as the event had them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RawFlow {
    pub pid: u32,
    pub protocol: Protocol,
    pub source: SocketAddr,
    pub destination: SocketAddr,
}

/// Everything seen since the previous [`Capture::take`].
#[derive(Default)]
pub struct Batch {
    pub flows: HashMap<RawFlow, Traffic>,
    /// Process id and NT image path of programs that started.
    pub started: Vec<(u32, String)>,
    /// Addresses and the name that resolved to them.
    pub lookups: Vec<(IpAddr, String)>,
}

#[derive(Default)]
struct Shared {
    batch: Mutex<Batch>,
    ended: AtomicBool,
}

pub struct Capture {
    name: HSTRING,
    session: CONTROLTRACE_HANDLE,
    trace: PROCESSTRACE_HANDLE,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    pub fn start(session_name: &str) -> io::Result<Self> {
        let name = HSTRING::from(session_name);
        // A session outlives a crashed owner, so clear out our own leftover.
        control(
            CONTROLTRACE_HANDLE::default(),
            &name,
            EVENT_TRACE_CONTROL_STOP,
        )
        .ok();

        let mut properties = SessionProperties::new();
        properties.head.Wnode.ClientContext = 1;
        properties.head.BufferSize = 64;
        properties.head.MinimumBuffers = 32;
        properties.head.MaximumBuffers = 256;
        properties.head.FlushTimer = 1;
        properties.head.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        let mut session = CONTROLTRACE_HANDLE::default();
        check(unsafe { StartTraceW(&mut session, &name, &mut properties.head) })?;

        let mut capture = Self {
            name,
            session,
            trace: PROCESSTRACE_HANDLE::default(),
            shared: Arc::default(),
            thread: None,
        };
        capture.enable(&KERNEL_NETWORK, KEYWORD_IPV4_IPV6)?;
        capture.enable(&KERNEL_PROCESS, KEYWORD_PROCESS)?;
        // Host names are a nicety; recording works without them.
        capture.enable(&DNS_CLIENT, 0).ok();
        capture.consume()?;
        Ok(capture)
    }

    fn enable(&self, provider: &GUID, keywords: u64) -> io::Result<()> {
        check(unsafe {
            EnableTraceEx2(
                self.session,
                provider,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                TRACE_LEVEL_INFORMATION as u8,
                keywords,
                0,
                0,
                None,
            )
        })
    }

    fn consume(&mut self) -> io::Result<()> {
        let mut log = EVENT_TRACE_LOGFILEW {
            LoggerName: PWSTR(self.name.as_ptr().cast_mut()),
            Context: Arc::as_ptr(&self.shared).cast_mut().cast(),
            ..Default::default()
        };
        log.Anonymous1.ProcessTraceMode =
            PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        log.Anonymous2.EventRecordCallback = Some(on_event);
        let trace = unsafe { OpenTraceW(&mut log) };
        if trace.Value == u64::MAX {
            return Err(io::Error::last_os_error());
        }
        self.trace = trace;
        // The thread's clone keeps the callback context alive until it ends.
        let shared = self.shared.clone();
        self.thread = Some(
            std::thread::Builder::new()
                .name("etw".into())
                .spawn(move || {
                    _ = unsafe { ProcessTrace(&[trace], None, None) };
                    shared.ended.store(true, Ordering::Release);
                })?,
        );
        Ok(())
    }

    /// Pushes buffered events towards us, so a tick covers what it claims to.
    pub fn flush(&self) {
        control(self.session, &self.name, EVENT_TRACE_CONTROL_FLUSH).ok();
    }

    pub fn take(&self) -> Batch {
        std::mem::take(&mut *self.shared.batch.lock().unwrap())
    }

    /// The session was stopped from outside.
    pub fn ended(&self) -> bool {
        self.shared.ended.load(Ordering::Acquire)
    }

    pub fn lost_events(&self) -> u64 {
        control(self.session, &self.name, EVENT_TRACE_CONTROL_QUERY).map_or(0, |p| {
            u64::from(p.EventsLost) + u64::from(p.RealTimeBuffersLost)
        })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        control(self.session, &self.name, EVENT_TRACE_CONTROL_STOP).ok();
        if let Some(thread) = self.thread.take() {
            _ = unsafe { CloseTrace(self.trace) };
            _ = thread.join();
        }
    }
}

/// `EVENT_TRACE_PROPERTIES` with the room Windows wants for the names.
#[repr(C)]
struct SessionProperties {
    head: EVENT_TRACE_PROPERTIES,
    names: [u16; 512],
}

impl SessionProperties {
    fn new() -> Box<Self> {
        let mut this = Box::new(Self {
            head: Default::default(),
            names: [0; 512],
        });
        this.head.Wnode.BufferSize = size_of::<Self>() as u32;
        this.head.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        this.head.LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
        this
    }
}

fn control(
    session: CONTROLTRACE_HANDLE,
    name: &HSTRING,
    code: EVENT_TRACE_CONTROL,
) -> io::Result<EVENT_TRACE_PROPERTIES> {
    let mut properties = SessionProperties::new();
    check(unsafe { ControlTraceW(session, name, &mut properties.head, code) })?;
    Ok(properties.head)
}

fn check(code: WIN32_ERROR) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.0 as i32))
    }
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    let record = unsafe { &*record };
    let shared = unsafe { &*(record.UserContext as *const Shared) };
    if record.UserData.is_null() {
        return;
    }
    let data = unsafe {
        std::slice::from_raw_parts(record.UserData.cast::<u8>(), record.UserDataLength.into())
    };
    let id = record.EventHeader.EventDescriptor.Id;
    let provider = record.EventHeader.ProviderId;
    if provider == KERNEL_NETWORK {
        if let Some((flow, traffic)) = parse_transfer(id, data) {
            *shared.batch.lock().unwrap().flows.entry(flow).or_default() += traffic;
        }
    } else if provider == KERNEL_PROCESS && id == PROCESS_START {
        let pid = property(record, "ProcessID").and_then(|b| b.first_chunk().copied());
        let image = property(record, "ImageName").map(|b| utf16(&b).0);
        if let (Some(pid), Some(image)) = (pid, image) {
            shared
                .batch
                .lock()
                .unwrap()
                .started
                .push((u32::from_le_bytes(pid), image));
        }
    } else if provider == DNS_CLIENT && id == DNS_QUERY_DONE {
        let lookups = parse_lookup(data);
        if !lookups.is_empty() {
            shared.batch.lock().unwrap().lookups.extend(lookups);
        }
    }
}

/// Payload: pid, size, destination address, source address, destination port,
/// source port. Addresses and ports are in network byte order.
fn parse_transfer(id: u16, data: &[u8]) -> Option<(RawFlow, Traffic)> {
    let (protocol, sending, v6) = match id {
        10 => (Protocol::Tcp, true, false),
        11 => (Protocol::Tcp, false, false),
        26 => (Protocol::Tcp, true, true),
        27 => (Protocol::Tcp, false, true),
        42 => (Protocol::Udp, true, false),
        43 => (Protocol::Udp, false, false),
        58 => (Protocol::Udp, true, true),
        59 => (Protocol::Udp, false, true),
        _ => return None,
    };
    let number = |at: usize| Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?));
    let port = |at: usize| Some(u16::from_be_bytes(*data.get(at..)?.first_chunk()?));
    let address = |at: usize| -> Option<IpAddr> {
        Some(if v6 {
            IpAddr::V6(Ipv6Addr::from(*data.get(at..)?.first_chunk::<16>()?)).to_canonical()
        } else {
            IpAddr::V4(Ipv4Addr::from(*data.get(at..)?.first_chunk::<4>()?))
        })
    };
    let width = if v6 { 16 } else { 4 };
    let size = u64::from(number(4)?);
    let flow = RawFlow {
        pid: number(0)?,
        protocol,
        destination: SocketAddr::new(address(8)?, port(8 + 2 * width)?),
        source: SocketAddr::new(address(8 + width)?, port(10 + 2 * width)?),
    };
    let traffic = if sending {
        Traffic { down: 0, up: size }
    } else {
        Traffic { down: size, up: 0 }
    };
    Some((flow, traffic))
}

/// Payload: name, type (u32), options (u64), status (u32), results. Results
/// look like `type:  5 edge.example.net;::ffff:93.184.216.34;`.
fn parse_lookup(data: &[u8]) -> Vec<(IpAddr, String)> {
    let (name, used) = utf16(data);
    let Some(rest) = data.get(used..) else {
        return Vec::new();
    };
    let status = rest
        .get(12..)
        .and_then(|b| b.first_chunk().copied())
        .map(u32::from_le_bytes);
    let (Some(0), Some(results)) = (status, rest.get(16..)) else {
        return Vec::new();
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() || name.ends_with(".arpa") {
        return Vec::new();
    }
    utf16(results)
        .0
        .split(';')
        .filter_map(|part| part.trim().parse::<IpAddr>().ok())
        .map(|ip| (ip.to_canonical(), name.clone()))
        .collect()
}

/// Decodes up to the first NUL and says how many bytes that took.
fn utf16(data: &[u8]) -> (String, usize) {
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| u16::from_le_bytes(*unit))
        .take_while(|&unit| unit != 0)
        .collect();
    (String::from_utf16_lossy(&units), units.len() * 2 + 2)
}

/// Looks a field up by name, for events whose layout varies between builds.
fn property(record: &EVENT_RECORD, name: &str) -> Option<Vec<u8>> {
    let name = HSTRING::from(name);
    let descriptor = [PROPERTY_DATA_DESCRIPTOR {
        PropertyName: name.as_ptr() as *const c_void as u64,
        ArrayIndex: u32::MAX,
        Reserved: 0,
    }];
    let mut size = 0;
    if unsafe { TdhGetPropertySize(record, None, &descriptor, &mut size) } != 0 {
        return None;
    }
    let mut buffer = vec![0; size as usize];
    let code = unsafe { TdhGetProperty(record, None, &descriptor, &mut buffer) };
    (code == 0).then_some(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_ipv4_receive() {
        let mut data = Vec::new();
        data.extend(1234u32.to_le_bytes());
        data.extend(1460u32.to_le_bytes());
        data.extend([93, 184, 216, 34]);
        data.extend([192, 168, 1, 10]);
        data.extend(443u16.to_be_bytes());
        data.extend(50000u16.to_be_bytes());
        let (flow, traffic) = parse_transfer(11, &data).unwrap();
        assert_eq!(flow.pid, 1234);
        assert_eq!(flow.source, "192.168.1.10:50000".parse().unwrap());
        assert_eq!(flow.destination, "93.184.216.34:443".parse().unwrap());
        assert_eq!(traffic, Traffic { down: 1460, up: 0 });
    }

    #[test]
    fn short_or_unknown_events_are_ignored() {
        assert!(parse_transfer(10, &[0; 12]).is_none());
        assert!(parse_transfer(26, &[0; 30]).is_none());
        assert!(parse_transfer(99, &[0; 64]).is_none());
    }

    #[test]
    fn parses_a_finished_lookup() {
        let wide = |s: &str| {
            s.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        let mut data = wide("Example.com");
        data.extend([0; 16]);
        data.extend(wide("type:  5 cdn.example.net;::ffff:1.2.3.4;2606::1;"));
        let expected: Vec<(IpAddr, String)> = vec![
            ("1.2.3.4".parse().unwrap(), "example.com".into()),
            ("2606::1".parse().unwrap(), "example.com".into()),
        ];
        assert_eq!(parse_lookup(&data), expected);
        assert!(parse_lookup(&[1, 2, 3]).is_empty());
    }
}
