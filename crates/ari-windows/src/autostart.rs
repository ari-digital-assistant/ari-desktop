//! Settings, "Start at Login", on by default. Windows starts what's named
//! under a key of the user's registry as they log in; whatever the setting
//! says, Ari stays running once it's open.

use std::io;
use std::path::Path;

use ari_desktop_core::settings::Settings;
use tracing::warn;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
};
use windows_sys::core::PCWSTR;
use windows_sys::w;

use crate::text::wide;

pub const KEY: &str = "start-at-login";

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// What Task Manager and Settings list it under.
const NAME: PCWSTR = w!("Ari");

/// Make starting at login match the setting now, and whenever it changes.
/// Now too, since Ari may have moved since the last time.
pub fn follow(settings: &Settings) {
    sync(settings.boolean(KEY));
    let changed = settings.clone();
    settings.on_change(KEY, move || sync(changed.boolean(KEY)));
}

fn sync(wanted: bool) {
    let result = match std::env::current_exe() {
        Ok(program) => write(RUN, wanted.then_some(program.as_path())),
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        warn!(%error, wanted, "couldn't change whether Ari starts at login");
    }
}

/// Have Windows start `program` at login by naming it under `key`, or take
/// the name out.
#[allow(unsafe_code)]
fn write(key: &str, program: Option<&Path>) -> io::Result<()> {
    let key = wide(key);
    let result = match program {
        Some(program) => {
            let command = wide(&format!("\"{}\" --background", program.display()));
            // SAFETY: the names and the text end in zeros, and the length is
            // the text's in bytes.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    NAME,
                    REG_SZ,
                    command.as_ptr().cast(),
                    size_of_val(&command[..]) as u32,
                )
            }
        }
        // SAFETY: both names end in zeros.
        None => match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), NAME) } {
            ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
            result => result,
        },
    };
    match result {
        ERROR_SUCCESS => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_SZ, RegDeleteTreeW, RegGetValueW};

    use super::*;
    use crate::text::narrow;

    #[allow(unsafe_code)]
    fn read(key: &str) -> Option<String> {
        let key = wide(key);
        let mut value = [0u16; 512];
        let mut size = size_of_val(&value) as u32;
        // SAFETY: `size` is what `value` has room for.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                NAME,
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                value.as_mut_ptr().cast(),
                &mut size,
            )
        };
        (result == ERROR_SUCCESS).then(|| narrow(&value))
    }

    #[test]
    #[allow(unsafe_code)]
    fn it_is_named_while_wanted_with_a_space_in_its_path() {
        let key = format!(r"Software\dev.heyari.Ari.test.{}", std::process::id());
        write(&key, None).unwrap();
        write(&key, Some(Path::new(r"C:\Program Files\Ari\ari.exe"))).unwrap();
        assert_eq!(
            read(&key).as_deref(),
            Some("\"C:\\Program Files\\Ari\\ari.exe\" --background")
        );
        write(&key, None).unwrap();
        assert_eq!(read(&key), None);
        // SAFETY: the test's own key.
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&key).as_ptr()) };
    }
}
