//! The main window: a sidebar, which a button shows and hides, and the page
//! picked in it. The sidebar lists Ari's pages, or once its Settings row is
//! picked, the settings pages under their headings. Closing the window only
//! hides it, so the same window comes back.

use std::cell::Cell;
use std::rc::{Rc, Weak};

use ari_desktop_core::APP_ID;
use ari_desktop_core::bug_report::TESTING;
use ari_desktop_core::i18n::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::app::App;
use crate::chat::ChatPage;
use crate::preferences;
use crate::remembered::Remembered;
use crate::settings::{SettingsHost, SettingsPage};
use crate::skills::SkillsPage;
use crate::timers::TimersPage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Conversation,
    Timers,
    Skills,
}

impl Page {
    const ALL: [Page; 3] = [Page::Conversation, Page::Timers, Page::Skills];

    fn name(self) -> &'static str {
        match self {
            Page::Conversation => "conversation",
            Page::Timers => "timers",
            Page::Skills => "skills",
        }
    }

    fn title(self) -> String {
        match self {
            Page::Conversation => gettext("Conversation"),
            Page::Timers => gettext("Timers and Alarms"),
            Page::Skills => gettext("Skills"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Page::Conversation => "chat-message-new-symbolic",
            Page::Timers => "alarm-symbolic",
            Page::Skills => "view-grid-symbolic",
        }
    }
}

/// What the window shows: one of Ari's pages, or a settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Page(Page),
    Settings(SettingsPage),
}

/// The content stack's child holding the settings page showing.
const SETTINGS: &str = "settings";
/// The page under any a settings page opens.
const ROOT: &str = "root";

pub struct Window {
    window: adw::ApplicationWindow,
    app: Weak<App>,
    pub chat: Rc<ChatPage>,
    remembered: Remembered,
    pub timers: TimersPage,
    skills: Rc<SkillsPage>,
    toasts: adw::ToastOverlay,
    split: adw::OverlaySplitView,
    /// Ari's pages, or the settings pages.
    sidebar: gtk4::Stack,
    pages: gtk4::ListBox,
    settings_list: gtk4::ListBox,
    content: gtk4::Stack,
    settings_page: adw::Bin,
    navigation: adw::NavigationView,
    /// The page of Ari's shown last, to go back to from settings.
    page: Cell<Page>,
    shown: Cell<Shown>,
    title: adw::WindowTitle,
    new_conversation: gtk4::Button,
}

impl Window {
    pub fn new(gtk: &adw::Application, app: &Rc<App>) -> Rc<Self> {
        let ari = app.ari();
        let attachments = app.attachments();
        let chat = ChatPage::new(
            glib::clone!(
                #[weak]
                ari,
                move |text| ari.submit(text)
            ),
            glib::clone!(
                #[weak]
                ari,
                move || ari.talk(true)
            ),
            glib::clone!(
                #[weak]
                ari,
                move || ari.dictate()
            ),
            attachments,
            app.offers(),
        );
        let timers = TimersPage::new(ari);
        let remembered = Remembered::new(
            glib::clone!(
                #[weak]
                ari,
                move |fact| ari.delete_fact(&fact)
            ),
            glib::clone!(
                #[weak]
                ari,
                move || ari.forget_all_facts()
            ),
        );
        let toasts = adw::ToastOverlay::new();
        let skills = SkillsPage::new(ari, &app.settings, &toasts);

        let content = gtk4::Stack::new();
        for page in Page::ALL {
            let child: gtk4::Widget = match page {
                Page::Conversation => chat.root.clone().upcast(),
                Page::Skills => skills.root.clone().upcast(),
                Page::Timers => timers.root.clone().upcast(),
            };
            content.add_named(&child, Some(page.name()));
        }
        let settings_page = adw::Bin::new();
        content.add_named(&settings_page, Some(SETTINGS));

        let new_conversation = gtk4::Button::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text(gettext("New Conversation"))
            .build();
        new_conversation.connect_clicked(glib::clone!(
            #[weak]
            ari,
            move |_| ari.new_conversation()
        ));
        // A button for each place the sidebar can be toggled from: each of
        // its two headers while it shows, the page's while it's hidden.
        let toggle = |tooltip: String| {
            gtk4::ToggleButton::builder()
                .icon_name("sidebar-show-symbolic")
                .tooltip_text(tooltip)
                .build()
        };
        let hide_sidebar = toggle(gettext("Hide Sidebar"));
        let hide_settings_sidebar = toggle(gettext("Hide Sidebar"));
        let show_sidebar = toggle(gettext("Show Sidebar"));
        let title = adw::WindowTitle::new("", "");
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        header.pack_start(&show_sidebar);
        header.pack_end(&new_conversation);
        let main = adw::ToolbarView::new();
        main.add_top_bar(&header);
        main.set_content(Some(&content));
        // Pages a settings page opens, such as tuning, go over it.
        let navigation = adw::NavigationView::new();
        navigation.add(
            &adw::NavigationPage::builder()
                .title("Ari")
                .tag(ROOT)
                .child(&main)
                .build(),
        );

        let pages = gtk4::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .vexpand(true)
            .build();
        for page in Page::ALL {
            pages.append(&sidebar_row(page.icon(), &page.title()));
        }
        let open_settings = gtk4::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .selection_mode(gtk4::SelectionMode::None)
            .build();
        let settings_row = sidebar_row("emblem-system-symbolic", &gettext("Settings"));
        settings_row.append(&gtk4::Image::from_icon_name("go-next-symbolic"));
        open_settings.append(&settings_row);
        let column = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .build();
        column.append(&pages);
        column.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        column.append(&open_settings);
        let ari_sidebar = adw::ToolbarView::new();
        ari_sidebar.add_top_bar(&sidebar_header(&hide_sidebar));
        ari_sidebar.set_content(Some(&column));

        let settings_list = settings_list();
        let back = gtk4::Button::builder()
            .icon_name("go-previous-symbolic")
            .tooltip_text(gettext("Back to Ari"))
            .build();
        let settings_header = adw::HeaderBar::builder()
            .title_widget(
                &gtk4::Label::builder()
                    .label(gettext("Settings"))
                    .css_classes(["heading"])
                    .build(),
            )
            .build();
        settings_header.pack_start(&back);
        settings_header.pack_end(&hide_settings_sidebar);
        let settings_sidebar = adw::ToolbarView::new();
        settings_sidebar.add_top_bar(&settings_header);
        settings_sidebar.set_content(Some(
            &gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .child(&settings_list)
                .build(),
        ));

        let sidebar = gtk4::Stack::builder()
            .transition_type(gtk4::StackTransitionType::SlideLeftRight)
            .build();
        sidebar.add_named(&ari_sidebar, Some("ari"));
        sidebar.add_named(&settings_sidebar, Some(SETTINGS));

        let split = adw::OverlaySplitView::builder()
            .sidebar(&sidebar)
            .content(&navigation)
            .build();
        for toggle in [&hide_sidebar, &hide_settings_sidebar, &show_sidebar] {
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
            .application(gtk)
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
            app: Rc::downgrade(app),
            chat,
            remembered,
            timers,
            skills,
            toasts,
            split,
            sidebar,
            pages: pages.clone(),
            settings_list: settings_list.clone(),
            content,
            settings_page,
            navigation,
            page: Cell::new(Page::Conversation),
            shown: Cell::new(Shown::Page(Page::Conversation)),
            title,
            new_conversation,
        });
        pages.connect_row_activated(glib::clone!(
            #[weak]
            window,
            move |_, row| {
                window.show_page(Page::ALL[row.index() as usize]);
                window.put_sidebar_away();
            }
        ));
        open_settings.connect_row_activated(glib::clone!(
            #[weak]
            window,
            move |_, _| window.open_settings()
        ));
        settings_list.connect_row_activated(glib::clone!(
            #[weak]
            window,
            move |_, row| {
                if let Some(page) = SettingsPage::ALL.get(row.index() as usize) {
                    window.show_settings(*page);
                    window.put_sidebar_away();
                }
            }
        ));
        back.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| window.back_to_ari()
        ));
        pages.select_row(pages.row_at_index(0).as_ref());
        window.show_page(Page::Conversation);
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
        self.sidebar.set_visible_child_name("ari");
        self.select_row(page);
        self.show_page(page);
        self.put_sidebar_away();
    }

    /// Swap the sidebar for the settings pages, and show the first.
    pub fn open_settings(&self) {
        self.open_settings_at(SettingsPage::General);
    }

    /// Put Settings' pages in the sidebar, showing `page`.
    pub fn open_settings_at(&self, page: SettingsPage) {
        self.sidebar.set_visible_child_name(SETTINGS);
        self.split.set_show_sidebar(true);
        let index = SettingsPage::ALL
            .iter()
            .position(|p| *p == page)
            .unwrap_or(0);
        self.settings_list
            .select_row(self.settings_list.row_at_index(index as i32).as_ref());
        self.show_settings(page);
    }

    /// Put Ari's pages back in the sidebar, and the one shown last.
    fn back_to_ari(&self) {
        self.sidebar.set_visible_child_name("ari");
        let page = self.page.get();
        self.select_row(page);
        self.show_page(page);
        // A key may have been added meanwhile.
        if let Some(app) = self.app.upgrade() {
            app.ari().show_key_notices();
        }
    }

    fn select_row(&self, page: Page) {
        let index = Page::ALL.iter().position(|p| *p == page).unwrap_or(0);
        self.pages
            .select_row(self.pages.row_at_index(index as i32).as_ref());
    }

    fn show_page(&self, page: Page) {
        self.navigation.pop_to_tag(ROOT);
        self.content.set_visible_child_name(page.name());
        // Built again each time, so let the last one go.
        self.settings_page.set_child(None::<&gtk4::Widget>);
        self.page.set(page);
        self.shown.set(Shown::Page(page));
        self.show_title();
        if page == Page::Skills {
            self.skills.refresh();
        }
    }

    /// Show settings page `page`, built afresh so it shows how things are
    /// now.
    fn show_settings(&self, page: SettingsPage) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let host = SettingsHost::window(&self.toasts, &self.navigation);
        let built = preferences::page(page, &app, &host);
        if page == SettingsPage::Conversation {
            built.add(&self.remembered.group());
        }
        self.navigation.pop_to_tag(ROOT);
        self.settings_page.set_child(Some(&built));
        self.content.set_visible_child_name(SETTINGS);
        self.shown.set(Shown::Settings(page));
        self.show_title();
    }

    /// A narrow window's sidebar lies over the page: picking a page puts it
    /// away.
    fn put_sidebar_away(&self) {
        if self.split.is_collapsed() {
            self.split.set_show_sidebar(false);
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
    }

    fn show_title(&self) {
        let shown = self.shown.get();
        self.title.set_title(&match shown {
            Shown::Page(page) => page.title(),
            Shown::Settings(page) => page.title(),
        });
        self.new_conversation
            .set_visible(shown == Shown::Page(Page::Conversation));
    }
}

fn sidebar_header(hide_sidebar: &gtk4::ToggleButton) -> adw::HeaderBar {
    let menu = gio::Menu::new();
    menu.append(Some(&gettext("_Set Up Ari")), Some("app.setup"));
    if TESTING {
        menu.append(Some(&gettext("_Report a Bug")), Some("app.report-bug"));
    }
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

fn sidebar_row(icon: &str, title: &str) -> gtk4::Box {
    let row = gtk4::Box::builder().spacing(12).build();
    row.append(&gtk4::Image::from_icon_name(icon));
    row.append(
        &gtk4::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .build(),
    );
    row
}

/// The settings pages, each under its section's heading.
fn settings_list() -> gtk4::ListBox {
    let list = gtk4::ListBox::builder()
        .css_classes(["navigation-sidebar"])
        .build();
    for page in SettingsPage::ALL {
        list.append(&sidebar_row(page.icon(), &page.title()));
    }
    let sections = SettingsPage::ALL.map(SettingsPage::section);
    list.set_header_func(move |row, before| {
        let section = sections.get(row.index() as usize);
        let starts = match before {
            Some(before) => sections.get(before.index() as usize) != section,
            None => true,
        };
        match section.filter(|_| starts) {
            Some(section) if row.header().is_none() => {
                row.set_header(Some(
                    &gtk4::Label::builder()
                        .label(section.title())
                        .xalign(0.0)
                        .margin_top(if before.is_some() { 18 } else { 6 })
                        .margin_bottom(6)
                        .margin_start(12)
                        .css_classes(["caption-heading", "dim-label"])
                        .build(),
                ));
            }
            Some(_) => {}
            None => row.set_header(None::<&gtk4::Widget>),
        }
    });
    list
}
