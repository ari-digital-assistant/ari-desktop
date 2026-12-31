//! Ari with nothing of one system's: no windows, sound or services.

use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};

use super::*;
use crate::fake::{self, App};
use crate::now_ms;
use crate::secrets::fake::InMemory as SecretsInMemory;
use crate::secrets::{Answer, Secrets, SkillSecret};
use crate::settings::defaults;
use crate::settings::fake::InMemory;

/// Secrets that can't be read, so Ari never announces itself on the network
/// it's tested on.
struct Locked(SecretsInMemory);

impl Secrets for Locked {
    fn skill_secrets(&self) -> Answer<Vec<SkillSecret>> {
        self.0.skill_secrets()
    }
    fn keep_skill_secret(&self, secret: SkillSecret) -> Answer<()> {
        self.0.keep_skill_secret(secret)
    }
    fn pairing(&self) -> Answer<Option<String>> {
        Box::pin(async { Err("locked".to_string()) })
    }
    fn keep_pairing(&self, state: String) -> Answer<()> {
        self.0.keep_pairing(state)
    }
}

/// Run `test` on Ari, started with the cards in `envelope` from its last run.
/// One at a time: Ari's folder is the whole process's.
fn run(envelope: Value, test: impl AsyncFnOnce(Rc<Ari>, Rc<App>)) {
    static FOLDER: Mutex<()> = Mutex::new(());
    let _one = FOLDER.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = fake::folder();
    std::fs::create_dir_all(&dir).unwrap();
    let mut cards = Cards::open(dir.join("cards.json"));
    cards.put(&envelope, "dev.heyari.timer");
    cards.save();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let app = Rc::new(App::default());
    let platform = Platform {
        main_loop: MainLoop::new(|task| {
            tokio::task::spawn_local(task);
        }),
        tokio: runtime.handle().clone(),
        settings: Settings::new(InMemory::new(defaults())),
        secrets: Arc::new(Locked(SecretsInMemory::default())),
        screen: app.clone(),
        system: app.clone(),
        audio: app.clone(),
        services: fake::services(),
        installed: None,
        computer: "test".into(),
    };
    tokio::task::LocalSet::new().block_on(&runtime, async move {
        let ari = Ari::start(platform).unwrap();
        test(ari, app).await;
    });
    drop(runtime);
    std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
}

/// Wait until `done`, or fail after ten seconds.
async fn until(done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("it never happened");
}

fn timer(at_ms: i64) -> Value {
    json!({"v": 1, "cards": [{
        "id": "t1",
        "title": "Pasta",
        "countdown_to_ts_ms": at_ms,
        "on_complete": {
            "alert": {"id": "a1", "title": "Pasta timer done", "sound": "system.alarm"},
            "dismiss_card": true,
        },
    }]})
}

#[test]
fn a_typed_turn_shows_the_question_then_the_answer() {
    run(json!({}), async |ari, app| {
        ari.submit("what's 12 times 7".into());
        until(|| app.shown.borrow().len() == 2).await;
        assert_eq!(
            *app.shown.borrow(),
            [
                (true, "what's 12 times 7".to_string()),
                (false, "84".to_string())
            ]
        );
        assert_eq!(app.thinking.borrow().last(), Some(&false));
        assert_eq!(ari.messages().len(), 2);
    });
}

#[test]
fn a_timer_rings_when_it_is_due_and_stops_from_its_notification() {
    run(timer(now_ms() + 200), async |ari, app| {
        until(|| !app.posted.borrow().is_empty()).await;
        let (_, notification) = app.posted.borrow()[0].clone();
        assert_eq!(notification.title, "Pasta timer done");
        assert_eq!(*app.played.borrow(), [PathBuf::from("Alarm")]);
        assert!(ari.card("t1").is_some());

        let (label, stop) = notification.buttons[0].clone();
        assert_eq!(label, "Stop");
        ari.act(stop);
        assert!(app.posted.borrow().is_empty());
        assert!(ari.card("t1").is_none());
    });
}

#[test]
fn a_timer_that_ended_while_ari_was_not_running_is_reported_missed() {
    run(timer(now_ms() - 60 * 60 * 1000), async |ari, app| {
        until(|| !app.posted.borrow().is_empty()).await;
        let (_, notification) = app.posted.borrow()[0].clone();
        assert_eq!(notification.title, "Pasta timer done");
        assert_eq!(notification.buttons, []);
        assert!(app.played.borrow().is_empty());
        assert!(ari.card("t1").is_none());
    });
}
