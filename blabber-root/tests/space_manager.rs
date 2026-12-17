use std::path::Path;

use anyhow::Result;
use blabber_core::{Identity, Node};
use blabber_root::config::Config;
use blabber_root::root_node::RootNode;
use blabber_root::space_manager::{Attached, SpaceManager};
use tempfile::TempDir;

/// A member node that can create spaces and hand out relay tickets.
async fn member_node(name: &str) -> Result<(Node, TempDir)> {
    let dir = tempfile::tempdir()?;
    let mut node = Node::new(Identity::new(name));
    node.open_storage(dir.path())?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    node.create_router().await?;
    node.start_presence()?;
    node.start_read_tracking().await?;
    Ok((node, dir))
}

fn root_config(dir: &Path, max_spaces: Option<usize>) -> Result<Config> {
    let password_file = dir.join("password");
    std::fs::write(&password_file, "test-password\n")?;
    Ok(Config {
        display_name: "test-root".to_string(),
        data_dir: dir.join("data"),
        password_file,
        invites: Vec::new(),
        max_spaces,
        push: None,
    })
}

async fn relay_ticket(member: &Node, name: &str) -> Result<(uuid::Uuid, String)> {
    let space = member.create_space(name).await?;
    let ticket = space.create_relay_invite().await?.serialize_invite()?;
    Ok((space.id(), ticket))
}

#[tokio::test]
async fn attach_respects_slot_limit_and_is_idempotent() -> Result<()> {
    let (alice, _alice_dir) = member_node("SlotAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let root = RootNode::start(&root_config(root_dir.path(), Some(1))?).await?;

    let (first_id, first) = relay_ticket(&alice, "first").await?;
    let (_, second) = relay_ticket(&alice, "second").await?;

    assert_eq!(root.manager().attach(&first).await?, Attached::Joined(first_id));
    assert_eq!(root.manager().attach(&first).await?, Attached::AlreadyAttached(first_id));

    let refused = root.manager().attach(&second).await;
    assert!(refused.is_err(), "a second space must be refused with max_spaces = 1");

    let listed: Vec<_> = root.manager().list().await.into_iter().map(|s| s.id).collect();
    assert_eq!(listed, vec![first_id], "the refused space must not have been joined");

    root.shutdown().await
}

#[tokio::test]
async fn member_invites_are_refused() -> Result<()> {
    let (alice, _alice_dir) = member_node("RefuseAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let root = RootNode::start(&root_config(root_dir.path(), None)?).await?;

    let space = alice.create_space("members only").await?;
    let member_ticket = space.create_invite().await?.serialize_invite()?;
    assert!(root.manager().attach(&member_ticket).await.is_err());
    assert!(root.manager().list().await.is_empty());

    root.shutdown().await
}

#[tokio::test]
async fn detached_space_is_not_reloaded_after_restart() -> Result<()> {
    let (alice, _alice_dir) = member_node("DetachAlice").await?;
    let root_dir = tempfile::tempdir()?;
    let config = root_config(root_dir.path(), None)?;

    let (keep_id, keep) = relay_ticket(&alice, "keep").await?;
    let (drop_id, dropped) = relay_ticket(&alice, "drop").await?;

    let root = RootNode::start(&config).await?;
    root.manager().attach(&keep).await?;
    root.manager().attach(&dropped).await?;
    root.manager().detach(drop_id).await?;

    let listed: Vec<_> = root.manager().list().await.into_iter().map(|s| s.id).collect();
    assert_eq!(listed, vec![keep_id]);
    root.shutdown().await?;

    // same data dir and password: the kept space comes back, the detached one doesn't
    let root = RootNode::start(&config).await?;
    let listed: Vec<_> = root.manager().list().await.into_iter().map(|s| s.id).collect();
    assert_eq!(listed, vec![keep_id], "only the kept space may be reloaded");

    root.shutdown().await
}
