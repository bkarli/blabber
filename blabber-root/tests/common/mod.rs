#![allow(dead_code)]

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use blabber_core::{Identity, Node};
use blabber_root::config::Config;
use blabber_root::root_node::RootNode;
use tempfile::TempDir;
use uuid::Uuid;

pub const ROOT_NAME: &str = "test-root";
pub const PASSWORD: &str = "test-password";

pub type TestNode = (Node, TempDir);

pub async fn member_node(name: &str) -> Result<(Node, TempDir)> {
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

pub async fn restartable_member(dir: &Path, name: &str) -> Result<Node> {
    let path = dir.join("identity.bin");
    if !path.exists() {
        Identity::new(name).store("password", &path)?;
    }
    let mut node = Node::new(Identity::load_from_disk(&path, "password")?);
    node.run(dir).await?;
    Ok(node)
}

pub fn root_config(dir: &Path, max_spaces: Option<usize>) -> Result<Config> {
    let password_file = dir.join("password");
    std::fs::write(&password_file, format!("{PASSWORD}\n"))?;
    Ok(Config {
        display_name: ROOT_NAME.to_string(),
        data_dir: dir.join("data"),
        password_file,
        invites: Vec::new(),
        max_spaces,
        push: None,
    })
}

pub fn spaces_dir(config: &Config) -> PathBuf {
    config.data_dir.join("spaces").join(ROOT_NAME)
}

pub fn root_storage_key(config: &Config) -> Result<[u8; 32]> {
    let identity = Identity::load_from_disk(config.data_dir.join("identity.bin"), PASSWORD)?;
    Ok(*Node::new(identity).local_storage_key())
}

pub async fn relay_ticket(member: &Node, name: &str) -> Result<(Uuid, String)> {
    let space = member.create_space(name).await?;
    let ticket = space.create_relay_invite().await?.serialize_invite()?;
    Ok((space.id(), ticket))
}

pub async fn listed(root: &RootNode) -> Vec<Uuid> {
    use blabber_root::space_manager::SpaceManager;
    root.manager().list().await.into_iter().map(|s| s.id).collect()
}

pub async fn eventually<F, Fut>(timeout: Duration, mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if check().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
