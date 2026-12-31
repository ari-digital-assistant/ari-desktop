//! This computer's details for a bug report, as Android's Debug page lists
//! its phone's, copied as plain English text, whatever language Ari speaks.

use crate::ari::Ari;
use crate::i18n::gettext;
use crate::llm_models;

/// The engine revision this build links, from `Cargo.toml` by `build.rs`.
const ENGINE: &str = env!("ARI_ENGINE_REV");

/// What each app reads of this computer, its system's way.
pub struct Computer {
    /// The maker and model.
    pub name: Option<String>,
    /// The system and its version, and whatever else tells two apart.
    pub system: String,
    pub memory_gb: Option<u32>,
    pub processor: Option<String>,
}

pub struct Diagnostics {
    pub computer: Computer,
    pub cores: usize,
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
    pub fn collect(ari: &Ari, computer: Computer) -> Self {
        let settings = &ari.settings;
        let assistant_id = settings.string("assistant");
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
                    .find(|m| m.id == id)
                    .filter(llm_models::downloaded)
                    .map(|m| llm_models::name(&m))
            })
            .flatten();
        let mode = settings.string("speech-recognition");
        let speech = match mode.as_str() {
            "on-device" => {
                // Unpicked, it's the one recommended for Ari's language.
                let model = ari_voice::stt_models::on_device_for(
                    &ari.engine.language(),
                    settings.chosen("speech-model").as_deref(),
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
            computer,
            cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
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
            (gettext("Computer"), or_none(&self.computer.name)),
            (gettext("System"), self.computer.system.clone()),
            (
                gettext("Memory"),
                self.computer
                    .memory_gb
                    .map(|gb| gettext("{} GB").replace("{}", &gb.to_string()))
                    .unwrap_or_else(|| none.clone()),
            ),
            (
                gettext("Processor"),
                gettext("{cores} cores, {name}")
                    .replace("{cores}", &self.cores.to_string())
                    .replace(
                        "{name}",
                        &self
                            .computer
                            .processor
                            .clone()
                            .unwrap_or_else(|| self.arch.into()),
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
        let computer = &self.computer;
        let memory = computer
            .memory_gb
            .map_or("RAM unknown".to_string(), |gb| format!("{gb} GB RAM"));
        let features = if self.cpu_features.is_empty() {
            "none reported".to_string()
        } else {
            self.cpu_features.join(", ")
        };
        format!(
            "Computer: {}\n{} · {memory} · {} cores · {}{}\nCPU features: {features}\nAri {} · engine {}\nAssistant: {} · model: {} · speech: {} · wake: {}\n",
            computer.name.as_deref().unwrap_or("unknown"),
            computer.system,
            self.cores,
            self.arch,
            computer
                .processor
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_s_details_are_plain_english() {
        let details = Diagnostics {
            computer: Computer {
                name: Some("LENOVO 21K5".into()),
                system: "Arch Linux · 7.3.11".into(),
                memory_gb: None,
                processor: None,
            },
            cores: 16,
            arch: "x86_64",
            cpu_features: vec!["avx2".into()],
            app: "1.0.0",
            engine: "2f37e51",
            assistant: Assistant::Named("ChatGPT".into()),
            model: None,
            speech: "openai".into(),
            wake: "Hey Ari · medium".into(),
        };
        assert_eq!(
            details.to_text(),
            "Computer: LENOVO 21K5\nArch Linux · 7.3.11 · RAM unknown · 16 cores · x86_64\nCPU features: avx2\nAri 1.0.0 · engine 2f37e51\nAssistant: ChatGPT · model: none · speech: openai · wake: Hey Ari · medium\n"
        );
    }

    #[test]
    fn the_engine_s_revision_is_the_one_the_workspace_pins() {
        let pinned = include_str!("../../../Cargo.toml");
        assert!(pinned.contains(&format!("rev = \"{ENGINE}")), "{ENGINE}");
    }
}
