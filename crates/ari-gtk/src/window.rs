//! The main window: a sidebar of pages, which a button shows and hides, and
//! the page picked in it. Closing it only hides it, so the same window comes
//! back.

use std::cell::Cell;
use std::rc::Rc;

use gettextrs::{gettext, ngettext};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::APP_ID;
use crate::ari::Ari;
use crate::chat::ChatPage;
use crate::remembered::RememberedPage;
use crate::skills::SkillsPage;
use crate::timers::TimersPage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Conversation,
    Timers,
    Skills,
    Remembered,
}

impl Page {
    const ALL: [Page; 4] = [
        Page::Conversation,
        Page::Timers,
        Page::Skills,
        Page::Remembered,
    ];

    fn name(self) -> &'static str {
        match self {
            Page::Conversation => "conversation",
            Page::Timers => "timers",
            Page::Skills => "skills",
            Page::Remembered => "remembered",
        }
    }

    fn title(self) -> String {
        match self {
            Page::Conversation => gettext("Conversation"),
            Page::Timers => gettext("Timers and Alarms"),
            Page::Skills => gettext("Skills"),
            Page::Remembered => gettext("Remembered"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Page::Conversation => "chat-message-new-symbolic",
            Page::Timers => "alarm-symbolic",
            Page::Skills => "view-grid-symbolic",
            Page::Remembered => "user-bookmarks-symbolic",
        }
    }
}

pub struct Window {
    window: adw::ApplicationWindow,
    pub chat: Rc<ChatPage>,
    pub remembered: RememberedPage,
    pub timers: TimersPage,
    skills: Rc<SkillsPage>,
    toasts: adw::ToastOverlay,
    pages: gtk4::ListBox,
    page: Cell<Page>,
    facts: Cell<usize>,
    title: adw::WindowTitle,
    new_conversation: gtk4::Button,
}

impl Window {
    pub fn new(app: &adw::Application, ari: &Rc<Ari>) -> Rc<Self> {
        let attachments = ari.attachments();
        let chat = ChatPage::new(
            glib::clone!(
                #[weak]
                ari,
                move |text| ari.submit(text)
            ),
            glib::clone!(
                #[weak]
                ari,
                move || ari.talk()
            ),
            glib::clone!(
                #[weak]
                ari,
                move || ari.dictate()
            ),
            attachments,
            ari.offers(),
        );
        let timers = TimersPage::new(ari);
        let remembered = RememberedPage::new(glib::clone!(
            #[weak]
            ari,
            move |fact| ari.delete_fact(&fact)
        ));
        let toasts = adw::ToastOverlay::new();
        let skills = SkillsPage::new(ari, &toasts);

        let stack = gtk4::Stack::new();
        for page in Page::ALL {
            let child: gtk4::Widget = match page {
                Page::Conversation => chat.root.clone().upcast(),
                Page::Remembered => remembered.root.clone().upcast(),
                Page::Skills => skills.root.clone().upcast(),
                Page::Timers => timers.root.clone().upcast(),
            };
            stack.add_named(&child, Some(page.name()));
        }

        let new_conversation = gtk4::Button::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text(gettext("New Conversation"))
            .build();
        new_conversation.connect_clicked(glib::clone!(
            #[weak]
            ari,
            move |_| ari.new_conversation()
        ));
        // One button for each place the sidebar can be toggled from: in the
        // sidebar while it shows, on the page while it's hidden.
        let hide_sidebar = gtk4::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text(gettext("Hide Sidebar"))
            .build();
        let show_sidebar = gtk4::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text(gettext("Show Sidebar"))
            .build();
        let title = adw::WindowTitle::new("", "");
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        header.pack_start(&show_sidebar);
        header.pack_end(&new_conversation);
        let content = adw::ToolbarView::new();
        content.add_top_bar(&header);
        content.set_content(Some(&stack));

        let pages = gtk4::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        for page in Page::ALL {
            pages.append(&sidebar_row(page));
        }
        let sidebar = adw::ToolbarView::new();
        sidebar.add_top_bar(&sidebar_header(&hide_sidebar));
        sidebar.set_content(Some(&pages));

        let split = adw::OverlaySplitView::builder()
            .sidebar(&sidebar)
            .content(&content)
            .build();
        for toggle in [&hide_sidebar, &show_sidebar] {
            split
                .bind_property("show-sidebar", toggle, "active")
                .bidirectional()
                .sync_create()
                .build();
        }
        split
            .bind_property("show-sidebar", &show_sidebar, "visible")
            .invert_boolean()
            .sync_create()
            .build();
        toasts.set_child(Some(&split));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Ari")
            .default_width(1000)
            .default_height(700)
            .width_request(360)
            .height_request(294)
            .hide_on_close(true)
            .content(&toasts)
            .build();
        window.add_css_class("main-window");
        let narrow = adw::Breakpoint::new(
            adw::BreakpointCondition::parse("max-width: 600sp").expect("a valid condition"),
        );
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        window.add_breakpoint(narrow);

        // Esc silences a ringing alert before it does anything else.
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            ari,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gtk4::gdk::Key::Escape && ari.stop_alerts() {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        ));
        window.add_controller(keys);

        let window = Rc::new(Self {
            window,
            chat,
            remembered,
            timers,
            skills,
            toasts,
            pages: pages.clone(),
            page: Cell::new(Page::Conversation),
            facts: Cell::new(0),
            title,
            new_conversation,
        });
        pages.connect_row_activated(glib::clone!(
            #[weak]
            window,
            #[weak]
            stack,
            #[weak]
            split,
            move |_, row| {
                let page = Page::ALL[row.index() as usize];
                stack.set_visible_child_name(page.name());
                window.page.set(page);
                window.show_title();
                // A narrow window's sidebar lies over the page: picking a
                // page puts it away.
                if split.is_collapsed() {
                    split.set_show_sidebar(false);
                }
                if page == Page::Skills {
                    window.skills.refresh();
                }
            }
        ));
        pages.select_row(pages.row_at_index(0).as_ref());
        window.show_title();
        window
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn gtk(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    pub fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    /// Show page `page`, as picking it in the sidebar does.
    pub fn select(&self, page: Page) {
        let index = Page::ALL.iter().position(|p| *p == page).unwrap_or(0);
        if let Some(row) = self.pages.row_at_index(index as i32) {
            self.pages.select_row(Some(&row));
            row.emit_activate();
        }
    }

    /// Show skill `id` from the store on the Skills page.
    pub fn show_skill(&self, id: &str) {
        self.select(Page::Skills);
        self.skills.show_skill(id);
    }

    /// Show the installed skills on the Skills page.
    pub fn installed_skills(&self) {
        self.select(Page::Skills);
        self.skills.installed();
    }

    /// Show the installed skills on the Skills page and update them all.
    pub fn update_skills(&self) {
        self.select(Page::Skills);
        self.skills.update_all_once_listed();
    }

    /// Show the registry's skills on the Skills page.
    pub fn browse_skills(&self) {
        self.select(Page::Skills);
        self.skills.browse();
    }

    /// Show the registry's assistants on the Skills page.
    pub fn browse_assistants(&self) {
        self.select(Page::Skills);
        self.skills.browse_assistants();
    }

    pub fn show_facts(&self, facts: &[String]) {
        self.remembered.show(facts);
        self.facts.set(facts.len());
        self.show_title();
    }

    fn show_title(&self) {
        let page = self.page.get();
        self.title.set_title(&page.title());
        let subtitle = match page {
            Page::Remembered => {
                let count = self.facts.get();
                ngettext("{} fact", "{} facts", count as u32).replace("{}", &count.to_string())
            }
            _ => String::new(),
        };
        self.title.set_subtitle(&subtitle);
        self.new_conversation
            .set_visible(page == Page::Conversation);
    }
}

fn sidebar_header(hide_sidebar: &gtk4::ToggleButton) -> adw::HeaderBar {
    let menu = gio::Menu::new();
    menu.append(Some(&gettext("_Preferences")), Some("app.preferences"));
    menu.append(Some(&gettext("_Set Up Ari")), Some("app.setup"));
    menu.append(Some(&gettext("_About Ari")), Some("app.about"));
    let menu_button = gtk4::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .primary(true)
        .tooltip_text(gettext("Main Menu"))
        .build();
    let title = gtk4::Box::builder().spacing(10).build();
    title.append(
        &gtk4::Image::builder()
            .icon_name(APP_ID)
            .pixel_size(22)
            .build(),
    );
    title.append(
        &gtk4::Label::builder()
            .label("Ari")
            .css_classes(["heading"])
            .build(),
    );
    let header = adw::HeaderBar::builder().title_widget(&title).build();
    header.pack_start(hide_sidebar);
    header.pack_end(&menu_button);
    header
}

fn sidebar_row(page: Page) -> gtk4::Box {
    let row = gtk4::Box::builder().spacing(12).build();
    row.append(&gtk4::Image::from_icon_name(page.icon()));
    row.append(&gtk4::Label::new(Some(&page.title())));
    row
}
