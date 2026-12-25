use std::path::PathBuf;

use anyhow::Result;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;

use blabber_root::daemon::{self, Signal};
use blabber_root::log;
use blabber_root::setup;

const DEFAULT_CONFIG_PATH: &str = "/etc/blabber-root/config.toml";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().map(String::as_str) == Some("setup") {
        args.next();
        let config_path = parse_config_flag(args);
        return setup::run(&config_path);
    }
    let config_path = parse_config_flag(args);
    let signals = os_signals()?;

    let code = match daemon::run(&config_path, signals).await {
        Ok(code) => code,
        Err(e) => {
            log::error(format_args!("Error: {e:?}"));
            daemon::exit_code(&e)
        }
    };
    std::process::exit(code);
}

fn parse_config_flag(mut args: impl Iterator<Item = String>) -> PathBuf {
    match args.next().as_deref() {
        Some("--config") => args.next().map(PathBuf::from).unwrap_or_else(|| {
            eprintln!("--config requires a path");
            std::process::exit(2);
        }),
        Some(other) => {
            eprintln!("unknown argument: {other}");
            std::process::exit(2);
        }
        None => PathBuf::from(DEFAULT_CONFIG_PATH),
    }
}

fn os_signals() -> Result<mpsc::Receiver<Signal>> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let (sender, receiver) = mpsc::channel(8);
    tokio::spawn(async move {
        loop {
            let received = tokio::select! {
                _ = terminate.recv() => Signal::Stop("SIGTERM"),
                _ = interrupt.recv() => Signal::Stop("SIGINT"),
                _ = hangup.recv() => Signal::Reload,
            };
            if sender.send(received).await.is_err() {
                break;
            }
        }
    });
    Ok(receiver)
}
