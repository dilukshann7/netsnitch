//! Security descriptors and user ids.

use std::io;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, LookupAccountNameW, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SID_NAME_USE, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SESSION, WTS_INFO_CLASS, WTSDomainName, WTSFreeMemory, WTSQuerySessionInformationW,
    WTSUserName,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR};

pub struct Descriptor(PSECURITY_DESCRIPTOR);

// Never modified after creation.
unsafe impl Send for Descriptor {}

impl Descriptor {
    pub fn parse(sddl: &str) -> io::Result<Self> {
        let mut raw = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(sddl),
                SDDL_REVISION_1,
                &mut raw,
                None,
            )?;
        }
        Ok(Self(raw))
    }

    pub fn raw(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }

    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: false.into(),
        }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

/// Accepts only the plain `S-1-...` form, which is safe to paste into SDDL
/// and command lines.
pub fn is_valid_sid(text: &str) -> bool {
    let plain = text.strip_prefix("S-1-").is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit() || b == b'-')
    });
    let mut sid = PSID::default();
    plain && unsafe { ConvertStringSidToSidW(&HSTRING::from(text), &mut sid) }.is_ok() && {
        unsafe { LocalFree(Some(HLOCAL(sid.0))) };
        true
    }
}

pub fn current_user_sid() -> io::Result<String> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)? };
    let mut buffer = [0u64; 64];
    let mut used = 0;
    let result = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut used,
        )
    };
    _ = unsafe { CloseHandle(token) };
    result?;
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    sid_text(user.User.Sid)
}

/// Whoever is signed in to the session this runs in, also if this program was
/// started with someone else's administrator rights.
pub fn session_user_sid() -> io::Result<String> {
    let query = |what: WTS_INFO_CLASS| -> io::Result<String> {
        let mut text = PWSTR::null();
        let mut bytes = 0;
        unsafe {
            WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, what, &mut text, &mut bytes)?;
        }
        let copy = unsafe { text.to_string() }.unwrap_or_default();
        unsafe { WTSFreeMemory(text.0.cast()) };
        Ok(copy)
    };
    let (domain, name) = (query(WTSDomainName)?, query(WTSUserName)?);
    if name.is_empty() {
        return Err(io::Error::other("nobody is signed in"));
    }
    let account = HSTRING::from(format!("{domain}\\{name}"));
    let mut sid = [0u64; 16];
    let mut size = size_of_val(&sid) as u32;
    let mut found_in = [0u16; 256];
    let mut length = found_in.len() as u32;
    let mut kind = SID_NAME_USE::default();
    let raw = PSID(sid.as_mut_ptr().cast());
    unsafe {
        LookupAccountNameW(
            None,
            &account,
            Some(raw),
            &mut size,
            Some(PWSTR(found_in.as_mut_ptr())),
            &mut length,
            &mut kind,
        )?;
    }
    sid_text(raw)
}

pub fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = PWSTR::null();
    unsafe { ConvertSidToStringSidW(sid, &mut text)? };
    let copy = unsafe { text.to_string() }.unwrap_or_default();
    unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_belongs_to_whoever_runs_this() {
        assert_eq!(session_user_sid().unwrap(), current_user_sid().unwrap());
    }

    #[test]
    fn sids() {
        assert!(is_valid_sid(&current_user_sid().unwrap()));
        assert!(!is_valid_sid("S-1-5-18)(A;;GA;;;WD"));
        assert!(!is_valid_sid("BA"));
        assert!(!is_valid_sid(""));
    }
}
