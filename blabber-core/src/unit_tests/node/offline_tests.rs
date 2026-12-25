use super::*;
use crate::secret::LockedSecret;
use iroh_docs::api::Doc;
use iroh_docs::DocTicket;
use tempfile::TempDir;

async fn local(identity: Identity, dir: &Path) -> Result<Node> {
    let mut node = Node::new(identity);
    node.open_storage(dir)?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    node.create_router().await?;
    node.start_read_tracking().await?;
    Ok(node)
}

async fn fresh(name: &str) -> Result<(Node, TempDir)> {
    let dir = tempfile::tempdir()?;
    let node = local(Identity::new(name), dir.path()).await?;
    Ok((node, dir))
}

async fn restart(node: Node, dir: &Path) -> Result<Node> {
    let identity = Identity { display_name: node.identity.display_name.clone(), secret: LockedSecret::from_bytes(node.identity.secret.as_bytes()) };
    node.shutdown().await?;
    local(identity, dir).await
}

async fn members_doc(node: &Node, invite: &SpaceInvite) -> Result<Doc> {
    let ticket: DocTicket = invite.member_ticket.parse()?;
    node.require_docs()?.open(ticket.capability.id()).await?.context("members doc not imported")
}

async fn join_entry_len(node: &Node, invite: &SpaceInvite, device: AuthorId) -> Result<Option<u64>> {
    let doc = members_doc(node, invite).await?;
    Ok(doc.get_exact(device, format!("join/{device}"), true).await?.map(|entry| entry.content_len()))
}

fn broken_ids(node: &Node) -> Vec<Uuid> {
    node.broken.lock().unwrap().iter().map(|broken| broken.view.id).collect()
}

async fn pending_member(name: &str) -> Result<(Node, TempDir, Node, TempDir, SpaceInvite)> {
    let (admin, admin_dir) = fresh("admin").await?;
    let space = admin.create_space_v2("vault").await?;
    let invite = space.create_space_invite().await?;
    let (member, member_dir) = fresh(name).await?;
    let joined = member.join_space_v2(invite.clone()).await?;
    member.persist_space(&joined).await?;
    Ok((admin, admin_dir, member, member_dir, invite))
}

async fn broken_member(name: &str) -> Result<(Node, TempDir, Node, TempDir, SpaceInvite, AuthorId)> {
    let (admin, admin_dir, member, member_dir, invite) = pending_member(name).await?;
    let device = member.space(invite.space_id)?.author().context("device author")?;
    let group = member.storage()?.space_dir(invite.space_id).join("fs").join("group.bin");
    let member = restart(member, member_dir.path()).await?;
    tokio::fs::remove_file(group).await?;
    member.load_spaces().await?;
    Ok((admin, admin_dir, member, member_dir, invite, device))
}

#[tokio::test]
async fn removing_a_members_broken_space_withdraws_its_join_request_and_deletes_its_storage() -> Result<()> {
    let (admin, _admin_dir, member, _member_dir, invite, device) = broken_member("member").await?;
    let id = invite.space_id;
    let views = member.snapshot().await.broken;
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].id, id);
    assert!(!views[0].admin, "a pending member's broken space is not the admin's");
    assert!(member.space(id).is_err());
    assert!(join_entry_len(&member, &invite, device).await?.is_some_and(|len| len > 0), "a failed load keeps the join request");

    let mut events = member.subscribe_events();
    member.remove_broken_space(id).await?;
    let mut removed = false;
    while let Ok(event) = events.try_recv() {
        removed |= matches!(event, AppEvent::SpaceRemoved { space_id } if space_id == id);
    }
    assert!(removed, "removing a broken space announces SpaceRemoved");
    assert!(member.snapshot().await.broken.is_empty());
    assert!(!tokio::fs::try_exists(member.storage()?.space_dir(id)).await?, "the space's storage is deleted");
    assert_eq!(join_entry_len(&member, &invite, device).await?, Some(0), "the old device's join request is tombstoned");
    assert!(member.remove_broken_space(id).await.is_err(), "a removed broken space is gone");
    member.shutdown().await?;
    admin.shutdown().await
}

#[tokio::test]
async fn only_the_admins_device_keeps_a_rotation_file() -> Result<()> {
    let (admin, _admin_dir, member, _member_dir, invite) = pending_member("member").await?;
    let rotation = |node: &Node| node.storage().map(|storage| storage.space_dir(invite.space_id).join("fs").join("rotation.bin"));
    assert!(tokio::fs::try_exists(rotation(&admin)?).await?, "the admin records its key updates");
    assert!(tokio::fs::try_exists(rotation(&member)?.parent().context("fs dir")?).await?, "the member has a group state dir");
    assert!(!tokio::fs::try_exists(rotation(&member)?).await?, "a member keeps no rotation file");
    member.shutdown().await?;
    admin.shutdown().await
}

fn list_broken(node: &Node, invite: &SpaceInvite, admin: bool) {
    let view = BrokenSpaceView { id: invite.space_id, name: invite.space_name.clone(), error: "lost".into(), admin };
    node.broken.lock().unwrap().push(BrokenSpace { view, invite: invite.clone(), device: Zeroizing::new(rand::random()) });
}

async fn v2_invite(name: &str) -> Result<(Node, TempDir, SpaceInvite)> {
    let (node, dir) = fresh(name).await?;
    let space = node.create_space_v2("vault").await?;
    let invite = space.create_space_invite().await?;
    Ok((node, dir, invite))
}

#[tokio::test]
async fn every_kind_of_join_is_refused_for_the_id_of_a_broken_space() -> Result<()> {
    let (other, _other_dir, invite) = v2_invite("other").await?;
    let legacy = other.create_space("plain").await?;
    let id = invite.space_id;
    let mut member = Invite::from_space(&legacy).await?;
    member.space_id = id;
    let mut relay = RelayInvite::from_space(&legacy).await?;
    relay.space_id = id;

    let (node, _dir) = fresh("member").await?;
    list_broken(&node, &invite, false);
    assert!(node.join_space(member).await.is_err(), "a legacy join over a broken id is refused");
    assert!(node.join_space_relay(relay).await.is_err(), "a relay join over a broken id is refused");
    assert!(node.join_space_v2(invite.clone()).await.is_err(), "a v2 join over a broken id is refused");
    assert!(node.space(id).is_err(), "nothing was loaded under the broken id");
    assert_eq!(broken_ids(&node), [id]);
    assert!(!tokio::fs::try_exists(node.storage()?.invite_path(id)).await?, "no invite was stored");
    node.shutdown().await?;
    other.shutdown().await
}

#[tokio::test]
async fn a_v2_join_is_refused_for_an_id_loaded_as_a_legacy_space() -> Result<()> {
    let (other, _other_dir, mut invite) = v2_invite("other").await?;
    let (node, _dir) = fresh("member").await?;
    let legacy = node.create_space("plain").await?;
    invite.space_id = legacy.id();
    let error = node.join_space_v2(invite).await.err().context("the v2 join must be refused")?;
    assert!(format!("{error:#}").contains("unencrypted space"), "{error:#}");
    assert!(node.space(legacy.id())?.is_legacy());
    node.shutdown().await?;
    other.shutdown().await
}

#[tokio::test]
async fn a_v2_join_is_refused_over_a_stored_space_that_failed_to_load() -> Result<()> {
    let (other, _other_dir, invite) = v2_invite("other").await?;
    let (node, _dir) = fresh("member").await?;
    let path = node.storage()?.invite_path(invite.space_id);
    node.storage()?.save_invite(invite.space_id, b"junk".to_vec()).await?;
    assert!(node.join_space_v2(invite.clone()).await.is_err());
    assert_eq!(tokio::fs::read(&path).await?, b"junk", "the stored invite is left as it was");
    assert!(node.space(invite.space_id).is_err());
    node.shutdown().await?;
    other.shutdown().await
}

#[tokio::test]
async fn a_leftover_space_dir_is_deleted_before_a_v2_join() -> Result<()> {
    let (other, _other_dir, invite) = v2_invite("other").await?;
    let (node, _dir) = fresh("member").await?;
    let group = node.storage()?.space_dir(invite.space_id).join("fs").join("group.bin");
    tokio::fs::create_dir_all(group.parent().context("fs dir")?).await?;
    tokio::fs::write(&group, b"leftover").await?;
    let space = node.join_space_v2(invite.clone()).await?;
    assert_eq!(space.group_admin().map(|admin| *admin.as_bytes()), Some(invite.admin));
    assert_ne!(space.group_admin(), space.author(), "the joiner is a new pending device");
    assert_ne!(tokio::fs::read(&group).await?, b"leftover", "the leftover state was replaced");
    node.shutdown().await?;
    other.shutdown().await
}

#[tokio::test]
async fn a_failed_v2_join_cleans_up_so_the_next_join_works() -> Result<()> {
    let (other, _other_dir, invite) = v2_invite("other").await?;
    let (node, _dir) = fresh("member").await?;
    let mut bad = invite.clone();
    bad.info_ticket = "junk".into();
    assert!(node.join_space_v2(bad).await.is_err());
    assert!(!tokio::fs::try_exists(node.storage()?.invite_path(invite.space_id)).await?, "the stored invite of a failed join is deleted");
    assert!(!tokio::fs::try_exists(node.storage()?.space_dir(invite.space_id)).await?, "the space dir of a failed join is deleted");
    assert!(node.space(invite.space_id).is_err());
    node.join_space_v2(invite.clone()).await?;
    assert!(node.space(invite.space_id).is_ok());
    node.shutdown().await?;
    other.shutdown().await
}

#[tokio::test]
async fn removing_a_broken_entry_is_refused_while_its_space_is_loaded() -> Result<()> {
    let (node, _dir) = fresh("admin").await?;
    let space = node.create_space_v2("vault").await?;
    node.persist_space(&space).await?;
    list_broken(&node, &space.create_space_invite().await?, false);
    assert!(node.remove_broken_space(space.id()).await.is_err());
    assert!(tokio::fs::try_exists(node.storage()?.invite_path(space.id())).await?, "a loaded space keeps its storage");
    assert!(node.space(space.id()).is_ok());
    assert_eq!(broken_ids(&node), [space.id()]);
    node.shutdown().await
}

#[tokio::test]
async fn a_failed_rejoin_lists_the_broken_space_again() -> Result<()> {
    let (other, _other_dir, mut invite) = v2_invite("other").await?;
    invite.info_ticket = "junk".into();
    let (node, _dir) = fresh("member").await?;
    list_broken(&node, &invite, false);
    assert!(node.rejoin_broken_space(invite.space_id).await.is_err());
    assert_eq!(node.snapshot().await.broken.iter().map(|view| view.id).collect::<Vec<_>>(), [invite.space_id]);
    assert!(node.space(invite.space_id).is_err());
    node.shutdown().await?;
    other.shutdown().await
}

#[tokio::test]
async fn a_stored_v2_space_loads_once_and_is_announced_once() -> Result<()> {
    let (node, dir) = fresh("admin").await?;
    let space = node.create_space_v2("vault").await?;
    let id = space.id();
    node.persist_space(&space).await?;
    drop(space);
    let node = restart(node, dir.path()).await?;
    let mut events = node.subscribe_events();
    let loaded = node.load_spaces().await?;
    assert_eq!(loaded.iter().map(Space::id).collect::<Vec<_>>(), [id]);
    assert!(node.snapshot().await.broken.is_empty(), "a cleanly stopped space reopens");
    let mut added = 0;
    while let Ok(event) = events.try_recv() {
        added += usize::from(matches!(event, AppEvent::SpaceAdded { space_id, .. } if space_id == id));
    }
    assert_eq!(added, 1, "the loaded v2 space is added once");
    assert_eq!(node.spaces().len(), 1);
    node.shutdown().await
}

#[tokio::test]
async fn a_shutdown_closes_the_group_even_while_a_space_handle_is_held() -> Result<()> {
    let (node, dir) = fresh("admin").await?;
    let held = node.create_space_v2("vault").await?;
    node.persist_space(&held).await?;
    let node = restart(node, dir.path()).await?;
    let loaded = node.load_spaces().await?;
    assert_eq!(loaded.iter().map(Space::id).collect::<Vec<_>>(), [held.id()]);
    assert!(node.snapshot().await.broken.is_empty(), "the group state was released by the shutdown");
    drop(held);
    node.shutdown().await
}

async fn within<F, Fut>(mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while tokio::time::Instant::now() < deadline {
        if check().await {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn removing_an_archive_room_drops_its_unread_flag() -> Result<()> {
    let (node, _dir) = fresh("admin").await?;
    let space = node.create_space_v2("vault").await?;
    let device = space.writable_author()?;
    let room = space.create_archive_room(&node, device, "vault", 1, vec![device]).await?.context("the admin is a shareholder")?.id;
    let ready = within(|| async {
        node.snapshot().await.spaces.iter().any(|s| s.archives.get(&room).is_some_and(|view| view.status == crate::events::ArchiveStatus::Unlocked))
    })
    .await;
    assert!(ready, "the single shareholder never finished its key generation");

    let other = iroh_docs::Author::from_bytes(&rand::random()).id().to_string();
    let message = crate::room::MessageView {
        id: Uuid::new_v4(),
        message: crate::room::Message { author: other, content: crate::room::MessageContent::Text { text: "hi".into() }, sent_at: 1 },
    };
    space.room(room).await?.deliver(message, &node.events, space.id()).await;
    assert!(within(|| async { node.snapshot().await.unread.contains(&room) }).await, "a message from another device turns the room unread");

    node.remove_archive_room(space.id(), room).await?;
    assert!(within(|| async { !node.snapshot().await.unread.contains(&room) }).await, "the removed room's read entry is dropped");
    node.shutdown().await
}

#[tokio::test]
async fn removing_a_broken_space_drops_its_unread_state() -> Result<()> {
    let (node, dir) = fresh("admin").await?;
    let space = node.create_space_v2("vault").await?;
    let id = space.id();
    node.persist_space(&space).await?;
    let room = space.create_room(&node, space.writable_author()?, "general").await?;
    let other = iroh_docs::Author::from_bytes(&rand::random()).id().to_string();
    let message = crate::room::MessageView {
        id: Uuid::new_v4(),
        message: crate::room::Message { author: other, content: crate::room::MessageContent::Text { text: "hi".into() }, sent_at: 1 },
    };
    room.deliver(message, &node.events, id).await;
    assert!(within(|| async { node.snapshot().await.unread.contains(&room.id) }).await, "a message from another device turns the room unread");
    let group = node.storage()?.space_dir(id).join("fs").join("group.bin");
    let room = room.id;
    drop(space);

    let node = restart(node, dir.path()).await?;
    tokio::fs::remove_file(group).await?;
    node.load_spaces().await?;
    let snapshot = node.snapshot().await;
    assert_eq!(snapshot.broken.iter().map(|view| (view.id, view.admin)).collect::<Vec<_>>(), [(id, true)]);
    assert!(snapshot.unread.contains(&room), "the broken space's room is still unread before the removal");

    node.remove_broken_space(id).await?;
    assert!(!node.snapshot().await.unread.contains(&room), "removing the broken space drops its unread state");
    let node = restart(node, dir.path()).await?;
    assert!(!node.snapshot().await.unread.contains(&room), "the dropped unread state stays dropped after a restart");
    node.shutdown().await
}

async fn store_broken(node: &Node, broken: impl FnOnce(Uuid, &[u8; 32]) -> Result<Vec<u8>>) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let encrypted = broken(id, &node.local_storage_key())?;
    node.storage()?.save_invite(id, encrypted).await?;
    Ok(id)
}

async fn loads_past_a_broken_space(broken: impl FnOnce(Uuid, &[u8; 32]) -> Result<Vec<u8>>) -> Result<()> {
    let (other, _other_dir) = fresh("other").await?;
    let relayed = other.create_space("relayed").await?;
    let (node, dir) = fresh("loader").await?;
    let legacy = node.create_space("plain").await?;
    node.persist_space(&legacy).await?;
    let relay = node.join_space_relay(relayed.create_relay_invite().await?).await?;
    node.persist_space(&relay).await?;
    let broken = store_broken(&node, broken).await?;

    let node = restart(node, dir.path()).await?;
    let mut events = node.subscribe_events();
    let mut loaded: Vec<Uuid> = node.load_spaces().await?.iter().map(Space::id).collect();
    loaded.sort();
    let mut expected = vec![legacy.id(), relay.id()];
    expected.sort();
    assert_eq!(loaded, expected, "the broken space is skipped and every other one loads");
    let mut listed: Vec<Uuid> = node.spaces().iter().map(Space::id).collect();
    listed.sort();
    assert_eq!(listed, expected);
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, AppEvent::SpaceAdded { space_id, .. } if space_id == broken), "a space that failed to build is never announced");
    }
    assert!(tokio::fs::try_exists(node.storage()?.invite_path(broken)).await?, "a skipped space keeps its storage, so the next start tries again");
    assert!(broken_ids(&node).is_empty(), "only v2 spaces are listed as broken");
    node.shutdown().await?;
    other.shutdown().await
}

#[tokio::test]
async fn a_stored_relay_space_that_cannot_be_built_is_skipped_and_the_others_load() -> Result<()> {
    loads_past_a_broken_space(|id, key| {
        let invite = RelayInvite { space_id: id, space_name: "broken".into(), info_ticket: "garbage".into(), member_ticket: "garbage".into(), push_key: None };
        invite.serialize_invite_encrypted(key)
    })
    .await
}

#[tokio::test]
async fn a_stored_member_space_that_cannot_be_built_is_skipped_and_the_others_load() -> Result<()> {
    loads_past_a_broken_space(|id, key| {
        let invite = Invite { space_id: id, space_name: "broken".into(), info_ticket: "garbage".into(), member_ticket: "garbage".into(), space_key: [7; 32] };
        invite.serialize_invite_encrypted(key)
    })
    .await
}
