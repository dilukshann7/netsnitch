//! The named pipe the UI talks to.

use std::fs::File;
use std::io;
use std::os::windows::io::FromRawHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use netsnitch_protocol::{
    PIPE_ACCESS, PROTOCOL_VERSION, Request, Response, read_frame, write_frame,
};
use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::core::HSTRING;

use crate::engine::Engine;
use crate::security::Descriptor;

const MAX_CLIENTS: usize = 16;

/// Starts answering in the background. Only `user`, administrators and the
/// system may connect, and nobody over the network.
pub fn serve(engine: Arc<Engine>, pipe: &str, user: &str) -> io::Result<()> {
    let access = Descriptor::parse(&format!(
        "D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)(A;;{PIPE_ACCESS:#x};;;{user})"
    ))?;
    let name = HSTRING::from(pipe);
    // Fails if someone else already took the name.
    let mut waiting = instance(&name, &access, true)?;
    std::thread::Builder::new()
        .name("pipe".into())
        .spawn(move || {
            let clients = Arc::new(AtomicUsize::new(0));
            loop {
                let connected = match unsafe { ConnectNamedPipe(HANDLE(waiting.0), None) } {
                    Ok(()) => true,
                    Err(error) => error.code() == ERROR_PIPE_CONNECTED.to_hresult(),
                };
                let client = unsafe { File::from_raw_handle(waiting.0) };
                if connected && clients.load(Ordering::Acquire) < MAX_CLIENTS {
                    clients.fetch_add(1, Ordering::AcqRel);
                    let (engine, counter) = (engine.clone(), clients.clone());
                    let run = move || {
                        _ = talk(client, &engine);
                        counter.fetch_sub(1, Ordering::AcqRel);
                    };
                    if std::thread::Builder::new()
                        .name("client".into())
                        .spawn(run)
                        .is_err()
                    {
                        clients.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                // Only now, so that trouble here cannot hold up a connected client.
                waiting = loop {
                    match instance(&name, &access, false) {
                        Ok(next) => break next,
                        Err(_) => std::thread::sleep(Duration::from_millis(200)),
                    }
                };
            }
        })?;
    Ok(())
}

struct Instance(*mut std::ffi::c_void);
unsafe impl Send for Instance {}

fn instance(name: &HSTRING, access: &Descriptor, first: bool) -> io::Result<Instance> {
    let mut mode = PIPE_ACCESS_DUPLEX;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let handle = unsafe {
        CreateNamedPipeW(
            name,
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            Some(&access.attributes()),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(Instance(handle.0))
}

fn talk(mut pipe: File, engine: &Arc<Engine>) -> io::Result<()> {
    let hello: Request = read_frame(&mut pipe)?;
    write_frame(
        &mut pipe,
        &Response::Hello {
            version: PROTOCOL_VERSION,
        },
    )?;
    if hello
        != (Request::Hello {
            version: PROTOCOL_VERSION,
        })
    {
        return Ok(());
    }
    loop {
        let request = read_frame(&mut pipe)?;
        write_frame(&mut pipe, &engine.answer(request))?;
    }
}
