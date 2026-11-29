//! Turns whisper's raw text into something safe to type into a terminal.
//!
//! Two jobs. First, a terminal prompt is one line: a newline inside dictated
//! text would submit half a sentence to an agent, so all whitespace collapses
//! to single spaces. Second, Whisper invents text over silence and noise —
//! "Gracias por ver el video", "Subtítulos realizados por…" — learnt from the
//! subtitle tracks it was trained on. VAD removes most of it before inference;
//! what slips through is dropped here, because typing a phantom sentence into
//! an agent's prompt and pressing Enter is worse than typing nothing.

/// Phrases whisper produces from silence, compared after normalising case and
/// punctuation. Only whole-utterance matches are dropped: "gracias" inside a
/// real instruction is left alone.
const HALLUCINATIONS: &[&str] = &[
    "gracias",
    "gracias por ver",
    "gracias por ver el video",
    "gracias por ver el vídeo",
    "muchas gracias",
    "muchas gracias por ver el video",
    "suscríbete",
    "suscríbete al canal",
    "thank you",
    "thanks for watching",
    "thank you for watching",
    "obrigado",
    "obrigado por assistir",
    "you",
];

/// Prefixes that mark a subtitle credit line regardless of who is credited.
const HALLUCINATION_PREFIXES: &[&str] = &[
    "subtítulos realizados por",
    "subtitulos realizados por",
    "subtítulos por",
    "subtitles by",
    "legendas pela comunidade",
    "amara.org",
];

fn normalised(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '.')
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches('.')
        .trim()
        .to_string()
}

fn is_hallucination(text: &str) -> bool {
    let n = normalised(text);
    HALLUCINATIONS.contains(&n.as_str()) || HALLUCINATION_PREFIXES.iter().any(|p| n.starts_with(p))
}

/// The text to type, or an empty string when there's nothing worth typing.
pub fn clean(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    // Sound tags can sit next to real speech ("[Music] revisa el log"), so
    // they're stripped before deciding whether anything real is left.
    let without_annotations = strip_annotations(&collapsed);
    if without_annotations.is_empty() || is_hallucination(&without_annotations) {
        return String::new();
    }
    without_annotations
}

fn strip_annotations(text: &str) -> String {
    static TAG: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let tag = TAG.get_or_init(|| regex::Regex::new(r"\[[^\]]*\]|\([^)]*\)|\*[^*]+\*|♪[^♪]*♪").unwrap());
    // Only short groups go: a real "(desde dev, no desde main)" in a dictated
    // instruction is legitimate, a one-word "(risas)" is not speech.
    let stripped = tag.replace_all(text, |caps: &regex::Captures| {
        let group = &caps[0];
        let inner = &group[group.chars().next().unwrap().len_utf8()..group.len() - group.chars().last().unwrap().len_utf8()];
        if looks_like_tag(inner) { String::new() } else { group.to_string() }
    });
    stripped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `BLANK_AUDIO`, `Music`, `música`, `risas`, `aplausos`: whisper's sound tags
/// are one or two words. Anything longer is probably real speech someone
/// chose to parenthesise.
fn looks_like_tag(inner: &str) -> bool {
    let words = inner.split_whitespace().count();
    words > 0 && words <= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_newlines_and_runs_of_spaces_into_one_line() {
        assert_eq!(clean(" Hola, revisa\nel   archivo de configuración.\n"), "Hola, revisa el archivo de configuración.");
    }

    #[test]
    fn silence_markers_become_nothing() {
        assert_eq!(clean("[BLANK_AUDIO]"), "");
        assert_eq!(clean(" (música) "), "");
        assert_eq!(clean("[Music]\n"), "");
        assert_eq!(clean(""), "");
        assert_eq!(clean("   \n "), "");
    }

    #[test]
    fn known_silence_hallucinations_are_dropped() {
        assert_eq!(clean(" Gracias por ver el video."), "");
        assert_eq!(clean("¡Gracias!"), "");
        assert_eq!(clean("Subtítulos realizados por la comunidad de Amara.org"), "");
        assert_eq!(clean(" Thank you."), "");
    }

    #[test]
    fn real_sentences_that_contain_those_words_are_kept() {
        assert_eq!(clean("gracias, ahora haz el commit"), "gracias, ahora haz el commit");
        assert_eq!(clean("revisa los subtítulos realizados por el script"), "revisa los subtítulos realizados por el script");
    }

    #[test]
    fn tags_next_to_speech_are_stripped_but_the_speech_stays() {
        assert_eq!(clean("[Music] revisa el log"), "revisa el log");
        assert_eq!(clean("haz push (risas)"), "haz push");
    }

    #[test]
    fn long_parentheticals_are_speech_not_tags() {
        assert_eq!(clean("crea la rama (desde dev, no desde main)"), "crea la rama (desde dev, no desde main)");
    }
}
