//! Listens for «Hangar, ¿estás ahí?» while the user wants it to, and steps
//! aside whenever it shouldn't: someone else is recording (a call), the input
//! is Bluetooth, the screen is locked, or the user paused it from the menu bar.
//!
//! Nothing heard is kept: chunks go to the recognizer and are dropped. The
//! only thing that leaves this module is "the phrase was said".

use super::assistant::{self, Msg};
use super::{capture, macaudio, settings, wake};
use crate::db::DbConnection;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::path::BaseDirectory;
use tauri::{AppHandle, Emitter, Manager};

const CHECK_EVERY: Duration = Duration::from_secs(2);
/// No audio for this long while listening: the device went away or slept.
const STALL: Duration = Duration::from_secs(6);
/// Saying it twice in a row is one call.
const COOLDOWN: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum WakeStatus {
    Off,
    NeedsModel,
    Installing { done: u64, total: u64 },
    Listening,
    Paused { reason: String },
    Failed { message: String },
}

pub struct Listener {
    status: Mutex<WakeStatus>,
    paused_by_user: AtomicBool,
    installing: AtomicBool,
    /// Loaded once, shared with the bubble's list (`assistant`).
    model: Mutex<Option<Arc<wake::Model>>>,
    filler: Mutex<Option<Arc<Vec<String>>>>,
}

/// Whether the Spanish model is on disk.
pub fn model_installed(app: &AppHandle) -> bool {
    models_dir(app).is_some_and(|d| wake::model_installed(&d))
}

/// The Vosk model, loaded on first use (about a second) and then kept.
pub fn model(app: &AppHandle) -> Result<Arc<wake::Model>, String> {
    let l = app.state::<Listener>();
    let mut slot = l.model.lock().map_err(|_| "voice model lock poisoned".to_string())?;
    if let Some(m) = slot.as_ref() {
        return Ok(m.clone());
    }
    let lib = std::env::current_exe().map_err(|e| e.to_string())?.parent().and_then(|p| p.parent()).map(|c| c.join("Frameworks/libvosk.dylib")).ok_or("no se encuentra la app")?;
    if !lib.is_file() {
        return Err("esta build no incluye el motor de voz".to_string());
    }
    let dir = models_dir(app).map(|d| wake::model_dir(&d)).ok_or("no hay carpeta de datos")?;
    let m = wake::Model::load(&lib, &dir)?;
    *slot = Some(m.clone());
    Ok(m)
}

/// The ordinary words both grammars put around their phrases.
pub fn filler(app: &AppHandle) -> Result<Arc<Vec<String>>, String> {
    let l = app.state::<Listener>();
    let mut slot = l.filler.lock().map_err(|_| "voice filler lock poisoned".to_string())?;
    if let Some(f) = slot.as_ref() {
        return Ok(f.clone());
    }
    let path = app.path().resolve("resources/voice/wake-filler.json", BaseDirectory::Resource).map_err(|e| e.to_string())?;
    let words: Vec<String> = serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let words = Arc::new(words);
    *slot = Some(words.clone());
    Ok(words)
}

pub fn status(app: &AppHandle) -> WakeStatus {
    app.try_state::<Listener>().and_then(|l| l.status.lock().ok().map(|s| s.clone())).unwrap_or(WakeStatus::Off)
}

fn set_status(app: &AppHandle, next: WakeStatus) {
    let Some(l) = app.try_state::<Listener>() else { return };
    let changed = l.status.lock().map(|mut s| std::mem::replace(&mut *s, next.clone()) != next).unwrap_or(false);
    if changed {
        if let WakeStatus::Paused { reason } = &next {
            log::info!("voice: wake phrase paused: {reason}");
        } else {
            log::info!("voice: wake phrase {next:?}");
        }
        let _ = app.emit("voice-wake-status", next);
        crate::tray::refresh_menu(app);
    }
}

impl Listener {
    /// From the menu bar. The supervisor notices within two seconds.
    pub fn pause(&self, paused: bool) {
        self.paused_by_user.store(paused, Ordering::Relaxed);
    }
}

pub fn paused_by_user<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    app.try_state::<Listener>().is_some_and(|l| l.paused_by_user.load(Ordering::Relaxed))
}

/// For the menu bar: `None` when the wake phrase is off, otherwise whether the
/// user paused it.
pub fn menu_state<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<bool> {
    let l = app.try_state::<Listener>()?;
    let on = !matches!(l.status.lock().ok()?.clone(), WakeStatus::Off | WakeStatus::NeedsModel | WakeStatus::Installing { .. });
    on.then(|| l.paused_by_user.load(Ordering::Relaxed))
}

pub fn models_dir(app: &AppHandle) -> Option<std::path::PathBuf> {
    crate::app_data::root(app).ok().map(|r| r.join("voice-models"))
}

/// Downloads the model, reporting progress as a status.
pub fn install(app: &AppHandle) -> Result<(), String> {
    let l = app.state::<Listener>();
    if l.installing.swap(true, Ordering::SeqCst) {
        return Err("ya se está descargando".to_string());
    }
    let dir = models_dir(app).ok_or("no hay carpeta de datos")?;
    let mut last = Instant::now() - Duration::from_secs(1);
    let result = wake::install_model(&dir, |done, total| {
        if last.elapsed() >= Duration::from_millis(250) {
            last = Instant::now();
            set_status(app, WakeStatus::Installing { done, total });
        }
    });
    l.installing.store(false, Ordering::SeqCst);
    if let Err(e) = &result {
        set_status(app, WakeStatus::Failed { message: e.clone() });
    }
    result
}

/// What the supervisor wants right now, from everything it can see.
fn wanted(app: &AppHandle) -> Result<(), WakeStatus> {
    let s = settings::read(&app.state::<DbConnection>());
    if !(s.enabled && s.wake_enabled) {
        return Err(WakeStatus::Off);
    }
    if app.state::<Listener>().installing.load(Ordering::Relaxed) {
        return Err(status(app));
    }
    if !models_dir(app).is_some_and(|d| wake::model_installed(&d)) {
        return Err(WakeStatus::NeedsModel);
    }
    let pause = |reason: &str| Err(WakeStatus::Paused { reason: reason.to_string() });
    if paused_by_user(app) {
        return pause("en pausa desde la barra de menús");
    }
    if macaudio::screen_locked() {
        return pause("pantalla bloqueada");
    }
    if macaudio::input_is_bluetooth() {
        return pause("el micrófono es Bluetooth: escuchar empeoraría su sonido");
    }
    if macaudio::someone_else_records() {
        return pause("otra app está usando el micrófono");
    }
    Ok(())
}

struct Running {
    _capture: capture::Listening,
    last_audio: Arc<AtomicU64>,
    started: Instant,
}

impl Running {
    fn stalled(&self) -> bool {
        let last = Duration::from_millis(self.last_audio.load(Ordering::Relaxed));
        self.started.elapsed().saturating_sub(last) > STALL
    }
}

fn start(app: &AppHandle, model: &Arc<wake::Model>, grammar: &str) -> Result<Running, String> {
    let (tx, rx) = sync_channel::<Vec<f32>>(64);
    let started = Instant::now();
    let last_audio = Arc::new(AtomicU64::new(0));
    let heard = last_audio.clone();
    let capture = capture::listen(move |chunk| {
        heard.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
        match tx.try_send(chunk.to_vec()) {
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
            // Behind: dropping audio beats growing a queue forever.
            Err(TrySendError::Full(_)) => {}
        }
    })?;
    let mut detector = wake::Detector::new(model.clone(), capture.rate, grammar)?;
    let app = app.clone();
    std::thread::Builder::new()
        .name("voice-wake".into())
        .spawn(move || {
            let mut last_wake: Option<Instant> = None;
            // Ends when the capture closes and drops its sender.
            while let Ok(chunk) = rx.recv() {
                if detector.feed(&wake::to_i16(&chunk)) && last_wake.is_none_or(|t| t.elapsed() > COOLDOWN) {
                    last_wake = Some(Instant::now());
                    log::info!("voice: wake phrase heard");
                    assistant::send(&app, Msg::Wake);
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Running { _capture: capture, last_audio, started })
}

pub fn init(app: &AppHandle) {
    app.manage(Listener { status: Mutex::new(WakeStatus::Off), paused_by_user: AtomicBool::new(false), installing: AtomicBool::new(false), model: Mutex::new(None), filler: Mutex::new(None) });
    let app = app.clone();
    let _ = std::thread::Builder::new().name("voice-wake-supervisor".into()).spawn(move || {
        let mut running: Option<Running> = None;
        let mut grammar: Option<String> = None;
        loop {
            match wanted(&app) {
                Err(why) => {
                    running = None;
                    if why == WakeStatus::Off {
                        // Off for good: give the model's memory back (the
                        // list keeps its own reference while it listens).
                        if let Ok(mut m) = app.state::<Listener>().model.lock() {
                            *m = None;
                        }
                    }
                    set_status(&app, why);
                }
                Ok(()) => {
                    if running.as_ref().is_some_and(|r| r.stalled()) {
                        log::warn!("voice: the microphone went quiet while listening; reopening it");
                        running = None;
                    }
                    if running.is_none() {
                        let opened = (|| {
                            let model = model(&app)?;
                            if grammar.is_none() {
                                grammar = Some(wake::grammar(&filler(&app)?));
                            }
                            start(&app, &model, grammar.as_deref().expect("built above"))
                        })();
                        match opened {
                            Ok(r) => {
                                running = Some(r);
                                set_status(&app, WakeStatus::Listening);
                            }
                            Err(message) => {
                                log::warn!("voice: wake phrase can't listen: {message}");
                                set_status(&app, WakeStatus::Failed { message });
                            }
                        }
                    }
                }
            }
            std::thread::sleep(CHECK_EVERY);
        }
    });
}
