//! The alarms Ari keeps and rings itself, as no desktop has an alarm clock
//! other apps can count on. Kept on disk with the time each rings next.

use std::path::PathBuf;

use jiff::civil::Time;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::store;

/// The days an alarm can repeat on, as skills name them, Monday first.
pub const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alarm {
    pub id: u64,
    pub hour: i32,
    pub minute: i32,
    pub message: Option<String>,
    /// The days it repeats on, from [`DAYS`]. Empty: it rings once.
    pub days: Vec<String>,
    /// When it rings next, Unix ms.
    pub next_ms: i64,
}

impl Alarm {
    /// Its next ring's id, as it goes on standby on the phone: each ring is
    /// its own, since the phone takes one ring at a time.
    pub fn ring_id(&self) -> String {
        format!("alarm_{}_{}", self.id, self.next_ms)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    alarms: Vec<Alarm>,
    next_id: u64,
}

pub struct Alarms {
    path: PathBuf,
    kept: Kept,
}

impl Alarms {
    pub fn open(path: PathBuf) -> Self {
        let kept = store::load(&path);
        Self { path, kept }
    }

    /// Soonest first.
    pub fn all(&self) -> &[Alarm] {
        &self.kept.alarms
    }

    /// Set an alarm for `hour`:`minute` after `now`. None when that isn't a
    /// time of day.
    pub fn add(
        &mut self,
        now: &ZonedDateTime,
        hour: i32,
        minute: i32,
        message: Option<String>,
        days: Vec<String>,
    ) -> Option<&Alarm> {
        let days: Vec<String> = days
            .into_iter()
            .map(|day| day.to_lowercase())
            .filter(|day| DAYS.contains(&day.as_str()))
            .collect();
        let next_ms = next_after(now, hour, minute, &days)?;
        self.kept.next_id += 1;
        let alarm = Alarm {
            id: self.kept.next_id,
            hour,
            minute,
            message,
            days,
            next_ms,
        };
        self.kept.alarms.push(alarm);
        self.sort();
        let id = self.kept.next_id;
        self.kept.alarms.iter().find(|a| a.id == id)
    }

    pub fn remove(&mut self, id: u64) -> Option<Alarm> {
        let at = self.kept.alarms.iter().position(|a| a.id == id)?;
        Some(self.kept.alarms.remove(at))
    }

    /// The phone took over ring `ring`: a one-off alarm goes, a repeating
    /// one is set for the ring after, in `zone`. False when no alarm rings
    /// then.
    pub fn taken(&mut self, ring: &str, zone: &TimeZone) -> bool {
        let Some(at) = self.kept.alarms.iter().position(|a| a.ring_id() == ring) else {
            return false;
        };
        let alarm = &mut self.kept.alarms[at];
        let next = Timestamp::from_millisecond(alarm.next_ms)
            .ok()
            .map(|rung| rung.to_zoned_datetime(zone.clone()))
            .and_then(|rung| next_after(&rung, alarm.hour, alarm.minute, &alarm.days));
        match next {
            Some(next_ms) if !alarm.days.is_empty() => alarm.next_ms = next_ms,
            _ => {
                self.kept.alarms.remove(at);
            }
        }
        self.sort();
        true
    }

    /// Take out the alarms due by `now`, setting each repeating one for its
    /// next day. What they were when due.
    pub fn due(&mut self, now: &ZonedDateTime) -> Vec<Alarm> {
        let now_ms = now.timestamp().as_millisecond();
        let (due, mut kept): (Vec<Alarm>, Vec<Alarm>) = std::mem::take(&mut self.kept.alarms)
            .into_iter()
            .partition(|a| a.next_ms <= now_ms);
        for alarm in &due {
            if alarm.days.is_empty() {
                continue;
            }
            if let Some(next_ms) = next_after(now, alarm.hour, alarm.minute, &alarm.days) {
                kept.push(Alarm {
                    next_ms,
                    ..alarm.clone()
                });
            }
        }
        self.kept.alarms = kept;
        self.sort();
        due
    }

    fn sort(&mut self) {
        self.kept.alarms.sort_by_key(|a| a.next_ms);
    }

    pub fn save(&self) {
        if let Err(error) = store::save(&self.path, &self.kept) {
            warn!(%error, path = %self.path.display(), "couldn't save the alarms");
        }
    }
}

/// The first `hour`:`minute` after `now`, in `now`'s time zone, on one of
/// `days` when there are any, as Unix ms. None when it isn't a time of day.
pub fn next_after(now: &ZonedDateTime, hour: i32, minute: i32, days: &[String]) -> Option<i64> {
    let time = Time::new(hour.try_into().ok()?, minute.try_into().ok()?, 0, 0).ok()?;
    (0..=7).find_map(|offset| {
        let day = now.date().checked_add(offset.days()).ok()?;
        let at = day
            .to_datetime(time)
            .to_zoned_datetime(now.time_zone().clone())
            .ok()?;
        let weekday = DAYS[at.weekday().to_monday_zero_offset() as usize];
        let on_day = days.is_empty() || days.iter().any(|d| d == weekday);
        (at > *now && on_day).then(|| at.timestamp().as_millisecond())
    })
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    /// Wednesday 25 November 2026, `hour`:`minute`, UTC.
    fn wednesday(hour: i8, minute: i8) -> ZonedDateTime {
        november(25, hour, minute)
    }

    fn november(day: i8, hour: i8, minute: i8) -> ZonedDateTime {
        date(2026, 11, day)
            .at(hour, minute, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
    }

    fn at(day: i8, hour: i8, minute: i8) -> i64 {
        november(day, hour, minute).timestamp().as_millisecond()
    }

    fn days(list: &[&str]) -> Vec<String> {
        list.iter().map(|d| d.to_string()).collect()
    }

    #[test]
    fn a_one_off_rings_later_today_or_else_tomorrow() {
        assert_eq!(next_after(&wednesday(6, 0), 7, 0, &[]), Some(at(25, 7, 0)));
        assert_eq!(next_after(&wednesday(8, 0), 7, 0, &[]), Some(at(26, 7, 0)));
        // At the very minute, it's tomorrow's.
        assert_eq!(next_after(&wednesday(7, 0), 7, 0, &[]), Some(at(26, 7, 0)));
    }

    #[test]
    fn a_repeating_alarm_rings_on_its_next_day() {
        assert_eq!(
            next_after(&wednesday(8, 0), 7, 0, &days(&["mon", "fri"])),
            Some(at(27, 7, 0))
        );
        assert_eq!(
            next_after(&wednesday(6, 0), 7, 0, &days(&["wed"])),
            Some(at(25, 7, 0))
        );
        // Wednesday's has gone, so it's next week's.
        assert_eq!(
            next_after(&wednesday(8, 0), 7, 0, &days(&["wed"])),
            Some(at(25, 7, 0) + 7 * 24 * 3_600_000)
        );
    }

    #[test]
    fn a_time_that_isn_t_one_sets_nothing() {
        assert_eq!(next_after(&wednesday(6, 0), 24, 0, &[]), None);
        assert_eq!(next_after(&wednesday(6, 0), 7, 60, &[]), None);
        assert_eq!(next_after(&wednesday(6, 0), -1, 0, &[]), None);
    }

    #[test]
    fn due_alarms_go_unless_they_repeat_and_are_kept_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alarms.json");
        let mut alarms = Alarms::open(path.clone());
        let once = alarms
            .add(&wednesday(6, 0), 7, 0, Some("Wake up".into()), vec![])
            .unwrap()
            .id;
        let weekdays = alarms
            .add(
                &wednesday(6, 0),
                7,
                30,
                None,
                days(&["MON", "wed", "someday"]),
            )
            .unwrap()
            .clone();
        assert_eq!(weekdays.days, ["mon", "wed"]);
        alarms.add(&wednesday(6, 0), 9, 0, None, vec![]);
        alarms.save();

        let mut alarms = Alarms::open(path);
        let due = alarms.due(&wednesday(7, 45));
        assert_eq!(
            due.iter().map(|a| a.id).collect::<Vec<_>>(),
            [once, weekdays.id]
        );
        let left: Vec<(i32, i32, i64)> = alarms
            .all()
            .iter()
            .map(|a| (a.hour, a.minute, a.next_ms))
            .collect();
        assert_eq!(left, [(9, 0, at(25, 9, 0)), (7, 30, at(30, 7, 30))]);
    }

    #[test]
    fn a_ring_the_phone_took_ends_a_one_off_and_moves_a_repeating_alarm_on() {
        let dir = tempfile::tempdir().unwrap();
        let mut alarms = Alarms::open(dir.path().join("alarms.json"));
        let once = alarms
            .add(&wednesday(6, 0), 7, 0, None, vec![])
            .unwrap()
            .clone();
        let weekly = alarms
            .add(&wednesday(6, 0), 7, 30, None, days(&["wed"]))
            .unwrap()
            .clone();
        assert_eq!(
            once.ring_id(),
            format!("alarm_{}_{}", once.id, at(25, 7, 0))
        );

        let utc = TimeZone::UTC;
        assert!(alarms.taken(&once.ring_id(), &utc));
        assert!(alarms.taken(&weekly.ring_id(), &utc));
        // That ring has gone: the next has its own id.
        assert!(!alarms.taken(&weekly.ring_id(), &utc));
        let left: Vec<(u64, i64)> = alarms.all().iter().map(|a| (a.id, a.next_ms)).collect();
        assert_eq!(left, [(weekly.id, at(25, 7, 30) + 7 * 24 * 3_600_000)]);
    }

    #[test]
    fn a_removed_alarm_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut alarms = Alarms::open(dir.path().join("alarms.json"));
        let id = alarms.add(&wednesday(6, 0), 7, 0, None, vec![]).unwrap().id;
        assert_eq!(alarms.remove(id).map(|a| a.hour), Some(7));
        assert!(alarms.remove(id).is_none());
        assert!(alarms.all().is_empty());
    }
}
