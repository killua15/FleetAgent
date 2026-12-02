//! «Hangar, ¿estás ahí?»: the wake phrase, spotted by Vosk with a closed
//! grammar. The phrase competes with a few thousand ordinary words, so speech
//! that only sounds like it lands on those instead.
//!
//! Measured on the user's own voice before shipping (December 2026): 7/7 calls
//! at half a metre, 6/7 at two metres, 3/7 with a video talking over them; no
//! wake in 1.4 hours of Spanish audiobooks. Hence a beta, off by default.
//!
//! `libvosk.dylib` (Apache-2.0) ships inside the app and is loaded when the
//! feature is turned on. The Spanish model (Apache-2.0, 39 MB) is downloaded
//! on request and checked against a pinned SHA-256 before it is used.

use std::ffi::{c_char, c_int, c_short, c_void, CStr, CString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const PHRASE: [&str; 3] = ["hangar", "estás", "ahí"];
pub const MODEL_NAME: &str = "vosk-model-small-es-0.42";
const MODEL_URL: &str = "https://alphacephei.com/vosk/models/vosk-model-small-es-0.42.zip";
const MODEL_SHA256: &str = "09b239888f633ef2f0b4e09736e3d9936acfd810bc65d53fad45261762c6511f";

/// The grammar: the phrase, then everything it must not be confused with.
pub fn grammar(filler: &[String]) -> String {
    let mut entries: Vec<String> = vec![PHRASE.join(" ")];
    entries.extend(filler.iter().filter(|w| !PHRASE.contains(&w.as_str())).cloned());
    entries.extend(["estás".to_string(), "ahí".to_string(), "[unk]".to_string()]);
    serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string())
}

/// Whether a Vosk result holds the three words in a row.
pub fn has_phrase(result: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(result) else { return false };
    let words: Vec<&str> = match v.get("result").and_then(|r| r.as_array()) {
        Some(r) => r.iter().filter_map(|w| w.get("word")?.as_str()).collect(),
        None => v.get("text").and_then(|t| t.as_str()).unwrap_or_default().split_whitespace().collect(),
    };
    words.windows(3).any(|w| w == PHRASE)
}

/// Mono `[-1, 1]` to what Vosk eats.
pub fn to_i16(samples: &[f32]) -> Vec<i16> {
    samples.iter().map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).collect()
}

/// The functions of libvosk this uses, looked up when the feature is turned on.
struct Lib {
    _lib: libloading::Library,
    model_new: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    model_free: unsafe extern "C" fn(*mut c_void),
    recognizer_new_grm: unsafe extern "C" fn(*mut c_void, f32, *const c_char) -> *mut c_void,
    recognizer_set_words: unsafe extern "C" fn(*mut c_void, c_int),
    recognizer_accept_waveform_s: unsafe extern "C" fn(*mut c_void, *const c_short, c_int) -> c_int,
    recognizer_result: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    recognizer_free: unsafe extern "C" fn(*mut c_void),
}

impl Lib {
    fn open(path: &Path) -> Result<Self, String> {
        // SAFETY: the library is the one bundled and signed with the app; the
        // symbols are Vosk's documented C API, with these exact signatures.
        unsafe {
            let lib = libloading::Library::new(path).map_err(|e| format!("no se pudo cargar el motor de voz: {e}"))?;
            let set_log_level: libloading::Symbol<unsafe extern "C" fn(c_int)> = lib.get(b"vosk_set_log_level\0").map_err(|e| e.to_string())?;
            set_log_level(-1);
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("{}: {e}", $name))?
                };
            }
            Ok(Self {
                model_new: sym!("vosk_model_new"),
                model_free: sym!("vosk_model_free"),
                recognizer_new_grm: sym!("vosk_recognizer_new_grm"),
                recognizer_set_words: sym!("vosk_recognizer_set_words"),
                recognizer_accept_waveform_s: sym!("vosk_recognizer_accept_waveform_s"),
                recognizer_result: sym!("vosk_recognizer_result"),
                recognizer_free: sym!("vosk_recognizer_free"),
                _lib: lib,
            })
        }
    }
}

/// A loaded model. Loading takes about a second, so it is kept while the
/// feature is on.
pub struct Model {
    lib: Arc<Lib>,
    ptr: *mut c_void,
}

// SAFETY: a Vosk model is immutable once loaded and documented as shareable
// between recognizers on different threads.
unsafe impl Send for Model {}
unsafe impl Sync for Model {}

impl Model {
    pub fn load(lib_path: &Path, model_dir: &Path) -> Result<Arc<Self>, String> {
        let lib = Arc::new(Lib::open(lib_path)?);
        let dir = CString::new(model_dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: a valid C string; a null return means the model didn't load.
        let ptr = unsafe { (lib.model_new)(dir.as_ptr()) };
        if ptr.is_null() {
            return Err(format!("el modelo de voz en {} no se pudo cargar", model_dir.display()));
        }
        Ok(Arc::new(Self { lib, ptr }))
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: created by model_new, freed once.
        unsafe { (self.lib.model_free)(self.ptr) }
    }
}

/// One recognizer over one stream of audio, under one grammar.
pub struct Recognizer {
    model: Arc<Model>,
    ptr: *mut c_void,
}

// SAFETY: used from one thread at a time (a listener's worker).
unsafe impl Send for Recognizer {}

impl Recognizer {
    pub fn new(model: Arc<Model>, rate: u32, grammar: &str) -> Result<Self, String> {
        let g = CString::new(grammar).map_err(|e| e.to_string())?;
        // SAFETY: the model outlives the recognizer through the Arc.
        let ptr = unsafe { (model.lib.recognizer_new_grm)(model.ptr, rate as f32, g.as_ptr()) };
        if ptr.is_null() {
            return Err("el reconocedor de voz no se pudo crear".to_string());
        }
        unsafe { (model.lib.recognizer_set_words)(ptr, 1) };
        Ok(Self { model, ptr })
    }

    /// Feeds audio. The JSON result when an utterance has just ended.
    pub fn feed(&mut self, samples: &[i16]) -> Option<String> {
        if samples.is_empty() {
            return None;
        }
        let lib = &self.model.lib;
        // SAFETY: the slice is valid for its length; the result string is
        // owned by the recognizer and valid until the next call.
        unsafe {
            if (lib.recognizer_accept_waveform_s)(self.ptr, samples.as_ptr(), samples.len() as c_int) != 1 {
                return None;
            }
            let result = (lib.recognizer_result)(self.ptr);
            (!result.is_null()).then(|| CStr::from_ptr(result).to_string_lossy().into_owned())
        }
    }
}

impl Drop for Recognizer {
    fn drop(&mut self) {
        // SAFETY: created by recognizer_new_grm, freed once.
        unsafe { (self.model.lib.recognizer_free)(self.ptr) }
    }
}

/// The wake phrase, over a [`Recognizer`].
pub struct Detector(Recognizer);

impl Detector {
    pub fn new(model: Arc<Model>, rate: u32, grammar: &str) -> Result<Self, String> {
        Recognizer::new(model, rate, grammar).map(Self)
    }

    /// True when an utterance ended and it held the phrase.
    pub fn feed(&mut self, samples: &[i16]) -> bool {
        self.0.feed(samples).is_some_and(|r| has_phrase(&r))
    }
}

const NUMBERS: [&str; 20] = [
    "uno", "dos", "tres", "cuatro", "cinco", "seis", "siete", "ocho", "nueve", "diez", "once", "doce", "trece", "catorce", "quince", "dieciséis",
    "diecisiete", "dieciocho", "diecinueve", "veinte",
];
/// Below this confidence on the number, a command is ignored. Set on half the
/// synthetic voices (December 2026): the lowest at which none of them was
/// taken for the wrong number, and no phrase that isn't a command chose one.
pub const CHOICE_CONFIDENCE: f32 = 0.94;

/// Every way to say a choice to a list of `count` terminals: «la tres»,
/// «número tres», «tres», «todas», «cancela». Only numbers that are in the
/// list: «dieciocho» can't be mistaken for «ocho» if there are twelve.
fn commands(count: usize) -> Vec<String> {
    let numbers = &NUMBERS[..count.min(NUMBERS.len())];
    let mut out: Vec<String> = numbers.iter().flat_map(|n| [format!("la {n}"), format!("número {n}"), n.to_string()]).collect();
    out.extend(["todas", "todas las terminales", "cancela", "cancelar"].map(String::from));
    out
}

/// The grammar for choosing: the commands, then ordinary words for anything
/// else to land on. No number is a filler word, so a number is only ever
/// heard as a command.
pub fn command_grammar(count: usize, filler: &[String]) -> String {
    let reserved = |w: &str| NUMBERS.contains(&w) || matches!(w, "todas" | "cancela" | "cancelar" | "número");
    let mut entries = commands(count);
    entries.extend(filler.iter().filter(|w| !reserved(w)).cloned());
    entries.push("[unk]".to_string());
    serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string())
}

/// What a finished utterance chose, if it was a command and nothing else, and
/// the number was heard clearly enough.
pub fn choice(result: &str, count: usize) -> Option<super::conversation::Spoken> {
    use super::conversation::Spoken;
    let v: serde_json::Value = serde_json::from_str(result).ok()?;
    let words: Vec<(&str, f32)> = v.get("result")?.as_array()?.iter().filter_map(|w| Some((w.get("word")?.as_str()?, w.get("conf")?.as_f64()? as f32))).collect();
    let text = words.iter().map(|w| w.0).collect::<Vec<_>>().join(" ");
    if !commands(count).contains(&text) {
        return None;
    }
    // «la» and «número» only frame it: the number is what has to be clear.
    let confidence = words.iter().filter(|w| !matches!(w.0, "la" | "número" | "las" | "terminales")).map(|w| w.1).fold(1.0f32, f32::min);
    if confidence < CHOICE_CONFIDENCE {
        return None;
    }
    let last = words.last()?.0;
    match last {
        "todas" | "terminales" => Some(Spoken::All),
        "cancela" | "cancelar" => Some(Spoken::Cancel),
        n => NUMBERS.iter().position(|x| *x == n).map(|i| Spoken::Pick(i + 1)),
    }
}

pub fn model_dir(models: &Path) -> PathBuf {
    models.join(MODEL_NAME)
}

pub fn model_installed(models: &Path) -> bool {
    model_dir(models).join("am").join("final.mdl").is_file()
}

/// Downloads the model, checks it against the pinned hash and unpacks it.
/// Nothing is left half-installed: the folder appears only when complete.
pub fn install_model(models: &Path, mut progress: impl FnMut(u64, u64)) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    std::fs::create_dir_all(models).map_err(|e| e.to_string())?;
    let zip = models.join(format!("{MODEL_NAME}.zip.part"));
    let mut response = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| e.to_string())?
        .get(MODEL_URL)
        .send()
        .map_err(|e| format!("no se pudo descargar el modelo: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("la descarga del modelo respondió {}", response.status()));
    }
    let total = response.content_length().unwrap_or(0);
    let mut file = std::fs::File::create(&zip).map_err(|e| e.to_string())?;
    let (mut hash, mut done, mut buf) = (Sha256::new(), 0u64, vec![0u8; 64 * 1024]);
    loop {
        let n = response.read(&mut buf).map_err(|e| format!("la descarga se cortó: {e}"))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        progress(done, total);
    }
    drop(file);
    let got = hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
    if got != MODEL_SHA256 {
        let _ = std::fs::remove_file(&zip);
        return Err("el modelo descargado no es el esperado (firma distinta); no se ha instalado".to_string());
    }
    let unpack = models.join(format!("{MODEL_NAME}.unpacking"));
    let _ = std::fs::remove_dir_all(&unpack);
    let status = std::process::Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(&zip).arg(&unpack).status().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&zip);
    if !status.success() {
        let _ = std::fs::remove_dir_all(&unpack);
        return Err("no se pudo descomprimir el modelo".to_string());
    }
    let inner = unpack.join(MODEL_NAME);
    let _ = std::fs::remove_dir_all(model_dir(models));
    std::fs::rename(&inner, model_dir(models)).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&unpack);
    if model_installed(models) { Ok(()) } else { Err("el modelo se descomprimió incompleto".to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(words: &[&str]) -> String {
        let r: Vec<_> = words.iter().map(|w| serde_json::json!({ "word": w, "conf": 1.0 })).collect();
        serde_json::json!({ "result": r, "text": words.join(" ") }).to_string()
    }

    #[test]
    fn the_phrase_wakes_it_anywhere_in_the_utterance() {
        assert!(has_phrase(&result(&["hangar", "estás", "ahí"])));
        assert!(has_phrase(&result(&["oye", "hangar", "estás", "ahí"])));
    }

    #[test]
    fn its_pieces_or_a_near_miss_do_not() {
        assert!(!has_phrase(&result(&["hangar"])));
        assert!(!has_phrase(&result(&["estás", "ahí"])));
        assert!(!has_phrase(&result(&["el", "hangar", "está", "ahí"])));
        assert!(!has_phrase(&result(&["hangar", "ahí", "estás"])));
        assert!(!has_phrase(r#"{"text": ""}"#));
        assert!(!has_phrase("not json"));
    }

    #[test]
    fn a_result_without_word_timings_is_read_from_its_text() {
        assert!(has_phrase(r#"{"text": "hangar estás ahí"}"#));
    }

    #[test]
    fn the_grammar_has_the_phrase_once_and_room_for_everything_else() {
        let g: Vec<String> = serde_json::from_str(&grammar(&["de".into(), "hangar".into(), "estás".into()])).unwrap();
        assert_eq!(g[0], "hangar estás ahí");
        assert_eq!(g.iter().filter(|w| w.as_str() == "hangar").count(), 0, "the name alone must not be a word of its own");
        assert!(g.contains(&"[unk]".to_string()) && g.contains(&"de".to_string()) && g.contains(&"estás".to_string()));
    }

    #[test]
    fn the_shipped_filler_is_a_real_list() {
        let raw = include_str!("../../resources/voice/wake-filler.json");
        let words: Vec<String> = serde_json::from_str(raw).unwrap();
        assert!(words.len() > 3000);
        assert!(!words.iter().any(|w| PHRASE.contains(&w.as_str())));
    }

    /// The real thing, end to end, when given a library, a model and recordings:
    /// `HANGAR_TEST_VOSK_LIB`, `HANGAR_TEST_VOSK_MODEL` and `HANGAR_TEST_VOSK_WAVS`, a
    /// file of `expected<TAB>path.wav` lines (1 = the phrase, 0 = anything else).
    /// The user's recordings never go into the repository, so it is ignored.
    #[test]
    #[ignore]
    fn detects_the_phrase_in_real_recordings() {
        let (Some(lib), Some(model), Some(list)) =
            (std::env::var_os("HANGAR_TEST_VOSK_LIB"), std::env::var_os("HANGAR_TEST_VOSK_MODEL"), std::env::var_os("HANGAR_TEST_VOSK_WAVS"))
        else {
            return;
        };
        let model = Model::load(Path::new(&lib), Path::new(&model)).unwrap();
        let filler: Vec<String> = serde_json::from_str(include_str!("../../resources/voice/wake-filler.json")).unwrap();
        let grammar = grammar(&filler);
        let (mut right, mut wrong, mut total) = (0, Vec::new(), 0);
        for line in std::fs::read_to_string(list).unwrap().lines() {
            let (want, path) = line.split_once('\t').unwrap();
            let bytes = std::fs::read(path).unwrap();
            // 44-byte PCM16 mono header, as `wav::encode_pcm16_mono` writes it.
            let rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
            let mut pcm: Vec<i16> = vec![0; rate as usize / 2];
            pcm.extend(bytes[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
            pcm.extend(vec![0; rate as usize]);
            let mut d = Detector::new(model.clone(), rate, &grammar).unwrap();
            let heard = pcm.chunks(rate as usize / 10).fold(false, |h, c| d.feed(c) || h);
            total += 1;
            if heard == (want == "1") {
                right += 1;
            } else {
                wrong.push(format!("{want} {path}"));
            }
        }
        println!("right {right}/{total}; wrong: {wrong:#?}");
    }

    /// Like `detects_the_phrase_in_real_recordings`, for choosing: lines of
    /// `expected<TAB>path.wav` in `HANGAR_TEST_VOSK_CMDS` (n, 0 = todas,
    /// -1 = cancela, x = nothing), against a list of twelve.
    #[test]
    #[ignore]
    fn chooses_from_real_recordings() {
        use super::super::conversation::Spoken;
        let (Some(lib), Some(model), Some(list)) =
            (std::env::var_os("HANGAR_TEST_VOSK_LIB"), std::env::var_os("HANGAR_TEST_VOSK_MODEL"), std::env::var_os("HANGAR_TEST_VOSK_CMDS"))
        else {
            return;
        };
        let model = Model::load(Path::new(&lib), Path::new(&model)).unwrap();
        let filler: Vec<String> = serde_json::from_str(include_str!("../../resources/voice/wake-filler.json")).unwrap();
        let grammar = command_grammar(12, &filler);
        let (mut right, mut wrong, mut missed, mut false_picks) = (0, Vec::new(), 0, 0);
        for line in std::fs::read_to_string(list).unwrap().lines() {
            let (want, path) = line.split_once('\t').unwrap();
            let bytes = std::fs::read(path).unwrap();
            let rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
            let mut pcm: Vec<i16> = vec![0; rate as usize / 2];
            pcm.extend(bytes[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
            pcm.extend(vec![0; rate as usize]);
            let mut r = Recognizer::new(model.clone(), rate, &grammar).unwrap();
            let got = pcm.chunks(rate as usize / 10).find_map(|c| r.feed(c).and_then(|res| choice(&res, 12)));
            let expect = match want {
                "x" => None,
                "0" => Some(Spoken::All),
                "-1" => Some(Spoken::Cancel),
                n => Some(Spoken::Pick(n.parse().unwrap())),
            };
            match (expect, got) {
                (None, Some(_)) => false_picks += 1,
                (None, None) => right += 1,
                (Some(_), None) => missed += 1,
                (Some(e), Some(g)) if e == g => right += 1,
                (Some(_), Some(g)) => wrong.push(format!("{want} -> {g:?} {path}")),
            }
        }
        println!("right {right}, missed {missed}, wrong {}, picked from non-commands {false_picks}: {wrong:#?}", wrong.len());
    }

    fn said(words: &[(&str, f64)]) -> String {
        let r: Vec<_> = words.iter().map(|(w, c)| serde_json::json!({ "word": w, "conf": c })).collect();
        serde_json::json!({ "result": r }).to_string()
    }

    #[test]
    fn a_number_alone_or_framed_is_a_choice() {
        use super::super::conversation::Spoken;
        assert_eq!(choice(&said(&[("la", 0.5), ("tres", 1.0)]), 12), Some(Spoken::Pick(3)));
        assert_eq!(choice(&said(&[("número", 1.0), ("doce", 0.99)]), 12), Some(Spoken::Pick(12)));
        assert_eq!(choice(&said(&[("siete", 0.97)]), 12), Some(Spoken::Pick(7)));
        assert_eq!(choice(&said(&[("todas", 1.0)]), 3), Some(Spoken::All));
        assert_eq!(choice(&said(&[("todas", 1.0), ("las", 0.4), ("terminales", 1.0)]), 3), Some(Spoken::All));
        assert_eq!(choice(&said(&[("cancela", 1.0)]), 3), Some(Spoken::Cancel));
    }

    #[test]
    fn a_number_in_a_sentence_a_doubtful_one_or_one_past_the_list_is_not() {
        assert_eq!(choice(&said(&[("hay", 1.0), ("que", 1.0), ("cargar", 1.0), ("la", 1.0), ("tres", 1.0)]), 12), None);
        assert_eq!(choice(&said(&[("la", 1.0), ("tres", 0.6)]), 12), None);
        assert_eq!(choice(&said(&[("la", 1.0), ("quince", 1.0)]), 12), None);
        assert_eq!(choice(r#"{"text": ""}"#, 12), None);
        assert_eq!(choice("not json", 12), None);
    }

    #[test]
    fn the_command_grammar_offers_only_the_numbers_in_the_list() {
        let g: Vec<String> = serde_json::from_str(&command_grammar(3, &["de".into(), "tres".into(), "seis".into(), "casa".into()])).unwrap();
        assert!(g.contains(&"la tres".to_string()) && g.contains(&"casa".to_string()) && g.contains(&"[unk]".to_string()));
        assert!(!g.iter().any(|w| w.contains("cuatro")), "no fourth terminal");
        assert!(!g.contains(&"seis".to_string()), "a number is never a filler word");
        assert_eq!(g.iter().filter(|w| w.as_str() == "tres").count(), 1);
    }

    #[test]
    fn samples_are_scaled_and_clipped() {
        assert_eq!(to_i16(&[0.0, 1.0, -1.0, 2.0]), vec![0, i16::MAX, -i16::MAX, i16::MAX]);
    }
}
