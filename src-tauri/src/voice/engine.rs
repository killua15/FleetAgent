//! A warm `whisper-server` (whisper.cpp) for dictation.
//!
//! The server loads the model once — 1.6 GB for large-v3-turbo, about a second
//! on Apple Silicon — and then answers each clip in roughly a second. Spawning
//! `whisper-cli` per utterance would pay the load every time. It starts on the
//! first dictation, stops after [`IDLE_AFTER`] without one, and is killed when
//! Hangar quits.
//!
//! Its PID is written next to the database so a server orphaned by a crash or
//! a `tauri dev` rebuild (both skip `RunEvent::Exit`) is reaped on the next
//! start instead of holding the model's memory indefinitely.

use super::settings::VoiceSettings;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const BINARY: &str = "whisper-server";

/// A model this size can take a while on its first load (Metal compiles its
/// shaders then); later loads come from the OS cache.
const READY_TIMEOUT: Duration = Duration::from_secs(90);
const INFERENCE_TIMEOUT: Duration = Duration::from_secs(120);
pub const IDLE_AFTER: Duration = Duration::from_secs(10 * 60);

/// What a running server was started with. A change to any of these needs a
/// new process; language and vocabulary are per request and don't.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LaunchKey {
    binary: String,
    model: PathBuf,
    vad_model: Option<PathBuf>,
}

struct Server {
    child: Child,
    port: u16,
    key: LaunchKey,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

pub struct Engine {
    server: Mutex<Option<Server>>,
    last_used: Mutex<Instant>,
    pid_file: Option<PathBuf>,
    /// Set on quit. A model load in progress holds `server` for its whole
    /// wait; this is what makes it give up so quitting never waits on it.
    stopping: AtomicBool,
}

impl Engine {
    pub fn new(pid_file: Option<PathBuf>) -> Self {
        if let Some(path) = &pid_file {
            reap_orphan(path);
        }
        Self { server: Mutex::new(None), last_used: Mutex::new(Instant::now()), pid_file, stopping: AtomicBool::new(false) }
    }

    pub fn is_running(&self) -> bool {
        self.server.lock().map(|mut s| s.as_mut().is_some_and(|srv| matches!(srv.child.try_wait(), Ok(None)))).unwrap_or(false)
    }

    /// Starts the server if it isn't up with these settings, and waits until it
    /// answers. Returns its port.
    pub fn ensure_running(&self, settings: &VoiceSettings) -> Result<u16, String> {
        let key = launch_key(settings)?;
        if self.stopping.load(Ordering::Relaxed) {
            return Err("Hangar is quitting".to_string());
        }
        let mut guard = self.server.lock().map_err(|_| "voice engine lock poisoned".to_string())?;
        if let Some(server) = guard.as_mut() {
            if server.key == key && matches!(server.child.try_wait(), Ok(None)) {
                self.touch();
                return Ok(server.port);
            }
        }
        if let Some(old) = guard.take() {
            stop_server(old, self.pid_file.as_deref());
        }

        let port = free_port()?;
        let args = server_args(&key, port);
        let started = Instant::now();
        let mut child = Command::new(&key.binary)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            // Drained on its own thread: whisper.cpp logs a lot to stderr, and
            // an undrained pipe would block it mid-inference once full.
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start {BINARY}: {e}"))?;
        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(stderr) = child.stderr.take() {
            let tail = stderr_tail.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if let Ok(mut t) = tail.lock() {
                        if t.len() >= 30 {
                            t.pop_front();
                        }
                        t.push_back(line);
                    }
                }
            });
        }
        if let Some(path) = &self.pid_file {
            let _ = std::fs::write(path, child.id().to_string());
        }
        let mut server = Server { child, port, key, stderr_tail };

        if let Err(e) = wait_until_ready(&mut server, &self.stopping) {
            stop_server(server, self.pid_file.as_deref());
            return Err(e);
        }
        log::info!("voice: {BINARY} ready on port {port} in {} ms", started.elapsed().as_millis());
        *guard = Some(server);
        self.touch();
        Ok(port)
    }

    /// Transcribes a WAV clip. Raw whisper text — see `postprocess::clean`.
    pub fn transcribe(&self, wav: Vec<u8>, settings: &VoiceSettings) -> Result<String, String> {
        let port = self.ensure_running(settings)?;
        self.touch();
        let started = Instant::now();

        let file = reqwest::blocking::multipart::Part::bytes(wav)
            .file_name("dictation.wav")
            .mime_str("audio/wav")
            .map_err(|e| e.to_string())?;
        let mut form = reqwest::blocking::multipart::Form::new()
            .part("file", file)
            .text("response_format", "json")
            .text("temperature", "0.0")
            .text("language", settings.language.clone());
        if !settings.vocabulary.is_empty() {
            form = form.text("prompt", settings.vocabulary.clone());
        }

        let response = reqwest::blocking::Client::builder()
            .timeout(INFERENCE_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?
            .post(format!("http://127.0.0.1:{port}/inference"))
            .multipart(form)
            .send()
            .map_err(|e| format!("{BINARY} didn't answer: {e}"))?;
        let status = response.status();
        let body = response.text().map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("{BINARY} answered {status}: {}", body.trim()));
        }
        let text = parse_inference(&body)?;
        self.touch();
        log::info!("voice: transcribed in {} ms", started.elapsed().as_millis());
        Ok(text)
    }

    /// Frees the model's memory once dictation has been idle long enough.
    pub fn stop_if_idle(&self, idle: Duration) {
        let idle_for = self.last_used.lock().map(|t| t.elapsed()).unwrap_or_default();
        if idle_for < idle {
            return;
        }
        if let Ok(mut guard) = self.server.lock() {
            if let Some(server) = guard.take() {
                log::info!("voice: stopping idle {BINARY}");
                stop_server(server, self.pid_file.as_deref());
            }
        }
    }

    /// Stops the server for good. Never blocks quitting for long: a load in
    /// progress sees `stopping` within one poll and kills its own child.
    pub fn shutdown(&self) {
        self.stopping.store(true, Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.server.try_lock() {
                Ok(mut guard) => {
                    if let Some(server) = guard.take() {
                        stop_server(server, self.pid_file.as_deref());
                    }
                    return;
                }
                Err(std::sync::TryLockError::Poisoned(p)) => {
                    if let Some(server) = p.into_inner().take() {
                        stop_server(server, self.pid_file.as_deref());
                    }
                    return;
                }
                // Whoever holds it is loading or transcribing; the PID file
                // lets the next launch reap anything left if this runs out.
                Err(std::sync::TryLockError::WouldBlock) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                Err(std::sync::TryLockError::WouldBlock) => return,
            }
        }
    }

    fn touch(&self) {
        if let Ok(mut t) = self.last_used.lock() {
            *t = Instant::now();
        }
    }
}

/// Whether dictation can run with these settings, without starting anything.
pub fn preflight(settings: &VoiceSettings) -> Result<(), String> {
    launch_key(settings).map(|_| ())
}

/// Resolves the binary and checks the model files exist, with the sentence to
/// show when they don't.
fn launch_key(settings: &VoiceSettings) -> Result<LaunchKey, String> {
    let binary = crate::capabilities::locate(BINARY)
        .ok_or_else(|| format!("`{BINARY}` isn't installed on this machine — run `brew install whisper-cpp`"))?;
    let model = settings.model();
    if !model.is_file() {
        return Err(format!("the whisper model isn't at {} — set its path in Settings → Voice", model.display()));
    }
    // A missing VAD model is not fatal: dictation still works, it just
    // listens to silence less carefully.
    let vad_model = settings.vad_model().filter(|p| {
        let found = p.is_file();
        if !found {
            log::warn!("voice: VAD model not found at {}, continuing without VAD", p.display());
        }
        found
    });
    Ok(LaunchKey { binary, model, vad_model })
}

fn server_args(key: &LaunchKey, port: u16) -> Vec<String> {
    let mut args = vec![
        "-m".to_string(),
        key.model.display().to_string(),
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        port.to_string(),
        // Timestamps are noise in a prompt.
        "-nt".to_string(),
    ];
    if let Some(vad) = &key.vad_model {
        args.extend(["--vad".to_string(), "-vm".to_string(), vad.display().to_string()]);
    }
    args
}

fn parse_inference(body: &str) -> Result<String, String> {
    let json: serde_json::Value = serde_json::from_str(body).map_err(|_| format!("{BINARY} returned something that isn't JSON: {}", body.trim()))?;
    if let Some(error) = json.get("error").and_then(|e| e.as_str()) {
        return Err(format!("{BINARY}: {error}"));
    }
    json.get("text").and_then(|t| t.as_str()).map(str::to_string).ok_or_else(|| format!("{BINARY} returned no text: {}", body.trim()))
}

/// Asks the OS for a free port. There's a window between dropping the
/// listener and the server binding it, but nothing else on this machine is
/// racing for random high ports in that millisecond.
fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("no free local port for {BINARY}: {e}"))?;
    listener.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}

fn wait_until_ready(server: &mut Server, stopping: &AtomicBool) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{}/health", server.port);
    let client = reqwest::blocking::Client::builder().timeout(Duration::from_secs(2)).build().map_err(|e| e.to_string())?;
    let deadline = Instant::now() + READY_TIMEOUT;
    while Instant::now() < deadline {
        if stopping.load(Ordering::Relaxed) {
            return Err("Hangar is quitting".to_string());
        }
        if let Ok(Some(status)) = server.child.try_wait() {
            let tail = server.stderr_tail.lock().map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n")).unwrap_or_default();
            return Err(format!("{BINARY} exited ({status}) while loading the model:\n{}", last_lines(&tail, 6)));
        }
        if client.get(&url).send().is_ok_and(|r| r.status().is_success()) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err(format!("{BINARY} didn't become ready within {} s", READY_TIMEOUT.as_secs()))
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn stop_server(mut server: Server, pid_file: Option<&Path>) {
    let _ = server.child.kill();
    let _ = server.child.wait();
    if let Some(path) = pid_file {
        let _ = std::fs::remove_file(path);
    }
}

/// Kills a `whisper-server` a previous run left behind, if the PID file still
/// names one. The process name is checked first so a recycled PID belonging to
/// something else is never touched.
fn reap_orphan(pid_file: &Path) {
    let Some(pid) = std::fs::read_to_string(pid_file).ok().and_then(|s| s.trim().parse::<u32>().ok()) else {
        return;
    };
    let _ = std::fs::remove_file(pid_file);
    #[cfg(unix)]
    {
        let name = Command::new("ps").args(["-p", &pid.to_string(), "-o", "comm="]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        if name.is_some_and(|n| n.ends_with(BINARY)) {
            log::info!("voice: reaping orphaned {BINARY} (pid {pid})");
            // SAFETY: plain kill(2) on a PID we just confirmed is a whisper-server.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(vad: Option<&str>) -> LaunchKey {
        LaunchKey { binary: "/opt/homebrew/bin/whisper-server".into(), model: "/m/ggml.bin".into(), vad_model: vad.map(PathBuf::from) }
    }

    #[test]
    fn server_listens_on_loopback_only_without_timestamps() {
        let args = server_args(&key(None), 4321);
        assert_eq!(args, vec!["-m", "/m/ggml.bin", "--host", "127.0.0.1", "--port", "4321", "-nt"]);
    }

    #[test]
    fn vad_is_passed_when_its_model_is_there() {
        let args = server_args(&key(Some("/m/silero.bin")), 1);
        assert!(args.ends_with(&["--vad".to_string(), "-vm".to_string(), "/m/silero.bin".to_string()]), "got {args:?}");
    }

    #[test]
    fn inference_text_is_read_and_errors_surface() {
        assert_eq!(parse_inference(r#"{"text":" Hola.\n"}"#).unwrap(), " Hola.\n");
        assert_eq!(parse_inference(r#"{"text":""}"#).unwrap(), "");
        assert!(parse_inference(r#"{"error":"failed to read audio"}"#).unwrap_err().contains("failed to read audio"));
        assert!(parse_inference("<html>").is_err());
    }

    #[test]
    fn a_missing_model_names_the_path_and_where_to_fix_it() {
        if crate::capabilities::locate(BINARY).is_none() {
            return; // the binary check fires first on this machine
        }
        let settings = VoiceSettings { model_path: "/nonexistent/ggml.bin".into(), ..VoiceSettings::default() };
        let err = launch_key(&settings).unwrap_err();
        assert!(err.contains("/nonexistent/ggml.bin") && err.contains("Settings"), "got: {err}");
    }

    /// Quitting while the model is still loading must not wait for the load,
    /// and must not leave the half-started server behind.
    #[test]
    fn shutdown_during_a_model_load_returns_fast_and_kills_the_child() {
        let settings = VoiceSettings::default();
        if crate::capabilities::locate(BINARY).is_none() || !settings.model().is_file() {
            eprintln!("skipping: whisper-server or the model is missing");
            return;
        }
        let dir = std::env::temp_dir().join(format!("hangar-voice-quit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("server.pid");
        let engine = Arc::new(Engine::new(Some(pid_file.clone())));

        let loader = engine.clone();
        let load = std::thread::spawn(move || loader.ensure_running(&VoiceSettings::default()));
        // Until the child exists and has written its PID.
        let spawned = Instant::now() + Duration::from_secs(5);
        while !pid_file.is_file() && Instant::now() < spawned {
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();

        let started = Instant::now();
        engine.shutdown();
        let result = load.join().unwrap();
        let took = started.elapsed();
        let _ = std::fs::remove_dir_all(&dir);

        assert!(took < Duration::from_secs(3), "quitting waited {took:?} on the load");
        assert!(result.is_err() || !engine.is_running(), "a load that saw `stopping` must not leave a server up");
        let alive = Command::new("kill").args(["-0", &pid.to_string()]).status().unwrap().success();
        assert!(!alive, "the half-started whisper-server (pid {pid}) is still running");
    }

    /// The real thing, no mocks: macOS speaks a sentence, a real
    /// `whisper-server` transcribes it. Skipped where the binary, the model or
    /// `say` aren't available.
    #[test]
    fn transcribes_real_spanish_speech() {
        let settings = VoiceSettings::default();
        if crate::capabilities::locate(BINARY).is_none() || !settings.model().is_file() || crate::capabilities::locate("say").is_none() {
            eprintln!("skipping: whisper-server, the model or `say` is missing");
            return;
        }
        let dir = std::env::temp_dir().join(format!("hangar-voice-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav_path = dir.join("speech.wav");
        let spoken = Command::new("say")
            .args(["-v", "Paulina", "--file-format=WAVE", "--data-format=LEI16@16000", "-o"])
            .arg(&wav_path)
            .arg("Hola, revisa el archivo de configuración y dime qué falla")
            .status()
            .unwrap();
        assert!(spoken.success());

        let engine = Engine::new(Some(dir.join("server.pid")));
        let raw = engine.transcribe(std::fs::read(&wav_path).unwrap(), &settings);
        let pid_written = dir.join("server.pid").is_file();
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);

        let text = super::super::postprocess::clean(&raw.expect("transcription failed"));
        assert!(text.to_lowercase().contains("configuración"), "got: {text:?}");
        assert!(pid_written, "the PID file is what lets the next launch reap an orphan");
        assert!(!engine.is_running());
    }
}
