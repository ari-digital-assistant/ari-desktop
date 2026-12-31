//! Ari's window and its icon in the taskbar's corner: a sidebar with a page
//! beside it, as in Windows' own Settings.

use std::rc::Rc;

use ari_desktop_core::chat::Greeting;
use ari_desktop_core::conversation::Message as Said;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::pages::{Page, SettingsPage};
use windows_reactor::{
    Application, ApplicationContext, ApplicationView, ApplicationViewContext, Component,
    ComponentContext, EncodedImage, FontWeight, Grid, GridLength, Icon, Key, KeyedView, Menu,
    MenuItem, NavigationView, NavigationViewBackButtonVisible, NavigationViewDisplayMode,
    NavigationViewItem, NotifyIcon, StackPanel, Symbol, SystemBackdrop, TextBlock, TextWrapping,
    Thickness, TitleBar, View, ViewContext, WindowConstraints, WindowPlacement, WindowVisuals,
};

use crate::app::{App, Shared};
use crate::chat::{Chat, Conversation};
use crate::{autostart, settings};

const MAIN: &str = "main";

/// The settings pages Ari for Windows has so far, in their order.
const SETTINGS: [(SettingsPage, Symbol); 1] = [(SettingsPage::General, Symbol::Setting)];

/// Ari's face, for the title bar and beside what it says.
pub fn face() -> EncodedImage {
    EncodedImage::from_static(include_bytes!("../../../packaging/windows/ari.png"))
}

/// What WinUI starts with.
pub struct Start {
    pub app: Rc<App>,
    /// Leave the window closed.
    pub background: bool,
}

/// What changes in the windows.
pub enum Message {
    /// Open the window, or bring it to the front.
    Open,
    Page(Page),
    Settings(SettingsPage),
    /// Leave the settings for the page they were opened from.
    Back,
    /// Open the window with the keyboard in the conversation's field.
    Ask,
    Quit,
    Conversation(Vec<Said>),
    Added(Said),
    Changed(Said),
    Thinking(bool),
    Welcome(Greeting),
    StartAtLogin(bool),
}

/// What the window shows, kept while it's closed.
#[derive(Clone, PartialEq)]
pub struct Shown {
    pub app: Shared,
    page: Page,
    /// The settings page open, if one is.
    settings: Option<SettingsPage>,
    chat: Chat,
    pub start_at_login: bool,
}

pub struct Windows {
    shown: Shown,
}

impl Application for Windows {
    type Input = Start;
    type Message = Message;

    fn create(start: &Start, context: &ApplicationContext<Self>) -> Self {
        let app = Shared(start.app.clone());
        app.connect(context.sender());
        let again = context.sender();
        crate::ui_thread::on_show(move || _ = again.send(Message::Open));
        if !start.background {
            context.show_window(MAIN);
        }
        Self {
            shown: Shown {
                page: Page::Conversation,
                settings: None,
                chat: Chat::new(app.clone()),
                start_at_login: app.ari().settings.boolean(autostart::KEY),
                app,
            },
        }
    }

    fn update(&mut self, message: Message, context: &ApplicationContext<Self>) {
        let shown = &mut self.shown;
        match message {
            Message::Open => context.show_window(MAIN),
            Message::Page(page) => {
                shown.page = page;
                shown.settings = None;
            }
            Message::Settings(page) => shown.settings = Some(page),
            Message::Back => shown.settings = None,
            Message::Ask => {
                shown.page = Page::Conversation;
                shown.settings = None;
                shown.chat.asked += 1;
                context.show_window(MAIN);
            }
            Message::Quit => context.exit(),
            Message::Conversation(messages) => shown.chat.show(messages),
            Message::Added(message) => shown.chat.add(message),
            Message::Changed(message) => shown.chat.change(message),
            Message::Thinking(thinking) => shown.chat.thinking = thinking,
            Message::Welcome(greeting) => shown.chat.greeting = Some(Rc::new(greeting)),
            Message::StartAtLogin(on) => shown.start_at_login = on,
        }
    }

    fn view(&self, _: &Start, context: &ApplicationViewContext<Self>) -> ApplicationView {
        const OPEN: &str = "open";
        const ASK: &str = "ask";
        const QUIT: &str = "quit";
        let menu = Menu::new(
            [
                MenuItem::item(OPEN, gettext("Open Ari")),
                MenuItem::item(ASK, gettext("Ask Ari")),
                MenuItem::separator("line"),
                MenuItem::item(QUIT, gettext("Quit")),
            ],
            context.callback(|chosen: Key| match chosen.as_str() {
                Some(ASK) => Message::Ask,
                Some(QUIT) => Message::Quit,
                _ => Message::Open,
            }),
        );
        ApplicationView::new()
            .window::<Main>(MAIN, self.shown.clone())
            .notify_icon(
                "ari",
                NotifyIcon::new(&self.shown.app.icon)
                    .tooltip("Ari")
                    .on_activate(context.callback(|_| Message::Open))
                    .menu(menu),
            )
    }
}

/// The window itself.
struct Main {
    /// Where it opened, when it had been open before.
    placement: Option<WindowPlacement>,
    /// The sidebar shows its names, not just its icons.
    open: bool,
    /// The user has opened or closed the sidebar, so its width no longer goes
    /// by the window's.
    chosen: bool,
}

enum Change {
    Selected(Option<Rc<str>>),
    Back,
    ToggleSidebar,
    /// The sidebar opened or closed by itself, as when the window narrows.
    Sidebar(bool),
    Width(NavigationViewDisplayMode),
    Placed(WindowPlacement),
}

impl Component for Main {
    type Input = Shown;
    type Message = Change;

    fn create(shown: &Shown, _: &ComponentContext<Self>) -> Self {
        Self {
            placement: shown.app.placement.get(),
            open: true,
            chosen: false,
        }
    }

    fn update(&mut self, change: Change, context: &ComponentContext<Self>) {
        let shown = context.input();
        match change {
            Change::Selected(tag) => {
                if let Some(message) = tag.and_then(|tag| shown.goes_to(&tag)) {
                    shown.app.tell(message);
                }
            }
            Change::Back => shown.app.tell(Message::Back),
            Change::ToggleSidebar => {
                self.chosen = true;
                self.open = !self.open;
            }
            Change::Sidebar(open) => self.open = open,
            Change::Width(mode) if !self.chosen => {
                self.open = mode == NavigationViewDisplayMode::Expanded;
            }
            Change::Width(_) => {}
            Change::Placed(placement) => shown.app.placement.set(Some(placement)),
        }
    }

    fn view(&self, shown: &Shown, context: &mut ViewContext<Self>) -> View {
        context.window_title("Ari");
        let visuals = WindowVisuals::new()
            .backdrop(SystemBackdrop::Mica)
            .icon(shown.app.icon.to_string_lossy().into_owned())
            .constraints(WindowConstraints {
                min_width: Some(420.0),
                min_height: Some(420.0),
                ..WindowConstraints::default()
            });
        context.window_visuals(match self.placement {
            Some(placement) => visuals.initial_placement(placement),
            None => visuals.client_size(1080.0, 760.0),
        });
        context.on_window_placement(context.callback(Change::Placed));

        let sidebar = NavigationView::new()
            .grid_row(1)
            .is_settings_visible(false)
            .is_pane_toggle_button_visible(false)
            .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
            .open_pane_length(280.0)
            .on_selected_tag_changed(context.callback(Change::Selected))
            .on_is_pane_open_changed(context.callback(Change::Sidebar))
            .on_display_mode_changed(context.callback(Change::Width));
        let sidebar = if self.chosen {
            sidebar.is_pane_open(self.open)
        } else {
            sidebar
        };
        let sidebar = match shown.settings {
            Some(open) => {
                sidebar.keyed_menu_items(SETTINGS.map(|(page, icon)| {
                    item(&settings_tag(page), icon, page.title(), page == open)
                }))
            }
            None => sidebar
                .keyed_menu_items(
                    Page::ALL
                        .map(|page| item(tag(page), icon(page), page.title(), page == shown.page)),
                )
                .keyed_footer_menu_items([item(
                    SETTINGS_TAG,
                    Symbol::Setting,
                    gettext("Settings"),
                    false,
                )]),
        };
        let page = match (shown.settings, shown.page) {
            (Some(_), _) => settings::general(shown),
            (None, Page::Conversation) => View::component::<Conversation>(shown.chat.clone()),
            (None, page @ (Page::Timers | Page::Skills)) => to_come(page),
        };
        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .children((
                TitleBar::new()
                    .title("Ari")
                    .icon(Icon::image_data(face()))
                    .is_pane_toggle_button_visible(true)
                    .is_back_button_visible(shown.settings.is_some())
                    .on_back_requested(context.callback(|()| Change::Back))
                    .on_pane_toggle_requested(context.callback(|()| Change::ToggleSidebar)),
                sidebar.content(page),
            ))
            .into()
    }
}

impl Shown {
    /// What picking `tag` in the sidebar does. None for what's open already,
    /// which the sidebar also reports as its items change.
    fn goes_to(&self, tag: &str) -> Option<Message> {
        match self.settings {
            Some(open) => SETTINGS
                .into_iter()
                .map(|(page, _)| page)
                .find(|page| settings_tag(*page) == tag && *page != open)
                .map(Message::Settings),
            None if tag == SETTINGS_TAG => Some(Message::Settings(SettingsPage::General)),
            None => Page::ALL
                .into_iter()
                .find(|page| self::tag(*page) == tag && *page != self.page)
                .map(Message::Page),
        }
    }
}

const SETTINGS_TAG: &str = "settings";

fn tag(page: Page) -> &'static str {
    match page {
        Page::Conversation => "conversation",
        Page::Timers => "timers",
        Page::Skills => "skills",
    }
}

fn settings_tag(page: SettingsPage) -> String {
    format!("{page:?}")
}

fn icon(page: Page) -> Symbol {
    match page {
        Page::Conversation => Symbol::Message,
        Page::Timers => Symbol::Clock,
        Page::Skills => Symbol::AllApps,
    }
}

fn item(tag: &str, icon: Symbol, name: String, selected: bool) -> KeyedView {
    KeyedView::new(
        tag,
        NavigationViewItem::new()
            .tag(tag)
            .icon(icon)
            .automation_name(&name)
            .content(name)
            .is_selected(selected),
    )
}

/// `page`'s place until a later version of Ari for Windows has it.
fn to_come(page: Page) -> View {
    StackPanel::new()
        .margin(Thickness::xy(24.0, 12.0))
        .spacing(8.0)
        .children((
            title(page.title()),
            TextBlock::new()
                .text(gettext("This page isn't in Ari for Windows yet."))
                .text_wrapping(TextWrapping::Wrap)
                .opacity(DIM),
        ))
        .into()
}

/// How strongly the words that matter less show.
pub const DIM: f64 = 0.7;

/// The heading of a page.
pub fn title(text: String) -> TextBlock {
    TextBlock::new()
        .text(text)
        .font_size(28.0)
        .font_weight(FontWeight::SEMI_BOLD)
}
