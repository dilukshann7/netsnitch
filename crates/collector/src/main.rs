//! `netsnitch-service.exe`: records network usage per app, applies limits and
//! serves both to the NetSnitch window over a named pipe.

// Setup is started from a window and shows problems in a message box, so a
// console would only flash up. Debug builds keep theirs for `run`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod analysis;
mod blocker;
mod engine;
mod etw;
mod install;
mod limiter;
mod net;
mod policy;
mod process;
mod security;
mod server;
mod service;
mod store;

use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

const USAGE: &str = "\
netsnitch-service install [--user <SID>] install and start the service (needs admin)
netsnitch-service uninstall [--purge]    remove it; --purge also deletes recorded usage
                                         both: --quiet for no message box on errors
netsnitch-service run [--pipe <name>] [--data <folder>] [--seconds <n>]
                                         record in the foreground, for development";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| {
        args.iter()
            .position(|arg| arg == name)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    let flag = |name: &str| args.iter().any(|arg| arg == name);
    let quiet = flag("--quiet");
    let result = match args.first().map(String::as_str) {
        Some("service") => service::run(),
        Some("install") => install::report(install::install(option("--user").as_deref()), quiet),
        Some("uninstall") => install::report(install::uninstall(flag("--purge")), quiet),
        Some("run") => run_in_foreground(
            option("--pipe").unwrap_or_else(|| netsnitch_protocol::PIPE_NAME.into()),
            option("--data").map_or_else(std::env::temp_dir, PathBuf::from),
            option("--seconds").and_then(|s| s.parse().ok()),
        ),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run_in_foreground(pipe: String, data: PathBuf, seconds: Option<u64>) -> io::Result<()> {
    std::fs::create_dir_all(&data)?;
    let engine = engine::Engine::new(&data.join("netsnitch.db"), install::own_folder()?)?;
    server::serve(engine.clone(), &pipe, &security::current_user_sid()?)?;
    let (stop, stopped) = mpsc::channel();
    if let Some(seconds) = seconds {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(seconds));
            _ = stop.send(());
        });
    } else {
        // Runs until the process is ended.
        std::mem::forget(stop);
    }
    println!("recording to {}, answering on {pipe}", data.display());
    engine.run("NetSnitch-Dev", &stopped);
    Ok(())
}
