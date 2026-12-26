//! Talking to the Windows service manager.

use std::io;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};

use netsnitch_protocol::{PIPE_NAME, SERVICE_NAME};
use windows::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, NO_ERROR};
use windows::Win32::System::Services::*;
use windows::core::{HSTRING, PWSTR};

use crate::{engine, install, security, server};

static STOP: OnceLock<Mutex<Sender<()>>> = OnceLock::new();

/// Entry point when Windows starts us as a service.
pub fn run() -> io::Result<()> {
    let mut name: Vec<u16> = SERVICE_NAME.encode_utf16().chain([0]).collect();
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr())? };
    Ok(())
}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    let (stop, stopped) = mpsc::channel();
    _ = STOP.set(Mutex::new(stop));
    let name = HSTRING::from(SERVICE_NAME);
    let Ok(status) = (unsafe { RegisterServiceCtrlHandlerExW(&name, Some(on_control), None) })
    else {
        return;
    };
    let report = |state, exit_code| {
        let accepted = if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        };
        let current = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: accepted,
            dwWin32ExitCode: exit_code,
            dwWaitHint: 10_000,
            ..Default::default()
        };
        _ = unsafe { SetServiceStatus(status, &current) };
    };
    report(SERVICE_START_PENDING, 0);
    let started = (|| {
        // Stored by the installer in the service's command line.
        let args: Vec<String> = std::env::args().collect();
        let user = args
            .iter()
            .position(|a| a == "--user")
            .and_then(|at| args.get(at + 1));
        let user = user.filter(|sid| security::is_valid_sid(sid));
        let user = user.ok_or_else(|| io::Error::other("no valid --user"))?;
        let database = install::data_folder()?.join("netsnitch.db");
        let engine = engine::Engine::new(&database, install::own_folder()?)?;
        server::serve(engine.clone(), PIPE_NAME, user)?;
        io::Result::Ok(engine)
    })();
    match started {
        Ok(engine) => {
            report(SERVICE_RUNNING, 0);
            engine.run("NetSnitch", &stopped);
            report(SERVICE_STOPPED, 0);
        }
        Err(error) => {
            report(
                SERVICE_STOPPED,
                error.raw_os_error().unwrap_or(1).cast_unsigned(),
            );
        }
    }
}

unsafe extern "system" fn on_control(
    control: u32,
    _: u32,
    _: *mut core::ffi::c_void,
    _: *mut core::ffi::c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if let Some(stop) = STOP.get() {
                _ = stop.lock().unwrap().send(());
            }
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => ERROR_CALL_NOT_IMPLEMENTED.0,
    }
}
