//! Single-instance guard using named Windows mutex.
#![cfg(target_os = "windows")]
use std::ffi::c_void;

pub fn acquire_or_exit() {
    unsafe {
        let name: Vec<u16> = "Local\\WallhavenDaily.SingleInstance.v1".encode_utf16().chain(Some(0)).collect();
        let h = windows_sys::Win32::System::Threading::CreateMutexW(
            std::ptr::null(), 0, name.as_ptr(),
        );
        if !h.is_null() {
            let err = windows_sys::Win32::Foundation::GetLastError();
            if err == windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS {
                eprintln!("wallhaven-daily is already running (use 'wallhaven-daily console' or Ctrl+Alt+W).");
                std::process::exit(0);
            }
            // Keep handle alive for process lifetime
            std::mem::forget(h as *mut c_void);
        }
    }
}

pub fn mutex_exists(name: &str) -> bool {
    unsafe {
        let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let h = windows_sys::Win32::System::Threading::OpenMutexW(0x00100000, 0, w.as_ptr());
        if h.is_null() { false } else { windows_sys::Win32::Foundation::CloseHandle(h); true }
    }
}

pub fn acquire_named_or_exit(name: &str) {
    unsafe {
        let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let h = windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, w.as_ptr());
        if !h.is_null() {
            if windows_sys::Win32::Foundation::GetLastError() == windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS {
                std::process::exit(0);
            }
            let _ = h;
        }
    }
}
