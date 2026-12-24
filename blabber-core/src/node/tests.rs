use super::*;
use anyhow::Context;
use tempfile::tempdir;

#[tokio::test]
async fn watch_members_emits_member_changed_event_for_new_entry() -> Result<()> {
    let identity = crate::identity::Identity::new("Alice");
    let mut node = Node::new(identity);
    let dir = tempdir().context("failed to create tempdir")?;
    node.run(dir.path().to_path_buf()).await?;

    let mut events = node.subscribe_events();

    let space = node.create_space("Test Space").await?;

    let docs = node.docs.as_ref().context("docs not created")?;
    let bob_author = docs.author_create().await?;
    let bob = crate::space::Member {
        author_id: bob_author.to_string(),
        endpoint_id: "bob-endpoint".to_string(),
        display_name: "Bob".to_string(),
        joined_at: 0,
        is_relay: false,
    };
    space.put_member(bob_author, &bob).await?;

    let found = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Ok(AppEvent::MemberChanged { member, .. }) if member.member.display_name == "Bob" => {
                    return true;
                }
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false);

    assert!(found, "expected a MemberChanged event with display_name \"Bob\"");
    Ok(())
}

#[tokio::test]
async fn create_call_room_emits_new_call_room_for_creator() -> Result<()> {
    let identity = crate::identity::Identity::new("Alice");
    let mut node = Node::new(identity);
    let dir = tempdir().context("failed to create tempdir")?;
    node.run(dir.path().to_path_buf()).await?;

    let mut events = node.subscribe_events();
    let space = node.create_space("Test Space").await?;
    let author = space.author().context("author not created")?;
    let room = space.create_call_room(&node, author, "voice").await?;

    let found = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Ok(AppEvent::NewCallRoom { room_id, room_name, .. }) if room_id == room.id => {
                    return room_name == "voice";
                }
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false);

    assert!(found, "expected a NewCallRoom event for the creator");
    Ok(())
}

#[tokio::test]
async fn leaving_space_tombstones_member_and_emits_member_left_event() -> Result<()> {
    let identity = crate::identity::Identity::new("Alice");
    let mut node = Node::new(identity);
    let dir = tempdir().context("failed to create tempdir")?;
    node.run(dir.path().to_path_buf()).await?;

    let mut events = node.subscribe_events();
    let space = node.create_space("Test Space").await?;
    let author = space.author().context("author not created")?;

    space.leave(author).await?;

    let found = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Ok(AppEvent::MemberLeft { author_id, .. }) if author_id == author.to_string() => {
                    return true;
                }
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false);

    assert!(found, "expected a MemberLeft event for the departing author");

    let members = space.member_cache.lock().await;
    assert!(members.iter().all(|m| m.author_id != author.to_string()));

    Ok(())
}

#[tokio::test]
async fn node_leave_space_removes_it_from_spaces_list() -> Result<()> {
    let identity = crate::identity::Identity::new("Alice");
    let mut node = Node::new(identity);
    let dir = tempdir().context("failed to create tempdir")?;
    node.run(dir.path().to_path_buf()).await?;

    let space = node.create_space("Test Space").await?;
    let space_id = space.id();

    node.leave_space(space_id).await?;

    assert!(node.spaces().iter().all(|s| s.id() != space_id));
    assert!(node.space(space_id).is_err());
    Ok(())
}

#[tokio::test]
async fn joining_a_known_space_is_idempotent_and_space_events_track_the_registry() -> Result<()> {
    let identity = crate::identity::Identity::new("Alice");
    let mut node = Node::new(identity);
    let dir = tempdir().context("failed to create tempdir")?;
    node.run(dir.path().to_path_buf()).await?;

    let mut events = node.subscribe_events();
    let space = node.create_space("Test Space").await?;
    let space_id = space.id();

    // joining the same space again hands back the registered one, no duplicate
    let again = node.join_space(space.create_invite().await?).await?;
    assert_eq!(again.id(), space_id);
    assert_eq!(node.spaces().len(), 1);

    node.leave_space(space_id).await?;

    let mut added = 0;
    let mut removed = 0;
    while let Ok(event) = events.try_recv() {
        match event {
            AppEvent::SpaceAdded { space_id: id, ref space_name, .. } if id == space_id => {
                assert_eq!(space_name, "Test Space");
                added += 1;
            }
            AppEvent::SpaceRemoved { space_id: id } if id == space_id => removed += 1,
            _ => {}
        }
    }
    assert_eq!(added, 1, "create announces the space once; the idempotent join does not");
    assert_eq!(removed, 1);
    Ok(())
}
