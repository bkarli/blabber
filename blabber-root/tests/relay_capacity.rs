//! Capacity harness (ignored by default): runs the real `blabber-root` binary
//! as its own process, attaches N spaces (3 rooms + 1 call room each) and
//! samples that process from /proc. Run with:
//!
//! cargo test -p blabber-root --release --test relay_capacity -- --ignored --nocapture

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use blabber_core::{Identity, Node};

const STEPS: &[usize] = &[1, 10, 50, 100, 200];

fn steps() -> Vec<usize> {
    std::env::var("CAP_MAX").ok().and_then(|v| v.parse().ok())
        .map(|max: usize| STEPS.iter().copied().filter(|s| *s <= max).collect())
        .unwrap_or_else(|| STEPS.to_vec())
}
const ROOMS_PER_SPACE: usize = 3;

struct Sample {
    rss_kb: u64,
    threads: u64,
    fds: u64,
    cpu_ticks: u64,
    disk_bytes: u64,
}

fn status_field(pid: u32, field: &str) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find(|l| l.starts_with(field))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn cpu_ticks(pid: u32) -> u64 {
    // utime + stime, fields 14 and 15 of /proc/<pid>/stat (after the comm field)
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let rest = stat.rsplit_once(')').map(|(_, r)| r).unwrap_or("");
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let get = |i: usize| fields.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    get(11) + get(12)
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

fn sample(pid: u32, data_dir: &Path) -> Sample {
    Sample {
        rss_kb: status_field(pid, "VmRSS:"),
        threads: status_field(pid, "Threads:"),
        fds: std::fs::read_dir(format!("/proc/{pid}/fd")).map(|d| d.count() as u64).unwrap_or(0),
        cpu_ticks: cpu_ticks(pid),
        disk_bytes: dir_size(data_dir),
    }
}

struct Root {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Root {
    fn spawn(config: &Path) -> Result<Self> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_blabber-root"))
            .arg("--config")
            .arg(config)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("starting blabber-root")?;
        let lines = Arc::new(Mutex::new(Vec::new()));
        let out = child.stdout.take().unwrap();
        let sink = lines.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                sink.lock().unwrap().push(line);
            }
        });
        let err = child.stderr.take().unwrap();
        let sink = lines.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                sink.lock().unwrap().push(format!("stderr: {line}"));
            }
        });
        Ok(Self { child, lines })
    }

    fn count(&self, needle: &str) -> usize {
        self.lines.lock().unwrap().iter().filter(|l| l.contains(needle)).count()
    }

    async fn wait_for(&self, needle: &str, n: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.count(needle) >= n {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        false
    }

    fn signal(&self, sig: &str) {
        let _ = Command::new("kill").arg(sig).arg(self.child.id().to_string()).status();
    }

    fn stop(mut self) {
        self.signal("-TERM");
        let _ = self.child.wait();
    }
}

fn write_config(dir: &Path, tickets: &[String]) -> Result<std::path::PathBuf> {
    let password = dir.join("password");
    std::fs::write(&password, "capacity\n")?;
    let invites: Vec<String> = tickets.iter().map(|t| format!("  \"{t}\",")).collect();
    let config = format!(
        "display_name = \"capacity-root\"\ndata_dir = \"{}\"\npassword_file = \"{}\"\ninvites = [\n{}\n]\n",
        dir.join("data").display(),
        password.display(),
        invites.join("\n")
    );
    let path = dir.join("config.toml");
    std::fs::write(&path, config)?;
    Ok(path)
}

async fn member_node(dir: &Path, name: &str) -> Result<Node> {
    let mut node = Node::new(Identity::new(name));
    node.open_storage(dir)?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    node.create_router().await?;
    node.start_presence()?;
    node.start_read_tracking().await?;
    Ok(node)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "capacity measurement; slow"]
async fn relay_capacity() -> Result<()> {
    let root_dir = tempfile::tempdir()?;
    let data_dir = root_dir.path().join("data");
    let per_member: usize = std::env::var("CAP_SPACES_PER_MEMBER").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
    let mut members: Vec<(Node, tempfile::TempDir)> = Vec::new();

    let mut tickets = Vec::new();
    let mut rooms = Vec::new();

    // baseline: no spaces
    let config = write_config(root_dir.path(), &tickets)?;
    let root = Root::spawn(&config)?;
    assert!(root.wait_for("loaded", 1, Duration::from_secs(60)).await, "root never started");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let base = sample(root.child.id(), &data_dir);
    println!("| spaces | docs | RSS MiB | threads | fds | disk KiB | CPU s (cumulative) |");
    println!("|---:|---:|---:|---:|---:|---:|---:|");
    let row = |n: usize, s: &Sample| {
        let docs = n * (2 + 2 * ROOMS_PER_SPACE + 1);
        println!(
            "| {n} | {docs} | {:.1} | {} | {} | {} | {:.2} |",
            s.rss_kb as f64 / 1024.0,
            s.threads,
            s.fds,
            s.disk_bytes / 1024,
            s.cpu_ticks as f64 / 100.0
        );
    };
    row(0, &base);

    for target in steps() {
        while tickets.len() < target {
            if tickets.len() % per_member == 0 {
                let dir = tempfile::tempdir()?;
                let node = member_node(dir.path(), &format!("CapacityMember{}", members.len())).await?;
                members.push((node, dir));
            }
            let member = &members.last().unwrap().0;
            let space = member.create_space(format!("cap-{}", tickets.len())).await?;
            let author = space.author().unwrap();
            for r in 0..ROOMS_PER_SPACE {
                let room = space.create_room(member, author, format!("room-{r}")).await?;
                room.send_message(author, "seed message").await?;
                if r == 0 {
                    rooms.push((room, author));
                }
            }
            space.create_call_room(member, author, "voice").await?;
            tickets.push(space.create_relay_invite().await?.serialize_invite()?);
        }
        write_config(root_dir.path(), &tickets)?;
        let started = Instant::now();
        root.signal("-HUP");
        let joined = root.wait_for("from config", target, Duration::from_secs(180)).await;
        if !joined {
            let lines = root.lines.lock().unwrap();
            let plain: Vec<_> = lines.iter().filter(|l| !l.starts_with("event:")).collect();
            for line in plain.iter().skip(plain.len().saturating_sub(15)) {
                println!("root> {line}");
            }
            println!("root> ({} event lines total)", lines.iter().filter(|l| l.starts_with("event:")).count());
        }
        assert!(joined, "root attached only {} of {target} spaces", root.count("from config"));
        let attach_secs = started.elapsed().as_secs_f64();
        tokio::time::sleep(Duration::from_secs(15)).await; // let sync settle
        let s = sample(root.child.id(), &data_dir);
        row(target, &s);
        println!("    (attaching the new spaces took {attach_secs:.1} s)");
    }

    // active cost: one text message in each of 100 spaces
    let before = sample(root.child.id(), &data_dir);
    let sent = rooms.len().min(100);
    for (room, author) in rooms.iter().take(sent) {
        room.send_message(*author, "a typical short chat message, about a hundred bytes long, for the measurement").await?;
    }
    tokio::time::sleep(Duration::from_secs(10)).await;
    let after = sample(root.child.id(), &data_dir);
    println!(
        "active: {sent} text messages -> CPU {:.3} s total, disk +{} KiB, RSS {:+.1} MiB",
        (after.cpu_ticks - before.cpu_ticks) as f64 / 100.0,
        (after.disk_bytes.saturating_sub(before.disk_bytes)) / 1024,
        (after.rss_kb as f64 - before.rss_kb as f64) / 1024.0
    );

    // active cost: one 1 MiB file
    let (room, author) = &rooms[0];
    let data: Vec<u8> = (0..1024 * 1024).map(|i| (i * 7 % 251) as u8).collect();
    let before = sample(root.child.id(), &data_dir);
    room.send_file(*author, "one-mib.bin", "application/octet-stream", data).await?;
    tokio::time::sleep(Duration::from_secs(10)).await;
    let after = sample(root.child.id(), &data_dir);
    println!(
        "active: one 1 MiB file -> CPU {:.3} s, disk +{} KiB",
        (after.cpu_ticks - before.cpu_ticks) as f64 / 100.0,
        (after.disk_bytes.saturating_sub(before.disk_bytes)) / 1024
    );

    // startup with every space stored
    root.stop();
    let started = Instant::now();
    let root = Root::spawn(&config)?;
    assert!(root.wait_for("loaded", 1, Duration::from_secs(600)).await);
    let loaded = root.lines.lock().unwrap().iter().find(|l| l.contains("loaded")).cloned().unwrap_or_default();
    println!("startup: '{loaded}' after {:.1} s", started.elapsed().as_secs_f64());
    tokio::time::sleep(Duration::from_secs(15)).await;
    let s = sample(root.child.id(), &data_dir);
    println!("after restart:");
    row(tickets.len(), &s);
    root.stop();

    println!(
        "machine: {} CPUs; fd soft limit: {}",
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        std::fs::read_to_string("/proc/self/limits")
            .unwrap_or_default()
            .lines()
            .find(|l| l.starts_with("Max open files"))
            .unwrap_or("?")
    );
    Ok(())
}
