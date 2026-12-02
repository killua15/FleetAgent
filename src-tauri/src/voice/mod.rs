//! Voice dictation: microphone → local whisper.cpp → text.
//!
//! The backend only turns speech into a line of text. Where that text goes —
//! which terminals, whether Enter follows, the countdown in between — is the
//! frontend's call, because it's the one that knows which terminal has focus
//! and which ones the user marked. It types through the same `write_terminal`
//! the keyboard uses.

#[cfg(target_os = "macos")]
pub mod assistant;
#[cfg(target_os = "macos")]
pub mod bubble;
pub mod capture;
// The bubble is macOS only; its rules are tested everywhere.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod conversation;
pub mod engine;
#[cfg(target_os = "macos")]
pub mod hotkeys;
#[cfg(target_os = "macos")]
pub mod listener;
#[cfg(target_os = "macos")]
pub mod macaudio;
#[cfg(target_os = "macos")]
pub mod speaker;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod postprocess;
#[cfg(all(target_os = "macos", debug_assertions))]
pub mod selftest;
pub mod settings;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod silence;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod watch;
pub mod wav;
#[cfg(target_os = "macos")]
pub mod wake;

use crate::blocking::run_blocking;
use crate::db::DbConnection;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager};

/// Clips shorter than this are a mis-tap, not speech.
const MIN_SECONDS: f32 = 0.3;

/// Who is using the microphone. Each side only ever stops its own recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// ⌥Space, the panel in the main window.
    Panel,
    /// The menu-bar bubble.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Bubble,
}

pub struct VoiceState {
    recording: Mutex<Option<(Owner, capture::Recording)>>,
    pub engine: engine::Engine,
}

impl VoiceState {
    pub fn new(pid_file: Option<PathBuf>) -> Self {
        Self { recording: Mutex::new(None), engine: engine::Engine::new(pid_file) }
    }

    pub fn is_recording(&self) -> bool {
        self.recording.lock().map(|r| r.is_some()).unwrap_or(false)
    }

    /// Opens the microphone for `owner`, unless the other side has it.
    pub fn record(&self, owner: Owner, open: impl FnOnce() -> Result<capture::Recording, String>) -> Result<(), String> {
        let mut slot = self.recording.lock().map_err(|_| "voice state lock poisoned".to_string())?;
        if let Some((current, _)) = slot.as_ref() {
            if *current != owner {
                return Err(match current {
                    Owner::Panel => "El panel de dictado está usando el micrófono.",
                    Owner::Bubble => "La burbuja de voz está usando el micrófono.",
                }
                .to_string());
            }
        }
        // A recording its owner no longer knows about — a reload while
        // talking — would otherwise refuse every start until restart.
        if let Some((_, stale)) = slot.take() {
            let _ = stale.finish();
        }
        *slot = Some((owner, open()?));
        Ok(())
    }

    /// The recording in progress, if it is `owner`'s.
    pub fn take(&self, owner: Owner) -> Option<capture::Recording> {
        let mut slot = self.recording.lock().ok()?;
        if slot.as_ref().is_some_and(|(current, _)| *current == owner) {
            return slot.take().map(|(_, recording)| recording);
        }
        None
    }

    /// Drops any recording in progress and stops the server.
    pub fn shutdown(&self) {
        if let Some((_, recording)) = self.recording.lock().ok().and_then(|mut r| r.take()) {
            let _ = recording.finish();
        }
        self.engine.shutdown();
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dictation {
    /// Cleaned, single-line. Empty when nothing worth typing was said.
    pub text: String,
    pub seconds: f32,
    pub transcribe_ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    pub recording: bool,
    pub engine_running: bool,
    /// Where `whisper-server` was found, if it was.
    pub binary: Option<String>,
    pub model_found: bool,
    pub vad_found: bool,
}

/// What was said, ready to type. Shared by the panel and the bubble.
fn transcribe(app: &AppHandle, captured: capture::Captured) -> Result<Dictation, String> {
    let seconds = captured.seconds();
    if seconds < MIN_SECONDS {
        return Ok(Dictation { text: String::new(), seconds, transcribe_ms: 0 });
    }
    if captured.peak() == 0.0 {
        return Err(
            "the microphone delivered pure silence — Hangar probably has no microphone permission (System Settings → Privacy & Security → Microphone)"
                .to_string(),
        );
    }

    let settings = settings::read(&app.state::<DbConnection>());
    let wav = wav::encode_pcm16_mono(&captured.samples, captured.sample_rate);
    let started = Instant::now();
    let raw = app.state::<VoiceState>().engine.transcribe(wav, &settings)?;
    Ok(Dictation { text: postprocess::clean(&raw), seconds, transcribe_ms: started.elapsed().as_millis() as u64 })
}

/// Starts recording from the default microphone. Also warms the whisper server
/// in the background, so the model loads while the user is still talking.
#[tauri::command]
pub async fn voice_start(app: AppHandle) -> Result<(), String> {
    run_blocking(move || {
        let settings = settings::read(&app.state::<DbConnection>());
        if !settings.enabled {
            return Err("voice dictation is turned off — Settings → Voice".to_string());
        }
        // Fail before recording, not after: finding out the model is missing
        // only once you've finished speaking wastes the sentence.
        engine::preflight(&settings)?;

        // Dora must not end up in the dictation.
        #[cfg(target_os = "macos")]
        assistant::send(&app, assistant::Msg::Hush);
        let level_app = app.clone();
        app.state::<VoiceState>().record(Owner::Panel, move || {
            capture::start(move |level| {
                let _ = level_app.emit("voice-level", level);
            })
        })?;

        let warm_app = app.clone();
        std::thread::spawn(move || {
            if let Err(e) = warm_app.state::<VoiceState>().engine.ensure_running(&settings) {
                log::warn!("voice: warm-up failed: {e}");
            }
        });
        Ok(())
    })
    .await?
}

/// Stops recording and returns the transcript.
#[tauri::command]
pub async fn voice_stop(app: AppHandle) -> Result<Dictation, String> {
    run_blocking(move || {
        let recording = app.state::<VoiceState>().take(Owner::Panel).ok_or("not recording")?;
        transcribe(&app, recording.finish()?)
    })
    .await?
}

/// Stops recording and throws the audio away.
#[tauri::command]
pub async fn voice_cancel(app: AppHandle) -> Result<(), String> {
    run_blocking(move || {
        let recording = app.state::<VoiceState>().take(Owner::Panel);
        if let Some(recording) = recording {
            let _ = recording.finish();
        }
    })
    .await
}

/// What the settings screen shows: whether each piece dictation needs is in
/// place. No process is spawned.
#[tauri::command]
pub async fn voice_status(app: AppHandle) -> Result<VoiceStatus, String> {
    // "Check again" is also how the bubble learns whisper was just installed.
    #[cfg(target_os = "macos")]
    assistant::send(&app, assistant::Msg::Reload);
    run_blocking(move || {
        let settings = settings::read(&app.state::<DbConnection>());
        let state = app.state::<VoiceState>();
        VoiceStatus {
            recording: state.is_recording(),
            engine_running: state.engine.is_running(),
            binary: crate::capabilities::locate(engine::BINARY),
            model_found: settings.model().is_file(),
            vad_found: settings.vad_model().is_some_and(|p| p.is_file()),
        }
    })
    .await
}

/// Whether the menu-bar bubble can be opened, for the settings screen.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BubbleStatus {
    pub supported: bool,
    pub registered: bool,
    pub error: Option<String>,
}

#[tauri::command]
pub fn voice_bubble_status(app: AppHandle) -> BubbleStatus {
    #[cfg(target_os = "macos")]
    {
        let s = assistant::shortcut(&app);
        BubbleStatus { supported: true, registered: s.registered, error: s.error }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        BubbleStatus { supported: false, registered: false, error: None }
    }
}

/// The terminals on the central grid, in order. Numbers follow it.
#[tauri::command]
pub fn voice_publish_grid(app: AppHandle, ids: Vec<String>) {
    #[cfg(target_os = "macos")]
    assistant::set_order(&app, ids);
    #[cfg(not(target_os = "macos"))]
    let _ = (app, ids);
}

#[cfg(target_os = "macos")]
static PAGE_HEIGHT: Mutex<Option<f64>> = Mutex::new(None);
#[cfg(all(target_os = "macos", debug_assertions))]
static PAGE_PHASE: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);

/// The state the page last drew, and when.
#[cfg(all(target_os = "macos", debug_assertions))]
pub fn page_phase() -> Option<(String, std::time::Instant)> {
    PAGE_PHASE.lock().ok().and_then(|p| p.clone())
}

/// The last height the bubble's page asked for: proof that it is alive.
#[cfg(all(target_os = "macos", debug_assertions))]
pub fn page_height() -> Option<f64> {
    PAGE_HEIGHT.lock().ok().and_then(|h| *h)
}

/// The page is as tall as this now. Async, so it never waits on the main
/// thread from the main thread.
#[tauri::command]
pub async fn voice_bubble_resize(app: AppHandle, height: f64, phase: Option<String>) -> Result<(), String> {
    #[cfg(all(target_os = "macos", debug_assertions))]
    if let (Some(phase), Ok(mut p)) = (phase.clone(), PAGE_PHASE.lock()) {
        *p = Some((phase, std::time::Instant::now()));
    }
    #[cfg(not(all(target_os = "macos", debug_assertions)))]
    let _ = phase;
    #[cfg(target_os = "macos")]
    {
        if let Ok(mut h) = PAGE_HEIGHT.lock() {
            *h = Some(height);
        }
        run_blocking(move || bubble::resize(&app, height)).await?
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, height);
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod bubble_commands {
    use super::assistant::{self, Msg, View};
    use super::conversation::Event;
    use tauri::AppHandle;

    /// What to draw, for a page that has just loaded and missed the event.
    #[tauri::command]
    pub fn voice_bubble_view(app: AppHandle) -> View {
        assistant::view(&app)
    }

    #[tauri::command]
    pub fn voice_bubble_pick(app: AppHandle, number: usize) {
        assistant::send(&app, Msg::Event(Event::Pick(number)));
    }

    #[tauri::command]
    pub fn voice_bubble_cancel(app: AppHandle) {
        assistant::send(&app, Msg::Event(Event::Cancel));
    }

    #[tauri::command]
    pub fn voice_bubble_confirm(app: AppHandle) {
        assistant::send(&app, Msg::Event(Event::Confirm));
    }
}

/// The wake phrase's state, for the settings screen.
#[tauri::command]
pub fn voice_wake_status(app: AppHandle) -> serde_json::Value {
    #[cfg(target_os = "macos")]
    return serde_json::to_value(listener::status(&app)).unwrap_or_default();
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        serde_json::json!({ "state": "unsupported" })
    }
}

/// Downloads the Spanish model the wake phrase needs.
#[tauri::command]
pub async fn voice_wake_install(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return run_blocking(move || listener::install(&app)).await?;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("solo en macOS".to_string())
    }
}

/// Same names on every platform, so the command list in `lib.rs` is one.
#[cfg(not(target_os = "macos"))]
mod bubble_commands {
    #[tauri::command]
    pub fn voice_bubble_view() -> serde_json::Value {
        serde_json::json!({ "phase": "closed" })
    }
    #[tauri::command]
    pub fn voice_bubble_pick(number: usize) {
        let _ = number;
    }
    #[tauri::command]
    pub fn voice_bubble_cancel() {}
    #[tauri::command]
    pub fn voice_bubble_confirm() {}
}
pub use bubble_commands::*;
