use std::time::Duration;

use anyhow::{Context, Result};
use blabber_core::events::{AppEvent, ArchiveStatus, ArchiveView};
use blabber_core::node::Node;
use blabber_core::space::Space;
use iroh_docs::api::Doc;
use iroh_docs::store::Query;
use iroh_docs::AuthorId;
use n0_future::StreamExt;
use tokio::sync::broadcast::{self, error::TryRecvError};
use uuid::Uuid;

use crate::common;
use blabber_core::room::Room;
use common::{admitted, has_room, has_text, invite, make_node, message_text, requested, started, wait_until_async, WAIT_MS};

async fn joined(admin: &Node, admin_space: &Space, node: &Node) -> Result<(Space, AuthorId)> {
    let space = node.join_space_v2(invite(admin_space).await?).await?;
    let device = space.author().context("no device")?;
    anyhow::ensure!(requested(admin, admin_space.id(), device).await, "the admin never saw the join request");
    admitted(admin, admin_space.id(), device, node).await?;
    Ok((space, device))
}

async fn view_of(node: &Node, space_id: Uuid, room_id: Uuid) -> Option<ArchiveView> {
    node.snapshot().await.spaces.into_iter().find(|space| space.id == space_id)?.archives.remove(&room_id)
}

async fn fingerprint_when_unlocked(node: &Node, space_id: Uuid, room_id: Uuid, wait_ms: u64) -> Option<String> {
    let unlocked = wait_until_async(wait_ms, 500, || async {
        view_of(node, space_id, room_id).await.is_some_and(|view| view.status == ArchiveStatus::Unlocked)
    })
    .await;
    if !unlocked {
        return None;
    }
    view_of(node, space_id, room_id).await?.fingerprint
}

async fn archive_story(events: &mut broadcast::Receiver<AppEvent>, room: Uuid) -> Result<(Vec<&'static str>, Option<String>)> {
    let mut story = Vec::new();
    let finished = tokio::time::timeout(Duration::from_millis(2 * WAIT_MS), async {
        loop {
            match events.recv().await? {
                AppEvent::ArchiveChanged { room_id, archive, .. } if room_id == room => match archive.status {
                    ArchiveStatus::SettingUp => story.push("setting_up"),
                    ArchiveStatus::Locked => story.push("locked"),
                    ArchiveStatus::Unlocking { .. } => story.push("unlocking"),
                    ArchiveStatus::Failed => {
                        story.push("failed");
                        return Ok::<_, anyhow::Error>(None);
                    }
                    ArchiveStatus::Unlocked => {
                        story.push("unlocked");
                        return Ok(archive.fingerprint);
                    }
                },
                AppEvent::NewRoom { room_id, .. } if room_id == room => story.push("new_room"),
                _ => {}
            }
        }
    })
    .await;
    let fingerprint = finished.with_context(|| format!("the archive never finished its setup: {story:?}"))??;
    Ok((story, fingerprint))
}

fn mentions(event: &AppEvent, room: Uuid) -> bool {
    match event {
        AppEvent::NewMessage { room_id, .. }
        | AppEvent::RoomUnreadChanged { room_id, .. }
        | AppEvent::NewRoom { room_id, .. }
        | AppEvent::ArchiveChanged { room_id, .. }
        | AppEvent::RoomRemoved { room_id, .. } => *room_id == room,
        _ => false,
    }
}

fn heard_of(events: &mut broadcast::Receiver<AppEvent>, room: Uuid) -> bool {
    loop {
        match events.try_recv() {
            Ok(event) if mentions(&event, room) => return true,
            Err(TryRecvError::Lagged(_)) => return true,
            Ok(_) => {}
            Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => return false,
        }
    }
}

async fn entries_of(doc: &Doc, author: AuthorId, prefix: &str) -> Result<usize> {
    let mut entries = std::pin::pin!(doc.get_many(Query::author(author).key_prefix(prefix)).await?);
    let mut count = 0;
    while let Some(entry) = entries.next().await {
        entry?;
        count += 1;
    }
    Ok(count)
}

async fn all_entries(doc: &Doc) -> Result<usize> {
    let mut entries = std::pin::pin!(doc.get_many(Query::all()).await?);
    let mut count = 0;
    while let Some(entry) = entries.next().await {
        entry?;
        count += 1;
    }
    Ok(count)
}

async fn lists_nothing(node: &Node, space: &Space, room: Uuid, events: &mut broadcast::Receiver<AppEvent>) -> Result<()> {
    anyhow::ensure!(!heard_of(events, room), "a device outside the shareholders got an event for the archive room");
    anyhow::ensure!(space.room(room).await.is_err(), "a device outside the shareholders lists the archive room");
    let snapshot = node.snapshot().await;
    let listed = snapshot.spaces.iter().find(|s| s.id == space.id()).context("space missing from the snapshot")?;
    anyhow::ensure!(
        !listed.rooms.iter().any(|r| r.id == room) && !listed.archives.contains_key(&room),
        "the snapshot of a device outside the shareholders lists the archive room"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_shareholders_get_an_archive_room() -> Result<()> {
    let (node_a, _dir_a) = make_node("ArchAlice").await?;
    let (node_b, _dir_b) = make_node("ArchBob").await?;
    let (node_c, _dir_c) = make_node("ArchCarol").await?;
    let (node_d, _dir_d) = make_node("ArchDave").await?;
    let space_a = node_a.create_space_v2("Archive Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let general = space_a.create_room(&node_a, admin, "general").await?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    let (space_d, _dave) = joined(&node_a, &space_a, &node_d).await?;
    for space in [&space_b, &space_c, &space_d] {
        assert!(has_room(space, general.id).await, "a member never got the ordinary room");
    }

    let mut events: Vec<_> = [&node_a, &node_b, &node_c].iter().map(|node| node.subscribe_events()).collect();
    let mut events_d = node_d.subscribe_events();
    let created = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob, carol]).await?.context("the admin is a shareholder")?;
    let room = created.id;

    let mut fingerprints = Vec::new();
    for events in &mut events {
        let (story, fingerprint) = archive_story(events, room).await?;
        assert_eq!(story.first().copied(), Some("setting_up"), "ArchiveChanged comes before NewRoom: {story:?}");
        assert_eq!(story.iter().position(|step| *step == "new_room"), Some(1), "NewRoom follows the first status: {story:?}");
        assert_eq!(story.last().copied(), Some("unlocked"));
        fingerprints.push(fingerprint.context("an unlocked archive has a fingerprint")?);
    }
    assert!(fingerprints.iter().all(|fingerprint| *fingerprint == fingerprints[0]), "the shareholders disagree on Y: {fingerprints:?}");

    space_b.room(general.id).await?.send_message(bob, "after the verdict").await?;
    assert!(has_text(&space_d.room(general.id).await?, "after the verdict").await, "the barrier text never reached the outsider");
    lists_nothing(&node_d, &space_d, room, &mut events_d).await?;
    assert!(view_of(&node_a, space_id, room).await.is_some_and(|view| view.available == 3 && view.reopenable && view.k == 2));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_outside_the_shareholders_lists_nothing() -> Result<()> {
    let (node_a, _dir_a) = make_node("ArchOutAlice").await?;
    let (node_b, _dir_b) = make_node("ArchOutBob").await?;
    let (node_c, _dir_c) = make_node("ArchOutCarol").await?;
    let space_a = node_a.create_space_v2("Outside Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let general = space_a.create_room(&node_a, admin, "general").await?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    assert!(has_room(&space_b, general.id).await && has_room(&space_c, general.id).await);

    let mut events_a = node_a.subscribe_events();
    let created = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![bob, carol]).await?;
    assert!(created.is_none(), "an admin outside the shareholders gets no room back");
    let granted = wait_until_async(WAIT_MS, 200, || async { space_b.rooms.lock().await.iter().any(|r| r.name == "vault") }).await;
    assert!(granted, "the shareholder never got the archive room");
    let room = space_b.rooms.lock().await.iter().find(|r| r.name == "vault").context("vault")?.id;
    let fingerprint_b = fingerprint_when_unlocked(&node_b, space_id, room, 2 * WAIT_MS).await.context("bob never unlocked")?;
    let fingerprint_c = fingerprint_when_unlocked(&node_c, space_id, room, 2 * WAIT_MS).await.context("carol never unlocked")?;
    assert_eq!(fingerprint_b, fingerprint_c);

    space_b.room(general.id).await?.send_message(bob, "after the verdict").await?;
    assert!(has_text(&space_a.room(general.id).await?, "after the verdict").await, "the barrier text never reached the admin");
    lists_nothing(&node_a, &space_a, room, &mut events_a).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shareholder_restarted_during_key_generation_keeps_its_commit() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "ArchRestartAlice").await?;
    let node_b = started(dir_b.path(), "ArchRestartBob").await?;
    let node_c = started(dir_c.path(), "ArchRestartCarol").await?;
    let space_a = node_a.create_space_v2("Restart Space").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let general = space_a.create_room(&node_a, admin, "general").await?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    node_b.persist_space(&space_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    node_c.persist_space(&space_c).await?;
    assert!(has_room(&space_b, general.id).await && has_room(&space_c, general.id).await);
    drop(space_c);
    node_c.shutdown().await?;

    let published = entries_of(&space_a.members, bob, "fsm/").await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob, carol]).await?.context("admin in S")?.id;
    let state_b = dir_b.path().join("spaces").join("ArchRestartBob").join(space_id.to_string()).join("fs").join("archive.bin");
    let committed = wait_until_async(WAIT_MS, 200, || async {
        state_b.exists() && entries_of(&space_a.members, bob, "fsm/").await.is_ok_and(|count| count > published)
    })
    .await;
    assert!(committed, "bob never committed");
    drop(space_b);
    node_b.shutdown().await?;

    let node_b = started(dir_b.path(), "ArchRestartBob").await?;
    node_b.load_spaces().await?;
    node_b.resync().await;
    let node_c = started(dir_c.path(), "ArchRestartCarol").await?;
    node_c.load_spaces().await?;
    node_c.resync().await;
    for node in [&node_a, &node_b, &node_c] {
        assert!(node.snapshot().await.broken.is_empty(), "a space broke on restart");
    }

    let wait = 4 * WAIT_MS;
    let fingerprint_a = fingerprint_when_unlocked(&node_a, space_id, room, wait).await.context("the admin never unlocked")?;
    let fingerprint_b = fingerprint_when_unlocked(&node_b, space_id, room, wait).await.context("bob never unlocked")?;
    let fingerprint_c = fingerprint_when_unlocked(&node_c, space_id, room, wait).await.context("carol never unlocked")?;
    assert!(fingerprint_a == fingerprint_b && fingerprint_b == fingerprint_c, "the shareholders disagree on Y");

    node_b.shutdown().await?;
    let node_b = started(dir_b.path(), "ArchRestartBob").await?;
    let mut events_b = node_b.subscribe_events();
    node_b.load_spaces().await?;
    let first = tokio::time::timeout(Duration::from_millis(WAIT_MS), async {
        loop {
            match events_b.recv().await {
                Ok(AppEvent::ArchiveChanged { room_id, archive, .. }) if room_id == room => return Some(archive.status),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
    .await
    .ok()
    .flatten();
    assert_eq!(first, Some(ArchiveStatus::Unlocked), "the first status after a restart must be the saved one");
    node_b.shutdown().await?;
    node_c.shutdown().await?;
    node_a.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn archive_rooms_are_refused_outside_their_rules() -> Result<()> {
    let (node_a, _dir_a) = make_node("ArchRulesAlice").await?;
    let (node_b, _dir_b) = make_node("ArchRulesBob").await?;
    let space_a = node_a.create_space_v2("Rules Space").await?;
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let relay = iroh::SecretKey::generate().public();
    node_a.approve_relay(space_a.id(), relay, "Root".into()).await?;
    let root_node = AuthorId::from(relay.as_bytes());
    let stranger = node_a.docs.as_ref().unwrap().author_create().await?;
    let mut many = vec![admin, bob];
    for _ in 0..15 {
        many.push(node_a.docs.as_ref().unwrap().author_create().await?);
    }
    let legacy = node_a.create_space("Legacy Space").await?;
    let legacy_author = legacy.writable_author()?;

    let rooms_before = space_a.rooms.lock().await.len();
    let mut events = node_a.subscribe_events();
    let refused = [
        ("non-admin", space_b.create_archive_room(&node_b, bob, "x", 1, vec![admin, bob]).await, "only the space's admin"),
        ("k = 0", space_a.create_archive_room(&node_a, admin, "x", 0, vec![admin, bob]).await, "1 <= k <= n"),
        ("k > n", space_a.create_archive_room(&node_a, admin, "x", 3, vec![admin, bob]).await, "1 <= k <= n"),
        ("n > 16", space_a.create_archive_room(&node_a, admin, "x", 2, many).await, "1 <= k <= n"),
        ("duplicate", space_a.create_archive_room(&node_a, admin, "x", 1, vec![admin, admin]).await, "listed twice"),
        ("non-member", space_a.create_archive_room(&node_a, admin, "x", 1, vec![admin, stranger]).await, "not a current member"),
        ("root node", space_a.create_archive_room(&node_a, admin, "x", 1, vec![admin, root_node]).await, "root node"),
        ("legacy", legacy.create_archive_room(&node_a, legacy_author, "x", 1, vec![legacy_author]).await, "encrypted space"),
    ];
    for (case, result, expected) in refused {
        let error = result.err().with_context(|| format!("{case} was not refused"))?;
        assert!(format!("{error:#}").contains(expected), "{case}: unexpected error {error:#}");
    }
    assert_eq!(space_a.rooms.lock().await.len(), rooms_before, "a refused archive room left a room behind");
    assert!(legacy.rooms.lock().await.is_empty());
    let mut new_rooms = 0;
    while let Ok(event) = events.try_recv() {
        if matches!(event, AppEvent::NewRoom { .. } | AppEvent::ArchiveChanged { .. }) {
            new_rooms += 1;
        }
    }
    assert_eq!(new_rooms, 0, "a refused archive room was announced");
    Ok(())
}

async fn count_text(room: &Room, text: &str) -> usize {
    room.list_messages().await.unwrap_or_default().iter().filter(|m| message_text(m) == Some(text)).count()
}

async fn read_once(room: &Room, text: &str) -> bool {
    if !has_text(room, text).await {
        return false;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    count_text(room, text).await == 1
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_shareholders_read_an_archive_room() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let dir_d = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "ArchReadAlice").await?;
    let node_b = started(dir_b.path(), "ArchReadBob").await?;
    let node_c = started(dir_c.path(), "ArchReadCarol").await?;
    let node_d = started(dir_d.path(), "ArchReadDave").await?;
    let space_a = node_a.create_space_v2("Read Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let general = space_a.create_room(&node_a, admin, "general").await?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    node_c.persist_space(&space_c).await?;
    let (space_d, _dave) = joined(&node_a, &space_a, &node_d).await?;
    for space in [&space_b, &space_c, &space_d] {
        assert!(has_room(space, general.id).await, "a member never got the ordinary room");
    }
    drop(space_c);
    node_c.shutdown().await?;

    let mut events_d = node_d.subscribe_events();
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob, carol]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await, "bob never got the archive room");
    let vault_b = space_b.room(room).await?;
    let before = entries_of(&space_b.members, bob, "fsm/").await?;
    let refused = vault_b.send_message(bob, "too early").await.expect_err("sending before Ready must be refused");
    assert!(refused.to_string().contains("not ready"), "unexpected error: {refused:#}");
    assert!(vault_b.send_file(bob, "a.txt", "text/plain", vec![1, 2, 3]).await.is_err(), "a file must be refused too");
    assert_eq!(entries_of(&space_b.members, bob, "fsm/").await?, before, "a refused send published a group message");
    assert_eq!(all_entries(&vault_b.media).await?, 0, "a refused file was stored");

    let node_c = started(dir_c.path(), "ArchReadCarol").await?;
    node_c.load_spaces().await?;
    node_c.resync().await;
    let wait = 4 * WAIT_MS;
    for node in [&node_a, &node_b, &node_c] {
        fingerprint_when_unlocked(node, space_id, room, wait).await.context("a shareholder never unlocked")?;
    }
    vault_b.send_message(bob, "only for the shareholders").await?;
    assert!(read_once(&space_a.room(room).await?, "only for the shareholders").await, "the admin didn't read bob's message exactly once");
    let space_c = node_c.space(space_id)?;
    assert!(read_once(&space_c.room(room).await?, "only for the shareholders").await, "carol didn't read bob's message exactly once");
    assert!(read_once(&vault_b, "only for the shareholders").await, "bob's own message is in his history once");

    space_b.room(general.id).await?.send_message(bob, "after the archive message").await?;
    assert!(has_text(&space_d.room(general.id).await?, "after the archive message").await, "the barrier text never reached the outsider");
    lists_nothing(&node_d, &space_d, room, &mut events_d).await?;
    drop((space_c, space_d));
    node_c.shutdown().await?;
    node_d.shutdown().await?;
    node_b.shutdown().await?;
    node_a.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_outside_the_shareholders_cannot_read() -> Result<()> {
    let (node_a, _dir_a) = make_node("ArchBlindAlice").await?;
    let (node_b, _dir_b) = make_node("ArchBlindBob").await?;
    let (node_c, _dir_c) = make_node("ArchBlindCarol").await?;
    let space_a = node_a.create_space_v2("Blind Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let general = space_a.create_room(&node_a, admin, "general").await?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    assert!(has_room(&space_b, general.id).await && has_room(&space_c, general.id).await);

    let mut events_a = node_a.subscribe_events();
    assert!(space_a.create_archive_room(&node_a, admin, "vault", 2, vec![bob, carol]).await?.is_none());
    let granted = wait_until_async(WAIT_MS, 200, || async { space_b.rooms.lock().await.iter().any(|r| r.name == "vault") }).await;
    assert!(granted, "the shareholder never got the archive room");
    let room = space_b.rooms.lock().await.iter().find(|r| r.name == "vault").context("vault")?.id;
    fingerprint_when_unlocked(&node_b, space_id, room, 2 * WAIT_MS).await.context("bob never unlocked")?;
    fingerprint_when_unlocked(&node_c, space_id, room, 2 * WAIT_MS).await.context("carol never unlocked")?;
    let (vault_b, vault_c) = (space_b.room(room).await?, space_c.room(room).await?);
    vault_b.send_message(bob, "bob to carol").await?;
    vault_c.send_message(carol, "carol to bob").await?;
    assert!(read_once(&vault_c, "bob to carol").await, "carol didn't read bob exactly once");
    assert!(read_once(&vault_b, "carol to bob").await, "bob didn't read carol exactly once");

    space_b.room(general.id).await?.send_message(bob, "after the archive messages").await?;
    assert!(has_text(&space_a.room(general.id).await?, "after the archive messages").await, "the barrier text never reached the admin");
    lists_nothing(&node_a, &space_a, room, &mut events_a).await?;
    Ok(())
}

fn archive_log(dir: &std::path::Path, name: &str, space_id: Uuid, room_id: Uuid) -> std::path::PathBuf {
    space_dir(dir, name, space_id).join("rooms").join(room_id.to_string()).join("archive.log")
}

fn archive_state_written(dir: &std::path::Path, name: &str, space_id: Uuid) -> Result<std::time::SystemTime> {
    Ok(std::fs::metadata(space_dir(dir, name, space_id).join("fs").join("archive.bin"))?.modified()?)
}

async fn status_is(node: &Node, space_id: Uuid, room_id: Uuid, status: ArchiveStatus, wait_ms: u64) -> bool {
    let status = &status;
    wait_until_async(wait_ms, 500, || async move { view_of(node, space_id, room_id).await.is_some_and(|view| &view.status == status) }).await
}

async fn turned_unread(events: &mut broadcast::Receiver<AppEvent>, room: Uuid, unread: bool) -> bool {
    unread_flip(events, room, unread).await.0
}

async fn unread_flip(events: &mut broadcast::Receiver<AppEvent>, room: Uuid, unread: bool) -> (bool, bool) {
    let mut shown = false;
    let flipped = tokio::time::timeout(Duration::from_millis(WAIT_MS), async {
        loop {
            match events.recv().await {
                Ok(AppEvent::RoomUnreadChanged { room_id, unread: flag, .. }) if room_id == room && flag == unread => return true,
                Ok(AppEvent::NewMessage { room_id, .. }) if room_id == room => shown = true,
                Err(broadcast::error::RecvError::Lagged(_)) => shown = true,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    (flipped, shown)
}

async fn archive_ready_for(nodes: &[&Node], space_id: Uuid, room: Uuid) -> Result<()> {
    for node in nodes {
        fingerprint_when_unlocked(node, space_id, room, 2 * WAIT_MS).await.context("a shareholder never unlocked")?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_archive_hides_what_arrives_and_refuses_sending() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "ArchLockAlice").await?;
    let node_b = started(dir_b.path(), "ArchLockBob").await?;
    let node_c = started(dir_c.path(), "ArchLockCarol").await?;
    let space_a = node_a.create_space_v2("Lock Space").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    node_b.persist_space(&space_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob, carol]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await && has_room(&space_c, room).await);
    archive_ready_for(&[&node_a, &node_b, &node_c], space_id, room).await?;
    space_a.room(room).await?.send_message(admin, "from alice").await?;
    space_b.room(room).await?.send_message(bob, "from bob").await?;
    space_c.room(room).await?.send_message(carol, "from carol").await?;
    let vault_b = space_b.room(room).await?;
    for text in ["from alice", "from bob", "from carol"] {
        assert!(has_text(&vault_b, text).await, "bob never got {text:?} before the restart");
    }
    drop((vault_b, space_b));
    node_b.shutdown().await?;

    let node_b = started(dir_b.path(), "ArchLockBob").await?;
    node_b.load_spaces().await?;
    node_b.resync().await;
    assert!(status_is(&node_b, space_id, room, ArchiveStatus::Locked, 4 * WAIT_MS).await, "a restarted shareholder's archive is locked");
    let vault_b = node_b.space(space_id)?.room(room).await?;
    assert!(vault_b.list_messages().await?.is_empty(), "a locked archive lists no earlier message");
    let log = archive_log(dir_b.path(), "ArchLockBob", space_id, room);
    let size = std::fs::metadata(&log)?.len();
    let mut events_b = node_b.subscribe_events();
    space_c.room(room).await?.send_message(carol, "while bob is locked").await?;
    let sealed = wait_until_async(4 * WAIT_MS, 500, || async { std::fs::metadata(&log).is_ok_and(|meta| meta.len() > size) }).await;
    assert!(sealed, "the live message was never sealed into bob's archive");
    let (flipped, shown) = unread_flip(&mut events_b, room, true).await;
    assert!(flipped, "the locked room never turned unread");
    assert!(!shown && !heard_of_message(&mut events_b, room), "no NewMessage for a locked archive");
    assert!(vault_b.list_messages().await?.is_empty(), "a message that arrives while locked is not listed");
    assert!(view_of(&node_b, space_id, room).await.is_some_and(|view| view.status == ArchiveStatus::Locked), "the snapshot reports the archive as locked");
    assert!(node_b.snapshot().await.unread.contains(&room), "the snapshot lists the locked room as unread");
    assert!(vault_b.send_file(bob, "a.txt", "text/plain", vec![1, 2, 3]).await.is_err(), "a file can't be sent while locked");
    let before = entries_of(&node_b.space(space_id)?.members, bob, "fsm/").await?;
    let refused = vault_b.send_message(bob, "while locked").await.expect_err("sending while locked must be refused");
    assert!(refused.to_string().contains("locked"), "unexpected error: {refused:#}");
    assert_eq!(entries_of(&node_b.space(space_id)?.members, bob, "fsm/").await?, before, "a refused send published a group message");
    drop(vault_b);
    node_b.shutdown().await?;
    node_c.shutdown().await?;
    node_a.shutdown().await?;
    Ok(())
}

fn heard_of_message(events: &mut broadcast::Receiver<AppEvent>, room: Uuid) -> bool {
    loop {
        match events.try_recv() {
            Ok(AppEvent::NewMessage { room_id, .. }) if room_id == room => return true,
            Err(TryRecvError::Lagged(_)) => return true,
            Ok(_) => {}
            Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => return false,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_hides_every_message_and_restarts_the_count() -> Result<()> {
    let (node_a, _dir_a) = make_node("ArchCountAlice").await?;
    let (node_b, _dir_b) = make_node("ArchCountBob").await?;
    let (node_c, _dir_c) = make_node("ArchCountCarol").await?;
    let space_a = node_a.create_space_v2("Count Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob, carol]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await && has_room(&space_c, room).await);
    archive_ready_for(&[&node_a, &node_b, &node_c], space_id, room).await?;
    let (vault_b, vault_c) = (space_b.room(room).await?, space_c.room(room).await?);
    let mut events_b = node_b.subscribe_events();
    node_b.set_active_room(Some((space_id, room))).await;
    vault_c.send_message(carol, "read one").await?;
    vault_c.send_message(carol, "read two").await?;
    assert!(has_text(&vault_b, "read one").await && has_text(&vault_b, "read two").await, "a fresh session lists live messages");
    node_b.set_active_room(None).await;
    vault_c.send_message(carol, "unread three").await?;
    assert!(turned_unread(&mut events_b, room, true).await, "the inactive room turned unread");

    node_b.lock_archive(space_id, room).await?;
    assert!(vault_b.list_messages().await?.is_empty(), "the lock empties the list");
    assert!(view_of(&node_b, space_id, room).await.is_some_and(|view| view.status == ArchiveStatus::Locked), "lock_archive reports locked before it returns");
    assert!(turned_unread(&mut events_b, room, false).await, "the lock clears the unread flag");
    vault_c.send_message(carol, "after the lock").await?;
    let (flipped, shown) = unread_flip(&mut events_b, room, true).await;
    assert!(flipped, "two messages were read before the lock, so only a restarted count turns the room unread on one new message");
    assert!(!shown, "a message after the lock gets no NewMessage");
    assert!(vault_b.list_messages().await?.is_empty(), "a message after the lock is not listed");
    assert!(vault_b.send_message(bob, "while locked").await.is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archive_holds_no_plaintext_at_rest() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "ArchRestAlice").await?;
    let node_b = started(dir_b.path(), "ArchRestBob").await?;
    let space_a = node_a.create_space_v2("Rest Space").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    node_b.persist_space(&space_b).await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await);
    archive_ready_for(&[&node_a, &node_b], space_id, room).await?;
    let marker = "plaintext-that-must-never-reach-the-disk";
    space_a.room(room).await?.send_message(admin, marker).await?;
    space_b.room(room).await?.send_message(bob, "and a reply").await?;
    assert!(has_text(&space_b.room(room).await?, marker).await);
    drop(space_b);
    node_b.shutdown().await?;

    let log = archive_log(dir_b.path(), "ArchRestBob", space_id, room);
    let bytes = std::fs::read(&log).context("no archive.log")?;
    assert!(!bytes.windows(marker.len()).any(|window| window == marker.as_bytes()), "archive.log holds plaintext");
    assert!(!log.with_file_name("messages.log").exists(), "an archive room never creates messages.log");
    let node_b = started(dir_b.path(), "ArchRestBob").await?;
    node_b.load_spaces().await?;
    assert!(status_is(&node_b, space_id, room, ArchiveStatus::Locked, WAIT_MS).await, "a reopened archive is locked");
    assert!(node_b.space(space_id)?.room(room).await?.list_messages().await?.is_empty(), "a reopened archive shows no history");
    node_b.shutdown().await?;
    node_a.shutdown().await?;
    Ok(())
}

fn header_count(path: &std::path::Path) -> Result<usize> {
    let bytes = std::fs::read(path)?;
    let (mut offset, mut headers) = (0, 0);
    while offset + 5 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[offset + 1..offset + 5].try_into()?) as usize;
        headers += usize::from(bytes[offset] == 0);
        offset += 5 + len;
    }
    Ok(headers)
}

async fn listed_by(node: &Node, space_id: Uuid, room: Uuid) -> Vec<blabber_core::space::UnlockRequestView> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(WAIT_MS);
    loop {
        let found: Vec<_> = node.unlock_requests(space_id).await.unwrap_or_default().into_iter().filter(|request| request.room_id == room).collect();
        if !found.is_empty() || tokio::time::Instant::now() >= deadline {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

fn texts_of(messages: &[blabber_core::room::MessageView]) -> Vec<String> {
    messages.iter().filter_map(|message| common::message_text(message).map(str::to_string)).collect()
}

async fn delivered_all(room: &blabber_core::room::Room, texts: &[&str]) -> bool {
    for text in texts {
        if !has_text(room, text).await {
            return false;
        }
    }
    true
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_archive_reopens_with_k_answers() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "ArchOpenAlice").await?;
    let node_b = started(dir_b.path(), "ArchOpenBob").await?;
    let node_c = started(dir_c.path(), "ArchOpenCarol").await?;
    let space_a = node_a.create_space_v2("Open Space").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    node_b.persist_space(&space_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob, carol]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await && has_room(&space_c, room).await);
    archive_ready_for(&[&node_a, &node_b, &node_c], space_id, room).await?;
    space_a.room(room).await?.send_message(admin, "first from alice").await?;
    space_b.room(room).await?.send_message(bob, "second from bob").await?;
    space_c.room(room).await?.send_message(carol, "third from carol").await?;
    assert!(delivered_all(&space_b.room(room).await?, &["first from alice", "second from bob", "third from carol"]).await);
    drop(space_b);
    node_b.shutdown().await?;

    let node_b = started(dir_b.path(), "ArchOpenBob").await?;
    node_b.load_spaces().await?;
    node_b.resync().await;
    assert!(status_is(&node_b, space_id, room, ArchiveStatus::Locked, 4 * WAIT_MS).await, "bob is locked after the restart");
    let mut events_b = node_b.subscribe_events();
    space_c.room(room).await?.send_message(carol, "live while bob is locked").await?;
    assert!(turned_unread(&mut events_b, room, true).await, "the live message reached bob's locked archive");
    node_b.set_active_room(Some((space_id, room))).await;
    assert!(turned_unread(&mut events_b, room, false).await, "opening the room reads it");
    node_b.set_active_room(None).await;

    let status = node_b.request_unlock(space_id, room).await?;
    assert_eq!(status, ArchiveStatus::Unlocking { approvals: 1, needed: 2 }, "bob's own answer counts at once");
    let at_admin = listed_by(&node_a, space_id, room).await;
    let at_carol = listed_by(&node_c, space_id, room).await;
    assert_eq!(at_admin.len(), 1, "the admin lists bob's request");
    assert_eq!(at_carol.len(), 1, "carol lists bob's request");
    assert_eq!(at_carol[0].display_name, "ArchOpenBob");
    assert_eq!(at_carol[0].device, bob.to_string());
    let shared = node_c.share_unlock(space_id, vec![at_carol[0].request]).await?;
    assert_eq!(shared, vec![at_carol[0].request]);
    assert!(node_c.share_unlock(space_id, vec![at_carol[0].request]).await?.is_empty(), "a second share is a no-op");
    assert!(status_is(&node_b, space_id, room, ArchiveStatus::Unlocked, 4 * WAIT_MS).await, "bob never unlocked");
    let (turned, _) = {
        let mut unread_during = false;
        while let Ok(event) = events_b.try_recv() {
            if matches!(event, AppEvent::RoomUnreadChanged { room_id, unread: true, .. } if room_id == room) {
                unread_during = true;
            }
        }
        (unread_during, ())
    };
    assert!(!turned, "no RoomUnreadChanged {{ unread: true }} between the request and the unlock");
    let vault_b = node_b.space(space_id)?.room(room).await?;
    let history = vault_b.list_messages().await?;
    assert_eq!(
        texts_of(&history),
        ["first from alice", "second from bob", "third from carol", "live while bob is locked"],
        "every message once, ordered by sent_at"
    );
    assert!(wait_until_async(WAIT_MS, 300, || async { node_c.unlock_requests(space_id).await.unwrap_or_default().is_empty() }).await, "the close takes the request off the list");
    space_c.room(room).await?.send_message(carol, "after the unlock").await?;
    let (flipped, shown) = unread_flip(&mut events_b, room, true).await;
    assert!(flipped && shown, "after the unlock one new message is shown and turns the room unread, so the read count restarted");
    drop(vault_b);
    node_b.shutdown().await?;
    node_c.shutdown().await?;
    node_a.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_cancels_a_running_unlock() -> Result<()> {
    let (node_a, _dir_a) = make_node("ArchCancelAlice").await?;
    let (node_b, _dir_b) = make_node("ArchCancelBob").await?;
    let (node_c, _dir_c) = make_node("ArchCancelCarol").await?;
    let space_a = node_a.create_space_v2("Cancel Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 3, vec![admin, bob, carol]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await && has_room(&space_c, room).await);
    archive_ready_for(&[&node_a, &node_b, &node_c], space_id, room).await?;
    space_c.room(room).await?.send_message(carol, "history").await?;
    assert!(has_text(&space_b.room(room).await?, "history").await);
    node_b.lock_archive(space_id, room).await?;

    assert_eq!(node_b.request_unlock(space_id, room).await?, ArchiveStatus::Unlocking { approvals: 1, needed: 3 });
    let at_admin = listed_by(&node_a, space_id, room).await;
    let at_carol = listed_by(&node_c, space_id, room).await;
    assert_eq!((at_admin.len(), at_carol.len()), (1, 1));
    node_a.share_unlock(space_id, vec![at_admin[0].request]).await?;
    assert!(status_is(&node_b, space_id, room, ArchiveStatus::Unlocking { approvals: 2, needed: 3 }, 2 * WAIT_MS).await, "the admin's answer counts");

    node_b.lock_archive(space_id, room).await?;
    assert!(view_of(&node_b, space_id, room).await.is_some_and(|view| view.status == ArchiveStatus::Locked), "the lock ends the unlock at once");
    node_c.share_unlock(space_id, vec![at_carol[0].request]).await?;
    assert!(wait_until_async(WAIT_MS, 300, || async { node_a.unlock_requests(space_id).await.unwrap_or_default().is_empty() }).await, "the lock closed the request");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(view_of(&node_b, space_id, room).await.is_some_and(|view| view.status == ArchiveStatus::Locked), "bob stays locked after a late answer");
    assert!(space_b.room(room).await?.list_messages().await?.is_empty(), "no history came back");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unlock_reseals_the_history() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let node_a = started(dir_a.path(), "ArchResealAlice").await?;
    let node_b = started(dir_b.path(), "ArchResealBob").await?;
    let node_c = started(dir_c.path(), "ArchResealCarol").await?;
    let space_a = node_a.create_space_v2("Reseal Space").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    node_b.persist_space(&space_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob, carol]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await && has_room(&space_c, room).await);
    archive_ready_for(&[&node_a, &node_b, &node_c], space_id, room).await?;
    let vault_c = space_c.room(room).await?;
    let log = archive_log(dir_b.path(), "ArchResealBob", space_id, room);
    for i in 1..=4 {
        let text = format!("session {i}");
        let size = std::fs::metadata(&log).map(|meta| meta.len()).unwrap_or(0);
        vault_c.send_message(carol, &text).await?;
        assert!(wait_until_async(WAIT_MS, 300, || async { std::fs::metadata(&log).is_ok_and(|meta| meta.len() > size) }).await, "bob never sealed {text}");
        node_b.lock_archive(space_id, room).await?;
    }
    assert!(header_count(&log)? >= 4, "four sessions left four segments");

    assert_eq!(node_b.request_unlock(space_id, room).await?, ArchiveStatus::Unlocking { approvals: 1, needed: 2 });
    let size = std::fs::metadata(&log)?.len();
    vault_c.send_message(carol, "right after the request").await?;
    let at_admin = listed_by(&node_a, space_id, room).await;
    assert_eq!(at_admin.len(), 1);
    assert!(wait_until_async(WAIT_MS, 300, || async { std::fs::metadata(&log).is_ok_and(|meta| meta.len() > size) }).await, "the late message was sealed while unlocking");
    node_a.share_unlock(space_id, vec![at_admin[0].request]).await?;
    assert!(status_is(&node_b, space_id, room, ArchiveStatus::Unlocked, 2 * WAIT_MS).await, "bob never unlocked");
    let everything = ["session 1", "session 2", "session 3", "session 4", "right after the request"];
    assert_eq!(texts_of(&space_b.room(room).await?.list_messages().await?), everything, "the late message is listed after the unlock");
    drop(space_b);
    node_b.shutdown().await?;

    let node_b = started(dir_b.path(), "ArchResealBob").await?;
    node_b.load_spaces().await?;
    node_b.resync().await;
    assert!(status_is(&node_b, space_id, room, ArchiveStatus::Locked, 4 * WAIT_MS).await);
    let size = std::fs::metadata(&log)?.len();
    vault_c.send_message(carol, "after the restart").await?;
    assert!(wait_until_async(4 * WAIT_MS, 300, || async { std::fs::metadata(&log).is_ok_and(|meta| meta.len() > size) }).await, "bob never sealed the message after the restart");
    assert!(header_count(&log)? <= 4, "the re-seal folded the history: {} headers", header_count(&log)?);
    node_b.request_unlock(space_id, room).await?;
    let at_admin = listed_by(&node_a, space_id, room).await;
    node_a.share_unlock(space_id, at_admin.iter().map(|request| request.request).collect()).await?;
    assert!(status_is(&node_b, space_id, room, ArchiveStatus::Unlocked, 2 * WAIT_MS).await, "the second unlock never finished");
    let second = texts_of(&node_b.space(space_id)?.room(room).await?.list_messages().await?);
    let mut expected: Vec<String> = everything.iter().map(|text| text.to_string()).collect();
    expected.push("after the restart".into());
    assert_eq!(second, expected, "the second unlock returns every message once");
    drop(vault_c);
    node_b.shutdown().await?;
    node_c.shutdown().await?;
    node_a.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unlock_with_nothing_locked_asks_nobody() -> Result<()> {
    let (node_a, _dir_a) = make_node("ArchEmptyAlice").await?;
    let (node_b, _dir_b) = make_node("ArchEmptyBob").await?;
    let (node_d, _dir_d) = make_node("ArchEmptyDave").await?;
    let space_a = node_a.create_space_v2("Empty Space").await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (_space_d, _dave) = joined(&node_a, &space_a, &node_d).await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await);
    archive_ready_for(&[&node_a, &node_b], space_id, room).await?;
    let before = entries_of(&space_b.members, bob, "fsm/").await?;
    assert_eq!(node_b.request_unlock(space_id, room).await?, ArchiveStatus::Unlocked, "a fresh archive is unlocked at once");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(entries_of(&space_b.members, bob, "fsm/").await?, before, "nothing is sent");
    assert!(node_a.unlock_requests(space_id).await?.is_empty());
    assert!(node_d.unlock_requests(space_id).await?.is_empty(), "a non-shareholder lists nothing");
    Ok(())
}

fn space_dir(dir: &std::path::Path, name: &str, space_id: Uuid) -> std::path::PathBuf {
    dir.join("spaces").join(name).join(space_id.to_string())
}

fn room_files_gone(dir: &std::path::Path, name: &str, space_id: Uuid, room: Uuid) -> bool {
    let space = space_dir(dir, name, space_id);
    !space.join("rooms").join(room.to_string()).exists() && !space.join("fs").join("archive").join(room.to_string()).exists()
}

async fn until_removed(events: &mut broadcast::Receiver<AppEvent>, room: Uuid, wait_ms: u64) -> Option<Vec<AppEvent>> {
    let mut before = Vec::new();
    tokio::time::timeout(Duration::from_millis(wait_ms), async {
        loop {
            match events.recv().await {
                Ok(AppEvent::RoomRemoved { room_id, .. }) if room_id == room => return Some(()),
                Ok(event) => before.push(event),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
    .await
    .ok()
    .flatten()
    .map(|()| before)
}

async fn removed_once(events: &mut broadcast::Receiver<AppEvent>, room: Uuid, wait_ms: u64) -> bool {
    until_removed(events, room, wait_ms).await.is_some()
}

async fn requests_changed_after_removal(events: &mut broadcast::Receiver<AppEvent>, room: Uuid) -> bool {
    tokio::time::timeout(Duration::from_millis(WAIT_MS), async {
        loop {
            match events.recv().await {
                Ok(AppEvent::UnlockRequestsChanged { .. }) => return true,
                Ok(AppEvent::RoomRemoved { room_id, .. }) if room_id == room => return false,
                Ok(event) if mentions(&event, room) => return false,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false)
}

async fn lists_room(node: &Node, space_id: Uuid, room: Uuid) -> bool {
    node.snapshot()
        .await
        .spaces
        .into_iter()
        .find(|space| space.id == space_id)
        .is_some_and(|space| space.rooms.iter().any(|known| known.id == room) || space.archives.contains_key(&room))
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_an_archive_room_deletes_it_everywhere() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let names = ["ArchRemoveAlice", "ArchRemoveBob", "ArchRemoveCarol"];
    let node_a = started(dir_a.path(), names[0]).await?;
    let node_b = started(dir_b.path(), names[1]).await?;
    let node_c = started(dir_c.path(), names[2]).await?;
    let space_a = node_a.create_space_v2("Remove Space").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob, carol]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await && has_room(&space_c, room).await);
    archive_ready_for(&[&node_a, &node_b, &node_c], space_id, room).await?;
    space_a.room(room).await?.send_message(admin, "from alice").await?;
    space_b.room(room).await?.send_message(bob, "from bob").await?;
    space_c.room(room).await?.send_message(carol, "from carol").await?;
    for space in [&space_a, &space_b, &space_c] {
        assert!(delivered_all(&space.room(room).await?, &["from alice", "from bob", "from carol"]).await, "every shareholder has history");
    }
    node_b.lock_archive(space_id, room).await?;
    node_b.request_unlock(space_id, room).await?;
    assert_eq!(listed_by(&node_c, space_id, room).await.len(), 1, "carol lists bob's request before the removal");
    let dirs = [(dir_a.path(), names[0]), (dir_b.path(), names[1]), (dir_c.path(), names[2])];
    for (dir, name) in dirs {
        assert!(archive_log(dir, name, space_id, room).exists(), "{name} has a sealed history before the removal");
    }
    assert!(space_dir(dir_c.path(), names[2], space_id).join("fs").join("archive").join(room.to_string()).exists(), "carol holds bob's request points");

    let mut events = [node_a.subscribe_events(), node_b.subscribe_events(), node_c.subscribe_events()];
    node_a.remove_archive_room(space_id, room).await?;
    let mut seen = Vec::new();
    for (events, name) in events.iter_mut().zip(names) {
        seen.push(until_removed(events, room, 2 * WAIT_MS).await.with_context(|| format!("{name} never got RoomRemoved"))?);
    }
    assert!(seen[0].iter().any(|event| matches!(event, AppEvent::ArchiveRoomsChanged { .. })), "the admin got ArchiveRoomsChanged");
    assert!(requests_changed_after_removal(&mut events[2], room).await, "carol got UnlockRequestsChanged");
    assert!(node_c.unlock_requests(space_id).await?.is_empty(), "carol lists no request of the removed room");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let written: Vec<_> = dirs.iter().map(|(dir, name)| archive_state_written(dir, name, space_id)).collect::<Result<_>>()?;
    tokio::time::sleep(Duration::from_secs(35)).await;
    for ((dir, name), before) in dirs.iter().zip(&written) {
        assert_eq!(archive_state_written(dir, name, space_id)?, *before, "{name} rewrote its archive state after the removal");
    }
    for ((events, node), (dir, name)) in events
        .iter_mut()
        .zip([&node_a, &node_b, &node_c])
        .zip(dirs)
    {
        assert!(!heard_of(events, room), "{name} got another event of the room after RoomRemoved");
        assert!(!lists_room(node, space_id, room).await, "{name}'s snapshot still lists the room");
        assert!(room_files_gone(dir, name, space_id, room), "{name} still holds the room's files");
        assert!(node.space(space_id)?.room(room).await.is_err());
    }
    node_c.shutdown().await?;
    node_b.shutdown().await?;
    node_a.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_outside_the_shareholders_removes_a_room() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let names = ["ArchOutAlice", "ArchOutBob", "ArchOutCarol"];
    let node_a = started(dir_a.path(), names[0]).await?;
    let node_b = started(dir_b.path(), names[1]).await?;
    let node_c = started(dir_c.path(), names[2]).await?;
    let space_a = node_a.create_space_v2("Outside Space").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    let general = space_a.create_room(&node_a, admin, "general").await?.id;
    anyhow::ensure!(space_a.create_archive_room(&node_a, admin, "vault", 2, vec![bob, carol]).await?.is_none(), "the admin is outside S");
    let room = node_a.archive_rooms(space_id).await?.into_iter().find(|info| info.name == "vault").context("the admin lists the room")?.id;
    assert_eq!(node_a.archive_rooms(space_id).await?.into_iter().map(|info| info.id).collect::<Vec<_>>(), vec![room], "the admin lists the room it can't read");
    assert!(node_b.archive_rooms(space_id).await?.is_empty(), "a member gets an empty list");
    let refused = node_b.remove_archive_room(space_id, room).await.unwrap_err().to_string();
    assert!(refused.contains("only the space's admin removes archive rooms"), "{refused}");
    assert!(has_room(&space_b, room).await && has_room(&space_c, room).await);
    archive_ready_for(&[&node_b, &node_c], space_id, room).await?;
    space_b.room(room).await?.send_message(bob, "from bob").await?;
    assert!(has_text(&space_c.room(room).await?, "from bob").await);

    let mut events_b = node_b.subscribe_events();
    let mut events_c = node_c.subscribe_events();
    node_a.remove_archive_room(space_id, room).await?;
    assert!(node_a.archive_rooms(space_id).await?.is_empty(), "the removed room is off the admin's list");
    let again = node_a.remove_archive_room(space_id, room).await.unwrap_err().to_string();
    assert!(again.contains("already removed"), "{again}");
    let plain = node_a.remove_archive_room(space_id, general).await.unwrap_err().to_string();
    assert!(plain.contains("is not an archive room"), "{plain}");
    let unknown = node_a.remove_archive_room(space_id, Uuid::new_v4()).await.unwrap_err().to_string();
    assert!(unknown.contains("no room"), "{unknown}");
    assert!(removed_once(&mut events_b, room, 2 * WAIT_MS).await, "bob never dropped the room");
    assert!(removed_once(&mut events_c, room, 2 * WAIT_MS).await, "carol never dropped the room");
    for (node, (dir, name)) in [&node_b, &node_c].into_iter().zip([(dir_b.path(), names[1]), (dir_c.path(), names[2])]) {
        assert!(wait_until_async(WAIT_MS, 300, || async { room_files_gone(dir, name, space_id, room) }).await, "{name} still holds the room's files");
        assert!(!lists_room(node, space_id, room).await, "{name}'s snapshot still lists the room");
    }
    node_c.shutdown().await?;
    node_b.shutdown().await?;
    node_a.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shareholder_offline_at_removal_deletes_the_room_on_return() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let dir_c = tempfile::tempdir()?;
    let names = ["ArchAwayAlice", "ArchAwayBob", "ArchAwayCarol"];
    let node_a = started(dir_a.path(), names[0]).await?;
    let node_b = started(dir_b.path(), names[1]).await?;
    let node_c = started(dir_c.path(), names[2]).await?;
    let space_a = node_a.create_space_v2("Away Space").await?;
    node_a.persist_space(&space_a).await?;
    let space_id = space_a.id();
    let admin = space_a.author().context("no device")?;
    let (space_b, bob) = joined(&node_a, &space_a, &node_b).await?;
    let (space_c, carol) = joined(&node_a, &space_a, &node_c).await?;
    node_c.persist_space(&space_c).await?;
    let room = space_a.create_archive_room(&node_a, admin, "vault", 2, vec![admin, bob, carol]).await?.context("admin in S")?.id;
    assert!(has_room(&space_b, room).await && has_room(&space_c, room).await);
    archive_ready_for(&[&node_a, &node_b, &node_c], space_id, room).await?;
    space_b.room(room).await?.send_message(bob, "from bob").await?;
    assert!(has_text(&space_c.room(room).await?, "from bob").await);
    assert!(archive_log(dir_c.path(), names[2], space_id, room).exists(), "carol has a sealed history");
    drop(space_c);
    node_c.shutdown().await?;

    let mut events_b = node_b.subscribe_events();
    node_a.remove_archive_room(space_id, room).await?;
    assert!(removed_once(&mut events_b, room, 2 * WAIT_MS).await, "bob never dropped the room");

    let node_c = started(dir_c.path(), names[2]).await?;
    let mut events_c = node_c.subscribe_events();
    node_c.load_spaces().await?;
    node_c.resync().await;
    assert!(removed_once(&mut events_c, room, 4 * WAIT_MS).await, "carol never dropped the room after her return");
    assert!(wait_until_async(WAIT_MS, 300, || async { room_files_gone(dir_c.path(), names[2], space_id, room) }).await, "carol still holds the room's files");
    assert!(!lists_room(&node_c, space_id, room).await);
    node_c.shutdown().await?;

    let node_c = started(dir_c.path(), names[2]).await?;
    let mut events_c = node_c.subscribe_events();
    node_c.load_spaces().await?;
    tokio::time::sleep(Duration::from_secs(35)).await;
    assert!(!heard_of(&mut events_c, room), "the removed room came back after a second restart");
    assert!(!lists_room(&node_c, space_id, room).await);
    assert!(room_files_gone(dir_c.path(), names[2], space_id, room));
    node_c.shutdown().await?;
    node_b.shutdown().await?;
    node_a.shutdown().await?;
    Ok(())
}
