//! Where this computer is, for skills: the Location portal, which asks
//! GeoClue. Coarse, as on the phone: to the neighbourhood.
//!
//! A fix is asked for only when a skill wants one, and kept. One that comes
//! after the skill stopped waiting is kept for the next time it asks.

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use ari_skill_loader::platform_capabilities::{LocationProvider, LocationResult, LocationStatus};
use ashpd::desktop::ResponseError;
use ashpd::desktop::location::{Accuracy, CreateSessionOptions, LocationProxy, StartOptions};
use futures_util::StreamExt;
use tokio::runtime::Handle;
use tracing::{info, warn};

/// The longest a fix is waited for in the background, whatever a skill
/// waits: GeoClue's first can take a while, scanning Wi-Fi.
const LONGEST: Duration = Duration::from_secs(60);

pub struct Location {
    tokio: Handle,
    /// The last fix, and when it came.
    last: Arc<Mutex<Option<(LocationResult, Instant)>>>,
}

impl Location {
    pub fn new(tokio: Handle) -> Self {
        Self {
            tokio,
            last: Arc::default(),
        }
    }

    /// The last fix, if it came no more than `max_age` ago.
    fn kept(&self, max_age: Duration) -> Option<LocationResult> {
        let last = self.last.lock().expect("location lock poisoned");
        last.filter(|(_, at)| at.elapsed() <= max_age)
            .map(|(fix, _)| fix)
    }
}

impl LocationProvider for Location {
    fn current(&self, max_age_ms: i64, timeout_ms: i64) -> LocationResult {
        if let Some(fix) = self.kept(millis(max_age_ms)) {
            return fix;
        }
        let (sender, receiver) = mpsc::channel();
        let last = self.last.clone();
        self.tokio.spawn(async move {
            let result = match ask().await {
                Ok(result) => result,
                Err(error) => {
                    warn!(%error, "no location from the portal");
                    LocationResult::err(status(&error))
                }
            };
            if result.status == LocationStatus::Ok {
                info!(accuracy_m = result.accuracy_m, "location fixed");
                *last.lock().expect("location lock poisoned") = Some((result, Instant::now()));
            }
            let _ = sender.send(result);
        });
        receiver
            .recv_timeout(millis(timeout_ms))
            .unwrap_or(LocationResult::err(LocationStatus::Timeout))
    }
}

fn millis(ms: i64) -> Duration {
    Duration::from_millis(ms.max(0).cast_unsigned())
}

/// One fix from the portal, in a session closed after.
async fn ask() -> ashpd::Result<LocationResult> {
    let proxy = LocationProxy::new().await?;
    let session = proxy
        .create_session(CreateSessionOptions::default().set_accuracy(Accuracy::Neighborhood))
        .await?;
    // Listening before starting, so the first fix isn't missed.
    let mut updates = proxy.receive_location_updated().await?;
    let waited = tokio::time::timeout(LONGEST, async {
        proxy
            .start(&session, None, StartOptions::default())
            .await?
            .response()?;
        Ok::<_, ashpd::Error>(updates.next().await)
    })
    .await;
    let _ = session.close().await;
    Ok(match waited {
        Err(_) => LocationResult::err(LocationStatus::Timeout),
        Ok(answer) => match answer? {
            Some(fix) => LocationResult {
                status: LocationStatus::Ok,
                lat: fix.latitude(),
                lon: fix.longitude(),
                accuracy_m: fix.accuracy(),
                timestamp_ms: i64::try_from(fix.timestamp().as_millis()).unwrap_or(0),
            },
            None => LocationResult::err(LocationStatus::Unavailable),
        },
    })
}

/// What the portal's refusal means for a skill: the user said no to Ari, or
/// there's no location to be had. The portal's NotAllowed is the second: it
/// says location services are off for every app.
fn status(error: &ashpd::Error) -> LocationStatus {
    match error {
        ashpd::Error::Response(ResponseError::Cancelled) => LocationStatus::PermissionDenied,
        _ => LocationStatus::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix() -> LocationResult {
        LocationResult {
            status: LocationStatus::Ok,
            lat: 51.5,
            lon: -0.12,
            accuracy_m: 500.0,
            timestamp_ms: 1,
        }
    }

    #[test]
    fn a_fix_is_kept_only_as_long_as_asked() {
        let location = Location {
            tokio: tokio::runtime::Runtime::new().unwrap().handle().clone(),
            last: Arc::new(Mutex::new(Some((
                fix(),
                Instant::now() - Duration::from_secs(120),
            )))),
        };
        assert_eq!(location.kept(Duration::from_secs(600)), Some(fix()));
        assert_eq!(location.kept(Duration::from_secs(60)), None);
    }

    /// Asks this computer's portal for real: `cargo test location -- --ignored`.
    /// Says how it went, never where.
    #[test]
    #[ignore]
    fn the_portal_gives_a_fix() {
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let location = Location::new(tokio.handle().clone());
        let fix = location.current(0, 30_000);
        println!("status {:?}, accuracy {} m", fix.status, fix.accuracy_m);
        assert_eq!(fix.status, LocationStatus::Ok);
        assert_eq!(location.current(600_000, 0), fix);
    }

    #[test]
    fn saying_no_is_told_apart_from_no_location() {
        assert_eq!(
            status(&ashpd::Error::Response(ResponseError::Cancelled)),
            LocationStatus::PermissionDenied
        );
        assert_eq!(
            status(&ashpd::Error::Portal(ashpd::PortalError::NotAllowed(
                "Location services disabled".into()
            ))),
            LocationStatus::Unavailable
        );
        assert_eq!(
            status(&ashpd::Error::Response(ResponseError::Other)),
            LocationStatus::Unavailable
        );
        assert_eq!(
            status(&ashpd::Error::NoResponse),
            LocationStatus::Unavailable
        );
    }
}
