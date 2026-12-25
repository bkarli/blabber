use super::*;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex as StdMutex;

use tokio::sync::{oneshot, Notify};

#[derive(Default)]
struct Counters {
    reloads: AtomicUsize,
    running: AtomicUsize,
    most_at_once: AtomicUsize,
    dropped_reloads: AtomicUsize,
    shutdowns: AtomicUsize,
    names: StdMutex<Vec<String>>,
}

struct Fake {
    counters: Arc<Counters>,
    release: Arc<Notify>,
    hold_reloads: bool,
    hang_shutdown: bool,
}

struct Running(Arc<Counters>, bool);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
        if !self.1 {
            self.0.dropped_reloads.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Service for Fake {
    async fn reload(&self, config: Config) {
        let now = self.counters.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.counters.most_at_once.fetch_max(now, Ordering::SeqCst);
        let mut running = Running(self.counters.clone(), false);
        self.counters.names.lock().unwrap().push(config.display_name);
        if self.hold_reloads {
            self.release.notified().await;
        }
        self.counters.reloads.fetch_add(1, Ordering::SeqCst);
        running.1 = true;
    }

    async fn shutdown(self) -> Result<()> {
        self.counters.shutdowns.fetch_add(1, Ordering::SeqCst);
        if self.hang_shutdown {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

struct Harness {
    counters: Arc<Counters>,
    release: Arc<Notify>,
    signals: mpsc::Sender<Signal>,
    daemon: JoinHandle<Result<()>>,
    started: Option<oneshot::Sender<()>>,
    _dir: tempfile::TempDir,
}

fn harness(hold_reloads: bool, hang_shutdown: bool) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    std::fs::write(&config_path, "display_name = \"reloaded\"\ndata_dir = \"/d\"\npassword_file = \"/p\"\n").unwrap();
    let counters = Arc::new(Counters::default());
    let release = Arc::new(Notify::new());
    let fake = Fake { counters: counters.clone(), release: release.clone(), hold_reloads, hang_shutdown };
    let (started, start_gate) = oneshot::channel::<()>();
    let (stop, mut stopping) = watch::channel(false);
    let start = async move {
        tokio::select! {
            gate = start_gate => {
                gate?;
                Ok(fake)
            }
            _ = stopping.wait_for(|stopped| *stopped) => Err(anyhow::Error::new(StartStopped)),
        }
    };
    let (signals, receiver) = mpsc::channel(8);
    let daemon = tokio::spawn(run_with(start, stop, config_path, receiver));
    Harness { counters, release, signals, daemon, started: Some(started), _dir: dir }
}

impl Harness {
    async fn send(&self, signal: Signal) {
        self.signals.send(signal).await.unwrap();
        settle().await;
    }

    async fn start(&mut self) {
        self.started.take().unwrap().send(()).unwrap();
        settle().await;
    }

    fn reloads(&self) -> usize {
        self.counters.reloads.load(Ordering::SeqCst)
    }

    fn running(&self) -> usize {
        self.counters.running.load(Ordering::SeqCst)
    }
}

async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
}

#[tokio::test(start_paused = true)]
async fn a_stop_during_the_start_tells_the_start_to_stop() {
    let harness = harness(false, false);
    let counters = harness.counters.clone();
    harness.send(Signal::Stop("SIGTERM")).await;
    let ended = tokio::time::timeout(Duration::from_secs(1), harness.daemon).await;
    assert!(ended.expect("the start stops at once when it is told to").unwrap().is_ok());
    assert_eq!(counters.shutdowns.load(Ordering::SeqCst), 0, "a start that stopped shut its node down itself");
    assert_eq!(counters.reloads.load(Ordering::SeqCst), 0);
}

fn fake(counters: &Arc<Counters>) -> Fake {
    Fake { counters: counters.clone(), release: Arc::new(Notify::new()), hold_reloads: false, hang_shutdown: false }
}

#[tokio::test(start_paused = true)]
async fn a_start_that_finishes_after_a_stop_is_shut_down() {
    let dir = tempfile::tempdir().unwrap();
    let counters = Arc::new(Counters::default());
    let (finish, finished) = oneshot::channel::<()>();
    let service = fake(&counters);
    let start = async move {
        finished.await?;
        Ok(service)
    };
    let (stop, _) = watch::channel(false);
    let (signals, receiver) = mpsc::channel(8);
    let daemon = tokio::spawn(run_with(start, stop, dir.path().join("config.toml"), receiver));
    signals.send(Signal::Stop("SIGTERM")).await.unwrap();
    settle().await;
    assert!(!daemon.is_finished(), "the daemon waits for the start to end");
    finish.send(()).unwrap();
    assert!(daemon.await.unwrap().is_ok());
    assert_eq!(counters.shutdowns.load(Ordering::SeqCst), 1, "what the start built is shut down");
}

#[tokio::test(start_paused = true)]
async fn a_start_that_ignores_a_stop_is_given_up_after_the_shutdown_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let start = std::future::pending::<Result<Fake>>();
    let (stop, _) = watch::channel(false);
    let (signals, receiver) = mpsc::channel(8);
    let daemon = tokio::spawn(run_with(start, stop, dir.path().join("config.toml"), receiver));
    signals.send(Signal::Stop("SIGTERM")).await.unwrap();
    let error = daemon.await.unwrap().expect_err("a start that never ends is given up");
    assert!(format!("{error:#}").contains("did not stop within 30 s"), "{error:#}");
}

#[tokio::test(start_paused = true)]
async fn sighups_during_the_start_run_one_reload_once_it_is_done() {
    let mut harness = harness(false, false);
    harness.send(Signal::Reload).await;
    harness.send(Signal::Reload).await;
    assert_eq!(harness.reloads(), 0, "nothing reloads before the start is done");
    harness.start().await;
    assert_eq!(harness.reloads(), 1, "the queued SIGHUPs run exactly one reload");
    assert_eq!(harness.counters.names.lock().unwrap().as_slice(), ["reloaded"], "the reload reads the config file again");
    harness.send(Signal::Stop("SIGINT")).await;
    assert!(harness.daemon.await.unwrap().is_ok());
    assert_eq!(harness.counters.shutdowns.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn reloads_run_one_at_a_time_and_queue_at_most_one_more() {
    let mut harness = harness(true, false);
    harness.start().await;
    harness.send(Signal::Reload).await;
    assert_eq!(harness.running(), 1);
    for _ in 0..3 {
        harness.send(Signal::Reload).await;
    }
    assert_eq!(harness.running(), 1, "a second reload never starts while one runs");
    harness.release.notify_one();
    settle().await;
    assert_eq!(harness.reloads(), 1);
    assert_eq!(harness.running(), 1, "the queued reload starts once the first is done");
    harness.release.notify_one();
    settle().await;
    assert_eq!(harness.reloads(), 2, "three SIGHUPs during one reload run one more, not three");
    assert_eq!(harness.running(), 0);
    assert_eq!(harness.counters.most_at_once.load(Ordering::SeqCst), 1);
    harness.send(Signal::Stop("SIGTERM")).await;
    assert!(harness.daemon.await.unwrap().is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_stop_during_a_hanging_reload_aborts_it_and_shuts_down() {
    let mut harness = harness(true, false);
    harness.start().await;
    harness.send(Signal::Reload).await;
    assert_eq!(harness.running(), 1);
    harness.send(Signal::Stop("SIGTERM")).await;
    let counters = harness.counters.clone();
    let ended = tokio::time::timeout(Duration::from_secs(1), harness.daemon).await;
    assert!(ended.expect("a hanging reload must not hold back the stop").unwrap().is_ok());
    assert_eq!(counters.dropped_reloads.load(Ordering::SeqCst), 1, "the reload was aborted");
    assert_eq!(counters.reloads.load(Ordering::SeqCst), 0);
    assert_eq!(counters.shutdowns.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_shutdown_that_hangs_is_given_up_after_its_timeout() {
    let mut harness = harness(false, true);
    harness.start().await;
    harness.send(Signal::Stop("SIGTERM")).await;
    let ended = tokio::time::timeout(SHUTDOWN_TIMEOUT + Duration::from_secs(1), harness.daemon).await;
    let error = ended.expect("the shutdown timeout ends the daemon").unwrap().expect_err("a hung shutdown is an error");
    assert!(format!("{error:#}").contains("did not finish within 30 s"), "{error:#}");
    assert_eq!(exit_code(&error), 1);
}

#[tokio::test(start_paused = true)]
async fn a_closed_signal_channel_stops_the_daemon() {
    let mut harness = harness(false, false);
    harness.start().await;
    let Harness { signals, daemon, counters, .. } = harness;
    drop(signals);
    assert!(daemon.await.unwrap().is_ok());
    assert_eq!(counters.shutdowns.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_start_is_returned_with_its_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let (_signals, receiver) = mpsc::channel(8);
    let start = async { Err::<Fake, _>(anyhow::Error::new(ConfigError("bad name".into())).context("starting")) };
    let (stop, _) = watch::channel(false);
    let error = run_with(start, stop, dir.path().join("config.toml"), receiver).await.expect_err("the start failed");
    assert_eq!(exit_code(&error), EX_CONFIG);
    assert_eq!(exit_code(&anyhow::anyhow!("other")), 1);
}

#[test]
fn notify_messages_reach_a_path_and_an_abstract_socket() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notify");
    let listener = UnixDatagram::bind(&path).unwrap();
    send_notify(path.as_os_str(), "READY=1").unwrap();
    let mut buffer = [0u8; 64];
    let read = listener.recv(&mut buffer).unwrap();
    assert_eq!(&buffer[..read], b"READY=1");

    #[cfg(target_os = "linux")]
    {
        use std::os::linux::net::SocketAddrExt;
        let name = format!("blabber-root-test-{}", uuid::Uuid::new_v4());
        let address = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let listener = UnixDatagram::bind_addr(&address).unwrap();
        send_notify(OsStr::new(&format!("@{name}")), "RELOADING=1").unwrap();
        let read = listener.recv(&mut buffer).unwrap();
        assert_eq!(&buffer[..read], b"RELOADING=1");
    }

    assert!(send_notify(dir.path().join("missing").as_os_str(), "READY=1").is_err());
}
