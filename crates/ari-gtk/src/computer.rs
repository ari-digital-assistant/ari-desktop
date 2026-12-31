//! This computer, read from `/proc`, `/sys` and `/etc/os-release` for the
//! Debug page and bug reports.

use std::fs;
use std::path::Path;

use ari_desktop_core::bug_report::Now;
use ari_desktop_core::diagnostics::Computer;
use ari_desktop_core::{llm_models, store};
use gtk4::gio;
use gtk4::prelude::*;

pub fn read() -> Computer {
    let read = |path: &str| fs::read_to_string(path).ok();
    let os = read("/etc/os-release")
        .and_then(|text| pretty_name(&text))
        .unwrap_or_else(|| "Linux".into());
    let kernel = read("/proc/sys/kernel/osrelease").map(|k| k.trim().to_string());
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    let session = std::env::var("XDG_SESSION_TYPE").ok();
    let system = [Some(os), kernel, desktop, session]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    Computer {
        name: name(
            read("/sys/devices/virtual/dmi/id/sys_vendor"),
            read("/sys/devices/virtual/dmi/id/product_name"),
        ),
        system,
        memory_gb: read("/proc/meminfo").and_then(|m| llm_models::memory_gb(&m)),
        processor: read("/proc/cpuinfo").and_then(|c| processor_name(&c)),
    }
}

/// How it's doing as a bug report is made.
pub fn now() -> Now {
    Now {
        memory_mb: fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|m| available_mb(&m)),
        storage_mb: free_mb(&store::dir()),
        network: network(),
    }
}

/// The distribution's name from `/etc/os-release`.
fn pretty_name(os_release: &str) -> Option<String> {
    let value = os_release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
    let name = value.trim().trim_matches('"').to_string();
    (!name.is_empty()).then_some(name)
}

/// The first processor's model name from `/proc/cpuinfo`.
fn processor_name(cpuinfo: &str) -> Option<String> {
    cpuinfo.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "model name")
            .then(|| value.trim().to_string())
            .filter(|v| !v.is_empty())
    })
}

/// The maker and model the firmware reports, skipping the placeholders some
/// boards leave there.
fn name(vendor: Option<String>, product: Option<String>) -> Option<String> {
    let clean = |value: Option<String>| {
        value
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("To Be Filled By O.E.M."))
    };
    let parts: Vec<String> = [clean(vendor), clean(product)]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// `MemAvailable` in `/proc/meminfo`, in MB.
fn available_mb(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

/// Free space where Ari keeps its files, in MB.
fn free_mb(dir: &Path) -> Option<u64> {
    gio::File::for_path(dir)
        .query_filesystem_info("filesystem::free", gio::Cancellable::NONE)
        .ok()
        .map(|info| info.attribute_uint64("filesystem::free") / (1024 * 1024))
}

/// "wifi" or "ethernet" for the first network interface that's up, or
/// "offline" when none is.
fn network() -> Option<String> {
    let interfaces = fs::read_dir("/sys/class/net").ok()?;
    let mut up = interfaces.flatten().map(|i| i.path()).filter(|path| {
        path.file_name().is_some_and(|n| n != "lo")
            && fs::read_to_string(path.join("operstate")).is_ok_and(|s| s.trim() == "up")
    });
    Some(match up.next() {
        Some(path) if path.join("wireless").exists() || path.join("phy80211").exists() => {
            "wifi".into()
        }
        Some(_) => "ethernet".into(),
        None => "offline".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_distribution_is_named_as_it_names_itself() {
        let text = "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\n";
        assert_eq!(pretty_name(text).as_deref(), Some("Arch Linux"));
        assert_eq!(pretty_name("ID=arch\n"), None);
    }

    #[test]
    fn the_processor_is_the_first_model_name() {
        let text = "processor\t: 0\nmodel name\t: AMD Ryzen 7 7840U\nflags\t: fpu\n\nprocessor\t: 1\nmodel name\t: AMD Ryzen 7 7840U\n";
        assert_eq!(processor_name(text).as_deref(), Some("AMD Ryzen 7 7840U"));
        assert_eq!(processor_name("processor\t: 0\n"), None);
    }

    #[test]
    fn a_computer_is_its_maker_and_model_without_placeholders() {
        assert_eq!(
            name(Some("LENOVO\n".into()), Some("21K5\n".into())).as_deref(),
            Some("LENOVO 21K5")
        );
        assert_eq!(name(Some("To Be Filled By O.E.M.".into()), None), None);
    }

    #[test]
    fn free_memory_is_read_in_megabytes() {
        let meminfo = "MemTotal:       32000000 kB\nMemFree:         1000000 kB\nMemAvailable:   20480000 kB\n";
        assert_eq!(available_mb(meminfo), Some(20_000));
        assert_eq!(available_mb("MemTotal: 1 kB\n"), None);
    }
}
