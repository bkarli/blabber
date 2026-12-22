use anyhow::Result;
use blabber_core::call_rooms::CallState;
use blabber_core::AppEvent;
use tokio::sync::broadcast::Receiver;
use uuid::Uuid;

use crate::common;
use common::make_node;

fn drain_call_states(events: &mut Receiver<AppEvent>) -> Vec<Option<CallState>> {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|event| match event {
            AppEvent::CallStateChanged { call } => Some(call),
            _ => None,
        })
        .collect()
}

fn in_call(space_id: Uuid, room_id: Uuid, muted: bool) -> Option<CallState> {
    Some(CallState { space_id, room_id, muted })
}

#[tokio::test]
async fn switching_calls_leaves_the_old_one_first() -> Result<()> {
    let (node, _dir) = make_node("CallSwitcher").await?;
    let space = node.create_space("Calls").await?;
    let author = space.writable_author()?;
    let room_a = space.create_call_room(&node, author, "a").await?;
    let room_b = space.create_call_room(&node, author, "b").await?;
    let mut events = node.events.subscribe();

    node.join_call(space.id(), room_a.id).await?;
    let joined_b = node.join_call(space.id(), room_b.id).await?;

    assert_eq!(joined_b, CallState { space_id: space.id(), room_id: room_b.id, muted: false });
    assert_eq!(node.current_call(), Some(joined_b));
    assert_eq!(
        drain_call_states(&mut events),
        vec![in_call(space.id(), room_a.id, false), None, in_call(space.id(), room_b.id, false)]
    );
    assert!(!node.active_call_rooms.lock().unwrap().contains_key(&room_a.id));
    Ok(())
}

#[tokio::test]
async fn joining_the_current_call_again_changes_nothing() -> Result<()> {
    let (node, _dir) = make_node("CallRejoiner").await?;
    let space = node.create_space("Calls").await?;
    let room = space.create_call_room(&node, space.writable_author()?, "a").await?;

    let first = node.join_call(space.id(), room.id).await?;
    let mut events = node.events.subscribe();
    let second = node.join_call(space.id(), room.id).await?;

    assert_eq!(first, second);
    assert!(drain_call_states(&mut events).is_empty());
    Ok(())
}

#[tokio::test]
async fn leaving_the_space_ends_its_call() -> Result<()> {
    let (node, _dir) = make_node("SpaceLeaver").await?;
    let space = node.create_space("Calls").await?;
    let room = space.create_call_room(&node, space.writable_author()?, "a").await?;
    node.join_call(space.id(), room.id).await?;
    let mut events = node.events.subscribe();

    node.leave_space(space.id()).await?;

    assert_eq!(node.current_call(), None);
    assert_eq!(drain_call_states(&mut events), vec![None]);
    Ok(())
}

#[tokio::test]
async fn muting_is_part_of_the_call_state_and_reset_by_a_new_call() -> Result<()> {
    let (node, _dir) = make_node("Muter").await?;
    let space = node.create_space("Calls").await?;
    let author = space.writable_author()?;
    let room_a = space.create_call_room(&node, author, "a").await?;
    let room_b = space.create_call_room(&node, author, "b").await?;
    node.join_call(space.id(), room_a.id).await?;
    let mut events = node.events.subscribe();

    let muted = node.set_muted(true);

    assert_eq!(muted, in_call(space.id(), room_a.id, true));
    assert_eq!(drain_call_states(&mut events), vec![muted]);
    assert!(!node.join_call(space.id(), room_b.id).await?.muted);
    Ok(())
}

#[tokio::test]
async fn without_a_call_leaving_and_muting_emit_nothing() -> Result<()> {
    let (node, _dir) = make_node("Id1le").await?;
    let mut events = node.events.subscribe();

    node.leave_call().await;
    let muted = node.set_muted(false);

    assert_eq!(muted, None);
    assert!(drain_call_states(&mut events).is_empty());
    Ok(())
}
