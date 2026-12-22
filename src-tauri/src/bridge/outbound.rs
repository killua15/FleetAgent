//! Rust calling a command on another machine of the account (spec 11 of the
//! agents).
//!
//! The bridge to the other machines lives in the webview (`src/bridge/remote.ts`:
//! the Supabase client is JavaScript), so a call from Rust goes there and
//! back: `call` emits `bridge-peer-call`, the webview runs it on that machine
//! with `RemoteMachine.call` — sealed with that machine's key, as always — and
//! hands the answer back with `bridge_peer_call_done`. Nothing new travels: it
//! is the same encrypted pipe the Machines screen uses.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Runtime};

pub const EVENT: &str = "bridge-peer-call";

/// A little over the webview's own 20 s limit, so its timeout is the one
/// that answers (with its reason) rather than this one.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PeerCall {
    pub id: String,
    pub peer: String,
    pub name: String,
    pub args: Value,
}

type Waiters = HashMap<String, mpsc::Sender<Result<Value, String>>>;
static WAITERS: Mutex<Option<Waiters>> = Mutex::new(None);

fn waiters() -> std::sync::MutexGuard<'static, Option<Waiters>> {
    WAITERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs `name` on machine `peer` and returns its data. Blocks until the
/// answer or `timeout`; never retried (a call in flight when the link drops
/// may have run). Must not be called from the webview's own thread.
pub fn call<R: Runtime>(app: &AppHandle<R>, peer: &str, name: &str, args: Value, timeout: Duration) -> Result<Value, String> {
    let id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::channel();
    waiters().get_or_insert_with(HashMap::new).insert(id.clone(), tx);
    let request = PeerCall { id: id.clone(), peer: peer.to_string(), name: name.to_string(), args };
    if let Err(e) = app.emit(EVENT, &request) {
        waiters().get_or_insert_with(HashMap::new).remove(&id);
        return Err(format!("couldn't reach the bridge: {e}"));
    }
    let answer = rx.recv_timeout(timeout);
    waiters().get_or_insert_with(HashMap::new).remove(&id);
    match answer {
        Ok(result) => result,
        Err(_) => Err(format!("the other machine didn't answer in {} s", timeout.as_secs())),
    }
}

/// The webview's answer to one `bridge-peer-call`.
pub fn done(id: &str, result: Result<Value, String>) -> bool {
    let sender = waiters().get_or_insert_with(HashMap::new).remove(id);
    match sender {
        Some(tx) => tx.send(result).is_ok(),
        None => false,
    }
}

/// Async on purpose: a sync command runs on the main thread, and a Rust
/// thread waiting in `call` must never need that thread to get its answer.
#[tauri::command]
pub async fn bridge_peer_call_done(id: String, ok: bool, data: Value, error: Option<String>) -> bool {
    done(&id, if ok { Ok(data) } else { Err(error.unwrap_or_else(|| "the call failed on the other machine".into())) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::Listener;

    #[test]
    fn a_call_goes_out_as_an_event_and_comes_back_with_its_answer() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();
        handle.listen(EVENT, |e| {
            let call: PeerCall = serde_json::from_str(e.payload()).unwrap();
            assert_eq!((call.peer.as_str(), call.name.as_str()), ("m2", "remote_agent_call"));
            let id = call.id.clone();
            std::thread::spawn(move || {
                assert!(done(&id, Ok(serde_json::json!({ "ok": "yes" }))));
            });
        });
        let answer = call(&handle, "m2", "remote_agent_call", serde_json::json!({ "tool": "remember" }), Duration::from_secs(5)).unwrap();
        assert_eq!(answer["ok"], "yes");
    }

    #[test]
    fn an_error_or_silence_comes_back_as_an_error() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();
        handle.listen(EVENT, |e| {
            let call: PeerCall = serde_json::from_str(e.payload()).unwrap();
            if call.name == "fails" {
                let id = call.id.clone();
                std::thread::spawn(move || {
                    done(&id, Err("not allowed".into()));
                });
            }
        });
        assert_eq!(call(&handle, "m2", "fails", Value::Null, Duration::from_secs(5)).unwrap_err(), "not allowed");
        assert!(call(&handle, "m2", "silent", Value::Null, Duration::from_millis(200)).unwrap_err().contains("didn't answer"));
        assert!(!done("unknown", Ok(Value::Null)), "a late answer finds nobody");
    }
}
