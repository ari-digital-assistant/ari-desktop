//! What the conversation offers besides talking: the empty conversation's
//! welcome, and the reminder to install the cloud assistant first run picked.

use std::rc::Rc;

use ari_engine::slash_command::SlashCommand;
use ari_engine::welcome::{self, Face, Skill};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use tracing::warn;

use super::Ari;
use crate::chat::{Command, Offers};
use crate::preferences::CLOUD_PENDING;
use crate::settings::SettingsPage;

impl Ari {
    pub fn offers(self: &Rc<Self>) -> Offers {
        Offers {
            welcome: Rc::new(glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move || ari.welcome()
            )),
            browse_skills: Rc::new(glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move || ari.browse_skills()
            )),
            browse_assistants: Rc::new(glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move || ari.browse_assistants()
            )),
            commands: Rc::new(glib::clone!(
                #[weak(rename_to = ari)]
                self,
                #[upgrade_or_default]
                move || commands(&ari.engine.language())
            )),
            read_aloud: Rc::new(glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move |text: &str| ari.read_aloud(text)
            )),
            report: Rc::new(glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move |widget: &gtk4::Widget, id: u64| ari.report_answer(widget, id)
            )),
            open_settings: Rc::new(glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move |page: SettingsPage| ari.open_settings_at(page)
            )),
        }
    }

    /// Work out what the empty conversation shows, from the installed skills
    /// and what's remembered, and show it.
    pub(super) fn welcome(self: &Rc<Self>) {
        let registry = self.engine.skills.clone();
        let locale = self.engine.language();
        let assistants: Vec<String> = self
            .engine
            .assistants
            .list_assistants()
            .into_iter()
            .map(|a| a.id)
            .collect();
        let facts = self.facts.borrow().clone();
        let hour = glib::DateTime::now_local().map_or(12, |now| now.hour()) as u8;
        // A new pick of skills to suggest each time.
        let seed = u64::from(glib::random_int()) << 32 | u64::from(glib::random_int());
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = ari)]
            self,
            async move {
                let skills = gio::spawn_blocking(move || {
                    registry
                        .list_installed()
                        .into_iter()
                        .map(|skill| {
                            let manifest = registry.read_installed_manifest(&skill.id, &locale);
                            let (examples, starter) = manifest
                                .map(|m| (m.examples, m.starter))
                                .unwrap_or_default();
                            Skill {
                                id: skill.id,
                                examples,
                                starter,
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .await;
                let Ok(skills) = skills else {
                    warn!("reading the skills for the welcome panicked");
                    return;
                };
                let shown = welcome::welcome(&skills, &assistants, &facts, hour, seed);
                // Only the bare welcome says whether Ari can chat.
                let can_chat =
                    shown.face == Face::Bare && ari.engine.can_answer().await.unwrap_or(false);
                if let Some(window) = ari.window() {
                    window.chat.show_welcome(&shown, can_chat);
                }
            }
        ));
    }

    /// Ask for the key the active assistant or cloud transcription needs and
    /// hasn't got, as the engine says, once the keys are in.
    pub(crate) fn show_key_notices(&self) {
        let Some(window) = self.window() else {
            return;
        };
        if !self.keys_loaded.get() {
            return;
        }
        let assistants = &self.engine.assistants;
        let id = self.settings.string("assistant").to_string();
        let name = (!id.is_empty() && assistants.needs_key(&id)).then(|| {
            assistants
                .list_assistants()
                .into_iter()
                .find(|a| a.id == id)
                .map_or_else(|| id.clone(), |a| a.display_name)
        });
        let openai = self.settings.string("speech-recognition") == "openai";
        let speech = self.engine.settings.store().speech_needs_key(openai);
        window.chat.show_key_notices(name.as_deref(), speech);
    }

    /// Remind the user to install the cloud assistant first run picked, until
    /// one answers. Picking any assistant ends the reminder.
    pub(super) fn show_cloud_reminder(&self) {
        let settings = &self.settings;
        let picked = !settings.string("assistant").is_empty();
        if picked && settings.boolean(CLOUD_PENDING) {
            let _ = settings.set_boolean(CLOUD_PENDING, false);
        }
        if let Some(window) = self.window() {
            window
                .chat
                .show_cloud_reminder(!picked && settings.boolean(CLOUD_PENDING));
        }
    }
}

/// The engine's typed commands, described in `locale`.
fn commands(locale: &str) -> Vec<Command> {
    SlashCommand::ALL
        .into_iter()
        .map(|command| Command {
            name: command.name(),
            description: command.description_for(locale),
            takes_argument: command.takes_argument(),
        })
        .collect()
}
