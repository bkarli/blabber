use super::*;
use crate::invite::RelayInvite;
use crate::{Identity, Node};
use iroh::SecretKey;
use tempfile::TempDir;

fn id(seed: u8) -> EndpointId {
    SecretKey::from_bytes(&[seed; 32]).public()
}

const SPACE: Uuid = Uuid::from_u128(0x1234);

#[test]
fn the_proof_is_a_keyed_hash_of_space_token_length_token_and_dialer() {
    let key = [9; 32];
    let mut hasher = blake3::Hasher::new_keyed(&key);
    hasher.update(SPACE.as_bytes());
    hasher.update(&5u64.to_le_bytes());
    hasher.update(b"token");
    hasher.update(id(1).as_bytes());
    assert_eq!(proof(&key, SPACE, "token", id(1)), *hasher.finalize().as_bytes());
}

#[test]
fn the_proof_changes_with_every_input() {
    let base = proof(&[9; 32], SPACE, "token", id(1));
    assert_eq!(base, proof(&[9; 32], SPACE, "token", id(1)));
    assert_ne!(base, proof(&[8; 32], SPACE, "token", id(1)));
    assert_ne!(base, proof(&[9; 32], Uuid::from_u128(0x1235), "token", id(1)));
    assert_ne!(base, proof(&[9; 32], SPACE, "tokem", id(1)));
    assert_ne!(base, proof(&[9; 32], SPACE, "token", id(2)));
}

#[test]
fn requests_and_replies_keep_their_wire_layout() {
    let register = Request::Register {
        space_id: SPACE,
        author_id: "a".into(),
        platform: Platform::Ios,
        device_token: "t".into(),
        proof: [3; 32],
    };
    let bytes = postcard::to_allocvec(&register).unwrap();
    let mut expected = vec![0, 16];
    expected.extend_from_slice(SPACE.as_bytes());
    expected.extend_from_slice(&[1, b'a', 0, 1, b't']);
    expected.extend_from_slice(&[3; 32]);
    assert_eq!(bytes, expected);
    match postcard::from_bytes::<Request>(&bytes).unwrap() {
        Request::Register { space_id, author_id, platform, device_token, proof } => {
            assert_eq!((space_id, author_id.as_str(), platform, device_token.as_str(), proof), (SPACE, "a", Platform::Ios, "t", [3; 32]));
        }
        other => panic!("decoded {other:?}"),
    }

    let unregister = Request::Unregister { space_id: SPACE, device_token: "t".into(), proof: [4; 32] };
    let bytes = postcard::to_allocvec(&unregister).unwrap();
    assert_eq!(bytes[0], 1);
    assert!(matches!(postcard::from_bytes::<Request>(&bytes).unwrap(), Request::Unregister { proof, .. } if proof == [4; 32]));

    assert_eq!(postcard::to_allocvec(&Reply::Ok).unwrap(), [0]);
    assert_eq!(postcard::to_allocvec(&Reply::Rejected("no".into())).unwrap(), [1, 2, b'n', b'o']);
    assert_eq!(postcard::from_bytes::<Reply>(&[1, 2, b'n', b'o']).unwrap(), Reply::Rejected("no".into()));
}

async fn local_node() -> Result<(Node, TempDir)> {
    let dir = tempfile::tempdir()?;
    let mut node = Node::new(Identity::new("push"));
    node.open_storage(dir.path())?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    Ok((node, dir))
}

#[tokio::test]
async fn a_member_proves_membership_and_a_relay_cannot() -> Result<()> {
    let (node, _dir) = local_node().await?;
    let docs = node.docs.as_ref().context("docs")?;
    let blobs = node.blobs.clone().context("blobs")?;
    let endpoint = node.endpoint.as_ref().context("endpoint")?;
    let author = docs.author_create().await?;
    let space_id = Uuid::new_v4();
    let space = Space::new(docs, blobs.clone(), space_id, author, endpoint.id().to_string(), "me".into(), "Test").await?;
    let push_key = crate::crypto::derive_push_key(&**space.key().context("key")?);
    assert_eq!(space.push_key(), Some(push_key));

    match member_request(&space, endpoint, "token", Platform::Ios, true).context("a member can register")? {
        Request::Register { space_id: id, author_id, platform, device_token, proof: sent } => {
            assert_eq!(id, space_id);
            assert_eq!(author_id, author.to_string());
            assert_eq!(platform, Platform::Ios);
            assert_eq!(device_token, "token");
            assert_eq!(sent, proof(&push_key, space_id, "token", endpoint.id()));
        }
        other => panic!("expected a registration, got {other:?}"),
    }
    match member_request(&space, endpoint, "token", Platform::Ios, false).context("a member can unregister")? {
        Request::Unregister { space_id: id, device_token, proof: sent } => {
            assert_eq!(id, space_id);
            assert_eq!(device_token, "token");
            assert_eq!(sent, proof(&push_key, space_id, "token", endpoint.id()));
        }
        other => panic!("expected an unregistration, got {other:?}"),
    }

    let relay_invite = RelayInvite::from_space(&space).await?;
    assert_eq!(relay_invite.push_key, Some(push_key));
    let relay_author = docs.author_create().await?;
    let relay = Space::from_relay_invite(docs, blobs, relay_invite, relay_author, endpoint.id().to_string(), "root").await?;
    assert!(relay.key().is_none());
    assert_eq!(relay.push_key(), Some(push_key));
    assert!(member_request(&relay, endpoint, "token", Platform::Ios, true).is_none());
    Ok(())
}

#[tokio::test]
async fn a_request_is_sent_whole_and_the_reply_read_back_over_one_stream() -> Result<()> {
    use iroh::endpoint::presets;
    let client = Endpoint::builder(presets::Minimal).bind().await?;
    let root = Endpoint::builder(presets::Minimal).alpns(vec![PUSH_ALPN.to_vec()]).bind().await?;
    let serving = root.clone();
    let server = tokio::spawn(async move {
        let connection = serving.accept().await.context("no incoming connection")?.await?;
        let dialer = connection.remote_id();
        let (mut send, mut recv) = connection.accept_bi().await?;
        let bytes = recv.read_to_end(MAX_REQUEST).await?;
        send.write_all(&postcard::to_allocvec(&Reply::Rejected("not a member".into()))?).await?;
        send.finish()?;
        connection.closed().await;
        anyhow::Ok((dialer, bytes))
    });
    let request = Request::Unregister { space_id: SPACE, device_token: "token".into(), proof: [6; 32] };
    let reply = tokio::time::timeout(std::time::Duration::from_secs(20), send_request(&client, root.addr(), &request)).await??;
    assert_eq!(reply, Reply::Rejected("not a member".into()));
    let (dialer, bytes) = tokio::time::timeout(std::time::Duration::from_secs(20), server).await???;
    assert_eq!(dialer, client.id());
    assert_eq!(bytes, postcard::to_allocvec(&request)?);
    client.close().await;
    root.close().await;
    Ok(())
}
