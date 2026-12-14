//! The process's AppUserModelID (Windows). The second `unsafe` exception after [`crate::conpty`]:
//! one call, `SetCurrentProcessExplicitAppUserModelID` from shell32 (a KnownDLL, bound through
//! windows-sys's import table, never `LoadLibrary` by name).
//!
//! The MSI's Start-menu shortcut carries an AppUserModelID (`installer/CodeShellManager2.wxs`).
//! A taskbar pin made from it carries the id too, and the taskbar puts a window on that pin only
//! when the window's process has the same id. Without this the running app gets a button of its
//! own next to the pin.

use std::io;

/// Sets this process's AppUserModelID. Call it before the first window is created: the taskbar
/// reads the id when a window appears. `id` must be non-empty, without NUL, and at most 128
/// characters (the documented limit); anything else is refused without calling Windows.
pub fn set_process_app_id(id: &str) -> io::Result<()> {
    if id.is_empty() || id.chars().count() > 128 || id.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a usable AppUserModelID"));
    }
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that lives until after the call returns;
    // the function reads it during the call and keeps its own copy.
    let hr = unsafe { windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(wide.as_ptr()) };
    if hr < 0 { Err(io::Error::from_raw_os_error(hr)) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The id this process reports back, read with `GetCurrentProcessExplicitAppUserModelID`.
    fn current() -> Option<String> {
        let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
        // SAFETY: `p` is a valid out-pointer; on success it receives a CoTaskMem string we free.
        let hr = unsafe { windows_sys::Win32::UI::Shell::GetCurrentProcessExplicitAppUserModelID(&mut p) };
        if hr < 0 || p.is_null() {
            return None;
        }
        let mut len = 0;
        // SAFETY: `p` points at a NUL-terminated UTF-16 string returned by Windows.
        while unsafe { *p.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `len` u16s were just read from `p`; the buffer is freed once, after copying.
        let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) });
        // SAFETY: `p` came from GetCurrentProcessExplicitAppUserModelID, which allocates it with
        // CoTaskMemAlloc; it is freed once, and `s` no longer borrows it.
        unsafe { windows_sys::Win32::System::Com::CoTaskMemFree(p.cast()) };
        Some(s)
    }

    #[test]
    fn the_process_reports_the_id_it_was_given() {
        set_process_app_id("UmageAI.CodeShellManager.Test").unwrap();
        assert_eq!(current().as_deref(), Some("UmageAI.CodeShellManager.Test"));
    }

    #[test]
    fn unusable_ids_are_refused_before_windows_is_asked() {
        for bad in ["", "a\0b", &"x".repeat(129)] {
            assert_eq!(set_process_app_id(bad).unwrap_err().kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }
}
