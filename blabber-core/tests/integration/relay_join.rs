use anyhow::Result;
use n0_future::StreamExt;

use crate::common;
use common::make_node;

#[tokio::test]
async fn relay_never_decrypts_but_still_propagates_ciphertext() -> Result<()> {
    let (node_a, _dir_a) = make_node("RelayFlowAlice").await?;
    let (node_relay, _dir_relay) = make_node("RelayFlowRelay").await?;

    let space_a = node_a.create_space("Relay Flow Space").await?;
    let author_a = space_a.author().unwrap();
    let room_a = space_a.create_room(&node_a, author_a, "general").await?;
    let call_room_a = space_a.create_call_room(&node_a, author_a, "voice").await?;

    room_a.send_message(author_a, "visible only to real members").await?;
    call_room_a
        .set_membership(author_a, "alice-endpoint".to_string(), true)
        .await?;

    // the relay joins via a RelayInvite: read-only content, no space key
    let relay_invite = space_a.create_relay_invite().await?;
    let space_relay = node_relay.join_space_relay(relay_invite).await?;

    assert!(
        space_relay.author().is_some(),
        "a relay-joined space now has a locally-derived author, used only to sign its own cleartext presence entry"
    );
    assert!(space_relay.key().is_none(), "a relay-joined space must have no key");

    // it discovers the pre-existing room/call room the same way a
    // later joining member does
    let blobs_relay = node_relay.blobs.clone().unwrap();

    // the relay never learns real (encrypted) member records - the only
    // entries it can ever see in its own view of the members doc are
    // cleartext relay/ presence entries, including its own
    let relay_members = space_relay.list_members().await?;
    assert!(
        relay_members.iter().all(|m| m.is_relay),
        "a blind relay must never decode a real (encrypted) member record"
    );

    // and a real member should, in turn, see the relay's own presence -
    // clearly marked as a relay, not a human
    let mut alice_sees_relay = false;
    for _ in 0..50 {
        let members = space_a.list_members().await?;
        if members.iter().any(|m| m.is_relay) {
            alice_sees_relay = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(alice_sees_relay, "a real member should see the relay's presence in the member list");

    let room_relay = {
        let mut found = None;
        for _ in 0..50 {
            let rooms = space_relay.rooms.lock().await;
            if let Some(r) = rooms.iter().find(|r| r.id == room_a.id) {
                found = Some(r.clone());
                break;
            }
            drop(rooms);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        found.expect("relay never discovered the pre-existing room")
    };
    let relay_messages = room_relay.list_messages().await?;
    assert!(relay_messages.is_empty(), "a blind relay must never decrypt message content");

    let call_room_relay = {
        let mut found = None;
        for _ in 0..50 {
            let call_rooms = space_relay.call_rooms.lock().await;
            if let Some(r) = call_rooms.iter().find(|r| r.id == call_room_a.id) {
                found = Some(r.clone());
                break;
            }
            drop(call_rooms);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        found.expect("relay never discovered the pre-existing call room")
    };
    let relay_active = call_room_relay.list_active_members(blobs_relay.clone()).await?;
    assert!(relay_active.is_empty(), "a blind relay must never decode call presence");

    // but it does replicate the ciphertext locally
    let mut saw_ciphertext = false;
    for _ in 0..50 {
        let entries = room_relay
            .messages
            .get_many(iroh_docs::store::Query::single_latest_per_key().key_prefix("msg/"))
            .await?;
        let mut entries = std::pin::pin!(entries);
        while let Some(entry) = entries.next().await {
            let entry = entry?;
            if blobs_relay.blobs().get_bytes(entry.content_hash()).await.is_ok() {
                saw_ciphertext = true;
            }
        }
        if saw_ciphertext {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        saw_ciphertext,
        "relay should hold the message's ciphertext blob locally, even though it can't decrypt it"
    );

    let send_result = room_relay.send_message(author_a, "should be refused").await;
    assert!(send_result.is_err(), "a blind relay's Room must refuse to send");

    let publish_result = call_room_relay
        .set_membership(author_a, "relay-endpoint".to_string(), true)
        .await;
    assert!(
        publish_result.is_err(),
        "a blind relay's CallRoom must refuse to publish presence"
    );

    Ok(())
}

#[tokio::test]
async fn relay_discovers_room_created_after_it_joined() -> Result<()> {
    let (node_a, _dir_a) = make_node("RelayLateRoomAlice").await?;
    let (node_relay, _dir_relay) = make_node("RelayLateRoomRelay").await?;

    let space_a = node_a.create_space("Relay Late Room Space").await?;
    let author_a = space_a.author().unwrap();

    let relay_invite = space_a.create_relay_invite().await?;
    let space_relay = node_relay.join_space_relay(relay_invite).await?;
    assert!(space_relay.rooms.lock().await.is_empty());

    // NOW A creates a room, after the relay already joined
    let room_a = space_a.create_room(&node_a, author_a, "late-room").await?;

    let mut discovered = false;
    for _ in 0..50 {
        if space_relay.rooms.lock().await.iter().any(|r| r.id == room_a.id) {
            discovered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(discovered, "relay should discover a room created after it joined, via the live info-doc watcher");

    Ok(())
}

/// Counts entries in `space`'s members doc signed by `author` under `prefix`,
/// tombstones included: proves a shadowing write has synced before asserting.
async fn entries_by(space: &blabber_core::space::Space, author: iroh_docs::AuthorId, prefix: &str) -> usize {
    let query = iroh_docs::store::Query::all().author(author).key_prefix(prefix).include_empty();
    let Ok(entries) = space.members.get_many(query).await else { return 0 };
    let mut entries = std::pin::pin!(entries);
    let mut count = 0;
    while let Some(entry) = entries.next().await {
        if entry.is_ok() {
            count += 1;
        }
    }
    count
}

#[tokio::test]
async fn relay_cannot_shadow_member_entries() -> Result<()> {
    let (node_a, _dir_a) = make_node("ShadowAlice").await?;
    let (node_c, _dir_c) = make_node("ShadowCarol").await?;
    let (node_relay, _dir_relay) = make_node("ShadowRelay").await?;
    let (node_b, _dir_b) = make_node("ShadowBob").await?;

    let space_a = node_a.create_space("Shadow Space").await?;
    let alice = space_a.author().unwrap();
    let space_c = node_c.join_space(space_a.create_invite().await?).await?;
    let carol = space_c.author().unwrap();

    let space_relay = node_relay.join_space_relay(space_a.create_relay_invite().await?).await?;
    let relay = space_relay.author().unwrap();

    // the relay overwrites Alice's key with junk and Carol's with a tombstone,
    // both signed by its own author and newer than the real entries
    space_relay
        .members
        .set_bytes(relay, format!("member/{alice}").into_bytes(), b"x".to_vec())
        .await?;
    space_relay.members.del(relay, format!("member/{carol}").into_bytes()).await?;

    let space_b = node_b.join_space(space_a.create_invite().await?).await?;

    let synced = common::wait_until_async(15_000, 100, || async {
        entries_by(&space_b, relay, "member/").await >= 2
    })
    .await;
    assert!(synced, "Bob never received the relay's shadowing entries; the test would prove nothing");

    let alice_s = alice.to_string();
    let carol_s = carol.to_string();
    let sees_both = common::wait_until_async(10_000, 100, || async {
        let members = space_b.list_members().await.unwrap_or_default();
        members.iter().any(|m| m.author_id == alice_s) && members.iter().any(|m| m.author_id == carol_s)
    })
    .await;
    assert!(sees_both, "a relay-signed entry under member/<author> must not hide that member");

    // the initial scan of a (re)started watcher must deliver both members too
    let (tx, mut rx) = tokio::sync::broadcast::channel(256);
    space_b.watch(tx, node_b.presence().clone()).await?;
    let mut seen = std::collections::HashSet::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while seen.len() < 2 {
        let Ok(Ok(event)) = tokio::time::timeout_at(deadline, rx.recv()).await else { break };
        if let blabber_core::AppEvent::MemberChanged { member, .. } = event
            && (member.member.author_id == alice_s || member.member.author_id == carol_s)
        {
            seen.insert(member.member.author_id.clone());
        }
    }
    assert_eq!(seen.len(), 2, "the watcher's initial scan must emit MemberChanged for Alice and Carol");

    Ok(())
}

#[tokio::test]
async fn relay_cannot_shadow_another_relay() -> Result<()> {
    let (node_a, _dir_a) = make_node("ShadowRelayAlice").await?;
    let (node_r1, _dir_r1) = make_node("ShadowRelayOne").await?;
    let (node_r2, _dir_r2) = make_node("ShadowRelayTwo").await?;

    let space_a = node_a.create_space("Shadow Relay Space").await?;
    let space_r1 = node_r1.join_space_relay(space_a.create_relay_invite().await?).await?;
    let r1 = space_r1.author().unwrap();
    let r1_s = r1.to_string();

    let sees_r1 = common::wait_until_async(15_000, 100, || async {
        space_a.list_members().await.unwrap_or_default().iter().any(|m| m.author_id == r1_s)
    })
    .await;
    assert!(sees_r1, "Alice should see the first relay before the attack");

    let space_r2 = node_r2.join_space_relay(space_a.create_relay_invite().await?).await?;
    let r2 = space_r2.author().unwrap();
    space_r2
        .members
        .set_bytes(r2, format!("relay/{r1}").into_bytes(), b"x".to_vec())
        .await?;

    let synced = common::wait_until_async(15_000, 100, || async {
        entries_by(&space_a, r2, "relay/").await >= 2 // its own presence + the shadow
    })
    .await;
    assert!(synced, "Alice never received the second relay's shadowing entry");

    let members = space_a.list_members().await?;
    assert!(
        members.iter().any(|m| m.author_id == r1_s),
        "another relay's entry under relay/<author> must not hide the first relay"
    );

    Ok(())
}

#[tokio::test]
async fn relay_leave_removes_presence() -> Result<()> {
    let (node_a, _dir_a) = make_node("RelayLeaveAlice").await?;
    let (node_relay, _dir_relay) = make_node("RelayLeaveRelay").await?;

    let space_a = node_a.create_space("Relay Leave Space").await?;
    let space_relay = node_relay.join_space_relay(space_a.create_relay_invite().await?).await?;
    let relay_s = space_relay.author().unwrap().to_string();

    let has_relay = || async {
        space_a.list_members().await.unwrap_or_default().iter().any(|m| m.author_id == relay_s)
    };
    assert!(common::wait_until_async(15_000, 100, has_relay).await, "Alice should see the relay first");

    node_relay.leave_space(space_a.id()).await?;

    let gone = common::wait_until_async(15_000, 100, || async { !has_relay().await }).await;
    assert!(gone, "after the relay leaves, members must no longer list it");
    Ok(())
}

#[tokio::test]
async fn relay_gets_members_push_key() -> Result<()> {
    let (node_a, _dir_a) = make_node("PushKeyAlice").await?;
    let (node_relay, _dir_relay) = make_node("PushKeyRelay").await?;

    let space_a = node_a.create_space("Push Key Space").await?;
    let space_relay = node_relay.join_space_relay(space_a.create_relay_invite().await?).await?;

    assert!(space_a.push_key().is_some(), "a member derives a push key from the space key");
    assert_eq!(space_relay.push_key(), space_a.push_key(), "the relay invite carries the member-side push key");
    assert_ne!(space_a.push_key().map(|k| k.to_vec()), space_a.key().map(|k| k.to_vec()), "push key must not be the space key");
    Ok(())
}

#[tokio::test]
async fn relay_emits_one_activity_event_per_new_message() -> Result<()> {
    let (node_a, _dir_a) = make_node("ActivityAlice").await?;
    let (node_relay, _dir_relay) = make_node("ActivityRelay").await?;

    let space_a = node_a.create_space("Activity Space").await?;
    let author_a = space_a.author().unwrap();
    let room_a = space_a.create_room(&node_a, author_a, "general").await?;
    room_a.send_message(author_a, "history, sent before the relay joined").await?;

    let mut rx = node_relay.subscribe_events();
    let space_relay = node_relay.join_space_relay(space_a.create_relay_invite().await?).await?;
    let discovered = common::wait_until_async(15_000, 100, || async {
        space_relay.rooms.lock().await.iter().any(|r| r.id == room_a.id)
    })
    .await;
    assert!(discovered, "relay never discovered the room");

    // let the initial sync of the history settle, then drop what it produced
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    while rx.try_recv().is_ok() {}

    room_a.send_message(author_a, "new").await?;

    let mut activity = Vec::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while let Ok(Ok(event)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let blabber_core::AppEvent::RelayActivity { space_id, room_id, author_id } = event {
            activity.push((space_id, room_id, author_id));
        }
    }
    assert_eq!(
        activity,
        vec![(space_a.id(), room_a.id, author_a.to_string())],
        "exactly one RelayActivity for the one new message"
    );
    Ok(())
}
