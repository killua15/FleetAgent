//! Dora's voice: short clips rendered once with Kokoro (see
//! `scripts/render-voice-clips.py`) and played with macOS's own `afplay`.
//! One at a time, and cut off the moment a microphone is about to open.

use super::conversation::Clip;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use tauri::path::BaseDirectory;
use tauri::{AppHandle, Manager};

#[derive(Default)]
pub struct Speaker {
    playing: Option<Child>,
}

impl Speaker {
    pub fn say(&mut self, app: &AppHandle, clip: Clip) {
        self.hush();
        let Some(path) = file(app, clip) else { return };
        match Command::new("/usr/bin/afplay").arg(&path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(child) => self.playing = Some(child),
            Err(e) => log::warn!("voice: could not play {}: {e}", path.display()),
        }
    }

    /// Lets the current clip finish, up to `max`.
    pub fn wait(&mut self, max: std::time::Duration) {
        let started = std::time::Instant::now();
        while let Some(child) = self.playing.as_mut() {
            if !matches!(child.try_wait(), Ok(None)) || started.elapsed() >= max {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.hush();
    }

    pub fn hush(&mut self) {
        if let Some(mut child) = self.playing.take() {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.hush();
    }
}

/// The clip's file, or nothing: a missing clip means a quiet bubble, not an
/// error.
pub fn file(app: &AppHandle, clip: Clip) -> Option<PathBuf> {
    let path = app.path().resolve(format!("resources/voice/{}.m4a", clip.name()), BaseDirectory::Resource).ok()?;
    if path.is_file() {
        return Some(path);
    }
    log::warn!("voice: no clip at {}", path.display());
    None
}
