//! Installing and removing the service.
//!
//! The service runs as SYSTEM, so its program must live where only
//! administrators can write, and its database holds everything this PC talks
//! to, so only administrators may read that directly.

use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use netsnitch_protocol::{SERVICE_EXE, SERVICE_NAME};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SetFileSecurityW,
};
use windows::Win32::Storage::FileSystem::CreateDirectoryW;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Services::*;
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramData, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR, w};

use crate::security::{Descriptor, current_user_sid, is_valid_sid, session_user_sid, sid_text};
use crate::store::BACKUP;

/// Installed next to the program; needed only once a limit is set.
const DRIVER_FILES: [&str; 3] = ["WinDivert.dll", "WinDivert64.sys", "WinDivert-LICENSE.txt"];

const ADMINS_ONLY: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// `user` may connect to the service. Without one it is whoever is signed in
/// here, which need not be the administrator that approved the setup.
pub fn install(user: Option<&str>) -> io::Result<()> {
    let user = match user {
        Some(user) => user.to_owned(),
        None => session_user_sid().or_else(|_| current_user_sid())?,
    };
    if !is_valid_sid(&user) {
        return Err(io::Error::other(format!("{user} is not a user's SID")));
    }
    let source = own_folder()?;
    let target = program_folder()?;
    let manager = Service::manager()?;
    if let Some(old) = manager.open(SERVICE_NAME)? {
        old.stop()?;
    }

    // Started from the window of an installed copy, the files are there.
    if !same_folder(&source, &target) {
        std::fs::create_dir_all(&target)?;
        copy(&std::env::current_exe()?, &target.join(SERVICE_EXE))?;
        for file in DRIVER_FILES {
            copy(&source.join(file), &target.join(file))?;
        }
    }
    prepare_data_folder(&data_folder()?)?;

    let command = format!(
        "\"{}\" service --user {user}",
        target.join(SERVICE_EXE).display()
    );
    manager.create_or_update(&command)?.start()
}

pub fn uninstall(purge: bool) -> io::Result<()> {
    let manager = Service::manager()?;
    if let Some(service) = manager.open(SERVICE_NAME)? {
        service.stop()?;
        unsafe { DeleteService(service.0)? };
    }
    let target = program_folder()?;
    // An installed copy keeps its files, so that its window can bring the
    // service back. Its own uninstaller removes them.
    if !same_folder(&own_folder()?, &target) {
        for file in DRIVER_FILES.into_iter().chain([SERVICE_EXE]) {
            // The driver can stay loaded until the next restart, which keeps
            // its file in use. That is not worth failing over.
            _ = std::fs::remove_file(target.join(file));
        }
        _ = std::fs::remove_dir(&target);
    }
    if purge {
        let data = data_folder()?;
        for file in [
            "netsnitch.db",
            "netsnitch.db-wal",
            "netsnitch.db-shm",
            BACKUP,
        ] {
            match std::fs::remove_file(data.join(file)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        _ = std::fs::remove_dir(&data);
    }
    Ok(())
}

/// The installer has no window or console, so problems go into a message box,
/// unless nobody is there to close it.
pub fn report(result: io::Result<()>, quiet: bool) -> io::Result<()> {
    if let (Err(error), false) = (&result, quiet) {
        let text = HSTRING::from(format!("NetSnitch setup did not finish.\n\n{error}"));
        unsafe { MessageBoxW(None, &text, w!("NetSnitch"), MB_OK | MB_ICONERROR) };
    }
    result
}

pub fn own_folder() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(exe
        .parent()
        .ok_or_else(|| io::Error::other("the program has no folder"))?
        .into())
}

fn program_folder() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramFiles)?.join("NetSnitch"))
}

pub fn data_folder() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramData)?.join("NetSnitch"))
}

fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)? };
    let folder = std::ffi::OsString::from_wide(unsafe { path.as_wide() });
    unsafe { CoTaskMemFree(Some(path.0.cast())) };
    Ok(folder.into())
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::copy(from, to) {
            Ok(_) => return Ok(()),
            // A driver that is still loaded keeps its identical file locked.
            Err(_) if same_contents(from, to) => return Ok(()),
            Err(error) if Instant::now() > deadline => {
                let text = format!(
                    "could not copy {} to {}: {error}",
                    from.display(),
                    to.display()
                );
                return Err(io::Error::new(error.kind(), text));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn same_folder(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn same_contents(a: &Path, b: &Path) -> bool {
    matches!((std::fs::read(a), std::fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

/// ProgramData lets any user create folders, so one that is already there is
/// only trusted if an administrator or the system owns it.
fn prepare_data_folder(folder: &Path) -> io::Result<()> {
    let access = Descriptor::parse(ADMINS_ONLY)?;
    let path = HSTRING::from(folder);
    if !folder.exists() {
        unsafe { CreateDirectoryW(&path, Some(&access.attributes()))? };
        return Ok(());
    }
    let owner = owner_of(&path)?;
    const SYSTEM: &str = "S-1-5-18";
    const ADMINISTRATORS: &str = "S-1-5-32-544";
    let linked = std::fs::symlink_metadata(folder)?.file_type().is_symlink();
    if linked || ![SYSTEM, ADMINISTRATORS].contains(&owner.as_str()) {
        let text = format!(
            "{} already exists but was not created by NetSnitch. Rename or remove it, then try again.",
            folder.display()
        );
        return Err(io::Error::other(text));
    }
    let what = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
    unsafe { SetFileSecurityW(&path, what, access.raw()) }.ok()?;
    Ok(())
}

fn owner_of(path: &HSTRING) -> io::Result<String> {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let code = unsafe {
        GetNamedSecurityInfoW(
            path,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            &mut descriptor,
        )
    };
    if code.0 != 0 {
        return Err(io::Error::from_raw_os_error(code.0 as i32));
    }
    let text = sid_text(owner);
    unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
    text
}

/// A service manager or service handle.
struct Service(SC_HANDLE);

impl Drop for Service {
    fn drop(&mut self) {
        _ = unsafe { CloseServiceHandle(self.0) };
    }
}

impl Service {
    fn manager() -> io::Result<Self> {
        let access = SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE;
        Ok(Self(unsafe { OpenSCManagerW(None, None, access)? }))
    }

    fn open(&self, name: &str) -> io::Result<Option<Self>> {
        const NOT_INSTALLED: i32 = 1060;
        match unsafe { OpenServiceW(self.0, &HSTRING::from(name), SERVICE_ALL_ACCESS) } {
            Ok(handle) => Ok(Some(Self(handle))),
            Err(error) => {
                let error = io::Error::from(error);
                if error.raw_os_error() == Some(NOT_INSTALLED) {
                    Ok(None)
                } else {
                    Err(error)
                }
            }
        }
    }

    fn create_or_update(&self, command: &str) -> io::Result<Self> {
        let name = HSTRING::from(SERVICE_NAME);
        let command = HSTRING::from(command);
        let service = if let Some(service) = self.open(SERVICE_NAME)? {
            unsafe {
                ChangeServiceConfigW(
                    service.0,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    &command,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )?;
            }
            service
        } else {
            // Without an account name it runs as SYSTEM.
            Self(unsafe {
                CreateServiceW(
                    self.0,
                    &name,
                    w!("NetSnitch usage recorder"),
                    SERVICE_ALL_ACCESS,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    &command,
                    None,
                    None,
                    None,
                    None,
                    None,
                )?
            })
        };
        let mut text: Vec<u16> =
            "Records how much data each app uses and applies the speed limits set in NetSnitch."
                .encode_utf16()
                .chain([0])
                .collect();
        let description = SERVICE_DESCRIPTIONW {
            lpDescription: PWSTR(text.as_mut_ptr()),
        };
        // Come back after a crash, but do not spin on a permanent problem.
        let restart = SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 5_000,
        };
        let mut actions = [
            restart,
            restart,
            SC_ACTION {
                Type: SC_ACTION_NONE,
                Delay: 0,
            },
        ];
        let recovery = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 86_400,
            cActions: actions.len() as u32,
            lpsaActions: actions.as_mut_ptr(),
            ..Default::default()
        };
        unsafe {
            ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_DESCRIPTION,
                Some((&raw const description).cast()),
            )?;
            ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                Some((&raw const recovery).cast()),
            )?;
        }
        Ok(service)
    }

    fn state(&self) -> io::Result<SERVICE_STATUS> {
        let mut status = SERVICE_STATUS::default();
        unsafe { QueryServiceStatus(self.0, &mut status)? };
        Ok(status)
    }

    fn stop(&self) -> io::Result<()> {
        if self.state()?.dwCurrentState != SERVICE_STOPPED {
            let mut status = SERVICE_STATUS::default();
            _ = unsafe { ControlService(self.0, SERVICE_CONTROL_STOP, &mut status) };
        }
        self.wait_for(SERVICE_STOPPED)
    }

    fn start(&self) -> io::Result<()> {
        unsafe { StartServiceW(self.0, None::<&[PCWSTR]>)? };
        self.wait_for(SERVICE_RUNNING)
    }

    fn wait_for(&self, wanted: SERVICE_STATUS_CURRENT_STATE) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let status = self.state()?;
            if status.dwCurrentState == wanted {
                return Ok(());
            }
            if wanted == SERVICE_RUNNING && status.dwCurrentState == SERVICE_STOPPED {
                let code = status.dwWin32ExitCode as i32;
                let reason = io::Error::from_raw_os_error(code);
                return Err(io::Error::other(format!(
                    "the service did not start: {reason}"
                )));
            }
            if Instant::now() > deadline {
                return Err(io::Error::other("the service did not respond in time"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
