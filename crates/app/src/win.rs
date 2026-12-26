//! The few things that need Windows itself.

use std::ffi::c_void;
use std::path::PathBuf;

use egui::{Color32, ColorImage};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, GetLastError, HANDLE, HLOCAL, HWND, LocalFree,
};
use windows::Win32::Globalization::{
    GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK, LOCALE_RETURN_NUMBER,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, HBITMAP,
};
use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameDisplay};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHDefExtractIconW, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, SW_SHOWNORMAL,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

/// The person's given name from their Windows account, for the greeting.
pub fn first_name() -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut len = buffer.len() as u32;
    // SAFETY: `buffer` outlives the call and `len` holds its size in characters.
    let ok = unsafe { GetUserNameExW(NameDisplay, Some(PWSTR(buffer.as_mut_ptr())), &mut len) };
    let full = if ok != 0 {
        String::from_utf16_lossy(&buffer[..len as usize])
    } else {
        String::new()
    };
    let name = full.split_whitespace().next().map(str::to_owned);
    let name = name
        .or_else(|| std::env::var("USERNAME").ok())
        .filter(|n| !n.is_empty())?;
    let mut letters = name.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

pub fn first_weekday() -> jiff::civil::Weekday {
    let mut value = 0u32;
    // SAFETY: with LOCALE_RETURN_NUMBER the buffer is a u32, two UTF-16 units.
    let written = unsafe {
        let buffer = std::slice::from_raw_parts_mut((&raw mut value).cast::<u16>(), 2);
        GetLocaleInfoEx(
            PCWSTR::null(),
            LOCALE_IFIRSTDAYOFWEEK | LOCALE_RETURN_NUMBER,
            Some(buffer),
        )
    };
    let monday = jiff::civil::Weekday::Monday;
    if written == 0 {
        monday
    } else {
        monday.wrapping_add(value as i8)
    }
}

fn user_sid() -> windows::core::Result<String> {
    // SAFETY: the token is closed after its last use, the buffer is large and
    // aligned enough for TOKEN_USER, and the string is copied before freeing.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut buffer = [0u64; 32];
        let mut len = 0;
        let result = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            size_of_val(&buffer) as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        result?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(sid?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupError {
    /// The person closed the permission prompt.
    Declined,
    /// The setup program is not next to this one.
    Missing(PathBuf),
    /// Setup ran and reported a problem in its own window.
    Unfinished,
    Other(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    Install,
    Uninstall,
}

/// Runs the service's setup with administrator rights and waits for it. This
/// shows the Windows permission prompt, so call it only after a click, and not
/// on the UI thread.
pub fn run_setup(setup: Setup) -> Result<(), SetupError> {
    let other = |e: &dyn std::fmt::Display| SetupError::Other(e.to_string());
    let exe = std::env::current_exe().map_err(|e| other(&e))?;
    let program = exe.with_file_name(netsnitch_protocol::SERVICE_EXE);
    if !program.is_file() {
        return Err(SetupError::Missing(program));
    }
    let arguments = match setup {
        Setup::Install => format!("install --user {}", user_sid().map_err(|e| other(&e))?),
        Setup::Uninstall => "uninstall".into(),
    };
    let (program, arguments) = (HSTRING::from(program.as_path()), HSTRING::from(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every string outlives the call; the process handle is closed once.
    unsafe {
        if ShellExecuteExW(&mut info).is_err() {
            return Err(match GetLastError() {
                ERROR_CANCELLED => SetupError::Declined,
                error => other(&windows::core::Error::from(error)),
            });
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1;
        let result = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        result.map_err(|e| other(&e))?;
        if code == 0 {
            Ok(())
        } else {
            Err(SetupError::Unfinished)
        }
    }
}

/// Asks Windows 11 to round the corners of our frameless window, and to paint
/// the one row of title bar that keeps its shadow in the header's color.
pub fn dress_window(window: isize) {
    let preference = DWMWCP_ROUND;
    let header = 0x0069_520b_u32; // 0x00BBGGRR
    // SAFETY: each value has the type its attribute asks for. Windows
    // 10 does not know the attribute and returns an error, which is fine.
    unsafe {
        let _ = DwmSetWindowAttribute(
            HWND(window as *mut c_void),
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const preference).cast(),
            size_of_val(&preference) as u32,
        );
        let _ = DwmSetWindowAttribute(
            HWND(window as *mut c_void),
            DWMWA_CAPTION_COLOR,
            (&raw const header).cast(),
            size_of_val(&header) as u32,
        );
    }
}

/// The icon Explorer shows for a program.
pub fn program_icon(path: &str) -> Option<ColorImage> {
    const SIZE: u32 = 48;
    let path = HSTRING::from(path);
    let mut icon = HICON::default();
    // SAFETY: the icon is destroyed after its pixels are copied.
    unsafe {
        let result = SHDefExtractIconW(&path, 0, 0, Some(&mut icon), None, SIZE);
        if result.0 != 0 || icon.is_invalid() {
            return None;
        }
        let image = icon_pixels(icon);
        let _ = DestroyIcon(icon);
        image
    }
}

/// # Safety
/// `icon` must be a valid icon handle.
unsafe fn icon_pixels(icon: HICON) -> Option<ColorImage> {
    // SAFETY: both bitmaps from GetIconInfo belong to us and are deleted.
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(icon, &mut info).ok()?;
        let color = bitmap_pixels(info.hbmColor);
        let mask = bitmap_pixels(info.hbmMask);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        let (size, mut pixels) = color?;
        // Icons from before Windows XP have no alpha, only a mask.
        if pixels.iter().all(|p| p[3] == 0) {
            let (_, mask) = mask?;
            for (pixel, mask) in pixels.iter_mut().zip(mask) {
                pixel[3] = if mask[0] == 0 { 255 } else { 0 };
            }
        }
        let pixels = pixels
            .into_iter()
            .map(|[b, g, r, a]| Color32::from_rgba_unmultiplied(r, g, b, a))
            .collect();
        Some(ColorImage::new(size, pixels))
    }
}

type Pixels = ([usize; 2], Vec<[u8; 4]>);

/// # Safety
/// `bitmap` must be null or a valid bitmap handle.
unsafe fn bitmap_pixels(bitmap: HBITMAP) -> Option<Pixels> {
    if bitmap.is_invalid() {
        return None;
    }
    // SAFETY: the first call only fills the header; the second writes exactly
    // `height` rows of 32-bit pixels into a buffer of that size.
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = None;
        if GetDIBits(dc, bitmap, 0, 0, None, &mut info, DIB_RGB_COLORS) != 0 {
            let width = info.bmiHeader.biWidth.unsigned_abs() as usize;
            let height = info.bmiHeader.biHeight.unsigned_abs() as usize;
            if (1..=256).contains(&width) && (1..=512).contains(&height) {
                info.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                };
                let mut buffer = vec![[0u8; 4]; width * height];
                let rows = GetDIBits(
                    dc,
                    bitmap,
                    0,
                    height as u32,
                    Some(buffer.as_mut_ptr().cast()),
                    &mut info,
                    DIB_RGB_COLORS,
                );
                if rows == height as i32 {
                    pixels = Some(([width, height], buffer));
                }
            }
        }
        let _ = DeleteDC(dc);
        pixels
    }
}
