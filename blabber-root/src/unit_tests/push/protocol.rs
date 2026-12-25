use super::*;
use std::collections::HashMap;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointAddr, SecretKey};
use tempfile::TempDir;

use crate::push::Platform;

const KEY: [u8; 32] = [7; 32];
const WAIT: Duration = Duration::from_secs(20);

fn dialer(seed: u8) -> EndpointId {
    SecretKey::from_bytes(&[seed; 32]).public()
}

fn protocol() -> (PushProtocol, Arc<TokenStore>, Uuid, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let space = Uuid::new_v4();
    let keys = Arc::new(PushKeys { keys: StdMutex::new(HashMap::from([(space, KEY)])) });
    let store = Arc::new(TokenStore::open(&dir.path().join("push/tokens.bin")).unwrap());
    (PushProtocol::new(keys, store.clone()), store, space, dir)
}

fn register(space: Uuid, author: &str, token: &str, dialer: EndpointId) -> Request {
    Request::Register {
        space_id: space,
        author_id: author.into(),
        platform: Platform::Ios,
        device_token: token.into(),
        proof: proof(&KEY, space, token, dialer),
    }
}

fn unregister(space: Uuid, token: &str, dialer: EndpointId) -> Request {
    Request::Unregister { space_id: space, device_token: token.into(), proof: proof(&KEY, space, token, dialer) }
}

fn tampered(mut request: Request) -> Request {
    match &mut request {
        Request::Register { proof, .. } | Request::Unregister { proof, .. } => proof[31] ^= 1,
    }
    request
}

fn stored(store: &TokenStore, space: Uuid) -> Vec<(String, String)> {
    store.for_space(space).into_iter().map(|r| (r.author_id, r.device_token)).collect()
}

fn pair(author: &str, token: &str) -> (String, String) {
    (author.to_string(), token.to_string())
}

#[test]
fn only_a_proof_for_this_space_token_and_dialer_registers_or_unregisters() {
    let (protocol, store, space, _dir) = protocol();
    let (me, other) = (dialer(1), dialer(2));

    assert!(protocol.handle(tampered(register(space, "alice", "t1", me)), me).is_err());
    assert!(protocol.handle(register(space, "alice", "t1", other), me).is_err());
    let unknown = Uuid::new_v4();
    assert!(protocol.handle(register(unknown, "alice", "t1", me), me).is_err());
    assert!(stored(&store, space).is_empty() && stored(&store, unknown).is_empty());

    protocol.handle(register(space, "alice", "t1", me), me).unwrap();
    assert_eq!(store.for_space(space)[0].platform, Platform::Ios);
    assert_eq!(stored(&store, space), [pair("alice", "t1")]);

    assert!(protocol.handle(tampered(unregister(space, "t1", me)), me).is_err());
    assert!(protocol.handle(unregister(space, "t1", other), me).is_err());
    assert_eq!(stored(&store, space), [pair("alice", "t1")]);
    let elsewhere = Uuid::new_v4();
    store.register(elsewhere, Registration { author_id: "alice".into(), platform: Platform::Ios, device_token: "t1".into() }).unwrap();
    protocol.handle(unregister(space, "t1", me), me).unwrap();
    assert!(stored(&store, space).is_empty());
    assert_eq!(stored(&store, elsewhere), [pair("alice", "t1")]);
}

#[test]
fn device_tokens_must_have_between_one_and_max_token_len_bytes() {
    let (protocol, store, space, _dir) = protocol();
    let me = dialer(1);
    let longest = "a".repeat(MAX_TOKEN_LEN);
    let too_long = "a".repeat(MAX_TOKEN_LEN + 1);

    assert!(protocol.handle(register(space, "alice", "", me), me).is_err());
    assert!(protocol.handle(register(space, "alice", &too_long, me), me).is_err());
    assert!(protocol.handle(unregister(space, "", me), me).is_err());
    assert!(protocol.handle(unregister(space, &too_long, me), me).is_err());
    assert!(stored(&store, space).is_empty());

    protocol.handle(register(space, "alice", "a", me), me).unwrap();
    protocol.handle(register(space, "alice", &longest, me), me).unwrap();
    assert_eq!(stored(&store, space), [pair("alice", "a"), pair("alice", &longest)]);
}

async fn serve(protocol: PushProtocol) -> anyhow::Result<(Router, Endpoint)> {
    let server = Endpoint::builder(presets::Minimal).bind().await?;
    let router = Router::builder(server).accept(PUSH_ALPN, protocol).spawn();
    let client = Endpoint::builder(presets::Minimal).bind().await?;
    Ok((router, client))
}

async fn raw(client: &Endpoint, server: EndpointAddr, bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    let connection = client.connect(server, PUSH_ALPN).await?;
    let (mut send, mut recv) = connection.open_bi().await?;
    send.write_all(bytes).await?;
    send.finish()?;
    let reply = recv.read_to_end(MAX_REQUEST).await?;
    connection.close(0u32.into(), b"done");
    Ok(reply)
}

#[tokio::test]
async fn registrations_over_the_wire_are_bound_to_the_dialing_endpoint() -> anyhow::Result<()> {
    let (protocol, store, space, _dir) = protocol();
    let (router, client) = serve(protocol).await?;
    let server = router.endpoint().addr();
    let me = client.id();
    let send = |request: Request| {
        let (client, server) = (client.clone(), server.clone());
        async move { tokio::time::timeout(WAIT, send_request(&client, server, &request)).await? }
    };

    assert_eq!(send(register(space, "alice", "t1", me)).await?, Reply::Ok);
    assert!(matches!(send(register(space, "alice", "t2", dialer(9))).await?, Reply::Rejected(_)));
    assert!(matches!(send(tampered(register(space, "alice", "t3", me))).await?, Reply::Rejected(_)));
    assert!(matches!(send(register(space, "alice", &"a".repeat(MAX_TOKEN_LEN + 1), me)).await?, Reply::Rejected(_)));
    assert_eq!(stored(&store, space), [pair("alice", "t1")]);

    assert!(matches!(send(unregister(space, "t1", dialer(9))).await?, Reply::Rejected(_)));
    assert_eq!(stored(&store, space), [pair("alice", "t1")]);
    assert_eq!(send(unregister(space, "t1", me)).await?, Reply::Ok);
    assert!(stored(&store, space).is_empty());

    router.shutdown().await?;
    client.close().await;
    Ok(())
}

#[tokio::test]
async fn malformed_and_oversized_requests_are_refused_and_store_nothing() -> anyhow::Result<()> {
    let (protocol, store, space, _dir) = protocol();
    let (router, client) = serve(protocol).await?;
    let server = router.endpoint().addr();
    let me = client.id();

    let reply = tokio::time::timeout(WAIT, raw(&client, server.clone(), &[0xff; 8])).await??;
    assert_eq!(postcard::from_bytes::<Reply>(&reply)?, Reply::Rejected("malformed request".into()));

    let sized = |len: usize| {
        let author = (0..).map(|n| "a".repeat(n)).find(|author| postcard::to_allocvec(&register(space, author, "t", me)).unwrap().len() == len).unwrap();
        postcard::to_allocvec(&register(space, &author, "t", me)).unwrap()
    };
    let largest = sized(MAX_REQUEST);
    let reply = tokio::time::timeout(WAIT, raw(&client, server.clone(), &largest)).await??;
    assert_eq!(postcard::from_bytes::<Reply>(&reply)?, Reply::Ok);
    store.unregister(space, "t")?;

    let oversized = sized(MAX_REQUEST + 1);
    let outcome = tokio::time::timeout(WAIT, raw(&client, server, &oversized)).await;
    assert!(!matches!(outcome, Ok(Ok(_))), "an oversized request got a reply: {outcome:?}");
    assert!(stored(&store, space).is_empty());

    router.shutdown().await?;
    client.close().await;
    Ok(())
}
