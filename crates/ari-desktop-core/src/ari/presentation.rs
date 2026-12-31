//! What skills send, carried out: their actions, cards, alerts and
//! notifications, Ari's own alarms, and what a card's buttons do.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ari_core::envelope::{
    AlarmAction, AlertAction, AlertSpec, ButtonStyle, Card, CardAction, CardPress, Importance,
    MediaAction, MessageAction, NotificationSpec, PresentationEnvelope, Urgency,
};
use ari_devices::sending::DraftOutcome;
use ari_devices::standby::{Due, Item, ItemKind};
use ari_runtime::messages::{self, Delivery};
use ari_runtime::{Reply, standby};
use ari_skill_loader::platform_capabilities::LocationStatus;
use ari_voice::session::{AlertTarget, CardButton, CardTarget, InterceptTargets};
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use serde_json::{Value, json};
use tracing::{info, warn};

use super::Ari;
use crate::alarms::Alarm;
use crate::alerts::{self, Sounding};
use crate::cider::{self, Cider};
use crate::conversation::Attachment;
use crate::i18n::gettext;
use crate::links::{SEARCH_ENGINES, directions, geo, link, place, wants_position};
use crate::main_loop::background;
use crate::media::{self, Command, Outcome};
use crate::now_ms;
use crate::platform::{Action, Notification, Opened, Place, Priority};

/// How late a deadline can be noticed and still ring. Later than this, the
/// computer was asleep or off when it came, so it's reported missed.
const LATE_MS: i64 = 60_000;

/// How long an alarm rings for unless it's stopped.
const ALARM_RINGS_MS: i64 = 5 * 60_000;

/// The skill that sets alarms, whose they are on the phone.
const ALARM_SKILL: &str = "dev.heyari.alarm";

/// How long Cider gets to start and sign in before a song is asked of it.
const CIDER_STARTS: Duration = Duration::from_secs(30);

/// What running an envelope came to.
pub(super) struct Ran {
    /// What Ari says.
    pub text: String,
    /// What the conversation shows instead, when the skill words it apart.
    pub display: Option<String>,
    /// The conversation's words as markdown, when a model behind the skill
    /// formatted them.
    pub markdown: Option<String>,
    pub attachments: Vec<Attachment>,
    /// Its `run_utterance`, for a card's cancel to send on to the engine.
    pub then: Option<String>,
}

impl Ran {
    fn said(text: String) -> Self {
        Self {
            text,
            display: None,
            markdown: None,
            attachments: Vec::new(),
            then: None,
        }
    }
}

/// What pressing a card's button came to.
pub(super) enum Pressed {
    Silent,
    Spoken {
        text: String,
        attachments: Vec<Attachment>,
    },
}

impl Pressed {
    fn saying(speak: Option<String>) -> Self {
        match speak.filter(|s| !s.trim().is_empty()) {
            Some(text) => Self::Spoken {
                text,
                attachments: Vec::new(),
            },
            None => Self::Silent,
        }
    }
}

impl Ari {
    /// Carry out skill `skill_id`'s envelope `json`, which comes as Rust's
    /// `ari_core::envelope` reads it. The skill's `speak` wins over what Ari
    /// would say about an action, but never stops the action happening.
    pub(super) async fn run_envelope(self: &Rc<Self>, json: &str, skill_id: &str) -> Ran {
        let value: Value = serde_json::from_str(json).unwrap_or(Value::Null);
        let Some(envelope) = PresentationEnvelope::from_value(&value, skill_id) else {
            warn!(skill_id, json, "an envelope Ari can't read");
            return Ran::said(gettext("I couldn't understand that action."));
        };
        let mut said = None;
        if envelope.launch_app.is_some() {
            said = Some(gettext("I can't open apps on this computer."));
        }
        if let Some(query) = &envelope.search {
            said = Some(if query.trim().is_empty() {
                gettext("What would you like me to search for?")
            } else {
                let engine = self.settings.string("search-engine");
                self.open(
                    link(&SEARCH_ENGINES, &engine, query),
                    gettext("I couldn't open the search."),
                );
                gettext("Searching for {}.").replace("{}", query)
            });
        }
        if let Some(url) = &envelope.open_url {
            self.open(url.clone(), gettext("I couldn't open that link."));
            said = Some(gettext("Opening that link."));
        }
        if let Some(service) = &envelope.unsendable {
            said = Some(self.no_way_to_send(service));
        }
        if let Some(media) = &envelope.media {
            said = Some(self.media(media).await);
        }
        if let Some(navigate) = &envelope.navigate {
            let maps = self.settings.string("maps");
            // Turn-by-turn is a route, which a `geo:` link can't ask for.
            if navigate.mode.as_deref() == Some("turn_by_turn") {
                let here = if wants_position(&maps) {
                    self.here().await
                } else {
                    None
                };
                self.open(
                    directions(&maps, &navigate.destination, here),
                    gettext("I couldn't open the map."),
                );
            } else {
                self.main_loop
                    .spawn(self.clone().show_place(maps, navigate.destination.clone()));
            }
        }
        if let Some(message) = &envelope.message {
            said = Some(self.message(message).await);
        }
        if envelope.reply.is_some() {
            said = Some(gettext("I can't send that message from this computer."));
        }
        if let Some(text) = &envelope.clipboard_text {
            self.system.copy(text);
        }
        if let Some(alarm) = &envelope.alarm
            && let Err(failed) = self.alarm(alarm)
        {
            return Ran::said(failed);
        }
        let attachments = if envelope.has_presentation() {
            self.apply(&envelope, &value, skill_id)
        } else {
            Vec::new()
        };
        Ran {
            text: envelope.speak.or(said).unwrap_or_default(),
            display: envelope.display,
            markdown: envelope.markdown,
            attachments,
            then: envelope.run_utterance,
        }
    }

    /// Open `url` in the user's browser, saying `failed` in the conversation
    /// if it can't be.
    fn open(self: &Rc<Self>, url: String, failed: String) {
        let opening = self.system.open_link(&url);
        let ari = self.clone();
        self.main_loop.spawn(async move {
            let Opened::Failed(error) = opening.await else {
                return;
            };
            // Not the whole of it: an email's holds the message.
            let scheme = url.split(':').next();
            warn!(error, scheme, "couldn't open a link");
            ari.add(false, failed, None);
            ari.log.borrow().save();
        });
    }

    /// Show `destination` in the maps app the computer opens `geo:` links
    /// with, or on the map named `maps` in the browser when there isn't one.
    async fn show_place(self: Rc<Self>, maps: String, destination: String) {
        // A link nothing opens isn't always an error, so ask first.
        if self.system.opens("geo").await {
            match self.system.open_link(&geo(&destination)).await {
                Opened::Yes | Opened::Dismissed => return,
                Opened::Failed(error) => warn!(error, "the maps app didn't open the geo: link"),
            }
        }
        let here = if wants_position(&maps) {
            self.here().await
        } else {
            None
        };
        self.open(
            place(&maps, &destination, here),
            gettext("I couldn't open the map."),
        );
    }

    /// Where the user is, as latitude and longitude, if the system says
    /// within a few seconds. A fix up to ten minutes old will do: a computer
    /// rarely moves far while it's being asked for directions.
    async fn here(&self) -> Option<(f64, f64)> {
        let location = self.engine.location.clone();
        let fix = background(move || location.current(600_000, 5_000))
            .await
            .ok()?;
        (fix.status == LocationStatus::Ok).then_some((fix.lat, fix.lon))
    }

    /// Open `message` in the mail app if it's an email, send it through the
    /// app here that has its chat, or else through a paired phone. What to
    /// say, going by what they did rather than what the skill asked for.
    async fn message(self: &Rc<Self>, message: &MessageAction) -> String {
        if let Some(link) = messages::email_link(message) {
            self.open(link, gettext("I couldn't open your mail app."));
            return gettext("Your email is ready in your mail app. Press send there.");
        }
        let service = message.service.as_deref().unwrap_or_default();
        if let Some(chat) = &message.chat
            && let Some(messenger) = &self.engine.messenger
        {
            let sent = messenger
                .clone()
                .send(service, chat.clone(), message.text.clone());
            return match sent.await {
                Ok(()) => sent_to(message),
                Err(why) => why,
            };
        }
        let said = self.message_by_phone(message, service).await;
        match &message.detour {
            Some(why) => format!("{said} {why}"),
            None => said,
        }
    }

    async fn message_by_phone(&self, message: &MessageAction, service: &str) -> String {
        let Some(devices) = self.devices.get() else {
            return gettext("I can't send that message from this computer.");
        };
        let (phone, outcome) = match devices.send(message.clone()).await {
            Some(Delivery::OnPhone { phone, outcome }) => (phone, outcome),
            Some(Delivery::Unconfirmed) | None => {
                return gettext(
                    "I couldn't confirm your message went. Check your phone before asking again, because it may still go.",
                );
            }
            Some(Delivery::OutOfTouch { phone }) => {
                return gettext("I can't reach {}, so your message hasn't gone.")
                    .replace("{}", &phone);
            }
            Some(Delivery::NoPhone) => {
                return self.no_way_to_send(service);
            }
        };
        match outcome {
            DraftOutcome::Sent => sent_to(message),
            // Translators: {app} is a messaging app, {phone} the user's phone.
            DraftOutcome::Ready { app } => {
                gettext("Your message is ready in {app} on {phone}. Press send there.")
                    .replace("{app}", &app)
                    .replace("{phone}", &phone)
            }
            DraftOutcome::Pick { app: Some(app) } => {
                gettext("Your message is ready in {app} on {phone}. Choose who it's for there.")
                    .replace("{app}", &app)
                    .replace("{phone}", &phone)
            }
            DraftOutcome::Pick { app: None } => {
                gettext("Your message is ready on {}. Choose where to send it there.")
                    .replace("{}", &phone)
            }
            DraftOutcome::Waiting => {
                gettext("Your message is waiting on {}. Tap its notification to finish it.")
                    .replace("{}", &phone)
            }
            DraftOutcome::NotInstalled { app } => {
                gettext("{app} isn't on {phone}, so your message hasn't gone.")
                    .replace("{app}", &app)
                    .replace("{phone}", &phone)
            }
            DraftOutcome::Failed => {
                gettext("{} couldn't get your message ready.").replace("{}", &phone)
            }
        }
    }

    async fn media(&self, media: &MediaAction) -> String {
        if media.action == "play" {
            return match &media.query {
                None => gettext("What would you like me to play?"),
                Some(query) if media.service.as_deref() == Some("apple_music") => {
                    self.play_on_apple_music(query.clone()).await
                }
                Some(_) => gettext("I can't play music by name on this computer."),
            };
        }
        let Some(command) = media::command(media) else {
            warn!(action = media.action, "a media action Ari can't carry out");
            return String::new();
        };
        match self.system.control_media(command).await {
            Outcome::Done => match command {
                Command::Pause => gettext("Paused."),
                Command::Play => gettext("Resumed."),
                Command::Next => gettext("Skipped."),
                Command::Previous => gettext("Going back."),
                Command::Stop => gettext("Stopped."),
                Command::Mute => gettext("Muted."),
                Command::Unmute => gettext("Unmuted."),
                Command::Volume(_) | Command::Louder(_) => String::new(),
            },
            Outcome::VolumeAt(level) => {
                gettext("Volume set to {}%.").replace("{}", &level.to_string())
            }
            Outcome::NothingPlaying => gettext("Nothing's playing right now."),
            Outcome::Failed(error) => {
                warn!(error, "the media player didn't answer");
                gettext("The media player didn't answer.")
            }
        }
    }

    /// With no phone paired, what a message by `service` takes.
    fn no_way_to_send(&self, service: &str) -> String {
        self.engine
            .messenger
            .as_ref()
            .and_then(|messenger| messenger.needs(service))
            .unwrap_or_else(|| {
                gettext(
                    "Your phone has to send that one. Pair it with this computer in Settings, under Devices.",
                )
            })
    }

    /// Find `query` on Apple Music and play it in Cider, starting Cider
    /// first when it isn't running. What to say.
    async fn play_on_apple_music(&self, query: String) -> String {
        let (skill, key) = cider::KEY;
        let key = self
            .engine
            .settings
            .get(skill, key)
            .filter(|key| !key.is_empty());
        let has_key = key.is_some();
        let cider = match Cider::new(key) {
            Ok(cider) => Arc::new(cider),
            Err(error) => {
                warn!(?error, "couldn't make a client for Cider");
                return gettext("Cider couldn't play that.");
            }
        };
        let checking = cider.clone();
        let running = background(move || checking.check()).await;
        let wait = if let Ok(Err(cider::Error::NotRunning)) = running {
            let opened = self.system.open_link("cider://").await;
            if opened != Opened::Yes {
                warn!(?opened, "couldn't start Cider");
                return gettext("I couldn't start Cider.");
            }
            CIDER_STARTS
        } else {
            Duration::ZERO
        };
        let played = background(move || cider.play(&query, wait))
            .await
            .unwrap_or_else(|_| Err(cider::Error::Failed("the search panicked".to_string())));
        match played {
            // Translators: a song now playing, by name and singer.
            Ok(song) => gettext("Playing {title} by {artist} on Apple Music.")
                .replace("{title}", &song.title)
                .replace("{artist}", &song.artist),
            Err(cider::Error::NotRunning) => {
                gettext("Cider didn't answer. Check that its API is on in Cider's settings.")
            }
            Err(cider::Error::Refused) if has_key => gettext(
                "Cider turned down Ari's access key. Make a new one in Cider and add it on the Music skill's page.",
            ),
            Err(cider::Error::Refused) => gettext(
                "Cider wants an access key. Make one in Cider and add it on the Music skill's page.",
            ),
            Err(cider::Error::NotFound) => gettext("I couldn't find that on Apple Music."),
            Err(cider::Error::Failed(error)) => {
                warn!(error, "Cider couldn't play a song");
                gettext("Cider couldn't play that.")
            }
        }
    }

    /// Set an alarm, or show them. What to say instead when it can't be set.
    fn alarm(self: &Rc<Self>, alarm: &AlarmAction) -> Result<(), String> {
        match alarm.op.as_str() {
            "set" => {
                let (Some(hour), Some(minute)) = (alarm.hour, alarm.minute) else {
                    return Err(gettext("I couldn't set that alarm."));
                };
                let set = self
                    .alarms
                    .borrow_mut()
                    .add(
                        &ZonedDateTime::now(),
                        hour as i32,
                        minute as i32,
                        alarm.message.clone(),
                        alarm.days.clone(),
                    )
                    .is_some();
                if !set {
                    return Err(gettext("I couldn't set that alarm."));
                }
                self.alarms.borrow().save();
                self.schedule();
                self.show_timers();
            }
            "show" => self.screen.open(Place::Timers),
            op => warn!(op, "an alarm action Ari doesn't know"),
        }
        Ok(())
    }

    /// Apply the envelope's dismissals, cards, notifications and alerts.
    /// What shows under the answer: each card, and a skill suggested.
    fn apply(
        self: &Rc<Self>,
        envelope: &PresentationEnvelope,
        value: &Value,
        skill_id: &str,
    ) -> Vec<Attachment> {
        for id in &envelope.dismiss_cards {
            self.remove_card(id);
        }
        for id in &envelope.dismiss_notifications {
            self.dismiss_notification(id);
        }
        for id in &envelope.dismiss_alerts {
            self.stop_alert(id);
        }
        let put = self.cards.borrow_mut().put(value, skill_id);
        self.cards.borrow().save();
        for card in &put {
            self.refresh_card(&card.id);
        }
        for notification in &envelope.notifications {
            self.notify(notification);
        }
        for alert in &envelope.alerts {
            self.sound(alert.clone());
        }
        self.schedule();
        let cards = put.iter().map(|card| Attachment::Card {
            id: card.id.clone(),
        });
        let suggestion = envelope
            .suggest_skill
            .as_ref()
            .map(|s| Attachment::Suggestion {
                id: s.id.clone(),
                name: s.name.clone(),
            });
        cards.chain(suggestion).collect()
    }

    /// The label of the Stop button for the alert `card` waited on, while it
    /// rings.
    pub(super) fn ringing(&self, card: &Card) -> Option<String> {
        card.on_complete
            .as_ref()
            .and_then(|complete| complete.alert.as_ref())
            .filter(|alert| self.sounding.borrow().contains_key(&alert.id))
            .map(stop_label)
    }

    /// Button `button` on card `card` was clicked: what it answers shows in
    /// the conversation.
    pub fn tap(self: &Rc<Self>, card: &str, button: &str) {
        let (ari, card, button) = (self.clone(), card.to_string(), button.to_string());
        self.main_loop.spawn(async move {
            let Some(Pressed::Spoken { text, attachments }) = ari.press(&card, &button).await
            else {
                return;
            };
            if !text.trim().is_empty() || !attachments.is_empty() {
                let id = ari.add(false, text, None);
                ari.attach(id, attachments);
                ari.log.borrow().save();
            }
        });
    }

    /// Press button `button_id` on card `card_id`, by click or by the words
    /// of a turn. What the press means is the engine's call
    /// (`Card::press`). None when the card or button has gone.
    pub(super) async fn press(self: &Rc<Self>, card_id: &str, button_id: &str) -> Option<Pressed> {
        let card = self.cards.borrow().get(card_id).cloned()?;
        let action = match card.actions.iter().find(|a| a.id == button_id) {
            Some(action) => action.clone(),
            // The Stop standing in for the buttons while the card's alert rings.
            None if button_id == "stop_alert" => CardAction {
                id: button_id.to_string(),
                label: String::new(),
                utterance: None,
                speak: None,
                style: ButtonStyle::Primary,
            },
            None => return None,
        };
        Some(match card.press(&action) {
            CardPress::StopAlert { alert_id } => {
                self.stop_alert(&alert_id);
                Pressed::Silent
            }
            CardPress::NoAlert => Pressed::Silent,
            CardPress::Cancel { on_cancel, speak } => {
                // The cancel envelope often sends a word back to its skill,
                // whose answer ("OK, cancelled that.") says it worked.
                let ran = self.run_envelope(&on_cancel, &card.skill_id).await;
                let answer = match ran.then.filter(|u| !u.trim().is_empty()) {
                    Some(utterance) => Some(self.respond(utterance).await.0),
                    None => None,
                };
                self.remove_card(card_id);
                Pressed::saying(answer.filter(|a| !a.trim().is_empty()).or(speak))
            }
            CardPress::Run { utterance } => {
                self.remove_card(card_id);
                let (text, attachments) = self.respond(utterance).await;
                Pressed::Spoken { text, attachments }
            }
            CardPress::Dismiss { speak } => {
                self.remove_card(card_id);
                Pressed::saying(speak)
            }
        })
    }

    /// The engine's answer to `utterance`, outside the conversation's turns,
    /// with what shows under it.
    pub(super) async fn respond(self: &Rc<Self>, utterance: String) -> (String, Vec<Attachment>) {
        match self.engine.respond(utterance).await {
            Some(Reply::Text { body, .. } | Reply::NotUnderstood { body }) => (body, Vec::new()),
            Some(Reply::Action { json, skill_id, .. }) => {
                let ran = self.run_envelope(&json, &skill_id).await;
                (ran.text, ran.attachments)
            }
            Some(Reply::Binary { mime, data }) => (
                format!("[Binary: {mime}, {} bytes]", data.len()),
                Vec::new(),
            ),
            None => {
                warn!("the engine's answer to a button panicked");
                (String::new(), Vec::new())
            }
        }
    }

    /// The sounding alerts and the cards, for the words of a turn to answer.
    pub(super) fn targets(&self) -> InterceptTargets {
        InterceptTargets {
            alerts: self
                .sounding
                .borrow()
                .values()
                .map(|sounding| AlertTarget {
                    id: sounding.spec.id.clone(),
                    stop_label: stop_action(&sounding.spec).map(|a| a.label.clone()),
                })
                .collect(),
            cards: self
                .cards
                .borrow()
                .all()
                .map(|card| CardTarget {
                    id: card.id.clone(),
                    buttons: card
                        .actions
                        .iter()
                        .map(|a| CardButton {
                            id: a.id.clone(),
                            label: a.label.clone(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    fn remove_card(self: &Rc<Self>, id: &str) {
        let Some(card) = self.cards.borrow_mut().remove(id) else {
            return;
        };
        self.cards.borrow().save();
        // Cancelled before it was due: on the phone too, if it moved there.
        if card.countdown_to_ts_ms.is_some_and(|at| at > now_ms())
            && let Some(devices) = self.devices.get()
        {
            devices.card_cancelled(id.to_string());
        }
        self.refresh_card(id);
        self.schedule();
    }

    /// Draw card `id` again wherever it shows.
    fn refresh_card(&self, id: &str) {
        self.screen.card_changed(id);
        self.show_timers();
    }

    /// Start sounding `spec`, in place of any alert with its id.
    fn sound(self: &Rc<Self>, spec: AlertSpec) {
        self.stop_alert(&spec.id);
        let sound = alerts::sound_file(
            &spec.sound,
            |reference| self.engine.asset(&spec.skill_id, reference),
            |sound| self.audio.system_sound(sound),
        );
        let stop = || Action::StopAlert(spec.id.clone());
        let own = stop_action(&spec)
            .is_none()
            .then(|| (gettext("Stop"), stop()));
        let skill = spec.actions.iter().filter_map(|action| {
            let does = match (&action.utterance, action.id.as_str()) {
                (_, "stop_alert") => stop(),
                (Some(utterance), _) => Action::Send(utterance.clone()),
                (None, _) => return None,
            };
            Some((action.label.clone(), does))
        });
        self.system.notify(
            Some(&alert_notification(&spec.id)),
            Notification {
                title: spec.title.clone(),
                body: spec.body.clone(),
                priority: Priority::Urgent,
                buttons: own.into_iter().chain(skill).collect(),
                clicked: None,
            },
        );
        let id = spec.id.clone();
        let (weak, over) = (Rc::downgrade(self), id.clone());
        let sounding = Sounding::start(
            &self.main_loop,
            &*self.audio,
            spec,
            sound.as_deref(),
            move || {
                if let Some(ari) = weak.upgrade() {
                    ari.stop_alert(&over);
                }
            },
        );
        self.sounding.borrow_mut().insert(id.clone(), sounding);
        for card in self.cards_waiting_on(&id) {
            self.refresh_card(&card.0);
        }
    }

    /// Stop alert `id`, and remove the cards that waited on it if their
    /// skill asked. False when it wasn't sounding.
    pub fn stop_alert(self: &Rc<Self>, id: &str) -> bool {
        let Some(sounding) = self.sounding.borrow_mut().remove(id) else {
            return false;
        };
        drop(sounding);
        self.system.withdraw(&alert_notification(id));
        for (card, dismiss) in self.cards_waiting_on(id) {
            if dismiss {
                self.remove_card(&card);
            } else {
                self.refresh_card(&card);
            }
        }
        true
    }

    /// Stop every sounding alert. False when none was.
    pub fn stop_alerts(self: &Rc<Self>) -> bool {
        let ids: Vec<String> = self.sounding.borrow().keys().cloned().collect();
        for id in &ids {
            self.stop_alert(id);
        }
        !ids.is_empty()
    }

    /// The cards whose deadline sounds alert `id`, each with whether it goes
    /// once the alert ends.
    fn cards_waiting_on(&self, id: &str) -> Vec<(String, bool)> {
        self.cards
            .borrow()
            .all()
            .filter_map(|card| {
                let complete = card.on_complete.as_ref()?;
                (complete.alert.as_ref()?.id == id)
                    .then(|| (card.id.clone(), complete.dismiss_card))
            })
            .collect()
    }

    /// Wake for the soonest card deadline or alarm. A wait is never longer
    /// than half a minute, as the main loop's clock stops while the computer
    /// sleeps and the deadlines are on the wall clock.
    pub(super) fn schedule(self: &Rc<Self>) {
        self.put_on_standby();
        self.deadline.take();
        let cards: Vec<i64> = self
            .cards
            .borrow()
            .pending()
            .filter_map(|c| c.countdown_to_ts_ms)
            .collect();
        let alarms = self
            .alarms
            .borrow()
            .all()
            .iter()
            .map(|a| a.next_ms)
            .collect::<Vec<_>>();
        let Some(soonest) = cards.into_iter().chain(alarms).min() else {
            return;
        };
        let wait = (soonest - now_ms()).clamp(0, 30_000) as u64;
        let weak = Rc::downgrade(self);
        let timer = self.main_loop.after(Duration::from_millis(wait), move || {
            if let Some(ari) = weak.upgrade() {
                ari.due();
            }
        });
        *self.deadline.borrow_mut() = Some(timer);
    }

    /// Deal with the card deadlines and alarms that have come: ring them, or
    /// report them missed if they came while Ari couldn't ring, unless the
    /// phone rings them or did.
    pub(super) fn due(self: &Rc<Self>) {
        if self.devices_starting.get() {
            return;
        }
        let now = now_ms();
        let due: Vec<Card> = self
            .cards
            .borrow()
            .pending()
            .filter(|card| card.countdown_to_ts_ms.is_some_and(|at| at <= now))
            .cloned()
            .collect();
        for card in &due {
            self.cards.borrow_mut().done(&card.id);
        }
        self.cards.borrow().save();
        for card in due {
            self.deciding.set(self.deciding.get() + 1);
            let ari = self.clone();
            self.main_loop
                .spawn(async move { ari.card_due(card, now).await });
        }

        let rung = self.alarms.borrow_mut().due(&ZonedDateTime::now());
        if !rung.is_empty() {
            self.alarms.borrow().save();
            for alarm in rung {
                self.deciding.set(self.deciding.get() + 1);
                let ari = self.clone();
                self.main_loop.spawn(async move {
                    let late = now - alarm.next_ms > LATE_MS;
                    let here = ari.rings_here(alarm.ring_id(), late).await;
                    ari.decided();
                    if !here {
                        return;
                    }
                    if late {
                        ari.missed(&alarm_title(&alarm));
                    } else {
                        ari.sound(alarm_alert(&alarm, ari.alarm_clock(&alarm)));
                    }
                });
            }
            self.show_timers();
        }
        self.schedule();
    }

    /// Card `card`'s deadline came by `now`: ring it here, or leave it to
    /// the phone.
    async fn card_due(self: &Rc<Self>, card: Card, now: i64) {
        let (Some(complete), Some(at)) = (&card.on_complete, card.countdown_to_ts_ms) else {
            self.decided();
            return;
        };
        let late = now - at > LATE_MS;
        let here = self.rings_here(card.id.clone(), late).await;
        self.decided();
        info!(id = card.id, late, here, "a card's deadline came");
        for id in &complete.dismiss_notifications {
            self.dismiss_notification(id);
        }
        if !here {
            // The phone rings it, or rang it while this computer slept.
            self.remove_card(&card.id);
            return;
        }
        match &complete.alert {
            Some(alert) if late => self.missed(&alert.title),
            Some(alert) => self.sound(alert.clone()),
            None => {}
        }
        // A card whose alert rings stays, for its Stop, until it ends.
        if complete.dismiss_card && (complete.alert.is_none() || late) {
            self.remove_card(&card.id);
        } else {
            self.refresh_card(&card.id);
        }
    }

    /// Whether item `id`, due now, rings on this computer rather than on the
    /// phone holding it, which can take some seconds to tell. `late`: it
    /// came while this computer slept, when all that matters is whether the
    /// phone had it.
    async fn rings_here(&self, id: String, late: bool) -> bool {
        let Some(devices) = self.devices.get().cloned() else {
            return true;
        };
        let in_use = !late && self.engine.in_use();
        devices.due(id, in_use).await == Due::Here
    }

    /// One item come due has had its ringer decided: once none is left
    /// deciding, the list on standby can go without them.
    fn decided(&self) {
        self.deciding.set(self.deciding.get().saturating_sub(1));
        self.put_on_standby();
    }

    /// Put on standby on the phones what's to ring here: each card counting
    /// down to an alert that hasn't moved to the phone, and each alarm's
    /// next ring. Sent only when it changed, and not while an item come due
    /// is being decided.
    fn put_on_standby(&self) {
        if self.deciding.get() > 0 {
            return;
        }
        let Some(devices) = self.devices.get() else {
            return;
        };
        let now = now_ms();
        let cards = self.cards.borrow();
        let timers = cards
            .standby()
            .filter_map(|(skill, card)| standby::item(ItemKind::Timer, skill, card));
        let alarms = self.alarms.borrow();
        let rings = alarms.all().iter().filter_map(|alarm| {
            let card = alarm_card(alarm, &self.alarm_clock(alarm));
            standby::item(ItemKind::Alarm, ALARM_SKILL, &card)
        });
        let items: Vec<Item> = timers.chain(rings).filter(|item| item.due > now).collect();
        if self.standby.borrow().as_ref() == Some(&items) {
            return;
        }
        info!(
            count = items.len(),
            "alarms and timers on standby on the phones"
        );
        devices.set_standby(items.clone());
        *self.standby.borrow_mut() = Some(items);
    }

    /// The phone named `by` took these alarms and timers over: a timer stays
    /// listed, marked with the phone, and doesn't ring here; an alarm's ring
    /// leaves this computer.
    pub(super) fn taken(self: &Rc<Self>, by: &str, ids: &[String]) {
        info!(by, ?ids, "the phone took over alarms and timers");
        let zone = TimeZone::system();
        let (mut timers, mut alarms) = (Vec::new(), false);
        for id in ids {
            let moved = self.cards.borrow_mut().moved(id, by);
            if moved {
                timers.push(id);
            } else {
                alarms |= self.alarms.borrow_mut().taken(id, &zone);
            }
        }
        if !timers.is_empty() {
            self.cards.borrow().save();
        }
        if alarms {
            self.alarms.borrow().save();
        }
        for id in timers {
            self.refresh_card(id);
        }
        self.schedule();
        self.show_timers();
    }

    /// A timer that moved was cancelled on the phone: press its Cancel here
    /// too, quietly.
    pub(super) fn cancelled_there(self: &Rc<Self>, id: String) {
        info!(id, "a timer that moved was cancelled on the phone");
        let ari = self.clone();
        self.main_loop.spawn(async move {
            if ari.press(&id, "cancel").await.is_none() {
                ari.remove_card(&id);
            }
        });
    }

    pub fn delete_alarm(self: &Rc<Self>, id: u64) {
        if self.alarms.borrow_mut().remove(id).is_some() {
            self.alarms.borrow().save();
            self.schedule();
            self.show_timers();
        }
    }

    /// Alarm `alarm`'s time, as this computer writes it.
    fn alarm_clock(&self, alarm: &Alarm) -> String {
        self.system.clock(alarm.hour, alarm.minute)
    }

    /// Post a skill's notification. One that stays on, such as a running
    /// timer's, goes quietly into the list rather than popping up.
    fn notify(&self, spec: &NotificationSpec) {
        let buttons = spec.actions.iter().filter_map(|action| {
            let does = match (&action.utterance, action.id.as_str()) {
                (_, "dismiss_notification") => Action::DismissNotification(spec.id.clone()),
                (Some(utterance), _) => Action::Send(utterance.clone()),
                (None, _) => return None,
            };
            Some((action.label.clone(), does))
        });
        self.system.notify(
            Some(&skill_notification(&spec.id)),
            Notification {
                title: spec.title.clone(),
                body: spec.body.clone(),
                priority: match spec.importance {
                    _ if spec.sticky => Priority::Low,
                    Importance::Min | Importance::Low => Priority::Low,
                    Importance::Default => Priority::Normal,
                    Importance::High => Priority::High,
                },
                buttons: buttons.collect(),
                clicked: None,
            },
        );
    }

    /// Take down skill notification `id`.
    pub(super) fn dismiss_notification(&self, id: &str) {
        self.system.withdraw(&skill_notification(id));
    }

    /// Say that `title` came and went while Ari couldn't ring it.
    fn missed(&self, title: &str) {
        self.system.notify(
            None,
            Notification {
                title: title.to_string(),
                body: Some(gettext("Missed while your computer was off or asleep.")),
                priority: Priority::Normal,
                buttons: Vec::new(),
                clicked: None,
            },
        );
    }
}

fn stop_action(spec: &AlertSpec) -> Option<&AlertAction> {
    spec.actions.iter().find(|a| a.id == "stop_alert")
}

/// The label of the Stop button for `alert`: its own, in its skill's words.
fn stop_label(alert: &AlertSpec) -> String {
    stop_action(alert).map_or_else(|| gettext("Stop"), |a| a.label.clone())
}

fn alarm_title(alarm: &Alarm) -> String {
    alarm.message.clone().unwrap_or_else(|| gettext("Alarm"))
}

/// The alert that rings alarm `alarm`, set for `time`.
fn alarm_alert(alarm: &Alarm, time: String) -> AlertSpec {
    AlertSpec {
        id: format!("alarm-{}", alarm.id),
        skill_id: String::new(),
        title: alarm_title(alarm),
        body: Some(time),
        urgency: Urgency::Critical,
        sound: "system.alarm".into(),
        speech_loop: None,
        auto_stop_ms: ALARM_RINGS_MS,
        // The ringing time is the limit, not how often the sound plays.
        max_cycles: i64::MAX,
        full_takeover: false,
        icon: None,
        actions: vec![AlertAction {
            id: "stop_alert".into(),
            label: gettext("Stop"),
            utterance: None,
            style: ButtonStyle::Primary,
        }],
    }
}

/// The card alarm `alarm`'s next ring is on the phone: its title and `time`,
/// counting down to the ring, with the alert this computer rings for it.
fn alarm_card(alarm: &Alarm, time: &str) -> Value {
    let id = alarm.ring_id();
    let title = alarm_title(alarm);
    json!({
        "id": id,
        "title": title,
        "subtitle": time,
        "countdown_to_ts_ms": alarm.next_ms,
        "actions": [{"id": "cancel", "label": gettext("Cancel"), "style": "destructive"}],
        "on_complete": {
            "alert": {
                "id": format!("alert_{id}"),
                "title": title,
                "body": time,
                "urgency": "critical",
                "sound": "system.alarm",
                "auto_stop_ms": ALARM_RINGS_MS,
                // The ringing time is the limit, not how often it plays.
                "max_cycles": 100_000,
                "full_takeover": true,
                "actions": [{"id": "stop_alert", "label": gettext("Stop"), "style": "primary"}],
            },
            "dismiss_card": true,
        },
    })
}

fn alert_notification(id: &str) -> String {
    format!("alert-{id}")
}

fn skill_notification(id: &str) -> String {
    format!("skill-{id}")
}

fn sent_to(message: &MessageAction) -> String {
    match &message.recipient_label {
        Some(name) => gettext("Sent your message to {}.").replace("{}", name),
        None => gettext("Sent your message."),
    }
}
