use super::*;
use iroh::SecretKey;
use iroh::endpoint::presets;

fn id(seed: u8) -> EndpointId {
    SecretKey::from_bytes(&[seed; 32]).public()
}

fn member(endpoint_id: String) -> Member {
    Member { author_id: "author".into(), endpoint_id, display_name: "Alice".into(), joined_at: 1, is_relay: false }
}

#[test]
fn an_unseen_peer_is_unknown_and_set_reports_only_changes() {
    let connections = Connections::default();
    assert_eq!(connections.get(&id(1)), ConnectionKind::Unknown);
    assert!(connections.set(id(1), ConnectionKind::Direct));
    assert_eq!(connections.get(&id(1)), ConnectionKind::Direct);
    assert!(!connections.set(id(1), ConnectionKind::Direct));
    assert!(connections.set(id(1), ConnectionKind::Relayed));
    assert_eq!(connections.get(&id(1)), ConnectionKind::Relayed);
    assert_eq!(connections.get(&id(2)), ConnectionKind::Unknown);
}

#[test]
fn clones_of_connections_share_one_map() {
    let connections = Connections::default();
    connections.clone().set(id(1), ConnectionKind::Direct);
    assert_eq!(connections.get(&id(1)), ConnectionKind::Direct);
}

#[test]
fn the_relay_flag_starts_offline_and_reports_only_flips() {
    let presence = Presence::new(id(1));
    assert!(!presence.online());
    assert!(!presence.set_online(false));
    assert!(presence.set_online(true));
    assert!(presence.online());
    assert!(!presence.set_online(true));
    assert!(presence.clone().set_online(false));
    assert!(!presence.online());
}

#[test]
fn a_view_of_yourself_is_me_online_and_unknown() {
    let presence = Presence::new(id(1));
    presence.connections.set(id(1), ConnectionKind::Direct);
    let view = presence.view(member(id(1).to_string()), false);
    assert!(view.is_me);
    assert!(view.online);
    assert_eq!(view.connection, ConnectionKind::Unknown);
    assert_eq!(view.member.display_name, "Alice");
}

#[test]
fn a_view_of_a_peer_takes_its_online_flag_and_connection() {
    let presence = Presence::new(id(1));
    presence.connections.set(id(2), ConnectionKind::Relayed);
    let online = presence.view(member(id(2).to_string()), true);
    assert!(!online.is_me);
    assert!(online.online);
    assert_eq!(online.connection, ConnectionKind::Relayed);
    let offline = presence.view(member(id(2).to_string()), false);
    assert!(!offline.online);
    assert_eq!(presence.view(member(id(3).to_string()), true).connection, ConnectionKind::Unknown);
}

#[test]
fn a_member_with_an_unparsable_endpoint_is_neither_me_nor_connected() {
    let presence = Presence::new(id(1));
    let view = presence.view(member("bob-endpoint".into()), false);
    assert!(!view.is_me);
    assert!(!view.online);
    assert_eq!(view.connection, ConnectionKind::Unknown);
}

#[tokio::test]
async fn a_peer_never_contacted_is_unknown_and_a_loopback_peer_is_direct() -> anyhow::Result<()> {
    const ALPN: &[u8] = b"blabber/presence-test";
    let a = Endpoint::builder(presets::Minimal).bind().await?;
    let b = Endpoint::builder(presets::Minimal).alpns(vec![ALPN.to_vec()]).bind().await?;
    assert_eq!(classify_connection(&a, b.id()).await, ConnectionKind::Unknown);
    let accepting = b.clone();
    let accept = tokio::spawn(async move {
        let incoming = accepting.accept().await?;
        incoming.await.ok()
    });
    let connection = tokio::time::timeout(std::time::Duration::from_secs(20), a.connect(b.addr(), ALPN)).await??;
    let _held = tokio::time::timeout(std::time::Duration::from_secs(20), accept).await??;
    assert_eq!(classify_connection(&a, b.id()).await, ConnectionKind::Direct);
    connection.close(0u32.into(), b"done");
    a.close().await;
    b.close().await;
    Ok(())
}
