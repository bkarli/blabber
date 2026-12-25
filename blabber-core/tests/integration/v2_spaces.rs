use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{presets, Connection};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::Watcher;
use iroh_gossip::{proto::TopicId, Gossip, ALPN as GOSSIP_ALPN};

use anyhow::{Context, Result};
use blabber_core::events::AppEvent;
use blabber_core::invite::SpaceInvite;
use blabber_core::node::Node;
use blabber_core::room::{MessageContent, MessageView, Room};
use blabber_core::space::Space;
use iroh_docs::store::Query;
use iroh_docs::AuthorId;
use n0_future::StreamExt;
use uuid::Uuid;

use crate::common;
use common::{admitted, has_room, has_text, identity, invite, make_node, message_text, requested, started, wait_until_async, WAIT_MS};

async fn member_ids(node: &Node, space_id: Uuid) -> Vec<String> {
    let mut ids: Vec<String> = node.members(space_id).await.unwrap_or_default().into_iter().filter(|m| !m.member.is_relay).map(|m| m.member.author_id).collect();
    ids.sort();
    ids
}

async fn members_are(node: &Node, space_id: Uuid, expected: &[AuthorId]) -> bool {
    let mut expected: Vec<String> = expected.iter().map(|a| a.to_string()).collect();
    expected.sort();
    let expected = &expected;
    wait_until_async(WAIT_MS, 200, || async move { &member_ids(node, space_id).await == expected }).await
}

async fn read_within<F, Fut>(limit: Duration, mut read: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Option<iroh_docs::Entry>>>,
{
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(Some(_))) = tokio::time::timeout(Duration::from_secs(5), read()).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

#[tokio::test]
async fn a_joiner_sees_nothing_until_the_admin_admits_its_device() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2Alice").await?;
    let (node_b, _dir_b) = make_node("V2Bob").await?;

    let space_a = node_a.create_space_v2("V2 Space").await?;
    assert!(!space_a.is_legacy());
    let admin = space_a.author().context("no device")?;
    let room_a = space_a.create_room(&node_a, admin, "general").await?;
    room_a.send_message(admin, "before the join").await?;

    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert_ne!(device_b, admin);
    assert_eq!(space_b.group_admin(), Some(admin));

    assert!(requested(&node_a, space_a.id(), device_b).await, "the admin never saw the join request");
    let request = node_a
        .join_requests(space_a.id())
        .await?
        .into_iter()
        .find(|r| r.device == device_b.to_string())
        .context("request gone")?;
    assert_eq!(request.display_name, "V2Bob");
    assert_eq!(request.endpoint_id, node_b.endpoint.as_ref().unwrap().id().to_string());
    assert!(!request.known_identity);

    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(space_b.rooms.lock().await.is_empty(), "a pending device must not get any room");
    assert!(member_ids(&node_b, space_b.id()).await.is_empty(), "a pending device sees no members");

    let mut events_b = node_b.events.subscribe();
    admitted(&node_a, space_a.id(), device_b, &node_b).await?;
    assert!(has_room(&space_b, room_a.id).await, "the admitted device never got the room");
    let announced = tokio::time::timeout(Duration::from_millis(WAIT_MS), async {
        loop {
            match events_b.recv().await {
                Ok(AppEvent::NewRoom { room_id, room_name, .. }) if room_id == room_a.id && room_name == "general" => return true,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return false,
                _ => {}
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(announced, "the member should get NewRoom for a granted room");
    let room_b = space_b.room(room_a.id).await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let history = room_b.list_messages().await?.iter().any(|m| message_text(m) == Some("before the join"));
    assert!(!history, "a newcomer must not see a message sent before its welcome");

    room_b.send_message(device_b, "hello from bob").await?;
    let back = wait_until_async(WAIT_MS, 200, || async {
        room_a.list_messages().await.map(|m| m.iter().any(|m| message_text(m) == Some("hello from bob"))).unwrap_or(false)
    })
    .await;
    assert!(back, "the admin should read the new member's message");

    assert!(members_are(&node_a, space_a.id(), &[admin, device_b]).await, "admin's member list");
    assert!(members_are(&node_b, space_b.id(), &[admin, device_b]).await, "member's member list");
    assert!(node_a.join_requests(space_a.id()).await?.is_empty(), "an admitted device is no longer pending");

    let later = space_a.create_room(&node_a, admin, "later").await?;
    let call = space_a.create_call_room(&node_a, admin, "voice").await?;
    assert!(has_room(&space_b, later.id).await, "a room created after the admission should reach the member");
    let call_seen = wait_until_async(WAIT_MS, 200, || async { space_b.call_room(call.id).await.is_ok() }).await;
    assert!(call_seen, "a call room created after the admission should reach the member");

    Ok(())
}

#[tokio::test]
async fn only_the_admin_creates_rooms_and_admits() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2OnlyAdminAlice").await?;
    let (node_b, _dir_b) = make_node("V2OnlyAdminBob").await?;
    let space_a = node_a.create_space_v2("Admin Space").await?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);
    admitted(&node_a, space_a.id(), device_b, &node_b).await?;

    assert!(space_b.create_room(&node_b, device_b, "nope").await.is_err());
    assert!(space_b.create_call_room(&node_b, device_b, "nope").await.is_err());
    assert!(space_b.rooms.lock().await.is_empty(), "a refused room must not stay behind");
    assert!(node_b.join_requests(space_b.id()).await.is_err());
    assert!(node_b.admit(space_b.id(), device_b, identity(&node_b)).await.is_err());
    assert!(node_b.remove_device(space_b.id(), space_a.author().unwrap()).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_device_that_leaves_is_removed_and_not_listed_again() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2LeaveAlice").await?;
    let (node_b, _dir_b) = make_node("V2LeaveBob").await?;
    let space_a = node_a.create_space_v2("Leave Space").await?;
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);
    admitted(&node_a, space_a.id(), device_b, &node_b).await?;
    assert!(members_are(&node_a, space_a.id(), &[admin, device_b]).await);

    let space_id = space_b.id();
    drop(space_b);
    node_b.leave_space(space_id).await?;

    let expected = vec![admin.to_string()];
    let gone = wait_until_async(20_000, 200, || async { member_ids(&node_a, space_a.id()).await == expected }).await;
    assert!(gone, "the device that left should be gone before the 30 s tick, through the join watcher");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(node_a.remove_device(space_a.id(), device_b).await.is_err(), "the admin should already have removed the device from the group");
    assert!(node_a.join_requests(space_a.id()).await?.is_empty(), "a device that left is not a request");
    Ok(())
}

#[tokio::test]
async fn a_removed_device_gets_no_new_rooms() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2RemoveAlice").await?;
    let (node_b, _dir_b) = make_node("V2RemoveBob").await?;
    let (node_c, _dir_c) = make_node("V2RemoveCarol").await?;
    let space_a = node_a.create_space_v2("Remove Space").await?;
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let space_c = node_c.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    let device_c = space_c.author().context("no device")?;
    for (device, node) in [(device_b, &node_b), (device_c, &node_c)] {
        assert!(requested(&node_a, space_a.id(), device).await);
        admitted(&node_a, space_a.id(), device, node).await?;
    }
    assert!(members_are(&node_b, space_b.id(), &[admin, device_b, device_c]).await);

    let chat = space_a.create_room(&node_a, admin, "chat").await?;
    assert!(has_room(&space_b, chat.id).await && has_room(&space_c, chat.id).await);
    let chat_b = space_b.room(chat.id).await?;
    let chat_c = space_c.room(chat.id).await?;
    chat.send_message(admin, "before removal").await?;
    assert!(has_text(&chat_b, "before removal").await, "the member reads the room before its removal");

    node_a.remove_device(space_a.id(), device_b).await?;
    assert!(members_are(&node_a, space_a.id(), &[admin, device_c]).await, "admin's list after the removal");
    assert!(members_are(&node_c, space_c.id(), &[admin, device_c]).await, "the other member's list after the removal");
    assert!(members_are(&node_b, space_b.id(), &[]).await, "the removed device sees no members");
    assert!(node_a.join_requests(space_a.id()).await?.is_empty(), "a removed device is not a request");

    let room = space_a.create_room(&node_a, admin, "after removal").await?;
    assert!(has_room(&space_c, room.id).await, "the remaining member gets the new room");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(space_b.room(room.id).await.is_err(), "the removed device must not get the new room");

    chat.send_message(admin, "after removal").await?;
    chat.send_file(admin, "secret.txt", "text/plain", b"for members only".to_vec()).await?;
    assert!(has_text(&chat_c, "after removal").await, "the remaining member reads the room");
    let media_key = wait_for_media_key(&chat_c, "secret.txt").await.context("the remaining member never got the file")?;
    assert_eq!(chat_c.get_media(&media_key).await?.as_deref(), Some(b"for members only".as_slice()));
    tokio::time::sleep(Duration::from_secs(5)).await;
    let seen_b = chat_b.list_messages().await?;
    assert!(!seen_b.iter().any(|m| message_text(m) == Some("after removal")), "the removed device read a message sent after its removal");
    assert!(!seen_b.iter().any(|m| media_name(m) == Some("secret.txt")), "the removed device got a file sent after its removal");
    let doc_key = media_key.split('#').next().context("no doc key")?.to_string();
    let synced = wait_until_async(30_000, 200, || {
        let media = chat_b.media.clone();
        let doc_key = doc_key.clone();
        async move { media.get_one(Query::key_exact(doc_key.as_bytes())).await.ok().flatten().is_some() }
    })
    .await;
    assert!(synced, "the removed device never synced the media entry, so the check below would prove nothing");
    let guessed = format!("{doc_key}#{}", "00".repeat(32));
    let opened = chat_b.get_media(&guessed).await;
    assert!(!matches!(opened, Ok(Some(_))), "the removed device opened media sent after its removal without its file key");
    assert!(chat_b.get_media(&doc_key).await.is_err(), "a v2 room must refuse a media key without its file key");
    Ok(())
}

#[tokio::test]
async fn removing_a_member_removes_every_device_of_that_identity() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2RemoveAllAlice").await?;
    let (node_b, _dir_b) = make_node("V2RemoveAllBob").await?;
    let space_a = node_a.create_space_v2("Remove All Space").await?;
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);
    admitted(&node_a, space_a.id(), device_b, &node_b).await?;
    assert!(members_are(&node_a, space_a.id(), &[admin, device_b]).await);

    let identity = node_b.endpoint.as_ref().unwrap().id();
    assert_eq!(node_a.remove_member(space_a.id(), identity).await?, 1);
    assert!(members_are(&node_a, space_a.id(), &[admin]).await);
    let own = node_a.endpoint.as_ref().unwrap().id();
    assert_eq!(node_a.remove_member(space_a.id(), own).await?, 0, "the admin's own device is never removed");
    Ok(())
}

#[tokio::test]
async fn a_join_request_copied_under_another_device_is_ignored() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2ForgeAlice").await?;
    let (node_b, _dir_b) = make_node("V2ForgeBob").await?;
    let space_a = node_a.create_space_v2("Forge Space").await?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);

    let key = format!("join/{device_b}");
    let entry = space_a.members.get_exact(device_b, key.as_bytes().to_vec(), false).await?.context("no join record")?;
    let bytes = node_a.blobs.as_ref().unwrap().blobs().get_bytes(entry.content_hash()).await?;
    let forger = node_a.docs.as_ref().unwrap().author_create().await?;
    space_a.members.set_bytes(forger, format!("join/{forger}"), bytes.to_vec()).await?;

    tokio::time::sleep(Duration::from_secs(2)).await;
    let requests = node_a.join_requests(space_a.id()).await?;
    assert!(requests.iter().any(|r| r.device == device_b.to_string()));
    assert!(!requests.iter().any(|r| r.device == forger.to_string()), "a copied request must fail its signature check");
    Ok(())
}

#[tokio::test]
async fn a_v2_space_that_cannot_be_loaded_is_listed_as_broken_and_can_be_rejoined() -> Result<()> {
    common::start_watchdog();
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "V2BrokenAlice").await?;
    let node_b = started(dir_b.path(), "V2BrokenBob").await?;
    let legacy = node_a.create_space("Legacy Space").await?;
    let space_a = node_a.create_space_v2("Broken Space").await?;
    node_a.persist_space(&space_a).await?;
    let admin = space_a.author().context("no device")?;
    let space_id = space_a.id();
    let mut admin_events = node_a.subscribe_events();

    let snapshot = node_a.snapshot().await;
    let v2 = snapshot.spaces.iter().find(|s| s.id == space_id).context("v2 space missing from the snapshot")?;
    assert_eq!(v2.admin.as_deref(), Some(admin.to_string().as_str()));
    assert_eq!(v2.device.as_deref(), Some(admin.to_string().as_str()));
    let old = snapshot.spaces.iter().find(|s| s.id == legacy.id()).context("legacy space missing")?;
    assert!(old.admin.is_none() && old.device.is_none(), "a legacy space has no admin or device");

    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    node_b.persist_space(&space_b).await?;
    let old_device = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_id, old_device).await);
    let notified = tokio::time::timeout(Duration::from_millis(WAIT_MS), async {
        loop {
            match admin_events.recv().await {
                Ok(AppEvent::JoinRequestsChanged { space_id: id }) if id == space_id => return true,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(notified, "the admin never got JoinRequestsChanged for a new join request");
    admitted(&node_a, space_id, old_device, &node_b).await?;
    assert!(members_are(&node_a, space_id, &[admin, old_device]).await);
    let room = space_a.create_room(&node_a, admin, "general").await?;
    assert!(has_room(&space_b, room.id).await);
    space_b.room(room.id).await?.send_message(old_device, "from the old device").await?;
    let room_a = space_a.room(room.id).await?;
    assert!(has_text(&room_a, "from the old device").await);

    drop(space_b);
    node_b.shutdown().await?;
    let state = dir_b.path().join("spaces").join("V2BrokenBob").join(space_id.to_string()).join("fs").join("group.bin");
    assert!(state.exists(), "group state not at {}", state.display());
    std::fs::remove_file(&state)?;

    let node_b = started(dir_b.path(), "V2BrokenBob").await?;
    let loaded = node_b.load_spaces().await?;
    assert!(loaded.is_empty(), "the broken space must not be loaded");
    let broken = node_b.snapshot().await.broken;
    assert_eq!(broken.iter().map(|b| b.id).collect::<Vec<_>>(), vec![space_id], "the space is listed as broken");
    assert_eq!(broken[0].name, "Broken Space");
    assert!(node_b.space(space_id).is_err(), "a broken space is not in the registry");

    let rejoined = node_b.rejoin_broken_space(space_id).await?;
    node_b.persist_space(&rejoined).await?;
    assert!(node_b.snapshot().await.broken.is_empty(), "the rejoined space is no longer broken");
    let new_device = rejoined.author().context("no device")?;
    assert_ne!(new_device, old_device, "a rejoin draws a new device");
    assert!(requested(&node_a, space_id, new_device).await, "the new device asks to join");
    assert!(members_are(&node_a, space_id, &[admin]).await, "the old device left the group once its join request was withdrawn");
    admitted(&node_a, space_id, new_device, &node_b).await?;
    assert!(has_room(&rejoined, room.id).await, "the rejoined device gets the rooms again");
    assert!(node_b.remove_broken_space(space_id).await.is_err(), "a space that is not broken can't be removed as broken");
    Ok(())
}

#[tokio::test]
async fn call_presence_left_by_a_killed_session_is_cleared_when_a_v2_space_loads() -> Result<()> {
    common::start_watchdog();
    let dir = tempfile::tempdir()?;
    let node = started(dir.path(), "V2StaleCallAlice").await?;
    let space = node.create_space_v2("Stale Call Space").await?;
    node.persist_space(&space).await?;
    let author = space.writable_author()?;
    let room = space.create_call_room(&node, author, "voice").await?;
    let my_id = node.endpoint.as_ref().context("no endpoint")?.id().to_string();
    room.set_membership(author, my_id.clone(), true).await?;
    assert_eq!(room.list_active_members(node.blobs.clone().context("no blobs")?).await?, vec![my_id]);
    let (space_id, room_id) = (space.id(), room.id);
    drop((space, room));
    node.shutdown().await?;

    let node = started(dir.path(), "V2StaleCallAlice").await?;
    node.load_spaces().await?;
    let room = node.space(space_id)?.call_room(room_id).await?;
    assert!(
        room.list_active_members(node.blobs.clone().context("no blobs")?).await?.is_empty(),
        "loading a v2 space must clear this device's stale call presence"
    );
    Ok(())
}

#[tokio::test]
async fn a_broken_space_of_its_admin_cannot_be_rejoined_and_removing_it_keeps_the_admin_record() -> Result<()> {
    common::start_watchdog();
    let dir = tempfile::tempdir()?;
    let node = started(dir.path(), "V2BrokenAdmin").await?;
    let space = node.create_space_v2("Admin Space").await?;
    node.persist_space(&space).await?;
    let space_id = space.id();
    let admin = space.author().context("no device")?;
    let members = space.members.clone();
    let invite = space.create_space_invite().await?;
    drop(space);
    node.shutdown().await?;
    let state = dir.path().join("spaces").join("V2BrokenAdmin").join(space_id.to_string()).join("fs").join("group.bin");
    std::fs::remove_file(&state)?;

    let node = started(dir.path(), "V2BrokenAdmin").await?;
    node.load_spaces().await?;
    let broken = node.snapshot().await.broken;
    assert_eq!(broken.len(), 1);
    assert!(broken[0].admin, "the broken space is marked as this device's admin space");
    assert!(node.join_space_v2(invite).await.is_err(), "a join over a broken space is refused");
    assert!(node.rejoin_broken_space(space_id).await.is_err(), "the admin can't rejoin its own space");
    assert_eq!(node.snapshot().await.broken.len(), 1, "a refused rejoin leaves the space listed");
    node.remove_broken_space(space_id).await?;
    assert!(node.snapshot().await.broken.is_empty());
    let docs = node.docs.as_ref().context("no docs")?;
    let doc = docs.open(members.id()).await?.context("members doc gone")?;
    let record = doc.get_exact(admin, format!("join/{admin}"), true).await?.context("the admin's join record is gone")?;
    assert!(record.content_len() > 0, "removing the admin's broken space must not withdraw its join record");
    Ok(())
}

#[tokio::test]
async fn a_v2_space_survives_restarts_of_the_admin_and_the_member() -> Result<()> {
    common::start_watchdog();
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "V2RestartAlice").await?;
    let node_b = started(dir_b.path(), "V2RestartBob").await?;

    let space_a = node_a.create_space_v2("Restart Space").await?;
    node_a.persist_space(&space_a).await?;
    let admin = space_a.author().context("no device")?;
    let space_id = space_a.id();
    let room = space_a.create_room(&node_a, admin, "general").await?;

    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    node_b.persist_space(&space_b).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_id, device_b).await);
    admitted(&node_a, space_id, device_b, &node_b).await?;
    assert!(has_room(&space_b, room.id).await);

    let room_b = space_b.room(room.id).await?;
    room.send_message(admin, "before restart").await?;
    room_b.send_message(device_b, "reply before restart").await?;
    assert!(has_text(&room_b, "before restart").await && has_text(&room, "reply before restart").await);
    let ids_before = (message_ids(&room).await?, message_ids(&room_b).await?);

    drop((space_a, space_b, room, room_b));
    node_a.shutdown().await?;
    node_b.shutdown().await?;

    let node_a = started(dir_a.path(), "V2RestartAlice").await?;
    node_a.load_spaces().await?;
    let node_b = started(dir_b.path(), "V2RestartBob").await?;
    node_b.load_spaces().await?;

    let space_a = node_a.space(space_id)?;
    let space_b = node_b.space(space_id)?;
    assert!(!space_b.is_legacy());
    assert_eq!(space_a.author(), Some(admin), "the admin keeps its device");
    assert_eq!(space_b.author(), Some(device_b), "the member keeps its device");
    assert_eq!(space_b.rooms.lock().await.len(), 1, "the member's rooms come back from its own grants");
    let room_a = space_a.rooms.lock().await[0].clone();
    let room_b = space_b.rooms.lock().await[0].clone();
    assert_eq!(message_ids(&room_a).await?, ids_before.0, "the admin's history after the restart");
    assert_eq!(message_ids(&room_b).await?, ids_before.1, "the member's history after the restart");
    assert_eq!(ids_before.0, ids_before.1, "both devices give each message the same id");

    let after = space_a.create_room(&node_a, admin, "after restart").await?;
    assert!(has_room(&space_b, after.id).await, "a room created after both restarted reaches the member");
    assert!(members_are(&node_b, space_id, &[admin, device_b]).await);

    drop((space_a, space_b, after));
    node_a.shutdown().await?;
    node_b.shutdown().await?;
    Ok(())
}

async fn message_ids(room: &Room) -> Result<Vec<Uuid>> {
    let mut ids: Vec<Uuid> = room.list_messages().await?.into_iter().map(|m| m.id).collect();
    ids.sort();
    Ok(ids)
}

fn media_name(message: &MessageView) -> Option<&str> {
    match &message.message.content {
        MessageContent::Image { filename, .. } | MessageContent::File { filename, .. } => Some(filename),
        MessageContent::Text { .. } => None,
    }
}

fn media_key_of(message: &MessageView) -> Option<&str> {
    match &message.message.content {
        MessageContent::Image { media_key, .. } | MessageContent::File { media_key, .. } => Some(media_key),
        MessageContent::Text { .. } => None,
    }
}

async fn wait_for_media_key(room: &Room, filename: &str) -> Option<String> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(WAIT_MS);
    while tokio::time::Instant::now() < deadline {
        let found = room.list_messages().await.ok()?.into_iter().find(|m| media_name(m) == Some(filename));
        if let Some(message) = found {
            return media_key_of(&message).map(str::to_string);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    None
}

async fn media_of(room: &Room, media_key: &str) -> Option<Vec<u8>> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(WAIT_MS);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(bytes)) = room.get_media(media_key).await {
            return Some(bytes);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    None
}

fn tiny_png() -> Result<Vec<u8>> {
    let image = image::RgbImage::from_pixel(4, 4, image::Rgb([200, 30, 30]));
    let mut bytes = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)?;
    Ok(bytes)
}

#[tokio::test]
async fn room_messages_travel_through_the_group_once_and_never_through_the_messages_doc() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2ChatAlice").await?;
    let (node_b, _dir_b) = make_node("V2ChatBob").await?;
    let space_a = node_a.create_space_v2("Chat Space").await?;
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);
    admitted(&node_a, space_a.id(), device_b, &node_b).await?;
    let room_a = space_a.create_room(&node_a, admin, "chat").await?;
    assert!(has_room(&space_b, room_a.id).await);
    let room_b = space_b.room(room_a.id).await?;

    let picture = tiny_png()?;
    node_a.send_message(space_a.id(), room_a.id, "from admin").await?;
    node_b.send_message(space_b.id(), room_b.id, "from bob").await?;
    node_b.send_file(space_b.id(), room_b.id, "notes.txt".into(), "text/plain".into(), b"file body".to_vec()).await?;
    node_a.send_image(space_a.id(), room_a.id, "red.png".into(), "image/png".into(), picture.clone()).await?;

    for room in [&room_a, &room_b] {
        assert!(has_text(room, "from admin").await && has_text(room, "from bob").await, "a text message is missing");
        let file = wait_for_media_key(room, "notes.txt").await.context("the file message is missing")?;
        let image = wait_for_media_key(room, "red.png").await.context("the image message is missing")?;
        assert!(file.contains('#') && image.contains('#'), "v2 media keys must carry their file key");
        assert_eq!(media_of(room, &file).await.as_deref(), Some(b"file body".as_slice()), "the file body");
        assert_eq!(media_of(room, &image).await, Some(picture.clone()), "the image body");
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    for room in [&room_a, &room_b] {
        let messages = room.list_messages().await?;
        assert_eq!(messages.len(), 4, "every message exactly once: {messages:?}");
        let author_of = |text: &str| messages.iter().find(|m| message_text(m) == Some(text)).map(|m| m.message.author.clone());
        assert_eq!(author_of("from admin"), Some(admin.to_string()));
        assert_eq!(author_of("from bob"), Some(device_b.to_string()));
        let in_doc = room.messages.get_many(Query::key_prefix("msg/")).await?.count().await;
        assert_eq!(in_doc, 0, "a v2 room message was written to the messages doc");
    }
    assert_eq!(message_ids(&room_a).await?, message_ids(&room_b).await?, "both devices give each message the same id");
    Ok(())
}

async fn lists_relay(node: &Node, space_id: Uuid, endpoint: iroh::EndpointId) -> bool {
    let endpoint = endpoint.to_string();
    node.members(space_id).await.unwrap_or_default().iter().any(|m| m.member.is_relay && m.member.endpoint_id == endpoint)
}

async fn relay_holds_every_entry_of(relay: &Node, doc: &iroh_docs::api::Doc, author: AuthorId, expected: usize) -> bool {
    let blobs = relay.blobs.clone().unwrap();
    wait_until_async(WAIT_MS, 500, || {
        let blobs = blobs.clone();
        async move {
            let Ok(entries) = doc.get_many(Query::author(author).key_prefix("fsm/")).await else { return false };
            let entries: Vec<_> = entries.collect::<Vec<_>>().await.into_iter().filter_map(|e| e.ok()).collect();
            let mut complete = 0;
            for entry in &entries {
                if blobs.blobs().has(entry.content_hash()).await.unwrap_or(false) {
                    complete += 1;
                }
            }
            complete >= expected
        }
    })
    .await
}

#[tokio::test]
async fn an_approved_relay_carries_messages_between_members_who_are_never_online_together() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2RelayAdmin").await?;
    let (node_b, _dir_b) = make_node("V2RelayBob").await?;
    let dir_c = tempfile::tempdir()?;
    let node_c = started(dir_c.path(), "V2RelayCarol").await?;
    let (node_r, _dir_r) = make_node("V2RelayRoot").await?;
    let space_a = node_a.create_space_v2("Relay Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let room = space_a.create_room(&node_a, admin, "chat").await?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    let space_c = node_c.join_space_v2(invite(&space_a).await?).await?;
    let device_c = space_c.author().context("no device")?;
    assert!(requested(&node_a, space_id, device_b).await && requested(&node_a, space_id, device_c).await);
    admitted(&node_a, space_id, device_b, &node_b).await?;
    admitted(&node_a, space_id, device_c, &node_c).await?;
    assert!(has_room(&space_b, room.id).await && has_room(&space_c, room.id).await);

    let relay_invite = blabber_core::invite::RelayInvite::deserialize_invite(space_a.create_relay_invite().await?.serialize_invite()?)?;
    let space_r = node_r.join_space_relay(relay_invite).await?;
    node_a.approve_relay(space_id, identity(&node_r), "Root".into()).await?;
    for node in [&node_b, &node_c] {
        assert!(wait_until_async(WAIT_MS, 200, || lists_relay(node, space_id, identity(&node_r))).await, "a member never listed the approved relay");
    }
    let relay = identity(&node_r).to_string();
    assert!(
        space_b.list_members().await?.iter().any(|m| m.endpoint_id == relay && m.is_relay),
        "the approved relay must be listed as a relay, never as a member that can join calls"
    );

    let space_c_id = space_c.id();
    drop((space_c, space_b));
    node_c.shutdown().await?;
    node_b.send_message(space_id, room.id, "via relay").await?;
    let space_b = node_b.space(space_id)?;
    let own = space_b.members.get_many(Query::author(device_b).key_prefix("fsm/")).await?.count().await;
    assert!(relay_holds_every_entry_of(&node_r, &space_r.members, device_b, own).await, "the relay never stored bob's group messages");
    drop(space_b);
    node_b.shutdown().await?;
    node_a.shutdown().await?;

    let node_c = started(dir_c.path(), "V2RelayCarol").await?;
    node_c.load_spaces().await?;
    let space_c = node_c.space(space_c_id)?;
    assert!(has_room(&space_c, room.id).await);
    let room_c = space_c.room(room.id).await?;
    assert!(has_text(&room_c, "via relay").await, "carol never got bob's message through the relay");
    Ok(())
}

#[tokio::test]
async fn only_the_admin_approves_and_removes_relays_and_a_removal_is_final() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2RelayRuleAdmin").await?;
    let (node_b, _dir_b) = make_node("V2RelayRuleBob").await?;
    let (node_c, _dir_c) = make_node("V2RelayRulePending").await?;
    let space_a = node_a.create_space_v2("Relay Rule Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_id, device_b).await);
    admitted(&node_a, space_id, device_b, &node_b).await?;
    assert!(members_are(&node_b, space_id, &[admin, device_b]).await);

    let relay = iroh::SecretKey::generate().public();
    assert!(node_b.approve_relay(space_id, relay, "Bob's relay".into()).await.is_err(), "only the admin approves relays");
    assert!(node_a.approve_relay(space_id, identity(&node_b), "Bob".into()).await.is_err(), "a member's endpoint is no relay");
    let device_as_endpoint = iroh::EndpointId::from_bytes(device_b.as_bytes())?;
    assert!(node_a.approve_relay(space_id, device_as_endpoint, "Bob".into()).await.is_err(), "a member's device id is no relay");
    node_a.approve_relay(space_id, relay, "Root".into()).await?;
    assert!(wait_until_async(WAIT_MS, 200, || lists_relay(&node_b, space_id, relay)).await, "the member never listed the relay");
    let space_c = node_c.join_space_v2(invite(&space_a).await?).await?;
    let device_c = space_c.author().context("no device")?;
    assert!(requested(&node_a, space_id, device_c).await);
    node_a.approve_relay(space_id, identity(&node_c), "Pending".into()).await?;
    assert!(wait_until_async(WAIT_MS, 200, || lists_relay(&node_b, space_id, identity(&node_c))).await, "a pending identity can be approved as a relay");
    admitted(&node_a, space_id, device_c, &node_c).await?;
    assert!(
        wait_until_async(WAIT_MS, 200, || async { !lists_relay(&node_b, space_id, identity(&node_c)).await }).await,
        "once that identity is admitted, its relay entry must be hidden behind the member"
    );
    assert!(wait_until_async(WAIT_MS, 200, || lists_relay(&node_c, space_id, relay)).await, "the admitted device never listed the relay");
    node_a.remove_device(space_id, device_c).await?;
    assert!(
        wait_until_async(WAIT_MS, 200, || async { !lists_relay(&node_c, space_id, relay).await }).await,
        "a removed device must not list the approved relays any more"
    );
    assert!(node_a.approve_relay(space_id, relay, "Again".into()).await.is_err(), "an approved relay can't be approved twice");
    assert!(node_b.remove_relay(space_id, relay).await.is_err(), "only the admin removes relays");

    node_a.remove_relay(space_id, relay).await?;
    assert!(
        wait_until_async(WAIT_MS, 200, || async { !lists_relay(&node_b, space_id, relay).await }).await,
        "the member still lists a removed relay"
    );
    assert!(!lists_relay(&node_a, space_id, relay).await);
    assert!(node_a.approve_relay(space_id, relay, "Back".into()).await.is_err(), "a removed relay can't be approved again");
    assert!(node_a.remove_relay(space_id, relay).await.is_err(), "a removed relay can't be removed twice");
    assert!(members_are(&node_b, space_id, &[admin, device_b]).await);
    Ok(())
}

#[derive(serde::Serialize)]
struct ForgedJoinRecord {
    display_name: String,
    identity: [u8; 32],
    signature: Vec<u8>,
}

fn forged_join_record(space_id: Uuid, device: AuthorId, secret: &iroh::SecretKey, name: &str) -> Result<Vec<u8>> {
    let identity = *secret.public().as_bytes();
    let message = [b"blabber join request v1".as_slice(), space_id.as_bytes(), device.as_bytes(), &identity, name.as_bytes()].concat();
    let signature = secret.sign(&message).to_bytes().to_vec();
    Ok(postcard::to_allocvec(&ForgedJoinRecord { display_name: name.to_string(), identity, signature })?)
}

#[tokio::test]
async fn an_admitted_device_cannot_move_to_another_identity() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2SwapAlice").await?;
    let (node_b, _dir_b) = make_node("V2SwapBob").await?;
    let space_a = node_a.create_space_v2("Swap Space").await?;
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);

    let stranger = iroh::SecretKey::generate();
    assert!(node_a.admit(space_a.id(), device_b, stranger.public()).await.is_err(), "admitting under an identity the request doesn't name must fail");
    admitted(&node_a, space_a.id(), device_b, &node_b).await?;
    assert!(members_are(&node_a, space_a.id(), &[admin, device_b]).await);

    let record = forged_join_record(space_a.id(), device_b, &stranger, "Alice (admin)")?;
    space_b.members.set_bytes(device_b, format!("join/{device_b}"), record).await?;
    assert!(members_are(&node_a, space_a.id(), &[admin]).await, "a record naming another identity must not be shown");
    let names: Vec<String> = node_a.members(space_a.id()).await?.into_iter().map(|m| m.member.display_name).collect();
    assert!(!names.iter().any(|n| n == "Alice (admin)"), "the relabelled name must not appear: {names:?}");
    assert_eq!(node_a.remove_member(space_a.id(), identity(&node_b)).await?, 1, "the device stays bound to the identity it was admitted for");
    Ok(())
}

#[tokio::test]
async fn a_relay_record_claiming_to_be_a_member_is_ignored() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2RelaySpoofAlice").await?;
    let (node_b, _dir_b) = make_node("V2RelaySpoofBob").await?;
    let space_a = node_a.create_space_v2("Relay Spoof Space").await?;
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);

    let spoof = blabber_core::space::Member {
        author_id: device_b.to_string(),
        endpoint_id: identity(&node_b).to_string(),
        display_name: "not a relay".to_string(),
        joined_at: 0,
        is_relay: false,
    };
    space_b.members.set_bytes(device_b, format!("relay/{device_b}"), postcard::to_allocvec(&spoof)?).await?;
    let synced = wait_until_async(WAIT_MS, 200, || async {
        space_a.members.get_exact(device_b, format!("relay/{device_b}"), false).await.ok().flatten().is_some()
    })
    .await;
    assert!(synced, "the spoofed record never reached the admin");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let listed = space_a.list_members().await?;
    assert!(!listed.iter().any(|m| m.author_id == device_b.to_string()), "a pending device must not be listed through a relay record");
    assert!(members_are(&node_a, space_a.id(), &[admin]).await);
    Ok(())
}

#[tokio::test]
async fn a_burst_of_join_entries_does_not_stall_the_admin() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2BurstAlice").await?;
    let (node_b, _dir_b) = make_node("V2BurstBob").await?;
    let space_a = node_a.create_space_v2("Burst Space").await?;
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);

    let junk = node_b.docs.as_ref().unwrap().author_create().await?;
    for i in 0..1500 {
        space_b.members.del(junk, format!("join/x{i}")).await?;
    }
    let landed = read_within(Duration::from_millis(WAIT_MS), || space_a.members.get_exact(junk, "join/x1499".as_bytes().to_vec(), true)).await;
    assert!(landed, "the burst never reached the admin");
    tokio::time::sleep(Duration::from_secs(5)).await;

    let probe = async {
        space_a.members.get_sync_peers().await?;
        let doc = node_a.docs.as_ref().unwrap().create().await?;
        let author = node_a.docs.as_ref().unwrap().author_create().await?;
        doc.set_bytes(author, "probe", "ok").await?;
        anyhow::Ok(())
    };
    tokio::time::timeout(Duration::from_secs(20), probe).await.context("the admin's docs stopped answering after the burst")??;

    admitted(&node_a, space_a.id(), device_b, &node_b).await?;
    assert!(members_are(&node_b, space_b.id(), &[admin, device_b]).await, "the device admitted after the burst never became a member");
    let room = space_a.create_room(&node_a, admin, "after the burst").await?;
    assert!(has_room(&space_b, room.id).await, "a room created after the burst never reached the member");
    Ok(())
}

#[tokio::test]
async fn a_join_that_was_never_persisted_comes_back_after_a_restart() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2UnsavedAlice").await?;
    let space_a = node_a.create_space_v2("Unsaved Space").await?;
    let admin = space_a.author().context("no device")?;
    let room = space_a.create_room(&node_a, admin, "general").await?;

    let dir_b = tempfile::tempdir()?;
    let node_b = started(dir_b.path(), "V2UnsavedBob").await?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    let space_id = space_b.id();
    assert!(requested(&node_a, space_id, device_b).await);
    drop(space_b);
    node_b.shutdown().await?;

    let node_b = started(dir_b.path(), "V2UnsavedBob").await?;
    assert_eq!(node_b.load_spaces().await?.len(), 1, "the join is stored before the group opens");
    let space_b = node_b.space(space_id)?;
    assert_eq!(space_b.author(), Some(device_b), "the restarted node keeps its device");
    assert!(node_b.join_space_v2(invite(&space_a).await?).await.is_ok(), "joining again is idempotent");
    admitted(&node_a, space_id, device_b, &node_b).await?;
    assert!(has_room(&space_b, room.id).await, "the device admitted after its restart gets the room");
    drop(space_b);
    node_b.shutdown().await?;
    Ok(())
}

async fn accepting_endpoint() -> Result<(iroh::Endpoint, std::sync::Arc<std::sync::atomic::AtomicUsize>)> {
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .alpns(vec![blabber_core::channel::CALL_ROOM_ALPN.to_vec()])
        .bind()
        .await?;
    let _ = tokio::time::timeout(Duration::from_secs(20), endpoint.online()).await;
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = accepted.clone();
    let listener = endpoint.clone();
    tokio::spawn(async move {
        while let Some(incoming) = listener.accept().await {
            let counter = counter.clone();
            tokio::spawn(async move {
                let Ok(connection) = incoming.await else { return };
                let Ok((mut send, mut recv)) = connection.accept_bi().await else { return };
                let mut room = [0u8; 16];
                if recv.read_exact(&mut room).await.is_err() {
                    return;
                }
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = send.write_all(&[1]).await;
                tokio::time::sleep(Duration::from_secs(30)).await;
                drop(connection);
            });
        }
    });
    Ok((endpoint, accepted))
}

#[tokio::test]
async fn a_removed_device_cannot_point_calls_at_another_endpoint() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2CallAlice").await?;
    let (node_c, _dir_c) = make_node("V2CallCarol").await?;
    let space_a = node_a.create_space_v2("Call Space").await?;
    let admin = space_a.author().context("no device")?;
    let call = space_a.create_call_room(&node_a, admin, "voice").await?;
    let space_c = node_c.join_space_v2(invite(&space_a).await?).await?;
    let device_c = space_c.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_c).await);
    admitted(&node_a, space_a.id(), device_c, &node_c).await?;
    let call_seen = wait_until_async(WAIT_MS, 200, || async { space_c.call_room(call.id).await.is_ok() }).await;
    assert!(call_seen);
    let call_c = space_c.call_room(call.id).await?;
    node_a.remove_device(space_a.id(), device_c).await?;
    assert!(members_are(&node_a, space_a.id(), &[admin]).await);

    let (evil, accepted) = accepting_endpoint().await?;
    let evil_id = evil.id().to_string();
    call_c.set_membership(device_c, evil_id.clone(), true).await?;
    call_c.call_log.start_sync(vec![iroh::EndpointAddr::new(identity(&node_a))]).await?;
    let blobs_a = node_a.blobs.as_ref().unwrap().clone();
    let listed = wait_until_async(WAIT_MS, 200, || {
        let blobs = blobs_a.clone();
        let evil_id = evil_id.clone();
        let call = call.clone();
        async move { call.list_active_members(blobs).await.map(|active| active.contains(&evil_id)).unwrap_or(false) }
    })
    .await;
    assert!(listed, "the removed device's call log entry never reached the admin");

    node_a.join_call(space_a.id(), call.id).await?;
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 0, "the admin must not dial an endpoint that isn't a member");

    node_a.leave_call().await;
    let me = identity(&node_a).to_string();
    let cleared = wait_until_async(10_000, 200, || {
        let blobs = blobs_a.clone();
        let me = me.clone();
        let call = call.clone();
        async move { call.list_active_members(blobs).await.map(|active| !active.contains(&me)).unwrap_or(false) }
    })
    .await;
    assert!(cleared, "leaving the call must clear the entry the join wrote");
    evil.close().await;
    Ok(())
}

#[tokio::test]
async fn crash_child() -> Result<()> {
    let Ok(dir) = std::env::var("V2_CRASH_DIR") else { return Ok(()) };
    let node = started(std::path::Path::new(&dir), "V2CrashNode").await?;
    match std::env::var("V2_CRASH_INVITE") {
        Ok(invite) => {
            node.join_space_v2(SpaceInvite::deserialize_invite(invite)?).await?;
        }
        Err(_) => {
            let space = node.create_space_v2("Crash Space").await?;
            node.persist_space(&space).await?;
        }
    }
    std::process::abort();
}

fn crashed_right_after(dir: &std::path::Path, invite: Option<String>) -> Result<()> {
    let mut child = std::process::Command::new(std::env::current_exe()?);
    child.args(["v2_spaces::crash_child", "--exact", "--nocapture"]).env("V2_CRASH_DIR", dir);
    if let Some(invite) = invite {
        child.env("V2_CRASH_INVITE", invite);
    }
    let status = child.status()?;
    anyhow::ensure!(!status.success(), "the child should have aborted");
    Ok(())
}

#[tokio::test]
async fn a_joiner_killed_right_after_joining_still_reaches_the_admin() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2CrashAlice").await?;
    let space_a = node_a.create_space_v2("Crash Space").await?;
    let space_id = space_a.id();
    let dir_b = tempfile::tempdir()?;
    crashed_right_after(dir_b.path(), Some(space_a.create_space_invite().await?.serialize_invite()?))?;
    let node_b = started(dir_b.path(), "V2CrashNode").await?;
    assert_eq!(node_b.load_spaces().await?.len(), 1, "the stored join loads");
    let device_b = node_b.space(space_id)?.author().context("no device")?;
    assert!(requested(&node_a, space_id, device_b).await, "the admin never saw the request of the device killed right after joining");
    node_b.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_admin_killed_right_after_creating_is_still_a_member() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    crashed_right_after(dir_a.path(), None)?;
    let node_a = started(dir_a.path(), "V2CrashNode").await?;
    let spaces = node_a.load_spaces().await?;
    assert_eq!(spaces.len(), 1);
    let admin = spaces[0].author().context("no device")?;
    let listed = spaces[0].list_members().await?;
    assert!(listed.iter().any(|m| m.author_id == admin.to_string()), "the admin is missing from its own member list after the kill");
    drop(spaces);
    node_a.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_burst_of_relay_records_does_not_stall_the_admin() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2RelayBurstAlice").await?;
    let (node_b, _dir_b) = make_node("V2RelayBurstBob").await?;
    let space_a = node_a.create_space_v2("Relay Burst Space").await?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);

    let docs_b = node_b.docs.as_ref().unwrap();
    let mut last = None;
    for i in 0..1500 {
        let author = tokio::time::timeout(Duration::from_secs(20), docs_b.author_create()).await.context("the pending device's docs stopped answering")??;
        let fake = blabber_core::space::Member {
            author_id: author.to_string(),
            endpoint_id: iroh::SecretKey::generate().public().to_string(),
            display_name: format!("relay {i}"),
            joined_at: 0,
            is_relay: true,
        };
        let write = space_b.members.set_bytes(author, format!("relay/{author}"), postcard::to_allocvec(&fake)?);
        tokio::time::timeout(Duration::from_secs(20), write).await.context("the pending device's docs stopped answering")??;
        last = Some(author);
    }
    let last = last.context("nothing written")?;
    let landed = read_within(Duration::from_millis(WAIT_MS), || space_a.members.get_exact(last, format!("relay/{last}").into_bytes(), false)).await;
    assert!(landed, "the relay records never reached the admin, or its docs stopped answering");
    tokio::time::sleep(Duration::from_secs(10)).await;
    let probe = async {
        let doc = node_a.docs.as_ref().unwrap().create().await?;
        let author = node_a.docs.as_ref().unwrap().author_create().await?;
        doc.set_bytes(author, "probe", "ok").await?;
        anyhow::Ok(())
    };
    tokio::time::timeout(Duration::from_secs(20), probe).await.context("the admin's docs stopped answering after the relay records")??;
    Ok(())
}

#[tokio::test]
async fn a_removed_device_is_dropped_from_a_running_call() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2EvictAlice").await?;
    let (node_c, _dir_c) = make_node("V2EvictCarol").await?;
    let space_a = node_a.create_space_v2("Evict Space").await?;
    let admin = space_a.author().context("no device")?;
    let call = space_a.create_call_room(&node_a, admin, "voice").await?;
    let space_c = node_c.join_space_v2(invite(&space_a).await?).await?;
    let device_c = space_c.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_c).await);
    admitted(&node_a, space_a.id(), device_c, &node_c).await?;
    assert!(members_are(&node_c, space_a.id(), &[admin, device_c]).await);
    assert!(wait_until_async(WAIT_MS, 200, || async { space_c.call_room(call.id).await.is_ok() }).await);

    node_a.join_call(space_a.id(), call.id).await?;
    node_c.join_call(space_a.id(), call.id).await?;
    let id_a = identity(&node_a).to_string();
    let id_c = identity(&node_c).to_string();
    let connected = wait_until_async(WAIT_MS, 200, || {
        let rooms = node_a.active_call_rooms.clone();
        let id_c = id_c.clone();
        async move { rooms.lock().unwrap().get(&call.id).is_some_and(|ch| ch.connection_for(&id_c).is_some()) }
    })
    .await;
    assert!(connected, "C never connected to A's call");

    node_a.remove_device(space_a.id(), device_c).await?;
    assert!(members_are(&node_a, space_a.id(), &[admin]).await);

    let dropped = wait_until_async(15_000, 200, || {
        let rooms = node_a.active_call_rooms.clone();
        let id_c = id_c.clone();
        async move { !rooms.lock().unwrap().get(&call.id).is_some_and(|ch| ch.connection_for(&id_c).is_some()) }
    })
    .await;
    assert!(dropped, "the removed device is still in the admin's running call 15 s after removal");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let back = node_a.active_call_rooms.lock().unwrap().get(&call.id).is_some_and(|ch| ch.connection_for(&id_c).is_some());
    assert!(!back, "the removed device got back into the call");
    let c_still = node_c.active_call_rooms.lock().unwrap().get(&call.id).is_some_and(|ch| ch.connection_for(&id_a).is_some());
    assert!(!c_still, "the removed device still has a connection to the admin");
    Ok(())
}

#[tokio::test]
async fn members_in_a_call_stay_connected_while_the_reconciler_runs() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2StayAlice").await?;
    let (node_c, _dir_c) = make_node("V2StayCarol").await?;
    let space_a = node_a.create_space_v2("Stay Space").await?;
    let admin = space_a.author().context("no device")?;
    let call = space_a.create_call_room(&node_a, admin, "voice").await?;
    let space_c = node_c.join_space_v2(invite(&space_a).await?).await?;
    let device_c = space_c.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_c).await);
    admitted(&node_a, space_a.id(), device_c, &node_c).await?;
    assert!(members_are(&node_c, space_a.id(), &[admin, device_c]).await);
    assert!(members_are(&node_a, space_a.id(), &[admin, device_c]).await);
    assert!(wait_until_async(WAIT_MS, 200, || async { space_c.call_room(call.id).await.is_ok() }).await);

    node_a.join_call(space_a.id(), call.id).await?;
    node_c.join_call(space_a.id(), call.id).await?;
    let id_a = identity(&node_a).to_string();
    let id_c = identity(&node_c).to_string();
    let both = || {
        let rooms_a = node_a.active_call_rooms.clone();
        let rooms_c = node_c.active_call_rooms.clone();
        let (id_a, id_c) = (id_a.clone(), id_c.clone());
        async move {
            rooms_a.lock().unwrap().get(&call.id).is_some_and(|ch| ch.connection_for(&id_c).is_some())
                && rooms_c.lock().unwrap().get(&call.id).is_some_and(|ch| ch.connection_for(&id_a).is_some())
        }
    };
    assert!(wait_until_async(WAIT_MS, 200, both).await, "the two members never connected");

    let mut events_a = node_a.subscribe_events();
    let mut events_c = node_c.subscribe_events();
    tokio::time::sleep(Duration::from_secs(8)).await;
    for events in [&mut events_a, &mut events_c] {
        while let Ok(event) = events.try_recv() {
            if let AppEvent::CallParticipantLeft { room_id, endpoint_id, .. } = event {
                assert!(room_id != call.id, "{endpoint_id} was dropped from a call between members");
            }
        }
    }
    assert!(both().await, "a member lost its call connection while the reconciler ran");
    Ok(())
}

#[tokio::test]
async fn a_relay_record_is_never_listed_in_a_v2_space() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2RelayListAlice").await?;
    let (node_b, _dir_b) = make_node("V2RelayListBob").await?;
    let space_a = node_a.create_space_v2("Relay List Space").await?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let device_b = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_b).await);
    let fake = blabber_core::space::Member {
        author_id: device_b.to_string(),
        endpoint_id: iroh::SecretKey::generate().public().to_string(),
        display_name: "fake relay".to_string(),
        joined_at: 0,
        is_relay: true,
    };
    let bytes = postcard::to_allocvec(&fake)?;
    node_a.blobs.as_ref().unwrap().blobs().add_bytes(bytes.clone()).await?;
    space_b.members.set_bytes(device_b, format!("relay/{device_b}"), bytes).await?;
    let synced = wait_until_async(WAIT_MS, 200, || async {
        space_a.members.get_exact(device_b, format!("relay/{device_b}"), false).await.ok().flatten().is_some()
    })
    .await;
    assert!(synced, "the relay record never reached the admin");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let listed = space_a.list_members().await?;
    assert!(!listed.iter().any(|m| m.is_relay), "a v2 space must not list relay records: {listed:?}");
    Ok(())
}

#[tokio::test]
async fn the_reconciler_never_dials_a_non_member() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2ReconAlice").await?;
    let (node_c, _dir_c) = make_node("V2ReconCarol").await?;
    let space_a = node_a.create_space_v2("Recon Space").await?;
    let admin = space_a.author().context("no device")?;
    let call = space_a.create_call_room(&node_a, admin, "voice").await?;
    let space_c = node_c.join_space_v2(invite(&space_a).await?).await?;
    let device_c = space_c.author().context("no device")?;
    assert!(requested(&node_a, space_a.id(), device_c).await);
    admitted(&node_a, space_a.id(), device_c, &node_c).await?;
    assert!(wait_until_async(WAIT_MS, 200, || async { space_c.call_room(call.id).await.is_ok() }).await);
    let call_c = space_c.call_room(call.id).await?;
    node_a.remove_device(space_a.id(), device_c).await?;
    assert!(members_are(&node_a, space_a.id(), &[admin]).await);

    node_a.join_call(space_a.id(), call.id).await?;
    let me = identity(&node_a).to_string();
    let secret = loop {
        let secret = iroh::SecretKey::generate();
        if secret.public().to_string() > me {
            break secret;
        }
    };
    let evil = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .secret_key(secret)
        .alpns(vec![blabber_core::channel::CALL_ROOM_ALPN.to_vec()])
        .bind()
        .await?;
    let _ = tokio::time::timeout(Duration::from_secs(20), evil.online()).await;
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = accepted.clone();
    let listener = evil.clone();
    tokio::spawn(async move {
        while let Some(incoming) = listener.accept().await {
            let counter = counter.clone();
            tokio::spawn(async move {
                let Ok(connection) = incoming.await else { return };
                let Ok((mut send, mut recv)) = connection.accept_bi().await else { return };
                let mut room = [0u8; 16];
                if recv.read_exact(&mut room).await.is_err() {
                    return;
                }
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = send.write_all(&[1]).await;
                tokio::time::sleep(Duration::from_secs(30)).await;
                drop(connection);
            });
        }
    });
    let evil_id = evil.id().to_string();
    call_c.set_membership(device_c, evil_id.clone(), true).await?;
    call_c.call_log.start_sync(vec![iroh::EndpointAddr::new(identity(&node_a))]).await?;
    let blobs_a = node_a.blobs.as_ref().unwrap().clone();
    let listed = wait_until_async(WAIT_MS, 200, || {
        let blobs = blobs_a.clone();
        let evil_id = evil_id.clone();
        let call = call.clone();
        async move { call.list_active_members(blobs).await.map(|active| active.contains(&evil_id)).unwrap_or(false) }
    })
    .await;
    assert!(listed, "the removed device's call log entry never reached the admin");
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 0, "the reconciler dialed an endpoint that isn't a member");
    node_a.leave_call().await;
    evil.close().await;
    Ok(())
}

#[derive(Debug, Clone)]
struct CountDocsDials(Arc<AtomicUsize>);

impl ProtocolHandler for CountDocsDials {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(1)).await;
        connection.close(0u32.into(), b"no");
        Ok(())
    }
}

#[tokio::test]
async fn a_gossip_neighbour_that_is_no_member_gets_no_catch_up() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2CatchUpAlice").await?;
    let space_a = node_a.create_space_v2("Catch Up Space").await?;
    let admin = space_a.author().context("no device")?;
    for name in ["one", "two", "three"] {
        space_a.create_room(&node_a, admin, name).await?;
    }
    space_a.create_call_room(&node_a, admin, "voice").await?;
    space_a.members.start_sync(vec![]).await?;
    let topic = TopicId::from_bytes(*space_a.members.id().as_bytes());
    let admin_id = identity(&node_a);

    let dials = Arc::new(AtomicUsize::new(0));
    let ep = iroh::Endpoint::builder(presets::N0).secret_key(iroh::SecretKey::generate()).bind().await?;
    let gossip = Gossip::builder().spawn(ep.clone());
    let router = Router::builder(ep.clone())
        .accept(GOSSIP_ALPN, gossip.clone())
        .accept(iroh_docs::ALPN, CountDocsDials(dials.clone()))
        .spawn();
    assert!(wait_until_async(30_000, 200, || async { ep.home_relay_status().get().iter().any(|s| s.is_connected()) }).await);
    let _topic = tokio::time::timeout(Duration::from_secs(30), gossip.subscribe_and_join(topic, vec![admin_id]))
        .await
        .context("never became a gossip neighbour of the admin")??;

    tokio::time::sleep(Duration::from_secs(15)).await;
    let n = dials.load(Ordering::SeqCst);
    router.shutdown().await.ok();
    assert!(n <= 2, "a non-member gossip neighbour made the admin open {n} docs syncs with it");
    Ok(())
}

async fn own_group_entries(space: &Space, device: AuthorId) -> Result<usize> {
    Ok(space.members.get_many(Query::author(device).key_prefix("fsm/")).await?.count().await)
}

#[tokio::test]
async fn the_admin_sends_a_key_update_after_every_admission_and_members_keep_reading() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2RotateAlice").await?;
    let (node_b, _dir_b) = make_node("V2RotateBob").await?;
    let (node_c, _dir_c) = make_node("V2RotateCarol").await?;
    let space_a = node_a.create_space_v2("Rotate Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let room_a = space_a.create_room(&node_a, admin, "chat").await?;
    let mut rooms = Vec::new();
    let mut devices = vec![admin];
    for node in [&node_b, &node_c] {
        let space = node.join_space_v2(invite(&space_a).await?).await?;
        let device = space.author().context("no device")?;
        devices.push(device);
        assert!(requested(&node_a, space_id, device).await);
        let before = own_group_entries(&space_a, admin).await?;
        admitted(&node_a, space_id, device, node).await?;
        let added = own_group_entries(&space_a, admin).await? - before;
        assert_eq!(added, 3, "an admission must publish the add, the grants and a key update");
        assert!(has_room(&space, room_a.id).await, "the admitted device never got the room");
        rooms.push(space.room(room_a.id).await?);
    }
    for node in [&node_a, &node_b, &node_c] {
        assert!(members_are(node, space_id, &devices).await, "a device never saw every member");
    }
    node_a.send_message(space_id, room_a.id, "admin after the updates").await?;
    node_b.send_message(space_id, room_a.id, "bob after the updates").await?;
    node_c.send_message(space_id, room_a.id, "carol after the updates").await?;
    for (index, room) in rooms.iter().chain([&room_a]).enumerate() {
        for text in ["admin after the updates", "bob after the updates", "carol after the updates"] {
            assert!(has_text(room, text).await, "{text} never arrived on device {index}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_hands_over_leaves_and_the_successor_runs_the_space() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2HandAlice").await?;
    let (node_b, _dir_b) = make_node("V2HandBob").await?;
    let (node_c, _dir_c) = make_node("V2HandCarol").await?;
    let (node_d, _dir_d) = make_node("V2HandDave").await?;
    let space_a = node_a.create_space_v2("Handover Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let room_a = space_a.create_room(&node_a, admin, "chat").await?;
    let mut spaces = Vec::new();
    let mut devices = vec![admin];
    for node in [&node_b, &node_c] {
        let space = node.join_space_v2(invite(&space_a).await?).await?;
        let device = space.author().context("no device")?;
        devices.push(device);
        assert!(requested(&node_a, space_id, device).await);
        admitted(&node_a, space_id, device, node).await?;
        assert!(has_room(&space, room_a.id).await);
        spaces.push(space);
    }
    let (space_b, space_c) = (spaces.remove(0), spaces.remove(0));
    let bob = devices[1];
    for node in [&node_a, &node_b, &node_c] {
        assert!(members_are(node, space_id, &devices).await, "a device never saw every member");
    }
    assert!(node_a.leave_space(space_id).await.is_err(), "the admin left without handing over");
    assert!(node_b.make_admin(space_id, devices[2], false).await.is_err(), "a member handed over the admin role");

    node_a.make_admin(space_id, bob, true).await?;
    assert_eq!(space_a.group_admin(), Some(bob));
    assert!(wait_until_async(WAIT_MS, 200, || async { space_c.group_admin() == Some(bob) }).await, "carol never followed the handover");
    assert_eq!(space_b.group_admin(), Some(bob));
    assert!(node_a.admit(space_id, devices[2], identity(&node_c)).await.is_err(), "the old admin still admits");
    node_a.leave_space(space_id).await?;
    assert!(members_are(&node_b, space_id, &devices[1..]).await, "the new admin never removed the old admin's device");

    let space_d = node_d.join_space_v2(invite(&space_b).await?).await?;
    let dave = space_d.author().context("no device")?;
    assert!(requested(&node_b, space_id, dave).await, "the new admin never saw the join request");
    admitted(&node_b, space_id, dave, &node_d).await?;
    let room_b = space_b.create_room(&node_b, bob, "after").await?;
    assert!(has_room(&space_d, room_a.id).await && has_room(&space_d, room_b.id).await, "the newcomer never got the rooms");
    assert!(has_room(&space_c, room_b.id).await, "carol never got the new admin's room");
    node_d.send_message(space_id, room_b.id, "dave under the new admin").await?;
    node_c.send_message(space_id, room_a.id, "carol under the new admin").await?;
    assert!(has_text(&space_c.room(room_b.id).await?, "dave under the new admin").await);
    assert!(has_text(&space_b.room(room_b.id).await?, "dave under the new admin").await);
    assert!(has_text(&space_d.room(room_a.id).await?, "carol under the new admin").await);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handover_to_an_offline_successor_completes_after_restarts_and_only_then_lets_the_old_admin_leave() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "V2HandRestartAlice").await?;
    let node_b = started(dir_b.path(), "V2HandRestartBob").await?;
    let space_a = node_a.create_space_v2("Handover Restart").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let room_a = space_a.create_room(&node_a, admin, "chat").await?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    node_b.persist_space(&space_b).await?;
    let bob = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_id, bob).await);
    admitted(&node_a, space_id, bob, &node_b).await?;
    assert!(has_room(&space_b, room_a.id).await);
    assert!(members_are(&node_a, space_id, &[admin, bob]).await && members_are(&node_b, space_id, &[admin, bob]).await);
    node_b.shutdown().await?;

    node_a.make_admin(space_id, bob, false).await?;
    assert_eq!(space_a.group_admin(), Some(bob));
    assert!(node_a.leave_space(space_id).await.is_err(), "the old admin left before the successor confirmed");
    node_a.shutdown().await?;

    let node_a = started(dir_a.path(), "V2HandRestartAlice").await?;
    node_a.load_spaces().await?;
    let node_b = started(dir_b.path(), "V2HandRestartBob").await?;
    node_b.load_spaces().await?;
    node_b.resync().await;
    assert!(node_a.snapshot().await.broken.is_empty() && node_b.snapshot().await.broken.is_empty(), "a space broke on restart after the handover");
    let space_a = node_a.space(space_id)?;
    let space_b = node_b.space(space_id)?;
    assert!(wait_until_async(4 * WAIT_MS, 200, || async { space_b.group_admin() == Some(bob) }).await, "the successor never took over");
    assert_eq!(space_a.group_admin(), Some(bob));
    let room_b = space_b.create_room(&node_b, bob, "after").await?;
    assert!(has_room(&space_a, room_b.id).await, "the old admin never got the new admin's room");
    node_b.send_message(space_id, room_b.id, "the new admin after restarts").await?;
    assert!(has_text(&space_a.room(room_b.id).await?, "the new admin after restarts").await);
    node_a.leave_space(space_id).await?;
    assert!(members_are(&node_b, space_id, &[bob]).await, "the new admin never swept the old admin's device");
    drop((space_a, space_b));
    node_a.shutdown().await?;
    node_b.shutdown().await?;
    let state = dir_b.path().join("spaces").join("V2HandRestartBob").join(space_id.to_string()).join("fs").join("group.bin");
    std::fs::remove_file(&state)?;
    let node_b = started(dir_b.path(), "V2HandRestartBob").await?;
    node_b.load_spaces().await?;
    let broken = node_b.snapshot().await.broken;
    assert_eq!(broken.len(), 1);
    assert!(broken[0].admin, "the stored invite still names the old admin after the handover");
    node_b.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handover_announces_the_new_admin_and_takes_the_admin_rights_from_the_old_one() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2HandEventsAlice").await?;
    let (node_b, _dir_b) = make_node("V2HandEventsBob").await?;
    let space_a = node_a.create_space_v2("Handover Events").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let bob = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_id, bob).await);
    admitted(&node_a, space_id, bob, &node_b).await?;
    let vault = space_a.create_archive_room(&node_a, admin, "vault", 1, vec![admin]).await?.context("the admin is a shareholder")?;
    let room = space_a.create_room(&node_a, admin, "general").await?;
    assert!(has_room(&space_b, room.id).await);
    let ids = |rooms: Vec<blabber_core::space::RoomInfo>| rooms.into_iter().map(|info| info.id).collect::<Vec<_>>();
    assert_eq!(ids(node_a.archive_rooms(space_id).await?), vec![vault.id]);
    assert!(node_b.archive_rooms(space_id).await?.is_empty(), "a member lists no archive rooms");

    let mut events_a = node_a.subscribe_events();
    let mut events_b = node_b.subscribe_events();
    node_a.make_admin(space_id, bob, true).await?;
    let bob_name = bob.to_string();
    let admin_name = admin.to_string();
    let (mut announced, mut reload) = (false, false);
    let successor = tokio::time::timeout(Duration::from_millis(WAIT_MS), async {
        while !(announced && reload) {
            match events_b.recv().await {
                Ok(AppEvent::SpaceAdded { space_id: id, admin: Some(new), device: Some(device), .. }) if id == space_id && new == bob_name && device == bob_name => announced = true,
                Ok(AppEvent::ArchiveRoomsChanged { space_id: id }) if id == space_id => reload = true,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    });
    let mut demoted = false;
    let former = tokio::time::timeout(Duration::from_millis(WAIT_MS), async {
        while !demoted {
            match events_a.recv().await {
                Ok(AppEvent::SpaceAdded { space_id: id, admin: Some(new), device: Some(device), .. }) if id == space_id && new == bob_name && device == admin_name => demoted = true,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    });
    let _ = tokio::join!(successor, former);
    assert!(announced, "the successor never got SpaceAdded naming it as the admin");
    assert!(reload, "the successor never got ArchiveRoomsChanged");
    assert!(demoted, "the old admin never got SpaceAdded naming the successor as the admin and itself as the device");
    assert!(wait_until_async(WAIT_MS, 200, || async { node_b.archive_rooms(space_id).await.map(|rooms| ids(rooms) == vec![vault.id]).unwrap_or(false) }).await, "the successor never listed the archive room");

    let names = || async { space_a.rooms.lock().await.iter().map(|room| room.name.clone()).collect::<Vec<_>>() };
    let pointers = || async { anyhow::Ok(space_a.info.get_many(Query::key_prefix("room-relay/")).await?.count().await) };
    let rooms_before = names().await;
    let pointers_before = pointers().await?;
    let created = space_a.create_room(&node_a, admin, "after").await;
    assert!(created.is_err(), "the old admin still creates rooms");
    assert_eq!(names().await, rooms_before, "a refused room must not stay behind: {:?}", created.err());
    assert_eq!(pointers().await?, pointers_before, "a refused room must be refused before its relay pointer is written");
    assert!(node_a.archive_rooms(space_id).await?.is_empty(), "the old admin still lists archive rooms");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_invite_naming_the_old_admin_is_rewritten_after_the_next_open() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "V2StaleInviteAlice").await?;
    let node_b = started(dir_b.path(), "V2StaleInviteBob").await?;
    let space_a = node_a.create_space_v2("Stale Invite").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    node_b.persist_space(&space_b).await?;
    let bob = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_id, bob).await);
    admitted(&node_a, space_id, bob, &node_b).await?;
    let stored = node_b.storage()?.invite_path(space_id);
    let old = std::fs::read(&stored)?;

    node_a.make_admin(space_id, bob, true).await?;
    assert!(common::wait_until(WAIT_MS, 200, || std::fs::read(&stored).is_ok_and(|now| now != old)).await, "the stored invite was never rewritten");
    drop((space_a, space_b));
    node_a.shutdown().await?;
    node_b.shutdown().await?;

    std::fs::write(&stored, &old)?;
    let copy = tempfile::tempdir()?;
    copy_dir(dir_b.path(), copy.path())?;
    let copied_state = copy.path().join("spaces").join("V2StaleInviteBob").join(space_id.to_string()).join("fs").join("group.bin");
    std::fs::remove_file(&copied_state)?;
    let node_copy = started(copy.path(), "V2StaleInviteBob").await?;
    node_copy.load_spaces().await?;
    let broken = node_copy.snapshot().await.broken;
    assert_eq!(broken.len(), 1);
    assert!(!broken[0].admin, "the old stored invite must name the old admin");
    node_copy.shutdown().await?;
    drop(copy);

    let node_b = started(dir_b.path(), "V2StaleInviteBob").await?;
    node_b.load_spaces().await?;
    assert!(node_b.snapshot().await.broken.is_empty(), "an invite naming the old admin must still open");
    assert!(common::wait_until(WAIT_MS, 200, || std::fs::read(&stored).is_ok_and(|now| now != old)).await, "the stale invite was never rewritten after the open");
    node_b.shutdown().await?;

    let state = dir_b.path().join("spaces").join("V2StaleInviteBob").join(space_id.to_string()).join("fs").join("group.bin");
    std::fs::remove_file(&state)?;
    let node_b = started(dir_b.path(), "V2StaleInviteBob").await?;
    node_b.load_spaces().await?;
    let broken = node_b.snapshot().await.broken;
    assert_eq!(broken.len(), 1);
    assert!(broken[0].admin, "the rewritten invite must name the new admin");
    node_b.shutdown().await?;
    Ok(())
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

struct BrokenMember {
    node_a: Node,
    node_b: Node,
    admin: AuthorId,
    bob: AuthorId,
    space_id: Uuid,
    room: Uuid,
    members: iroh_docs::NamespaceId,
    dir_b: tempfile::TempDir,
    _dir_a: tempfile::TempDir,
}

async fn broken_member(name: &str) -> Result<BrokenMember> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let bob_name = format!("{name}Bob");
    let node_a = started(dir_a.path(), &format!("{name}Alice")).await?;
    let node_b = started(dir_b.path(), &bob_name).await?;
    let space_a = node_a.create_space_v2(format!("{name} Space")).await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let room = space_a.create_room(&node_a, admin, "general").await?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    node_b.persist_space(&space_b).await?;
    let bob = space_b.author().context("no device")?;
    let members = space_b.members.id();
    assert!(requested(&node_a, space_id, bob).await);
    admitted(&node_a, space_id, bob, &node_b).await?;
    assert!(has_room(&space_b, room.id).await);
    assert!(members_are(&node_a, space_id, &[admin, bob]).await);
    room.send_message(admin, "unread on bob").await?;
    assert!(has_text(&space_b.room(room.id).await?, "unread on bob").await);
    assert!(wait_until_async(WAIT_MS, 200, || async { node_b.snapshot().await.unread.contains(&room.id) }).await, "the room never turned unread on bob");

    drop(space_b);
    node_b.shutdown().await?;
    let state = dir_b.path().join("spaces").join(&bob_name).join(space_id.to_string()).join("fs").join("group.bin");
    std::fs::remove_file(&state)?;
    let node_b = started(dir_b.path(), &bob_name).await?;
    node_b.load_spaces().await?;
    let broken = node_b.snapshot().await.broken;
    anyhow::ensure!(broken.iter().map(|b| b.id).collect::<Vec<_>>() == vec![space_id], "the space is not listed as broken");
    anyhow::ensure!(!broken[0].admin, "a member's broken space is marked as the admin's");
    Ok(BrokenMember { node_a, node_b, admin, bob, space_id, room: room.id, members, dir_b, _dir_a: dir_a })
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_broken_space_drops_its_unread_rooms() -> Result<()> {
    let broken = broken_member("V2BrokenUnread").await?;
    let node_b = &broken.node_b;
    assert!(node_b.snapshot().await.unread.contains(&broken.room), "the unread state of a broken space is kept until it is removed");
    node_b.remove_broken_space(broken.space_id).await?;
    assert!(!node_b.snapshot().await.unread.contains(&broken.room), "removing the broken space must drop its unread rooms");
    broken.node_b.shutdown().await?;
    let node_b = started(broken.dir_b.path(), "V2BrokenUnreadBob").await?;
    assert!(!node_b.snapshot().await.unread.contains(&broken.room), "the dropped unread state came back after a restart");
    node_b.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn removing_a_members_broken_space_gets_its_old_device_swept_by_the_admin() -> Result<()> {
    let broken = broken_member("V2BrokenSweep").await?;
    broken.node_b.remove_broken_space(broken.space_id).await?;
    let docs = broken.node_b.docs.as_ref().context("no docs")?;
    let doc = docs.open(broken.members).await?.context("members doc gone")?;
    let record = doc.get_exact(broken.bob, format!("join/{}", broken.bob), true).await?.context("no join record")?;
    assert_eq!(record.content_len(), 0, "the removal did not withdraw the join request");
    assert!(members_are(&broken.node_a, broken.space_id, &[broken.admin]).await, "the admin never swept the removed device");
    Ok(())
}

async fn name_of(node: &Node, space_id: Uuid, device: AuthorId) -> Option<String> {
    let device = device.to_string();
    node.members(space_id).await.ok()?.into_iter().find(|m| m.member.author_id == device).map(|m| m.member.display_name)
}

#[tokio::test]
async fn a_member_renaming_itself_in_its_join_record_is_shown_under_the_new_name() -> Result<()> {
    let (node_a, _dir_a) = make_node("V2RenameAlice").await?;
    let (node_b, _dir_b) = make_node("V2RenameBob").await?;
    let space_a = node_a.create_space_v2("Rename Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let space_b = node_b.join_space_v2(invite(&space_a).await?).await?;
    let bob = space_b.author().context("no device")?;
    assert!(requested(&node_a, space_id, bob).await);
    admitted(&node_a, space_id, bob, &node_b).await?;
    assert!(members_are(&node_a, space_id, &[admin, bob]).await);

    let mut events_a = node_a.subscribe_events();
    let secret = node_b.endpoint.as_ref().context("no endpoint")?.secret_key().clone();
    let record = forged_join_record(space_id, bob, &secret, "Bobby")?;
    space_b.members.set_bytes(bob, format!("join/{bob}"), record).await?;
    assert!(wait_until_async(WAIT_MS, 200, || async { name_of(&node_a, space_id, bob).await.as_deref() == Some("Bobby") }).await, "the admin never showed the new name");
    assert!(wait_until_async(WAIT_MS, 200, || async { name_of(&node_b, space_id, bob).await.as_deref() == Some("Bobby") }).await, "the member never showed its own new name");
    let bob_name = bob.to_string();
    let changed = tokio::time::timeout(Duration::from_millis(WAIT_MS), async {
        loop {
            match events_a.recv().await {
                Ok(AppEvent::MemberChanged { space_id: id, member }) if id == space_id && member.member.author_id == bob_name && member.member.display_name == "Bobby" => return true,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(changed, "the admin never sent MemberChanged with the new name");
    assert!(members_are(&node_a, space_id, &[admin, bob]).await, "a renamed member must stay listed");
    Ok(())
}
