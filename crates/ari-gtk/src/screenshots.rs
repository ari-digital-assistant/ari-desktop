//! A skill's screenshots, in a strip on its page, each opening larger when
//! it's clicked. The registry has them, not the skill's bundle, so they're
//! fetched when the page opens and kept in the cache. Their addresses carry
//! the skill's version, so one that's kept never goes out of date.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ari_desktop_core::downloads;
use ari_desktop_core::i18n::gettext;
use ari_runtime::skills::SkillRegistry;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, graphene, gsk};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::{info, warn};

/// Whose screenshots to ask the registry for. A skill with none of Linux's
/// gives another platform's.
const PLATFORM: &str = "linux";

/// The most the registry takes for one screenshot.
const MAX_BYTES: u64 = 1024 * 1024;

const STRIP_HEIGHT: i32 = 240;

/// The most room one takes when it's opened.
const LARGE: (f32, f32) = (1000.0, 700.0);

/// The strip for skill `id`, called `name`. Hidden until the registry has
/// said there's something to show.
pub fn strip(registry: &Arc<SkillRegistry>, id: &str, name: &str) -> gtk4::ScrolledWindow {
    let row = gtk4::Box::builder().spacing(12).build();
    let strip = gtk4::ScrolledWindow::builder()
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .child(&row)
        .visible(false)
        .build();
    let label = gettext("Screenshot of {}").replace("{}", name);
    let (registry, id) = (registry.clone(), id.to_string());
    glib::spawn_future_local(glib::clone!(
        #[weak]
        strip,
        #[weak]
        row,
        async move {
            let urls =
                gio::spawn_blocking(move || registry.fetch_screenshot_urls(&id, PLATFORM)).await;
            let urls = match urls {
                Ok(Ok(urls)) => urls,
                Ok(Err(error)) => {
                    info!(%error, "couldn't ask the registry for a skill's screenshots");
                    return;
                }
                Err(_) => {
                    warn!("asking for a skill's screenshots panicked");
                    return;
                }
            };
            strip.set_visible(!urls.is_empty());
            for url in urls {
                row.append(&thumbnail(url, &label));
            }
        }
    ));
    strip
}

/// The screenshot at `url`, an empty card until it's in and if it never is.
fn thumbnail(url: String, label: &str) -> gtk4::Button {
    let picture = gtk4::Picture::builder()
        .width_request(STRIP_HEIGHT / 2)
        .height_request(STRIP_HEIGHT)
        .can_shrink(false)
        .build();
    let button = gtk4::Button::builder()
        .child(&picture)
        .css_classes(["card"])
        .overflow(gtk4::Overflow::Hidden)
        .sensitive(false)
        .build();
    button.update_property(&[gtk4::accessible::Property::Label(label)]);
    let label = label.to_string();
    glib::spawn_future_local(glib::clone!(
        #[weak]
        picture,
        #[weak]
        button,
        async move {
            let texture = match gio::spawn_blocking(move || fetch(&url)).await {
                Ok(Ok(texture)) => texture,
                Ok(Err(error)) => {
                    info!(error, "couldn't get a skill's screenshot");
                    return;
                }
                Err(_) => {
                    warn!("getting a skill's screenshot panicked");
                    return;
                }
            };
            picture.set_width_request(-1);
            picture.set_paintable(shrunk(&texture, STRIP_HEIGHT as f32).as_ref());
            button.set_sensitive(true);
            button.connect_clicked(move |button| enlarge(&texture, &label, button));
        }
    ));
    button
}

/// `texture` drawn `height` high. Smoothed as it shrinks, which a picture's
/// own scaling isn't.
fn shrunk(texture: &gdk::Texture, height: f32) -> Option<gdk::Paintable> {
    let width = height * texture.width() as f32 / texture.height() as f32;
    let snapshot = gtk4::Snapshot::new();
    snapshot.append_scaled_texture(
        texture,
        gsk::ScalingFilter::Trilinear,
        &graphene::Rect::new(0.0, 0.0, width, height),
    );
    snapshot.to_paintable(Some(&graphene::Size::new(width, height)))
}

fn enlarge(texture: &gdk::Texture, label: &str, over: &gtk4::Button) {
    let (width, height) = (texture.width() as f32, texture.height() as f32);
    let scale = (LARGE.0 / width).min(LARGE.1 / height).min(1.0);
    let view = adw::ToolbarView::builder()
        .content(&gtk4::Picture::for_paintable(texture))
        .build();
    let header = adw::HeaderBar::new();
    view.add_top_bar(&header);
    let (_, bar, _, _) = header.measure(gtk4::Orientation::Vertical, -1);
    adw::Dialog::builder()
        .title(label)
        .content_width((width * scale) as i32)
        .content_height((height * scale) as i32 + bar)
        .child(&view)
        .build()
        .present(Some(over));
}

/// The screenshot at `url`, from the cache or else the registry. Blocking.
fn fetch(url: &str) -> Result<gdk::Texture, String> {
    let file = glib::user_cache_dir()
        .join("ari")
        .join("skill-screenshots")
        .join(cache_name(url));
    if !file.is_file() {
        download(url, &file)?;
    }
    gdk::Texture::from_filename(&file).map_err(|e| e.to_string())
}

fn download(url: &str, file: &Path) -> Result<(), String> {
    let response = downloads::client()?
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|e| e.to_string())?;
    let mut image = Vec::new();
    response
        .take(MAX_BYTES + 1)
        .read_to_end(&mut image)
        .map_err(|e| e.to_string())?;
    if image.len() as u64 > MAX_BYTES {
        return Err(format!("{url} is over {MAX_BYTES} bytes"));
    }
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Written whole or not at all, so half of one is never taken for kept.
    glib::file_set_contents(file, &image).map_err(|e| e.to_string())
}

/// One file's name for `url`, whose path has the skill's id and version, the
/// platform and the picture's own name.
fn cache_name(url: &str) -> String {
    url.chars()
        .map(|c| match c {
            '.' | '-' => c,
            c if c.is_ascii_alphanumeric() => c,
            _ => '_',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screenshot_is_kept_under_one_plain_name() {
        assert_eq!(
            cache_name("https://example.test/screenshots/dev.heyari.timer-0.2.6/linux/01 set.webp"),
            "https___example.test_screenshots_dev.heyari.timer-0.2.6_linux_01_set.webp"
        );
    }
}
