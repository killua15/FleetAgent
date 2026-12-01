//! The bubble's global keys: the shortcut that opens it, always on, and the
//! few it borrows while open.
//!
//! The plugin holds its own mutex while it calls a handler, and registering or
//! unregistering takes that same mutex: doing either inside a handler hangs
//! the app. So handlers here only send a message, and every change is made
//! from the assistant's thread. `register_multiple` and `unregister_all` are
//! avoided too: they hold the mutex while waiting for the main thread, which
//! may be inside a handler waiting for the mutex.

use super::conversation::{Event, Keys};
use std::collections::BTreeMap;
use std::sync::mpsc::Sender;
use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

use super::assistant::Msg;

/// The keys wanted in a moment, and what each one means.
fn wanted(keys: Keys) -> BTreeMap<String, Event> {
    let mut out = BTreeMap::new();
    if keys.esc {
        out.insert(code("Escape"), Event::Cancel);
    }
    if keys.enter {
        out.insert(code("Enter"), Event::Confirm);
    }
    if keys.all {
        out.insert(code("Digit0"), Event::Pick(0));
    }
    for n in 1..=keys.digits.min(9) {
        out.insert(code(&format!("Digit{n}")), Event::Pick(n));
    }
    out
}

/// In the self-test, keys nobody types, so it can run while the user works.
fn code(name: &str) -> String {
    #[cfg(debug_assertions)]
    if super::selftest::active() {
        return super::selftest::stand_in(name).to_string();
    }
    name.to_string()
}

/// Reads a shortcut like `Control+Alt+KeyH`. One without ⌃, ⌥ or ⌘ would take
/// an ordinary key away from every app.
pub fn parse(raw: &str) -> Result<Shortcut, String> {
    let shortcut: Shortcut = raw.parse().map_err(|_| format!("«{raw}» no es un atajo válido"))?;
    if !shortcut.mods.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER) && !is_function_key(raw) {
        return Err("el atajo necesita ⌃, ⌥ o ⌘".to_string());
    }
    Ok(shortcut)
}

fn is_function_key(raw: &str) -> bool {
    raw.rsplit('+').next().and_then(|k| k.strip_prefix('F')).is_some_and(|n| n.parse::<u8>().is_ok())
}

pub struct Hotkeys {
    tx: Sender<Msg>,
    open: Option<Shortcut>,
    held: BTreeMap<String, Event>,
}

impl Hotkeys {
    pub fn new(tx: Sender<Msg>) -> Self {
        Self { tx, open: None, held: BTreeMap::new() }
    }

    /// Makes `raw` the shortcut that opens the bubble, or none of them.
    pub fn set_open(&mut self, app: &AppHandle, raw: Option<&str>) -> Result<(), String> {
        let next = raw.map(parse).transpose();
        let same = matches!((&next, &self.open), (Ok(Some(a)), Some(b)) if a == b);
        if same {
            return Ok(());
        }
        if let Some(old) = self.open.take() {
            let _ = app.global_shortcut().unregister(old);
        }
        let Some(next) = next? else { return Ok(()) };
        let tx = self.tx.clone();
        app.global_shortcut()
            .on_shortcut(next, move |_, _, e| {
                if e.state == ShortcutState::Pressed {
                    let _ = tx.send(Msg::Toggle);
                }
            })
            .map_err(|e| format!("no se pudo registrar el atajo: {e}"))?;
        self.open = Some(next);
        Ok(())
    }

    /// Takes the keys the bubble needs now and gives back the rest. A key that
    /// can't be taken is logged and left alone: clicking still works.
    pub fn borrow(&mut self, app: &AppHandle, keys: Keys) {
        let next = wanted(keys);
        let gone: Vec<String> = self.held.iter().filter(|(k, e)| next.get(*k) != Some(*e)).map(|(k, _)| k.clone()).collect();
        for key in gone {
            match app.global_shortcut().unregister(key.as_str()) {
                Ok(()) => {
                    self.held.remove(&key);
                }
                Err(e) => log::error!("voice: could not give back the {key} key: {e}"),
            }
        }
        for (key, event) in next {
            if self.held.contains_key(&key) {
                continue;
            }
            let (tx, sent) = (self.tx.clone(), event.clone());
            let taken = app.global_shortcut().on_shortcut(key.as_str(), move |_, _, e| {
                if e.state == ShortcutState::Pressed {
                    let _ = tx.send(Msg::Event(sent.clone()));
                }
            });
            match taken {
                Ok(()) => {
                    self.held.insert(key, event);
                }
                Err(e) => log::warn!("voice: the {key} key is taken by another app: {e}"),
            }
        }
    }

    #[cfg(debug_assertions)]
    pub fn held(&self) -> usize {
        self.held.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_bubble_wants_no_keys() {
        assert!(wanted(Keys::default()).is_empty());
    }

    #[test]
    fn the_list_takes_only_the_digits_it_shows() {
        let keys = wanted(Keys { esc: true, enter: false, digits: 3, all: true });
        assert_eq!(keys.keys().cloned().collect::<Vec<_>>(), ["Digit0", "Digit1", "Digit2", "Digit3", "Escape"]);
        assert_eq!(keys["Digit2"], Event::Pick(2));
        assert_eq!(wanted(Keys { digits: 40, ..Keys::default() }).len(), 9);
    }

    #[test]
    fn every_key_it_can_want_is_one_the_plugin_understands() {
        for key in wanted(Keys { esc: true, enter: true, digits: 9, all: true }).keys() {
            assert!(key.parse::<Shortcut>().is_ok(), "{key}");
        }
    }

    #[test]
    fn a_shortcut_needs_a_modifier() {
        assert!(parse("Control+Alt+KeyH").is_ok());
        assert!(parse("Super+Shift+Space").is_ok());
        assert!(parse("F6").is_ok());
        assert!(parse("KeyH").is_err());
        assert!(parse("Shift+KeyH").is_err());
        assert!(parse("Fn").is_err());
        assert!(parse("nada").is_err());
        assert!(parse("").is_err());
    }
}
