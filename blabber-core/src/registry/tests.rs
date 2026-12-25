use super::*;
use crate::{Identity, Node};
use tempfile::TempDir;

async fn local_node() -> Result<(Node, TempDir)> {
    let dir = tempfile::tempdir()?;
    let mut node = Node::new(Identity::new("registry"));
    node.open_storage(dir.path())?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    Ok((node, dir))
}

async fn space(node: &Node, id: Uuid, name: &str) -> Result<Space> {
    let docs = node.docs.as_ref().ok_or_else(|| anyhow!("docs"))?;
    let blobs = node.blobs.clone().ok_or_else(|| anyhow!("blobs"))?;
    let endpoint = node.endpoint.as_ref().ok_or_else(|| anyhow!("endpoint"))?.id().to_string();
    let author = docs.author_create().await?;
    Space::new(docs, blobs, id, author, endpoint, "me".into(), name).await
}

fn names(registry: &SpaceRegistry) -> Vec<String> {
    registry.list().iter().map(|space| space.name().to_string()).collect()
}

#[tokio::test]
async fn an_empty_registry_finds_nothing_and_names_the_missing_id() {
    let registry = SpaceRegistry::default();
    let id = Uuid::new_v4();
    assert_eq!(registry.get(id).err().unwrap().to_string(), format!("space {id} not found"));
    assert!(registry.find(id).is_none());
    assert!(registry.list().is_empty());
    assert!(registry.remove(id).is_none());
}

#[tokio::test]
async fn spaces_are_listed_in_insertion_order_and_found_by_id() -> Result<()> {
    let (node, _dir) = local_node().await?;
    let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let registry = SpaceRegistry::default();
    registry.insert(space(&node, a, "alpha").await?);
    registry.insert(space(&node, b, "beta").await?);
    registry.insert(space(&node, c, "gamma").await?);
    assert_eq!(names(&registry), ["alpha", "beta", "gamma"]);
    assert_eq!(registry.get(b)?.name(), "beta");
    assert_eq!(registry.find(c).map(|space| space.id()), Some(c));
    assert!(registry.find(Uuid::new_v4()).is_none());
    Ok(())
}

#[tokio::test]
async fn inserting_a_known_id_replaces_it_in_place() -> Result<()> {
    let (node, _dir) = local_node().await?;
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let registry = SpaceRegistry::default();
    registry.insert(space(&node, a, "alpha").await?);
    registry.insert(space(&node, b, "beta").await?);
    registry.insert(space(&node, a, "renamed").await?);
    assert_eq!(names(&registry), ["renamed", "beta"]);
    assert_eq!(registry.get(a)?.name(), "renamed");
    Ok(())
}

#[tokio::test]
async fn remove_takes_out_only_that_space_once() -> Result<()> {
    let (node, _dir) = local_node().await?;
    let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let registry = SpaceRegistry::default();
    for (id, name) in [(a, "alpha"), (b, "beta"), (c, "gamma")] {
        registry.insert(space(&node, id, name).await?);
    }
    assert_eq!(registry.remove(b).map(|space| space.name().to_string()), Some("beta".to_string()));
    assert_eq!(names(&registry), ["alpha", "gamma"]);
    assert!(registry.remove(b).is_none());
    assert!(registry.get(b).is_err());
    Ok(())
}

#[tokio::test]
async fn clones_share_one_list() -> Result<()> {
    let (node, _dir) = local_node().await?;
    let id = Uuid::new_v4();
    let registry = SpaceRegistry::default();
    let clone = registry.clone();
    clone.insert(space(&node, id, "shared").await?);
    assert_eq!(registry.get(id)?.name(), "shared");
    registry.remove(id);
    assert!(clone.list().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_thread_that_panicked_holding_the_lock_does_not_break_the_registry() -> Result<()> {
    let (node, _dir) = local_node().await?;
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let registry = SpaceRegistry::default();
    registry.insert(space(&node, a, "alpha").await?);
    let holder = registry.clone();
    let panicked = std::thread::spawn(move || {
        let _guard = holder.spaces.write().unwrap();
        panic!("poisoning the registry lock");
    })
    .join();
    assert!(panicked.is_err());
    assert!(registry.spaces.is_poisoned());
    assert_eq!(names(&registry), ["alpha"]);
    assert_eq!(registry.find(a).map(|space| space.id()), Some(a));
    assert_eq!(registry.get(a)?.name(), "alpha");
    registry.insert(space(&node, b, "beta").await?);
    assert_eq!(names(&registry), ["alpha", "beta"]);
    assert!(registry.remove(a).is_some());
    assert_eq!(names(&registry), ["beta"]);
    Ok(())
}
