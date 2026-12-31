//! An on-device model's facts as Android shows them: an icon beside its
//! download and the memory it uses, bars for its speed and accuracy, and a
//! legend for the icons once above the models.

use ari_core::llm_models::LlmModel;
use ari_core::model_memory::{COMPUTER, MemoryFit};
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::llm_models::{self, MAX_RATING};
use gtk4::prelude::*;

const SIZE_ICON: &str = "folder-download-symbolic";
/// Ari's own, as GNOME has no memory chip.
const MEMORY_ICON: &str = "ari-memory-symbolic";
const SPEED_ICON: &str = "power-profile-performance-symbolic";
const ACCURACY_ICON: &str = "object-select-symbolic";

/// The key to the facts' icons. Screen readers skip it: each fact says what
/// it is.
pub fn legend() -> gtk4::Box {
    let legend = gtk4::Box::builder()
        .spacing(12)
        .css_classes(["dim-label"])
        .build();
    for (icon, label) in [
        (SIZE_ICON, gettext("Size")),
        (MEMORY_ICON, gettext("Memory")),
        (SPEED_ICON, gettext("Speed")),
        (ACCURACY_ICON, gettext("Accuracy")),
    ] {
        let item = gtk4::Box::builder().spacing(4).build();
        item.append(
            &gtk4::Image::builder()
                .icon_name(icon)
                .pixel_size(14)
                .build(),
        );
        item.append(
            &gtk4::Label::builder()
                .label(label)
                .css_classes(["caption"])
                .build(),
        );
        legend.append(&item);
    }
    legend.update_state(&[gtk4::accessible::State::Hidden(true)]);
    legend
}

/// `model`'s download, its memory while answering, and its speed and
/// accuracy. With this computer's memory, in sold gigabytes, the memory line
/// turns the warning colour for a squeeze and the error colour for too big.
pub fn facts(model: &LlmModel, memory_gb: Option<u32>) -> gtk4::Box {
    let facts = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .margin_top(4)
        .build();
    let colour = match memory_gb.map(|gb| COMPUTER.fit(model, gb)) {
        Some(MemoryFit::TooBig) => Some("error"),
        Some(MemoryFit::Tight) => Some("warning"),
        Some(MemoryFit::Fits) | None => None,
    };
    facts.append(&fact(
        SIZE_ICON,
        &gettext("Download size"),
        &llm_models::sizes(model),
        None,
    ));
    facts.append(&fact(
        MEMORY_ICON,
        &gettext("Memory while answering"),
        &llm_models::memory_use(model, memory_gb),
        colour,
    ));
    facts.append(&rating(SPEED_ICON, &llm_models::speed(model), model.speed));
    facts.append(&rating(
        ACCURACY_ICON,
        &llm_models::accuracy(model),
        model.accuracy,
    ));
    facts
}

/// An icon that says what `text` is, then the text, dimmed unless `colour`
/// is a style class to show it in.
fn fact(icon: &str, label: &str, text: &str, colour: Option<&str>) -> gtk4::Box {
    let line = gtk4::Box::builder()
        .spacing(8)
        .tooltip_text(label)
        .css_classes([colour.unwrap_or("dim-label")])
        .build();
    let image = gtk4::Image::builder()
        .icon_name(icon)
        .pixel_size(16)
        .valign(gtk4::Align::Start)
        .build();
    image.update_property(&[gtk4::accessible::Property::Label(label)]);
    line.append(&image);
    line.append(
        &gtk4::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption"])
            .build(),
    );
    line
}

/// An icon, then `value` of five steps filled in, which a screen reader reads
/// as `label`.
fn rating(icon: &str, label: &str, value: u8) -> gtk4::Box {
    let line = gtk4::Box::builder().spacing(8).tooltip_text(label).build();
    line.append(
        &gtk4::Image::builder()
            .icon_name(icon)
            .pixel_size(16)
            .css_classes(["dim-label"])
            .build(),
    );
    let steps = gtk4::LevelBar::builder()
        .mode(gtk4::LevelBarMode::Discrete)
        .min_value(0.0)
        .max_value(f64::from(MAX_RATING))
        .value(f64::from(value))
        .valign(gtk4::Align::Center)
        .build();
    // Added, not set: setting the classes would drop GTK's own "horizontal"
    // and "discrete", which the theme draws the steps by.
    steps.add_css_class("fact-rating");
    // One colour for every filled step, as on Android, not GTK's low and
    // full colours.
    for offset in [
        gtk4::LEVEL_BAR_OFFSET_LOW,
        gtk4::LEVEL_BAR_OFFSET_HIGH,
        gtk4::LEVEL_BAR_OFFSET_FULL,
    ] {
        steps.remove_offset_value(Some(offset));
    }
    steps.update_property(&[gtk4::accessible::Property::Label(label)]);
    line.append(&steps);
    line
}
