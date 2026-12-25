use super::*;
use std::time::Duration;

use blabber_core::{AppEvent, Identity};
use iroh::Endpoint;
use iroh::endpoint::presets;
use tempfile::TempDir;

use crate::access::SlotPolicy;
use crate::push::protocol::{Reply, Request, send_request};
use crate::push::store::{Registration, TokenStore};
use crate::space_manager::SpaceManager;

async fn local_node(dir: &Path, router: bool) -> Result<Node> {
    let mut node = Node::new(Identity::new("push-root"));
    node.open_storage(dir)?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    if router {
        node.create_router().await?;
    }
    node.start_presence()?;
    node.start_read_tracking().await?;
    Ok(node)
}

fn reg(author: &str, token: &str) -> Registration {
    Registration { author_id: author.into(), platform: Platform::Ios, device_token: token.into() }
}

#[derive(Clone, Default)]
struct Fake {
    sent: Arc<StdMutex<Vec<(String, PushPayload)>>>,
}

impl PushSender for Fake {
    async fn send(&self, _platform: Platform, device_token: &str, payload: PushPayload) -> SendOutcome {
        self.sent.lock().unwrap().push((device_token.to_string(), payload));
        SendOutcome::Delivered
    }
}

#[tokio::test]
async fn refreshing_keeps_exactly_the_push_keys_of_the_nodes_spaces() -> Result<()> {
    let dir = TempDir::new()?;
    let node = local_node(dir.path(), false).await?;
    let legacy = node.create_space("legacy").await?;
    let encrypted = node.create_space_v2("encrypted").await?;
    let gone = Uuid::new_v4();
    let keys = PushKeys { keys: StdMutex::new(HashMap::from([(gone, [1; 32])])) };

    assert_eq!(keys.get(legacy.id()), None);
    keys.refresh(&node);
    assert!(legacy.push_key().is_some());
    assert_eq!(keys.get(legacy.id()), legacy.push_key());
    assert_eq!(keys.get(encrypted.id()), None);
    assert_eq!(keys.get(gone), None);
    node.shutdown().await
}

#[tokio::test]
async fn mounting_loads_the_token_store_under_push_and_serves_the_registration_protocol() -> Result<()> {
    let dir = TempDir::new()?;
    let data = dir.path().join("data");
    let space = Uuid::new_v4();
    TokenStore::open(&data.join("push").join("tokens.bin"))?.register(space, reg("bob", "kept"))?;

    let mut node = local_node(&data, false).await?;
    let push = Push::mount(&mut node, &data)?;
    assert_eq!(push.store.for_space(space), vec![reg("bob", "kept")]);
    node.create_router().await?;

    let client = Endpoint::builder(presets::Minimal).bind().await?;
    let request = Request::Unregister { space_id: space, device_token: "kept".into(), proof: [0; 32] };
    let addr = node.endpoint.as_ref().unwrap().addr();
    let reply = tokio::time::timeout(Duration::from_secs(20), send_request(&client, addr, &request)).await??;
    assert!(matches!(reply, Reply::Rejected(_)), "{reply:?}");
    assert_eq!(push.store.for_space(space), vec![reg("bob", "kept")]);

    assert!(Push::mount(&mut node, &data).is_err());
    client.close().await;
    node.shutdown().await
}

#[tokio::test]
async fn mounting_fails_on_a_corrupt_token_store() -> Result<()> {
    let dir = TempDir::new()?;
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("push"))?;
    std::fs::write(data.join("push").join("tokens.bin"), [0xff; 3])?;
    let mut node = local_node(&data, false).await?;
    assert!(Push::mount(&mut node, &data).is_err());
    node.shutdown().await
}

#[tokio::test]
async fn starting_refreshes_the_keys_after_a_detach_and_dispatches_relay_activity() -> Result<()> {
    let dir = TempDir::new()?;
    let data = dir.path().join("data");
    let mut node = local_node(&data, false).await?;
    let push = Push::mount(&mut node, &data)?;
    node.create_router().await?;
    let space = node.create_space("relayed").await?;
    let (keys, store) = (push.keys.clone(), push.store.clone());
    store.register(space.id(), reg("bob", "bob-token"))?;

    let mut manager = NodeSpaceManager::new(node, SlotPolicy::new(None));
    let fake = Fake::default();
    push.start(&mut manager, fake.clone());
    assert!(space.push_key().is_some());
    assert_eq!(keys.get(space.id()), space.push_key());

    let room = Uuid::new_v4();
    manager.node().events.send(AppEvent::RelayActivity { space_id: space.id(), room_id: room, author_id: "alice".into() })?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while fake.sent.lock().unwrap().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*fake.sent.lock().unwrap(), vec![("bob-token".to_string(), PushPayload { space_id: space.id(), room_id: room })]);

    manager.detach(space.id()).await?;
    assert_eq!(keys.get(space.id()), None);
    manager.into_node().shutdown().await
}
