use anyhow::Result;
use blabber_core::AppEvent;
use tokio::sync::broadcast;

use crate::common;
use common::{make_node, message_text, wait_until_async};

#[tokio::test]
async fn message_ids_match_between_event_and_list() -> Result<()> {
    let (node, _dir) = make_node("IdAlice").await?;
    let space = node.create_space("Id Space").await?;
    let author = space.writable_author()?;
    let room = space.create_room(&node, author, "general").await?;
    let mut events = node.subscribe_events();

    room.send_message(author, "first").await?;
    room.send_message(author, "second").await?;

    let mut from_events = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while from_events.len() < 2 {
            if let Ok(AppEvent::NewMessage { room_id, message, .. }) = events.recv().await {
                if room_id == room.id {
                    from_events.push(message);
                }
            }
        }
    })
    .await?;

    let listed = room.list_messages().await?;
    assert_eq!(listed.len(), 2);
    assert_ne!(listed[0].id, listed[1].id);
    for event_message in &from_events {
        let same = listed.iter().find(|m| m.id == event_message.id).expect("event id not listed");
        assert_eq!(message_text(same), message_text(event_message));
    }
    Ok(())
}

#[tokio::test]
async fn call_room_watch_reports_existing_participants() -> Result<()> {
    let (node_a, _dir_a) = make_node("ScanAlice").await?;
    let (node_b, _dir_b) = make_node("ScanBob").await?;

    let space_a = node_a.create_space("Scan Space").await?;
    let author_a = space_a.writable_author()?;
    let call_room_a = space_a.create_call_room(&node_a, author_a, "voice").await?;
    let endpoint_a = node_a.endpoint.as_ref().unwrap().id().to_string();
    call_room_a.set_membership(author_a, endpoint_a.clone(), true).await?;

    let space_b = node_b.join_space(space_a.create_invite().await?).await?;
    let blobs_b = node_b.blobs.clone().unwrap();

    let space_b_ref = &space_b;
    let synced = wait_until_async(10000, 100, || {
        let blobs = blobs_b.clone();
        let endpoint = endpoint_a.clone();
        async move {
            let Ok(room) = space_b_ref.call_room(call_room_a.id).await else { return false };
            room.list_active_members(blobs).await.unwrap_or_default().contains(&endpoint)
        }
    })
    .await;
    assert!(synced, "B never synced A's active membership");

    let call_room_b = space_b.call_room(call_room_a.id).await?;
    let (tx, mut rx) = broadcast::channel(16);
    let handle = call_room_b.watch(tx, blobs_b, "scan-test", space_b.id()).await?;

    let reported = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Ok(AppEvent::NewCallParticipant { room_id, endpoint_id, .. })
                    if room_id == call_room_a.id && endpoint_id == endpoint_a =>
                {
                    return true;
                }
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    handle.abort();

    assert!(reported, "a new watcher must report participants already in the call log");
    Ok(())
}

#[tokio::test]
async fn snapshot_contains_rooms_members_and_participants() -> Result<()> {
    let (node, _dir) = make_node("SnapAlice").await?;
    let space = node.create_space("Snap Space").await?;
    let author = space.writable_author()?;
    let room = space.create_room(&node, author, "general").await?;
    let call_room = space.create_call_room(&node, author, "voice").await?;
    node.join_call(space.id(), call_room.id).await?;
    let endpoint = node.endpoint.as_ref().unwrap().id().to_string();

    let snapshot = node.snapshot().await;
    assert_eq!(snapshot.call.map(|call| call.room_id), Some(call_room.id));

    let space_snapshot = snapshot.spaces.iter().find(|s| s.id == space.id()).expect("space missing");
    assert_eq!(space_snapshot.name, "Snap Space");
    assert!(space_snapshot.rooms.iter().any(|r| r.id == room.id && r.name == "general"));
    assert!(space_snapshot.call_rooms.iter().any(|r| r.id == call_room.id && r.name == "voice"));
    assert!(space_snapshot.members.iter().any(|m| m.is_me));
    assert_eq!(space_snapshot.participants.get(&call_room.id), Some(&vec![endpoint]));

    node.leave_call().await;
    Ok(())
}
