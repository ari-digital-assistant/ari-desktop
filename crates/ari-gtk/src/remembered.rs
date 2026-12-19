//! The facts Ari was asked to remember, each with a button to delete it: a
//! group on the Conversation settings page.

use std::cell::RefCell;
use std::rc::Rc;

use gettextrs::gettext;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

pub struct Remembered {
    facts: RefCell<Vec<String>>,
    /// The list on the settings page showing now, if one is.
    shown: glib::WeakRef<gtk4::ListBox>,
    delete: Rc<dyn Fn(String)>,
}

impl Remembered {
    /// `delete` gets the fact whose delete button was pressed.
    pub fn new(delete: impl Fn(String) + 'static) -> Self {
        Self {
            facts: RefCell::default(),
            shown: glib::WeakRef::new(),
            delete: Rc::new(delete),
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
        group.add(&list);
        self.shown.set(Some(&list));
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
