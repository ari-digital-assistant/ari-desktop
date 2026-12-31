//! The user's calendars and task lists for skills, from the CalDAV account
//! set up in Settings. Skills call on the engine's threads, so each call
//! goes to the server there; the calendars found are kept for ten minutes,
//! and Settings' pickers draw from what's kept.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use ari_skill_loader::platform_capabilities::{
    Calendar, CalendarEventRow, CalendarProvider, InsertCalendarEventParams, InsertTaskParams,
    TaskList, TaskRow, TasksProvider,
};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use tracing::{info, warn};
use uuid::Uuid;

use crate::ari::Ari;
use crate::caldav::{self, Account, Client, Collection, Due, Kind};
use crate::i18n::gettext;
use crate::main_loop::background;
use crate::{now_ms, skills};

/// Where the account's password is kept, as if a skill's secret setting.
pub(crate) const PASSWORD_KEY: (&str, &str) = ("caldav", "password");

/// How long the calendars found are trusted before asking the server again.
const FRESH: Duration = Duration::from_secs(10 * 60);

/// Told the task lists' names whenever they change, for the engine's
/// `tasks.lists` vocabulary.
type ListsChanged = Box<dyn Fn(Vec<String>) + Send + Sync>;

#[derive(Default)]
pub struct Dav {
    state: Mutex<State>,
    lists_changed: OnceLock<ListsChanged>,
}

#[derive(Default)]
struct State {
    account: Option<Account>,
    collections: Vec<Collection>,
    fetched: Option<Instant>,
    /// The address of each object skills were given an id for.
    objects: HashMap<u64, String>,
}

impl Dav {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Call `changed` with the task lists' names each time they change.
    pub fn on_lists_changed(&self, changed: impl Fn(Vec<String>) + Send + Sync + 'static) {
        let _ = self.lists_changed.set(Box::new(changed));
    }

    /// Use `account`, or none, with the calendars just found on it.
    pub fn set_account(&self, account: Option<Account>, collections: Vec<Collection>) {
        let mut state = self.state();
        let fetched = account.as_ref().map(|_| Instant::now());
        *state = State {
            account,
            collections,
            fetched,
            objects: HashMap::new(),
        };
        self.tell_lists(state);
    }

    /// Use `account`, finding its calendars later.
    pub fn set_account_unfetched(&self, account: Account) {
        *self.state() = State {
            account: Some(account),
            ..State::default()
        };
    }

    /// The server and username in use.
    pub fn account(&self) -> Option<(String, String)> {
        let state = self.state();
        let account = state.account.as_ref()?;
        Some((account.server.clone(), account.username.clone()))
    }

    /// Ask the server for the calendars again. Blocking.
    pub fn refresh(&self) -> Result<(), caldav::Error> {
        let Some(account) = self.state().account.clone() else {
            return Ok(());
        };
        let found = blocking(|| Client::new(&account)?.discover());
        let mut state = self.state();
        // The account changed while the server answered.
        if state.account.as_ref() != Some(&account) {
            return Ok(());
        }
        let collections = found?;
        info!(
            count = collections.len(),
            "calendars found on the CalDAV server"
        );
        state.collections = collections;
        state.fetched = Some(Instant::now());
        self.tell_lists(state);
        Ok(())
    }

    /// Ask the server for the calendars again, off the main loop.
    pub fn refresh_later(self: &Arc<Self>) {
        let dav = self.clone();
        background(move || {
            if let Err(error) = dav.refresh() {
                warn!(?error, "couldn't list the calendars on the CalDAV server");
            }
        });
    }

    /// The calendars and task lists last found, if the server has been
    /// asked since the account was set.
    pub fn found(&self) -> Option<Vec<Collection>> {
        let state = self.state();
        state.fetched.map(|_| state.collections.clone())
    }

    /// The calendars that take events, as kept: (id, name).
    pub fn calendars(&self) -> Vec<(u64, String)> {
        Self::named(&self.state().collections, |c| c.events)
    }

    /// The task lists, as kept: (id, name).
    pub fn task_lists(&self) -> Vec<(u64, String)> {
        Self::named(&self.state().collections, |c| c.tasks)
    }

    fn named(collections: &[Collection], keep: fn(&Collection) -> bool) -> Vec<(u64, String)> {
        collections
            .iter()
            .filter(|c| keep(c))
            .map(|c| (caldav::id(&c.url), c.name.clone()))
            .collect()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("calendar lock poisoned")
    }

    fn tell_lists(&self, state: MutexGuard<'_, State>) {
        let names = state
            .collections
            .iter()
            .filter(|c| c.tasks)
            .map(|c| c.name.clone())
            .collect();
        drop(state);
        if let Some(changed) = self.lists_changed.get() {
            changed(names);
        }
    }

    /// The account and its calendars, asking the server again first if
    /// what's kept is stale. A server that doesn't answer leaves what's kept.
    fn current(&self) -> Option<(Account, Vec<Collection>)> {
        let stale = {
            let state = self.state();
            state.account.as_ref()?;
            state.fetched.is_none_or(|at| at.elapsed() > FRESH)
        };
        if stale && let Err(error) = self.refresh() {
            warn!(?error, "couldn't list the calendars on the CalDAV server");
        }
        let state = self.state();
        Some((state.account.clone()?, state.collections.clone()))
    }

    /// The account and the calendar with `id` taking what `takes` says.
    fn collection(&self, id: u64, takes: fn(&Collection) -> bool) -> Option<(Account, Collection)> {
        let (account, collections) = self.current()?;
        let collection = collections
            .into_iter()
            .find(|c| takes(c) && caldav::id(&c.url) == id)?;
        Some((account, collection))
    }

    /// Put `ics` with `uid` into `collection` and give its id.
    fn add(&self, account: &Account, collection: &Collection, uid: &str, ics: &str) -> Option<u64> {
        let added = blocking(|| {
            Client::new(account).and_then(|client| client.put(&collection.url, uid, ics))
        });
        match added {
            Ok(href) => {
                let id = caldav::id(&href);
                self.state().objects.insert(id, href);
                Some(id)
            }
            Err(error) => {
                warn!(?error, calendar = %collection.name, "couldn't add to the CalDAV calendar");
                None
            }
        }
    }

    fn remove(&self, id: u64) -> bool {
        let found = {
            let state = self.state();
            state.account.clone().zip(state.objects.get(&id).cloned())
        };
        let Some((account, href)) = found else {
            warn!(id, "nothing known to remove");
            return false;
        };
        match blocking(|| Client::new(&account).and_then(|client| client.delete(&href))) {
            Ok(()) => {
                self.state().objects.remove(&id);
                true
            }
            Err(error) => {
                warn!(?error, "couldn't remove from the CalDAV calendar");
                false
            }
        }
    }

    /// What's on each calendar taking `kind` between `start_ms` and `end_ms`,
    /// with the calendar's id and each entry's id.
    fn query(&self, kind: Kind, start_ms: i64, end_ms: i64) -> Vec<(u64, u64, caldav::Entry)> {
        let Some((account, collections)) = self.current() else {
            return Vec::new();
        };
        let takes = |c: &Collection| match kind {
            Kind::Events => c.events,
            Kind::Tasks => c.tasks,
        };
        let read = blocking(|| {
            let client = Client::new(&account)?;
            Ok::<_, caldav::Error>(
                collections
                    .iter()
                    .filter(|c| takes(c))
                    .filter_map(|collection| {
                        match client.query(&collection.url, kind, start_ms, end_ms) {
                            Ok(objects) => Some((caldav::id(&collection.url), objects)),
                            Err(error) => {
                                warn!(?error, calendar = %collection.name, "couldn't read the CalDAV calendar");
                                None
                            }
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        });
        let read = match read {
            Ok(read) => read,
            Err(error) => {
                warn!(?error, "no CalDAV client");
                return Vec::new();
            }
        };
        let mut found = Vec::new();
        let mut state = self.state();
        for (calendar, objects) in read {
            for (href, ics) in objects {
                let id = caldav::id(&href);
                for entry in caldav::entries(&ics, kind) {
                    found.push((calendar, id, entry));
                }
                state.objects.insert(id, href);
            }
        }
        found
    }

    fn account_name(&self) -> String {
        self.state()
            .account
            .as_ref()
            .map(|account| account.username.clone())
            .unwrap_or_default()
    }
}

impl TasksProvider for Dav {
    fn is_provider_installed(&self) -> bool {
        self.state().account.is_some()
    }

    fn list_lists(&self) -> Vec<TaskList> {
        let Some((_, collections)) = self.current() else {
            return Vec::new();
        };
        let account_name = self.account_name();
        collections
            .iter()
            .filter(|c| c.tasks)
            .map(|c| TaskList {
                id: caldav::id(&c.url),
                display_name: c.name.clone(),
                account_name: account_name.clone(),
            })
            .collect()
    }

    fn insert(&self, params: InsertTaskParams) -> Option<u64> {
        let (account, collection) = self.collection(params.list_id, |c| c.tasks)?;
        let due = params.due_ms.map(|ms| {
            if params.due_all_day {
                local_date(ms).map_or(Due::At(ms), |(y, m, d)| Due::On(y, m, d))
            } else {
                Due::At(ms)
            }
        });
        let uid = Uuid::new_v4().to_string();
        let ics = caldav::task(&uid, &params.title, due, now_ms())?;
        self.add(&account, &collection, &uid, &ics)
    }

    fn delete(&self, id: u64) -> bool {
        self.remove(id)
    }

    fn query_in_range(&self, start_ms: i64, end_ms: i64, limit: u32) -> Vec<TaskRow> {
        let mut rows: Vec<TaskRow> = self
            .query(Kind::Tasks, start_ms, end_ms)
            .into_iter()
            .filter(|(_, _, entry)| (start_ms..end_ms).contains(&entry.start_ms))
            .map(|(list_id, id, entry)| TaskRow {
                id,
                title: entry.title,
                due_ms: entry.start_ms,
                due_all_day: entry.all_day,
                list_id,
            })
            .collect();
        rows.sort_by_key(|row| row.due_ms);
        rows.truncate(limit as usize);
        rows
    }
}

impl CalendarProvider for Dav {
    fn has_write_permission(&self) -> bool {
        self.state().account.is_some()
    }

    fn list_calendars(&self) -> Vec<Calendar> {
        let Some((_, collections)) = self.current() else {
            return Vec::new();
        };
        let account_name = self.account_name();
        collections
            .iter()
            .filter(|c| c.events)
            .map(|c| Calendar {
                id: caldav::id(&c.url),
                display_name: c.name.clone(),
                account_name: account_name.clone(),
                color_argb: c.color,
            })
            .collect()
    }

    fn insert(&self, params: InsertCalendarEventParams) -> Option<u64> {
        let (account, collection) = self.collection(params.calendar_id, |c| c.events)?;
        let uid = Uuid::new_v4().to_string();
        let ics = caldav::event(
            &uid,
            &params.title,
            params.start_ms,
            params.duration_minutes,
            params.reminder_minutes_before,
            now_ms(),
        )?;
        self.add(&account, &collection, &uid, &ics)
    }

    fn delete(&self, id: u64) -> bool {
        self.remove(id)
    }

    fn query_in_range(&self, start_ms: i64, end_ms: i64, limit: u32) -> Vec<CalendarEventRow> {
        let mut rows: Vec<CalendarEventRow> = self
            .query(Kind::Events, start_ms, end_ms)
            .into_iter()
            // A server that doesn't expand repeats sends each from its first.
            .filter(|(_, _, entry)| {
                entry.start_ms < end_ms && (entry.end_ms > start_ms || entry.start_ms >= start_ms)
            })
            .map(|(calendar_id, id, entry)| CalendarEventRow {
                id,
                title: entry.title,
                start_ms: entry.start_ms,
                end_ms: entry.end_ms,
                all_day: entry.all_day,
                calendar_id,
            })
            .collect();
        rows.sort_by_key(|row| row.start_ms);
        rows.truncate(limit as usize);
        rows
    }
}

/// Run `call` where reqwest's blocking client may: it panics on a thread
/// inside the Tokio runtime, as the main loop's is.
fn blocking<T: Send>(call: impl FnOnce() -> T + Send) -> T {
    if tokio::runtime::Handle::try_current().is_err() {
        return call();
    }
    std::thread::scope(|scope| scope.spawn(call).join())
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// The local date at `ms` since the epoch: skills give all-day times as
/// local midnight.
fn local_date(ms: i64) -> Option<(i32, i32, i32)> {
    let at = Timestamp::from_second(ms.div_euclid(1000)).ok()?;
    let date = at.to_zoned_datetime(TimeZone::system()).date();
    Some((date.year().into(), date.month().into(), date.day().into()))
}

/// The password kept for the calendar account.
pub fn saved_password(ari: &Ari) -> Option<String> {
    let (skill, key) = PASSWORD_KEY;
    ari.engine
        .settings
        .get(skill, key)
        .filter(|saved| !saved.is_empty())
}

/// Use the calendar account typed in, once its calendars are found, and keep
/// it. An empty `password` is the one kept already. What's on the server, and
/// what to say when the password couldn't be kept; or why it can't be used,
/// in words for the user.
pub async fn connect(
    ari: &Ari,
    server: &str,
    username: &str,
    password: &str,
) -> Result<(Vec<Collection>, Option<String>), String> {
    let password = match password.trim() {
        "" => saved_password(ari).unwrap_or_default(),
        typed => typed.to_string(),
    };
    let account = Account {
        server: server.trim().to_string(),
        username: username.trim().to_string(),
        password,
    };
    if account.server.is_empty() || account.username.is_empty() || account.password.is_empty() {
        return Err(gettext(
            "Fill in the server address, username and app password.",
        ));
    }
    let tried = account.clone();
    let collections = background(move || Client::new(&tried)?.discover())
        .await
        .unwrap_or(Err(caldav::Error::Unreachable))
        .map_err(describe)?;
    ari.settings.set_string("caldav-server", &account.server);
    ari.settings
        .set_string("caldav-username", &account.username);
    let (skill, key) = PASSWORD_KEY;
    let kept = ari
        .engine
        .settings
        .set(skill, key, &account.password, true)
        .await;
    ari.engine
        .calendar
        .set_account(Some(account), collections.clone());
    Ok((
        collections,
        kept.err().map(|error| skills::saving_failed(&error)),
    ))
}

/// Forget the calendar account. Fails with words for the user.
pub async fn forget(ari: &Ari) -> Result<(), String> {
    ari.engine.calendar.set_account(None, Vec::new());
    ari.settings.set_string("caldav-server", "");
    ari.settings.set_string("caldav-username", "");
    let (skill, key) = PASSWORD_KEY;
    ari.engine
        .settings
        .set(skill, key, "", true)
        .await
        .map_err(|error| skills::saving_failed(&error))
}

/// What `collection` holds, in words.
pub fn kind(collection: &Collection) -> String {
    match (collection.events, collection.tasks) {
        (true, true) => gettext("Calendar and task list"),
        (true, false) => gettext("Calendar"),
        _ => gettext("Task list"),
    }
}

fn describe(error: caldav::Error) -> String {
    match error {
        caldav::Error::Address => gettext("That isn't a server address."),
        caldav::Error::Unreachable => {
            gettext("Couldn't reach the server. Check the address and your connection.")
        }
        caldav::Error::SignIn => gettext("The server turned down that username and app password."),
        caldav::Error::NotCalDav => {
            gettext("Couldn't find calendars at that address. Try the server's CalDAV address.")
        }
        caldav::Error::Status(code) => {
            gettext("The server answered with error {}.").replace("{}", &code.to_string())
        }
        caldav::Error::Unreadable => gettext("Couldn't read the server's answer."),
    }
}
