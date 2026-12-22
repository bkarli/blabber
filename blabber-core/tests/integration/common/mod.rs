//! Shared helpers for blabber-core's integration tests. Every test here runs
//! real `Node`s in-process over real local Iroh endpoints (no mocking of
//! networking/sync), so these helpers are all about spinning nodes up and
//! polling for eventually-consistent state to settle.

#![allow(dead_code)] // not every test file uses every helper

use anyhow::Result;
use blabber_core::room::{MessageContent, MessageView};
use blabber_core::space::Space;
use blabber_core::{Identity, Node};
use tempfile::TempDir;
use uuid::Uuid;

/// Extracts the text of a Text-content message, for convenient assertions
/// (`assert!(history.iter().any(|m| message_text(m) == Some("hi")))`).
pub fn message_text(message: &MessageView) -> Option<&str> {
    match &message.message.content {
        MessageContent::Text { text } => Some(text.as_str()),
        _ => None,
    }
}

/// Boots a fully-initialized Node (endpoint, gossip, blobs, docs, router) in
/// a fresh temp directory, ready to create/join spaces. Authors are
/// derived per-space, not created here.
pub async fn make_node(name: &str) -> Result<(Node, TempDir)> {
    start_watchdog();
    let dir = tempfile::tempdir()?;
    let mut node = Node::new(Identity::new(name));
    node.open_storage(dir.path())?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    node.create_router().await?;
    node.start_presence()?;
    node.start_read_tracking().await?;
    Ok((node, dir))
}

/// Polls a synchronous predicate until it's true or the timeout elapses.
/// For checking in-memory state that doesn't itself require an `.await`
/// (e.g. `mesh.connection_count()`, `Arc<Mutex<..>>::try_lock`-free reads).
pub async fn wait_until<F>(timeout_ms: u64, step_ms: u64, mut check: F) -> bool
where
    F: FnMut() -> bool,
{
    let attempts = timeout_ms / step_ms;
    for _ in 0..attempts {
        if check() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(step_ms)).await;
    }
    check()
}

/// Same as `wait_until`, but for a predicate that itself needs to `.await`
/// (e.g. re-running `list_members`/`list_messages`/`sync_rooms` each poll).
/// Collapses the "loop { do the async thing; check; sleep }" pattern that
/// otherwise gets hand-rolled at every call site.
pub async fn wait_until_async<F, Fut>(timeout_ms: u64, step_ms: u64, mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let attempts = timeout_ms / step_ms;
    for _ in 0..attempts {
        if check().await {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(step_ms)).await;
    }
    check().await
}

/// Puts every node into one space (the first creates it, the rest join by
/// invite), waits until each node's member cache lists every node's endpoint,
/// and maps `room_id` to that space on every node. That's the state
/// `CallRoomProtocol` requires before it accepts a mesh dial, so tests that
/// drive `join_mesh` directly need it instead of a bare room id.
pub async fn share_call_space(nodes: &[&Node], room_id: Uuid) -> Result<Vec<Space>> {
    let (first, rest) = nodes.split_first().expect("share_call_space needs at least one node");
    let space = first.create_space("Call Space").await?;
    let mut spaces = vec![space.clone()];
    for node in rest {
        spaces.push(node.join_space(space.create_invite().await?).await?);
    }

    let endpoint_ids: Vec<String> = nodes
        .iter()
        .map(|node| node.endpoint.as_ref().unwrap().id().to_string())
        .collect();
    let endpoint_ids = &endpoint_ids;
    // same source CallRoomProtocol checks: the members doc itself, not member_cache
    for joined in &spaces {
        let synced = wait_until_async(10000, 100, || async move {
            let Ok(members) = joined.list_members().await else { return false };
            endpoint_ids.iter().all(|id| members.iter().any(|m| &m.endpoint_id == id))
        })
        .await;
        anyhow::ensure!(synced, "member records never synced for space {}", joined.id());
    }

    for node in nodes {
        node.room_spaces.lock().unwrap().insert(room_id, space.id());
    }
    Ok(spaces)
}

static WATCHDOG: std::sync::Once = std::sync::Once::new();

pub fn start_watchdog() {
    WATCHDOG.call_once(|| {
        let secs = std::env::var("BLABBER_TEST_DEADLINE_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(900);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            let line = format!("integration tests: the run deadline of {secs} s (BLABBER_TEST_DEADLINE_SECS) expired, exiting\n");
            let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
            std::process::exit(124);
        });
    });
}
