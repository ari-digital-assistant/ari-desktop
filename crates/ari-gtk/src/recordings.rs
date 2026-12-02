//! The recordings the voice session can keep, for finding out why Ari woke
//! by mistake or misheard: each kind off until switched on in Preferences.
//! The engine writes them, a WAV and what was heard beside it, in a
//! directory per kind under [`dir`], and drops the oldest past its caps;
//! this counts, opens and deletes them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gettextrs::{gettext, ngettext};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::warn;

use crate::store;

/// Where the voice session keeps its recordings.
pub fn dir() -> PathBuf {
    store::dir().join("recordings")
}

/// How many recordings `dir` holds, and their size in bytes.
fn count(dir: &Path) -> (usize, u64) {
    let Ok(kinds) = fs::read_dir(dir) else {
        return (0, 0);
    };
    kinds
        .flatten()
        .filter_map(|kind| fs::read_dir(kind.path()).ok())
        .flatten()
        .flatten()
        .filter(|file| file.path().extension().is_some_and(|e| e == "wav"))
        .fold((0, 0), |(n, bytes), file| {
            (n + 1, bytes + file.metadata().map_or(0, |m| m.len()))
        })
}

/// Delete every recording in `dir`.
fn delete_all(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// `n` recordings of `bytes` in all, for Preferences. Kept out of the
/// `glib::clone!` that calls it: xgettext doesn't look inside macros.
fn describe(n: usize, bytes: u64) -> String {
    if n == 0 {
        return gettext("No recordings yet.");
    }
    ngettext("{n} recording, {size}", "{n} recordings, {size}", n as u32)
        .replace("{n}", &n.to_string())
        .replace("{size}", &glib::format_size(bytes))
}

/// The Recordings group of Preferences: what to keep, and what's kept.
pub fn group(settings: &gio::Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Recordings"))
        .description(gettext(
            "For finding out why Ari woke by mistake or misheard. Recordings stay on this computer, and only the newest are kept.",
        ))
        .build();
    for (key, title, subtitle) in [
        (
            "keep-false-wake-audio",
            gettext("Keep False Wakes"),
            gettext("When Ari wakes for something nobody said to it, keep the recording."),
        ),
        (
            "keep-wake-audio",
            gettext("Keep Wakes"),
            gettext("When Ari wakes because someone said “Hey Ari”, keep that moment."),
        ),
        (
            "keep-command-audio",
            gettext("Keep What You Say"),
            gettext(
                "Keep a recording of everything you say to Ari, with what it heard, so a mishearing can be traced back to the audio.",
            ),
        ),
    ] {
        let row = adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .build();
        settings.bind(key, &row, "active").build();
        group.add(&row);
    }

    let kept = adw::ActionRow::builder().title(gettext("Kept")).build();
    let open = gtk4::Button::builder()
        .icon_name("folder-open-symbolic")
        .tooltip_text(gettext("Open Folder"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    let delete = gtk4::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text(gettext("Delete All"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    kept.add_suffix(&open);
    kept.add_suffix(&delete);
    let show = glib::clone!(
        #[weak]
        kept,
        #[weak]
        open,
        #[weak]
        delete,
        move || {
            let (n, bytes) = count(&dir());
            kept.set_subtitle(&describe(n, bytes));
            open.set_sensitive(n > 0);
            delete.set_sensitive(n > 0);
        }
    );
    show();

    open.connect_clicked(|button| {
        gtk4::FileLauncher::new(Some(&gio::File::for_path(dir()))).launch(
            button.root().and_downcast_ref::<gtk4::Window>(),
            gio::Cancellable::NONE,
            |result| {
                if let Err(error) = result {
                    warn!(%error, "couldn't open the recordings folder");
                }
            },
        );
    });
    delete.connect_clicked(move |button| {
        let confirm = adw::AlertDialog::builder()
            .heading(gettext("Delete All Recordings?"))
            .body(gettext(
                "The recordings Ari kept are deleted from this computer.",
            ))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        confirm.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("delete", &gettext("Delete")),
        ]);
        confirm.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        let show = show.clone();
        confirm.connect_response(Some("delete"), move |_, _| {
            if let Err(error) = delete_all(&dir()) {
                warn!(%error, "couldn't delete the recordings");
            }
            show();
        });
        confirm.present(Some(button));
    });
    group.add(&kept);
    group
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recordings_of_every_kind_are_counted_and_their_notes_are_not() {
        let dir = tempfile::tempdir().unwrap();
        for (kind, name, bytes) in [
            ("wake-captures", "wake-1-silent.wav", 100),
            ("wake-captures", "wake-1-silent.txt", 7),
            ("utterance-captures", "utterance-2-opening.wav", 250),
        ] {
            fs::create_dir_all(dir.path().join(kind)).unwrap();
            fs::write(dir.path().join(kind).join(name), vec![0; bytes]).unwrap();
        }
        assert_eq!(count(dir.path()), (2, 350));
    }

    #[test]
    fn nothing_kept_yet_counts_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(count(&dir.path().join("recordings")), (0, 0));
    }

    #[test]
    fn deleting_takes_them_all_and_nothing_to_delete_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        let recordings = dir.path().join("recordings");
        fs::create_dir_all(recordings.join("wake-captures")).unwrap();
        fs::write(recordings.join("wake-captures/wake-1-silent.wav"), [0; 4]).unwrap();
        delete_all(&recordings).unwrap();
        assert_eq!(count(&recordings), (0, 0));
        delete_all(&recordings).unwrap();
    }
}
