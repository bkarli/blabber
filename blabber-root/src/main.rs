use std::path::{Path, PathBuf};

use anyhow::Result;
use tokio::signal::unix::{signal, SignalKind};

use blabber_root::config::{Config, LoadOutcome};
use blabber_root::root_node::RootNode;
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

    let config = match Config::load_or_init(&config_path)? {
        LoadOutcome::TemplateWritten(path) => {
            eprintln!(
                "no config found; wrote a template to {}.\nedit password_file and invites, then restart.",
                path.display()
            );
            std::process::exit(1);
        }
        LoadOutcome::Loaded(config) => config,
    };

    let root = RootNode::start(&config).await?;

    run_until_shutdown(&root, &config_path).await?;

    root.shutdown().await?;
    println!("shutdown complete");
    Ok(())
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

async fn run_until_shutdown(root: &RootNode, config_path: &Path) -> Result<()> {
    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sighup = signal(SignalKind::hangup())?;

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("received SIGINT, shutting down");
                return Ok(());
            }
            _ = sigterm.recv() => {
                println!("received SIGTERM, shutting down");
                return Ok(());
            }
            _ = sighup.recv() => {
                println!("received SIGHUP, reloading config");
                match Config::load_or_init(config_path) {
                    Ok(LoadOutcome::Loaded(config)) => root.reload(&config).await,
                    Ok(LoadOutcome::TemplateWritten(_)) => {
                        eprintln!("config file disappeared; wrote a fresh template, but keeping running with existing spaces");
                    }
                    Err(e) => eprintln!("failed to reload config, keeping previous state: {e:#}"),
                }
            }
        }
    }
}
