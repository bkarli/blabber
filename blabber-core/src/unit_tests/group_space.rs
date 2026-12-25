use super::*;

#[test]
fn grants_are_taken_only_from_the_admin() {
    let grants = Grants {
        rooms: vec![RoomGrant {
            id: Uuid::new_v4(),
            name: "general".into(),
            messages_ticket: String::new(),
            media_ticket: String::new(),
            key: [7; 32],
            archive: None,
            removed: false,
        }],
        call_rooms: Vec::new(),
        devices: Vec::new(),
        relays: Vec::new(),
        info: None,
    };
    let plaintext = postcard::to_allocvec(&SpaceMessage::Grants(grants)).unwrap();
    let id = MessageId { sender: MemberId([1; 32]), seq: 0 };
    let rooms = |by_admin: bool, plaintext: &[u8]| match read_message(Uuid::nil(), by_admin, &id, plaintext) {
        Some(Incoming::Grants(grants)) => Some(grants.rooms.len()),
        _ => None,
    };
    assert_eq!(rooms(true, &plaintext), Some(1));
    assert!(rooms(false, &plaintext).is_none());
    assert!(rooms(true, b"junk").is_none());
}

fn room_grant(id: Uuid, archive: bool) -> RoomGrant {
    RoomGrant {
        id,
        name: "vault".into(),
        messages_ticket: String::new(),
        media_ticket: String::new(),
        key: [7; 32],
        archive: archive.then(|| ArchiveSpec::new(1, vec![[1; 32]]).unwrap()),
        removed: false,
    }
}

#[test]
fn removed_archive_rooms_stay_removed() {
    let (vault, general) = (Uuid::new_v4(), Uuid::new_v4());
    let known = Grants { rooms: vec![room_grant(vault, true), room_grant(general, false)], ..Grants::default() };
    let refused = |room: Uuid| known.clone().remove_archive(room).unwrap_err().to_string();
    assert_eq!(refused(general), format!("room {general} is not an archive room"));
    let unknown = Uuid::new_v4();
    assert_eq!(refused(unknown), format!("no room {unknown} in this space"));
    assert_eq!(known.archive_rooms().into_iter().map(|(id, _)| id).collect::<Vec<_>>(), vec![vault]);

    let mut removal = known.clone();
    removal.remove_archive(vault).unwrap();
    assert_eq!(removal.clone().remove_archive(vault).unwrap_err().to_string(), format!("archive room {vault} was already removed"));
    assert!(removal.archive_rooms().is_empty(), "a removed room is no longer listed for the admin");
    assert_eq!(removal.removed_rooms(), HashSet::from([vault]));

    let (next, new) = known.merged(&removal).expect("a removal is a change");
    assert!(next.rooms.iter().find(|room| room.id == vault).unwrap().removed, "merge turns the flag on");
    assert_eq!(next.rooms.len(), 2, "a removal adds no room");
    assert_eq!(new.rooms.iter().map(|room| (room.id, room.removed)).collect::<Vec<_>>(), vec![(vault, true)], "the newly removed room is handed on");
    assert!(next.merged(&known).is_none(), "merge never turns the flag off");
    assert!(next.merged(&removal).is_none(), "a repeated removal changes nothing");

    let (fresh, new) = Grants::default().merged(&removal).expect("unknown rooms are new");
    assert!(fresh.rooms.iter().find(|room| room.id == vault).unwrap().removed, "a room that first arrives removed is stored as removed");
    assert!(new.rooms.iter().find(|room| room.id == vault).unwrap().removed);
}

fn device_pair(device: u8, identity: u8) -> DeviceGrant {
    DeviceGrant { device: [device; 32], identity: [identity; 32] }
}

fn relay(endpoint: u8, removed: bool) -> RelayGrant {
    RelayGrant { endpoint: [endpoint; 32], name: "root".into(), removed }
}

fn call_grant(id: Uuid) -> CallRoomGrant {
    CallRoomGrant { id, name: "voice".into(), ticket: String::new(), key: [2; 32] }
}

#[test]
fn merged_grants_only_ever_add_and_keep_the_first_answer() {
    let call = Uuid::new_v4();
    let known = Grants {
        call_rooms: vec![call_grant(call)],
        devices: vec![device_pair(1, 10)],
        relays: vec![relay(20, false), relay(21, true)],
        info: Some("first".into()),
        ..Grants::default()
    };
    assert!(known.merged(&known).is_none(), "the same grants change nothing");
    let incoming = Grants {
        call_rooms: vec![call_grant(call), call_grant(Uuid::new_v4())],
        devices: vec![device_pair(1, 11), device_pair(2, 12), device_pair(2, 13)],
        relays: vec![relay(20, true), relay(21, false), relay(22, false), relay(22, false)],
        info: Some("second".into()),
        ..Grants::default()
    };
    let (next, new) = known.merged(&incoming).expect("new grants");
    assert_eq!(next.call_rooms.len(), 2, "call rooms are united by id");
    assert_eq!(next.identity_of(AuthorId::from(&[1; 32])), Some([10; 32]), "an approved pair is never changed");
    assert_eq!(next.identity_of(AuthorId::from(&[2; 32])), Some([12; 32]), "the first pair of a new device wins");
    assert_eq!(next.devices.len(), 2);
    assert_eq!(new.devices.len(), 1);
    let removed: Vec<(u8, bool)> = next.relays.iter().map(|relay| (relay.endpoint[0], relay.removed)).collect();
    assert_eq!(removed, vec![(20, true), (21, true), (22, false)], "a relay removal is final and never undone");
    assert_eq!(next.info.as_deref(), Some("first"), "the first info ticket stays");
    let (fresh, _) = Grants::default().merged(&incoming).expect("new grants");
    assert_eq!(fresh.info.as_deref(), Some("second"), "a device without an info ticket takes one");
    assert!(next.merged(&Grants { relays: vec![relay(21, false)], ..Grants::default() }).is_none(), "an undone removal is no change");
}

#[test]
fn group_messages_get_ids_bound_to_space_sender_and_seq() {
    let space = Uuid::new_v4();
    let sender = MemberId([4; 32]);
    let id = MessageId { sender, seq: 7 };
    let chat = postcard::to_allocvec(&SpaceMessage::Chat { room: Uuid::nil(), content: MessageContent::Text { text: "hi".into() }, sent_at: 9 }).unwrap();
    let Some(Incoming::Chat(room, view)) = read_message(space, false, &id, &chat) else { panic!("a member's chat is read") };
    assert_eq!(room, Uuid::nil());
    assert_eq!(view.message.author, AuthorId::from(&[4; 32]).to_string(), "the author is the delivering sender");
    assert_eq!(view.message.sent_at, 9);
    let derived = blake3::derive_key("blabber room message id v1", &[space.as_bytes().as_slice(), &[4; 32], &7u64.to_be_bytes()].concat());
    assert_eq!(view.id, Uuid::from_slice(&derived[..16]).unwrap(), "the id is the documented derivation");
    let archive = postcard::to_allocvec(&SpaceMessage::Archive { room: Uuid::nil(), body: vec![1] }).unwrap();
    let Some(Incoming::Archive { id: archive_id, body, .. }) = read_message(space, true, &id, &archive) else { panic!("archive bodies are read") };
    assert_eq!((archive_id, body), (view.id, vec![1]));
    let ids = [
        chat_id(space, &MessageId { sender, seq: 8 }),
        chat_id(Uuid::new_v4(), &id),
        chat_id(space, &MessageId { sender: MemberId([5; 32]), seq: 7 }),
    ];
    assert!(ids.iter().all(|other| *other != view.id), "every part of the id matters");
}

#[tokio::test]
async fn rotation_and_grants_files_load_safely() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let rotation = dir.path().join("rotation.bin");
    assert!(load_rotation(&rotation).await?.is_none(), "no file means a first open");
    std::fs::write(&rotation, b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff")?;
    let unreadable = load_rotation(&rotation).await?.unwrap();
    assert!(unreadable.owed, "unreadable content means a key update is owed");
    std::fs::write(&rotation, postcard::to_allocvec(&Rotation { at: 42, owed: false })?)?;
    let saved = load_rotation(&rotation).await?.unwrap();
    assert_eq!((saved.at, saved.owed), (42, false));

    let space = Uuid::new_v4();
    let key = [6u8; 32];
    let path = dir.path().join("grants.bin");
    let missing = load_grants(&path, &key, space).await?;
    assert!(missing.grants.rooms.is_empty() && !missing.owed);
    let file = GrantsFile { grants: Grants { rooms: vec![room_grant(Uuid::new_v4(), false)], ..Grants::default() }, owed: true };
    let aad = [GRANTS_AAD, space.as_bytes().as_slice()].concat();
    std::fs::write(&path, crypto::encrypt(&key, &postcard::to_allocvec(&file)?, &aad)?)?;
    let loaded = load_grants(&path, &key, space).await?;
    assert!(loaded.owed && loaded.grants.rooms.len() == 1);
    assert!(load_grants(&path, &key, Uuid::new_v4()).await.is_err(), "a grants file is bound to its space");
    assert!(load_grants(&path, &[7; 32], space).await.is_err());
    assert_ne!(*derive_key(GRANTS_KEY_CONTEXT, &key, space), *derive_key(STATE_KEY_CONTEXT, &key, space));
    assert_ne!(*derive_key(GRANTS_KEY_CONTEXT, &key, space), *derive_key(GRANTS_KEY_CONTEXT, &key, Uuid::new_v4()));
    Ok(())
}

struct Admin {
    node: crate::Node,
    _dir: tempfile::TempDir,
    doc: Doc,
    blobs: FsStore,
    space: Uuid,
    group: GroupSpace,
}

async fn admin() -> Result<Admin> {
    let dir = tempfile::tempdir()?;
    let mut node = crate::Node::new(crate::Identity::new("admin"));
    node.open_storage(dir.path())?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    let docs = node.docs.clone().context("docs")?;
    let blobs = node.blobs.clone().context("blobs")?;
    let doc = docs.create().await?;
    let space = Uuid::new_v4();
    let params = GroupParams {
        endpoint: node.endpoint.clone().context("endpoint")?,
        device: Zeroizing::new(rand::random()),
        admin: None,
        dir: dir.path().join("fs"),
        storage_key: Zeroizing::new([8; 32]),
        display_name: "Admin".into(),
        invite_path: dir.path().join("invite.txt"),
    };
    let group = GroupSpace::open(&docs, &doc, &blobs, space, params).await?;
    group.ensure_join_request(&doc, &blobs).await?;
    Ok(Admin { node, _dir: dir, doc, blobs, space, group })
}

impl Admin {
    async fn join_entry(&self, author: &Author, signer: &iroh::SecretKey, identity: [u8; 32], name: &str, padding: usize) -> Result<()> {
        let device = author.id();
        self.node.docs.as_ref().unwrap().author_import(author.clone()).await?;
        let signature = signer.sign(&join_message(self.space, device, &identity, name)).to_bytes().to_vec();
        let mut bytes = postcard::to_allocvec(&JoinRecord { display_name: name.into(), identity, signature })?;
        bytes.extend(std::iter::repeat_n(0u8, padding));
        self.doc.set_bytes(device, format!("{JOIN_PREFIX}{device}"), bytes).await?;
        Ok(())
    }

    async fn requests(&self) -> Result<Vec<JoinRequestView>> {
        self.group.requests(&self.doc, &self.blobs).await
    }

    async fn own_messages(&self) -> Result<usize> {
        Ok(sealed_doc::scan_prefix(&self.doc, &format!("fsm/{}/", self.group.device()), Scan::LatestPerKey).await?.len())
    }

    async fn close(self) {
        self.group.close().await;
        self.node.shutdown().await.ok();
    }
}

fn new_device() -> (AuthorId, Author) {
    let author = Author::from_bytes(&rand::random());
    (author.id(), author)
}

async fn removable(admin: &Admin) -> HashSet<Uuid> {
    admin.group.archive_rooms().await.into_iter().map(|(id, _)| id).collect()
}

async fn names(admin: &Admin) -> Vec<String> {
    admin.group.members(&admin.doc, &admin.blobs).await.unwrap().into_iter().map(|m| m.author_id).collect()
}

async fn joined_entry(admin: &Admin, author: &Author, signed_by: &iroh::SecretKey, identity: [u8; 32], name: &str) -> Result<Option<Entry>> {
    let device = author.id();
    admin.join_entry(author, signed_by, identity, name, 0).await?;
    Ok(admin.doc.get_exact(device, format!("{JOIN_PREFIX}{device}"), false).await?)
}

#[tokio::test]
async fn join_requests_are_accepted_only_when_signed_for_their_device() -> Result<()> {
    let admin = admin().await?;
    let stranger = iroh::SecretKey::generate();
    let identity = *stranger.public().as_bytes();
    let decode = |entry: &Entry, admin: &Admin| {
        let entry = entry.clone();
        let blobs = admin.blobs.clone();
        let space = admin.space;
        async move { decode_join(space, &entry, &blobs.blobs().get_bytes(entry.content_hash()).await.unwrap()) }
    };

    let (device, device_author) = new_device();
    let entry = joined_entry(&admin, &device_author, &stranger, identity, "Bob").await?.context("no entry")?;
    let request = decode(&entry, &admin).await.context("a valid record is accepted")?;
    assert_eq!((request.device, request.identity, request.display_name.as_str()), (device, stranger.public(), "Bob"));

    let (_, forged_author) = new_device();
    let entry = joined_entry(&admin, &forged_author, &iroh::SecretKey::generate(), identity, "Bob").await?.context("no entry")?;
    assert!(decode(&entry, &admin).await.is_none(), "a signature by another key is refused");

    let (_, long_author) = new_device();
    let entry = joined_entry(&admin, &long_author, &stranger, identity, &"x".repeat(256)).await?.context("no entry")?;
    assert!(decode(&entry, &admin).await.is_none(), "a name over 255 bytes is refused");

    let (squatter, squatter_author) = new_device();
    admin.node.docs.as_ref().unwrap().author_import(squatter_author).await?;
    let signature = stranger.sign(&join_message(admin.space, squatter, &identity, "Bob")).to_bytes().to_vec();
    let bytes = postcard::to_allocvec(&JoinRecord { display_name: "Bob".into(), identity, signature })?;
    admin.doc.set_bytes(squatter, format!("{JOIN_PREFIX}{device}"), bytes).await?;
    let entry = admin.doc.get_exact(squatter, format!("{JOIN_PREFIX}{device}"), false).await?.context("no entry")?;
    assert!(decode(&entry, &admin).await.is_none(), "a record under another device's key is refused");

    let (elsewhere, elsewhere_author) = new_device();
    admin.node.docs.as_ref().unwrap().author_import(elsewhere_author).await?;
    let signature = stranger.sign(&join_message(Uuid::new_v4(), elsewhere, &identity, "Bob")).to_bytes().to_vec();
    let bytes = postcard::to_allocvec(&JoinRecord { display_name: "Bob".into(), identity, signature })?;
    admin.doc.set_bytes(elsewhere, format!("{JOIN_PREFIX}{elsewhere}"), bytes).await?;
    let entry = admin.doc.get_exact(elsewhere, format!("{JOIN_PREFIX}{elsewhere}"), false).await?.context("no entry")?;
    assert!(decode(&entry, &admin).await.is_none(), "a record signed for another space is refused");

    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn the_admin_lists_pending_requests_and_admits_only_what_they_name() -> Result<()> {
    let admin = admin().await?;
    let own = admin.node.endpoint.as_ref().unwrap().secret_key().clone();
    let stranger = iroh::SecretKey::generate();
    let (second, second_author) = new_device();
    let (pending, pending_author) = new_device();
    let (_, padded_author) = new_device();
    admin.join_entry(&second_author, &own, *own.public().as_bytes(), "Admin phone", 0).await?;
    admin.join_entry(&pending_author, &stranger, *stranger.public().as_bytes(), "Bob", 0).await?;
    admin.join_entry(&padded_author, &stranger, *stranger.public().as_bytes(), "Big", 1024).await?;

    let mut requests: Vec<(String, bool)> = admin.requests().await?.into_iter().map(|r| (r.device, r.known_identity)).collect();
    requests.sort();
    let mut expected = vec![(second.to_string(), true), (pending.to_string(), false)];
    expected.sort();
    assert_eq!(requests, expected, "the admin's own identity is known, a record over 1 KiB is skipped, the admin itself is no request");

    let refused = admin.group.admit(&admin.doc, &admin.blobs, pending, own.public()).await.unwrap_err().to_string();
    assert!(refused.contains("names another identity"), "{refused}");
    let (unknown, _) = new_device();
    let refused = admin.group.admit(&admin.doc, &admin.blobs, unknown, stranger.public()).await.unwrap_err().to_string();
    assert!(refused.contains("no join request"), "{refused}");
    let members = admin.group.members(&admin.doc, &admin.blobs).await?;
    assert_eq!(members.iter().map(|m| m.author_id.clone()).collect::<Vec<_>>(), vec![admin.group.device().to_string()], "requests are no members");
    assert!(!admin.group.must_hand_over().await, "a lone admin may leave");
    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn root_node_names_are_checked_and_approved_ones_are_listed() -> Result<()> {
    let admin = admin().await?;
    let root = iroh::SecretKey::generate().public();
    for name in [String::new(), "   ".into(), "x".repeat(256)] {
        let refused = admin.group.approve_relay(root, name).await.unwrap_err().to_string();
        assert_eq!(refused, "a root node name must have 1 to 255 bytes");
    }
    let own = admin.node.endpoint.as_ref().unwrap().id();
    assert!(admin.group.approve_relay(own, "me".into()).await.is_err(), "the admin's identity is no root node");
    admin.group.approve_relay(root, format!(" {} ", "r".repeat(255))).await?;
    let relays: Vec<(String, String, bool)> = admin
        .group
        .members(&admin.doc, &admin.blobs)
        .await?
        .into_iter()
        .filter(|m| m.is_relay)
        .map(|m| (m.author_id, m.display_name, m.endpoint_id == root.to_string()))
        .collect();
    assert_eq!(relays, vec![(root.to_string(), "r".repeat(255), true)], "the name is trimmed and the relay listed under its endpoint");
    admin.group.remove_relay(root).await?;
    assert!(admin.group.members(&admin.doc, &admin.blobs).await?.iter().all(|m| !m.is_relay));
    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn archive_grants_refuse_plain_chat_and_go_inert_once_removed() -> Result<()> {
    let admin = admin().await?;
    let me = *admin.group.device().as_bytes();
    let (plain, vault, foreign) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    admin
        .group
        .grant(|grants| {
            grants.rooms.push(room_grant(plain, false));
            let mut other = room_grant(foreign, false);
            other.archive = Some(ArchiveSpec::new(1, vec![[1; 32]]).unwrap());
            grants.rooms.push(other);
            let mut archive = room_grant(vault, false);
            archive.archive = Some(ArchiveSpec::new(1, vec![me]).unwrap());
            grants.rooms.push(archive);
        })
        .await?;
    let text = || MessageContent::Text { text: "x".into() };
    admin.group.send_chat(plain, text(), 1).await?;
    let refused = admin.group.send_chat(vault, text(), 1).await.unwrap_err().to_string();
    assert_eq!(refused, "an archive room never sends plain messages");
    assert!(admin.group.archive_spec(vault).await.is_some());
    assert!(admin.group.archive_spec(plain).await.is_none());
    assert!(admin.group.archive_spec(foreign).await.is_none(), "a spec that doesn't list this device is not ours");
    let refusal = |result: Result<()>| result.unwrap_err().to_string();
    let unknown = Uuid::new_v4();
    assert_eq!(refusal(admin.group.remove_archive_room(unknown).await), format!("no room {unknown} in this space"));
    assert_eq!(refusal(admin.group.remove_archive_room(plain).await), format!("room {plain} is not an archive room"));
    assert_eq!(removable(&admin).await, HashSet::from([vault, foreign]), "the admin may remove every archive room, readable or not");

    admin.group.remove_archive_room(vault).await?;
    assert!(admin.group.archive_spec(vault).await.is_none(), "a removed grant has no spec");
    assert!(admin.group.archive_view(vault).await.is_none());
    assert!(admin.group.archive_receive(vault, member(admin.group.device()), vec![0], true).await.is_none(), "messages of a removed room are dropped");
    assert_eq!(removable(&admin).await, HashSet::from([foreign]), "a removed room is no longer removable");
    assert!(admin.group.grants().await.rooms.iter().any(|grant| grant.id == vault && grant.removed));
    admin.group.start_archives().await;
    assert!(!admin.group.archives.file.lock().await.has(vault), "no key generation starts for a removed room");
    assert_eq!(refusal(admin.group.remove_archive_room(vault).await), format!("archive room {vault} was already removed"));
    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn a_withdrawn_join_request_is_not_written_again() -> Result<()> {
    let admin = admin().await?;
    let device = admin.group.device();
    let key = format!("{JOIN_PREFIX}{device}");
    assert!(admin.doc.get_exact(device, key.clone(), false).await?.is_some_and(|entry| entry.content_len() > 0));
    admin.doc.del(device, key.clone()).await?;
    admin.group.ensure_join_request(&admin.doc, &admin.blobs).await?;
    let entry = admin.doc.get_exact(device, key, true).await?.context("the tombstone is gone")?;
    assert_eq!(entry.content_len(), 0, "a device that left is not announced again");
    admin.close().await;
    Ok(())
}

async fn rotated(admin: &Admin, rotation: Rotation) -> Result<bool> {
    let before = admin.own_messages().await?;
    *admin.group.rotation.lock().await = rotation;
    admin.group.rotate_if_due().await;
    Ok(admin.own_messages().await? > before)
}

#[tokio::test]
async fn the_admin_sends_a_key_update_when_one_is_due() -> Result<()> {
    let admin = admin().await?;
    let now = now_secs();
    assert!(!rotated(&admin, Rotation { at: now, owed: false }).await?, "a recent update is not repeated");
    assert!(rotated(&admin, Rotation { at: now, owed: true }).await?, "an owed update is sent");
    assert!(rotated(&admin, Rotation { at: now - ROTATION_INTERVAL_SECS - 60, owed: false }).await?, "a day after the last update another one is due");
    assert!(rotated(&admin, Rotation { at: now + 3600, owed: false }).await?, "a time in the future counts as due");
    let saved = load_rotation(&admin.group.rotation_path).await?.context("no rotation file")?;
    assert!(!saved.owed && saved.at >= now && saved.at <= now_secs(), "the update is recorded");
    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn members_and_known_identities_follow_the_approved_pairs_of_current_members() -> Result<()> {
    let admin = admin().await?;
    let device = admin.group.device();
    let former = iroh::SecretKey::generate();
    let (gone, _) = new_device();
    admin.group.grant(|grants| grants.devices.push(DeviceGrant { device: *gone.as_bytes(), identity: *former.public().as_bytes() })).await?;
    let (newcomer, newcomer_author) = new_device();
    admin.join_entry(&newcomer_author, &former, *former.public().as_bytes(), "Back", 0).await?;
    let requests = admin.requests().await?;
    let request = requests.iter().find(|r| r.device == newcomer.to_string()).context("no request")?;
    assert!(!request.known_identity, "an identity approved only for a device that is no member is not known");

    assert_eq!(names(&admin).await, vec![device.to_string()]);
    let other = iroh::SecretKey::generate();
    let signature = other.sign(&join_message(admin.space, device, other.public().as_bytes(), "Admin")).to_bytes().to_vec();
    let bytes = postcard::to_allocvec(&JoinRecord { display_name: "Admin".into(), identity: *other.public().as_bytes(), signature })?;
    admin.doc.set_bytes(device, format!("{JOIN_PREFIX}{device}"), bytes).await?;
    assert!(names(&admin).await.is_empty(), "a device whose record names another identity than the approved one is not listed");
    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn relays_and_handovers_are_refused_for_the_wrong_devices() -> Result<()> {
    let admin = admin().await?;
    let device = admin.group.device();
    let former = iroh::SecretKey::generate();
    let (gone, _) = new_device();
    admin.group.grant(|grants| grants.devices.push(DeviceGrant { device: *gone.as_bytes(), identity: *former.public().as_bytes() })).await?;
    let refusal = |result: Result<()>| result.unwrap_err().to_string();
    let as_endpoint = |author: AuthorId| iroh::EndpointId::from_bytes(author.as_bytes()).unwrap();
    assert_eq!(refusal(admin.group.approve_relay(as_endpoint(gone), "old".into()).await), "that endpoint belongs to a member or a former member");
    assert_eq!(refusal(admin.group.approve_relay(former.public(), "old".into()).await), "that endpoint belongs to a member or a former member");
    let root = iroh::SecretKey::generate().public();
    admin.group.approve_relay(root, "root".into()).await?;
    admin.group.remove_relay(root).await?;
    assert_eq!(refusal(admin.group.approve_relay(root, "again".into()).await), "that root node was approved before; a removed root node can't be approved again");
    assert_eq!(refusal(admin.group.remove_relay(root).await), "no approved root node with that endpoint");

    let info = admin.node.docs.as_ref().unwrap().create().await?;
    assert_eq!(refusal(admin.group.make_admin(&info, device, false).await), "this device is already the admin");
    let (stranger, _) = new_device();
    assert_eq!(refusal(admin.group.make_admin(&info, stranger, false).await), "that device was never admitted");
    let refused = refusal(admin.group.make_admin(&info, gone, false).await);
    assert!(refused.contains("is not a member"), "{refused}");
    assert!(admin.group.grants().await.info.is_none(), "a refused handover hands out no info ticket");
    assert!(admin.group.is_admin());
    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn opening_the_group_downloads_only_join_records_through_iroh_docs() -> Result<()> {
    let admin = admin().await?;
    let policy = admin.doc.get_download_policy().await?;
    assert_eq!(policy, DownloadPolicy::NothingExcept(vec![FilterKind::Prefix(JOIN_PREFIX.as_bytes().to_vec().into())]));
    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn a_join_record_whose_entry_claims_another_size_than_its_blob_is_skipped() -> Result<()> {
    let admin = admin().await?;
    let signer = iroh::SecretKey::generate();
    let identity = *signer.public().as_bytes();
    let (honest, honest_author) = new_device();
    let entry = joined_entry(&admin, &honest_author, &signer, identity, "Bob").await?.context("no entry")?;
    assert!(entry.content_len() <= MAX_JOIN_BYTES);
    let mut liars = Vec::new();
    for over in [true, false] {
        let (liar, liar_author) = new_device();
        admin.node.docs.as_ref().unwrap().author_import(liar_author).await?;
        let signature = signer.sign(&join_message(admin.space, liar, &identity, "Bob")).to_bytes().to_vec();
        let bytes = postcard::to_allocvec(&JoinRecord { display_name: "Bob".into(), identity, signature })?;
        let len = bytes.len() as u64;
        let claim = if over { len + 1 } else { len - 1 };
        assert!(claim > 0 && claim <= MAX_JOIN_BYTES);
        let hash = admin.blobs.blobs().add_bytes(bytes).await?.hash;
        admin.doc.set_hash(liar, format!("{JOIN_PREFIX}{liar}"), hash, claim).await?;
        liars.push(liar);
    }
    let devices: Vec<String> = admin.requests().await?.into_iter().map(|request| request.device).collect();
    assert!(devices.contains(&honest.to_string()), "the honest record is listed: {devices:?}");
    assert!(!devices.contains(&liars[0].to_string()), "a record whose entry claims more than its blob holds is skipped");
    assert!(!devices.contains(&liars[1].to_string()), "a record whose entry claims less than its blob holds is skipped");
    admin.close().await;
    Ok(())
}
