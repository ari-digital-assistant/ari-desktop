//! The settings pages, laid out as Windows' own: a card for each setting, in
//! groups under a heading.

use ari_desktop_core::i18n::gettext;
use ari_desktop_core::pages::SettingsPage;
use windows_reactor::{
    Border, FontWeight, Grid, GridLength, ScrollView, StackPanel, TextBlock, TextWrapping,
    ThemeBrush, Thickness, ToggleSwitch, VerticalAlignment, View,
};

use crate::autostart;
use crate::window::{DIM, Shown, title};

pub fn general(shown: &Shown) -> View {
    let app = shown.app.clone();
    let start = gettext("Start at Login");
    page(
        SettingsPage::General,
        vec![group(
            gettext("Startup"),
            vec![card(
                start.clone(),
                gettext("Ari always runs in the background. This also starts it when you log in."),
                ToggleSwitch::new()
                    .automation_name(start)
                    .is_on(shown.start_at_login)
                    .on_toggled(move |on| app.ari().settings.set_boolean(autostart::KEY, on)),
            )],
        )],
    )
}

fn page(page: SettingsPage, groups: Vec<View>) -> View {
    let mut children: Vec<View> = vec![title(page.title()).into()];
    children.extend(groups);
    ScrollView::new()
        .content(
            StackPanel::new()
                .max_width(1000.0)
                .margin(Thickness::new(24.0, 12.0, 24.0, 24.0))
                .spacing(20.0)
                .children(children),
        )
        .into()
}

fn group(heading: String, cards: Vec<View>) -> View {
    let mut children: Vec<View> = vec![
        TextBlock::new()
            .text(heading)
            .font_weight(FontWeight::SEMI_BOLD)
            .margin(Thickness::new(0.0, 0.0, 0.0, 4.0))
            .into(),
    ];
    children.extend(cards);
    StackPanel::new().spacing(4.0).children(children).into()
}

/// A setting: what it is, what it does, and the control that changes it.
fn card(name: String, about: String, control: impl Into<View>) -> View {
    let words = StackPanel::new()
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            TextBlock::new()
                .text(name)
                .text_wrapping(TextWrapping::Wrap),
            TextBlock::new()
                .text(about)
                .font_size(12.0)
                .opacity(DIM)
                .text_wrapping(TextWrapping::Wrap),
        ));
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .corner_radius(4.0)
        .padding(Thickness::xy(16.0, 12.0))
        .min_height(68.0)
        .content(
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(16.0)
                .children((
                    words,
                    Border::new()
                        .grid_column(1)
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(control),
                )),
        )
        .into()
}
