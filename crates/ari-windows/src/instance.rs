//! One Ari for each user logged in: starting it again shows the window of the
//! one already running.

use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowExW, GetWindowThreadProcessId, HWND_MESSAGE, PostMessageW,
};
use windows_sys::w;

use crate::ui_thread::{CLASS, SHOW};

/// Whether no other Ari is running. True holds for as long as this one is.
#[allow(unsafe_code)]
pub fn is_first() -> bool {
    // SAFETY: a name and nothing else. The handle is left for Windows to
    // close as Ari ends, which is what lets the next one be first.
    unsafe {
        CreateMutexW(std::ptr::null(), 0, w!("Local\\dev.heyari.Ari"));
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Have the Ari already running show its window.
#[allow(unsafe_code)]
pub fn show_first() {
    // It may have only just started, with nothing to hear this yet.
    for _ in 0..100 {
        // SAFETY: the window belongs to the other Ari, and is only sent a
        // message. One that has gone since is an error, not a fault.
        unsafe {
            let window = FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), CLASS, std::ptr::null());
            if !window.is_null() {
                let mut process = 0;
                GetWindowThreadProcessId(window, &mut process);
                // Windows lets an app come to the front only when the one
                // the user just opened says it may.
                AllowSetForegroundWindow(process);
                PostMessageW(window, SHOW, 0, 0);
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
