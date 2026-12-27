//! The Skills page: the installed skills and the registry's, and a dialog per
//! skill to install, update or remove it and change its settings.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use ari_runtime::skills::{
    BrowseEntry, InstalledSkill, SkillManifest, SkillRegistry, SkillRegistryError,
};
use gettextrs::{gettext, ngettext};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::warn;

use crate::ari::Ari;
use crate::cider::{self, Cider};
use crate::fields::{self, Changed};
use crate::links::MAPS;
use crate::providers::language_name;
use crate::settings::SettingsHost;
use crate::{calendar_page, markdown, music, preferences, screenshots};

/// Whether Browse leaves out the skills already installed.
const HIDE_INSTALLED: &str = "hide-installed-skills";

/// One row of either list.
#[derive(Debug, Clone)]
struct Skill {
    id: String,
    name: String,
    description: String,
    /// The installed one's, or else the registry's.
    version: String,
    installed: bool,
    /// The registry's newer version, when there is one.
    update: Option<String>,
    /// What this computer can't provide for it, by capability name.
    missing: Vec<String>,
    /// The languages it speaks. None listed means any.
    languages: Vec<String>,
    /// An assistant rather than a skill.
    assistant: bool,
    author: Option<String>,
    homepage: Option<String>,
    license: Option<String>,
    /// The SKILL.md body, for an installed skill.
    body: Option<String>,
    /// What it asks of the computer, by capability name.
    capabilities: Vec<String>,
}

/// What to do once a change to the installed skills has worked.
type AfterChange = Box<dyn FnOnce(&Rc<SkillsPage>)>;

pub struct SkillsPage {
    pub root: gtk4::Box,
    ari: Rc<Ari>,
    toggles: adw::ToggleGroup,
    /// Narrows Browse: the search field, and Hide Installed beside it.
    narrow: gtk4::Box,
    search: gtk4::SearchEntry,
    /// The skills last fetched, before Browse is narrowed.
    fetched: RefCell<Vec<Skill>>,
    list: gtk4::ListBox,
    /// In place of an empty list: why, and what to do about it.
    empty: adw::StatusPage,
    /// Browse shows only assistants, as first run's Browse Assistants asks.
    assistants_only: Cell<bool>,
    /// Says Browse is showing only assistants, with a way to show all.
    filter: adw::Banner,
    /// Says how many installed skills can be updated, with Update All.
    updates: adw::Banner,
    /// The installed skills Update All updates: id and name.
    updatable: RefCell<Vec<(String, String)>>,
    /// Update All once the installed skills are listed, as the update
    /// notification's button asks.
    update_when_listed: Cell<bool>,
    status: gtk4::Label,
    spinner: adw::Spinner,
    toasts: adw::ToastOverlay,
    /// Bumped by each refresh, so a slow one that's been overtaken drops
    /// what it fetched.
    generation: RefCell<u64>,
    /// The skill to open once the registry's list is in.
    opening: RefCell<Option<String>>,
    /// Where the open skill's music services are switched, whose own
    /// settings show under their switch.
    music: RefCell<Option<MusicSlots>>,
}

impl SkillsPage {
    pub fn new(ari: &Rc<Ari>, toasts: &adw::ToastOverlay) -> Rc<Self> {
        let installed = adw::Toggle::builder()
            .label(gettext("Installed"))
            .name("installed")
            .build();
        let browse = adw::Toggle::builder()
            .label(gettext("Browse"))
            .name("browse")
            .build();
        let toggles = adw::ToggleGroup::builder()
            .halign(gtk4::Align::Center)
            .build();
        toggles.add(installed);
        toggles.add(browse);
        toggles.set_active_name(Some("installed"));

        let search = gtk4::SearchEntry::builder()
            .placeholder_text(gettext("Search Skills"))
            .hexpand(true)
            .build();
        search.update_property(&[gtk4::accessible::Property::Label(&gettext("Search Skills"))]);
        let hide_installed = gtk4::CheckButton::with_label(&gettext("Hide Installed"));
        ari.settings
            .bind(HIDE_INSTALLED, &hide_installed, "active")
            .build();
        let narrow = gtk4::Box::builder().spacing(12).visible(false).build();
        narrow.append(&search);
        narrow.append(&hide_installed);

        let status = gtk4::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .visible(false)
            .css_classes(["dim-label"])
            .build();
        let spinner = adw::Spinner::builder()
            .height_request(32)
            .visible(false)
            .build();
        let list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(["boxed-list"])
            .visible(false)
            .build();
        let empty_button = gtk4::Button::builder()
            .halign(gtk4::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        let empty = adw::StatusPage::builder()
            .vexpand(true)
            .visible(false)
            .child(&empty_button)
            .build();
        let column = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(18)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        column.append(&toggles);
        column.append(&narrow);
        column.append(&spinner);
        column.append(&status);
        column.append(&list);
        column.append(&empty);
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(720)
                    .child(&column)
                    .build(),
            )
            .build();
        let filter = adw::Banner::builder()
            .title(gettext("Showing assistants only"))
            .button_label(gettext("Show All"))
            .build();
        let updates = adw::Banner::builder()
            .button_label(gettext("Update All"))
            .build();
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.append(&filter);
        root.append(&updates);
        root.append(&scroller);

        let page = Rc::new(Self {
            root,
            ari: ari.clone(),
            toggles: toggles.clone(),
            narrow,
            search: search.clone(),
            fetched: RefCell::default(),
            list,
            empty,
            assistants_only: Cell::new(false),
            filter: filter.clone(),
            updates: updates.clone(),
            updatable: RefCell::default(),
            update_when_listed: Cell::new(false),
            status,
            spinner,
            toasts: toasts.clone(),
            generation: RefCell::new(0),
            opening: RefCell::default(),
            music: RefCell::default(),
        });
        toggles.connect_active_name_notify(glib::clone!(
            #[weak]
            page,
            move |_| page.refresh()
        ));
        search.connect_search_changed(glib::clone!(
            #[weak]
            page,
            move |_| page.show()
        ));
        hide_installed.connect_toggled(glib::clone!(
            #[weak]
            page,
            move |_| page.show()
        ));
        filter.connect_button_clicked(glib::clone!(
            #[weak]
            page,
            move |_| {
                page.assistants_only.set(false);
                page.show();
            }
        ));
        updates.connect_button_clicked(glib::clone!(
            #[weak]
            page,
            move |_| page.update_all()
        ));
        empty_button.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| {
                if page.browsing() {
                    page.refresh();
                } else {
                    page.toggles.set_active_name(Some("browse"));
                }
            }
        ));
        page
    }

    /// Show skill `id` from the registry, opened.
    pub fn show_skill(self: &Rc<Self>, id: &str) {
        *self.opening.borrow_mut() = Some(id.to_string());
        if self.browsing() {
            self.refresh();
        } else {
            self.toggles.set_active_name(Some("browse"));
        }
    }

    /// Show the installed skills.
    pub fn installed(self: &Rc<Self>) {
        if self.browsing() {
            self.toggles.set_active_name(Some("installed"));
        } else {
            self.refresh();
        }
    }

    /// Show the installed skills, then update every one with an update.
    pub fn update_all_once_listed(self: &Rc<Self>) {
        self.update_when_listed.set(true);
        self.installed();
    }

    /// Show the registry's skills.
    pub fn browse(self: &Rc<Self>) {
        self.search.set_text("");
        if self.browsing() {
            self.refresh();
        } else {
            self.toggles.set_active_name(Some("browse"));
        }
    }

    /// Show only the registry's assistants, until Show All.
    pub fn browse_assistants(self: &Rc<Self>) {
        self.assistants_only.set(true);
        self.search.set_text("");
        if self.browsing() {
            self.refresh();
        } else {
            self.toggles.set_active_name(Some("browse"));
        }
    }

    fn browsing(&self) -> bool {
        self.toggles.active_name().as_deref() == Some("browse")
    }

    /// Fetch the list on show again: the installed skills and their updates,
    /// or the registry's.
    pub fn refresh(self: &Rc<Self>) {
        let generation = {
            let mut generation = self.generation.borrow_mut();
            *generation += 1;
            *generation
        };
        self.narrow.set_visible(self.browsing());
        self.spinner.set_visible(true);
        self.status.set_visible(false);
        self.empty.set_visible(false);
        let registry = self.ari.engine.skills.clone();
        let locale = self.ari.engine.language();
        let browsing = self.browsing();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                let fetched = gio::spawn_blocking(move || {
                    if browsing {
                        browse(&registry, &locale)
                    } else {
                        installed(&registry, &locale)
                    }
                })
                .await;
                if *page.generation.borrow() != generation {
                    return;
                }
                page.spinner.set_visible(false);
                match fetched {
                    Ok(Ok((skills, note))) => {
                        page.fetched.replace(skills);
                        page.show();
                        page.show_status(note);
                        if !page.browsing() && page.update_when_listed.take() {
                            page.update_all();
                        }
                        let opening = page.opening.take().and_then(|id| {
                            page.fetched.borrow().iter().find(|s| s.id == id).cloned()
                        });
                        if let Some(skill) = opening {
                            page.open(&skill);
                        }
                    }
                    Ok(Err(error)) => page.show_unavailable(&error),
                    Err(_) => warn!("fetching the skills panicked"),
                }
            }
        ));
    }

    fn show_unavailable(self: &Rc<Self>, error: &SkillRegistryError) {
        self.fetched.borrow_mut().clear();
        self.show();
        self.narrow.set_visible(false);
        self.empty.set_icon_name(Some("network-offline-symbolic"));
        self.empty.set_title(&gettext("Registry Unavailable"));
        self.empty.set_description(Some(&describe(error)));
    }

    fn show_status(&self, note: Option<String>) {
        self.status.set_visible(note.is_some());
        self.status.set_label(note.as_deref().unwrap_or_default());
    }

    /// Draw the skills last fetched, narrowed as Browse asks.
    fn show(self: &Rc<Self>) {
        let skills = self.fetched.borrow();
        let only = self.browsing() && self.assistants_only.get();
        self.filter.set_revealed(only);
        let updatable: Vec<(String, String)> = skills
            .iter()
            .filter(|s| !self.browsing() && s.installed && s.update.is_some())
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
        let count = updatable.len();
        self.updates.set_title(
            &ngettext(
                "{} skill can be updated.",
                "{} skills can be updated.",
                count as u32,
            )
            .replace("{}", &count.to_string()),
        );
        self.updates.set_revealed(count > 0);
        *self.updatable.borrow_mut() = updatable;
        let query = self.search.text();
        let mut skills: Vec<&Skill> = skills
            .iter()
            .filter(|s| !only || s.assistant)
            .filter(|s| !self.browsing() || matches(s, &query))
            .collect();
        // Told apart from no match, which would have the user look for a typo.
        let mut all_installed = false;
        if self.browsing() && self.ari.settings.boolean(HIDE_INSTALLED) && !skills.is_empty() {
            skills.retain(|s| !s.installed);
            all_installed = skills.is_empty();
        }
        self.list.remove_all();
        self.list.set_visible(!skills.is_empty());
        for skill in &skills {
            self.list.append(&self.row(skill));
        }
        self.empty.set_visible(skills.is_empty());
        let (icon, title, description, action) = if !self.browsing() {
            (
                "view-grid-symbolic",
                gettext("No Skills Installed"),
                gettext("Skills teach Ari new things, such as timers, the weather and music."),
                Some(gettext("Browse Skills")),
            )
        } else if all_installed {
            (
                "object-select-symbolic",
                gettext("Nothing Left to Install"),
                gettext("Every skill that matches is already installed."),
                None,
            )
        } else if !query.is_empty() {
            (
                "edit-find-symbolic",
                gettext("No Skills Found"),
                gettext("No skills match your search."),
                None,
            )
        } else {
            (
                "view-grid-symbolic",
                gettext("No Skills Yet"),
                gettext("The registry has none to offer."),
                Some(gettext("Try Again")),
            )
        };
        self.empty.set_icon_name(Some(icon));
        self.empty.set_title(&title);
        self.empty.set_description(Some(&description));
        if let Some(button) = self.empty.child().and_downcast::<gtk4::Button>() {
            button.set_visible(action.is_some());
            button.set_label(&action.unwrap_or_default());
        }
    }

    fn row(self: &Rc<Self>, skill: &Skill) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(&skill.name)
            .subtitle(&skill.description)
            .use_markup(false)
            .activatable(true)
            .build();
        row.add_prefix(
            &adw::Avatar::builder()
                .size(36)
                .text(&skill.name)
                .show_initials(true)
                .build(),
        );
        if !skill.missing.is_empty() {
            row.set_subtitle(&needs(&skill.missing));
            row.set_activatable(false);
            row.add_css_class("dim-label");
            return row;
        }
        let suffix: gtk4::Widget = match (skill.installed, &skill.update) {
            (true, Some(_)) => {
                let button = gtk4::Button::builder()
                    .label(gettext("Update"))
                    .valign(gtk4::Align::Center)
                    .build();
                let (id, name) = (skill.id.clone(), skill.name.clone());
                button.connect_clicked(glib::clone!(
                    #[weak(rename_to = page)]
                    self,
                    move |button| page.update(&id, &name, button)
                ));
                button.upcast()
            }
            (true, None) => gtk4::Label::builder()
                .label(if self.browsing() {
                    gettext("Installed")
                } else {
                    skill.version.clone()
                })
                .css_classes(["dim-label"])
                .build()
                .upcast(),
            (false, _) => {
                let button = gtk4::Button::builder()
                    .label(gettext("Install"))
                    .valign(gtk4::Align::Center)
                    .css_classes(["suggested-action"])
                    .build();
                let skill = skill.clone();
                button.connect_clicked(glib::clone!(
                    #[weak(rename_to = page)]
                    self,
                    move |button| page.install(&skill, button)
                ));
                button.upcast()
            }
        };
        row.add_suffix(&suffix);
        let skill = skill.clone();
        row.connect_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| {
                page.open(&skill);
            }
        ));
        row
    }

    fn toast(&self, message: &str) {
        self.toasts.add_toast(adw::Toast::new(message));
    }

    /// Run `call` on the registry off the main loop, then load the installed
    /// skills into the engine again and redraw. `done` says what happened;
    /// `then` runs after, when it worked.
    fn change(
        self: &Rc<Self>,
        call: impl FnOnce(&SkillRegistry) -> Result<(), SkillRegistryError> + Send + 'static,
        done: String,
        busy: &gtk4::Widget,
        then: Option<AfterChange>,
    ) {
        busy.set_sensitive(false);
        let registry = self.ari.engine.skills.clone();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[weak]
            busy,
            async move {
                let result = gio::spawn_blocking(move || call(&registry)).await;
                busy.set_sensitive(true);
                match result {
                    Ok(Ok(())) => {
                        if page.ari.engine.reload_skills().await.is_err() {
                            warn!("loading the installed skills panicked");
                        }
                        page.toast(&done);
                        page.refresh();
                        if let Some(then) = then {
                            then(&page);
                        }
                    }
                    Ok(Err(error)) => page.toast(&describe(&error)),
                    Err(_) => warn!("a skill store call panicked"),
                }
            }
        ));
    }

    /// Install `skill`, asking first when it doesn't speak Ari's language.
    fn install(self: &Rc<Self>, skill: &Skill, button: &impl IsA<gtk4::Widget>) {
        let language = self.ari.engine.language();
        if speaks(&skill.languages, &language) {
            self.start_install(skill, button.upcast_ref());
            return;
        }
        let languages: Vec<String> = skill.languages.iter().map(|l| language_name(l)).collect();
        let confirm = adw::AlertDialog::builder()
            .heading(gettext("Language Not Supported"))
            .body(
                gettext("{skill} isn't available in {language}. It speaks {languages}, and answers in that. Install it anyway?")
                    .replace("{skill}", &skill.name)
                    .replace("{language}", &language_name(&language))
                    .replace("{languages}", &languages.join(", ")),
            )
            .close_response("cancel")
            .default_response("install")
            .build();
        confirm.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("install", &gettext("Install Anyway")),
        ]);
        confirm.set_response_appearance("install", adw::ResponseAppearance::Suggested);
        let skill = skill.clone();
        let busy = button.clone().upcast::<gtk4::Widget>();
        confirm.connect_response(
            None,
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |_, response| {
                    if response == "install" {
                        page.start_install(&skill, &busy);
                    }
                }
            ),
        );
        confirm.present(Some(&self.root));
    }

    fn start_install(self: &Rc<Self>, skill: &Skill, busy: &gtk4::Widget) {
        let id = skill.id.clone();
        let done = gettext("{} installed").replace("{}", &skill.name);
        let (installed_id, name, assistant) =
            (skill.id.clone(), skill.name.clone(), skill.assistant);
        let then: AfterChange =
            Box::new(move |page: &Rc<Self>| page.set_up(installed_id, name, assistant));
        self.change(
            move |registry| registry.install_skill_by_id(&id).map(|_| ()),
            done,
            busy,
            Some(then),
        );
    }

    /// A newly installed skill: its settings open when it can't work until
    /// they're filled in. An assistant is offered the job afterwards, once
    /// it has what it needs.
    fn set_up(self: &Rc<Self>, id: String, name: String, assistant: bool) {
        let registry = self.ari.engine.skills.clone();
        let locale = self.ari.engine.language();
        let lookup = id.clone();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                let unset = gio::spawn_blocking(move || {
                    registry
                        .needs_setup(&lookup)
                        .then(|| just_installed(&registry, &lookup, &locale))
                        .flatten()
                })
                .await
                .ok()
                .flatten();
                let Some(skill) = unset else {
                    if assistant {
                        page.offer_assistant(&id, &name);
                    }
                    return;
                };
                let dialog = page.open(&skill);
                if !assistant {
                    return;
                }
                let offer = Cell::new(Some((id, name)));
                dialog.connect_closed(glib::clone!(
                    #[weak]
                    page,
                    move |_| {
                        if let Some((id, name)) = offer.take() {
                            page.offer_when_set_up(id, name);
                        }
                    }
                ));
            }
        ));
    }

    /// Offer assistant `id` the job, if its settings now have what it needs.
    fn offer_when_set_up(self: &Rc<Self>, id: String, name: String) {
        let registry = self.ari.engine.skills.clone();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                let lookup = id.clone();
                let unset = gio::spawn_blocking(move || registry.needs_setup(&lookup))
                    .await
                    .unwrap_or(true);
                if !unset {
                    page.offer_assistant(&id, &name);
                }
            }
        ));
    }

    /// A newly installed assistant, when none answers yet: offer it the job.
    fn offer_assistant(self: &Rc<Self>, id: &str, name: &str) {
        let settings = &self.ari.settings;
        let listed = self
            .ari
            .engine
            .assistants
            .list_assistants()
            .iter()
            .any(|a| a.id == id && a.provider == "api");
        if !settings.string("assistant").is_empty() || !listed {
            return;
        }
        let offer = adw::AlertDialog::builder()
            .heading(gettext("Use {} as Your Assistant?").replace("{}", name))
            .body(
                gettext(
                    "{} can answer whatever no skill does. You can change this in Settings, under Assistant.",
                )
                .replace("{}", name),
            )
            .close_response("later")
            .default_response("use")
            .build();
        offer.add_responses(&[
            ("later", &gettext("Not Now")),
            ("use", &gettext("Use {}").replace("{}", name)),
        ]);
        offer.set_response_appearance("use", adw::ResponseAppearance::Suggested);
        let id = id.to_string();
        offer.connect_response(
            None,
            glib::clone!(
                #[weak]
                settings,
                move |_, response| {
                    if response == "use" {
                        let _ = settings.set_string("assistant", &id);
                    }
                }
            ),
        );
        offer.present(Some(&self.root));
    }

    fn update(self: &Rc<Self>, id: &str, name: &str, button: &impl IsA<gtk4::Widget>) {
        let id = id.to_string();
        let done = gettext("{} updated").replace("{}", name);
        self.change(
            move |registry| registry.install_skill_update(&id).map(|_| ()),
            done,
            button.upcast_ref(),
            None,
        );
    }

    /// Update every installed skill that has an update, one at a time,
    /// saying which is under way. One that fails doesn't stop the rest; the
    /// first failure is what's reported.
    fn update_all(self: &Rc<Self>) {
        let skills = self.updatable.borrow().clone();
        if skills.is_empty() {
            return;
        }
        let registry = self.ari.engine.skills.clone();
        let total = skills.len();
        // Worded out here: xgettext doesn't look inside glib::clone!.
        let progress = gettext("Updating {skill} ({done} of {total})…");
        let finished = ngettext("{} skill updated", "{} skills updated", total as u32)
            .replace("{}", &total.to_string());
        let button = gettext("Update All");
        self.updates.set_button_label(None);
        self.list.set_sensitive(false);
        self.spinner.set_visible(true);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            async move {
                let mut failure = None;
                for (done, (id, name)) in skills.into_iter().enumerate() {
                    page.updates.set_title(
                        &progress
                            .replace("{skill}", &name)
                            .replace("{done}", &(done + 1).to_string())
                            .replace("{total}", &total.to_string()),
                    );
                    let registry = registry.clone();
                    match gio::spawn_blocking(move || registry.install_skill_update(&id)).await {
                        Ok(Ok(_)) => {}
                        Ok(Err(error)) => {
                            failure.get_or_insert(error);
                        }
                        Err(_) => warn!(skill = name, "updating a skill panicked"),
                    }
                }
                if page.ari.engine.reload_skills().await.is_err() {
                    warn!("loading the installed skills panicked");
                }
                page.updates.set_button_label(Some(&button));
                page.list.set_sensitive(true);
                page.toast(&failure.map_or(finished, |error| describe(&error)));
                page.refresh();
            }
        ));
    }

    fn remove(self: &Rc<Self>, skill: &Skill, dialog: &adw::PreferencesDialog) {
        let confirm = adw::AlertDialog::builder()
            .heading(gettext("Remove {}?").replace("{}", &skill.name))
            .body(gettext("Its settings and anything it stored go with it."))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        confirm.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("remove", &gettext("Remove")),
        ]);
        confirm.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        let id = skill.id.clone();
        let done = gettext("{} removed").replace("{}", &skill.name);
        confirm.connect_response(
            None,
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                #[weak]
                dialog,
                move |_, response| {
                    if response != "remove" {
                        return;
                    }
                    dialog.close();
                    let id = id.clone();
                    page.change(
                        move |registry| registry.uninstall_skill_by_id(&id),
                        done.clone(),
                        page.list.upcast_ref(),
                        None,
                    );
                }
            ),
        );
        confirm.present(Some(dialog));
    }

    /// The skill's own dialog. An installed one opens on its settings, then
    /// what this computer supplies for it, with what it is folded away below,
    /// then the buttons to update or remove it. One in the registry shows
    /// what it is, with the button to install it above the longer part.
    fn open(self: &Rc<Self>, skill: &Skill) -> adw::PreferencesDialog {
        let dialog = adw::PreferencesDialog::builder()
            .title(&skill.name)
            .content_width(560)
            // Its text and pictures arrive or unfold once it's open, so it
            // can't take its height from what's in it.
            .content_height(760)
            .build();
        let page = adw::PreferencesPage::new();
        let actions = adw::PreferencesGroup::new();

        if skill.installed {
            let settings = gtk4::ListBox::builder()
                .selection_mode(gtk4::SelectionMode::None)
                .css_classes(["boxed-list"])
                .build();
            let group = adw::PreferencesGroup::builder()
                .title(gettext("Settings"))
                .visible(false)
                .build();
            group.add(&settings);
            page.add(&group);
            // Shown once its settings are in: the dialog takes its height from
            // what's in it when it opens.
            let present: Box<dyn FnOnce()> = Box::new(glib::clone!(
                #[weak(rename_to = page)]
                self,
                #[strong]
                dialog,
                move || dialog.present(page.root.root().as_ref())
            ));
            self.fill_settings(&group, &settings, &skill.id, &dialog, Some(present));
            if let Some(computer) = self.computer_group(skill, &dialog, &group, &settings) {
                page.add(&computer);
            }

            let about = adw::ExpanderRow::builder()
                .title(gettext("About This Skill"))
                .build();
            about.add_row(&self.description_row(skill));
            for row in fact_rows(skill) {
                about.add_row(&row);
            }
            let group = adw::PreferencesGroup::new();
            group.add(&about);
            page.add(&group);
            page.add(&actions);
        } else {
            let intro = adw::PreferencesGroup::builder()
                .description(&skill.description)
                .build();
            intro.add(&screenshots::strip(
                &self.ari.engine.skills,
                &skill.id,
                &skill.name,
            ));
            page.add(&intro);
            page.add(&actions);
            let info = adw::PreferencesGroup::new();
            for row in fact_rows(skill) {
                info.add(&row);
            }
            page.add(&info);
            page.add(&self.preview_group(&skill.id, &dialog));
        }

        let buttons = gtk4::Box::builder()
            .spacing(12)
            .halign(gtk4::Align::Center)
            .build();
        if !skill.installed {
            let install = gtk4::Button::builder()
                .label(gettext("Install"))
                .css_classes(["pill", "suggested-action"])
                .build();
            let skill = skill.clone();
            install.connect_clicked(glib::clone!(
                #[weak(rename_to = page)]
                self,
                #[weak]
                dialog,
                move |button| {
                    dialog.close();
                    page.install(&skill, button);
                }
            ));
            buttons.append(&install);
        } else {
            if skill.update.is_some() {
                let update = gtk4::Button::builder()
                    .label(gettext("Update"))
                    .css_classes(["pill", "suggested-action"])
                    .build();
                let (id, name) = (skill.id.clone(), skill.name.clone());
                update.connect_clicked(glib::clone!(
                    #[weak(rename_to = page)]
                    self,
                    #[weak]
                    dialog,
                    move |button| {
                        page.update(&id, &name, button);
                        dialog.close();
                    }
                ));
                buttons.append(&update);
            }
            let remove = gtk4::Button::builder()
                .label(gettext("Remove"))
                .css_classes(["pill", "destructive-action"])
                .build();
            let skill = skill.clone();
            remove.connect_clicked(glib::clone!(
                #[weak(rename_to = page)]
                self,
                #[weak]
                dialog,
                move |_| page.remove(&skill, &dialog)
            ));
            buttons.append(&remove);
        }
        actions.add(&buttons);

        dialog.add(&page);
        if !skill.installed {
            dialog.present(self.root.root().as_ref());
        }
        dialog
    }

    /// The registry's copy of a skill's SKILL.md, for one that isn't
    /// installed. Hidden when it can't be had.
    fn preview_group(&self, id: &str, dialog: &adw::PreferencesDialog) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(gettext("About This Skill"))
            .build();
        let spinner = adw::Spinner::builder().height_request(32).build();
        group.add(&spinner);
        let registry = self.ari.engine.skills.clone();
        let id = id.to_string();
        glib::spawn_future_local(glib::clone!(
            #[weak]
            group,
            #[weak]
            dialog,
            async move {
                let preview =
                    gio::spawn_blocking(move || registry.fetch_manifest_preview(&id)).await;
                group.remove(&spinner);
                let body = match preview {
                    Ok(Ok(manifest)) => manifest.body,
                    // An older entry that never had one.
                    Ok(Err(SkillRegistryError::ManifestUnavailable { .. })) => String::new(),
                    Ok(Err(error)) => {
                        dialog.add_toast(adw::Toast::new(&describe(&error)));
                        String::new()
                    }
                    Err(_) => {
                        warn!("fetching a skill's preview panicked");
                        String::new()
                    }
                };
                group.set_visible(!body.trim().is_empty());
                group.add(&markdown::widget(&body, 60));
            }
        ));
        group
    }

    /// What the skill says it is, its screenshots and its SKILL.md, for the
    /// folded About.
    fn description_row(&self, skill: &Skill) -> gtk4::ListBoxRow {
        let column = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        column.append(
            &gtk4::Label::builder()
                .label(&skill.description)
                .wrap(true)
                .xalign(0.0)
                .build(),
        );
        column.append(&screenshots::strip(
            &self.ari.engine.skills,
            &skill.id,
            &skill.name,
        ));
        if let Some(body) = skill.body.as_deref().filter(|b| !b.trim().is_empty()) {
            column.append(&markdown::widget(body, 60));
        }
        gtk4::ListBoxRow::builder()
            .activatable(false)
            .selectable(false)
            .child(&column)
            .build()
    }

    /// What this computer supplies for the skill, where Android has a setting
    /// of its own: the calendar account for a skill that keeps calendars or
    /// tasks, the map for one that navigates. None when it needs neither.
    /// `settings` and `list` are the skill's own, drawn again when the
    /// account changes, since its calendars and task lists come from it.
    fn computer_group(
        self: &Rc<Self>,
        skill: &Skill,
        dialog: &adw::PreferencesDialog,
        settings: &adw::PreferencesGroup,
        list: &gtk4::ListBox,
    ) -> Option<adw::PreferencesGroup> {
        let uses = |name: &str| skill.capabilities.iter().any(|c| c == name);
        let group = adw::PreferencesGroup::builder()
            .title(gettext("On This Computer"))
            .build();
        let mut any = false;
        if uses("calendar") || uses("tasks") {
            group.add(&self.account_row(&skill.id, dialog, settings, list));
            any = true;
        }
        if uses("navigation") {
            let map = preferences::choice_combo(&self.ari.settings, "maps", &gettext("Map"), &MAPS);
            map.set_subtitle(&gettext(
                "Routes open on this map, and so do places when no app on this computer shows them.",
            ));
            group.add(&map);
            any = true;
        }
        if uses("media_services") {
            self.music_rows(&group, &skill.id, dialog, settings, list);
            any = true;
        }
        any.then_some(group)
    }

    /// A switch for each music service in `group`, with Cider's access key
    /// under Apple Music's while Cider is installed and Apple Music is on.
    /// Turning one on or off draws the skill's settings again: the services
    /// the default can be, and Spotify's fields, follow the switches.
    fn music_rows(
        self: &Rc<Self>,
        group: &adw::PreferencesGroup,
        id: &str,
        dialog: &adw::PreferencesDialog,
        settings: &adw::PreferencesGroup,
        list: &gtk4::ListBox,
    ) {
        let about = gettext(
            "Switch on the music services you use. One without an app on this computer opens in your browser.",
        );
        let with_cider = gettext(
            "Switch on the music services you use. One without an app on this computer opens in your browser. Apple Music plays through Cider: in Cider, make an access key under Settings, Connectivity, Manage External Application Access to Cider, and paste it below.",
        );
        group.set_description(Some(&about));
        // A list of its own, so a service's settings can go under its switch.
        let services = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        group.add(&services);
        let key = cider_key_row(&self.ari, dialog);
        key.set_visible(false);
        let rows: Vec<(&'static str, adw::SwitchRow)> = music::SERVICES
            .iter()
            .map(|service| {
                let row = adw::SwitchRow::builder()
                    .title(service.name)
                    // Until the portal says which apps are here.
                    .sensitive(false)
                    .build();
                (service.id, row)
            })
            .collect();
        for (service, row) in &rows {
            services.append(row);
            if *service == "apple_music" {
                services.append(&key);
            }
        }
        self.music.replace(Some(MusicSlots {
            skill: id.to_string(),
            list: services.downgrade(),
            switches: rows
                .iter()
                .map(|(service, row)| (service.to_string(), row.downgrade()))
                .collect(),
            placed: Vec::new(),
        }));
        let place = MusicPlace {
            id: id.to_string(),
            dialog: dialog.downgrade(),
            settings: settings.downgrade(),
            list: list.downgrade(),
            key: key.downgrade(),
        };
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[weak]
            group,
            async move {
                let apps = music::apps_here().await;
                let has_cider = apps.contains("apple_music");
                if has_cider {
                    group.set_description(Some(&with_cider));
                }
                for (service, row) in rows {
                    let on = page.ari.engine.music.is_on(service, apps.contains(service));
                    row.set_active(on);
                    row.set_sensitive(true);
                    page.connect_music_switch(service, &row, has_cider, place.clone());
                }
            }
        ));
    }

    fn connect_music_switch(
        self: &Rc<Self>,
        service: &'static str,
        row: &adw::SwitchRow,
        has_cider: bool,
        place: MusicPlace,
    ) {
        place.show_key(has_cider, service, row.is_active());
        row.connect_active_notify(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| {
                page.choose_music(service, row.is_active());
                place.show_key(has_cider, service, row.is_active());
                place.redraw(&page);
            }
        ));
    }

    /// Take out the music services' settings placed under their switches,
    /// before they're drawn again.
    fn unplace_music(&self, skill: &str) {
        let mut music = self.music.borrow_mut();
        let Some(slots) = music.as_mut().filter(|slots| slots.skill == skill) else {
            return;
        };
        let placed = std::mem::take(&mut slots.placed);
        if let Some(list) = slots.list.upgrade() {
            for (_, row) in placed {
                list.remove(&row);
            }
        }
    }

    /// Put `row`, a setting of `service`, under that service's switch. The
    /// row back when it has no place there.
    fn place_music(
        &self,
        skill: &str,
        service: Option<&str>,
        row: gtk4::Widget,
    ) -> Option<gtk4::Widget> {
        let mut music = self.music.borrow_mut();
        let Some(slots) = music.as_mut().filter(|slots| slots.skill == skill) else {
            return Some(row);
        };
        let Some(service) = service else {
            return Some(row);
        };
        let switch = slots
            .switches
            .get(service)
            .and_then(|switch| switch.upgrade());
        let (Some(list), Some(switch)) = (slots.list.upgrade(), switch) else {
            return Some(row);
        };
        // After the switch and whatever of its own is under it already.
        let after = slots
            .placed
            .iter()
            .filter(|(of, _)| of == service)
            .filter_map(|(_, placed)| placed.downcast_ref::<gtk4::ListBoxRow>())
            .map(|placed| placed.index())
            .fold(switch.index(), i32::max);
        list.insert(&row, after + 1);
        slots.placed.push((service.to_string(), row));
        None
    }

    /// Keep `service` switched on or off, for this run and the next.
    fn choose_music(&self, service: &str, on: bool) {
        let mut chosen: HashMap<String, bool> = self.ari.settings.get("music-services");
        chosen.insert(service.to_string(), on);
        if let Err(error) = self.ari.settings.set("music-services", chosen.to_variant()) {
            warn!(%error, service, "couldn't keep a music service switched");
        }
        self.ari.engine.music.choose(service, on);
    }

    /// The calendar account, opening Settings' page for it in place.
    fn account_row(
        self: &Rc<Self>,
        id: &str,
        dialog: &adw::PreferencesDialog,
        settings: &adw::PreferencesGroup,
        list: &gtk4::ListBox,
    ) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(gettext("Calendar Account"))
            .activatable(true)
            .build();
        row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
        show_account(&row, &self.ari);
        let title = gettext("Calendar & Tasks");
        let id = id.to_string();
        row.connect_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[weak]
            dialog,
            #[weak]
            settings,
            #[weak]
            list,
            #[strong]
            id,
            move |row| {
                let view = adw::ToolbarView::new();
                view.add_top_bar(&adw::HeaderBar::new());
                view.set_content(Some(&calendar_page::page(
                    &page.ari,
                    &SettingsHost::dialog(&dialog),
                )));
                let account = adw::NavigationPage::builder()
                    .title(&title)
                    .child(&view)
                    .build();
                account.connect_hidden(glib::clone!(
                    #[weak]
                    page,
                    #[weak]
                    row,
                    #[weak]
                    dialog,
                    #[weak]
                    settings,
                    #[weak]
                    list,
                    #[strong]
                    id,
                    move |_| {
                        show_account(&row, &page.ari);
                        page.fill_settings(&settings, &list, &id, &dialog, None);
                    }
                ));
                dialog.push_subpage(&account);
            }
        ));
        row
    }

    /// The installed skill's settings in `list`, drawn again after each
    /// change. `group` shows only when there are some. `then` runs once
    /// they're in, or once they can't be.
    fn fill_settings(
        self: &Rc<Self>,
        group: &adw::PreferencesGroup,
        list: &gtk4::ListBox,
        id: &str,
        dialog: &adw::PreferencesDialog,
        then: Option<Box<dyn FnOnce()>>,
    ) {
        let registry = self.ari.engine.skills.clone();
        let (id, locale) = (id.to_string(), self.ari.engine.language());
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[weak]
            group,
            #[weak]
            list,
            #[weak]
            dialog,
            async move {
                let lookup = id.clone();
                let fields =
                    gio::spawn_blocking(move || registry.get_skill_settings(&lookup, &locale))
                        .await;
                let fields = match fields {
                    Ok(Ok(fields)) => fields,
                    Ok(Err(error)) => {
                        dialog.add_toast(adw::Toast::new(&describe(&error)));
                        if let Some(then) = then {
                            then();
                        }
                        return;
                    }
                    Err(_) => {
                        if let Some(then) = then {
                            then();
                        }
                        return;
                    }
                };
                list.remove_all();
                let changed = Rc::new(Changed {
                    failed: Box::new(glib::clone!(
                        #[weak]
                        dialog,
                        move |error| {
                            dialog.add_toast(adw::Toast::new(&saving_failed(&error)));
                        }
                    )),
                    said: Box::new(glib::clone!(
                        #[weak]
                        dialog,
                        move |message| dialog.add_toast(adw::Toast::new(&message))
                    )),
                    saved: Box::new(glib::clone!(
                        #[weak]
                        page,
                        #[weak]
                        group,
                        #[weak]
                        list,
                        #[weak]
                        dialog,
                        #[strong]
                        id,
                        move || page.fill_settings(&group, &list, &id, &dialog, None)
                    )),
                });
                page.unplace_music(&id);
                let mut shown = 0;
                for (service, row) in fields::placed_rows(&page.ari, &id, &fields, changed) {
                    if let Some(row) = page.place_music(&id, service.as_deref(), row) {
                        list.append(&row);
                        shown += 1;
                    }
                }
                group.set_visible(shown > 0);
                if let Some(then) = then {
                    then();
                }
            }
        ));
    }
}

/// Who the calendar account is, or that there isn't one.
fn show_account(row: &adw::ActionRow, ari: &Ari) {
    let subtitle = match ari.engine.calendar.account() {
        Some((server, username)) => {
            let host = glib::Uri::parse(&server, glib::UriFlags::NONE)
                .ok()
                .and_then(|uri| uri.host())
                .map_or(server, |host| host.to_string());
            gettext("{username} on {server}")
                .replace("{username}", &username)
                .replace("{server}", &host)
        }
        None => gettext("Not set up"),
    };
    row.set_subtitle(&subtitle);
}

/// The skill's version, author, licence, languages, what it uses and its
/// website, those it has.
fn fact_rows(skill: &Skill) -> Vec<adw::ActionRow> {
    let languages: Vec<String> = skill.languages.iter().map(|l| language_name(l)).collect();
    let uses: Vec<String> = skill.capabilities.iter().map(|c| capability(c)).collect();
    let listed = |items: Vec<String>| (!items.is_empty()).then(|| items.join(", "));
    let facts = [
        (gettext("Version"), Some(skill.version.clone())),
        (gettext("Author"), skill.author.clone()),
        (gettext("Licence"), skill.license.clone()),
        (gettext("Languages"), listed(languages)),
        (
            gettext("Uses"),
            listed(uses).or_else(|| Some(gettext("Nothing on this computer"))),
        ),
    ];
    let mut rows: Vec<adw::ActionRow> = facts
        .into_iter()
        .filter_map(|(title, value)| {
            Some(
                adw::ActionRow::builder()
                    .title(title)
                    .subtitle(value?)
                    .subtitle_selectable(true)
                    .css_classes(["property"])
                    .build(),
            )
        })
        .collect();
    if let Some(homepage) = &skill.homepage {
        let row = adw::ActionRow::builder()
            .title(gettext("Website"))
            .subtitle(homepage)
            .activatable(true)
            .css_classes(["property"])
            .build();
        row.add_suffix(&gtk4::Image::from_icon_name("adw-external-link-symbolic"));
        let homepage = homepage.clone();
        row.connect_activated(move |row| {
            gtk4::UriLauncher::new(&homepage).launch(
                row.root().and_downcast_ref::<gtk4::Window>(),
                gio::Cancellable::NONE,
                |result| {
                    if let Err(error) = result {
                        warn!(%error, "couldn't open the skill's website");
                    }
                },
            );
        });
        rows.push(row);
    }
    // To the people who make Ari: Play's rule for AI content, kept on every
    // Ari.
    let report = adw::ActionRow::builder()
        .title(if skill.assistant {
            gettext("Report This Assistant")
        } else {
            gettext("Report This Skill")
        })
        .activatable(true)
        .build();
    report.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
    let (name, id) = (skill.name.clone(), skill.id.clone());
    report.connect_activated(move |row| {
        crate::content_report::open(
            row,
            ari_voice::content_report::ReportKind::Skill,
            format!("{name} ({id})"),
            None,
            Some(id.clone()),
        );
    });
    rows.push(report);
    rows
}

/// The music services' switches on the open skill's page, and the settings
/// of theirs placed under them.
struct MusicSlots {
    skill: String,
    list: glib::WeakRef<gtk4::ListBox>,
    switches: HashMap<String, glib::WeakRef<adw::SwitchRow>>,
    /// Each placed row, by the service it's under.
    placed: Vec<(String, gtk4::Widget)>,
}

/// Where a music switch's change shows: the skill's settings, drawn again,
/// and Cider's access key. Weak, as the switches live in the same dialog.
#[derive(Clone)]
struct MusicPlace {
    id: String,
    dialog: glib::WeakRef<adw::PreferencesDialog>,
    settings: glib::WeakRef<adw::PreferencesGroup>,
    list: glib::WeakRef<gtk4::ListBox>,
    key: glib::WeakRef<adw::PasswordEntryRow>,
}

impl MusicPlace {
    /// Show Cider's key while Apple Music, `service`, is on and Cider is
    /// installed.
    fn show_key(&self, has_cider: bool, service: &str, on: bool) {
        if service == "apple_music"
            && let Some(key) = self.key.upgrade()
        {
            key.set_visible(has_cider && on);
        }
    }

    fn redraw(&self, page: &Rc<SkillsPage>) {
        if let (Some(dialog), Some(settings), Some(list)) = (
            self.dialog.upgrade(),
            self.settings.upgrade(),
            self.list.upgrade(),
        ) {
            page.fill_settings(&settings, &list, &self.id, &dialog, None);
        }
    }
}

/// Cider's access key, for Apple Music. Checked with Cider when it's
/// applied, and kept in the keyring.
fn cider_key_row(ari: &Rc<Ari>, dialog: &adw::PreferencesDialog) -> adw::PasswordEntryRow {
    let row = adw::PasswordEntryRow::builder()
        .title(gettext("Cider Access Key"))
        .show_apply_button(true)
        .build();
    let (skill, key) = cider::KEY;
    let saved = ari.engine.settings.get(skill, key);
    fields::saved_secret(&row, saved.is_some_and(|key| !key.is_empty()));
    row.connect_apply(glib::clone!(
        #[weak]
        ari,
        #[weak]
        dialog,
        move |row| apply_cider_key(&ari, &dialog, row)
    ));
    row
}

/// Keep the key typed in `row`, then say whether Cider takes it.
fn apply_cider_key(ari: &Rc<Ari>, dialog: &adw::PreferencesDialog, row: &adw::PasswordEntryRow) {
    let typed = row.text().trim().to_string();
    // An empty field keeps the saved key.
    if typed.is_empty() {
        return;
    }
    let (ari, dialog) = (ari.clone(), dialog.clone());
    glib::spawn_future_local(async move {
        let (skill, key) = cider::KEY;
        if let Err(error) = ari.engine.settings.set(skill, key, &typed, true).await {
            dialog.add_toast(adw::Toast::new(&saving_failed(&error)));
            return;
        }
        let checked = gio::spawn_blocking(move || Cider::new(Some(typed))?.check())
            .await
            .unwrap_or_else(|_| Err(cider::Error::Failed("the check panicked".to_string())));
        let said = match checked {
            Ok(()) => gettext("Cider took the key."),
            Err(cider::Error::Refused) => gettext("Cider turned that key down."),
            Err(cider::Error::NotRunning) => {
                gettext("Key saved. Open Cider to check that it works.")
            }
            Err(error) => {
                warn!(?error, "Cider didn't answer the key's check as expected");
                gettext("Key saved, but Cider didn't answer as expected.")
            }
        };
        dialog.add_toast(adw::Toast::new(&said));
    });
}

pub fn saving_failed(error: &str) -> String {
    gettext("Couldn't save this: {}").replace("{}", error)
}

/// The installed skills, with the updates the registry has for them. Updates
/// that can't be checked leave the list as it is, with a note.
fn installed(
    registry: &SkillRegistry,
    locale: &str,
) -> Result<(Vec<Skill>, Option<String>), SkillRegistryError> {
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
    Ok((skills, note))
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
fn matches(skill: &Skill, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    skill.name.to_lowercase().contains(&query) || skill.id.to_lowercase().contains(&query)
}

/// Whether a skill listing `languages` speaks `language`. One that lists
/// none speaks any.
fn speaks(languages: &[String], language: &str) -> bool {
    languages.is_empty() || languages.iter().any(|l| l.eq_ignore_ascii_case(language))
}

/// Why a skill store call failed, in words for the user.
pub fn describe(error: &SkillRegistryError) -> String {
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
fn needs(missing: &[String]) -> String {
    let names: Vec<String> = missing.iter().map(|name| capability(name)).collect();
    gettext("Not available in Ari for Linux. Needs {}.").replace("{}", &names.join(", "))
}

fn capability(name: &str) -> String {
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
