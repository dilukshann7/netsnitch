use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;

use crate::{PIPE_NAME, PROTOCOL_VERSION, Request, Response, read_frame, write_frame};

/// The service may look at who is connecting but never act as them.
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
/// `FILE_GENERIC_READ` plus the right to write data and attributes. Asking for
/// all of `GENERIC_WRITE` would include creating pipe instances, which the
/// service denies so that nobody can impersonate it.
pub const PIPE_ACCESS: u32 = 0x0012_0089 | 0x0112;

/// A blocking connection to the collector service. Use it off the UI thread.
pub struct Client {
    pipe: File,
}

impl Client {
    /// Fails with `NotFound` when the service is not running and with
    /// `PermissionDenied` when it was installed by a different user.
    pub fn connect() -> io::Result<Self> {
        Self::connect_to(PIPE_NAME)
    }

    pub fn connect_to(pipe: &str) -> io::Result<Self> {
        let pipe = OpenOptions::new()
            .access_mode(PIPE_ACCESS)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(pipe)?;
        let mut client = Self { pipe };
        match client.request(&Request::Hello {
            version: PROTOCOL_VERSION,
        })? {
            Response::Hello {
                version: PROTOCOL_VERSION,
            } => Ok(client),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the service is a different version",
            )),
        }
    }

    /// [`Response::Error`] is returned as an `io::Error` of kind `Other`; the
    /// connection stays usable after it.
    pub fn request(&mut self, request: &Request) -> io::Result<Response> {
        write_frame(&mut self.pipe, request)?;
        match read_frame(&mut self.pipe)? {
            Response::Error(message) => Err(io::Error::other(message)),
            response => Ok(response),
        }
    }
}
