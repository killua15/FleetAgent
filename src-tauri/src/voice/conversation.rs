//! What the menu-bar bubble does, as a pure function: a state, an event, the
//! next state and the effects to carry out. No window, microphone or clock in
//! here, so every path can be tested — in particular that all of them give
//! back the microphone and the keys they borrowed from the user.

use crate::terminals::TerminalState;
use serde::Serialize;

/// No choice in this long and the bubble goes away.
pub const LIST_MS: u64 = 10_000;
/// Always on show before it is typed, whatever the dictation setting says:
/// the user may be looking at another app.
pub const PREVIEW_MS: u64 = 3_000;
const DONE_MS: u64 = 1_600;
const NOTICE_MS: u64 = 4_000;
const FAILED_MS: u64 = 6_000;
/// A safety net above the recorder's own cap.
const DICTATING_MS: u64 = (super::capture::MAX_SECONDS as u64) * 1000;

/// One numbered terminal. The numbers are frozen while the bubble is open.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub number: usize,
    pub id: String,
    pub name: String,
    pub state: TerminalState,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum State {
    #[default]
    Closed,
    Listing {
        rows: Vec<Row>,
    },
    Dictating {
        targets: Vec<Row>,
    },
    Transcribing {
        targets: Vec<Row>,
    },
    Preview {
        targets: Vec<Row>,
        text: String,
    },
    /// Being typed. The targets are remembered to watch them once it lands.
    Sending {
        targets: Vec<Row>,
    },
    Done {
        message: String,
    },
    Failed {
        message: String,
    },
    /// "docs ha terminado": shown for a moment, holding no keys.
    Notice {
        message: String,
    },
}

/// What Dora can say. The file names are in `resources/voice/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clip {
    Here,
    Sent,
    Cancelled,
    Unheard,
    /// The number the terminal has now, if it is one Dora can say.
    Finished(Option<usize>),
    /// What she heard when a terminal was chosen by voice: «La tres».
    Picked(usize),
    /// «Todas».
    PickedAll,
}

/// Clips exist for "La uno" to "La veinte".
pub const SPOKEN_NUMBERS: usize = 20;

impl Clip {
    pub fn name(self) -> String {
        match self {
            Clip::Here => "here".into(),
            Clip::Sent => "sent".into(),
            Clip::Cancelled => "cancelled".into(),
            Clip::Unheard => "unheard".into(),
            Clip::Finished(Some(n)) if (1..=SPOKEN_NUMBERS).contains(&n) => format!("finished-{n}"),
            Clip::Finished(_) => "finished".into(),
            Clip::Picked(n) if (1..=SPOKEN_NUMBERS).contains(&n) => format!("pick-{n}"),
            // Past twenty there is no clip; the bubble shows the number.
            Clip::Picked(_) => "here".into(),
            Clip::PickedAll => "pick-all".into(),
        }
    }
}

/// A choice said aloud while the list is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spoken {
    Pick(usize),
    All,
    Cancel,
}

/// Everything that takes time carries the `turn` it was started in; a result
/// from an earlier turn is dropped instead of acting on the wrong bubble.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The shortcut, with the terminals as they are now.
    Toggle { rows: Vec<Row> },
    /// The wake phrase. Opens the list even for one terminal: nobody chose
    /// anything yet, so no microphone opens for dictation. Never closes.
    Wake { rows: Vec<Row> },
    /// A number key or a click. 0 is every terminal in the list.
    Pick(usize),
    /// Esc or the close button.
    Cancel,
    /// Enter or the send button.
    Confirm,
    MicFailed { turn: u64, message: String },
    /// The speaker went quiet after talking.
    SpeechEnded { turn: u64 },
    /// Nobody spoke.
    NothingSaid { turn: u64 },
    Transcribed { turn: u64, result: Result<String, String> },
    Sent { turn: u64, result: Result<String, String> },
    TimedOut { turn: u64 },
    /// A choice heard by the list's own microphone.
    Heard { turn: u64, spoken: Spoken },
    /// A terminal the bubble sent to has finished. `number` is its place in
    /// the grid now.
    Finished { name: String, number: Option<usize> },
}

/// The keys the bubble takes from whatever app is in front, for exactly as
/// long as it can do something with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Keys {
    pub esc: bool,
    pub enter: bool,
    /// 1 to this many.
    pub digits: usize,
    /// The 0 key: every terminal.
    pub all: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Show,
    Hide,
    Keys(Keys),
    StartMic { turn: u64 },
    /// Close the microphone and throw the audio away.
    DropMic,
    /// Close the microphone and transcribe what it heard.
    Transcribe { turn: u64 },
    Send { turn: u64, targets: Vec<Row>, text: String },
    Timer { turn: u64, ms: u64 },
    /// The numbers to draw on the panels of the main window; empty clears them.
    Number(Vec<Row>),
    Say(Clip),
    /// Stop talking: a microphone is about to open.
    Hush,
    /// Remember these terminals, to say when they finish.
    Watch(Vec<String>),
    /// Listen for «la tres», «todas», «cancela» while the list is open. The
    /// driver waits for Dora to finish first. `count` is how many rows there
    /// are: only those numbers can be said.
    StartChooser { turn: u64, count: usize },
    StopChooser,
    /// Let Dora finish what she is saying before the next effect.
    AwaitSpeech,
}

#[derive(Debug, Clone, Default)]
pub struct Conversation {
    pub state: State,
    /// Bumped on every transition.
    pub turn: u64,
    /// Set while entering a dictation chosen by voice: Dora says it back.
    confirm: Option<Clip>,
}

impl Conversation {
    /// The state moves; everything the state needs is returned as effects.
    pub fn step(&mut self, event: Event) -> Vec<Effect> {
        let stale = match &event {
            Event::MicFailed { turn, .. }
            | Event::SpeechEnded { turn }
            | Event::NothingSaid { turn }
            | Event::Transcribed { turn, .. }
            | Event::Sent { turn, .. }
            | Event::Heard { turn, .. }
            | Event::TimedOut { turn } => *turn != self.turn,
            _ => false,
        };
        if stale {
            return Vec::new();
        }
        let cancelled = event == Event::Cancel;
        let announced = match &event {
            Event::Finished { number, .. } => *number,
            _ => None,
        };
        let next = match (&self.state, event) {
            (State::Closed | State::Done { .. } | State::Failed { .. } | State::Notice { .. }, Event::Toggle { rows }) => open(rows),
            (State::Closed | State::Done { .. } | State::Failed { .. } | State::Notice { .. }, Event::Wake { rows }) => {
                if rows.is_empty() { open(rows) } else { State::Listing { rows } }
            }
            // Only into an idle bubble: the driver holds it until then.
            (State::Closed, Event::Finished { name, .. }) => State::Notice { message: format!("{name} ha terminado") },
            (State::Listing { .. }, Event::Toggle { .. }) => State::Closed,
            (State::Dictating { targets }, Event::Toggle { .. } | Event::SpeechEnded { .. } | Event::TimedOut { .. }) => {
                State::Transcribing { targets: targets.clone() }
            }
            (State::Listing { rows }, Event::Pick(n)) => match picked(rows, n) {
                Some(targets) => State::Dictating { targets },
                None => return Vec::new(),
            },
            (State::Listing { rows }, Event::Heard { spoken, .. }) => {
                let (n, clip) = match spoken {
                    Spoken::Cancel => return self.cancel_from_voice(),
                    Spoken::All => (0, Clip::PickedAll),
                    Spoken::Pick(n) => (n, Clip::Picked(n)),
                };
                // A number that isn't in the list: keep listening.
                let Some(targets) = (n != 0 || !rows.is_empty()).then(|| picked(rows, n)).flatten() else { return Vec::new() };
                self.confirm = Some(clip);
                State::Dictating { targets }
            }
            (State::Dictating { .. }, Event::MicFailed { message, .. }) => State::Failed { message },
            (State::Dictating { .. }, Event::NothingSaid { .. }) => State::Failed { message: UNHEARD.into() },
            (State::Transcribing { targets }, Event::Transcribed { result, .. }) => match result {
                Err(message) => State::Failed { message },
                Ok(text) if text.is_empty() => State::Failed { message: "No se oyó nada que escribir.".into() },
                // On a permission prompt, these answer it.
                Ok(text) if super::postprocess::answers_a_prompt(&text) => {
                    State::Failed { message: format!("«{text}» podría aprobar un permiso, así que no se envía por voz.") }
                }
                Ok(text) => State::Preview { targets: targets.clone(), text },
            },
            (State::Preview { targets, .. }, Event::Confirm | Event::TimedOut { .. }) => State::Sending { targets: targets.clone() },
            (State::Sending { .. }, Event::Sent { result, .. }) => match result {
                Ok(names) => State::Done { message: format!("Enviado a {names}") },
                Err(message) => State::Failed { message },
            },
            (State::Listing { .. } | State::Done { .. } | State::Failed { .. } | State::Notice { .. }, Event::TimedOut { .. }) => State::Closed,
            // Once it is being typed there is nothing left to cancel.
            (State::Closed | State::Sending { .. }, _) => return Vec::new(),
            (_, Event::Cancel) => State::Closed,
            _ => return Vec::new(),
        };
        // Closing a notice is not cancelling anything.
        let said = match (&self.state, &next) {
            (State::Notice { .. }, _) => None,
            (_, State::Closed) if cancelled => Some(Clip::Cancelled),
            (_, State::Failed { message }) if message == UNHEARD => Some(Clip::Unheard),
            (_, State::Notice { .. }) => Some(Clip::Finished(announced)),
            _ => None,
        };
        let mut fx = self.enter(next);
        if let Some(clip) = said {
            fx.push(Effect::Say(clip));
        }
        fx
    }

    /// «Cancela» heard in the list: the same as Esc.
    fn cancel_from_voice(&mut self) -> Vec<Effect> {
        let mut fx = self.enter(State::Closed);
        fx.push(Effect::Say(Clip::Cancelled));
        fx
    }

    fn enter(&mut self, next: State) -> Vec<Effect> {
        let before = std::mem::replace(&mut self.state, next);
        self.turn += 1;
        let turn = self.turn;
        let mut fx = Vec::new();
        let confirm = self.confirm.take();

        // Give back first, so nothing borrowed outlives what needed it. The
        // list's microphone goes before any other can open.
        if matches!(before, State::Listing { .. }) {
            fx.push(Effect::StopChooser);
        }
        let transcribing = matches!(self.state, State::Transcribing { .. });
        if matches!(before, State::Dictating { .. }) && !transcribing {
            fx.push(Effect::DropMic);
        }
        if matches!(before, State::Listing { .. }) {
            fx.push(Effect::Number(Vec::new()));
        }
        fx.push(Effect::Keys(keys(&self.state)));
        if self.state == State::Closed {
            fx.push(Effect::Hide);
        } else if before == State::Closed {
            fx.push(Effect::Show);
        }

        match &self.state {
            State::Closed => {}
            State::Listing { rows } => {
                fx.push(Effect::Say(Clip::Here));
                fx.push(Effect::Number(rows.clone()));
                fx.push(Effect::StartChooser { turn, count: rows.len() });
                fx.push(Effect::Timer { turn, ms: LIST_MS });
            }
            State::Dictating { .. } => {
                // Chosen by voice: Dora says what she understood, and the
                // dictation opens once she's done, so it doesn't hear her.
                // Chosen by key: nothing to say, so she just stops.
                if let Some(clip) = confirm {
                    fx.push(Effect::Say(clip));
                    fx.push(Effect::AwaitSpeech);
                } else {
                    fx.push(Effect::Hush);
                }
                fx.push(Effect::StartMic { turn });
                fx.push(Effect::Timer { turn, ms: DICTATING_MS });
            }
            State::Transcribing { .. } => fx.push(Effect::Transcribe { turn }),
            State::Preview { .. } => fx.push(Effect::Timer { turn, ms: PREVIEW_MS }),
            State::Sending { .. } => {
                let State::Preview { targets, text } = before else { unreachable!("only a preview is sent") };
                fx.push(Effect::Send { turn, targets, text });
            }
            State::Done { .. } => {
                // Only now: typing the text looks like the user typing, and
                // that cancels a watch.
                if let State::Sending { targets } = &before {
                    fx.push(Effect::Watch(targets.iter().map(|t| t.id.clone()).collect()));
                }
                fx.push(Effect::Say(Clip::Sent));
                fx.push(Effect::Timer { turn, ms: DONE_MS });
            }
            State::Notice { .. } => fx.push(Effect::Timer { turn, ms: NOTICE_MS }),
            State::Failed { .. } => fx.push(Effect::Timer { turn, ms: FAILED_MS }),
        }
        fx
    }
}

const UNHEARD: &str = "No te he oído.";

/// With one terminal there is nothing to choose.
fn open(rows: Vec<Row>) -> State {
    match rows.len() {
        0 => State::Failed { message: "No hay terminales en el layout central.".into() },
        1 => State::Dictating { targets: rows },
        _ => State::Listing { rows },
    }
}

fn picked(rows: &[Row], n: usize) -> Option<Vec<Row>> {
    if n == 0 {
        return Some(rows.to_vec());
    }
    rows.iter().find(|r| r.number == n).map(|r| vec![r.clone()])
}

fn keys(state: &State) -> Keys {
    match state {
        // Done and Sending are over in a moment, and Esc is how an agent is
        // interrupted: leave it alone.
        State::Closed | State::Done { .. } | State::Sending { .. } | State::Notice { .. } => Keys::default(),
        State::Listing { rows } => Keys { esc: true, enter: false, digits: rows.len().min(9), all: true },
        State::Dictating { .. } | State::Transcribing { .. } | State::Failed { .. } => Keys { esc: true, ..Keys::default() },
        State::Preview { .. } => Keys { esc: true, enter: true, ..Keys::default() },
    }
}

/// The terminals on screen, numbered the way the grid shows them: `order` is
/// what the Terminals screen last published, anything it doesn't know yet goes
/// after, and one folded into the rail is left out even if it was published.
pub fn number_rows(order: &[String], rows: Vec<(String, String, TerminalState, bool)>) -> Vec<Row> {
    let mut open: Vec<_> = rows.into_iter().filter(|(_, _, state, minimized)| !minimized && *state != TerminalState::Exited).collect();
    let at = |id: &str| order.iter().position(|o| o == id).unwrap_or(usize::MAX);
    open.sort_by(|a, b| at(&a.0).cmp(&at(&b.0)).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())).then_with(|| a.0.cmp(&b.0)));
    open.into_iter().enumerate().map(|(i, (id, name, state, _))| Row { number: i + 1, id, name, state }).collect()
}

/// `api`, `api y web`, `api, web y 2 más`.
pub fn names(rows: &[Row]) -> String {
    let n: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    match n.as_slice() {
        [] => String::new(),
        [a] => a.to_string(),
        [a, b] => format!("{a} y {b}"),
        [a, b, c] => format!("{a}, {b} y {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} y {} más", rest.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(n: usize) -> Vec<Row> {
        (1..=n).map(|i| Row { number: i, id: format!("t{i}"), name: format!("term{i}"), state: TerminalState::Idle }).collect()
    }

    /// What the outside world holds for the bubble, kept by replaying effects.
    #[derive(Default, Debug)]
    struct World {
        visible: bool,
        mic: bool,
        keys: Keys,
        numbered: usize,
        sent: Vec<(Vec<String>, String)>,
        speaking: bool,
        said: Vec<Clip>,
        chooser: bool,
    }

    impl World {
        fn apply(&mut self, fx: &[Effect]) {
            for e in fx {
                match e {
                    Effect::Show => self.visible = true,
                    Effect::Hide => self.visible = false,
                    Effect::Keys(k) => self.keys = *k,
                    Effect::StartMic { .. } => {
                        assert!(!self.speaking, "the microphone opened while Dora was talking");
                        assert!(!self.chooser, "the dictation opened with the list still listening");
                        assert!(!self.mic, "the microphone was opened twice");
                        self.mic = true;
                    }
                    Effect::DropMic | Effect::Transcribe { .. } => self.mic = false,
                    Effect::Number(r) => self.numbered = r.len(),
                    Effect::Send { targets, text, .. } => self.sent.push((targets.iter().map(|t| t.id.clone()).collect(), text.clone())),
                    Effect::Timer { .. } | Effect::Watch(_) => {}
                    Effect::StartChooser { .. } => {
                        assert!(!self.mic && !self.chooser, "the list listened over another microphone");
                        // The driver lets Dora finish first.
                        self.speaking = false;
                        self.chooser = true;
                    }
                    Effect::StopChooser => self.chooser = false,
                    Effect::AwaitSpeech => self.speaking = false,
                    Effect::Say(clip) => {
                        assert!(!self.mic && !self.chooser, "Dora talked into an open microphone");
                        self.speaking = true;
                        self.said.push(*clip);
                    }
                    Effect::Hush => self.speaking = false,
                }
            }
        }

        fn check(&self, c: &Conversation) {
            let s = &c.state;
            assert_eq!(self.mic, matches!(s, State::Dictating { .. }), "mic in {s:?}");
            assert_eq!(self.visible, *s != State::Closed, "visible in {s:?}");
            assert_eq!(self.keys, keys(s), "keys in {s:?}");
            assert_eq!(self.numbered > 0, matches!(s, State::Listing { .. }), "numbers in {s:?}");
            assert_eq!(self.chooser, matches!(s, State::Listing { .. }), "list microphone in {s:?}");
            if *s == State::Closed {
                assert_eq!(self.keys, Keys::default(), "a closed bubble holds no keys");
            }
        }
    }

    fn drive(events: &[fn(u64) -> Event]) -> (Conversation, World) {
        let (mut c, mut w) = (Conversation::default(), World::default());
        for e in events {
            let fx = c.step(e(c.turn));
            w.apply(&fx);
            w.check(&c);
        }
        (c, w)
    }

    const OPEN3: fn(u64) -> Event = |_| Event::Toggle { rows: rows(3) };
    const SAID: fn(u64) -> Event = |turn| Event::Transcribed { turn, result: Ok("corre los tests".into()) };
    const QUIET: fn(u64) -> Event = |turn| Event::SpeechEnded { turn };
    const TIMEOUT: fn(u64) -> Event = |turn| Event::TimedOut { turn };
    const SENT: fn(u64) -> Event = |turn| Event::Sent { turn, result: Ok("term3".into()) };

    #[test]
    fn picking_three_dictates_to_the_third_terminal_only() {
        let (c, w) = drive(&[OPEN3, |_| Event::Pick(3), QUIET, SAID, TIMEOUT, SENT]);
        assert_eq!(w.sent, vec![(vec!["t3".to_string()], "corre los tests".to_string())]);
        assert_eq!(c.state, State::Done { message: "Enviado a term3".into() });
    }

    #[test]
    fn zero_is_every_terminal_in_the_list() {
        let (_, w) = drive(&[OPEN3, |_| Event::Pick(0), QUIET, SAID, |_| Event::Confirm]);
        assert_eq!(w.sent[0].0, vec!["t1", "t2", "t3"]);
    }

    #[test]
    fn a_number_that_is_not_listed_does_nothing() {
        let (c, w) = drive(&[OPEN3, |_| Event::Pick(7)]);
        assert!(matches!(c.state, State::Listing { .. }));
        assert!(!w.mic);
    }

    #[test]
    fn with_one_terminal_it_goes_straight_to_dictating() {
        let (c, w) = drive(&[|_| Event::Toggle { rows: rows(1) }]);
        assert!(matches!(c.state, State::Dictating { .. }) && w.mic);
    }

    #[test]
    fn with_none_it_says_so_and_never_opens_the_microphone() {
        let (c, w) = drive(&[|_| Event::Toggle { rows: vec![] }]);
        assert!(matches!(c.state, State::Failed { .. }) && !w.mic);
    }

    #[test]
    fn esc_in_the_preview_types_nothing() {
        let (c, w) = drive(&[OPEN3, |_| Event::Pick(1), QUIET, SAID, |_| Event::Cancel]);
        assert_eq!(c.state, State::Closed);
        assert!(w.sent.is_empty());
    }

    #[test]
    fn the_shortcut_ends_the_dictation_and_closes_the_list() {
        let (c, w) = drive(&[OPEN3, |_| Event::Pick(2), OPEN3]);
        assert!(matches!(c.state, State::Transcribing { .. }) && !w.mic);
        let (c, _) = drive(&[OPEN3, OPEN3]);
        assert_eq!(c.state, State::Closed);
    }

    #[test]
    fn an_unanswered_list_closes_itself() {
        let (c, _) = drive(&[OPEN3, TIMEOUT]);
        assert_eq!(c.state, State::Closed);
    }

    #[test]
    fn a_result_from_an_earlier_bubble_is_dropped() {
        let mut c = Conversation::default();
        c.step(OPEN3(0));
        c.step(Event::Pick(1));
        c.step(QUIET(c.turn));
        let old = c.turn;
        c.step(Event::Cancel);
        c.step(OPEN3(0));
        c.step(Event::Pick(2));
        assert!(c.step(Event::Transcribed { turn: old, result: Ok("viejo".into()) }).is_empty());
        assert!(c.step(Event::TimedOut { turn: old }).is_empty());
        assert!(matches!(c.state, State::Dictating { .. }));
    }

    #[test]
    fn text_that_would_answer_a_permission_prompt_is_never_sent() {
        for t in ["1", "y", "Sí.", "yes", "No", " 2 "] {
            let (mut c, mut w) = drive(&[OPEN3, |_| Event::Pick(1), QUIET]);
            let fx = c.step(Event::Transcribed { turn: c.turn, result: Ok(t.into()) });
            w.apply(&fx);
            w.check(&c);
            assert!(matches!(c.state, State::Failed { .. }), "{t:?} was accepted");
            let fx = c.step(Event::Confirm);
            w.apply(&fx);
            assert!(w.sent.is_empty());
        }
    }

    #[test]
    fn a_text_is_sent_exactly_once_even_if_confirm_and_timeout_race() {
        let (mut c, mut w) = drive(&[OPEN3, |_| Event::Pick(1), QUIET, SAID]);
        let turn = c.turn;
        for e in [Event::Confirm, Event::TimedOut { turn }, Event::Confirm] {
            let fx = c.step(e);
            w.apply(&fx);
        }
        assert_eq!(w.sent.len(), 1);
    }

    /// Whatever happens, in whatever order: the microphone is open only while
    /// dictating, and a closed bubble holds no keys.
    #[test]
    fn no_sequence_of_events_leaks_the_microphone_or_the_keys() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..400 {
            let (mut c, mut w) = (Conversation::default(), World::default());
            for _ in 0..60 {
                // Mostly the current turn, sometimes a stale one.
                let turn = if rnd(5) == 0 { c.turn.saturating_sub(1) } else { c.turn };
                let e = match rnd(11) {
                    0 if rnd(2) == 0 => Event::Wake { rows: rows(rnd(5) as usize) },
                    0 | 1 => Event::Toggle { rows: rows(rnd(5) as usize) },
                    2 | 3 => Event::Pick(rnd(6) as usize),
                    4 => Event::Cancel,
                    5 => Event::Confirm,
                    6 => Event::MicFailed { turn, message: "x".into() },
                    7 => Event::SpeechEnded { turn },
                    8 => Event::NothingSaid { turn },
                    9 => Event::Transcribed { turn, result: if rnd(3) == 0 { Err("x".into()) } else { Ok("haz push".into()) } },
                    10 if rnd(3) == 0 => Event::Finished { name: "docs".into(), number: Some(rnd(25) as usize) },
                    10 if rnd(2) == 0 => Event::Heard {
                        turn,
                        spoken: match rnd(4) {
                            0 => Spoken::All,
                            1 => Spoken::Cancel,
                            _ => Spoken::Pick(rnd(7) as usize),
                        },
                    },
                    _ if rnd(2) == 0 => Event::Sent { turn, result: Ok("x".into()) },
                    _ => Event::TimedOut { turn },
                };
                let fx = c.step(e);
                w.apply(&fx);
                w.check(&c);
            }
        }
    }

    #[test]
    fn the_wake_phrase_lists_even_one_terminal_and_never_closes_anything() {
        let (c, w) = drive(&[|_| Event::Wake { rows: rows(1) }]);
        assert!(matches!(c.state, State::Listing { .. }) && !w.mic, "no dictation before a choice");
        let (c, _) = drive(&[OPEN3, |_| Event::Wake { rows: rows(3) }]);
        assert!(matches!(c.state, State::Listing { .. }), "saying it again keeps the list open");
        let (c, _) = drive(&[OPEN3, |_| Event::Pick(2), |_| Event::Wake { rows: rows(3) }]);
        assert!(matches!(c.state, State::Dictating { .. }), "nor does it interrupt a dictation");
    }

    const SAY3: fn(u64) -> Event = |turn| Event::Heard { turn, spoken: Spoken::Pick(3) };

    #[test]
    fn saying_la_tres_dictates_to_the_third_after_dora_says_it_back() {
        let (mut c, mut w) = drive(&[OPEN3]);
        let fx = c.step(SAY3(c.turn));
        w.apply(&fx);
        w.check(&c);
        assert!(matches!(&c.state, State::Dictating { targets } if targets[0].id == "t3"));
        let order: Vec<_> = fx.iter().filter(|e| matches!(e, Effect::StopChooser | Effect::Say(_) | Effect::AwaitSpeech | Effect::StartMic { .. })).collect();
        assert_eq!(order, [&Effect::StopChooser, &Effect::Say(Clip::Picked(3)), &Effect::AwaitSpeech, &Effect::StartMic { turn: c.turn }]);
    }

    #[test]
    fn todas_and_cancela_work_like_zero_and_esc() {
        let (c, w) = drive(&[OPEN3, |turn| Event::Heard { turn, spoken: Spoken::All }]);
        assert!(matches!(&c.state, State::Dictating { targets } if targets.len() == 3));
        assert_eq!(w.said.last(), Some(&Clip::PickedAll));
        let (c, w) = drive(&[OPEN3, |turn| Event::Heard { turn, spoken: Spoken::Cancel }]);
        assert_eq!(c.state, State::Closed);
        assert_eq!(w.said.last(), Some(&Clip::Cancelled));
        assert!(!w.chooser);
    }

    #[test]
    fn a_number_not_in_the_list_is_ignored_and_it_keeps_listening() {
        let (c, w) = drive(&[OPEN3, |turn| Event::Heard { turn, spoken: Spoken::Pick(9) }]);
        assert!(matches!(c.state, State::Listing { .. }) && w.chooser);
    }

    #[test]
    fn a_key_beats_what_was_heard_late() {
        let (mut c, _) = drive(&[OPEN3]);
        let listing = c.turn;
        c.step(Event::Pick(1));
        assert!(c.step(Event::Heard { turn: listing, spoken: Spoken::Pick(3) }).is_empty());
        assert!(matches!(&c.state, State::Dictating { targets } if targets[0].id == "t1"));
    }

    #[test]
    fn picked_clips_exist_only_for_numbers_dora_can_say() {
        assert_eq!(Clip::Picked(3).name(), "pick-3");
        assert_eq!(Clip::PickedAll.name(), "pick-all");
        assert_eq!(Clip::Picked(21).name(), "here");
    }

    #[test]
    fn dora_says_what_happened() {
        let (_, w) = drive(&[OPEN3, |_| Event::Pick(3), QUIET, SAID, TIMEOUT, SENT]);
        assert_eq!(w.said, vec![Clip::Here, Clip::Sent]);
        let (_, w) = drive(&[OPEN3, |_| Event::Cancel]);
        assert_eq!(w.said, vec![Clip::Here, Clip::Cancelled]);
        let (_, w) = drive(&[OPEN3, |_| Event::Pick(1), |turn| Event::NothingSaid { turn }]);
        assert_eq!(w.said, vec![Clip::Here, Clip::Unheard]);
        // Closing by itself is not news.
        let (_, w) = drive(&[OPEN3, TIMEOUT]);
        assert_eq!(w.said, vec![Clip::Here]);
    }

    #[test]
    fn with_one_terminal_it_listens_straight_away_without_talking_over_you() {
        let (_, w) = drive(&[|_| Event::Toggle { rows: rows(1) }]);
        assert!(w.said.is_empty() && w.mic);
    }

    #[test]
    fn a_finished_terminal_is_announced_without_taking_a_key() {
        let (c, w) = drive(&[|_| Event::Finished { name: "docs".into(), number: Some(3) }]);
        assert_eq!(c.state, State::Notice { message: "docs ha terminado".into() });
        assert_eq!(w.said, vec![Clip::Finished(Some(3))]);
        assert_eq!(w.keys, Keys::default());
        let (c, w) = drive(&[|_| Event::Finished { name: "docs".into(), number: Some(3) }, |_| Event::Cancel]);
        assert_eq!(c.state, State::Closed);
        assert_eq!(w.said, vec![Clip::Finished(Some(3))], "closing a notice says nothing");
    }

    #[test]
    fn a_notice_never_interrupts_a_bubble_in_use() {
        let (c, w) = drive(&[OPEN3, |_| Event::Finished { name: "docs".into(), number: Some(3) }]);
        assert!(matches!(c.state, State::Listing { .. }));
        assert_eq!(w.said, vec![Clip::Here]);
    }

    #[test]
    fn clips_exist_only_for_numbers_dora_can_say() {
        assert_eq!(Clip::Finished(Some(3)).name(), "finished-3");
        assert_eq!(Clip::Finished(Some(20)).name(), "finished-20");
        assert_eq!(Clip::Finished(Some(21)).name(), "finished");
        assert_eq!(Clip::Finished(Some(0)).name(), "finished");
        assert_eq!(Clip::Finished(None).name(), "finished");
    }

    #[test]
    fn only_what_was_sent_is_watched() {
        let (mut c, _) = drive(&[OPEN3, |_| Event::Pick(0), QUIET, SAID]);
        assert!(!c.step(Event::Confirm).iter().any(|e| matches!(e, Effect::Watch(_))), "not before it is typed");
        let fx = c.step(Event::Sent { turn: c.turn, result: Ok("x".into()) });
        assert!(fx.contains(&Effect::Watch(vec!["t1".into(), "t2".into(), "t3".into()])));
        let (mut c, _) = drive(&[OPEN3, |_| Event::Pick(1), QUIET, SAID, |_| Event::Confirm]);
        let fx = c.step(Event::Sent { turn: c.turn, result: Err("closed".into()) });
        assert!(!fx.iter().any(|e| matches!(e, Effect::Watch(_))), "nor when it failed");
    }

    #[test]
    fn rows_follow_the_grid_and_leave_out_what_is_not_on_it() {
        use TerminalState::*;
        let all = vec![
            ("c".to_string(), "docs".to_string(), Idle, false),
            ("a".into(), "api".into(), Working, false),
            ("m".into(), "minimized".into(), Waiting, true),
            ("x".into(), "gone".into(), Exited, false),
            ("z".into(), "new".into(), Idle, false),
            ("b".into(), "web".into(), Waiting, false),
        ];
        let order = ["b", "m", "c", "a", "closed"].map(String::from);
        let got: Vec<_> = number_rows(&order, all).into_iter().map(|r| (r.number, r.name)).collect();
        assert_eq!(got, vec![(1, "web".into()), (2, "docs".into()), (3, "api".into()), (4, "new".into())]);
    }

    #[test]
    fn before_the_grid_was_ever_shown_rows_go_by_name() {
        let all = vec![("1".to_string(), "Web".to_string(), TerminalState::Idle, false), ("2".into(), "api".into(), TerminalState::Idle, false)];
        assert_eq!(number_rows(&[], all).into_iter().map(|r| r.name).collect::<Vec<_>>(), vec!["api", "Web"]);
    }

    #[test]
    fn only_nine_digits_exist_but_the_tenth_row_can_still_be_clicked() {
        assert_eq!(keys(&State::Listing { rows: rows(12) }).digits, 9);
        assert_eq!(picked(&rows(12), 11).unwrap()[0].id, "t11");
    }

    #[test]
    fn names_read_like_the_dictation_panel() {
        assert_eq!(names(&rows(1)), "term1");
        assert_eq!(names(&rows(2)), "term1 y term2");
        assert_eq!(names(&rows(3)), "term1, term2 y term3");
        assert_eq!(names(&rows(5)), "term1, term2 y 3 más");
    }
}
