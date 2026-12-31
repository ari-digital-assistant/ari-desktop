//! Reporting one of Ari's answers, or a skill, to the people who make Ari:
//! the engine's call (`ari_voice::content_report`) made in the background.
//! It goes on trying for a while if there's no connection, as Android's does,
//! but only while Ari runs.

use std::time::Duration;

use ari_voice::content_report::{self, Delivery};
use tracing::{info, warn};

use crate::SYSTEM;
use crate::ari::Ari;
use crate::i18n::gettext;
use crate::main_loop::background;

pub use ari_voice::content_report::{Category, ContentReport, ReportKind};

/// How long to wait before each new try, while there's no getting through.
const RETRIES: [u64; 6] = [30, 60, 120, 300, 600, 1800];

pub const CATEGORIES: [Category; 4] = [
    Category::Offensive,
    Category::Harmful,
    Category::Wrong,
    Category::Other,
];

pub fn category_label(category: Category) -> String {
    match category {
        Category::Offensive => gettext("Offensive or upsetting"),
        Category::Harmful => gettext("Dangerous or harmful"),
        Category::Wrong => gettext("Wrong or misleading"),
        Category::Other => gettext("Something else"),
    }
}

/// Send `report`, as from this version of Ari.
pub fn send(ari: &Ari, report: ContentReport) {
    ari.main_loop.spawn(deliver(ContentReport {
        app_version: Some(format!("{} ({SYSTEM})", env!("CARGO_PKG_VERSION"))),
        ..report
    }));
}

/// Send `report`, trying again a few times while there's no getting through.
async fn deliver(report: ContentReport) {
    for wait in std::iter::once(0).chain(RETRIES) {
        if wait > 0 {
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        let sending = report.clone();
        match background(move || content_report::send(&sending)).await {
            Ok(Delivery::Delivered) => {
                info!("content report delivered");
                return;
            }
            Ok(Delivery::Refused) => {
                warn!("content report refused; not trying again");
                return;
            }
            Ok(Delivery::Retry) | Err(_) => {
                info!(wait, "content report not sent yet; trying again")
            }
        }
    }
    warn!("content report couldn't be sent; giving up");
}
