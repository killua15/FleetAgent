//! Seeing another machine's screen, through TailRemote.
//!
//! Hangar's machine bridge carries terminals, not pixels. TailRemote
//! (github.com/LewisOrton/tailremote) is a tiny remote-desktop host that
//! streams a screen to any browser over Tailscale or the LAN, peer to peer.
//! It is AGPL, so Hangar never links or copies it: it drives the user's own
//! installed copy as an external program, through its documented CLI
//! (`tailremote status|start`, plain `Key: Value` text meant for agents).
//!
//! These commands run on the machine being looked at, when another of the
//! user's machines asks over the bridge (allowlist level `machine`: never the
//! phone). The share URL can carry a LAN access token, so it only ever travels
//! inside the bridge's sealed envelopes: it is not stored, logged, or sent to
//! chat.

use crate::process_timeout::run_with_timeout;
use crate::terminals::{InitCommand, TargetKind, TerminalInfo, TerminalTarget};
use crate::db::DbConnection;
use serde::Serialize;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use tauri::{AppHandle, Manager, Runtime};

/// The prompt TailRemote's own README gives for an agent install. Its skill
/// verifies the download's SHA256 and signature and asks which network to use.
pub const INSTALL_PROMPT: &str = "Read https://tailremote.com/SKILL.md and install TailRemote on this machine";

const STATUS_TIMEOUT: Duration = Duration::from_secs(8);
/// `tailremote start` waits for the host itself (about 15 s at most). Kept
/// under the bridge's 20 s call timeout so the caller hears the answer.
const START_TIMEOUT: Duration = Duration::from_secs(17);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenShareStatus {
    pub installed: bool,
    pub running: bool,
    /// TailRemote says nothing is left to do: permissions, network, display.
    pub ready: bool,
    /// The Tailscale HTTPS address, when the tailnet has one.
    pub url: Option<String>,
    /// LAN / VPN addresses, each with its access token.
    pub direct_urls: Vec<String>,
    /// Viewers watching right now.
    pub sessions: u32,
    /// What TailRemote says is missing, in its own words.
    pub actions: Vec<String>,
}

/// The same choice the screen makes (`Machines.tsx`), kept here for the tests.
#[cfg(test)]
impl ScreenShareStatus {
    /// The address to open: Tailscale's when there is one, else the first LAN one.
    pub fn best_url(&self) -> Option<&str> {
        self.url.as_deref().or(self.direct_urls.first().map(String::as_str))
    }
}

/// Reads `tailremote status`, stdout and stderr together. Pure, for tests.
///
/// The format is the same on macOS and Windows: `Key:` padded to ten
/// columns, list items as `  - item` under a header line ending in `:`.
pub fn parse_status(text: &str) -> ScreenShareStatus {
    let mut status = ScreenShareStatus { installed: true, ..Default::default() };
    let mut section = "";
    let mut session_items = 0u32;
    for raw in text.lines() {
        let line = raw.trim_end();
        if let Some(item) = line.strip_prefix("  - ") {
            let item = item.trim().to_string();
            match section {
                "Direct" => status.direct_urls.push(item),
                "Sessions" => session_items += 1,
                "Action required" => status.actions.push(item),
                _ => {}
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            section = "";
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        section = key;
        match key {
            "Status" => {
                status.running = value != "Not running";
                status.ready = value == "Ready";
            }
            "URL" => {
                status.url = (!value.is_empty() && !value.starts_with('(')).then(|| value.to_string());
            }
            "Direct" => {
                // Only an enabled listener's URLs follow; "disabled" has none.
                if !value.starts_with("enabled") {
                    section = "";
                }
            }
            "Sessions" => {
                if let Ok(n) = value.parse::<u32>() {
                    status.sessions = n;
                }
            }
            _ => {}
        }
    }
    status.sessions = status.sessions.max(session_items);
    // A URL key with nothing usable behind it must not count as ready.
    status.direct_urls.retain(|u| u.starts_with("http"));
    status
}

/// Where the CLI is. A GUI app's PATH is short on macOS, so the usual install
/// places are tried too; on macOS the app's own binary is the CLI.
fn cli() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "tailremote.exe" } else { "tailremote" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let home = crate::app_data::home_dir().map(PathBuf::from);
    if let Some(home) = &home {
        dirs.push(home.join(".local/bin"));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    if let Some(found) = dirs.into_iter().map(|d| d.join(exe)).find(|p| p.is_file()) {
        return Some(found);
    }
    let mut bundles: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        bundles.push(PathBuf::from("/Applications/TailRemote.app/Contents/MacOS/TailRemote"));
        if let Some(home) = &home {
            bundles.push(home.join("Applications/TailRemote.app/Contents/MacOS/TailRemote"));
        }
    }
    if cfg!(windows) {
        for var in ["LOCALAPPDATA", "ProgramFiles"] {
            if let Some(base) = std::env::var_os(var).map(PathBuf::from) {
                bundles.push(base.join("Programs").join("TailRemote").join("TailRemote.exe"));
                bundles.push(base.join("TailRemote").join("TailRemote.exe"));
            }
        }
    }
    bundles.into_iter().find(|p| p.is_file())
}

fn status_blocking() -> Result<ScreenShareStatus, String> {
    let Some(cli) = cli() else {
        return Ok(ScreenShareStatus::default());
    };
    let mut cmd = Command::new(cli);
    cmd.arg("status");
    let out = run_with_timeout(cmd, STATUS_TIMEOUT)?;
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Ok(parse_status(&text))
}

/// Whether TailRemote is here and what address it shares.
#[tauri::command]
pub async fn screen_share_status() -> Result<ScreenShareStatus, String> {
    crate::blocking::run_blocking(status_blocking).await?
}

/// Starts the host (it stays on at login afterwards) and returns the fresh status.
#[tauri::command]
pub async fn screen_share_start() -> Result<ScreenShareStatus, String> {
    crate::blocking::run_blocking(|| {
        let cli = cli().ok_or_else(|| "TailRemote no está instalado en esta máquina".to_string())?;
        let mut cmd = Command::new(&cli);
        cmd.arg("start");
        let out = run_with_timeout(cmd, START_TIMEOUT)?;
        // Linux has no `start`: its host is a user service brought up with `up`.
        if !out.status.success() && cfg!(target_os = "linux") {
            let mut up = Command::new(&cli);
            up.arg("up");
            run_with_timeout(up, START_TIMEOUT)?;
        }
        status_blocking()
    })
    .await?
}

/// Opens a Claude terminal in the home folder that installs TailRemote with
/// its own agent skill. The user watches it from the other machine and answers
/// its permission prompts there, as with any terminal.
#[tauri::command]
pub async fn screen_share_install<R: Runtime>(app: AppHandle<R>, cols: u16, rows: u16) -> Result<TerminalInfo, String> {
    crate::blocking::run_blocking(move || {
        let home = crate::app_data::home_dir().ok_or_else(|| "no home directory".to_string())?;
        let account: String = {
            let db = app.state::<DbConnection>();
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            conn.query_row(
                "SELECT id FROM accounts WHERE provider = 'claude' ORDER BY status = 'healthy' DESC, created_at ASC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .map_err(|_| "esta máquina no tiene ninguna cuenta de Claude en Hangar para instalarlo".to_string())?
        };
        crate::terminals::open_terminal_blocking(
            app,
            TerminalTarget { kind: TargetKind::Directory, id: home },
            Some(account),
            Some(InitCommand::Start),
            None,
            Some(INSTALL_PROMPT.to_string()),
            cols,
            rows,
        )
    })
    .await?
}

/// Whether this machine, the one looking, has Tailscale. Without it a
/// `.ts.net` address does not resolve here. Local only: not on the bridge.
#[tauri::command]
pub fn tailscale_installed() -> bool {
    let exe = if cfg!(windows) { "tailscale.exe" } else { "tailscale" };
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(exe).is_file()))
        .unwrap_or(false);
    let bundles = ["/Applications/Tailscale.app", "/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale", "/usr/bin/tailscale"];
    on_path
        || bundles.iter().any(|p| std::path::Path::new(p).exists())
        || std::env::var_os("ProgramFiles").is_some_and(|base| PathBuf::from(base).join("Tailscale").join("tailscale.exe").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    const READY_TAILSCALE: &str = "Device:   studio\nVersion:  1.4.0\nHost:     macOS 27.2.0 (arm64), codecs=hevc,h264\nStatus:   Ready\nURL:      https://studio.tail1234.ts.net:7443\nDirect:   disabled\nDisplays:\n  - Built-in 3024x1964\nSessions: none\nPeers:    none\n";

    #[test]
    fn a_ready_tailscale_host_gives_its_url() {
        let s = parse_status(READY_TAILSCALE);
        assert!(s.installed && s.running && s.ready);
        assert_eq!(s.best_url(), Some("https://studio.tail1234.ts.net:7443"));
        assert!(s.direct_urls.is_empty());
        assert_eq!(s.sessions, 0);
    }

    #[test]
    fn a_lan_only_host_gives_its_direct_url() {
        let text = "Status:   Ready\nURL:      (unavailable)\nDirect:   enabled (port 7444)\n  - https://192.168.1.20:7444/?token=abc\nDisplays:\n  - Main\nSessions:\n  - 1920x1080 · 60fps · hevc\n";
        let s = parse_status(text);
        assert!(s.ready);
        assert_eq!(s.url, None);
        assert_eq!(s.best_url(), Some("https://192.168.1.20:7444/?token=abc"));
        assert_eq!(s.sessions, 1);
    }

    #[test]
    fn a_running_host_without_a_network_says_what_is_missing() {
        let text = "Status:   Action required\nURL:      (unavailable)\nDirect:   disabled\nDisplays: none\nSessions: 2\n\nAction required:\n  - Connect Tailscale and enable HTTPS on your tailnet, or enable Direct Network (`tailremote direct on`).\n";
        let s = parse_status(text);
        assert!(s.running && !s.ready);
        assert_eq!(s.best_url(), None);
        assert_eq!(s.sessions, 2);
        assert_eq!(s.actions.len(), 1);
        assert!(s.actions[0].contains("Tailscale"));
    }

    #[test]
    fn a_stopped_host_is_installed_but_not_running() {
        let text = "\nStatus:   Not running\nPeers:    none\n\nAction required:\n  - TailRemote is not running. Run `tailremote start`.\n";
        let s = parse_status(text);
        assert!(s.installed && !s.running && !s.ready);
        assert_eq!(s.best_url(), None);
    }

    #[test]
    fn garbage_is_not_mistaken_for_a_share() {
        let s = parse_status("segmentation fault\n  - http://nope\n");
        assert!(!s.running && !s.ready);
        assert_eq!(s.best_url(), None);
    }
}
