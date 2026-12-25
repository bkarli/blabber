use super::*;
use std::time::Duration;

use iroh::{Endpoint, endpoint::presets};
use iroh_gossip::Gossip;

struct Local {
    _dir: tempfile::TempDir,
    blobs: FsStore,
    docs: Docs,
}

async fn local() -> Result<Local> {
    let dir = tempfile::tempdir()?;
    let endpoint = Endpoint::builder(presets::Minimal).bind().await?;
    let gossip = Gossip::builder().spawn(endpoint.clone());
    let blobs = FsStore::load(dir.path().join("blobs")).await?;
    let docs = Docs::memory().spawn(endpoint, blobs.clone().into(), gossip).await?;
    Ok(Local { _dir: dir, blobs, docs })
}

fn key() -> Option<Arc<Zeroizing<[u8; 32]>>> {
    Some(Arc::new(Zeroizing::new([4; 32])))
}

async fn active(room: &CallRoom, node: &Local) -> Result<Vec<String>> {
    let mut members = room.list_active_members(node.blobs.clone()).await?;
    members.sort();
    Ok(members)
}

#[tokio::test]
async fn active_members_follow_each_authors_latest_state() -> Result<()> {
    let node = local().await?;
    let room = CallRoom::new(&node.docs, "call", key()).await?;
    let (alice, bob) = (node.docs.author_create().await?, node.docs.author_create().await?);
    room.set_membership(alice, "alice-endpoint".into(), true).await?;
    room.set_membership(bob, "bob-endpoint".into(), true).await?;
    assert_eq!(active(&room, &node).await?, ["alice-endpoint", "bob-endpoint"]);
    room.set_membership(bob, "bob-endpoint".into(), false).await?;
    assert_eq!(active(&room, &node).await?, ["alice-endpoint"]);
    Ok(())
}

#[tokio::test]
async fn an_entry_under_another_authors_key_or_for_another_room_is_ignored() -> Result<()> {
    let node = local().await?;
    let room = CallRoom::new(&node.docs, "call", key()).await?;
    let (victim, forger) = (node.docs.author_create().await?, node.docs.author_create().await?);
    let forged = CallMembership { endpoint_id: "forged".into(), active: true, updated_at: 1 };
    let value = crypto::encrypt(&[4; 32], &postcard::to_allocvec(&forged)?, room.id.as_bytes())?;
    room.call_log.set_bytes(forger, format!("{MEMBER_PREFIX}{victim}").into_bytes(), value).await?;
    assert!(active(&room, &node).await?.is_empty(), "an entry signed by someone else than its key's author counts");

    let mut other_room = room.clone();
    other_room.id = Uuid::new_v4();
    other_room.set_membership(forger, "replayed".into(), true).await?;
    assert!(active(&room, &node).await?.is_empty(), "a membership sealed for another room opened here");
    assert_eq!(active(&other_room, &node).await?, ["replayed"]);
    Ok(())
}

#[tokio::test]
async fn a_stale_active_entry_is_cleared_once() -> Result<()> {
    let node = local().await?;
    let room = CallRoom::new(&node.docs, "call", key()).await?;
    let (me, other) = (node.docs.author_create().await?, node.docs.author_create().await?);
    assert!(!room.clear_stale_membership(me, &node.blobs).await?, "nothing to clear without an entry");
    room.set_membership(me, "mine".into(), true).await?;
    room.set_membership(other, "theirs".into(), true).await?;
    assert!(room.clear_stale_membership(me, &node.blobs).await?);
    let cleared = room.call_log.get_exact(me, format!("{MEMBER_PREFIX}{me}").into_bytes(), false).await?.context("no entry")?;
    let membership = read_membership(&cleared, &node.blobs, &[4; 32], room.id).await.context("unreadable entry")?;
    assert_eq!((membership.endpoint_id.as_str(), membership.active), ("mine", false), "clearing keeps the endpoint id");
    assert_eq!(active(&room, &node).await?, ["theirs"], "only the given author's entry is cleared");
    assert!(!room.clear_stale_membership(me, &node.blobs).await?, "an inactive entry is left as it is");
    Ok(())
}

#[tokio::test]
async fn a_blind_relay_publishes_and_learns_nothing() -> Result<()> {
    let node = local().await?;
    let keyed = CallRoom::new(&node.docs, "call", key()).await?;
    let author = node.docs.author_create().await?;
    keyed.set_membership(author, "member".into(), true).await?;
    let relay = CallRoom { key: None, ..keyed.clone() };
    assert!(relay.set_membership(author, "relay".into(), true).await.is_err());
    assert!(relay.list_active_members(node.blobs.clone()).await?.is_empty());
    assert!(!relay.clear_stale_membership(author, &node.blobs).await?);
    assert_eq!(active(&keyed, &node).await?, ["member"]);
    Ok(())
}

async fn next(rx: &mut broadcast::Receiver<AppEvent>) -> AppEvent {
    tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.expect("no event").expect("channel closed")
}

#[tokio::test]
async fn the_watcher_reports_existing_and_live_joins_and_leaves() -> Result<()> {
    let node = local().await?;
    let room = CallRoom::new(&node.docs, "call", key()).await?;
    let space_id = Uuid::new_v4();
    let (alice, bob) = (node.docs.author_create().await?, node.docs.author_create().await?);
    room.set_membership(alice, "alice".into(), true).await?;
    let (events, mut rx) = broadcast::channel(16);
    let watch = room.watch(events, node.blobs.clone(), "test", space_id).await?;

    match next(&mut rx).await {
        AppEvent::NewCallParticipant { space_id: s, room_id, endpoint_id } => {
            assert_eq!((s, room_id, endpoint_id.as_str()), (space_id, room.id, "alice"));
        }
        other => panic!("unexpected event {other:?}"),
    }
    room.set_membership(bob, "bob".into(), true).await?;
    assert!(matches!(next(&mut rx).await, AppEvent::NewCallParticipant { endpoint_id, .. } if endpoint_id == "bob"));
    room.set_membership(alice, "alice".into(), false).await?;
    assert!(matches!(next(&mut rx).await, AppEvent::CallParticipantLeft { endpoint_id, .. } if endpoint_id == "alice"));
    watch.abort();
    Ok(())
}
