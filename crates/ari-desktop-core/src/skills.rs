//! The skills the Skills page lists, installs, updates and removes: the
//! installed ones and the registry's.

use std::collections::HashMap;

use ari_runtime::settings::SettingField;
use ari_runtime::skills::{
    BrowseEntry, InstalledSkill, SkillManifest, SkillRegistry, SkillRegistryError,
};
use tracing::warn;

use crate::SYSTEM;
use crate::ari::Ari;
use crate::i18n::{gettext, ngettext};
use crate::main_loop::background;
use crate::providers::language_name;

/// One row of either list.
#[derive(Debug, Clone)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    /// The installed one's, or else the registry's.
    pub version: String,
    pub installed: bool,
    /// The registry's newer version, when there is one.
    pub update: Option<String>,
    /// What this computer can't provide for it, by capability name.
    pub missing: Vec<String>,
    /// The languages it speaks. None listed means any.
    pub languages: Vec<String>,
    /// An assistant rather than a skill.
    pub assistant: bool,
    pub author: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    /// The SKILL.md body, for an installed skill.
    pub body: Option<String>,
    /// What it asks of the computer, by capability name.
    pub capabilities: Vec<String>,
}

/// Run `call` on the registry, off the main loop. Fails with words for the
/// user.
async fn ask<T: Send + 'static>(
    ari: &Ari,
    call: impl FnOnce(&SkillRegistry) -> Result<T, SkillRegistryError> + Send + 'static,
) -> Result<T, String> {
    let registry = ari.engine.skills.clone();
    match background(move || call(&registry)).await {
        Ok(result) => result.map_err(|error| describe(&error)),
        Err(_) => {
            warn!("a skill store call panicked");
            Err(gettext("That didn't work. Try again."))
        }
    }
}

/// The registry's skills when `browsing`, or else the installed ones, with a
/// note to show under them if there is one.
pub async fn list(ari: &Ari, browsing: bool) -> Result<(Vec<Skill>, Option<String>), String> {
    let locale = ari.engine.language();
    ask(ari, move |registry| {
        if browsing {
            browse(registry, &locale)
        } else {
            Ok(installed(registry, &locale))
        }
    })
    .await
}

/// Run `call` on the registry, then load the installed skills into the
/// engine again.
pub async fn change(
    ari: &Ari,
    call: impl FnOnce(&SkillRegistry) -> Result<(), SkillRegistryError> + Send + 'static,
) -> Result<(), String> {
    ask(ari, call).await?;
    reload(ari).await;
    Ok(())
}

async fn reload(ari: &Ari) {
    if ari.engine.reload_skills().await.is_err() {
        warn!("loading the installed skills panicked");
    }
}

/// Update `skills`, by id and name, one at a time, telling `progress` which
/// is under way. One that fails doesn't stop the rest. What to say
/// afterwards: the first failure, if there was one.
pub async fn update_all(
    ari: &Ari,
    skills: Vec<(String, String)>,
    progress: impl Fn(String),
) -> String {
    let total = skills.len();
    let mut failure = None;
    for (done, (id, name)) in skills.into_iter().enumerate() {
        progress(
            gettext("Updating {skill} ({done} of {total})…")
                .replace("{skill}", &name)
                .replace("{done}", &(done + 1).to_string())
                .replace("{total}", &total.to_string()),
        );
        let updated = ask(ari, move |registry| registry.install_skill_update(&id)).await;
        if let Err(error) = updated {
            failure.get_or_insert(error);
        }
    }
    reload(ari).await;
    failure.unwrap_or_else(|| {
        ngettext("{} skill updated", "{} skills updated", total as u32)
            .replace("{}", &total.to_string())
    })
}

/// What to ask before installing `skill`, which doesn't speak Ari's language.
/// None when it does.
pub fn language_question(ari: &Ari, skill: &Skill) -> Option<String> {
    let language = ari.engine.language();
    if speaks(&skill.languages, &language) {
        return None;
    }
    let languages: Vec<String> = skill.languages.iter().map(|l| language_name(l)).collect();
    Some(
        gettext("{skill} isn't available in {language}. It speaks {languages}, and answers in that. Install it anyway?")
            .replace("{skill}", &skill.name)
            .replace("{language}", &language_name(&language))
            .replace("{languages}", &languages.join(", ")),
    )
}

/// Installed skill `id`, when it can't work until its settings are filled in.
pub async fn unset(ari: &Ari, id: String) -> Option<Skill> {
    let registry = ari.engine.skills.clone();
    let locale = ari.engine.language();
    background(move || {
        registry
            .needs_setup(&id)
            .then(|| just_installed(&registry, &id, &locale))
            .flatten()
    })
    .await
    .ok()
    .flatten()
}

/// Whether to offer assistant `id` the job: none answers yet, and this one
/// can.
pub fn wants_the_job(ari: &Ari, id: &str) -> bool {
    ari.settings.string("assistant").is_empty()
        && ari
            .engine
            .assistants
            .list_assistants()
            .iter()
            .any(|a| a.id == id && a.provider == "api")
}

/// The SKILL.md body of the registry's skill `id`, which is empty when it has
/// none.
pub async fn preview(ari: &Ari, id: String) -> Result<String, String> {
    ask(ari, move |registry| {
        match registry.fetch_manifest_preview(&id) {
            Ok(manifest) => Ok(manifest.body),
            // An older entry that never had one.
            Err(SkillRegistryError::ManifestUnavailable { .. }) => Ok(String::new()),
            Err(error) => Err(error),
        }
    })
    .await
}

/// The settings of installed skill `id`, as they are now.
pub async fn fields(ari: &Ari, id: String) -> Result<Vec<SettingField>, String> {
    let locale = ari.engine.language();
    ask(ari, move |registry| {
        registry.get_skill_settings(&id, &locale)
    })
    .await
}

/// The installed skills, with the updates the registry has for them. Updates
/// that can't be checked leave the list as it is, with a note.
fn installed(registry: &SkillRegistry, locale: &str) -> (Vec<Skill>, Option<String>) {
    let (updates, note) = match registry.check_for_updates() {
        Ok(updates) => (
            updates
                .into_iter()
                .map(|u| (u.id, u.available_version))
                .collect::<HashMap<_, _>>(),
            None,
        ),
        Err(error) => (
            HashMap::new(),
            Some(gettext("Couldn't check for updates: {}").replace("{}", &describe(&error))),
        ),
    };
    let skills = registry
        .list_installed()
        .into_iter()
        .map(|installed| {
            let update = updates.get(&installed.id).cloned();
            installed_skill(registry, installed, locale, update)
        })
        .collect();
    (skills, note)
}

/// Installed skill `id`, without asking the registry for updates.
fn just_installed(registry: &SkillRegistry, id: &str, locale: &str) -> Option<Skill> {
    let installed = registry
        .list_installed()
        .into_iter()
        .find(|installed| installed.id == id)?;
    Some(installed_skill(registry, installed, locale, None))
}

/// `installed` as the page lists it, with the registry's newer version
/// when there's an `update`.
fn installed_skill(
    registry: &SkillRegistry,
    installed: InstalledSkill,
    locale: &str,
    update: Option<String>,
) -> Skill {
    let manifest = registry.read_installed_manifest(&installed.id, locale);
    if let Err(error) = &manifest {
        warn!(%error, id = installed.id, "couldn't read an installed skill's manifest");
    }
    let manifest = manifest.ok();
    Skill {
        name: manifest
            .as_ref()
            .map_or_else(|| installed.id.clone(), |m| m.display_name.clone()),
        description: manifest
            .as_ref()
            .map(|m| m.description.clone())
            .unwrap_or_default(),
        update,
        version: installed.version,
        installed: true,
        missing: Vec::new(),
        languages: installed.languages.clone(),
        assistant: false,
        author: manifest.as_ref().and_then(|m| m.author.clone()),
        homepage: manifest.as_ref().and_then(|m| m.homepage.clone()),
        license: manifest.as_ref().and_then(|m| m.license.clone()),
        capabilities: manifest
            .as_ref()
            .map(|m| m.capabilities.clone())
            .unwrap_or_default(),
        body: manifest.map(|m: SkillManifest| m.body),
        id: installed.id,
    }
}

fn browse(
    registry: &SkillRegistry,
    locale: &str,
) -> Result<(Vec<Skill>, Option<String>), SkillRegistryError> {
    let skills = registry
        .browse_registry()?
        .into_iter()
        .map(|entry: BrowseEntry| {
            // What an installed one's page folds away; the rest fetch theirs
            // when their page opens.
            let body = entry
                .installed
                .then(|| registry.read_installed_manifest(&entry.id, locale).ok())
                .flatten()
                .map(|manifest| manifest.body);
            let (name, description) = match entry.localizations.get(locale) {
                Some(local) => (
                    local.display_name.clone().unwrap_or(entry.display_name),
                    local.description.clone(),
                ),
                None => (entry.display_name, entry.description),
            };
            Skill {
                version: entry.version,
                installed: entry.installed,
                update: None,
                missing: entry.missing_capabilities,
                languages: entry.languages,
                assistant: entry.skill_type == "assistant",
                author: entry.author,
                homepage: entry.homepage,
                license: entry.license,
                body,
                capabilities: entry.capabilities,
                name,
                description,
                id: entry.id,
            }
        })
        .collect();
    Ok((skills, None))
}

/// Whether `skill` answers a search for `query`: by its name or its id, as on
/// Android.
pub fn matches(skill: &Skill, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    skill.name.to_lowercase().contains(&query) || skill.id.to_lowercase().contains(&query)
}

/// Whether a skill listing `languages` speaks `language`. One that lists
/// none speaks any.
fn speaks(languages: &[String], language: &str) -> bool {
    languages.is_empty() || languages.iter().any(|l| l.eq_ignore_ascii_case(language))
}

/// Why a skill store call failed, in words for the user.
fn describe(error: &SkillRegistryError) -> String {
    match error {
        SkillRegistryError::Network { .. } => {
            gettext("Couldn't reach the skill registry. Check your connection.")
        }
        SkillRegistryError::BadStatus { .. } => {
            gettext("The skill registry isn't available right now. Try again later.")
        }
        SkillRegistryError::TooLarge { .. } => gettext("This skill is too large to install."),
        SkillRegistryError::Integrity { .. } => {
            gettext("This skill couldn't be verified, so it wasn't installed.")
        }
        SkillRegistryError::Registry { .. } => {
            gettext("Couldn't read the skill registry. Try again.")
        }
        SkillRegistryError::NotFound { .. } => gettext("The registry no longer has that skill."),
        SkillRegistryError::NotInstalled { .. } => gettext("That skill isn't installed."),
        SkillRegistryError::Manifest { .. } | SkillRegistryError::ManifestUnavailable { .. } => {
            gettext("Couldn't read the skill's description.")
        }
        SkillRegistryError::TrustKey { .. } => {
            gettext("Ari's signing key is damaged. Reinstall Ari.")
        }
        SkillRegistryError::Store { message } => {
            gettext("Couldn't change the installed skills: {}").replace("{}", message)
        }
        SkillRegistryError::UnsupportedEngine { .. } => {
            gettext("This skill needs a newer version of Ari.")
        }
    }
}

/// What a skill needs that this computer can't do, in words for the user.
pub fn needs(missing: &[String]) -> String {
    let names: Vec<String> = missing.iter().map(|name| capability(name)).collect();
    // Translators: {system} is Linux, Windows or macOS.
    gettext("Not available in Ari for {system}. Needs {capabilities}.")
        .replace("{system}", SYSTEM)
        .replace("{capabilities}", &names.join(", "))
}

/// Capability `name` in words for the user.
pub fn capability(name: &str) -> String {
    match name {
        "http" => gettext("the internet"),
        "location" => gettext("your location"),
        "notifications" => gettext("notifications"),
        "launch_app" => gettext("opening apps"),
        "clipboard" => gettext("the clipboard"),
        "tts" => gettext("speaking aloud"),
        "storage_kv" => gettext("storage"),
        "calendar" => gettext("your calendar"),
        "tasks" => gettext("your task lists"),
        "authorize" => gettext("signing in to an account"),
        "media_control" => gettext("media controls"),
        "media_services" => gettext("music services"),
        "critical_alert" => gettext("alerts that ring"),
        "alarm" => gettext("alarms"),
        "navigation" => gettext("directions"),
        "send_message" => gettext("sending messages"),
        "contacts" => gettext("your contacts"),
        "reply" => gettext("replying to messages"),
        other => other.to_string(),
    }
}

pub fn saving_failed(error: &str) -> String {
    gettext("Couldn't save this: {}").replace("{}", error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn langs(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn a_search_finds_a_skill_by_its_name_or_its_id() {
        let weather = Skill {
            id: "dev.heyari.weather".into(),
            name: "Meteo".into(),
            description: "Umbrellas".into(),
            version: "0.2.4".into(),
            installed: false,
            update: None,
            missing: Vec::new(),
            languages: Vec::new(),
            assistant: false,
            author: None,
            homepage: None,
            license: None,
            body: None,
            capabilities: Vec::new(),
        };
        for found in ["", "met", "METEO", " meteo ", "weather"] {
            assert!(matches(&weather, found), "{found:?}");
        }
        for missed in ["timer", "umbrella"] {
            assert!(!matches(&weather, missed), "{missed:?}");
        }
    }

    #[test]
    fn a_skill_speaks_a_language_it_lists() {
        assert!(speaks(&langs(&["en", "it"]), "it"));
        assert!(speaks(&langs(&["EN"]), "en"));
    }

    #[test]
    fn a_skill_does_not_speak_a_language_it_leaves_out() {
        assert!(!speaks(&langs(&["en"]), "it"));
    }

    #[test]
    fn a_skill_listing_no_languages_speaks_any() {
        assert!(speaks(&[], "it"));
    }
}
