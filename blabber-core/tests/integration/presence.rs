use anyhow::Result;
use blabber_core::presence::{ConnectionKind, MemberView};
use blabber_core::{AppEvent, Node};
use uuid::Uuid;

use crate::common;
use common::{make_node, wait_until_async};

fn endpoint_of(node: &Node) -> String {
    node.endpoint.as_ref().unwrap().id().to_string()
}

async fn view_of(node: &Node, space_id: Uuid, endpoint: &str) -> Option<MemberView> {
    node.members(space_id)
        .await
        .ok()?
        .into_iter()
        .find(|m| m.member.endpoint_id == endpoint)
}

#[tokio::test]
async fn members_report_me_online_and_connection() -> Result<()> {
    let (node_a, _dir_a) = make_node("PresenceAlice").await?;
    let (node_b, _dir_b) = make_node("PresenceBob").await?;
    let mut events_a = node_a.subscribe_events();

    let space = node_a.create_space("Presence Space").await?;
    let space_id = space.id();
    node_b.join_space(space.create_invite().await?).await?;

    let id_a = endpoint_of(&node_a);
    let id_b = endpoint_of(&node_b);

    let relay_online = wait_until_async(20000, 200, || async { node_a.snapshot().await.online }).await;
    assert!(relay_online, "A should report itself online once its home relay is connected");

    let me = view_of(&node_a, space_id, &id_a).await.expect("own entry listed");
    assert!(me.is_me);
    assert!(me.online);

    let b_online = wait_until_async(20000, 200, || async {
        view_of(&node_a, space_id, &id_b).await.is_some_and(|m| !m.is_me && m.online)
    })
    .await;
    assert!(b_online, "A should see B as online");

    let b_classified = wait_until_async(20000, 200, || async {
        view_of(&node_a, space_id, &id_b)
            .await
            .is_some_and(|m| m.connection != ConnectionKind::Unknown)
    })
    .await;
    assert!(b_classified, "A should classify its connection to B");

    let mut saw_online_event = false;
    while let Ok(event) = events_a.try_recv() {
        if let AppEvent::MemberChanged { member, .. } = event {
            if member.member.endpoint_id == id_b && member.online {
                saw_online_event = true;
            }
        }
    }
    assert!(saw_online_event, "A should get a MemberChanged event with B online");

    node_b.shutdown().await?;

    let b_offline = wait_until_async(30000, 200, || async {
        view_of(&node_a, space_id, &id_b).await.is_some_and(|m| !m.online)
    })
    .await;
    assert!(b_offline, "A should see B go offline after B shuts down");

    Ok(())
}
