//! A dropped connection (app suspended, network switch, peer restarted) is
//! never re-dialled by iroh itself. These tests cut B's live sync on every
//! doc of a space, the way a dead connection leaves it, and check that the
//! two ways back reconnect it: `Node::resync` (app returns to the foreground)
//! and re-dialling only the members doc (the periodic redial), whose
//! `NeighborUp` then catches up every other doc.

use anyhow::Result;
use iroh::EndpointAddr;
use iroh_docs::api::Doc;

use crate::common;
use common::{make_node, message_text, wait_until_async};

use blabber_core::node::Node;
use blabber_core::room::Room;
use blabber_core::space::Space;

struct Pair {
    node_a: Node,
    node_b: Node,
    room_a: Room,
    room_b: Room,
    space_a: Space,
    space_b: Space,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

/// A creates a space with one room, B joins and has the first message.
async fn connected_pair(name: &str) -> Result<Pair> {
    let (node_a, dir_a) = make_node(&format!("{name}Alice")).await?;
    let (node_b, dir_b) = make_node(&format!("{name}Bob")).await?;

    let space_a = node_a.create_space(format!("{name} Space")).await?;
    let author_a = space_a.author().unwrap();
    let room_a = space_a.create_room(&node_a, author_a, "general").await?;
    room_a.send_message(author_a, "first").await?;

    let space_b = node_b.join_space(space_a.create_invite().await?).await?;
    let room_id = room_a.id;
    let found = wait_until_async(10_000, 100, || {
        let space_b = space_b.clone();
        async move { space_b.room(room_id).await.is_ok() }
    })
    .await;
    assert!(found, "B never discovered the room");
    let room_b = space_b.room(room_id).await?;
    assert!(has_message(&room_b, "first", 10_000).await, "B never got the first message");

    Ok(Pair { node_a, node_b, room_a, room_b, space_a, space_b, _dirs: (dir_a, dir_b) })
}

async fn has_message(room: &Room, text: &'static str, timeout_ms: u64) -> bool {
    wait_until_async(timeout_ms, 100, || {
        let room = room.clone();
        async move {
            room.list_messages()
                .await
                .map(|list| list.iter().any(|m| message_text(m) == Some(text)))
                .unwrap_or(false)
        }
    })
    .await
}

/// Stops B's live sync on every doc of the space: what a dead connection
/// leaves behind, without iroh noticing anything it could repair.
async fn cut(pair: &Pair) -> Result<()> {
    let docs: Vec<Doc> = vec![
        pair.space_b.info.clone(),
        pair.space_b.members.clone(),
        pair.room_b.messages.clone(),
        pair.room_b.media.clone(),
    ];
    for doc in docs {
        doc.leave().await?;
    }
    Ok(())
}

#[tokio::test]
async fn resync_reconnects_after_the_link_was_lost() -> Result<()> {
    let pair = connected_pair("Resync").await?;
    cut(&pair).await?;

    let author_a = pair.space_a.author().unwrap();
    pair.room_a.send_message(author_a, "while cut").await?;
    assert!(
        !has_message(&pair.room_b, "while cut", 3_000).await,
        "the cut didn't hold: B got the message without reconnecting"
    );

    pair.node_b.resync().await;
    assert!(
        has_message(&pair.room_b, "while cut", 15_000).await,
        "B didn't catch up after resync"
    );

    // and live sync works again afterwards
    pair.room_a.send_message(author_a, "after resync").await?;
    assert!(has_message(&pair.room_b, "after resync", 15_000).await, "live sync didn't come back");
    let _ = &pair.node_a;
    Ok(())
}

#[tokio::test]
async fn redialling_the_members_doc_catches_up_every_doc() -> Result<()> {
    let pair = connected_pair("Redial").await?;
    cut(&pair).await?;

    let author_a = pair.space_a.author().unwrap();
    pair.room_a.send_message(author_a, "while cut").await?;
    assert!(!has_message(&pair.room_b, "while cut", 3_000).await, "the cut didn't hold");

    // what the periodic redial does: only the members doc is dialled
    let peer = EndpointAddr::new(pair.node_a.endpoint.as_ref().unwrap().id());
    pair.space_b.members.start_sync(vec![peer]).await?;

    assert!(
        has_message(&pair.room_b, "while cut", 15_000).await,
        "a NeighborUp on the members doc didn't catch up the room"
    );
    Ok(())
}

#[tokio::test]
async fn resync_reconnects_a_room_whose_link_was_lost_while_the_members_doc_stayed_live() -> Result<()> {
    let pair = connected_pair("RoomOnly").await?;
    pair.room_b.messages.leave().await?;
    pair.room_b.media.leave().await?;

    let author_a = pair.space_a.author().unwrap();
    pair.room_a.send_message(author_a, "while the room was cut").await?;
    assert!(
        !has_message(&pair.room_b, "while the room was cut", 3_000).await,
        "the cut didn't hold: B got the message without reconnecting"
    );

    pair.node_b.resync().await;
    assert!(
        has_message(&pair.room_b, "while the room was cut", 15_000).await,
        "resync never dialled the room's own docs"
    );
    Ok(())
}
