//! Debug builds only: opens, uses and closes the bubble by delivering to this
//! process the same Carbon event a real key press would, with `HANGAR_VOICE_SELFTEST`
//! set to the file to write the outcome to.
//!
//! It exists because the first prototype hung the moment a *real* shortcut
//! arrived, and every check that opened the bubble by calling the function
//! directly passed. It touches neither the user's keyboard (keys nobody types
//! stand in) nor the microphone.

use super::conversation::{Row, State};
use super::settings::VoiceSettings;
use crate::terminals::TerminalState;
use std::io::Write;
use std::sync::Mutex;
use std::time::Duration;
use tauri::AppHandle;

const OPEN: &str = "F17";
static LAST: Mutex<Option<(String, usize)>> = Mutex::new(None);
static HEARD: Mutex<Option<super::conversation::Spoken>> = Mutex::new(None);

static CHOOSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A recording to play into the list instead of the microphone, only during
/// the step that tests it: every other list stays deaf.
pub fn chooser_audio() -> Option<std::path::PathBuf> {
    if !CHOOSING.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    std::env::var_os("HANGAR_VOICE_SELFTEST_CHOOSE_WAV").map(Into::into)
}

pub fn heard(spoken: super::conversation::Spoken) {
    if let Ok(mut h) = HEARD.lock() {
        *h = Some(spoken);
    }
}

/// Streams a 16-bit mono WAV in real time, then silence, until stopped.
pub fn play_into(wav: std::path::PathBuf, tx: std::sync::mpsc::SyncSender<Vec<f32>>) -> Result<super::capture::Listening, String> {
    let bytes = std::fs::read(&wav).map_err(|e| e.to_string())?;
    let rate = u32::from_le_bytes(bytes.get(24..28).ok_or("bad wav")?.try_into().map_err(|_| "bad wav")?);
    let mut samples: Vec<f32> = bytes[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
    samples.extend(vec![0.0; rate as usize * 3]);
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::spawn(move || {
        for chunk in samples.chunks(rate as usize / 10) {
            if stop_rx.try_recv().is_ok() || tx.send(chunk.to_vec()).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = stop_rx.recv();
    });
    Ok(super::capture::Listening::from_thread(stop_tx, handle, rate))
}

pub fn active() -> bool {
    std::env::var_os("HANGAR_VOICE_SELFTEST").is_some()
}

pub fn stand_in(key: &str) -> &'static str {
    match key {
        "Digit1" => "F13",
        "Digit2" => "F14",
        "Digit3" => "F15",
        "Digit0" => "F19",
        "Enter" => "F18",
        _ => "F16", // Escape
    }
}

pub fn rows() -> Vec<Row> {
    (1..=3).map(|n| Row { number: n, id: format!("selftest-{n}"), name: format!("panel {n}"), state: TerminalState::Waiting }).collect()
}

pub fn settings(want: bool, ready: Result<(), String>, mut s: VoiceSettings) -> (bool, Result<(), String>, VoiceSettings) {
    if !active() {
        return (want, ready, s);
    }
    s.bubble_shortcut = OPEN.to_string();
    (true, Ok(()), s)
}

pub fn note(state: &State, held: usize) {
    if active() {
        let name = format!("{state:?}").split([' ', '{']).next().unwrap_or_default().to_string();
        if let Ok(mut last) = LAST.lock() {
            *last = Some((name, held));
        }
    }
}

fn press(key: &str) {
    #[repr(C)]
    struct HotKeyId {
        signature: u32,
        id: u32,
    }
    #[link(name = "Carbon", kind = "framework")]
    extern "C" {
        fn CreateEvent(allocator: *const u8, class: u32, kind: u32, when: f64, attributes: u32, out: *mut *mut u8) -> i32;
        fn SetEventParameter(event: *mut u8, name: u32, kind: u32, size: usize, data: *const HotKeyId) -> i32;
        fn SendEventToEventTarget(event: *mut u8, target: *mut u8) -> i32;
        fn GetApplicationEventTarget() -> *mut u8;
        fn ReleaseEvent(event: *mut u8);
    }
    let Ok(shortcut) = key.parse::<tauri_plugin_global_shortcut::Shortcut>() else { return };
    let code = |s: &[u8; 4]| u32::from_be_bytes(*s);
    let id = HotKeyId { signature: code(b"htrs"), id: shortcut.id() };
    // SAFETY: plain Carbon calls on the main thread; `id` outlives them all.
    unsafe {
        let mut event = std::ptr::null_mut();
        if CreateEvent(std::ptr::null(), code(b"keyb"), 5, 0.0, 0, &mut event) == 0 {
            SetEventParameter(event, code(b"----"), code(b"hkid"), std::mem::size_of::<HotKeyId>(), &id);
            SendEventToEventTarget(event, GetApplicationEventTarget());
            ReleaseEvent(event);
        }
    }
}

pub fn start(app: &AppHandle) {
    let Some(path) = std::env::var_os("HANGAR_VOICE_SELFTEST") else { return };
    let app = app.clone();
    std::thread::spawn(move || {
        let say = |line: String| {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                let _ = writeln!(f, "{line}");
            }
        };
        std::thread::sleep(Duration::from_secs(5));
        // key, state it must lead to, keys it must hold then
        let steps = [
            (OPEN, "Listing", 5),
            ("F16", "Closed", 0),
            (OPEN, "Listing", 5),
            ("F14", "Failed", 1), // the microphone stays closed on purpose
            ("F16", "Closed", 0),
            (OPEN, "Listing", 5),
            (OPEN, "Closed", 0),
        ];
        let mut ok = true;
        for (key, state, keys) in steps {
            if app.run_on_main_thread(move || press(key)).is_err() {
                ok = false;
            }
            // How long the page takes to draw the new state: a page that is
            // behind shows the old one, cut to the old height.
            let t = std::time::Instant::now();
            let want = state.to_lowercase();
            let mut drawn = None;
            while t.elapsed() < Duration::from_millis(1500) {
                std::thread::sleep(Duration::from_millis(10));
                if drawn.is_none() {
                    if let Some((phase, at)) = super::page_phase() {
                        if phase == want && at >= t {
                            drawn = Some(at.duration_since(t).as_millis());
                        }
                    }
                }
            }
            say(format!("    page drew {want} after {drawn:?} ms, height now {:?}", super::page_height()));
            let visible = super::bubble::is_visible(&app);
            let last = LAST.lock().ok().and_then(|l| l.clone());
            let good = last == Some((state.to_string(), keys)) && visible == Ok(state != "Closed");
            ok &= good;
            say(format!("{} {key}: {last:?} visible={visible:?} page={:?}", if good { "ok " } else { "BAD" }, super::page_height()));
        }
        // A finished terminal: shown, holding no keys, gone after 4 s.
        super::assistant::send(&app, super::assistant::Msg::Event(super::conversation::Event::Finished { name: "panel 3".into(), number: Some(3) }));
        std::thread::sleep(Duration::from_millis(1000));
        let last = LAST.lock().ok().and_then(|l| l.clone());
        let notice = last == Some(("Notice".to_string(), 0)) && super::bubble::is_visible(&app) == Ok(true);
        std::thread::sleep(Duration::from_millis(4500));
        let last = LAST.lock().ok().and_then(|l| l.clone());
        let gone = last == Some(("Closed".to_string(), 0)) && super::bubble::is_visible(&app) == Ok(false);
        ok &= notice && gone;
        say(format!("{} notice shown without keys, then gone: {last:?}", if notice && gone { "ok " } else { "BAD" }));

        // Every clip Dora can say is inside the app.
        use super::conversation::{Clip, SPOKEN_NUMBERS};
        let clips: Vec<Clip> = [Clip::Here, Clip::Sent, Clip::Cancelled, Clip::Unheard, Clip::Finished(None)].into_iter().chain((1..=SPOKEN_NUMBERS).map(|n| Clip::Finished(Some(n)))).collect();
        let missing: Vec<String> = clips.iter().filter(|c| super::speaker::file(&app, **c).is_none()).map(|c| c.name()).collect();
        ok &= missing.is_empty();
        say(format!("{} {} clips bundled, missing {missing:?}", if missing.is_empty() { "ok " } else { "BAD" }, clips.len() - missing.len()));

        // The wake phrase, through the library inside this bundle: proof that
        // macOS lets the signed app load it. The recording stands in for the
        // microphone, which stays closed.
        if let (Some(model), Some(wav)) = (std::env::var_os("HANGAR_VOICE_SELFTEST_WAKE_MODEL"), std::env::var_os("HANGAR_VOICE_SELFTEST_WAKE_WAV")) {
            let lib = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.parent()?.join("Frameworks/libvosk.dylib")));
            let heard = (|| {
                let model = super::wake::Model::load(lib.as_deref().ok_or("no app path")?, std::path::Path::new(&model))?;
                let filler: Vec<String> = serde_json::from_str(include_str!("../../resources/voice/wake-filler.json")).map_err(|e| e.to_string())?;
                let bytes = std::fs::read(&wav).map_err(|e| e.to_string())?;
                let rate = u32::from_le_bytes(bytes[24..28].try_into().map_err(|_| "bad wav")?);
                let mut d = super::wake::Detector::new(model, rate, &super::wake::grammar(&filler))?;
                let mut pcm: Vec<i16> = bytes[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                pcm.extend(vec![0; rate as usize]);
                Ok::<bool, String>(pcm.chunks(rate as usize / 10).fold(false, |h, c| d.feed(c) || h))
            })();
            say(format!("{} bundled libvosk loaded and heard the phrase: {heard:?}", if heard == Ok(true) { "ok " } else { "BAD" }));
            ok &= heard == Ok(true);
            super::assistant::send(&app, super::assistant::Msg::Wake);
            std::thread::sleep(Duration::from_millis(1500));
            let last = LAST.lock().ok().and_then(|l| l.clone());
            let good = last == Some(("Listing".to_string(), 5)) && super::bubble::is_visible(&app) == Ok(true);
            ok &= good;
            say(format!("{} the wake phrase opens the list: {last:?}", if good { "ok " } else { "BAD" }));
            let _ = app.run_on_main_thread(|| press("F16"));
            std::thread::sleep(Duration::from_millis(1500));
        }

        // Choosing by voice: the list hears «La tres» (a recording stands in
        // for the microphone) and goes on to dictate in the third terminal.
        if std::env::var_os("HANGAR_VOICE_SELFTEST_CHOOSE_WAV").is_some() {
            CHOOSING.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = app.run_on_main_thread(|| press(OPEN));
            std::thread::sleep(Duration::from_millis(5000));
            let heard = HEARD.lock().ok().and_then(|h| *h);
            let last = LAST.lock().ok().and_then(|l| l.clone());
            // The dictation's own microphone stays closed in the self-test, so
            // it ends in Failed: what matters is that it left the list.
            let good = heard == Some(super::conversation::Spoken::Pick(3)) && last.as_ref().is_some_and(|l| l.0 == "Failed");
            ok &= good;
            say(format!("{} the list heard {heard:?} and went on to dictate: {last:?}", if good { "ok " } else { "BAD" }));
            CHOOSING.store(false, std::sync::atomic::Ordering::Relaxed);
            let _ = app.run_on_main_thread(|| press("F16"));
            std::thread::sleep(Duration::from_millis(1500));
        }

        // Left open: it has to close by itself.
        let _ = app.run_on_main_thread(|| press(OPEN));
        std::thread::sleep(Duration::from_millis(super::conversation::LIST_MS + 1500));
        let last = LAST.lock().ok().and_then(|l| l.clone());
        let good = last == Some(("Closed".to_string(), 0)) && super::bubble::is_visible(&app) == Ok(false);
        say(format!("{} unanswered list closed itself: {last:?}", if good { "ok " } else { "BAD" }));
        say(if ok && good { "SELFTEST PASSED" } else { "SELFTEST FAILED" }.to_string());
        app.exit(0);
    });
}
