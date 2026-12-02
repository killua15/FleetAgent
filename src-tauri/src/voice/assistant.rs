//! Runs the bubble: one thread that owns the [`Conversation`], takes messages
//! one at a time and carries out what it asks for.
//!
//! It lives here rather than in the webview because the main window may be
//! hidden, and macOS slows the timers of a hidden webview.

use super::conversation::{self, Conversation, Effect, Event, Row, State};
use super::hotkeys::Hotkeys;
use super::silence::{Silence, Verdict};
use super::speaker::Speaker;
use super::watch::Watch;
use super::{bubble, capture, engine, postprocess, settings, Owner, VoiceState};
use crate::db::DbConnection;
use serde::Serialize;
use std::sync::mpsc::{self, Receiver, Sender};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// Gap between the text and its Enter, so a TUI never reads both as one paste.
const SUBMIT_DELAY: Duration = Duration::from_millis(80);

#[derive(Debug)]
pub enum Msg {
    Toggle,
    Event(Event),
    /// The settings changed, or whisper was installed.
    Reload,
    /// A terminal went quiet: maybe one the bubble sent to.
    Waiting(String),
    /// The user typed into a terminal, or it closed: no notice for it.
    Forget(String),
    /// The ⌥Space panel is about to record.
    Hush,
    /// Try the held notices again.
    Retry,
    /// «Hangar, ¿estás ahí?» was heard.
    Wake,
}

/// What the bubble's page draws.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "phase", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum View {
    Closed,
    Listing { rows: Vec<Row>, ms: u64, voice: bool },
    Dictating { targets: String, number: Option<usize> },
    Transcribing { targets: String },
    Preview { targets: String, text: String, ms: u64 },
    Sending,
    Done { message: String },
    Failed { message: String },
    Notice { message: String },
}

impl View {
    fn of(state: &State) -> Self {
        match state {
            State::Closed => View::Closed,
            State::Listing { rows } => View::Listing { rows: rows.clone(), ms: conversation::LIST_MS, voice: false },
            State::Dictating { targets } => {
                View::Dictating { targets: conversation::names(targets), number: (targets.len() == 1).then(|| targets[0].number) }
            }
            State::Transcribing { targets } => View::Transcribing { targets: conversation::names(targets) },
            State::Preview { targets, text } => View::Preview { targets: conversation::names(targets), text: text.clone(), ms: conversation::PREVIEW_MS },
            State::Sending { .. } => View::Sending,
            State::Done { message } => View::Done { message: message.clone() },
            State::Failed { message } => View::Failed { message: message.clone() },
            State::Notice { message } => View::Notice { message: message.clone() },
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutStatus {
    pub registered: bool,
    pub error: Option<String>,
}

pub struct Assistant {
    tx: Mutex<Sender<Msg>>,
    /// The central grid, as the Terminals screen last showed it.
    order: Mutex<Vec<String>>,
    view: Mutex<View>,
    shortcut: Mutex<ShortcutStatus>,
}

impl Assistant {
    pub fn send(&self, msg: Msg) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(msg);
        }
    }
}

/// From code generic over the runtime (the terminals).
pub fn note<R: tauri::Runtime>(app: &tauri::AppHandle<R>, msg: Msg) {
    if let Some(assistant) = app.try_state::<Assistant>() {
        assistant.send(msg);
    }
}

pub fn send(app: &AppHandle, msg: Msg) {
    if let Some(assistant) = app.try_state::<Assistant>() {
        assistant.send(msg);
    }
}

/// Starts the thread. The shortcut is registered from it, off the startup path.
pub fn init(app: &AppHandle) {
    let (tx, rx) = mpsc::channel();
    app.manage(Assistant { tx: Mutex::new(tx.clone()), order: Mutex::default(), view: Mutex::new(View::Closed), shortcut: Mutex::default() });
    let handle = app.clone();
    let spawned = std::thread::Builder::new().name("voice-assistant".into()).spawn(move || run(handle, tx, rx));
    match spawned {
        Ok(_) => send(app, Msg::Reload),
        Err(e) => log::error!("voice: could not start the bubble's thread: {e}"),
    }
}

/// What the thread keeps between messages.
struct Driver {
    conversation: Conversation,
    hotkeys: Hotkeys,
    speaker: Speaker,
    watch: Watch,
    /// Notices that arrived while the bubble or a microphone was busy.
    held: VecDeque<Event>,
    retrying: bool,
    speak: bool,
    announce: bool,
    started: Instant,
    /// The list's microphone, while it listens for «la tres».
    chooser: Option<capture::Listening>,
}

impl Driver {
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

fn run(app: AppHandle, tx: Sender<Msg>, rx: Receiver<Msg>) {
    let mut d = Driver {
        conversation: Conversation::default(),
        hotkeys: Hotkeys::new(tx.clone()),
        speaker: Speaker::default(),
        watch: Watch::default(),
        held: VecDeque::new(),
        retrying: false,
        speak: true,
        announce: true,
        started: Instant::now(),
        chooser: None,
    };
    while let Ok(msg) = rx.recv() {
        let conversation = &mut d.conversation;
        let event = match msg {
            Msg::Reload => {
                (d.speak, d.announce) = reload(&app, &mut d.hotkeys);
                continue;
            }
            Msg::Hush => {
                d.speaker.hush();
                continue;
            }
            Msg::Forget(id) => {
                d.watch.forget(&id);
                continue;
            }
            Msg::Waiting(id) => {
                let now = d.now();
                if !d.announce || !d.watch.finished(&id, now) {
                    continue;
                }
                // Its place in the grid now, not when it was sent.
                let row = rows(&app).into_iter().find(|r| r.id == id);
                let name = row.as_ref().map(|r| r.name.clone()).or_else(|| crate::terminals::grid_rows(&app).into_iter().find(|r| r.0 == id).map(|r| r.1));
                let Some(name) = name else { continue };
                d.held.push_back(Event::Finished { name, number: row.map(|r| r.number) });
                release(&app, &tx, &mut d);
                continue;
            }
            Msg::Retry => {
                d.retrying = false;
                release(&app, &tx, &mut d);
                continue;
            }
            Msg::Event(event) => event,
            Msg::Wake => {
                // Only into an idle bubble, and never over ⌥Space recording.
                let idle = matches!(conversation.state, State::Closed | State::Done { .. } | State::Failed { .. } | State::Notice { .. });
                if !idle || app.state::<VoiceState>().is_recording() {
                    continue;
                }
                Event::Wake { rows: rows(&app) }
            }
            Msg::Toggle => {
                // ⌥Space is recording: one microphone, one owner.
                if conversation.state == State::Closed && app.state::<VoiceState>().is_recording() {
                    log::info!("voice: the bubble stays closed while the dictation panel records");
                    continue;
                }
                Event::Toggle { rows: rows(&app) }
            }
        };
        step(&app, &tx, &mut d, event);
        release(&app, &tx, &mut d);
    }
}

fn step(app: &AppHandle, tx: &Sender<Msg>, d: &mut Driver, event: Event) {
    let effects = d.conversation.step(event);
    if effects.is_empty() {
        return;
    }
    // Before the effects, so the page is already right when it appears.
    publish(app, View::of(&d.conversation.state));
    for effect in effects {
        carry_out(app, tx, d, effect);
    }
    #[cfg(debug_assertions)]
    super::selftest::note(&d.conversation.state, d.hotkeys.held());
}

/// Shows the next held notice, once nothing else is going on: never over a
/// bubble in use, and never while someone is dictating.
fn release(app: &AppHandle, tx: &Sender<Msg>, d: &mut Driver) {
    if d.held.is_empty() || d.conversation.state != State::Closed {
        return;
    }
    if app.state::<VoiceState>().is_recording() {
        if !d.retrying {
            d.retrying = true;
            let tx = tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                let _ = tx.send(Msg::Retry);
            });
        }
        return;
    }
    if let Some(event) = d.held.pop_front() {
        step(app, tx, d, event);
    }
}

fn publish(app: &AppHandle, mut view: View) {
    if let View::Listing { voice, .. } = &mut view {
        *voice = can_choose_by_voice(app);
    }
    if let Ok(mut v) = app.state::<Assistant>().view.lock() {
        *v = view.clone();
    }
    let _ = app.emit_to(bubble::LABEL, "voice-bubble", view);
}

fn rows(app: &AppHandle) -> Vec<Row> {
    #[cfg(debug_assertions)]
    if super::selftest::active() {
        return super::selftest::rows();
    }
    let order = app.state::<Assistant>().order.lock().map(|o| o.clone()).unwrap_or_default();
    conversation::number_rows(&order, crate::terminals::grid_rows(app))
}

/// Registers the shortcut as the settings say, and returns whether Dora talks
/// and whether finished terminals are announced.
fn reload(app: &AppHandle, hotkeys: &mut Hotkeys) -> (bool, bool) {
    let s = settings::read(&app.state::<DbConnection>());
    let voice = (s.speak_replies, s.announce_finished);
    // Without whisper the shortcut would only take a key from other apps.
    let ready = if s.enabled && s.bubble_enabled { engine::preflight(&s) } else { Ok(()) };
    let want = s.enabled && s.bubble_enabled && ready.is_ok();
    #[cfg(debug_assertions)]
    let (want, ready, s) = super::selftest::settings(want, ready, s);
    let result = hotkeys.set_open(app, want.then_some(s.bubble_shortcut.as_str())).and(ready);
    if let Err(e) = &result {
        log::warn!("voice: the bubble's shortcut is off: {e}");
    }
    if let Ok(mut status) = app.state::<Assistant>().shortcut.lock() {
        *status = ShortcutStatus { registered: want && result.is_ok(), error: result.err() };
    }
    let _ = app.emit_to("main", "voice-bubble-shortcut", ());
    #[cfg(debug_assertions)]
    if super::selftest::active() {
        // It runs while the user works: not a sound.
        return (false, voice.1);
    }
    voice
}

fn carry_out(app: &AppHandle, tx: &Sender<Msg>, d: &mut Driver, effect: Effect) {
    match effect {
        Effect::Show => {
            if let Err(e) = bubble::show(app) {
                log::error!("voice: the bubble can't be shown: {e}");
                // Invisible, it would hold keys nobody knows about.
                let _ = tx.send(Msg::Event(Event::Cancel));
            }
        }
        Effect::Hide => {
            if let Err(e) = bubble::hide(app) {
                log::error!("voice: the bubble can't be hidden: {e}");
            }
        }
        Effect::Keys(keys) => d.hotkeys.borrow(app, keys),
        Effect::Say(clip) => {
            if d.speak {
                d.speaker.say(app, clip);
            }
        }
        Effect::Hush => d.speaker.hush(),
        Effect::Watch(ids) => {
            let now = d.now();
            d.watch.sent(ids, now);
        }
        Effect::AwaitSpeech => d.speaker.wait(Duration::from_millis(1500)),
        Effect::StopChooser => d.chooser = None,
        Effect::StartChooser { turn, count } => {
            if can_choose_by_voice(app) {
                // After «Aquí estoy», or the list would hear her.
                d.speaker.wait(Duration::from_millis(1500));
                match start_chooser(app, tx, turn, count) {
                    Ok(listening) => d.chooser = Some(listening),
                    Err(e) => log::warn!("voice: the list can't listen: {e}"),
                }
            }
        }
        Effect::StartMic { turn } => {
            if let Err(message) = start_mic(app, tx, turn) {
                let _ = tx.send(Msg::Event(Event::MicFailed { turn, message }));
            }
        }
        Effect::DropMic => {
            if let Some(recording) = app.state::<VoiceState>().take(Owner::Bubble) {
                let _ = recording.finish();
            }
        }
        Effect::Transcribe { turn } => transcribe(app, tx, turn),
        Effect::Send { turn, targets, text } => {
            let (app, tx) = (app.clone(), tx.clone());
            std::thread::spawn(move || {
                let result = deliver(&app, &targets, &text);
                let _ = tx.send(Msg::Event(Event::Sent { turn, result }));
            });
        }
        Effect::Timer { turn, ms } => {
            let tx = tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(ms));
                let _ = tx.send(Msg::Event(Event::TimedOut { turn }));
            });
        }
        Effect::Number(rows) => {
            let _ = app.emit_to("main", "voice-bubble-numbers", rows);
        }
    }
}

/// Choosing by voice is on and its model is on disk.
fn can_choose_by_voice(app: &AppHandle) -> bool {
    #[cfg(debug_assertions)]
    if super::selftest::active() {
        return super::selftest::chooser_audio().is_some();
    }
    settings::read(&app.state::<DbConnection>()).choose_by_voice && super::listener::model_installed(app)
}

/// Opens the list's microphone with the command grammar. Every finished
/// utterance that is a clear command becomes an event; the rest is dropped.
fn start_chooser(app: &AppHandle, tx: &Sender<Msg>, turn: u64, count: usize) -> Result<capture::Listening, String> {
    let model = super::listener::model(app)?;
    let grammar = super::wake::command_grammar(count, &super::listener::filler(app)?);
    let (chunks_tx, chunks_rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(64);
    let level_app = app.clone();
    #[cfg(debug_assertions)]
    let listening = match super::selftest::chooser_audio() {
        Some(wav) => super::selftest::play_into(wav, chunks_tx)?,
        None => capture::listen(move |chunk| {
            let _ = level_app.emit_to(bubble::LABEL, "voice-bubble-level", rms(chunk));
            let _ = chunks_tx.try_send(chunk.to_vec());
        })?,
    };
    #[cfg(not(debug_assertions))]
    let listening = capture::listen(move |chunk| {
        let _ = level_app.emit_to(bubble::LABEL, "voice-bubble-level", rms(chunk));
        let _ = chunks_tx.try_send(chunk.to_vec());
    })?;
    let mut recognizer = super::wake::Recognizer::new(model, listening.rate, &grammar)?;
    let tx = tx.clone();
    std::thread::Builder::new()
        .name("voice-chooser".into())
        .spawn(move || {
            while let Ok(chunk) = chunks_rx.recv() {
                if let Some(spoken) = recognizer.feed(&super::wake::to_i16(&chunk)).and_then(|r| super::wake::choice(&r, count)) {
                    log::info!("voice: heard a choice: {spoken:?}");
                    #[cfg(debug_assertions)]
                    super::selftest::heard(spoken);
                    let _ = tx.send(Msg::Event(Event::Heard { turn, spoken }));
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(listening)
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

fn start_mic(app: &AppHandle, tx: &Sender<Msg>, turn: u64) -> Result<(), String> {
    #[cfg(debug_assertions)]
    if super::selftest::active() {
        return Err("self-test: the microphone stays closed".to_string());
    }
    let s = settings::read(&app.state::<DbConnection>());
    engine::preflight(&s)?;
    let state = app.state::<VoiceState>();
    let (level_app, level_tx, silence) = (app.clone(), tx.clone(), Mutex::new((Silence::default(), false)));
    state.record(Owner::Bubble, move || {
        capture::start(move |level| {
            let _ = level_app.emit_to(bubble::LABEL, "voice-bubble-level", level);
            let Ok(mut s) = silence.lock() else { return };
            let verdict = s.0.push(level);
            if verdict != Verdict::Listening && !s.1 {
                s.1 = true;
                let event = if verdict == Verdict::Finished { Event::SpeechEnded { turn } } else { Event::NothingSaid { turn } };
                let _ = level_tx.send(Msg::Event(event));
            }
        })
    })?;
    // Load the model while they talk.
    let warm = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = warm.state::<VoiceState>().engine.ensure_running(&s) {
            log::warn!("voice: warm-up failed: {e}");
        }
    });
    Ok(())
}

fn transcribe(app: &AppHandle, tx: &Sender<Msg>, turn: u64) {
    // Taken here, not in the thread: the microphone closes before anything else
    // happens.
    let recording = app.state::<VoiceState>().take(Owner::Bubble);
    let (app, tx) = (app.clone(), tx.clone());
    std::thread::spawn(move || {
        let result = recording.ok_or_else(|| "el micrófono ya estaba cerrado".to_string()).and_then(|r| r.finish()).and_then(|c| super::transcribe(&app, c));
        let result = result.map(|d| postprocess::for_pty(&d.text));
        let _ = tx.send(Msg::Event(Event::Transcribed { turn, result }));
    });
}

/// Types the text into each terminal and then presses Enter. A terminal closed
/// since the list was drawn is reported, never silently skipped.
fn deliver(app: &AppHandle, targets: &[Row], text: &str) -> Result<String, String> {
    let (mut sent, mut lost) = (Vec::new(), Vec::new());
    for t in targets {
        match crate::terminals::write_terminal(app.clone(), t.id.clone(), text.to_string()) {
            Ok(()) => sent.push(t.clone()),
            Err(e) => {
                log::warn!("voice: {e}");
                lost.push(t.clone());
            }
        }
    }
    std::thread::sleep(SUBMIT_DELAY);
    for t in &sent {
        if let Err(e) = crate::terminals::write_terminal(app.clone(), t.id.clone(), "\r".to_string()) {
            log::warn!("voice: the Enter didn't reach the terminal: {e}");
        }
    }
    if lost.is_empty() {
        Ok(conversation::names(&sent))
    } else if sent.is_empty() {
        Err(format!("No se envió: {} ya no está abierta.", conversation::names(&lost)))
    } else {
        Err(format!("Enviado a {}, pero no a {}.", conversation::names(&sent), conversation::names(&lost)))
    }
}

pub fn view(app: &AppHandle) -> View {
    app.state::<Assistant>().view.lock().map(|v| v.clone()).unwrap_or(View::Closed)
}

pub fn shortcut(app: &AppHandle) -> ShortcutStatus {
    app.state::<Assistant>().shortcut.lock().map(|s| s.clone()).unwrap_or_default()
}

pub fn set_order(app: &AppHandle, ids: Vec<String>) {
    if let Ok(mut order) = app.state::<Assistant>().order.lock() {
        *order = ids;
    }
}
