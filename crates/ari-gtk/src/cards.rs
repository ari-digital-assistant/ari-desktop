//! The cards skills put in the conversation, drawn as widgets.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use ari_core::envelope::{
    Accent, ButtonStyle, Card, CardAction, CountdownLabel, IconText, ListCard, Stat,
    countdown_state,
};
use ari_desktop_core::cards::left;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::now_ms;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use tracing::warn;

/// What a card's widget needs from Ari.
pub struct Look<'a> {
    /// The file an `asset:` reference names.
    pub asset: &'a dyn Fn(&str) -> Option<PathBuf>,
    /// The label of the Stop button standing in for the card's buttons while
    /// its alert rings, or None when it isn't ringing.
    pub ringing: Option<String>,
}

/// `card` drawn. `press` gets the id of the button pressed.
pub fn widget(card: &Card, look: &Look, press: impl Fn(&str) + 'static) -> gtk4::Widget {
    let column = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .css_classes(["card", "skill-card"])
        .build();
    match card.accent {
        Accent::Default => {}
        Accent::Warning => column.add_css_class("accent-warning"),
        Accent::Success => column.add_css_class("accent-success"),
        Accent::Critical => column.add_css_class("accent-critical"),
    }

    // A stat card's picture fills the card, with all but its buttons over it,
    // as on the phone.
    let picture = card
        .stat
        .as_ref()
        .and_then(|stat| stat.background.as_deref())
        .and_then(|reference| (look.asset)(reference))
        .and_then(|path| texture(&path));
    let content = match picture {
        Some(_) => gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .build(),
        None => column.clone(),
    };

    let header = gtk4::Box::builder().spacing(12).build();
    if let Some(image) = card.icon.as_deref().and_then(|icon| image(look, icon, 32)) {
        header.append(&image);
    }
    let titles = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    titles.append(&text(&card.title, &["heading"]));
    if let Some(subtitle) = &card.subtitle {
        titles.append(&text(subtitle, &["dim-label", "caption"]));
    }
    header.append(&titles);
    content.append(&header);

    if let Some(body) = &card.body {
        content.append(&text(body, &[]));
    }
    if let Some(deadline) = card.countdown_to_ts_ms {
        content.append(&countdown(
            deadline,
            card.started_at_ts_ms,
            look.ringing.is_some(),
        ));
    } else if let Some(progress) = card.progress {
        content.append(
            &gtk4::ProgressBar::builder()
                .fraction(f64::from(progress).clamp(0.0, 1.0))
                .build(),
        );
    }
    if let Some(stat) = &card.stat {
        content.append(&stat_widget(stat, look, picture.is_some()));
    }
    if let Some(list) = &card.list {
        content.append(&list_widget(list, look));
    }
    if let Some(picture) = &picture {
        column.add_css_class("picture-card");
        column.append(&over_picture(&content, picture));
    }

    let press = Rc::new(press);
    let buttons: Vec<CardAction> = match &look.ringing {
        Some(stop) => vec![CardAction {
            id: "stop_alert".into(),
            label: stop.clone(),
            utterance: None,
            speak: None,
            style: ButtonStyle::Primary,
        }],
        None => card.actions.clone(),
    };
    if !buttons.is_empty() {
        let row = gtk4::Box::builder()
            .spacing(8)
            .halign(gtk4::Align::End)
            .css_classes(["card-buttons"])
            .build();
        for action in buttons {
            let button = gtk4::Button::builder()
                .label(&action.label)
                .css_classes(["pill"])
                .build();
            match action.style {
                ButtonStyle::Default => {}
                ButtonStyle::Primary => button.add_css_class("suggested-action"),
                ButtonStyle::Destructive => button.add_css_class("destructive-action"),
            }
            let press = press.clone();
            button.connect_clicked(move |_| press(&action.id));
            row.append(&button);
        }
        column.append(&row);
    }
    column.upcast()
}

fn text(label: &str, classes: &[&str]) -> gtk4::Label {
    gtk4::Label::builder()
        .label(label)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .xalign(0.0)
        .css_classes(classes.to_vec())
        .build()
}

/// The picture in the file at `path`. On GTK 4.24, `Image::from_file` turns
/// a skill's WebP into an empty SVG that draws nothing; as a texture it loads.
fn texture(path: &Path) -> Option<gdk::Texture> {
    gdk::Texture::from_filename(path)
        .inspect_err(
            |error| warn!(%error, path = %path.display(), "couldn't load a card's picture"),
        )
        .ok()
}

fn image(look: &Look, reference: &str, size: i32) -> Option<gtk4::Image> {
    let texture = texture(&(look.asset)(reference)?)?;
    let image = gtk4::Image::from_paintable(Some(&texture));
    image.set_pixel_size(size);
    image.set_valign(gtk4::Align::Center);
    Some(image)
}

/// An icon and its words.
fn icon_text(item: &IconText, look: &Look, classes: &[&str]) -> gtk4::Box {
    let row = gtk4::Box::builder().spacing(6).build();
    if let Some(image) = item.icon.as_deref().and_then(|icon| image(look, icon, 16)) {
        row.append(&image);
    }
    row.append(&text(&item.text, classes));
    row
}

/// The time left until `deadline` (Unix ms), counting down as it goes, under
/// what it's doing, with a bar of what's left when the card says when it
/// started. `ringing`: its alert is sounding. The engine says when the digits
/// and bar turn urgent.
fn countdown(deadline: i64, started: Option<i64>, ringing: bool) -> gtk4::Box {
    let column = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .css_classes(["countdown"])
        .build();
    let state = gtk4::Label::builder()
        .xalign(0.0)
        .css_classes(["caption-heading", "dim-label"])
        .build();
    let digits = gtk4::Label::builder()
        .xalign(0.0)
        .css_classes(["countdown-digits"])
        .build();
    column.append(&state);
    column.append(&digits);
    let bar = started
        .filter(|&started| started < deadline)
        .map(|started| (gtk4::ProgressBar::builder().margin_top(6).build(), started));
    if let Some((bar, _)) = &bar {
        column.append(bar);
    }
    let show = move |column: &gtk4::Box| {
        let now = now_ms();
        let shown = countdown_state(deadline - now, ringing);
        state.set_label(
            &match shown.label {
                CountdownLabel::Remaining => gettext("Remaining"),
                CountdownLabel::Ringing => gettext("Ringing"),
                CountdownLabel::Done => gettext("Done"),
            }
            .to_uppercase(),
        );
        // The last colon blinks while it counts down, as on the phone.
        let blink = shown.label == CountdownLabel::Remaining && now.rem_euclid(1000) >= 500;
        digits.set_markup(&blinking(&left(deadline - now), blink));
        toggle(&digits, "error", shown.urgent_time);
        toggle(column, "urgent-bar", shown.urgent_bar);
        if let Some((bar, started)) = &bar {
            let total = (deadline - started) as f64;
            bar.set_fraction(((deadline - now) as f64 / total).clamp(0.0, 1.0));
        }
        now < deadline
    };
    if show(&column) {
        let weak = column.downgrade();
        glib::timeout_add_local(Duration::from_millis(250), move || match weak.upgrade() {
            Some(column) if show(&column) => glib::ControlFlow::Continue,
            _ => glib::ControlFlow::Break,
        });
    }
    column
}

/// `time` as markup, its last colon all but invisible when `hidden`.
fn blinking(time: &str, hidden: bool) -> String {
    match time.rsplit_once(':') {
        Some((head, tail)) if hidden => format!("{head}<span alpha=\"1\">:</span>{tail}"),
        _ => time.to_string(),
    }
}

fn toggle(widget: &impl IsA<gtk4::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

/// A stat's figures. Over a picture, the metrics and footer sit at the
/// bottom, as on the phone.
fn stat_widget(stat: &Stat, look: &Look, over_picture: bool) -> gtk4::Widget {
    let column = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .vexpand(over_picture)
        .build();
    column.append(&text(&stat.headline, &["title-1"]));
    if let Some(caption) = &stat.caption {
        column.append(&text(caption, &["dim-label"]));
    }
    if let Some(pill) = &stat.pill {
        let pill = icon_text(pill, look, &[]);
        pill.add_css_class("stat-pill");
        pill.set_halign(gtk4::Align::Start);
        column.append(&pill);
    }
    let bottom = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .vexpand(over_picture)
        .valign(if over_picture {
            gtk4::Align::End
        } else {
            gtk4::Align::Fill
        })
        .build();
    if !stat.metrics.is_empty() {
        let metrics = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .column_spacing(18)
            .row_spacing(6)
            .max_children_per_line(4)
            .build();
        for metric in &stat.metrics {
            metrics.insert(&icon_text(metric, look, &[]), -1);
        }
        bottom.append(&metrics);
    }
    if let Some(footer) = &stat.footer {
        bottom.append(&icon_text(footer, look, &["dim-label", "caption"]));
    }
    if bottom.first_child().is_some() {
        column.append(&bottom);
    }
    column.upcast()
}

/// `content` over `picture`, which fills the card.
fn over_picture(content: &gtk4::Box, picture: &gdk::Texture) -> gtk4::Widget {
    content.add_css_class("over-picture");
    let picture = gtk4::Picture::builder()
        .paintable(picture)
        .content_fit(gtk4::ContentFit::Cover)
        .can_shrink(true)
        .build();
    let overlay = gtk4::Overlay::builder()
        .child(&picture)
        .overflow(gtk4::Overflow::Hidden)
        .css_classes(["card-picture"])
        .build();
    overlay.add_overlay(content);
    overlay.set_measure_overlay(content, true);
    // The content covers the picture exactly. Left to the overlay, it gets the
    // height it needs at its narrowest, every line wrapped, and spills over
    // whatever follows the card.
    overlay.connect_get_child_position(|overlay, _| {
        let picture = overlay.child()?;
        Some(gdk::Rectangle::new(0, 0, picture.width(), picture.height()))
    });
    overlay.upcast()
}

fn list_widget(list: &ListCard, look: &Look) -> gtk4::Box {
    let column = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    if let Some(summary) = &list.summary {
        column.append(&icon_text(summary, look, &["heading"]));
    }
    let grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .build();
    for (y, row) in list.rows.iter().enumerate() {
        let y = y as i32;
        grid.attach(&text(&row.leading, &["numeric"]), 0, y, 1, 1);
        let middle = gtk4::Box::builder().spacing(6).hexpand(true).build();
        if let Some(image) = row.icon.as_deref().and_then(|icon| image(look, icon, 20)) {
            middle.append(&image);
        }
        if let Some(words) = &row.text {
            middle.append(&text(words, &[]));
        }
        grid.attach(&middle, 1, y, 1, 1);
        if let Some(trailing) = &row.trailing {
            grid.attach(&text(trailing, &["dim-label"]), 2, y, 1, 1);
        }
        if let Some(badge) = &row.badge {
            let badge = icon_text(badge, look, &["caption"]);
            badge.add_css_class("stat-pill");
            grid.attach(&badge, 3, y, 1, 1);
        }
    }
    column.append(&grid);
    if let Some(footer) = &list.footer {
        column.append(&icon_text(footer, look, &["dim-label", "caption"]));
    }
    column
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_colon_blinks() {
        assert_eq!(
            blinking("1:02:05", true),
            r#"1:02<span alpha="1">:</span>05"#
        );
        assert_eq!(blinking("1:02:05", false), "1:02:05");
        assert_eq!(blinking("0:59", true), r#"0<span alpha="1">:</span>59"#);
    }
}
