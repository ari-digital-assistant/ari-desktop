//! This computer's details for a bug report, as Android's Debug page lists
//! its phone's: read from `/proc`, `/sys` and `/etc/os-release`, and copied
//! as plain English text, whatever language Ari speaks.

use std::fs;

use gettextrs::gettext;
use gtk4::gio;
use gtk4::prelude::*;

use crate::ari::Ari;
use crate::llm_models;

/// The engine revision this build links, from `Cargo.toml` by `build.rs`.
const ENGINE: &str = env!("ARI_ENGINE_REV");

pub struct Diagnostics {
    pub computer: Option<String>,
    pub system: String,
    pub memory_gb: Option<u32>,
    pub cores: usize,
    pub processor: Option<String>,
    pub arch: &'static str,
    pub cpu_features: Vec<String>,
    pub app: &'static str,
    pub engine: &'static str,
    pub assistant: Assistant,
    pub model: Option<String>,
    pub speech: String,
    pub wake: String,
}

/// Who answers what no skill does.
pub enum Assistant {
    None,
    /// The built-in one, with a model on this computer.
    OnDevice,
    /// An installed assistant skill, by the name people see.
    Named(String),
}

impl Diagnostics {
    /// Reads files, so it's quick but not free: call it when the page opens.
    pub fn collect(ari: &Ari, settings: &gio::Settings) -> Self {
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

        let assistant_id = settings.string("assistant").to_string();
        let builtin = ari.engine.builtin_assistant() == Some(assistant_id.as_str());
        let assistant = if builtin {
            Assistant::OnDevice
        } else {
            ari.engine
                .assistants
                .list_assistants()
                .into_iter()
                .find(|a| a.id == assistant_id)
                .map_or(Assistant::None, |a| Assistant::Named(a.display_name))
        };
        let model = builtin
            .then(|| {
                let id = settings.string("assistant-model");
                ari_core::llm_models::ALL
                    .into_iter()
                    .find(|m| m.id == id.as_str())
                    .filter(llm_models::downloaded)
                    .map(|m| llm_models::name(&m))
            })
            .flatten();
        let mode = settings.string("speech-recognition").to_string();
        let speech = match mode.as_str() {
            "on-device" => {
                // Unpicked, it's the one recommended for Ari's language.
                let picked = settings.string("speech-model");
                let model = ari_voice::stt_models::on_device_for(
                    &ari.engine.language(),
                    Some(picked.as_str()).filter(|picked| !picked.is_empty()),
                );
                format!("{mode} ({})", model.id)
            }
            _ => mode,
        };
        let wake = format!(
            "{} · {}",
            ari.wake_model().display_name,
            settings.string("wake-sensitivity")
        );

        Self {
            computer: computer(
                read("/sys/devices/virtual/dmi/id/sys_vendor"),
                read("/sys/devices/virtual/dmi/id/product_name"),
            ),
            system,
            memory_gb: read("/proc/meminfo").and_then(|m| llm_models::memory_gb(&m)),
            cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
            processor: read("/proc/cpuinfo").and_then(|c| processor_name(&c)),
            arch: std::env::consts::ARCH,
            cpu_features: ari_llm::cpu_features(),
            app: env!("CARGO_PKG_VERSION"),
            engine: ENGINE,
            assistant,
            model,
            speech,
            wake,
        }
    }

    /// The rows the page lists: each label and its value, translated.
    pub fn rows(&self) -> Vec<(String, String)> {
        let none = gettext("None");
        let or_none = |value: &Option<String>| value.clone().unwrap_or_else(|| none.clone());
        vec![
            (gettext("Computer"), or_none(&self.computer)),
            (gettext("System"), self.system.clone()),
            (
                gettext("Memory"),
                self.memory_gb
                    .map(|gb| gettext("{} GB").replace("{}", &gb.to_string()))
                    .unwrap_or_else(|| none.clone()),
            ),
            (
                gettext("Processor"),
                gettext("{cores} cores, {name}")
                    .replace("{cores}", &self.cores.to_string())
                    .replace(
                        "{name}",
                        &self.processor.clone().unwrap_or_else(|| self.arch.into()),
                    ),
            ),
            (
                gettext("CPU Features"),
                if self.cpu_features.is_empty() {
                    none.clone()
                } else {
                    self.cpu_features.join(", ")
                },
            ),
            (gettext("Ari"), self.app.into()),
            (gettext("Engine"), self.engine.into()),
            (
                gettext("Assistant"),
                match &self.assistant {
                    Assistant::None => none.clone(),
                    Assistant::OnDevice => gettext("On This Computer"),
                    Assistant::Named(name) => name.clone(),
                },
            ),
            (gettext("On-Device Model"), or_none(&self.model)),
            (gettext("Speech Recognition"), self.speech.clone()),
            (gettext("Wake Word"), self.wake.clone()),
        ]
    }

    /// For pasting into a bug report: English, like Android's.
    pub fn to_text(&self) -> String {
        let memory = self
            .memory_gb
            .map_or("RAM unknown".to_string(), |gb| format!("{gb} GB RAM"));
        let features = if self.cpu_features.is_empty() {
            "none reported".to_string()
        } else {
            self.cpu_features.join(", ")
        };
        format!(
            "Computer: {}\n{} · {memory} · {} cores · {}{}\nCPU features: {features}\nAri {} · engine {}\nAssistant: {} · model: {} · speech: {} · wake: {}\n",
            self.computer.as_deref().unwrap_or("unknown"),
            self.system,
            self.cores,
            self.arch,
            self.processor
                .as_deref()
                .map(|p| format!(" · {p}"))
                .unwrap_or_default(),
            self.app,
            self.engine,
            match &self.assistant {
                Assistant::None => "none",
                Assistant::OnDevice => "on-device",
                Assistant::Named(name) => name,
            },
            self.model.as_deref().unwrap_or("none"),
            self.speech,
            self.wake,
        )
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
fn computer(vendor: Option<String>, product: Option<String>) -> Option<String> {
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
            computer(Some("LENOVO\n".into()), Some("21K5\n".into())).as_deref(),
            Some("LENOVO 21K5")
        );
        assert_eq!(computer(Some("To Be Filled By O.E.M.".into()), None), None);
    }
}
