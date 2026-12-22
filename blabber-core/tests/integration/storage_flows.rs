//! a real node's on-disk state across restarts, leaving and deletion.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result};
use blabber_core::events::AppEvent;
use blabber_core::identity::Identity;
use blabber_core::node::Node;
use uuid::Uuid;

use crate::common;
use common::{make_node, message_text, wait_until_async};

#[tokio::test]
async fn persisted_space_is_reloaded_after_restart_and_damaged_invites_are_skipped() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let identity_path = dir.path().join("identity.bin");
    let identity = Identity::new("Alice");
    identity.store("password", &identity_path)?;

    let mut node = Node::new(identity);
    node.run(dir.path()).await?;
    let space = node.create_space("Test Space").await?;
    node.persist_space(&space).await?;
    let space_id = space.id();
    let storage = node.storage()?.clone();
    node.shutdown().await?;

    // one invite that won't decrypt, and one that can't be read at all.
    storage.save_invite(Uuid::new_v4(), b"not a valid invite".to_vec()).await?;
    std::fs::create_dir_all(storage.invite_path(Uuid::new_v4()))?;

    let mut node = Node::new(Identity::load_from_disk(&identity_path, "password")?);
    node.run(dir.path()).await?;
    let loaded = node.load_spaces().await?;
    assert_eq!(loaded.len(), 1, "only the valid space should load");
    assert_eq!(loaded.first().context("no space loaded")?.id(), space_id);

    node.leave_space(space_id).await?;
    assert!(!storage.space_dir(space_id).exists(), "leaving should remove the space's files");

    node.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn remove_all_after_shutdown_deletes_the_identitys_stores_and_spaces() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut node = Node::new(Identity::new("Alice"));
    node.run(dir.path()).await?;
    let space = node.create_space("Test Space").await?;
    node.persist_space(&space).await?;

    let storage = node.storage()?.clone();
    assert!(storage.blobs_dir().exists());
    assert!(storage.invite_path(space.id()).exists());

    drop(space);
    node.shutdown().await?;
    storage.remove_all().await?;

    assert!(!storage.blobs_dir().exists());
    assert!(!storage.spaces_dir().exists());
    Ok(())
}

#[tokio::test]
async fn call_presence_left_by_a_killed_session_is_cleared_on_load() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let identity_path = dir.path().join("identity.bin");
    let identity = Identity::new("Alice");
    identity.store("password", &identity_path)?;

    let mut node = Node::new(identity);
    node.run(dir.path()).await?;
    let space = node.create_space("Test Space").await?;
    node.persist_space(&space).await?;
    let author = space.author().context("no author")?;
    let room = space.create_call_room(&node, author, "voice").await?;

    // What a session killed mid-call leaves behind: still marked as in the call.
    let my_id = node.endpoint.as_ref().context("no endpoint")?.id().to_string();
    room.set_membership(author, my_id.clone(), true).await?;
    let blobs = node.blobs.clone().context("no blobs")?;
    assert_eq!(room.list_active_members(blobs).await?, vec![my_id]);
    let (space_id, room_id) = (space.id(), room.id);
    drop(space);
    node.shutdown().await?;

    let mut node = Node::new(Identity::load_from_disk(&identity_path, "password")?);
    node.run(dir.path()).await?;
    node.load_spaces().await?;
    let room = node.space(space_id)?.call_room(room_id).await?;
    let blobs = node.blobs.clone().context("no blobs")?;
    assert!(
        room.list_active_members(blobs).await?.is_empty(),
        "loading the space should clear the stale call presence"
    );

    node.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn messages_survive_restart_from_the_local_store() -> Result<()> {
    let (node_a, _dir_a) = make_node("StoreAlice").await?;
    let space_a = node_a.create_space("Store Space").await?;
    let author_a = space_a.author().context("no author")?;
    let room_a = space_a.create_room(&node_a, author_a, "general").await?;
    room_a.send_message(author_a, "first").await?;
    room_a.send_message(author_a, "second").await?;

    let dir = tempfile::tempdir()?;
    let identity_path = dir.path().join("identity.bin");
    let identity = Identity::new("StoreBob");
    identity.store("password", &identity_path)?;
    let mut node_b = Node::new(identity);
    node_b.run(dir.path()).await?;
    let space_b = node_b.join_space(space_a.create_invite().await?).await?;
    node_b.persist_space(&space_b).await?;
    let space_id = space_b.id();
    let room_id = room_a.id;

    let received = wait_until_async(20_000, 200, || async {
        match space_b.room(room_id).await {
            Ok(room) => room.list_messages().await.map(|m| m.len() == 2).unwrap_or(false),
            Err(_) => false,
        }
    })
    .await;
    assert!(received, "B should receive both messages before the restart");
    let ids_before = {
        let mut ids: Vec<Uuid> = space_b.room(room_id).await?.list_messages().await?.iter().map(|m| m.id).collect();
        ids.sort();
        ids
    };

    let storage = node_b.storage()?.clone();
    let log = storage.space_dir(space_id).join("rooms").join(room_id.to_string()).join("messages.log");
    drop(space_b);
    node_b.shutdown().await?;
    drop(space_a);
    drop(room_a);
    node_a.shutdown().await?;
    assert!(std::fs::metadata(&log)?.len() > 0, "the room's message log should exist and hold the messages");

    let mut node_b = Node::new(Identity::load_from_disk(&identity_path, "password")?);
    node_b.run(dir.path()).await?;
    let mut events = node_b.events.subscribe();
    node_b.load_spaces().await?;
    let space_b = node_b.space(space_id)?;
    let room_b = space_b.room(room_id).await?;

    let listed = room_b.list_messages().await?;
    let mut ids_after: Vec<Uuid> = listed.iter().map(|m| m.id).collect();
    ids_after.sort();
    assert_eq!(ids_after, ids_before, "the restarted node should list both messages with their ids");
    assert!(listed.iter().any(|m| message_text(m) == Some("first")));
    assert!(listed.iter().any(|m| message_text(m) == Some("second")));

    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut announced: HashMap<Uuid, usize> = HashMap::new();
    while let Ok(event) = events.try_recv() {
        if let AppEvent::NewMessage { room_id: r, message, .. } = event {
            if r == room_id {
                *announced.entry(message.id).or_default() += 1;
            }
        }
    }
    for id in &ids_before {
        assert_eq!(announced.get(id), Some(&1), "each stored message should be announced exactly once");
    }
    let cached: Vec<Uuid> = room_b.cache.lock().await.iter().map(|m| m.id).collect();
    assert_eq!(cached.len(), 2, "the cache should hold each message once");

    drop(room_b);
    node_b.leave_space(space_id).await?;
    assert!(!log.exists(), "leaving should delete the room's message log");
    assert!(!storage.space_dir(space_id).join("rooms").exists());
    drop(space_b);
    node_b.shutdown().await?;
    Ok(())
}
