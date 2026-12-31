# Ari for the desktop: plan and backlog

The Linux app: Rust, gtk4-rs and libadwaita, linking ari-engine's crates directly. One process with two windows: the main window (chat, skills, settings) opens from the launcher, and the command bar overlay opens from the shortcut or the wake word. Ari always runs in the background and starts at login by default.

The design is the merged prototype on the canvas: https://claude.ai/artifact/2ULuNmFjmPd9CMJRnNK622#play-Prototype

`[ ]` not started, `[/]` in progress, `[x]` done.

## Rules for every task

- Place each task against the engine boundary (`ari-engine/docs/architecture.md`) before writing code. Tasks marked **(engine)** land in ari-engine first, with Android switched over wherever it's affected. After Keith's phone check, both repos get their CHANGELOG entries and are committed and pushed, and CI is checked.
- Every user-facing change adds its CHANGELOG `[Unreleased]` entry in the same commit.
- On Linux, portals for everything: the Flatpak goes on FriendlyHub, not Flathub, and the sandbox still applies.
- Follow the system's light/dark choice and accent colour. Ari has no palette of its own; the orange gradient is only in the logo.
- UI strings go through gettext, English source only.
- A stage is done when Keith's check passes. The next stage starts after that.

## Stage 1: The app starts and stays running

Keith's check: Ari opens from the app grid, closing the window leaves it running, opening it again brings the same window back, and it starts at login.

- [x] Cargo workspace with the Linux app crate (`crates/ari-gtk`), plus a Justfile: `just run`, `just install-dev`, `just check`.
- [x] App ID `dev.heyari.Ari`, desktop entry, icons and AppStream metainfo.
- [x] libadwaita application that runs as a single instance: a second launch shows the existing window.
- [x] Closing the window hides it and Ari keeps running.
- [x] Start at login, on by default, with a setting to turn it off: the Background portal inside Flatpak, an XDG autostart entry outside it.
- [x] Hyprland ignores XDG autostart, so Preferences offers to add Ari to the user's Hyprland config (`hyprland.lua`, or the older `hyprland.conf`). Switching Start at Login off takes it out.
- [x] gettext set up from the first string. Italian drafted the same way as Android's, and `just check` fails if a string is untranslated.
- [x] CI: format check, clippy, tests, packaging and translations on every push (`just check` in a Fedora container).

## Stage 2: Main window and typed chat

Keith's check: "what time is it" and "what's 12 times 7" get answers in the conversation, and the conversation is still there after a restart.

- [x] Split view from the prototype: sidebar with Conversation, Timers and alarms, Skills and Remembered; Preferences as a dialog from the main menu. Pages other than Conversation stay empty until their stage.
- [x] Depend on ari-engine's crates by git revision (path override for local work), and build an `ari_runtime::Runtime` with the built-in skills, stored under the app's data directory.
- [x] Create the `VoicePipeline` with a `VoiceHost`, attach the session and the runtime, and send typed turns through `submit_text`, as Android's chat does.
- [x] Conversation view: message bubbles, streamed answers and the thinking indicator. Markdown moved to stage 3, where the cloud assistant first writes some.
- [x] Composer from the prototype: text field with the breathing ring, and a solid accent mic button that turns into Send when there's text. The mic does nothing until stage 5.
- [x] Conversation log kept on disk and reloaded on start, with "clear history" and the prototype's New Conversation button.
- [x] Remembered facts saved whenever the engine flags a change, listed on the Remembered page with delete.

## Stage 3: Skills, assistants and settings

Keith's check: install Coin flip from the Skills page and "flip a coin" answers; choose ChatGPT, enter a key, and a general question gets an answer.

- [x] Skills page: browse, install, update and remove community skills through `ari_runtime::skills`.
- [x] Each skill's settings drawn from `setting_fields` and saved through the runtime's `SettingsStore`: text, secret and select fields. The rest come with stage 8.
- [x] Assistant picker through `ari_runtime::assistants`, with API keys kept by the Secret portal (the Secret Service outside Flatpak).
- [x] Markdown in assistant answers, rendered in the conversation, tables as grids.
- [x] Up and Down in the composer step through what was sent before.
- [x] After installing an assistant when none is chosen, offer to make it the assistant. Ask before installing a skill that doesn't speak Ari's language.
- [x] App settings in GSettings.
- [x] Preferences: General (language, start at login, conversation memory) and Assistant. Voice and shortcut pages come with stage 5.
- [x] Declare the desktop's host capabilities, so skills it can't run (messaging, launching apps by name) are never offered or routed to. **(engine)** Store suggestions and Browse leave out a skill the host can't run. The desktop grants only what it runs so far, `http` and `storage_kv`; each later stage grants its own.

## Stage 4: Cards, timers, alarms and actions

Keith's check: "set a timer for one minute" shows a counting card, it rings after a minute with a notification, and Stop silences it. "Search for pecorino" opens the browser.

- [x] **(engine)** Parse the presentation envelope into Rust types in the engine. Android's `PresentationEnvelope.kt` parses it today; Android reads the engine's version through ari-ffi instead.
- [x] Cards in the conversation and the command bar: generic cards and the timer card with its countdown. Buttons go through the engine. The command bar's come with the command bar in stage 5.
- [x] Timers ring from a wall-clock deadline, so suspend doesn't stretch them. The alert sends a notification through the Notification portal, plays a sound, and stops by button, Esc or voice.
- [x] Alarms: Linux has no shared alarm clock, so Ari keeps and rings them itself. One due while the laptop is asleep doesn't ring, like any other laptop alarm, unless a paired phone has taken it over (stage 7, which moves timers too).
- [x] Timers and alarms page listing what's running, with cancel.
- [x] A daily check for skill updates, with a notification when there are some.
- [x] Store skill suggestions (`set_skill_suggestions_path`): the engine's offer of a skill that isn't installed, shown with a button that opens it. Off until actions run, since the offer is one.
- [x] Grant the capabilities as their actions land: `notifications`, `clipboard`, `critical_alert`, `alarm`, `navigation`, `media_control`.
- [x] Actions: open links and web searches through the OpenURI portal, clipboard, navigation as a map link, media controls over MPRIS, and dismissing cards, notifications and alerts. Media controls are unchecked: only the Music skill sends them, and it also needs `media_services` and `authorize` (stage 8). Sounds play through GStreamer directly, as GTK's media player broke the window's drawing.

## Stage 5: Voice from the shortcut

Keith's check: the shortcut opens the command bar, "set a timer for ten minutes for the pasta" is heard, answered aloud, and the timer card shows in the bar.

- [x] Build `libari_voice_native.so`, sherpa-onnx and ONNX Runtime for the desktop, loaded from beside the binary.
- [x] Microphone: 16 kHz mono from PipeWire or PulseAudio, pushed into the pipeline in 30 ms reads. With the wake word off, the mic is open only while Ari is listening.
- [x] `VoiceHost`: model files, locale, speech-to-text events, cloud speech-to-text settings, logs.
- [x] **(engine)** Move the choice of which speech-to-text model serves which language, and the model manifest format, out of Android's `SttModel.kt` and `ModelManifest.kt`. Downloads stay in each frontend.
- [x] Speech model downloads with progress, checksums and resume. On-device or cloud choice in Preferences.
- [x] `SessionHost` voice calls: overlay state, the cue sound, speech, capture mode, model loading.
- [x] Command bar from the prototype: layer-shell where the compositor has it, an ordinary window on GNOME. Partials while listening, answer and cards below, type to follow up, "Open in Ari", Esc closes.
- [x] Global shortcut through the GlobalShortcuts portal (GNOME 48 and later, KDE, Hyprland), plus an `ari-gtk` option to bind anywhere else.
- [x] Speech output with Piper voices through sherpa-onnx's text-to-speech. The maintained Piper (piper1-gpl) is Python only now. Both are GPL-3, like this repo. Grant `tts` with it. sherpa-onnx 2.0 dropped espeak-ng, so the engine phonemizes with espeak-ng 1.53 itself (`ari_voice::espeak`); the Flatpak needs it as a module in stage 9.
- [x] Mic button in the main window: talk from the composer, and dictate into the text field.
- [x] Barge-in only where an echo canceller is present (PipeWire's echo-cancel module), off everywhere else.
- [x] **(engine)** Tell the assistant whether its answer will be spoken or read. A typed turn is read on screen, so it can be longer and formatted; a spoken one stays one short sentence. The assistant skills' prompts change with it, through an ari-skills PR.

## Stage 6: Wake word

Keith's check: with the wake word on, "Hey Ari, what time is it" opens the command bar and answers.

- [x] Wake word setting, off by default. While it's on the mic stays open, and Preferences says so.
- [x] Wake models shipped with the app from the engine's `assets/voice`.
- [x] **(engine)** Move the sensitivity tuner's measuring out of Android's `SensitivityTuner.kt`, then build the tuning page.
- [x] False-wake count and the offer to fix it. The rules are already the engine's (`ari_voice::false_wake`); the app keeps the timestamps and raises the notification.
- [x] Wake log and opt-in debug captures, as on Android. The wake log was already written to `wake-log.txt`; with no bug reports on the desktop, it stays there.

## Stage 7: Paired devices

Keith's check: with the phone and laptop paired, "Hey Ari" near both gets one answer; "continue this on my Pixel 10" opens the conversation on the phone; an alarm or timer set on the laptop moves to the phone, with a notification, when the laptop is shut.

Every task here changes ari-android too, with its own CHANGELOG entry.

- [x] Choose the link between devices: both. One QR code pairs them, and messages go over Bluetooth or the local network, whichever is up; Bluetooth range decides where an alarm rings, and a computer without Bluetooth falls back to whether it can be reached.
- [x] **(engine)** Pairing and the messages between devices: pair once by QR code, each pair of members talking over its own encrypted session. A new device pairs with any device already in the group. Design: `ari-engine/docs/superpowers/specs/2026-12-02-paired-devices-design.md`.
- [x] Pairing screens: any device shows a QR code and the phone scans it, the device already in a group bringing the other in; a computer can also show an 8-digit code for another computer to type. Each device has a name the user can change.
- [x] **(engine)** Wake vote: every device that hears the wake word shares how well it heard it and waits a fraction of a second, and the best one answers. Losing a vote isn't a false wake. If the vote can't happen, they all answer.
- [x] **(engine)** Handoff: "continue this on <device>" sends the conversation to that device, which opens the chat with it.
- [x] **(engine)** Alarms and timers set on the desktop are copied to the paired phone, which keeps them on standby. When one is due, the desktop rings it if the phone is in Bluetooth range or someone is using the desktop (recent typing or pointer movement, screen unlocked). The phone rings it if the desktop is out of Bluetooth range or asleep, through Ari's own alert so either side can cancel it, tells the user it moved, and tells the desktop it has it when they can still talk. The phone checks when it loses contact and again shortly before each one is due.
- [x] Once an alarm or timer has moved it stays on the phone, and the desktop drops its copy when they next meet, so it never rings twice.

## Stage 8: The user's own data

Keith's check: "remind me to call the dentist tomorrow at 10" lands in his CalDAV calendar, and "what's the weather" uses where he is.

- [x] Calendar and tasks over CalDAV, with the account set up in Preferences. Task lists pushed in as the `tasks.lists` vocabulary.
- [x] Location through the Location portal.
- [x] Directions on OpenStreetMap search near where the user is: without a location, "the airport" found one in Finland. Navigation style honoured too: turn-by-turn opens the route planner, the default maps app gets a `geo:` link, with the website when nothing opens those.
- [x] Settings Ari supplies in place of the OS go on the pages of the skills that declare the capability: the map choice on Navigation's (out of Preferences), a row showing and opening the CalDAV account on Reminder's.
- [x] An installed skill's page opens on its settings, with the description and screenshots below in a collapsed section. Android too.
- [x] Skill sign-in (`ari::authorize`): open the browser and take the redirect back. heyari.dev's callback page hands a computer's sign-in to the `dev.heyari.ari` link type Ari claims. Settings `action` fields (Sign in buttons) drawn too.
- [x] Media services from the installed apps, not MPRIS, which lists only players that are running. Of the Music skill's services only Spotify has a Linux app; the OpenURI portal says whether something claims its `spotify:` links, however it was installed.
- [x] Apple Music through Cider (`cider.rs`): Apple makes no Linux app, so the frontend plays it itself. The portal says whether Cider claims `cider:` links; Cider's local API (port 10767, `apptoken` header) searches the account's storefront and plays the top song. The access key sits on the Music skill's page, kept in the keyring.
- [x] Music services switched on and off on the Music skill's page (GSettings `music-services`). Those switched on without an app are reported as `web_services`; the skill (0.3.0) fills the default service list from `media_service_details` and opens web ones in the browser.
- [x] Grant `calendar`, `tasks`, `location`, `authorize` and `media_services` as each lands, and draw the settings fields they bring: action, dynamic_select, validate, device_calendar and device_task_list.

## Stage 9: On-device assistant

Keith's check: with no cloud assistant set, a general question is answered on the laptop.

- [x] **(engine)** The desktop's on-device runtime: LiteRT-LM, as on Android, from Google's prebuilt Linux library at the version and checksum Android pins. `just litert` puts it beside the binary and `ari_llm::set_library_path` opens it there. A laptop isn't held to the phone's limits, so larger models are on the table.
- [x] Model download and the on-device model picker in Preferences: Small, Medium and Large, as on Android. A bigger tier comes later.

## Stage 10: First run

Keith's check: from a fresh install he reaches a spoken answer without opening Preferences.

- [x] First-run pages: language, assistant, speech model download, microphone, shortcut, start at login, and the Hyprland offer.
- [x] Empty states for each sidebar page.

## Stage 10.1: Better suggestions and names

Keith's check: an empty conversation suggests something worth asking from each skill, and the assistants show their proper names.

- [x] **(engine, skills)** A skill's manifest marks the example to suggest in an empty conversation, and the engine's `welcome` takes it over the first example without slots. Today the pick can be odd ("pause") or do something real ("run the good morning scene"), and with four chips at most, later skills such as Timer don't show.
- [x] Assistants show their proper names: ChatGPT is listed as "chatgpt" in Preferences and setup, the name in its manifest.
- [x] Update All on Skills, saying which skill it's on, and labelled buttons on notifications (Caelestia drew the click action as an empty button).
- [x] New Conversation on an empty conversation picks new suggestions.

## Stage 10.2: The window, settings, and catching up with Android

Keith's check: the window and settings match the prototype, and each item below works as it does on Android.

The design is the prototype on the canvas: https://claude.ai/artifact/VpLkdkaRhoH1C1xm2nVu7s (private to Keith). Screenshots of each screen are in `docs/settings-prototype/`, dark theme except `15-light-theme.png`:

- Window: [conversation](docs/settings-prototype/01-conversation.png), [main menu](docs/settings-prototype/02-main-menu.png), [sidebar hidden](docs/settings-prototype/03-sidebar-hidden.png).
- Settings: [General](docs/settings-prototype/04-settings-general.png), [Devices](docs/settings-prototype/05-settings-devices.png), [Calendar & Tasks](docs/settings-prototype/06-settings-calendar.png), [Wake Word](docs/settings-prototype/07-settings-wake-word.png), [Voice](docs/settings-prototype/08-settings-voice.png), [Conversation](docs/settings-prototype/09-settings-conversation.png), [Speech to Text](docs/settings-prototype/10-settings-speech-to-text.png), [Assistant](docs/settings-prototype/11-settings-assistant.png), [Assistant with a cloud assistant installed](docs/settings-prototype/12-settings-assistant-with-cloud.png), [Developer](docs/settings-prototype/13-settings-developer.png), [Debug](docs/settings-prototype/14-settings-debug.png), [light theme](docs/settings-prototype/15-light-theme.png).

Tasks marked **(engine?)** may have a part that belongs in the engine: settle the split with Keith before writing them.

### The window

- [x] The sidebar and the conversation run together into one block of colour, in dark and light themes alike. Give the sidebar its own shade and a dividing line, as other apps do (`crates/ari-gtk/src/window.rs`, `style.css`).
- [x] There's no button to show or hide the sidebar. Add one to the header bar, so the conversation can use the whole window; it needs `adw::OverlaySplitView` in place of `adw::NavigationSplitView`.
- [x] Timer cards, and probably some other cards, sit straight on the window background instead of in a card like on Android. Give every card the same card background (`crates/ari-gtk/src/cards.rs`).
- [x] The main menu holds Set Up Ari, Report a Bug and About Ari. Preferences leaves it, along with Ctrl+, opening a separate window.

### Settings in the sidebar

- [x] Settings are split: some pages live in the sidebar, but Preferences opens from the main menu in a separate window. Replace it with a Settings row at the foot of the sidebar that swaps the sidebar for the settings pages, with a back arrow to Ari.
- [x] The settings pages take Android's names, order and section headings, and Remembered moves out of the sidebar into Conversation.

The pages, as in the prototype:

- **App Settings**
  - General: Start at Login, Keyboard Shortcut, Language, Search With.
  - Devices: This Computer's Name, Paired Devices, Pair a Phone, Pair Another Computer.
  - Calendar & Tasks: the CalDAV account, and the calendars and task lists on the server.
- **Listening & Speech**
  - Wake Word: Listen for the Wake Word; Wake Phrase (Hey Ari, OK Ari, Hey Jarvis); Sensitivity (High, Medium, Low, each with Android's description); Tune to Your Voices; Tune During Normal Use; Ignore Wakes with No Speech.
  - Voice: Ari's voices, each with Listen.
  - Conversation: Let Me Interrupt While Ari Is Speaking; Remember Conversations; How Long Ari Remembers; Personality; the remembered facts, with Forget All.
- **AI**
  - Speech to Text: Recognise Speech, and the speech models.
  - Assistant: When No Skill Matches; the "Want a cloud assistant?" card while none is installed; On-Device Model, with Android's facts and download progress; Ask a Cloud Assistant.
- **Debug**
  - Developer: What to Record, the recordings on this computer, Why Share?, What to Share, Your Contributor Code.
  - Debug: this computer's details with Copy, My Reports, Crash Ari Now (testing builds only), Record Wake Word Samples.

### The conversation

- [x] Right-clicking a message does nothing. Add Copy, Copy as Markdown and Read Aloud, as Android's long-press has (`crates/ari-gtk/src/chat.rs`).
- [x] **(engine)** Ari's answers have no bubble and nothing shows when messages were sent. Add Android's bubbles, grouping and "5 minutes ago" dividers, with the grouping and gap rules in the engine (ari-android's `ui/conversation/MessageBubble.kt`, `MessageGrouping.kt`).
- [x] When an answer comes with several cards, only the first one shows in the conversation. Show them all (`crates/ari-gtk/src/ari/presentation.rs`, around line 381).
- [x] **(engine)** Cards are plainer than Android's: no colour by kind, no "Remaining/Ringing/Done" label on timers, and nothing turns urgent as a timer runs out. Match Android's card (ari-android's `ui/conversation/GenericCard.kt`), with the label and urgency rules in the engine.
- [x] Slash commands (/remember, /forget, /recall, /clear) don't work, and typing "/" shows no list of them. The engine already defines them (ari-engine's `crates/ari-engine/src/slash_command.rs`).
- [x] **(engine)** Answers a skill's language model wrote, such as Home Assistant's, arrive with their raw Markdown, a "- " list keeping its dashes, and aren't offered as Copy as Markdown. Let a skill mark its answer as Markdown so the engine tidies it as it does an assistant's, and have Home Assistant mark its conversation replies.
- [x] **(engine)** Nothing in the conversation says when an assistant or speech recognition needs an API key, so a missing key just fails quietly. Add the reminder notices Android shows, with the engine saying which key is missing.
- [x] With Home Assistant set up, it answers every general question, and its OpenAI agent once set timers on the Voice upstairs, so the assistant you chose never gets them. Home Assistant should take only commands and questions about the home (ari-skills' `skills/home-assistant`).

### Settings Android has and the desktop lacks

- [x] The on-device assistant never offers to pass a hard question to a cloud assistant, because the desktop has no switch for it. Add Android's "Ask a cloud assistant" switch to the Assistant page.
- [x] There's no Personality box for telling Ari how to talk. Add it, as in Android's Conversation settings.
- [x] There's no "Let me interrupt while Ari is speaking" switch; the desktop decides by itself, and only when echo cancelling is available. Give the user the switch, as Android does.
- [x] Only "Hey Ari" can wake the desktop, and there's no "Ignore wakes with no speech" switch. Offer the same wake phrases and switch as Android.
- [x] Remembered facts can only be deleted one at a time. Add a "Forget All" button (`crates/ari-gtk/src/remembered.rs`).
- [x] The on-device models show no download size, installed size, memory use, speed or accuracy, so there's no telling which one suits the computer. Show Android's model facts and download progress on the Assistant page (ari-android's `ui/components/LlmModelFacts.kt`).
- [x] A download can't be cancelled, and a downloaded model can't be deleted to free the room. Add Android's Cancel and Delete.
- [x] With no cloud assistant installed, the Assistant page doesn't say one can be added. Add Android's "Want a cloud assistant?" card with its Browse Skills button.
- [x] There's no Debug page: no list of this computer's details to copy into a bug report, and no wake word sample recorder. Add them, as on Android's Debug page.
- [x] Recordings can be kept but not shared to help train the wake word. Add the sharing Android has on its Developer page.
- [x] Settings can't be exported or imported. Add the backup Android has in General settings.

### Skills

- [x] Browsing skills has no search, no "Hide installed", no screenshots, and no full description for skills not yet installed. Match Android's Browse tab and skill page (`crates/ari-gtk/src/skills.rs`).
- [x] The Messages skill can't be installed on the desktop: it needs to send messages, look up contacts and reply to live chats, and the desktop offers none of them. Offer all three, so it installs and Matrix works as on the phone.
- [x] **(engine)** The desktop has no address book. Ask Ari on the paired phone for a person's numbers and addresses, by name only and never the whole list.
- [x] **(engine)** SMS and Signal go through the paired phone, as do WhatsApp, Telegram, Slack and Messenger when Loft isn't there. The phone sends the SMS or opens the app with the message ready, and Ari says where to finish it.
- [x] WhatsApp, Telegram, Slack and Messenger go through Loft's Connected Apps when Loft is installed and paired, with nobody pressing send, and with neither Loft nor a phone, Ari names both. Settings get a place for Loft's pairing code (`docs/ari-messaging-reply.md` in the Loft folder).
- [x] Matrix is sent by the skill itself, which can't write to encrypted chats. Offer Loft's Element as the other route.
- [x] Email opens the mail app with the address and message filled in. The address comes from the skill's remembered list, then the phone, then from asking; "Remember addresses", off by default, saves what the user types (ari-skills).
- [x] **(engine)** With no phone paired, Ari says a message needs one before asking what to say or whether to send it, not after you've said yes.
- [x] Check whether a Matrix message fails once Ari can see contacts: the skill looks the person up there first, and no contact has a Matrix entry (ari-skills, read from the code and not run).

### Updates and reports

- [x] **(engine?)** Downloaded speech and assistant models are never checked for newer versions, so they never update. Add model updates, as Android's Auto-update page has.
- [x] There's no What's New popup after an update. Add one, as Android has.
- [x] **(engine?)** The desktop has no way to report a bug, a wrong answer or a bad skill. Add Android's bug reports, My Reports, the "Ari crashed last time" prompt and the Report options on messages and skills (`docs/bug-reporting.md` in the Ari folder, ari-android's `bugreport/` and `ui/bugreport/`).

### Fixes

- [x] The Debug page has no My Reports and no Crash Ari Now, as Android's has. Add them along with the bug reports above.
- [x] The dev build has crashed 25 times with SIGSEGV (plus one SIGBUS) between 15 and 21 December 2026, and nobody has read the coredumps yet. Find out what crashes it (`coredumpctl list ari-gtk`).
- [x] **(engine?)** Talking over Ari only works with PipeWire's echo canceller, which almost no Linux system runs. Have Ari cancel its own echo from what it plays, as browsers do, so barge-in works everywhere.

## Stage 11: Windows

The Windows app is written in Rust with WinUI 3, Microsoft's own look for Windows 11, through its `windows-reactor` library. It runs on Windows 11 on Intel and AMD computers, and is built and tested on the `ari-windows` virtual machine.

All of it happens on a branch called `windows`, in ari-desktop and in ari-engine. `main` is merged into it often.

It does what the Linux app does, with the same pages, names and order, using Windows' own controls. A stage is done when Keith's check passes on that machine, and the Linux app still passes `just check`.

### Stage 11.1: Shared code

Keith's check: the Linux app still does what it did: a typed and a spoken question, installing a skill, a timer that rings, a reminder in his calendar, and exporting settings and importing them again.

- [x] Add a crate for what every desktop app does the same way (`crates/ari-desktop-core`). GTK and Linux services aren't among its dependencies, so code that needs them won't build there.
- [x] Move the parts that hardly touch GTK: downloads, the conversation log, the lists of speech models, voices and assistant models, links, alarms, and calendars (`downloads.rs`, `conversation.rs`, `store.rs`, `speech_models.rs`, `voices.rs`, `llm_models.rs`, `links.rs`, `alarms.rs`, `caldav.rs`, `calendar.rs`).
- [x] Settings and API keys go through the shared crate, which asks each app to store them. Linux keeps GSettings and the keyring, so nobody's settings are lost.
- [x] Translations work the same on every system, from the one set of files in `po/`. Linux uses the system's own translation tool today, and Windows doesn't have one (`i18n.rs`).
- [x] Move the part that runs the engine and passes on what it says (`engine.rs`, `providers.rs`).
- [x] Move what Ari keeps track of while it runs: the conversation, cards, alerts, spoken turns and false wakes (`ari.rs` and `ari/`). It asks the app for what only the app can do, such as showing a notification or opening a link.
- [x] Separate the shared rules from the screens they're mixed into: backup, model updates, sharing recordings, bug reports, sign-in, paired devices, tuning, wake word samples and skills. The screens stay in the Linux app.

### Stage 11.2: The engine on Windows

Keith's check: one command on the laptop builds Ari's command-line tool on the Windows machine, and it answers "what time is it".

- [x] A command that copies the code to the Windows machine, unfinished changes included, builds it there, starts it on the desktop and shows its log.
- [x] **(engine)** Build the engine on Windows and pass its tests there.
- [x] **(engine)** Build the voice library on Windows, for the wake word, speech recognition and Ari's voices (`native/voice`). The engine opens its files by the names Windows gives them.
- [x] Build and test the engine and the shared crate on Windows in CI, on every push.

### Stage 11.3: Main window and typed chat

Keith's check: Ari opens from the Start menu, "what time is it" gets an answer, closing the window leaves Ari in the tray, and the conversation is still there after a restart.

- [x] A prototype of the main window, the settings and the command bar in Windows' style, for Keith to approve before they're built.
- [x] The Windows app itself (`crates/ari-windows`), with `windows-reactor` fixed at one version. It's a preview whose names still change, so each update is a change of its own.
- [x] The app tells Windows that its text is UTF-8. Without that, someone whose user folder has an accent in it, such as "Zoë", gets no voice from Ari and a slower on-device assistant.
- [x] Opening Ari again shows the window that's already there.
- [x] A tray icon to open Ari, ask it something, or quit. Without one, `windows-reactor` closes the app along with its last window.
- [x] Start at login, on by default, with a setting to turn it off.
- [x] Settings kept in a file, and API keys in Windows Credential Manager.
- [x] Main window with the sidebar, the conversation and the composer, following Windows' light or dark choice and accent colour.
- [x] The conversation shows recent messages and brings in older ones on request. The library's own list for long conversations crashed in testing.
- [x] Message bubbles, time dividers, streamed answers, Markdown with tables, slash commands, the right-click menu, and suggestions while the conversation is empty.

### Stage 11.4: Skills, assistants and settings

Keith's check: install Coin flip from the Skills page and "flip a coin" answers; choose ChatGPT, enter a key, and a general question gets an answer.

- [ ] Skills page: browse, search, install, update and remove, with screenshots and each skill's settings.
- [ ] The settings pages, each added with the stage that needs it. General, Conversation and Assistant come first.
- [ ] Remembered facts, with delete and Forget All.
- [ ] Export and import settings, with files that also load on Linux and Android.
- [ ] Main Menu, with About Ari: the version, the licence and the credits.

### Stage 11.5: Cards, timers, alarms and actions

Keith's check: "set a timer for one minute" shows a counting card, it rings after a minute with a notification, and Stop silences it. "Search for pecorino" opens the browser.

- [ ] Cards in the conversation, with their colours, countdowns and buttons.
- [ ] Notifications with buttons, and alert sounds that stop by button, Esc or voice.
- [ ] Timers and alarms page.
- [ ] Actions: links, web searches, maps, email, the clipboard, and controlling what's playing.
- [ ] Skills can sign in through the browser and come back to Ari, as on Linux.
- [ ] Tell the engine what the Windows app can do as each part lands, so skills it can't run are never offered.

### Stage 11.6: Voice from the shortcut

Keith's check: the shortcut opens the command bar, "set a timer for ten minutes for the pasta" is heard, answered aloud, and the timer card shows in the bar.

- [ ] Microphone, open only while Ari is listening. If Windows' privacy settings block it, Ari says so and opens the right page.
- [ ] Speech model downloads, and the on-device or cloud choice.
- [ ] Command bar over other apps, closing on Esc or when another app is used. When the wake word opens it, Windows doesn't let it take the keyboard, so typing needs a click first.
- [ ] A shortcut that opens it from anywhere and can be changed. It starts as Win+Alt+A.
- [ ] Ari's voices, with previews.
- [ ] Mic button in the main window, and dictation into the text field.
- [ ] Talking over Ari, with the engine taking Ari's own voice out of the microphone. It needs a real microphone and speakers, which the virtual machine doesn't have.

### Stage 11.7: Wake word

Keith's check: with the wake word on, "Hey Ari, what time is it" opens the command bar and answers.

- [ ] Wake word setting, off by default, with the same phrases and sensitivity as Linux.
- [ ] Tune to Your Voices, and the offer to fix false wakes.
- [ ] Recordings, sharing them, and wake word samples.

### Stage 11.8: Paired devices

Keith's check: with the phone and the Windows machine paired, "Hey Ari" near both gets one answer; "continue this on my Pixel 10" opens the conversation on the phone; an alarm set on Windows moves to the phone when Windows shuts down.

- [ ] Pairing screens: a QR code for the phone, and a short code for another computer.
- [ ] Find other devices on the local network. Windows' firewall asks the user first, so Ari explains why before it does.
- [ ] Bluetooth, through Windows' own. Testing it on the virtual machine needs a USB Bluetooth adapter.
- [ ] Tell whether someone is using the computer, and tell the phone before it sleeps or shuts down.
- [ ] Messages and contacts through the paired phone, as on Linux.
- [ ] Keep more than about ten paired devices. Windows Credential Manager holds 2,560 bytes under one name, and all of them are saved together.

### Stage 11.9: The user's own data

Keith's check: "remind me to call the dentist tomorrow at 10" lands in his calendar, and "what's the weather" uses where he is.

- [ ] Calendar & Tasks page, with the same calendar account as Linux.
- [ ] Location, through Windows' own.
- [ ] Music in the apps that are installed, including Apple Music's own app, which Linux doesn't have.

### Stage 11.10: On-device assistant and first run

Keith's check: from a fresh install he reaches a spoken answer without opening Settings, and with no cloud assistant set a general question is answered on the computer.

- [ ] On-device assistant, with Small, Medium and Large. Google's download for Linux already includes the Windows version.
- [ ] First-run pages, as on Linux.

### Stage 11.11: Updates and reports

Keith's check: a bug report from Windows arrives with its log, and says it came from Windows.

- [ ] Report a Bug, My Reports, reporting an answer or a skill, and the offer to report a crash.
- [ ] Debug page with this computer's details.
- [ ] Updates for skills and models, and What's New.

### Stage 11.12: Installer

Keith's check: Ari installs on a Windows machine with nothing else on it, passes the checks above, and uninstalls cleanly.

- [ ] Choose how people get it: the Microsoft Store, Windows' `winget`, a download from heyari.dev, or more than one (ask Keith). It decides how updates arrive and who signs it.
- [ ] An installer that carries everything Ari needs, Microsoft's C++ runtime included, and adds the Start menu entry and the sign-in link.
- [ ] Sign it, so Windows doesn't warn people that Ari comes from an unknown publisher.

## Stage 12: macOS

## Stage 13: Packaging and release

Keith's check: Ari installs from FriendlyHub and passes the checks of stages 1 to 10 inside the sandbox.

- [ ] Flatpak build of every dependency from source (ONNX Runtime, sherpa-onnx, TFLite Micro), except LiteRT-LM: Google's prebuilt library, pinned by version and checksum.
- [ ] Flatpak manifest.
- [ ] Sandbox pass: every feature works through portals with only the permissions the manifest grants. The Hyprland offer needs `--filesystem=xdg-config/hypr`, or falls back to showing the line to copy. Barge-in has to find PipeWire's echo canceller through PulseAudio's device list, the only one the sandbox sees: checked on the host, not yet inside it. Paired devices over Bluetooth talk to BlueZ on the system bus, so the manifest needs `--system-talk-name=org.bluez`; there's no portal for it. Loft's Connected Apps need `--talk-name=chat.loft.Loft`. The wake vote reads logind's `LockedHint` (`--system-talk-name=org.freedesktop.login1`) and, on GNOME, Mutter's idle monitor (`--talk-name=org.gnome.Mutter.IdleMonitor`).
- [ ] AppStream release notes and screenshots.
- [ ] Release process: version tags, and CHANGELOG `[Unreleased]` turned into the version.
- [ ] Publish on FriendlyHub.

## Not in this plan

- Messaging and contacts: no desktop skill needs them yet.

## After Ari desktop is available on Linux, Windows and macOS

- [ ] Add support for more music services (native apps on Windows/macOS, 3rd party apps on Linux).
