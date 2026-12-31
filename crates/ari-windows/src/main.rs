//! Ari for Windows, which runs nowhere else.

#![windows_subsystem = "windows"]

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    ari_windows::run()
}

#[cfg(not(windows))]
fn main() {}
