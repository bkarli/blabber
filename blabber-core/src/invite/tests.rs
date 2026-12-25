use super::*;
use crate::{Identity, Node};
use tempfile::TempDir;

const KEY: [u8; 32] = [5; 32];
const SPACE: Uuid = Uuid::from_u128(0xabc);

fn invite() -> Invite {
    Invite {
        space_id: SPACE,
        space_name: "Test".into(),
        info_ticket: "info".into(),
        member_ticket: "members".into(),
        space_key: [7; 32],
    }
}

fn relay(push_key: Option<[u8; 32]>) -> RelayInvite {
    RelayInvite {
        space_id: SPACE,
        space_name: "Test".into(),
        info_ticket: "info".into(),
        member_ticket: "members".into(),
        push_key,
    }
}

fn space_invite() -> SpaceInvite {
    SpaceInvite {
        space_id: SPACE,
        space_name: "Test".into(),
        info_ticket: "info".into(),
        member_ticket: "members".into(),
        admin: [3; 32],
    }
}

fn assert_relay(decoded: &RelayInvite, push_key: Option<[u8; 32]>) {
    assert_eq!(decoded.space_id, SPACE);
    assert_eq!(decoded.space_name, "Test");
    assert_eq!(decoded.info_ticket, "info");
    assert_eq!(decoded.member_ticket, "members");
    assert_eq!(decoded.push_key, push_key);
}

fn v1_tagged() -> Vec<u8> {
    let mut tagged = vec![RELAY_INVITE_MAGIC_V1];
    tagged.extend(postcard::to_allocvec(&(SPACE, "Test", "info", "members")).unwrap());
    tagged
}

#[test]
fn a_member_invite_round_trips_as_text_and_encrypted() {
    let text = invite().serialize_invite().unwrap();
    let bytes = BASE32_NOPAD.decode(text.as_bytes()).unwrap();
    assert_eq!(bytes[0], INVITE_MAGIC);
    let decoded = Invite::deserialize_invite(text).unwrap();
    assert_eq!((decoded.space_id, decoded.space_name.as_str(), decoded.space_key), (SPACE, "Test", [7; 32]));
    assert_eq!((decoded.info_ticket.as_str(), decoded.member_ticket.as_str()), ("info", "members"));

    let sealed = invite().serialize_invite_encrypted(&KEY).unwrap();
    assert_eq!(&crypto::decrypt(&KEY, &sealed, &[]).unwrap()[..], &bytes[..]);
    assert_eq!(Invite::deserialize_invite_encrypted(&sealed, &KEY).unwrap().space_key, [7; 32]);
    assert!(Invite::deserialize_invite_encrypted(&sealed, &[6; 32]).is_err());
}

#[test]
fn every_invite_type_refuses_the_others() {
    let member = invite().serialize_invite().unwrap();
    let relay_text = relay(Some([1; 32])).serialize_invite().unwrap();
    let space = space_invite().serialize_invite().unwrap();
    let wrong = |result: Result<()>| result.unwrap_err().to_string();

    assert_eq!(
        wrong(RelayInvite::deserialize_invite(member.clone()).map(drop)),
        "wrong invite type for this operation (expected magic 0x03, got 0x01)"
    );
    assert_eq!(
        wrong(SpaceInvite::deserialize_invite(member).map(drop)),
        "wrong invite type for this operation (expected magic 0x04, got 0x01)"
    );
    assert_eq!(
        wrong(Invite::deserialize_invite(relay_text.clone()).map(drop)),
        "wrong invite type for this operation (expected magic 0x01, got 0x03)"
    );
    assert!(SpaceInvite::deserialize_invite(relay_text).is_err());
    assert!(Invite::deserialize_invite(space.clone()).is_err());
    assert!(RelayInvite::deserialize_invite(space).is_err());

    let sealed_member = invite().serialize_invite_encrypted(&KEY).unwrap();
    assert!(RelayInvite::deserialize_invite_encrypted(&sealed_member, &KEY).is_err());
    assert!(StoredSpace::deserialize_encrypted(&sealed_member, &KEY).is_err());
    let sealed_relay = relay(None).serialize_invite_encrypted(&KEY).unwrap();
    assert!(Invite::deserialize_invite_encrypted(&sealed_relay, &KEY).is_err());
}

#[test]
fn malformed_text_is_an_error() {
    assert_eq!(Invite::deserialize_invite("").err().unwrap().to_string(), "empty invite payload");
    assert!(Invite::deserialize_invite("not base32!").err().unwrap().to_string().starts_with("invalid base32 invite"));
    let truncated = BASE32_NOPAD.encode(&[INVITE_MAGIC, 16, 1, 2]);
    assert!(Invite::deserialize_invite(truncated).is_err());
}

#[test]
fn a_relay_invite_round_trips_with_or_without_a_push_key() {
    for push_key in [Some([1; 32]), None] {
        let text = relay(push_key).serialize_invite().unwrap();
        assert_eq!(BASE32_NOPAD.decode(text.as_bytes()).unwrap()[0], RELAY_INVITE_MAGIC);
        assert_relay(&RelayInvite::deserialize_invite(text).unwrap(), push_key);
        let sealed = relay(push_key).serialize_invite_encrypted(&KEY).unwrap();
        assert_eq!(crypto::decrypt(&KEY, &sealed, &[]).unwrap()[0], RELAY_INVITE_MAGIC);
        assert_relay(&RelayInvite::deserialize_invite_encrypted(&sealed, &KEY).unwrap(), push_key);
    }
}

#[test]
fn a_relay_invite_from_before_push_still_decodes_without_a_push_key() {
    let tagged = v1_tagged();
    assert_relay(&RelayInvite::deserialize_invite(BASE32_NOPAD.encode(&tagged)).unwrap(), None);
    let sealed = crypto::encrypt(&KEY, &tagged, &[]).unwrap();
    assert_relay(&RelayInvite::deserialize_invite_encrypted(&sealed, &KEY).unwrap(), None);
    assert!(Invite::deserialize_invite(BASE32_NOPAD.encode(&tagged)).is_err());
}

#[test]
fn a_space_invite_round_trips_and_names_its_admin() {
    let text = space_invite().serialize_invite().unwrap();
    assert_eq!(BASE32_NOPAD.decode(text.as_bytes()).unwrap()[0], SPACE_INVITE_MAGIC);
    let decoded = SpaceInvite::deserialize_invite(text).unwrap();
    assert_eq!((decoded.space_id, decoded.space_name.as_str(), decoded.admin), (SPACE, "Test", [3; 32]));
    assert_eq!((decoded.info_ticket.as_str(), decoded.member_ticket.as_str()), ("info", "members"));
}

#[test]
fn a_stored_space_round_trips_only_with_its_key() {
    let stored = StoredSpace { invite: space_invite(), device: [8; 32] };
    let sealed = stored.serialize_encrypted(&KEY).unwrap();
    assert_eq!(crypto::decrypt(&KEY, &sealed, &[]).unwrap()[0], STORED_SPACE_MAGIC);
    let decoded = StoredSpace::deserialize_encrypted(&sealed, &KEY).unwrap();
    assert_eq!((decoded.device, decoded.invite.admin, decoded.invite.space_id), ([8; 32], [3; 32], SPACE));
    assert!(StoredSpace::deserialize_encrypted(&sealed, &[6; 32]).is_err());
    assert!(Invite::deserialize_invite_encrypted(&sealed, &KEY).is_err());
}

async fn local_node() -> Result<(Node, TempDir)> {
    let dir = tempfile::tempdir()?;
    let mut node = Node::new(Identity::new("invite"));
    node.open_storage(dir.path())?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    Ok((node, dir))
}

#[tokio::test]
async fn invites_made_from_a_space_carry_what_each_kind_needs() -> Result<()> {
    let (node, _dir) = local_node().await?;
    let docs = node.docs.as_ref().context("docs")?;
    let blobs = node.blobs.clone().context("blobs")?;
    let endpoint = node.endpoint.as_ref().context("endpoint")?.id().to_string();
    let space_id = Uuid::new_v4();
    let author = docs.author_create().await?;
    let space = Space::new(docs, blobs.clone(), space_id, author, endpoint.clone(), "me".into(), "Test").await?;

    let member = Invite::from_space(&space).await?;
    assert_eq!((member.space_id, member.space_name.as_str()), (space_id, "Test"));
    assert_eq!(member.space_key, **space.key().context("key")?);
    let info: iroh_docs::DocTicket = member.info_ticket.parse()?;
    let members: iroh_docs::DocTicket = member.member_ticket.parse()?;
    assert_eq!(info.capability.id(), space.info.id());
    assert!(!info.capability.secret_key().is_ok());
    assert_eq!(members.capability.id(), space.members.id());
    assert!(members.capability.secret_key().is_ok());
    let me = node.endpoint.as_ref().context("endpoint")?.id();
    for ticket in [&info, &members] {
        assert_eq!(ticket.nodes.iter().map(|node| node.id).collect::<Vec<_>>(), [me]);
        assert!(ticket.nodes[0].ip_addrs().next().is_some(), "a member ticket carries the sharer's direct addresses");
    }

    let relay_invite = RelayInvite::from_space(&space).await?;
    assert_eq!(relay_invite.push_key, space.push_key());
    assert!(relay_invite.push_key.is_some());
    let relay_members: iroh_docs::DocTicket = relay_invite.member_ticket.parse()?;
    assert!(relay_members.capability.secret_key().is_ok());
    let relay_info: iroh_docs::DocTicket = relay_invite.info_ticket.parse()?;
    assert!(!relay_info.capability.secret_key().is_ok());
    assert_eq!((relay_info.capability.id(), relay_members.capability.id()), (space.info.id(), space.members.id()));
    for ticket in [&relay_info, &relay_members] {
        assert_eq!(ticket.nodes.iter().map(|node| node.id).collect::<Vec<_>>(), [me]);
        assert!(ticket.nodes[0].ip_addrs().next().is_some(), "a relay ticket carries the sharer's direct addresses");
    }

    assert_eq!(SpaceInvite::from_space(&space).await.err().unwrap().to_string(), "not a space with a group");

    let relay_author = docs.author_create().await?;
    let relay_space = Space::from_relay_invite(docs, blobs, relay_invite, relay_author, endpoint, "root").await?;
    assert_eq!(
        Invite::from_space(&relay_space).await.err().unwrap().to_string(),
        "cannot create a member invite for a space with no key (blind relay?)"
    );
    Ok(())
}

async fn started_node() -> Result<(Node, TempDir)> {
    let (mut node, dir) = local_node().await?;
    node.create_router().await?;
    node.start_presence()?;
    node.start_read_tracking().await?;
    Ok((node, dir))
}

#[tokio::test]
async fn a_space_invite_names_the_admin_device_and_grants_write_only_on_members() -> Result<()> {
    let (node, _dir) = started_node().await?;
    let space = node.create_space_v2("Vault").await?;
    let admin = space.group_admin().context("a v2 space has an admin")?;
    let invite = SpaceInvite::from_space(&space).await?;
    assert_eq!((invite.space_id, invite.space_name.as_str(), invite.admin), (space.id(), "Vault", *admin.as_bytes()));
    assert_eq!(admin, space.author().context("device author")?);
    let info: iroh_docs::DocTicket = invite.info_ticket.parse()?;
    let members: iroh_docs::DocTicket = invite.member_ticket.parse()?;
    assert_eq!((info.capability.id(), members.capability.id()), (space.info.id(), space.members.id()));
    assert!(!info.capability.secret_key().is_ok());
    assert!(members.capability.secret_key().is_ok());
    let me = node.endpoint.as_ref().context("endpoint")?.id();
    for ticket in [&info, &members] {
        assert_eq!(ticket.nodes.iter().map(|node| node.id).collect::<Vec<_>>(), [me]);
    }
    let decoded = SpaceInvite::deserialize_invite(invite.serialize_invite()?)?;
    assert_eq!(decoded.admin, *admin.as_bytes());
    assert!(Invite::from_space(&space).await.is_err());
    node.shutdown().await
}

#[tokio::test]
async fn a_space_invite_from_a_pending_device_names_the_admin_not_the_device() -> Result<()> {
    let (admin, _admin_dir) = started_node().await?;
    let space = admin.create_space_v2("Vault").await?;
    let admin_device = space.author().context("admin device")?;
    let (member, _member_dir) = started_node().await?;
    let joined = member.join_space_v2(SpaceInvite::from_space(&space).await?).await?;
    let device = joined.author().context("member device")?;
    assert_ne!(device, admin_device);
    let invite = joined.create_space_invite().await?;
    assert_eq!(invite.admin, *admin_device.as_bytes(), "an invite names the admin the issuing device knows");
    assert_ne!(invite.admin, *device.as_bytes());
    member.shutdown().await?;
    admin.shutdown().await
}
