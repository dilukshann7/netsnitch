//! Blocks traffic with the filtering platform built into Windows. The filters
//! belong to our session, so Windows removes them if the service stops.

use std::io;
use std::net::IpAddr;
use std::path::Path;

use netsnitch_protocol::Protocol;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WindowsFilteringPlatform::*;
use windows::Win32::System::Rpc::RPC_C_AUTHN_DEFAULT;
use windows::core::{GUID, HSTRING, PWSTR};

use crate::policy::{Gate, KERNEL};

const SUBLAYER: GUID = GUID::from_u128(0x5d1c0e6a_8f0b_4f0e_9d5e_6b1f6c0a7e21);

/// Outgoing connections and accepted ones. Adding a filter here also makes
/// Windows check connections that are already open.
const CONNECTIONS: [(GUID, bool); 4] = [
    (FWPM_LAYER_ALE_AUTH_CONNECT_V4, true),
    (FWPM_LAYER_ALE_AUTH_CONNECT_V6, false),
    (FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4, true),
    (FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6, false),
];

pub struct Blocker {
    engine: HANDLE,
    gates: Vec<Gate>,
    filters: Vec<u64>,
}

unsafe impl Send for Blocker {}

impl Blocker {
    pub fn open() -> io::Result<Self> {
        let session = FWPM_SESSION0 {
            flags: FWPM_SESSION_FLAG_DYNAMIC,
            ..Default::default()
        };
        let mut engine = HANDLE::default();
        check(unsafe {
            FwpmEngineOpen0(
                None,
                RPC_C_AUTHN_DEFAULT as u32,
                None,
                Some(&session),
                &mut engine,
            )
        })?;
        let this = Self {
            engine,
            gates: Vec::new(),
            filters: Vec::new(),
        };
        let mut name = wide("NetSnitch");
        let sublayer = FWPM_SUBLAYER0 {
            subLayerKey: SUBLAYER,
            displayData: described(&mut name),
            weight: u16::MAX,
            ..Default::default()
        };
        check(unsafe { FwpmSubLayerAdd0(engine, &sublayer, None) })?;
        Ok(this)
    }

    /// Makes exactly these gates apply. All of them change at once or, on an
    /// error, none do.
    pub fn apply(&mut self, gates: &[Gate]) -> io::Result<()> {
        // Windows needs a program's file to exist. An uninstalled one has
        // nothing to block, and is picked up here if it comes back.
        let there = |gate: &&Gate| {
            gate.app
                .as_deref()
                .is_none_or(|path| path == KERNEL || Path::new(path).exists())
        };
        let gates: Vec<Gate> = gates.iter().filter(there).cloned().collect();
        if gates == self.gates {
            return Ok(());
        }
        check(unsafe { FwpmTransactionBegin0(self.engine, 0) })?;
        let added = self.replace(&gates);
        let done = match &added {
            Ok(_) => check(unsafe { FwpmTransactionCommit0(self.engine) }),
            Err(_) => check(unsafe { FwpmTransactionAbort0(self.engine) }),
        };
        self.filters = added.and_then(|filters| done.map(|()| filters))?;
        self.gates = gates;
        Ok(())
    }

    fn replace(&self, gates: &[Gate]) -> io::Result<Vec<u64>> {
        for filter in &self.filters {
            check(unsafe { FwpmFilterDeleteById0(self.engine, *filter) })?;
        }
        let mut filters = Vec::new();
        for gate in gates {
            let app = gate.app.as_deref().map(AppId::of).transpose()?;
            let fits = |v4: bool| gate.remote.is_none_or(|(ip, _)| ip.is_ipv4() == v4);
            for (layer, v4) in CONNECTIONS {
                if fits(v4) {
                    filters.push(self.add(gate, layer, app.as_ref())?);
                }
            }
        }
        Ok(filters)
    }

    fn add(&self, gate: &Gate, layer: GUID, app: Option<&AppId>) -> io::Result<u64> {
        // Conditions point at these, so they live until the filter is added.
        let mut adapter = gate.adapter.unwrap_or_default();
        let mut v4 = FWP_V4_ADDR_AND_MASK::default();
        let mut v6 = FWP_V6_ADDR_AND_MASK::default();
        let mut conditions = Vec::new();
        let mut require = |field: GUID, kind: FWP_DATA_TYPE, matches: FWP_MATCH_TYPE| {
            let mut condition = FWPM_FILTER_CONDITION0 {
                fieldKey: field,
                matchType: matches,
                ..Default::default()
            };
            condition.conditionValue.r#type = kind;
            conditions.push(condition);
            conditions.len() - 1
        };
        let mut values: Vec<(usize, FWP_CONDITION_VALUE0_0)> = Vec::new();
        if let Some(app) = app {
            let at = require(
                FWPM_CONDITION_ALE_APP_ID,
                FWP_BYTE_BLOB_TYPE,
                FWP_MATCH_EQUAL,
            );
            values.push((
                at,
                FWP_CONDITION_VALUE0_0 {
                    byteBlob: app.blob().cast_mut(),
                },
            ));
        }
        if gate.adapter.is_some() {
            let at = require(
                FWPM_CONDITION_IP_LOCAL_INTERFACE,
                FWP_UINT64,
                FWP_MATCH_EQUAL,
            );
            values.push((
                at,
                FWP_CONDITION_VALUE0_0 {
                    uint64: &mut adapter,
                },
            ));
        }
        if let Some((ip, prefix)) = gate.remote {
            let field = FWPM_CONDITION_IP_REMOTE_ADDRESS;
            match ip {
                IpAddr::V4(ip) => {
                    v4.addr = ip.to_bits();
                    v4.mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
                    let at = require(field, FWP_V4_ADDR_MASK, FWP_MATCH_EQUAL);
                    values.push((
                        at,
                        FWP_CONDITION_VALUE0_0 {
                            v4AddrMask: &mut v4,
                        },
                    ));
                }
                IpAddr::V6(ip) => {
                    v6.addr = ip.octets();
                    v6.prefixLength = prefix;
                    let at = require(field, FWP_V6_ADDR_MASK, FWP_MATCH_EQUAL);
                    values.push((
                        at,
                        FWP_CONDITION_VALUE0_0 {
                            v6AddrMask: &mut v6,
                        },
                    ));
                }
            }
        }
        if gate.protocol.is_some() || gate.port.is_some() {
            // Several conditions on one field mean any of them.
            for (protocol, number) in [(Protocol::Tcp, 6u8), (Protocol::Udp, 17)] {
                if gate.protocol.is_none_or(|own| own == protocol) {
                    let at = require(FWPM_CONDITION_IP_PROTOCOL, FWP_UINT8, FWP_MATCH_EQUAL);
                    values.push((at, FWP_CONDITION_VALUE0_0 { uint8: number }));
                }
            }
        }
        if let Some(port) = gate.port {
            let at = require(FWPM_CONDITION_IP_REMOTE_PORT, FWP_UINT16, FWP_MATCH_EQUAL);
            values.push((at, FWP_CONDITION_VALUE0_0 { uint16: port }));
        }
        if gate.loopback {
            let at = require(FWPM_CONDITION_FLAGS, FWP_UINT32, FWP_MATCH_FLAGS_ALL_SET);
            let flag = FWP_CONDITION_FLAG_IS_LOOPBACK;
            values.push((at, FWP_CONDITION_VALUE0_0 { uint32: flag }));
        }
        for (at, value) in values {
            conditions[at].conditionValue.Anonymous = value;
        }

        self.install(layer, gate.weight, gate.open, &mut conditions)
    }

    fn install(
        &self,
        layer: GUID,
        weight: u8,
        open: bool,
        conditions: &mut [FWPM_FILTER_CONDITION0],
    ) -> io::Result<u64> {
        let mut name = wide(if open {
            "NetSnitch: allow"
        } else {
            "NetSnitch: block"
        });
        let mut filter = FWPM_FILTER0 {
            displayData: described(&mut name),
            layerKey: layer,
            subLayerKey: SUBLAYER,
            numFilterConditions: conditions.len() as u32,
            ..Default::default()
        };
        if !conditions.is_empty() {
            filter.filterCondition = conditions.as_mut_ptr();
        }
        filter.weight.r#type = FWP_UINT8;
        filter.weight.Anonymous.uint8 = weight;
        filter.action.r#type = if open {
            FWP_ACTION_PERMIT
        } else {
            FWP_ACTION_BLOCK
        };
        let mut id = 0;
        check(unsafe { FwpmFilterAdd0(self.engine, &filter, None, Some(&mut id)) })?;
        Ok(id)
    }
}

impl Drop for Blocker {
    fn drop(&mut self) {
        unsafe { FwpmEngineClose0(self.engine) };
    }
}

/// How the filtering platform names a program.
enum AppId {
    Program(*mut FWP_BYTE_BLOB),
    Kernel(
        Box<FWP_BYTE_BLOB>,
        #[expect(dead_code, reason = "the blob points into it")] Vec<u16>,
    ),
}

impl AppId {
    fn of(path: &str) -> io::Result<Self> {
        if path == KERNEL {
            let mut name = wide(KERNEL);
            let size = size_of_val(name.as_slice()) as u32;
            let blob = FWP_BYTE_BLOB {
                size,
                data: name.as_mut_ptr().cast(),
            };
            return Ok(Self::Kernel(Box::new(blob), name));
        }
        let mut app = std::ptr::null_mut();
        check(unsafe { FwpmGetAppIdFromFileName0(&HSTRING::from(path), &mut app) })
            .map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))?;
        Ok(Self::Program(app))
    }

    fn blob(&self) -> *const FWP_BYTE_BLOB {
        match self {
            Self::Program(blob) => *blob,
            Self::Kernel(blob, _) => &raw const **blob,
        }
    }
}

impl Drop for AppId {
    fn drop(&mut self) {
        if let Self::Program(blob) = self {
            unsafe { FwpmFreeMemory0((&raw mut *blob).cast()) };
        }
    }
}

fn described(name: &mut [u16]) -> FWPM_DISPLAY_DATA0 {
    FWPM_DISPLAY_DATA0 {
        name: PWSTR(name.as_mut_ptr()),
        description: PWSTR::null(),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn check(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(code as i32)).into())
    }
}
