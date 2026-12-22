use std::time::Duration;

use anyhow::{Context, Result};
use blabber_core::identity::Identity;
use blabber_core::node::Node;
use blabber_core::AppEvent;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::common;
use common::{make_node, wait_until_async};

async fn unread_flips(rx: &mut broadcast::Receiver<AppEvent>, room: Uuid, within: Duration) -> Vec<bool> {
    let mut flips = Vec::new();
    let _ = tokio::time::timeout(within, async {
        loop {
            match rx.recv().await {
                Ok(AppEvent::RoomUnreadChanged { room_id, unread, .. }) if room_id == room => flips.push(unread),
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
    .await;
    flips
}

#[tokio::test]
async fn messages_from_others_flip_once_and_own_messages_never() -> Result<()> {
    let (node, _dir) = make_node("UnreadAlice").await?;
    let space = node.create_space("Unread Space").await?;
    let me = space.writable_author()?;
    let bob = node.docs.as_ref().context("docs")?.author_create().await?;
    let room = space.create_room(&node, me, "general").await?;
    let mut rx = node.subscribe_events();

    room.send_message(me, "mine").await?;
    assert!(unread_flips(&mut rx, room.id, Duration::from_millis(500)).await.is_empty());

    room.send_message(bob, "one").await?;
    room.send_message(bob, "two").await?;
    assert_eq!(unread_flips(&mut rx, room.id, Duration::from_millis(800)).await, vec![true]);
    assert_eq!(node.snapshot().await.unread, vec![room.id]);
    Ok(())
}

#[tokio::test]
async fn active_room_stays_read_and_leaving_it_does_not_flip() -> Result<()> {
    let (node, _dir) = make_node("ActiveAlice").await?;
    let space = node.create_space("Active Space").await?;
    let me = space.writable_author()?;
    let bob = node.docs.as_ref().context("docs")?.author_create().await?;
    let room = space.create_room(&node, me, "general").await?;
    let mut rx = node.subscribe_events();

    room.send_message(bob, "before opening").await?;
    assert_eq!(unread_flips(&mut rx, room.id, Duration::from_millis(800)).await, vec![true]);

    node.set_active_room(Some((space.id(), room.id))).await;
    room.send_message(bob, "while open").await?;
    assert_eq!(unread_flips(&mut rx, room.id, Duration::from_millis(800)).await, vec![false]);

    node.set_active_room(None).await;
    assert!(unread_flips(&mut rx, room.id, Duration::from_millis(500)).await.is_empty());
    assert!(node.snapshot().await.unread.is_empty());
    Ok(())
}

#[tokio::test]
async fn unread_survives_a_restart_without_new_events_and_leave_forgets_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let identity_path = dir.path().join("identity.bin");
    Identity::new("RestartAlice").store("password", &identity_path)?;

    let mut node = Node::new(Identity::load_from_disk(&identity_path, "password")?);
    node.run(dir.path()).await?;
    let space = node.create_space("Restart Space").await?;
    node.persist_space(&space).await?;
    let me = space.writable_author()?;
    let bob = node.docs.as_ref().context("docs")?.author_create().await?;
    let room = space.create_room(&node, me, "general").await?;
    let mut rx = node.subscribe_events();
    room.send_message(bob, "unread before restart").await?;
    assert_eq!(unread_flips(&mut rx, room.id, Duration::from_millis(800)).await, vec![true]);
    let read_state_path = node.storage()?.read_state_path();
    node.shutdown().await?;

    let mut node = Node::new(Identity::load_from_disk(&identity_path, "password")?);
    node.run(dir.path()).await?;
    let mut rx = node.subscribe_events();
    assert_eq!(node.snapshot().await.unread, vec![room.id]);
    let space = node.load_spaces().await?.into_iter().next().context("space not reloaded")?;

    let space_ref = &space;
    let refilled = wait_until_async(5000, 100, || async move {
        let Ok(room) = space_ref.room(room.id).await else { return false };
        !room.cache.lock().await.is_empty()
    })
    .await;
    assert!(refilled, "the room's messages never came back after the restart");
    assert!(unread_flips(&mut rx, room.id, Duration::from_millis(500)).await.is_empty());
    assert_eq!(node.snapshot().await.unread, vec![room.id]);

    node.leave_space(space.id()).await?;
    assert!(node.snapshot().await.unread.is_empty());
    node.shutdown().await?;

    let node = {
        let mut node = Node::new(Identity::load_from_disk(&identity_path, "password")?);
        node.run(dir.path()).await?;
        node
    };
    assert!(read_state_path.exists());
    assert!(node.snapshot().await.unread.is_empty());
    node.shutdown().await?;
    Ok(())
}
