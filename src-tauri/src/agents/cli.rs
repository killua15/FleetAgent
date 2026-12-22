//! `hangar agents`, `hangar agent <slug> [dir] [--here] [--edit|--worktree]`
//! and `hangar agent <slug> --desk [dir]`.
//!
//! Runs before any window exists: the same binary, called with these words,
//! answers on the console and exits. Opening goes through the running Hangar
//! (`ipc`), so a terminal inside Hangar and one opened `--here` run exactly
//! the same command. If Hangar isn't running it is started in the background
//! first — the user doesn't need it open, only installed.

use super::ipc::{self, Request};
use super::workplace::WorkMode;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const USAGE: &str = "usage:
  hangar agents                                   list your agents
  hangar agent <name> [dir] [--edit|--worktree]   open it inside Hangar (read-only unless told otherwise)
  hangar agent <name> [dir] --here [--edit]       run it in this terminal
  hangar agent <name> --desk [dir]                open its desk for the project of dir
  hangar agent <name> --check                     prove its sandbox and tools (no quota spent)
  hangar agent <chief>                            talk to your chief, in its own session";

/// What the words on the command line ask for.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    List,
    Open { slug: String, dir: PathBuf, mode: WorkMode, here: bool },
    Desk { slug: String, dir: PathBuf },
    Check { slug: String },
    Help,
}

/// `None` when the arguments aren't for the console at all — the app opens as
/// usual (macOS passes its own `-psn_…` arguments to a launched `.app`).
pub fn parse(args: &[String], cwd: &Path) -> Option<Result<Command, String>> {
    match args.first().map(String::as_str) {
        Some("agents") => Some(Ok(Command::List)),
        Some("agent") => Some(parse_agent(&args[1..], cwd)),
        _ => None,
    }
}

fn parse_agent(args: &[String], cwd: &Path) -> Result<Command, String> {
    let mut slug = None;
    let mut dir = None;
    let mut mode = WorkMode::Read;
    let mut here = false;
    let mut check = false;
    let mut desk = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--check" => check = true,
            "--desk" => desk = true,
            "--here" => here = true,
            "--edit" => mode = WorkMode::Edit,
            "--worktree" => mode = WorkMode::Worktree,
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}\n{USAGE}")),
            word if slug.is_none() => slug = Some(word.to_string()),
            word if dir.is_none() => dir = Some(word.to_string()),
            word => return Err(format!("unexpected '{word}'\n{USAGE}")),
        }
    }
    if here && mode == WorkMode::Worktree {
        return Err("--here runs in this directory; a worktree opens inside Hangar (drop --here)".to_string());
    }
    if desk && (here || mode != WorkMode::Read) {
        return Err("a desk opens inside Hangar and edits nothing: --desk takes no other option".to_string());
    }
    let slug = slug.ok_or_else(|| USAGE.to_string())?;
    if check {
        return Ok(Command::Check { slug });
    }
    let dir = match dir {
        Some(d) => {
            let p = PathBuf::from(&d);
            if p.is_absolute() {
                p
            } else {
                cwd.join(p)
            }
        }
        None => cwd.to_path_buf(),
    };
    if desk {
        return Ok(Command::Desk { slug, dir });
    }
    Ok(Command::Open { slug, dir, mode, here })
}

/// Entry from `run()`: `Some(exit code)` when the console handled it.
pub fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let command = parse(&args, &cwd)?;
    Some(match command.and_then(execute) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("hangar: {e}");
            1
        }
    })
}

/// Hangar's data directory without an app handle: the same rules as
/// `app_data::root`, resolved by hand.
fn data_root() -> Result<PathBuf, String> {
    let home = crate::app_data::home_dir();
    if let Ok(raw) = std::env::var(crate::app_data::DATA_DIR_ENV) {
        return Ok(crate::app_data::expand_home(&raw, home.as_deref()));
    }
    let home = PathBuf::from(home.ok_or("no home directory")?);
    let base = if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local").join("share"))
    };
    Ok(base.join("com.killua.hangar"))
}

fn execute(command: Command) -> Result<(), String> {
    let root = data_root()?;
    match command {
        Command::Help => {
            println!("{USAGE}");
            Ok(())
        }
        Command::List => list(&root),
        Command::Check { slug } => {
            ensure_running(&root, false)?;
            println!("checking '{slug}' (no quota spent: a stand-in API answers)…");
            let response = ask(&root, &Request::Check { slug })?;
            let report = response.report.ok_or("Hangar sent no report")?;
            for item in &report.items {
                println!("  {} {:<20} {}", if item.ok { "✓" } else { "✗" }, item.name, item.detail);
            }
            if report.ok {
                println!("all walls hold");
                Ok(())
            } else {
                Err("some checks failed".to_string())
            }
        }
        Command::Desk { slug, dir } => {
            let dir = std::fs::canonicalize(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            ensure_running(&root, true)?;
            let response = ask(&root, &Request::Desk { slug, path: dir.to_string_lossy().to_string() })?;
            println!("opened in Hangar: {}", response.title.unwrap_or_default());
            Ok(())
        }
        Command::Open { slug, dir, mode, here } => {
            let dir = std::fs::canonicalize(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let path = dir.to_string_lossy().to_string();
            ensure_running(&root, !here)?;
            if here {
                let response = ask(&root, &Request::Prepare { slug, path, mode })?;
                run_here(response)
            } else {
                let response = ask(&root, &Request::Open { slug, path, mode })?;
                println!("opened in Hangar: {}", response.title.unwrap_or_default());
                Ok(())
            }
        }
    }
}

/// Reads the profiles straight from the database: listing needs no Hangar.
fn list(root: &Path) -> Result<(), String> {
    let db = root.join(crate::app_data::DB_FILE);
    let conn = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| format!("could not open {}: {e}", db.display()))?;
    let agents = super::list(&conn).map_err(|e| if e.contains("no such table") { "this Hangar has no agents yet".to_string() } else { e })?;
    if agents.is_empty() {
        println!("no agents yet — create one in Hangar › Agents");
        return Ok(());
    }
    let accounts: std::collections::HashMap<String, String> = conn
        .prepare("SELECT id, name FROM accounts")
        .and_then(|mut stmt| stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .unwrap_or_default();
    let width = agents.iter().map(|a| a.slug.len()).max().unwrap_or(0);
    for agent in agents {
        let account = agent.account_id.as_ref().and_then(|id| accounts.get(id)).cloned().unwrap_or_else(|| "no account".to_string());
        let model = agent.model.clone().unwrap_or_else(|| "default model".to_string());
        println!("{:width$}  {}  ·  {account}  ·  {model}", agent.slug, agent.name);
    }
    Ok(())
}

fn ask(root: &Path, request: &Request) -> Result<ipc::Response, String> {
    // A worktree can take a while (its setup command runs first).
    let response = ipc::call(root, request, Duration::from_secs(600))?;
    if response.ok {
        Ok(response)
    } else {
        Err(response.error.unwrap_or_else(|| "Hangar refused without saying why".to_string()))
    }
}

/// Starts Hangar when nothing answers on its socket, and waits for it.
fn ensure_running(root: &Path, show: bool) -> Result<(), String> {
    let socket = ipc::socket_path(root);
    if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
        return Ok(());
    }
    eprintln!("hangar: starting Hangar…");
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    // Inside an .app bundle, through LaunchServices — which is what keeps it to
    // one copy. Outside one (a dev build, Linux), the binary itself.
    let bundle = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf);
    let spawned = match bundle {
        Some(app) => {
            let mut cmd = std::process::Command::new("open");
            if !show {
                cmd.arg("-g");
            }
            cmd.arg("-a").arg(app).status().map(|_| ())
        }
        None => std::process::Command::new(&exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ()),
    };
    spawned.map_err(|e| format!("could not start Hangar: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("Hangar started but isn't answering yet — try again in a moment".to_string())
}

/// Replaces this process with the agent's command, in a login shell like the
/// one Hangar's terminals use, with the same environment rules.
fn run_here(response: ipc::Response) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let script = response.script.ok_or("Hangar sent no command to run")?;
    let cwd = response.cwd.ok_or("Hangar sent no directory")?;
    let env = crate::terminals::terminal_env(&response.env, true);
    let shell = crate::terminals::user_shell();
    let mut cmd = std::process::Command::new(&shell);
    if crate::terminals::shell_is_posix() {
        cmd.arg("-l");
    }
    cmd.arg("-c").arg(script).current_dir(cwd).env_clear().envs(env);
    Err(format!("could not run {shell}: {}", cmd.exec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn leaves_ordinary_launches_alone() {
        assert!(parse(&[], Path::new("/w")).is_none());
        assert!(parse(&words("-psn_0_12345"), Path::new("/w")).is_none());
    }

    #[test]
    fn reads_the_agent_commands() {
        let cwd = Path::new("/work");
        assert_eq!(parse(&words("agents"), cwd).unwrap().unwrap(), Command::List);
        assert_eq!(
            parse(&words("agent dev-tms"), cwd).unwrap().unwrap(),
            Command::Open { slug: "dev-tms".into(), dir: "/work".into(), mode: WorkMode::Read, here: false }
        );
        assert_eq!(
            parse(&words("agent dev-tms apps/web --here --edit"), cwd).unwrap().unwrap(),
            Command::Open { slug: "dev-tms".into(), dir: "/work/apps/web".into(), mode: WorkMode::Edit, here: true }
        );
        assert_eq!(
            parse(&words("agent rev /abs --worktree"), cwd).unwrap().unwrap(),
            Command::Open { slug: "rev".into(), dir: "/abs".into(), mode: WorkMode::Worktree, here: false }
        );
        assert!(parse(&words("agent"), cwd).unwrap().is_err());
        assert!(parse(&words("agent x --bogus"), cwd).unwrap().is_err());
        assert!(parse(&words("agent x a b"), cwd).unwrap().is_err());
        assert!(parse(&words("agent x --here --worktree"), cwd).unwrap().is_err());
        assert_eq!(parse(&words("agent dev-tms --desk apps/web"), cwd).unwrap().unwrap(), Command::Desk { slug: "dev-tms".into(), dir: "/work/apps/web".into() });
        assert!(parse(&words("agent x --desk --edit"), cwd).unwrap().is_err());
    }
}
