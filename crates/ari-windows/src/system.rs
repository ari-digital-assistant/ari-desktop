//! What Ari asks of Windows: links, the clipboard, the clock, the network and
//! the battery.

use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use ari_desktop_core::media::{Command, Outcome};
use ari_desktop_core::platform::{Connection, MusicPlayers, Notification, Opened, System};
use ari_devices::Network;
use futures_util::future::{BoxFuture, LocalBoxFuture, ready};
use tracing::{info, warn};
use url::Url;
use windows_sys::Win32::Foundation::{FILETIME, GlobalFree, SYSTEMTIME};
use windows_sys::Win32::Globalization::{
    DATE_SHORTDATE, GetDateFormatEx, GetLocaleInfoEx, GetTimeFormatEx, GetUserPreferredUILanguages,
    LOCALE_SMONTHDAY, MUI_LANGUAGE_NAME, TIME_NOSECONDS,
};
use windows_sys::Win32::NetworkManagement::IpHelper::GetNetworkConnectivityHint;
use windows_sys::Win32::Networking::WinSock::{
    NL_NETWORK_CONNECTIVITY_HINT, NetworkConnectivityCostHintFixed,
    NetworkConnectivityCostHintVariable, NetworkConnectivityLevelHintLocalAccess,
    NetworkConnectivityLevelHintNone,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW,
};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW, SW_SHOWNORMAL};

use crate::text::{narrow, wide};
use crate::ui_thread;

pub struct Desktop;

impl System for Desktop {
    fn notify(&self, _: Option<&str>, notification: Notification) {
        // Nothing in Ari for Windows sets a timer or installs a skill yet,
        // which is what most of them are about.
        info!(
            title = notification.title,
            "a notification Ari for Windows can't show yet"
        );
    }

    fn withdraw(&self, _: &str) {}

    fn open_link(&self, url: &str) -> LocalBoxFuture<'static, Opened> {
        Box::pin(ready(match open_link(url) {
            Ok(()) => Opened::Yes,
            Err(error) => Opened::Failed(error),
        }))
    }

    fn opens(&self, _: &'static str) -> LocalBoxFuture<'static, bool> {
        Box::pin(ready(false))
    }

    fn copy(&self, text: &str) {
        copy(text);
    }

    fn clock(&self, hour: i32, minute: i32) -> String {
        clock(hour, minute)
    }

    fn date(&self, at_ms: i64) -> String {
        date(at_ms, None)
    }

    fn control_media(&self, _: Command) -> LocalBoxFuture<'static, Outcome> {
        Box::pin(ready(Outcome::NothingPlaying))
    }

    fn connection(&self) -> Connection {
        connection()
    }

    fn saving_power(&self) -> bool {
        saving_power()
    }

    /// Never asked while this computer pairs with no phone.
    fn warn_before_sleep(&self, _: &Arc<Network>) {}
}

/// No music app is looked for until skills can play in one.
pub struct NoMusic;

impl MusicPlayers for NoMusic {
    fn installed(&self) -> BoxFuture<'static, HashSet<&'static str>> {
        Box::pin(ready(HashSet::new()))
    }
}

/// Open `url` in the app Windows opens its kind of link with.
#[allow(unsafe_code)]
fn open_link(url: &str) -> Result<(), String> {
    // Windows runs what it's given: a path or a program as readily as a web
    // address. `C:\…` reads as an address too, of the type `c`.
    let link = Url::parse(url).map_err(|error| error.to_string())?;
    if link.scheme() == "file" || link.scheme().len() == 1 {
        return Err(format!("{url} is a file, not a link"));
    }
    let link = wide(link.as_str());
    // SAFETY: the address ends in a zero, and the rest is left out.
    let opened = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            link.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Not a handle: more than 32 for a success, or else why not.
    match opened as usize {
        0..=32 => Err(io::Error::last_os_error().to_string()),
        _ => Ok(()),
    }
}

/// Put `text` on the clipboard.
pub fn copy(text: &str) {
    if let Err(error) = try_copy(text) {
        warn!(%error, "couldn't copy to the clipboard");
    }
}

#[allow(unsafe_code)]
fn try_copy(text: &str) -> io::Result<()> {
    let text = wide(&text.replace('\n', "\r\n"));
    // SAFETY: the text is copied into memory made for its length, which is
    // the clipboard's once it takes it and freed here when it doesn't. The
    // clipboard is closed however this ends.
    unsafe {
        // One app has it at a time, and clipboard managers look at each copy.
        let opened = (0..10).any(|attempt| {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            OpenClipboard(ui_thread::window()) != 0
        });
        if !opened {
            return Err(io::Error::last_os_error());
        }
        let copied = (|| {
            if EmptyClipboard() == 0 {
                return Err(io::Error::last_os_error());
            }
            let memory = GlobalAlloc(GMEM_MOVEABLE, size_of_val(&text[..]));
            if memory.is_null() {
                return Err(io::Error::last_os_error());
            }
            let to = GlobalLock(memory).cast::<u16>();
            if !to.is_null() {
                to.copy_from_nonoverlapping(text.as_ptr(), text.len());
                GlobalUnlock(memory);
            }
            if to.is_null() || SetClipboardData(u32::from(CF_UNICODETEXT), memory).is_null() {
                let error = io::Error::last_os_error();
                GlobalFree(memory);
                return Err(error);
            }
            Ok(())
        })();
        CloseClipboard();
        copied
    }
}

/// `hour`:`minute` as the user has Windows write the time.
#[allow(unsafe_code)]
fn clock(hour: i32, minute: i32) -> String {
    let time = SYSTEMTIME {
        wHour: hour as u16,
        wMinute: minute as u16,
        ..Default::default()
    };
    let mut text = [0; 32];
    // SAFETY: the length is what `text` has room for.
    let written = unsafe {
        GetTimeFormatEx(
            std::ptr::null(),
            TIME_NOSECONDS,
            &time,
            std::ptr::null(),
            text.as_mut_ptr(),
            text.len() as i32,
        )
    };
    if written == 0 {
        return format!("{hour:02}:{minute:02}");
    }
    narrow(&text)
}

/// The day of `at_ms` by its month and number, for the conversation.
#[allow(unsafe_code)]
pub fn month_and_day(at_ms: i64) -> String {
    // Asked for, since GetDateFormatEx refuses its own flag for it,
    // DATE_MONTHDAY.
    let mut pattern = [0; 80];
    // SAFETY: the length is what `pattern` has room for.
    let read = unsafe {
        GetLocaleInfoEx(
            std::ptr::null(),
            LOCALE_SMONTHDAY,
            pattern.as_mut_ptr(),
            pattern.len() as i32,
        )
    };
    date(at_ms, (read != 0).then_some(&pattern))
}

/// The day of `at_ms`, Unix ms, here, written as `pattern` says, or else as
/// the user has Windows write short dates.
#[allow(unsafe_code)]
fn date(at_ms: i64, pattern: Option<&[u16; 80]>) -> String {
    /// From the start of 1601, where Windows counts from, to that of 1970.
    const TO_1970_MS: i64 = 11_644_473_600_000;
    let ticks = ((at_ms + TO_1970_MS) * 10_000) as u64;
    let at = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut universal, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let mut text = [0; 80];
    // SAFETY: each call writes what the next one reads, the pattern ends in a
    // zero, and the length is what `text` has room for.
    let written = unsafe {
        FileTimeToSystemTime(&at, &mut universal) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &universal, &mut local) != 0
            && GetDateFormatEx(
                std::ptr::null(),
                if pattern.is_some() { 0 } else { DATE_SHORTDATE },
                &local,
                pattern.map_or(std::ptr::null(), |pattern| pattern.as_ptr()),
                text.as_mut_ptr(),
                text.len() as i32,
                std::ptr::null(),
            ) != 0
    };
    if !written {
        warn!(error = %io::Error::last_os_error(), at_ms, "Windows couldn't write a date");
    }
    narrow(&text)
}

#[allow(unsafe_code)]
fn connection() -> Connection {
    let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
    // SAFETY: Windows fills in `hint`.
    let result = unsafe { GetNetworkConnectivityHint(&mut hint) };
    if result != 0 {
        warn!(
            error = %io::Error::from_raw_os_error(result as i32),
            "Windows didn't say how this computer is connected"
        );
        return Connection::Offline;
    }
    if [
        NetworkConnectivityLevelHintNone,
        NetworkConnectivityLevelHintLocalAccess,
    ]
    .contains(&hint.ConnectivityLevel)
    {
        Connection::Offline
    } else if [
        NetworkConnectivityCostHintFixed,
        NetworkConnectivityCostHintVariable,
    ]
    .contains(&hint.ConnectivityCost)
    {
        Connection::Metered
    } else {
        Connection::Unmetered
    }
}

#[allow(unsafe_code)]
fn saving_power() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: Windows fills in `status`, and leaves it be when it fails.
    unsafe { GetSystemPowerStatus(&mut status) };
    // One while Energy Saver is on, else zero.
    status.SystemStatusFlag == 1
}

/// The languages the user reads Windows in, most wanted first.
#[allow(unsafe_code)]
pub fn languages() -> Vec<String> {
    let mut count = 0;
    let mut names = [0; 512];
    let mut length = names.len() as u32;
    // SAFETY: the length is what `names` has room for.
    let read = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            names.as_mut_ptr(),
            &mut length,
        )
    };
    if read == 0 {
        // Too early for the log, which starts once the data folder is known.
        return Vec::new();
    }
    // One after another, a zero after each and another at the end.
    names[..length as usize]
        .split(|unit| *unit == 0)
        .filter(|name| !name.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// This computer's name.
#[allow(unsafe_code)]
pub fn computer() -> String {
    let mut name = [0; 256];
    let mut length = name.len() as u32;
    // SAFETY: the length is what `name` has room for.
    let read = unsafe {
        GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            name.as_mut_ptr(),
            &mut length,
        )
    };
    if read == 0 {
        warn!(error = %io::Error::last_os_error(), "Windows didn't say this computer's name");
    }
    narrow(&name)
}

/// Say `why` in a window of Windows' own, when Ari can't open one.
#[allow(unsafe_code)]
pub fn complain(title: &str, why: &str) {
    let (title, why) = (wide(title), wide(why));
    // SAFETY: both texts end in zeros.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            why.as_ptr(),
            title.as_ptr(),
            MB_ICONERROR,
        )
    };
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Globalization::{CP_UTF8, GetACP};

    use super::*;

    /// The manifest reaches the tests' own program as it does Ari's.
    #[test]
    #[allow(unsafe_code)]
    fn text_is_utf_8() {
        // SAFETY: takes nothing.
        assert_eq!(unsafe { GetACP() }, CP_UTF8);
    }

    #[test]
    fn only_links_are_opened() {
        for file in [
            r"C:\Windows\System32\calc.exe",
            "file:///C:/Windows/System32/calc.exe",
            "calc.exe",
            r"\\server\share\run.exe",
        ] {
            assert!(open_link(file).is_err(), "{file}");
        }
    }

    #[test]
    fn dates_times_and_names_are_written() {
        // The end of 1999 in London, and a day either side elsewhere.
        assert!(date(946_684_799_000, None).chars().any(char::is_numeric));
        let day = month_and_day(946_684_799_000);
        assert!(day.chars().any(char::is_alphabetic), "{day:?}");
        let clock = clock(9, 5);
        assert!(clock.contains("05"), "{clock}");
        assert!(!languages().is_empty());
        assert!(!computer().is_empty());
    }
}
