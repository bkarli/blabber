mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use anyhow::Result;
use blabber_core::invite::RelayInvite;
use blabber_root::root_node::RootNode;
use blabber_root::space_manager::{Attached, SpaceManager, SpaceStatus};
use common::{eventually, listed, member_node, relay_ticket, root_config, root_storage_key, spaces_dir};
use uuid::Uuid;

fn root_endpoint(root: &RootNode) -> String {
    root.manager().node().endpoint.as_ref().unwrap().id().to_string()
}

fn write_stored_invite(config: &blabber_root::config::Config, space_id: Uuid, bytes: &[u8]) -> Result<()> {
    let meta = spaces_dir(config).join(space_id.to_string()).join("meta");
    std::fs::create_dir_all(&meta)?;
    std::fs::write(meta.join("invite.txt"), bytes)?;
    Ok(())
}

#[tokio::test]
async fn a_v2_invite_and_garbage_are_refused_and_a_padded_relay_ticket_joins() -> Result<()> {
    let (alice, _alice_dir) = member_node("PaddedAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let root = RootNode::start(&root_config(root_dir.path(), None)?).await?;

    let v2 = alice.create_space_v2("encrypted").await?;
    let v2_member_invite = v2.create_space_invite().await?.serialize_invite()?;
    for ticket in [v2_member_invite.as_str(), "garbage", ""] {
        let error = format!("{:#}", root.manager().attach(ticket).await.err().expect("must be refused"));
        assert!(error.contains("not a relay invite ticket"), "{error}");
    }
    assert!(listed(&root).await.is_empty());

    let (id, ticket) = relay_ticket(&alice, "padded").await?;
    assert_eq!(root.manager().attach(&format!("\n  {ticket}  \n")).await?, Attached::Joined(id));
    assert_eq!(listed(&root).await, vec![id]);
    root.shutdown().await
}

#[tokio::test]
async fn the_list_is_sorted_by_id_and_counts_rooms_and_call_rooms() -> Result<()> {
    let (alice, _alice_dir) = member_node("ListAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let root = RootNode::start(&root_config(root_dir.path(), None)?).await?;

    let mut spaces = Vec::new();
    for (index, (rooms, call_rooms)) in [(2usize, 1usize), (0, 0), (1, 3)].into_iter().enumerate() {
        let space = alice.create_space(format!("space {index}")).await?;
        let author = space.writable_author()?;
        for room in 0..rooms {
            space.create_room(&alice, author, format!("room {room}")).await?;
        }
        for call_room in 0..call_rooms {
            space.create_call_room(&alice, author, format!("call {call_room}")).await?;
        }
        let invite = space.create_relay_invite().await?;
        spaces.push((space.id(), String::new(), rooms, call_rooms, invite));
    }
    spaces.sort_by_key(|(id, ..)| std::cmp::Reverse(*id));
    for ((_, name, .., invite), letter) in spaces.iter_mut().zip(["a", "b", "c"]) {
        *name = letter.to_string();
        invite.space_name = letter.to_string();
        root.manager().attach(&invite.serialize_invite()?).await?;
    }
    spaces.reverse();
    let expected: Vec<SpaceStatus> = spaces
        .iter()
        .map(|(id, name, rooms, call_rooms, _)| SpaceStatus { id: *id, name: name.clone(), rooms: *rooms, call_rooms: *call_rooms })
        .collect();
    let matched = eventually(Duration::from_secs(30), || async { root.manager().list().await == expected }).await;
    assert!(matched, "list {:?} never became {expected:?}", root.manager().list().await);
    root.shutdown().await
}

#[tokio::test]
async fn an_unreadable_stored_invite_is_skipped_at_start() -> Result<()> {
    let (alice, _alice_dir) = member_node("UnreadableAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let config = root_config(root_dir.path(), None)?;
    let (kept, ticket) = relay_ticket(&alice, "kept").await?;

    let root = RootNode::start(&config).await?;
    root.manager().attach(&ticket).await?;
    root.shutdown().await?;

    write_stored_invite(&config, Uuid::new_v4(), b"not encrypted with this node's key")?;
    let root = RootNode::start(&config).await?;
    assert_eq!(listed(&root).await, vec![kept]);
    root.shutdown().await
}

#[tokio::test]
async fn a_stored_relay_space_that_cannot_load_is_skipped_at_start() -> Result<()> {
    let (alice, _alice_dir) = member_node("BrokenStoreAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let config = root_config(root_dir.path(), None)?;
    let (kept, ticket) = relay_ticket(&alice, "kept").await?;

    let root = RootNode::start(&config).await?;
    root.manager().attach(&ticket).await?;
    root.shutdown().await?;

    let broken = Uuid::new_v4();
    let invite = RelayInvite {
        space_id: broken,
        space_name: "broken".to_string(),
        info_ticket: "garbage".to_string(),
        member_ticket: "garbage".to_string(),
        push_key: None,
    };
    write_stored_invite(&config, broken, &invite.serialize_invite_encrypted(&root_storage_key(&config)?)?)?;

    let started = RootNode::start(&config).await;
    let root = started.unwrap_or_else(|e| panic!("one broken stored space must not stop the start: {e:#}"));
    assert_eq!(listed(&root).await, vec![kept]);
    root.shutdown().await
}

#[tokio::test]
async fn stored_spaces_load_past_a_lowered_slot_limit_but_no_new_one_attaches() -> Result<()> {
    let (alice, _alice_dir) = member_node("LoweredAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let (first, first_ticket) = relay_ticket(&alice, "first").await?;
    let (second, second_ticket) = relay_ticket(&alice, "second").await?;
    let (_, third_ticket) = relay_ticket(&alice, "third").await?;

    let root = RootNode::start(&root_config(root_dir.path(), None)?).await?;
    root.manager().attach(&first_ticket).await?;
    root.manager().attach(&second_ticket).await?;
    root.shutdown().await?;

    let root = RootNode::start(&root_config(root_dir.path(), Some(1))?).await?;
    let mut expected = vec![first, second];
    expected.sort();
    assert_eq!(listed(&root).await, expected, "max_spaces is not applied to stored spaces");
    let error = format!("{:#}", root.manager().attach(&third_ticket).await.err().expect("no free slot"));
    assert!(error.contains("slot limit reached: 2 of 1"), "{error}");
    assert_eq!(listed(&root).await, expected);
    root.shutdown().await
}

#[tokio::test]
async fn a_reload_attaches_new_tickets_and_detaches_spaces_whose_ticket_was_removed() -> Result<()> {
    let (alice, _alice_dir) = member_node("ReloadAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let (first, first_ticket) = relay_ticket(&alice, "first").await?;
    let (second, second_ticket) = relay_ticket(&alice, "second").await?;

    let mut config = root_config(root_dir.path(), None)?;
    config.invites = vec![first_ticket, "garbage".to_string()];
    let root = RootNode::start(&config).await?;
    assert_eq!(listed(&root).await, vec![first], "config invites attach at start");

    config.invites = vec![second_ticket];
    root.reload(&config).await;
    assert_eq!(listed(&root).await, vec![second], "a reload attaches new tickets and detaches the space whose ticket is gone");
    root.shutdown().await
}

fn config_spaces(config: &blabber_root::config::Config) -> String {
    std::fs::read_to_string(config.data_dir.join("config_spaces")).unwrap_or_default()
}

#[tokio::test]
async fn removing_a_config_ticket_detaches_its_space_but_never_one_attached_through_the_api() -> Result<()> {
    let (alice, _alice_dir) = member_node("DesiredAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let (from_config, config_ticket) = relay_ticket(&alice, "from config").await?;
    let (from_api, api_ticket) = relay_ticket(&alice, "from api").await?;
    let mut both = vec![from_config, from_api];
    both.sort();

    let mut config = root_config(root_dir.path(), None)?;
    config.invites = vec![config_ticket.clone()];
    let root = RootNode::start(&config).await?;
    assert_eq!(root.manager().attach(&api_ticket).await?, Attached::Joined(from_api));
    assert_eq!(config_spaces(&config), format!("{from_config}\n"), "only the config's space is recorded");

    config.invites = vec![api_ticket.clone()];
    root.reload(&config).await;
    assert_eq!(listed(&root).await, vec![from_api], "the config's space is detached once its ticket is gone");
    assert!(!spaces_dir(&config).join(from_config.to_string()).exists());
    assert_eq!(config_spaces(&config), "", "a ticket for a space the API attached doesn't make it the config's");

    config.invites = vec![config_ticket.clone()];
    root.reload(&config).await;
    assert_eq!(listed(&root).await, both);
    config.invites = vec!["garbage".to_string()];
    root.reload(&config).await;
    assert_eq!(listed(&root).await, both, "an unparsable ticket detaches nothing that round");
    config.invites = Vec::new();
    root.reload(&config).await;
    assert_eq!(listed(&root).await, vec![from_api], "the space attached through the API is never detached by the config");
    root.shutdown().await
}

#[tokio::test]
async fn a_ticket_removed_while_the_root_node_was_down_detaches_its_space_at_the_next_start() -> Result<()> {
    let (alice, _alice_dir) = member_node("DownAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let (from_config, config_ticket) = relay_ticket(&alice, "from config").await?;
    let (from_api, api_ticket) = relay_ticket(&alice, "from api").await?;
    let (unrecorded, unrecorded_ticket) = relay_ticket(&alice, "unrecorded").await?;

    let mut config = root_config(root_dir.path(), None)?;
    config.invites = vec![config_ticket.clone()];
    let root = RootNode::start(&config).await?;
    root.manager().attach(&api_ticket).await?;
    assert_eq!(config_spaces(&config), format!("{from_config}\n"));
    root.shutdown().await?;

    config.invites = Vec::new();
    let root = RootNode::start(&config).await?;
    assert_eq!(listed(&root).await, vec![from_api], "the ticket was removed while the root node was down");
    root.manager().attach(&unrecorded_ticket).await?;
    root.shutdown().await?;

    std::fs::remove_file(config.data_dir.join("config_spaces"))?;
    config.invites = vec![unrecorded_ticket.clone()];
    let root = RootNode::start(&config).await?;
    assert_eq!(config_spaces(&config), format!("{unrecorded}\n"), "without a record the attached spaces of the config's tickets count as the config's");
    config.invites = Vec::new();
    root.reload(&config).await;
    assert_eq!(listed(&root).await, vec![from_api]);
    root.shutdown().await
}

#[tokio::test]
async fn detach_removes_the_space_from_the_list_and_the_disk_and_it_can_be_attached_again() -> Result<()> {
    let (alice, _alice_dir) = member_node("ReattachAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let config = root_config(root_dir.path(), None)?;
    let (id, ticket) = relay_ticket(&alice, "again").await?;
    let space_dir = spaces_dir(&config).join(id.to_string());

    let root = RootNode::start(&config).await?;
    let endpoint = root_endpoint(&root);
    assert_eq!(root.manager().attach(&ticket).await?, Attached::Joined(id));
    assert!(space_dir.join("meta").join("invite.txt").exists(), "an attached space is stored");

    root.manager().detach(id).await?;
    assert!(listed(&root).await.is_empty());
    assert!(!space_dir.exists(), "a detached space is deleted from data_dir");
    assert!(root.manager().detach(id).await.is_err(), "a second detach finds nothing");

    assert_eq!(root.manager().attach(&ticket).await?, Attached::Joined(id));
    assert_eq!(listed(&root).await, vec![id]);
    root.shutdown().await?;

    let root = RootNode::start(&config).await?;
    assert_eq!(root_endpoint(&root), endpoint, "a restart keeps the identity");
    assert_eq!(listed(&root).await, vec![id], "the re-attached space comes back after a restart");
    root.shutdown().await
}

#[tokio::test]
async fn a_detached_root_node_disappears_from_the_members_list() -> Result<()> {
    let (alice, _alice_dir) = member_node("TombstoneAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let root = RootNode::start(&root_config(root_dir.path(), None)?).await?;
    let space = alice.create_space("tombstone").await?;
    let ticket = space.create_relay_invite().await?.serialize_invite()?;
    let endpoint = root_endpoint(&root);

    let lists_root = || async {
        space.list_members().await.unwrap_or_default().iter().any(|m| m.is_relay && m.endpoint_id == endpoint)
    };
    root.manager().attach(&ticket).await?;
    assert!(eventually(Duration::from_secs(30), lists_root).await, "the member never saw the root node's relay/ record");

    root.manager().detach(space.id()).await?;
    let gone = eventually(Duration::from_secs(30), || async { !lists_root().await }).await;
    assert!(gone, "the relay/ tombstone never reached the member");
    root.shutdown().await
}

#[tokio::test]
async fn a_space_whose_invite_cannot_be_stored_is_not_left_joined() -> Result<()> {
    let (alice, _alice_dir) = member_node("PersistAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let config = root_config(root_dir.path(), None)?;
    let (id, ticket) = relay_ticket(&alice, "unsaved").await?;
    let root = RootNode::start(&config).await?;

    let spaces = spaces_dir(&config);
    std::fs::create_dir_all(&spaces)?;
    std::fs::set_permissions(&spaces, std::fs::Permissions::from_mode(0o500))?;
    if std::fs::create_dir(spaces.join("probe")).is_ok() {
        std::fs::remove_dir(spaces.join("probe"))?;
        std::fs::set_permissions(&spaces, std::fs::Permissions::from_mode(0o700))?;
        eprintln!("skipped: directory permissions are not enforced for this user");
        return root.shutdown().await;
    }
    let attached = root.manager().attach(&ticket).await;
    let after_error = listed(&root).await;
    std::fs::set_permissions(&spaces, std::fs::Permissions::from_mode(0o700))?;
    let second = root.manager().attach(&ticket).await;
    root.shutdown().await?;

    assert!(attached.is_err(), "the invite could not be stored, so the attach must fail");
    assert!(after_error.is_empty(), "a failed attach left space {id} joined: {after_error:?}");
    assert!(matches!(second, Ok(Attached::Joined(_))), "a retry must store the space: {second:?}");
    Ok(())
}

#[tokio::test]
async fn an_unusable_display_name_does_not_brick_the_identity() -> Result<()> {
    let root_dir = tempfile::tempdir()?;
    let mut config = root_config(root_dir.path(), None)?;
    config.display_name = "...".to_string();
    if let Ok(root) = RootNode::start(&config).await {
        root.shutdown().await?;
    }

    config.display_name = "fixed".to_string();
    let root = RootNode::start(&config)
        .await
        .unwrap_or_else(|e| panic!("fixing display_name must let the node start: {e:#}"));
    root.shutdown().await
}
