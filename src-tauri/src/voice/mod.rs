//! Voice dictation: microphone → local whisper.cpp → text.
//!
//! The backend only turns speech into a line of text. Where that text goes —
//! which terminals, whether Enter follows, the countdown in between — is the
//! frontend's call, because it's the one that knows which terminal has focus
//! and which ones the user marked. It types through the same `write_terminal`
//! the keyboard uses.

pub mod capture;
pub mod engine;
pub mod postprocess;
pub mod settings;
pub mod wav;

use crate::blocking::run_blocking;
use crate::db::DbConnection;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager};

/// Clips shorter than this are a mis-tap, not speech.
const MIN_SECONDS: f32 = 0.3;

pub struct VoiceState {
    recording: Mutex<Option<capture::Recording>>,
    pub engine: engine::Engine,
}

impl VoiceState {
    pub fn new(pid_file: Option<PathBuf>) -> Self {
        Self { recording: Mutex::new(None), engine: engine::Engine::new(pid_file) }
    }

    pub fn is_recording(&self) -> bool {
        self.recording.lock().map(|r| r.is_some()).unwrap_or(false)
    }

    /// Drops any recording in progress and stops the server.
    pub fn shutdown(&self) {
        if let Some(recording) = self.recording.lock().ok().and_then(|mut r| r.take()) {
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

        let state = app.state::<VoiceState>();
        let mut slot = state.recording.lock().map_err(|_| "voice state lock poisoned".to_string())?;
        // A recording the frontend no longer knows about — a reload while
        // talking — would otherwise refuse every start until restart. Only
        // the frontend calls this, so whatever is here is orphaned.
        if let Some(stale) = slot.take() {
            let _ = stale.finish();
        }
        let level_app = app.clone();
        *slot = Some(capture::start(move |level| {
            let _ = level_app.emit("voice-level", level);
        })?);
        drop(slot);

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
        let state = app.state::<VoiceState>();
        let recording = state.recording.lock().map_err(|_| "voice state lock poisoned".to_string())?.take().ok_or("not recording")?;
        let captured = recording.finish()?;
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
        let raw = state.engine.transcribe(wav, &settings)?;
        Ok(Dictation { text: postprocess::clean(&raw), seconds, transcribe_ms: started.elapsed().as_millis() as u64 })
    })
    .await?
}

/// Stops recording and throws the audio away.
#[tauri::command]
pub async fn voice_cancel(app: AppHandle) -> Result<(), String> {
    run_blocking(move || {
        let state = app.state::<VoiceState>();
        let recording = state.recording.lock().ok().and_then(|mut r| r.take());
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
