#![cfg(feature = "push")]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use blabber_core::push::member_request;
use blabber_core::space::Space;
use blabber_core::{Identity, Node};
use blabber_root::config::Config;
use blabber_root::push::protocol::{proof, send_request, Reply, Request};
use blabber_root::push::store::TokenStore;
use blabber_root::push::{Platform, PushPayload, PushSender, SendOutcome};
use blabber_root::root_node::RootNode;
use blabber_root::space_manager::SpaceManager;
use tempfile::TempDir;

/// Records every push; answers `Unregistered` for tokens starting with "dead".
#[derive(Clone, Default)]
struct MockSender {
    sent: Arc<Mutex<Vec<(String, PushPayload)>>>,
}

impl MockSender {
    fn sent_to(&self, token: &str) -> Vec<PushPayload> {
        self.sent.lock().unwrap().iter().filter(|(t, _)| t == token).map(|(_, p)| *p).collect()
    }
}

impl PushSender for MockSender {
    async fn send(&self, _platform: Platform, device_token: &str, payload: PushPayload) -> SendOutcome {
        self.sent.lock().unwrap().push((device_token.to_string(), payload));
        if device_token.starts_with("dead") { SendOutcome::Unregistered } else { SendOutcome::Delivered }
    }
}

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

fn root_config(dir: &Path) -> Result<Config> {
    let password_file = dir.join("password");
    std::fs::write(&password_file, "test-password\n")?;
    Ok(Config {
        display_name: "push-root".to_string(),
        data_dir: dir.join("data"),
        password_file,
        invites: Vec::new(),
        max_spaces: None,
        push: None,
    })
}

async fn register(member: &Node, space: &Space, root: &RootNode, token: &str, tamper: bool) -> Result<Reply> {
    let endpoint = member.endpoint.as_ref().unwrap();
    // the request the apps send (blabber-ffi builds it the same way)
    let mut request = member_request(space, endpoint, token, Platform::Ios, true).expect("members can register");
    if tamper {
        let Request::Register { proof, .. } = &mut request else { unreachable!() };
        proof[0] ^= 1;
    }
    let root_addr = root.manager().node().endpoint.as_ref().unwrap().addr();
    send_request(endpoint, root_addr, &request).await
}

async fn unregister(member: &Node, space: &Space, root: &RootNode, token: &str) -> Result<Reply> {
    let endpoint = member.endpoint.as_ref().unwrap();
    let request = member_request(space, endpoint, token, Platform::Ios, false).expect("members can unregister");
    let root_addr = root.manager().node().endpoint.as_ref().unwrap().addr();
    send_request(endpoint, root_addr, &request).await
}

async fn wait_for(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if check() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    check()
}

#[tokio::test]
async fn registration_requires_a_valid_membership_proof() -> Result<()> {
    let (alice, _a) = member_node("PushRegAlice").await?;
    let (mallory, _m) = member_node("PushRegMallory").await?;
    let root_dir = tempfile::tempdir()?;
    let config = root_config(root_dir.path())?;
    let root = RootNode::start_with_push(&config, MockSender::default()).await?;

    let space = alice.create_space("push reg").await?;
    root.manager().attach(&space.create_relay_invite().await?.serialize_invite()?).await?;

    assert_eq!(register(&alice, &space, &root, "good-token", false).await?, Reply::Ok);
    assert!(matches!(register(&alice, &space, &root, "bad-token", true).await?, Reply::Rejected(_)));
    assert_eq!(register(&alice, &space, &root, "gone-token", false).await?, Reply::Ok);
    assert_eq!(unregister(&alice, &space, &root, "gone-token").await?, Reply::Ok);

    // a captured proof replayed from another endpoint must fail: it binds the dialer
    let replay = Request::Register {
        space_id: space.id(),
        author_id: space.author().unwrap().to_string(),
        platform: Platform::Ios,
        device_token: "replayed-token".to_string(),
        proof: proof(&space.push_key().unwrap(), space.id(), "replayed-token", alice.endpoint.as_ref().unwrap().id()),
    };
    let root_addr = root.manager().node().endpoint.as_ref().unwrap().addr();
    let reply = send_request(mallory.endpoint.as_ref().unwrap(), root_addr, &replay).await?;
    assert!(matches!(reply, Reply::Rejected(_)), "a proof made for another endpoint must be rejected");

    root.shutdown().await?;

    let stored: Vec<_> = TokenStore::open(&config.data_dir.join("push/tokens.bin"))?
        .for_space(space.id())
        .into_iter()
        .map(|r| r.device_token)
        .collect();
    assert_eq!(stored, vec!["good-token".to_string()], "only the valid registration persists across restart");
    Ok(())
}

#[tokio::test]
async fn pushes_skip_the_sender_coalesce_and_drop_dead_tokens() -> Result<()> {
    let (alice, _a) = member_node("PushAlice").await?;
    let (bob, _b) = member_node("PushBob").await?;
    let root_dir = tempfile::tempdir()?;
    let config = root_config(root_dir.path())?;
    let sender = MockSender::default();
    let root = RootNode::start_with_push(&config, sender.clone()).await?;

    let space_a = alice.create_space("push flow").await?;
    let author_a = space_a.author().unwrap();
    let room_a = space_a.create_room(&alice, author_a, "general").await?;
    let space_b = bob.join_space(space_a.create_invite().await?).await?;
    let author_b = space_b.author().unwrap();
    root.manager().attach(&space_a.create_relay_invite().await?.serialize_invite()?).await?;

    // the relay must be watching the room before anything is sent
    let relay_space = root.manager().node().space(space_a.id())?;
    let mut found = false;
    for _ in 0..150 {
        if relay_space.rooms.lock().await.iter().any(|r| r.id == room_a.id) {
            found = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(found, "relay never discovered the room");
    let room_b = {
        let mut room = None;
        for _ in 0..150 {
            if let Some(r) = space_b.rooms.lock().await.iter().find(|r| r.id == room_a.id).cloned() {
                room = Some(r);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        room.expect("Bob never discovered the room")
    };

    assert_eq!(register(&alice, &space_a, &root, "alice-token", false).await?, Reply::Ok);
    assert_eq!(register(&bob, &space_b, &root, "bob-token", false).await?, Reply::Ok);
    assert_eq!(register(&bob, &space_b, &root, "dead-bob-token", false).await?, Reply::Ok);

    // Alice sends three messages quickly: Bob's devices get one push each, Alice none
    room_a.send_message(author_a, "one").await?;
    room_a.send_message(author_a, "two").await?;
    room_a.send_message(author_a, "three").await?;

    let expected = PushPayload { space_id: space_a.id(), room_id: room_a.id };
    assert!(wait_for(Duration::from_secs(15), || !sender.sent_to("bob-token").is_empty()).await, "Bob got no push");
    tokio::time::sleep(Duration::from_secs(3)).await; // let any extra pushes arrive
    assert_eq!(sender.sent_to("bob-token"), vec![expected], "one push for a burst within the window");
    assert!(sender.sent_to("alice-token").is_empty(), "the sender must not be notified");

    // the dead token was tried once and then forgotten
    assert_eq!(sender.sent_to("dead-bob-token").len(), 1);
    let left: Vec<_> = TokenStore::open(&config.data_dir.join("push/tokens.bin"))?
        .for_space(space_a.id())
        .into_iter()
        .map(|r| r.device_token)
        .collect();
    assert!(!left.contains(&"dead-bob-token".to_string()), "an Unregistered token must be removed");

    // Bob sends: Alice is notified
    room_b.send_message(author_b, "hi alice").await?;
    assert!(wait_for(Duration::from_secs(15), || !sender.sent_to("alice-token").is_empty()).await, "Alice got no push");
    assert_eq!(sender.sent_to("alice-token"), vec![expected]);

    root.shutdown().await
}
