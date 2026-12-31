//! The facts Ari was asked to remember, each with a button to delete it and
//! one to forget them all: a group on the Conversation settings page.

use std::cell::RefCell;
use std::rc::Rc;

use ari_desktop_core::i18n::gettext;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

pub struct Remembered {
    facts: RefCell<Vec<String>>,
    /// The list on the settings page showing now, if one is.
    shown: glib::WeakRef<gtk4::ListBox>,
    /// Its Forget All button, shown while there's something to forget.
    forget_all_button: glib::WeakRef<gtk4::Button>,
    delete: Rc<dyn Fn(String)>,
    forget_all: Rc<dyn Fn()>,
}

impl Remembered {
    /// `delete` gets the fact whose delete button was pressed; `forget_all`
    /// runs on Forget All.
    pub fn new(delete: impl Fn(String) + 'static, forget_all: impl Fn() + 'static) -> Self {
        Self {
            facts: RefCell::default(),
            shown: glib::WeakRef::new(),
            forget_all_button: glib::WeakRef::new(),
            delete: Rc::new(delete),
            forget_all: Rc::new(forget_all),
        }
    }

    /// A group listing the facts, kept up to date while it shows.
    pub fn group(&self) -> adw::PreferencesGroup {
        let list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.set_placeholder(Some(
            &gtk4::Label::builder()
                .label(gettext("Nothing remembered yet."))
                .wrap(true)
                .margin_top(18)
                .margin_bottom(18)
                .margin_start(12)
                .margin_end(12)
                .css_classes(["dim-label"])
                .build(),
        ));
        let group = adw::PreferencesGroup::builder()
            .title(gettext("Remembered"))
            .description(gettext(
                "Ari only remembers things when you ask it to: say “remember that…”. These are kept until you delete them.",
            ))
            .build();
        let forget_all_button = gtk4::Button::builder()
            .label(gettext("Forget All"))
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .build();
        let forget_all = self.forget_all.clone();
        forget_all_button.connect_clicked(move |_| forget_all());
        group.set_header_suffix(Some(&forget_all_button));
        group.add(&list);
        self.shown.set(Some(&list));
        self.forget_all_button.set(Some(&forget_all_button));
        self.fill(&list);
        group
    }

    pub fn show(&self, facts: &[String]) {
        *self.facts.borrow_mut() = facts.to_vec();
        if let Some(list) = self.shown.upgrade() {
            self.fill(&list);
        }
    }

    fn fill(&self, list: &gtk4::ListBox) {
        list.remove_all();
        if let Some(button) = self.forget_all_button.upgrade() {
            button.set_visible(!self.facts.borrow().is_empty());
        }
        for fact in self.facts.borrow().iter() {
            let button = gtk4::Button::builder()
                .icon_name("user-trash-symbolic")
                .valign(gtk4::Align::Center)
                .tooltip_text(gettext("Delete"))
                .css_classes(["flat", "circular"])
                .build();
            button.update_property(&[gtk4::accessible::Property::Label(
                &gettext("Delete “{}”").replace("{}", fact),
            )]);
            let delete = self.delete.clone();
            let fact = fact.clone();
            let row = adw::ActionRow::builder()
                .title(&fact)
                .use_markup(false)
                .build();
            button.connect_clicked(move |_| delete(fact.clone()));
            row.add_suffix(&button);
            list.append(&row);
        }
    }
}
