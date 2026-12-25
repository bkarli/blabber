use std::ffi::OsStr;
use std::future::Future;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Result};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::config::{Config, LoadOutcome};
use crate::log;
use crate::root_node::{ConfigError, RootNode, StartStopped};

pub const EX_CONFIG: i32 = 78;
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Reload,
    Stop(&'static str),
}

pub trait Service: Send + Sync + 'static {
    fn reload(&self, config: Config) -> impl Future<Output = ()> + Send;
    fn shutdown(self) -> impl Future<Output = Result<()>> + Send;
}

impl Service for RootNode {
    async fn reload(&self, config: Config) {
        RootNode::reload(self, &config).await
    }

    async fn shutdown(self) -> Result<()> {
        RootNode::shutdown(self).await
    }
}

pub fn exit_code(error: &anyhow::Error) -> i32 {
    if error.chain().any(|cause| cause.is::<ConfigError>()) {
        EX_CONFIG
    } else {
        1
    }
}

pub async fn run(config_path: &Path, signals: mpsc::Receiver<Signal>) -> Result<i32> {
    let config = match Config::load_or_init(config_path)? {
        LoadOutcome::TemplateWritten(path) => {
            log::error(format_args!(
                "no config found; wrote a template to {}.\nedit password_file and invites, then restart.",
                path.display()
            ));
            return Ok(1);
        }
        LoadOutcome::Loaded(config) => config,
    };
    let (stop, stopping) = watch::channel(false);
    run_with(RootNode::start_until(&config, stopping), stop, config_path.to_path_buf(), signals).await?;
    Ok(0)
}

pub async fn run_with<T, F>(
    start: F,
    stop: watch::Sender<bool>,
    config_path: PathBuf,
    mut signals: mpsc::Receiver<Signal>,
) -> Result<()>
where
    T: Service,
    F: Future<Output = Result<T>>,
{
    let mut queued = false;
    tokio::pin!(start);
    let service = loop {
        tokio::select! {
            started = &mut start => break started?,
            signal = signals.recv() => match signal {
                Some(Signal::Reload) => {
                    if !queued {
                        log::info("received SIGHUP during the start; reloading once the start is done");
                    }
                    queued = true;
                }
                Some(Signal::Stop(name)) => {
                    log::info(format_args!("received {name} during the start, stopping the start and shutting down"));
                    notify("STOPPING=1");
                    return stop_start(&mut start, stop).await;
                }
                None => {
                    log::warn("the signal channel closed during the start; stopping the start");
                    return stop_start(&mut start, stop).await;
                }
            },
        }
    };
    notify("READY=1");
    log::info("root node started");

    let service = Arc::new(service);
    let mut running: Option<JoinHandle<()>> = None;
    if queued {
        queued = false;
        running = Some(spawn_reload(&service, &config_path));
    }
    let stop = loop {
        tokio::select! {
            signal = signals.recv() => match signal {
                Some(Signal::Reload) => {
                    log::info("received SIGHUP, reloading config");
                    if running.is_some() {
                        if !queued {
                            log::info("a reload is running, one more follows once it is done");
                        }
                        queued = true;
                    } else {
                        running = Some(spawn_reload(&service, &config_path));
                    }
                }
                Some(Signal::Stop(name)) => break name,
                None => break "the end of the signal channel",
            },
            finished = reload_done(&mut running) => {
                running = None;
                if let Err(e) = finished {
                    log::error(format_args!("the reload failed: {e}"));
                }
                notify("READY=1");
                if queued {
                    queued = false;
                    running = Some(spawn_reload(&service, &config_path));
                }
            }
        }
    };

    log::info(format_args!("received {stop}, shutting down"));
    notify("STOPPING=1");
    if let Some(reload) = running.take() {
        if !reload.is_finished() {
            log::warn("aborting the running reload");
        }
        reload.abort();
        let _ = reload.await;
    }
    let Ok(service) = Arc::try_unwrap(service) else {
        bail!("a reload still holds the root node, so it can't be shut down");
    };
    match tokio::time::timeout(SHUTDOWN_TIMEOUT, service.shutdown()).await {
        Ok(result) => result?,
        Err(_) => bail!("the shutdown did not finish within {} s", SHUTDOWN_TIMEOUT.as_secs()),
    }
    log::info("shutdown complete");
    Ok(())
}

async fn stop_start<T: Service>(start: impl Future<Output = Result<T>>, stop: watch::Sender<bool>) -> Result<()> {
    let _ = stop.send(true);
    let ended = tokio::time::timeout(SHUTDOWN_TIMEOUT, async {
        match start.await {
            Ok(service) => service.shutdown().await,
            Err(e) if e.is::<StartStopped>() => Ok(()),
            Err(e) => Err(e),
        }
    });
    match ended.await {
        Ok(result) => result,
        Err(_) => bail!("the start did not stop within {} s", SHUTDOWN_TIMEOUT.as_secs()),
    }
}

async fn reload_done(running: &mut Option<JoinHandle<()>>) -> Result<(), tokio::task::JoinError> {
    match running {
        Some(reload) => reload.await,
        None => std::future::pending().await,
    }
}

fn spawn_reload<T: Service>(service: &Arc<T>, config_path: &Path) -> JoinHandle<()> {
    let service = service.clone();
    let config_path = config_path.to_path_buf();
    tokio::spawn(async move {
        notify("RELOADING=1");
        match Config::load_or_init(&config_path) {
            Ok(LoadOutcome::Loaded(config)) => service.reload(config).await,
            Ok(LoadOutcome::TemplateWritten(_)) => log::warn(
                "config file disappeared; wrote a fresh template, but keeping running with existing spaces",
            ),
            Err(e) => log::warn(format_args!("failed to reload config, keeping previous state: {e:#}")),
        }
    })
}

fn notify(state: &str) {
    let Some(socket) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    if let Err(e) = send_notify(&socket, state) {
        log::warn(format_args!("telling systemd {state}: {e}"));
    }
}

fn send_notify(socket: &OsStr, state: &str) -> io::Result<()> {
    let datagram = UnixDatagram::unbound()?;
    match socket.as_bytes().strip_prefix(b"@") {
        Some(name) => send_abstract(&datagram, name, state),
        None => datagram.send_to(state.as_bytes(), socket).map(|_| ()),
    }
}

#[cfg(target_os = "linux")]
fn send_abstract(datagram: &UnixDatagram, name: &[u8], state: &str) -> io::Result<()> {
    use std::os::linux::net::SocketAddrExt;
    let address = std::os::unix::net::SocketAddr::from_abstract_name(name)?;
    datagram.send_to_addr(state.as_bytes(), &address).map(|_| ())
}

#[cfg(not(target_os = "linux"))]
fn send_abstract(_datagram: &UnixDatagram, _name: &[u8], _state: &str) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "abstract notify sockets need Linux"))
}

#[cfg(test)]
#[path = "unit_tests/daemon.rs"]
mod tests;
