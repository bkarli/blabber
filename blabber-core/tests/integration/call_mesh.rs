use std::time::Duration;

use anyhow::{Context, Result};
use blabber_core::call_rooms::CallRoom;
use blabber_core::channel::MeshVoiceChannel;
use blabber_core::{AppEvent, Node};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;
use uuid::Uuid;

use crate::common;
use common::{make_node, wait_until, wait_until_async};

struct Call {
    a: Node,
    b: Node,
    space_id: Uuid,
    room: CallRoom,
    _dirs: (TempDir, TempDir),
}

fn id(node: &Node) -> String {
    node.endpoint.as_ref().unwrap().id().to_string()
}

fn channel(node: &Node, room_id: Uuid) -> Option<MeshVoiceChannel> {
    node.active_call_rooms.lock().unwrap().get(&room_id).cloned()
}

fn connections(node: &Node, room_id: Uuid) -> usize {
    channel(node, room_id).map_or(0, |c| c.connection_count())
}

/// Two nodes in one space whose call room both know, nobody in the call yet.
async fn call_space() -> Result<Call> {
    let (a, dir_a) = make_node("Alice").await?;
    let (b, dir_b) = make_node("Bob").await?;
    let space = a.create_space("Calls").await?;
    let joined = b.join_space(space.create_invite().await?).await?;
    let ids = [id(&a), id(&b)];
    for s in [&space, &joined] {
        let ids = &ids;
        let synced = wait_until_async(15000, 100, || async move {
            let Ok(members) = s.list_members().await else { return false };
            ids.iter().all(|id| members.iter().any(|m| &m.endpoint_id == id))
        })
        .await;
        anyhow::ensure!(synced, "member records never synced");
    }
    let room = space.create_call_room(&a, space.writable_author()?, "voice").await?;
    let space_b = b.space(space.id())?;
    let room_id = room.id;
    let known = wait_until_async(15000, 100, || {
        let space_b = space_b.clone();
        async move { space_b.call_room(room_id).await.is_ok() }
    })
    .await;
    anyhow::ensure!(known, "bob never got the call room");
    Ok(Call { a, b, space_id: space.id(), room, _dirs: (dir_a, dir_b) })
}

async fn meshed(call: &Call, timeout_ms: u64) -> bool {
    wait_until(timeout_ms, 100, || {
        connections(&call.a, call.room.id) == 1 && connections(&call.b, call.room.id) == 1
    })
    .await
}

fn saw_participant(events: &mut Receiver<AppEvent>, room_id: Uuid, endpoint: &str) -> bool {
    std::iter::from_fn(|| events.try_recv().ok()).any(|e| {
        matches!(e, AppEvent::NewCallParticipant { room_id: r, endpoint_id, .. } if r == room_id && endpoint_id == endpoint)
    })
}

#[tokio::test]
async fn joining_at_the_same_moment_still_connects() -> Result<()> {
    let call = call_space().await?;
    let (a, b) = tokio::join!(call.a.join_call(call.space_id, call.room.id), call.b.join_call(call.space_id, call.room.id));
    a?;
    b?;

    assert!(meshed(&call, 15000).await, "a={} b={}", connections(&call.a, call.room.id), connections(&call.b, call.room.id));
    let peer = id(&call.b);
    let first = channel(&call.a, call.room.id).unwrap().connection_for(&peer).context("no connection")?.stable_id();
    tokio::time::sleep(Duration::from_secs(4)).await;
    let later = channel(&call.a, call.room.id).unwrap().connection_for(&peer).context("connection lost")?.stable_id();
    assert_eq!(first, later, "the two sides kept replacing each other's connection");
    Ok(())
}

#[tokio::test]
async fn joining_right_after_someone_else_connects() -> Result<()> {
    let call = call_space().await?;
    call.a.join_call(call.space_id, call.room.id).await?;
    call.b.join_call(call.space_id, call.room.id).await?;
    assert!(meshed(&call, 15000).await, "a={} b={}", connections(&call.a, call.room.id), connections(&call.b, call.room.id));
    Ok(())
}

#[tokio::test]
async fn a_dropped_connection_is_redialed_and_reported_again() -> Result<()> {
    let call = call_space().await?;
    call.a.join_call(call.space_id, call.room.id).await?;
    call.b.join_call(call.space_id, call.room.id).await?;
    assert!(meshed(&call, 15000).await, "never connected");

    let mut events_a = call.a.events.subscribe();
    let mut events_b = call.b.events.subscribe();
    let channel_a = channel(&call.a, call.room.id).unwrap();
    let old = channel_a.connection_for(&id(&call.b)).context("no connection")?;
    let old_id = old.stable_id();
    old.close(0u32.into(), b"test drop");

    let back = wait_until(15000, 100, || {
        channel_a.connection_for(&id(&call.b)).is_some_and(|c| c.stable_id() != old_id)
            && connections(&call.b, call.room.id) == 1
    })
    .await;
    assert!(back, "the dropped connection was never redialed");
    assert!(saw_participant(&mut events_a, call.room.id, &id(&call.b)), "alice's UI never got bob back");
    assert!(saw_participant(&mut events_b, call.room.id, &id(&call.a)), "bob's UI never got alice back");
    Ok(())
}

#[tokio::test]
async fn leaving_a_call_is_not_undone_by_a_redial() -> Result<()> {
    let call = call_space().await?;
    call.a.join_call(call.space_id, call.room.id).await?;
    call.b.join_call(call.space_id, call.room.id).await?;
    assert!(meshed(&call, 15000).await, "never connected");

    call.a.leave_call().await;
    assert!(wait_until(10000, 100, || connections(&call.b, call.room.id) == 0).await, "bob kept the connection");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(connections(&call.b, call.room.id), 0, "someone redialed a peer that left");
    assert!(channel(&call.a, call.room.id).is_none());
    Ok(())
}

#[tokio::test]
async fn a_call_that_already_ended_declines_new_dials() -> Result<()> {
    let call = call_space().await?;
    // the hung-up call stays registered, like the iOS app between hanging up and leaving
    let room_b = call.b.space(call.space_id)?.call_room(call.room.id).await?;
    let (active, closed) = call.b.join_call_room(call.space_id, &room_b).await?;
    active.hang_up();
    assert!(closed.is_closed());
    assert!(channel(&call.b, call.room.id).is_some());

    let peer: iroh::EndpointId = id(&call.b).parse()?;
    let (_dialer, mesh) = call.a.join_mesh(call.room.id, id(&call.a), vec![(id(&call.b), peer.into())]).await?;
    assert_eq!(mesh.connection_count(), 0, "a declined dial counted as connected");
    assert_eq!(closed.connection_count(), 0, "a closed call took a connection");
    Ok(())
}

#[tokio::test]
async fn leaving_and_joining_again_reconnects() -> Result<()> {
    let call = call_space().await?;
    call.a.join_call(call.space_id, call.room.id).await?;
    call.b.join_call(call.space_id, call.room.id).await?;
    assert!(meshed(&call, 15000).await, "never connected");

    // both the smaller and the larger endpoint id leave and come back, right away and after a pause
    for (node, pause) in [(&call.a, 0), (&call.b, 0), (&call.a, 3), (&call.b, 3)] {
        node.leave_call().await;
        assert!(node.current_call().is_none());
        tokio::time::sleep(Duration::from_secs(pause)).await;
        let started = std::time::Instant::now();
        node.join_call(call.space_id, call.room.id).await?;
        assert!(
            meshed(&call, 15000).await,
            "no voice connection after rejoining (a={} b={})",
            connections(&call.a, call.room.id),
            connections(&call.b, call.room.id)
        );
        eprintln!("rejoin after {pause}s pause: connected in {:?}", started.elapsed());
    }
    Ok(())
}
