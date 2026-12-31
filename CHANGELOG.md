# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Ari for Linux opens from the launcher. Closing its window hides it: Ari keeps running in
  the background, and opening it again brings the same window back.
- Start at Login, on by default, in Preferences. Inside Flatpak it goes through the
  Background portal. Hyprland starts nothing at login by itself, so there Preferences can
  add Ari to your Hyprland config, and switching Start at Login off takes it out again.
- Italian translation.
- The main window: a sidebar with Conversation, Timers and Alarms, Skills and Remembered.
  Timers and Alarms and Skills are empty for now.
- Type to Ari on the Conversation page. The built-in skills answer: the time, the date,
  sums and greetings. The conversation is kept when Ari restarts; "clear history" or New
  Conversation empties it.
- Ari remembers what you ask it to ("remember that…"). The Remembered page lists it, and
  each can be deleted.
- The Skills page: browse the skill registry, then install, update and remove skills, each
  with its own settings. Skills that need something Ari for Linux can't do yet are shown
  with what they need, and can't be installed. An installed skill's page opens on its
  settings, then what this computer supplies for it, as Android's own settings do: the map
  for Navigation, the calendar account for Reminder. Its description is folded away below.
- Assistants: choose ChatGPT, Claude or Gemini in Preferences to answer what no skill does,
  or say yes when Ari offers one you've just installed. API keys are kept in your keyring.
  Assistants' answers show their formatting, tables included. So do answers a skill's
  language model wrote, such as Home Assistant's, from version 0.3.7 of the skill.
- Up and Down in the message field step through what you've sent before.
- Installing a skill that doesn't speak Ari's language asks first.
- Preferences: the language Ari speaks, and whether and for how long it remembers the
  conversation.
- Skills' cards show under their answers: timers count down, the weather shows its
  figures, and the buttons work. A timer rings at its time with a sound and a
  notification; Stop, Esc or typing "stop" silences it.
- Alarms: Ari keeps and rings them itself. One that comes while the computer is off or
  asleep doesn't ring; a notification says it was missed.
- The Timers and Alarms page lists what's counting down and the alarms, each with a way
  to cancel it.
- Web searches, links and directions open in your browser. Preferences picks the search
  engine (DuckDuckGo by default), and the Navigation skill's page the map (OpenStreetMap by
  default).
- Skills can copy to the clipboard.
- Skills' notifications, and a daily check for skill updates that says when there are
  some.
- When no installed skill can answer but one in the store could, Ari offers it with a
  button that opens it.
- Talk to Ari: with the message field empty, the button beside it listens. Ari stops
  listening when you stop speaking, and the button stops it sooner. The microphone is
  open only while Ari listens.
- Preferences, Speech: recognise speech on this computer, through OpenAI, or through a
  server of your own. Speech models for Ari's language download from there, and a download
  that stops picks up where it left off.
- Ari answers aloud what you said to it, in a voice picked and downloaded under Speech,
  Voice: twelve British and American English voices, and Paola or Serena for Italian.
  Each can be heard before it's downloaded. It speaks a sentence at a time, so it starts
  before the whole answer is voiced. Skills that speak their answers can be installed.
- About Ari, in the main menu, with the credit each voice's licence asks for.
- The command bar: `ari-gtk --listen` opens a bar that listens, shows your words as you
  say them, then the answer with its cards, which work there. Start typing instead to ask
  in writing, or after an answer to follow up. "Open in Ari" carries on in the window, Esc
  closes it, and it closes by itself 5 seconds after Ari finishes speaking, or 10 after a
  written answer, unless the pointer is on it. On Hyprland, KDE and Sway it floats over
  everything in the top right corner; on GNOME it's a small window that GNOME places.
- A shortcut opens the command bar from anywhere. GNOME 48 and later and KDE ask you to
  accept it, suggesting Super+A, and Preferences can change it. On Hyprland, which binds
  keys in its own config, Preferences can add Super+A there and take it out again.
  Elsewhere, bind `ari-gtk --listen` to a key in your desktop's settings.
- A cloud assistant answers a typed question at more length, with lists and bold text
  where they help; a spoken answer stays one short sentence.
- Talk over Ari in a conversation ("let's talk") to cut it off. Ari takes its own voice
  out of what the microphone hears, so it doesn't answer itself or wake itself saying its
  wake phrase. Where PipeWire's echo canceller (its echo-cancel module) is set up, a
  conversation listens through that instead, with Ari playing its voice into it so it
  knows what to take out. Ari notices the echo canceller come and go.
- Dictate into the conversation's text field with the button inside it: what you say is
  typed after what's there, for you to edit and send.
- The wake word: switch on "Listen for “Hey Ari”" in Preferences, Speech, and saying
  "Hey Ari" opens the command bar and listens. Off by default, since the microphone stays
  on while it's on. A wake shows nothing until Ari has heard its name, so a false one
  goes unseen. About Ari credits openWakeWord and the Hey Ari model.
- Wake word sensitivity in Preferences, Speech: High, Medium or Low, and Tune to Your
  Voices, which listens to the room, asks you to say "Hey Ari" and a few other things, and
  sets the sensitivity for the people who use this computer.
- Tune During Normal Use, off by default: when Ari keeps waking up with nobody talking to
  it, a notification offers to make it less sensitive. Ari counts those times and records
  nothing. If it makes itself stricter, it asks two days later whether it still hears
  everyone, and can put it back as it was.
- Recordings, in Preferences, Speech, all off by default: keep false wakes, wakes, or
  everything you say to Ari, for finding out why it woke by mistake or misheard. They stay
  on this computer, only the newest are kept, and Preferences shows how many there are,
  opens their folder and deletes them.
- Devices, in Preferences: this computer's name, the devices paired with it, and pairing
  more. Pair a Phone shows a QR code for Ari on the phone to scan; Pair Another Computer
  shows an 8-digit code for the other computer to type. Paired devices find each other
  on the local network, and removing one removes it from all of them.
- Paired devices also reach each other over Bluetooth, through BlueZ, when they aren't on
  the same network: pairing, typed codes and keeping in touch all work without it.
- When this computer and a paired device both hear "Hey Ari", only one answers: the one
  you're using, or else the one that heard you most clearly. This computer counts as in
  use while it's unlocked and you've typed or moved the pointer in the last 30 seconds.
  A device you're in a conversation with keeps it, and the others stay quiet.
- Say or type "continue this on my phone" (or "move this to my Pixel") to hand the
  conversation to a paired device, which carries on from where you were. A conversation
  handed to this computer joins the end of the Conversation page, marked with the device
  it came from, and the window opens.
- Alarms and timers on standby: what's set on this computer is copied to your paired phone.
  Shut the lid, or walk away with the phone, and it rings there instead. When one is due
  with the computer awake, it rings here if you're using the computer or the phone is
  within Bluetooth range, and on the phone otherwise. A timer that moved stays on the
  Timers and Alarms page, marked with the phone's name; cancelling it here or on the phone
  cancels it on both. One the phone rang while the computer slept isn't reported missed.
- Calendar & Tasks in Preferences, and on the page of each skill that uses it: connect a
  CalDAV server, such as Nextcloud, with an app password, and skills add reminders, tasks
  and events to its calendars and task lists. Ari knows the task lists by name, so you
  can say which one. The password is kept in your keyring.
- Skills can ask where this computer is, through the Location portal, to the nearest
  neighbourhood: "what's the weather" answers for where you are. Location services must be
  on (on GNOME, Settings, Privacy, Location).
- Directions follow the Navigation skill's Navigation style. Turn-by-turn opens the
  route planner of the map chosen on the Navigation skill's page; on OpenStreetMap it
  starts from where you are and looks for the destination near you first, so "directions
  to the airport" routes you to your nearest one. Ari tells OpenStreetMap your position to about 100
  metres, and without location services the planner opens with only the destination.
  "Open in my default maps app" shows the place in the app that opens `geo:` links (on
  KDE, Default Applications, Map), or on the chosen map in the browser if there's none.
- Skills sign in through the browser (`ari::authorize`), from buttons such as Home
  Assistant's Sign in: Ari opens the service's sign-in page, says it's waiting, with
  Cancel, and takes the sign-in back when heyari.dev's callback page hands it to Ari's
  `dev.heyari.ari` link type, which Ari's launcher entry claims.
- Skill settings the skill fills or checks itself: dropdowns whose choices come from the
  skill, such as Home Assistant's conversation agents, with Retry when it can't get them,
  and a row under a field the skill can check, such as Home Assistant's token, saying
  whether it works.
- The Music skill can be installed. Ari looks for Spotify's app, however it was installed,
  and "play … on Spotify" plays the song there once the skill has your Spotify Client ID
  and you've signed in, in its settings.
- An assistant on this computer: pick On This Computer under Assistant in Preferences, then
  Small, Medium or Large, each downloaded once. It answers what no skill does, offline,
  and nothing you ask leaves the computer.
- Apple Music plays through Cider, the Apple Music app for Linux. With Cider installed, the
  Music skill's page takes Cider's access key, and "play … on Apple Music" asks Cider to find
  the song and play it, starting Cider first if it isn't running. Apple makes no Linux app,
  and Tidal, Deezer and Amazon Music don't either.
- A switch for each music service on the Music skill's page. Those with an app here start
  switched on. One switched on without an app, such as Tidal, opens in the browser, and the
  default service list says which play in an app and which on the web. Spotify's settings
  and Cider's key show while their service is on.
- Set Up Ari: a fresh install opens on a few pages that pick the language, how Ari
  recognises speech and its voice, the assistant, and the shortcut. The microphone page
  shows a bar that moves when Ari hears you, with the wake word off until you switch it on.
  The last page says how to ask your first question. Picking Cloud as the assistant ends
  with Browse Assistants, which opens Skills on just the registry's assistants, and the
  conversation reminds you until an assistant is picked. Set Up Ari in the main menu runs
  the pages again.
- An empty conversation, as on Android: with no skills but assistants, Ari says it's bare
  and offers the skills; with some, it greets you, by name once it knows it, and offers
  "Remember my name" and a phrase from each of a few skills, a different few each time.
  It offers to chat once an assistant is set up and ready.
  Remembered and Skills say what goes there, Skills with a button to browse the registry,
  and say so when the registry can't be reached.
- Update All on Skills, Installed, in a bar saying how many skills can be updated and,
  while it runs, which one it's on. The update notification has Show Skills and Update
  All buttons.
- Skills and assistants go by their proper names, "Home Assistant" and "ChatGPT" rather
  than "home-assistant" and "chatgpt", in your language where the skill gives one.
- Speech models, voices and assistant models downloading show their progress above the
  conversation until they finish.
- What you typed and what you said are marked with a keyboard or a microphone.
- The sidebar has a shade of its own and a line beside it, even under themes that paint it
  the same as the window, and a button in the header bar hides and shows it.
- Cards, and the notices above the conversation, sit on a tint of the accent colour, as on
  Android, so they stand out from the window whatever the theme.
- Settings live in the sidebar: its Settings row swaps Ari's pages for the settings pages,
  under Android's headings and names, with a back arrow to Ari. Ctrl+, opens them, and
  Preferences is gone from the main menu. Remembered facts move to Settings, Conversation,
  and the wake word's sensitivity is a choice of three, each saying what it's for.
- Lists of settings and timers sit a shade off the page, so they show under themes that
  paint them the same as the window.
- Right-clicking a message, or pressing and holding it, opens Copy, Copy as Markdown for an
  assistant's formatted answer, and on Ari's messages, Read Aloud.
- Typing "/" lists Ari's commands, /clear, /remember, /forget, /forget-all and /recall,
  narrowed as you type; Up and Down move through them, and Enter or Tab takes one.
- An answer that comes with several cards shows them all, not just the first.
- Messages sit in bubbles, as on the phone: yours in the accent colour, Ari's a shade off
  the page with an accent edge. Messages a minute apart group, with Ari's face on the last
  of each run, and a gap of more than five minutes gets a divider saying how long ago it
  was.
- Cards take a colour from their kind: warnings and critical ones red, successes green. A
  timer says whether it's counting, ringing or done, and its digits and bar turn red as it
  runs out.
- The conversation asks for an API key when your assistant has none, or when speech
  recognition is set to OpenAI without one, with a button to where it goes.
- Ask a Cloud Assistant, under the on-device model in Settings, Assistant, as on Android:
  when the on-device assistant doesn't know, or a question needs live information, Ari
  offers to ask the cloud assistant you last used. It needs a cloud assistant with an API
  key, and is off until you switch it on.
- Personality, on Settings, Conversation, as on Android: describe how Ari should talk, in
  up to 500 characters, and your AI assistant's answers take that tone. Skills such as
  timers and weather keep their own words.
- Forget All beside the remembered facts, as on Android, shown while there's something to
  forget.
- Let Me Interrupt While Ari Is Speaking, on Settings, Conversation, as on Android, on by
  default.
- Wake Phrase on Settings, Wake Word: Hey Ari, OK Ari or Hey Jarvis, as on Android. Tuning
  and the false-wake offer follow the phrase you pick, and Listen for the Wake Word no
  longer names Hey Ari.
- Ignore Wakes with No Speech, on by default, for when Ari stops hearing you.
- The on-device models list Android's facts, laid out as on Android: an icon beside the
  download and installed size and beside the memory while answering, five-step bars for
  speed and accuracy, and a key to the icons above the models. The memory line turns
  amber for a squeeze and red for too big, and the list says how much memory this
  computer has. A download shows how much has come of how much.
- "Want a Cloud Assistant?" on Settings, Assistant, while no cloud assistant is installed,
  with Browse Skills.
- A Debug page in Settings lists this computer's details, its system, memory and
  processor, Ari's and the engine's versions and how Ari is set up, with Copy for pasting
  into a bug report.
- Each on-device model says whether it suits this computer's memory, as on Android, and
  the one recommended is the most capable that fits. One that's a squeeze asks before it
  downloads, and one too big can't be downloaded.
- Back Up Settings on Settings, General, as on Android: export your settings and skills to
  a file, or import one. It's the same file Android writes, so a phone's backup loads
  here. API keys and sign-ins are left out, and a phone's file leaves this computer's own
  settings, such as the CalDAV account and Reminder's task list, as they are. Importing
  starts downloading the speech model, assistant model and voice the settings use, and a
  skill's setting the file leaves out goes back to its default.
- Auto-Update in Settings, as on Android: once a day Ari looks for newer versions of the
  speech and assistant models it uses, and a notification tells you when there's one.
  Nothing downloads until you press Update, a version can be skipped, and the old model
  keeps working until the whole of the new one is in. The two switches travel with the
  settings backup.
- What's New, shown once after an update with the main changes and a link to the full
  changelog. A fresh install doesn't show it.
- A model, voice or speech model downloading can be cancelled, and downloading it again
  carries on where it stopped. Downloaded speech and assistant models can be deleted, as on
  Android, to free the room they take.
- Record Wake Word Samples on Settings, Debug, as on Android: name whose voice it is, say
  where you're standing and what's making noise, then record the phrase several times
  from each spot. Ari counts the takes and warns when it's too quiet, and Open Folder
  shows the recordings.
- Share the recordings Ari keeps to help train it, on Settings, Developer, as on Android:
  wakes, false wakes and what you say, each off until you switch it on. Only recordings
  made after you agree are sent, every six hours, never on a metered connection or in
  power saver. Your contributor code is shown to keep, an old one can be brought over, and
  Delete My Shared Data erases what you've sent.
- Installing a skill that can't work until something is filled in, such as ChatGPT's API
  key or Home Assistant's server, opens its settings straight away. An assistant is
  offered the job once it has what it needs.
- A saved API key or password says "Saved" at the end of its field instead of showing
  dots, which looked the same whether you showed them or not. Typing a new one replaces
  it, and leaving the field empty keeps the saved one.
- A skill that needs a newer Ari isn't offered in Browse or as an update, and installing
  one says "This skill needs a newer version of Ari."
  ([ari-android#59](https://github.com/ari-digital-assistant/ari-android/issues/59))
- Report a Bug in the main menu of testing builds, as on Android. Describe what happened,
  tick which diagnostic files go with it (a log with keys and addresses taken out, a
  screenshot, the conversation, recordings), see exactly what will leave your computer,
  and it's filed as an issue on GitHub. The files are kept privately for 90 days. After a
  crash, the next start offers to report it; Crash Ari Now on the Debug page tries that
  out.
- My Reports on the Debug page lists the bug reports sent from this computer, to open on
  GitHub or withdraw. Ari tells you when someone replies to one.
- Report… on Ari's answers, and Report This Skill on a skill's page, tell the people who
  make Ari about an answer or a skill that's wrong, harmful or offensive.
- Browse on the Skills page has a search field, and Hide Installed leaves out what you
  already have. A skill's page shows its screenshots, the languages it speaks and what it
  uses on this computer, and its full description before you install it.
- The Messages skill installs, and sends on Matrix to chats that aren't encrypted.
- Your paired phone sends the texts you ask for here. A message for WhatsApp, Telegram,
  Signal, Slack or Messenger opens in its app on the phone, or waits in a notification there
  if you aren't using it, and Ari says where to finish it. With nothing here to send a
  message, Ari says what it needs before asking you anything about it.
- Loft sends your WhatsApp, Telegram, Slack and Messenger messages from this computer, with
  nothing to press. Connect it with the code it shows, under Connected Apps on the Devices
  page. Ari looks for the chat by name, asks which one if there are several, and reads the
  message back before sending. If Loft has no such chat, or can't send, your paired phone
  gets the message as before, and Ari says why. The connection is kept in your keyring.
- Matrix messages can go through Element in Loft too, encrypted chats included. Choose it
  under "Send Matrix messages" in the Messages skill's settings.
- "Send an email to Gail saying…" opens your mail app with her address and your words
  filled in, ready to send. Ari finds the address in your paired phone's contacts, or asks
  you for it.
- Skills find people in your paired phone's contacts, so "text Gail" knows which Gail and
  her number. Ari asks the phone for the name you said, never for the whole list, and only
  if Ari on the phone may see your contacts.
- Ari for Windows has started, for Windows 11 on Intel and AMD computers. So far it has the
  main window, typed chat with the built-in skills, an icon in the taskbar's corner that
  keeps Ari running once the window is closed, and Start at Login. Its other pages say that
  they aren't there yet.
