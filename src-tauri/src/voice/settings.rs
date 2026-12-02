//! Voice dictation settings: one JSON blob under the `voice` key of
//! `app_settings`, so adding a field later is a serde default, not a
//! migration.

use crate::db::DbConnection;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const KEY: &str = "voice";

/// What happens once the transcript is ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SendMode {
    /// Show it for `countdown_ms`, then type it and press Enter unless the
    /// user cancels.
    Countdown,
    /// Type it and press Enter straight away.
    Instant,
    /// Type it and leave the Enter to the user.
    InsertOnly,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceSettings {
    /// Off hides the mic buttons and ignores the shortcut.
    pub enabled: bool,
    /// Whisper language code (`es`, `en`, `pt`…) or `auto`. A fixed language
    /// beats `auto` on short clips, where detection guesses wrong often
    /// enough to matter.
    pub language: String,
    /// ggml model for whisper.cpp. `~/` is expanded.
    pub model_path: String,
    /// Silero VAD model. Empty turns VAD off — which brings back whisper's
    /// habit of inventing sentences over silence.
    pub vad_model_path: String,
    pub send_mode: SendMode,
    pub countdown_ms: u32,
    /// Passed to whisper as its initial prompt: names and jargon it should
    /// prefer spelling this way ("Hangar, worktree, commit, Tauri").
    pub vocabulary: String,
    /// The menu-bar bubble and its global shortcut (macOS).
    pub bubble_enabled: bool,
    /// In the plugin's spelling: `Control+Alt+KeyH`.
    pub bubble_shortcut: String,
    /// Dora says what the bubble did.
    pub speak_replies: bool,
    /// The bubble says when a terminal it sent to has finished.
    pub announce_finished: bool,
    /// Listen for «Hangar, ¿estás ahí?» (macOS, beta). The microphone stays
    /// open while it's on.
    pub wake_enabled: bool,
    /// In the bubble's list, choose by saying «la tres» (needs the same model).
    pub choose_by_voice: bool,
}

/// Not ⌃⌥Space: macOS uses it to switch keyboard layouts.
const DEFAULT_BUBBLE_SHORTCUT: &str = "Control+Alt+KeyH";

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            language: "es".to_string(),
            model_path: "~/.cache/whisper/ggml-large-v3-turbo.bin".to_string(),
            vad_model_path: "~/.cache/whisper/ggml-silero-v5.1.2.bin".to_string(),
            send_mode: SendMode::Countdown,
            countdown_ms: 1500,
            vocabulary: "Hangar, Claude, commit, push, pull request, branch, worktree, merge, rebase, deploy, Tauri, Rust, React, TypeScript".to_string(),
            bubble_enabled: true,
            bubble_shortcut: DEFAULT_BUBBLE_SHORTCUT.to_string(),
            speak_replies: true,
            announce_finished: true,
            wake_enabled: false,
            choose_by_voice: true,
        }
    }
}

impl VoiceSettings {
    pub fn model(&self) -> PathBuf {
        expand(&self.model_path)
    }

    /// `None` when VAD is turned off.
    pub fn vad_model(&self) -> Option<PathBuf> {
        (!self.vad_model_path.trim().is_empty()).then(|| expand(&self.vad_model_path))
    }

    /// What a user can type into the settings screen is not always what
    /// whisper accepts; the out-of-range bits are pulled back here so a bad
    /// value can't wedge dictation.
    fn sanitised(mut self) -> Self {
        self.language = self.language.trim().to_lowercase();
        if self.language.is_empty() {
            self.language = "auto".to_string();
        }
        self.model_path = self.model_path.trim().to_string();
        self.vad_model_path = self.vad_model_path.trim().to_string();
        self.countdown_ms = self.countdown_ms.clamp(300, 10_000);
        self.vocabulary = self.vocabulary.trim().to_string();
        self.bubble_shortcut = self.bubble_shortcut.trim().to_string();
        if self.bubble_shortcut.is_empty() {
            self.bubble_shortcut = DEFAULT_BUBBLE_SHORTCUT.to_string();
        }
        self
    }
}

fn expand(raw: &str) -> PathBuf {
    crate::app_data::expand_home(raw.trim(), crate::app_data::home_dir().as_deref())
}

/// Never fails: a missing or unreadable row is the defaults, so dictation
/// works on a fresh install without visiting settings first.
pub fn read(db: &DbConnection) -> VoiceSettings {
    let stored: Option<String> = db
        .0
        .lock()
        .ok()
        .and_then(|conn| conn.query_row("SELECT value FROM app_settings WHERE key = ?1", params![KEY], |row| row.get(0)).optional().ok().flatten());
    stored.and_then(|json| serde_json::from_str::<VoiceSettings>(&json).ok()).unwrap_or_default().sanitised()
}

#[tauri::command]
pub fn get_voice_settings(db: tauri::State<DbConnection>) -> VoiceSettings {
    read(&db)
}

#[tauri::command]
pub fn set_voice_settings(app: tauri::AppHandle, db: tauri::State<DbConnection>, settings: VoiceSettings) -> Result<VoiceSettings, String> {
    let json = serde_json::to_string(&settings.sanitised()).map_err(|e| e.to_string())?;
    {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO app_settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![KEY, json],
        )
        .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    super::assistant::send(&app, super::assistant::Msg::Reload);
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    Ok(read(&db))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> DbConnection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE app_settings (key TEXT PRIMARY KEY, value TEXT);").unwrap();
        DbConnection(std::sync::Mutex::new(conn))
    }

    #[test]
    fn a_fresh_install_reads_the_defaults() {
        assert_eq!(read(&db()), VoiceSettings::default());
    }

    #[test]
    fn a_blob_from_an_older_build_keeps_its_fields_and_defaults_the_rest() {
        let db = db();
        db.0.lock().unwrap().execute("INSERT INTO app_settings (key, value) VALUES ('voice', '{\"language\":\"pt\"}')", []).unwrap();

        let settings = read(&db);
        assert_eq!(settings.language, "pt");
        assert_eq!(settings.send_mode, SendMode::Countdown);
        assert_eq!(settings.countdown_ms, 1500);
    }

    #[test]
    fn out_of_range_values_are_pulled_back() {
        let s = VoiceSettings { language: "  ".into(), countdown_ms: 0, ..VoiceSettings::default() }.sanitised();
        assert_eq!(s.language, "auto");
        assert_eq!(s.countdown_ms, 300);
    }

    #[test]
    fn an_empty_vad_path_turns_vad_off() {
        let s = VoiceSettings { vad_model_path: " ".into(), ..VoiceSettings::default() };
        assert_eq!(s.vad_model(), None);
    }
}
