mod common;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use blabber_root::config::{render_config, Config, LoadOutcome};
use common::{member_node, relay_ticket, PASSWORD, ROOT_NAME};

const BIN: &str = env!("CARGO_BIN_EXE_blabber-root");
const START: Duration = Duration::from_secs(60);

struct Daemon {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Daemon {
    fn spawn(config: &Path) -> Result<Self> {
        Self::spawn_with(config, &[])
    }

    fn spawn_with(config: &Path, env: &[(&str, &Path)]) -> Result<Self> {
        let mut child = Command::new(BIN)
            .arg("--config")
            .arg(config)
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("starting blabber-root")?;
        let lines = Arc::new(Mutex::new(Vec::new()));
        for (stream, prefix) in [
            (Box::new(child.stdout.take().unwrap()) as Box<dyn std::io::Read + Send>, ""),
            (Box::new(child.stderr.take().unwrap()), "stderr: "),
        ] {
            let sink = lines.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    sink.lock().unwrap().push(format!("{prefix}{line}"));
                }
            });
        }
        Ok(Self { child, lines })
    }

    fn has(&self, needle: &str) -> bool {
        self.lines.lock().unwrap().iter().any(|line| line.contains(needle))
    }

    fn wait_for(&self, needle: &str) -> bool {
        let deadline = Instant::now() + START;
        while Instant::now() < deadline {
            if self.has(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn wait_started(&self) {
        assert!(self.wait_for("previously known space"), "the daemon never finished starting: {:?}", self.output());
        std::thread::sleep(Duration::from_millis(1000));
    }

    fn signal(&self, signal: &str) {
        let status = Command::new("kill").arg(signal).arg(self.child.id().to_string()).status().unwrap();
        assert!(status.success());
    }

    fn running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + START;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().unwrap() {
                std::thread::sleep(Duration::from_millis(200));
                return status;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        panic!("the daemon did not exit: {:?}", self.output());
    }

    fn output(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn write_config(dir: &Path, invites: &[String]) -> Result<PathBuf> {
    let password = dir.join("password");
    if !password.exists() {
        std::fs::write(&password, format!("{PASSWORD}\r\n"))?;
    }
    let path = dir.join("config.toml");
    std::fs::write(&path, render_config(ROOT_NAME, &dir.join("data"), &password, invites))?;
    Ok(path)
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN).args(args).stdin(Stdio::null()).output().unwrap()
}

fn run_setup(config: &Path, input: &str) -> Output {
    let mut child = Command::new("setsid")
        .arg("-w")
        .arg(BIN)
        .arg("setup")
        .arg("--config")
        .arg(config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_missing_config_writes_a_template_and_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("etc").join("config.toml");
    let output = run(&["--config", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(text(&output.stderr).contains("wrote a template"), "{output:?}");
    assert!(matches!(Config::load_or_init(&path).unwrap(), LoadOutcome::Loaded(_)), "the template must load");
}

#[test]
fn bad_arguments_exit_2() {
    for (args, message) in [
        (&["--bogus"][..], "unknown argument: --bogus"),
        (&["--config"][..], "--config requires a path"),
        (&["setup", "--bogus"][..], "unknown argument: --bogus"),
        (&["setup", "--config"][..], "--config requires a path"),
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(text(&output.stderr).contains(message), "{args:?}: {output:?}");
    }
}

#[test]
fn an_unusable_config_or_password_file_exits_1_before_starting() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(dir.path(), &[]).unwrap();

    std::fs::write(&path, "data_dir = \n").unwrap();
    let output = run(&["--config", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(text(&output.stderr).contains("parsing config file"), "{output:?}");

    write_config(dir.path(), &[]).unwrap();
    std::fs::remove_file(dir.path().join("password")).unwrap();
    let output = run(&["--config", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(text(&output.stderr).contains("reading password file"), "{output:?}");
    assert!(!dir.path().join("data").join("identity.bin").exists());
}

#[test]
fn sigterm_and_sigint_shut_down_cleanly() {
    for (signal, name) in [("-TERM", "SIGTERM"), ("-INT", "SIGINT")] {
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Daemon::spawn(&write_config(dir.path(), &[]).unwrap()).unwrap();
        daemon.wait_started();
        daemon.signal(signal);
        let status = daemon.wait_exit();
        assert_eq!(status.code(), Some(0), "{name}: {status:?} {:?}", daemon.output());
        assert!(daemon.has(&format!("received {name}, shutting down")), "{:?}", daemon.output());
        assert!(daemon.has("shutdown complete"), "{:?}", daemon.output());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sighup_attaches_new_tickets_and_survives_a_broken_or_missing_config() -> Result<()> {
    let (alice, _alice_dir) = member_node("SighupAlice").await?;
    let (id, ticket) = relay_ticket(&alice, "reloaded").await?;
    let dir = tempfile::tempdir()?;
    let path = write_config(dir.path(), &[])?;
    let mut daemon = Daemon::spawn(&path)?;
    tokio::task::block_in_place(|| daemon.wait_started());

    write_config(dir.path(), &[ticket])?;
    daemon.signal("-HUP");
    let joined = tokio::task::block_in_place(|| daemon.wait_for(&format!("joined space {id} from config")));
    assert!(joined, "{:?}", daemon.output());

    std::fs::write(&path, "invites = [\n")?;
    daemon.signal("-HUP");
    let kept = tokio::task::block_in_place(|| daemon.wait_for("failed to reload config, keeping previous state"));
    assert!(kept, "{:?}", daemon.output());

    std::fs::remove_file(&path)?;
    daemon.signal("-HUP");
    let rewritten = tokio::task::block_in_place(|| daemon.wait_for("config file disappeared"));
    assert!(rewritten, "{:?}", daemon.output());
    assert!(path.exists(), "a reload without a config writes the template");
    assert!(daemon.running(), "{:?}", daemon.output());

    daemon.signal("-TERM");
    let status = tokio::task::block_in_place(|| daemon.wait_exit());
    assert_eq!(status.code(), Some(0), "{status:?} {:?}", daemon.output());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sighup_during_the_start_does_not_kill_the_daemon() -> Result<()> {
    let (_alice, tickets, last_joined) = slow_start_tickets("StartHupAlice").await?;
    let dir = tempfile::tempdir()?;
    let mut daemon = Daemon::spawn(&write_config(dir.path(), &tickets)?)?;
    let printed = tokio::task::block_in_place(|| daemon.wait_for("endpoint id:"));
    assert!(printed, "the daemon never printed its endpoint id: {:?}", daemon.output());
    daemon.signal("-HUP");
    assert!(!daemon.has(&last_joined), "the start was over before the SIGHUP, so this run tests nothing: {:?}", daemon.output());
    tokio::task::block_in_place(|| std::thread::sleep(Duration::from_secs(3)));
    if !daemon.running() {
        let status = tokio::task::block_in_place(|| daemon.wait_exit());
        panic!("the daemon died from a SIGHUP during its start: {status:?} (signal {:?})", status.signal());
    }
    assert!(tokio::task::block_in_place(|| daemon.wait_for(&last_joined)), "{:?}", daemon.output());
    tokio::task::block_in_place(|| daemon.wait_started());
    daemon.signal("-TERM");
    assert_eq!(tokio::task::block_in_place(|| daemon.wait_exit()).code(), Some(0), "{:?}", daemon.output());
    Ok(())
}

async fn slow_start_tickets(name: &str) -> Result<(common::TestNode, Vec<String>, String)> {
    let (alice, alice_dir) = member_node(name).await?;
    let mut tickets = Vec::new();
    let mut last = None;
    for index in 0..30 {
        let (id, ticket) = relay_ticket(&alice, &format!("slow start {index}")).await?;
        tickets.push(ticket);
        last = Some(id);
    }
    Ok(((alice, alice_dir), tickets, format!("joined space {} from config", last.unwrap())))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sigterm_during_the_start_stops_it_shuts_down_and_exits_0() -> Result<()> {
    let (_alice, tickets, last_joined) = slow_start_tickets("StartTermAlice").await?;
    let dir = tempfile::tempdir()?;
    let mut daemon = Daemon::spawn(&write_config(dir.path(), &tickets)?)?;
    let printed = tokio::task::block_in_place(|| daemon.wait_for("endpoint id:"));
    assert!(printed, "the daemon never printed its endpoint id: {:?}", daemon.output());
    daemon.signal("-TERM");
    assert!(!daemon.has(&last_joined), "the start was over before the SIGTERM, so this run tests nothing: {:?}", daemon.output());
    let status = tokio::task::block_in_place(|| daemon.wait_exit());
    assert_eq!(status.code(), Some(0), "{status:?} {:?}", daemon.output());
    assert!(daemon.has("received SIGTERM during the start, stopping the start"), "{:?}", daemon.output());
    assert!(!daemon.has(&last_joined), "the start was stopped: {:?}", daemon.output());
    assert!(daemon.has("shutdown complete"), "the node the start built is shut down: {:?}", daemon.output());

    let data = dir.path().join("data");
    let recorded = std::fs::read_to_string(data.join("config_spaces")).unwrap_or_default();
    let mut stored = Vec::new();
    for identity in std::fs::read_dir(data.join("spaces"))? {
        for space in std::fs::read_dir(identity?.path())? {
            let space = space?.path();
            if space.join("meta").join("invite.txt").exists() {
                stored.push(space.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
    }
    assert!(!stored.is_empty(), "some joins finished before the SIGTERM: {:?}", daemon.output());
    for id in &stored {
        assert!(recorded.lines().any(|line| line == id), "stored space {id} is missing from config_spaces: {recorded:?}");
    }
    Ok(())
}

fn write_named_config(dir: &Path, display_name: &str) -> PathBuf {
    let password = dir.join("password");
    std::fs::write(&password, format!("{PASSWORD}\n")).unwrap();
    let path = dir.join("config.toml");
    std::fs::write(&path, render_config(display_name, &dir.join("data"), &password, &[])).unwrap();
    path
}

#[test]
fn an_unusable_display_name_exits_78_and_writes_no_identity() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_named_config(dir.path(), "...");
    let output = run(&["--config", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    assert!(text(&output.stderr).contains("no identity was created"), "{output:?}");
    assert!(!dir.path().join("data").join("identity.bin").exists());
}

#[test]
fn a_stored_identity_with_an_unusable_name_exits_78_with_a_hint_to_delete_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_named_config(dir.path(), "fixed");
    let identity = dir.path().join("data").join("identity.bin");
    std::fs::create_dir_all(identity.parent().unwrap()).unwrap();
    blabber_core::Identity::new("...").store(PASSWORD, &identity).unwrap();
    let output = run(&["--config", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    assert!(text(&output.stderr).contains(&format!("delete {}", identity.display())), "{output:?}");
    assert!(identity.exists(), "the daemon never deletes the identity itself");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_tells_systemd_when_it_is_ready_reloading_and_stopping_and_logs_its_start() -> Result<()> {
    let (alice, _alice_dir) = member_node("NotifyAlice").await?;
    let (id, ticket) = relay_ticket(&alice, "notified").await?;
    let dir = tempfile::tempdir()?;
    let socket_path = dir.path().join("notify");
    let socket = std::os::unix::net::UnixDatagram::bind(&socket_path)?;
    socket.set_read_timeout(Some(START))?;
    let receive = || {
        let mut buffer = [0u8; 256];
        let read = socket.recv(&mut buffer).expect("a notify message");
        String::from_utf8_lossy(&buffer[..read]).into_owned()
    };
    let mut daemon = Daemon::spawn_with(&write_config(dir.path(), &[ticket])?, &[("NOTIFY_SOCKET", &socket_path)])?;
    assert_eq!(tokio::task::block_in_place(receive), "READY=1", "{:?}", daemon.output());
    assert!(daemon.has(&format!("joined space {id} from config")), "READY=1 comes after the config's invites: {:?}", daemon.output());
    assert!(daemon.has("event: SpaceAdded"), "events of the start are logged: {:?}", daemon.output());

    daemon.signal("-HUP");
    assert_eq!(tokio::task::block_in_place(receive), "RELOADING=1");
    assert_eq!(tokio::task::block_in_place(receive), "READY=1");
    daemon.signal("-TERM");
    assert_eq!(tokio::task::block_in_place(receive), "STOPPING=1");
    let status = tokio::task::block_in_place(|| daemon.wait_exit());
    assert_eq!(status.code(), Some(0), "{status:?} {:?}", daemon.output());
    Ok(())
}

#[test]
fn setup_leaves_an_existing_config_alone_unless_overwrite_is_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "keep me\n").unwrap();
    for answer in ["n\n", "\n", "maybe\n", ""] {
        let output = run_setup(&path, answer);
        assert_eq!(output.status.code(), Some(0), "{answer:?}: {output:?}");
        assert!(text(&output.stdout).contains("leaving existing config in place"), "{answer:?}: {output:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me\n");
    }
}

#[test]
fn setup_without_a_terminal_stops_at_the_password_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "keep me\n").unwrap();
    let output = run_setup(&path, "y\nrelay\n/srv/relay\n\n");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(text(&output.stderr).contains("reading password"), "{output:?}");
    assert!(text(&output.stdout).contains("Display name for this relay [blabber-root]"), "{output:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me\n");

    let fresh = dir.path().join("fresh").join("config.toml");
    let output = run_setup(&fresh, "\n\nn\n");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(text(&output.stderr).contains("reading password"), "{output:?}");
    assert!(!fresh.exists());
    let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(leftovers, vec![std::ffi::OsString::from("config.toml")], "no password file may be written");
}
