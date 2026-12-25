use super::*;
use crate::Identity;
use crate::room::MessageContent;
use std::time::Duration;
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(60);

async fn local_node(name: &str) -> Result<(Node, TempDir)> {
    let dir = tempfile::tempdir()?;
    let mut node = Node::new(Identity::new(name));
    node.open_storage(dir.path())?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    node.start_read_tracking().await?;
    Ok((node, dir))
}

async fn eventually<F, Fut>(mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if check().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn status(node: &Node, space: Uuid, room: Uuid) -> Option<ArchiveStatus> {
    node.snapshot().await.spaces.into_iter().find(|s| s.id == space)?.archives.remove(&room).map(|view| view.status)
}

async fn texts(space: &Space, room: Uuid) -> Vec<String> {
    let Ok(room) = space.room(room).await else { return Vec::new() };
    let mut texts: Vec<String> = room
        .list_messages()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|message| match message.message.content {
            MessageContent::Text { text } => Some(text),
            _ => None,
        })
        .collect();
    texts.sort();
    texts
}

async fn ready_archive(node: &Node, space: &Space) -> Result<Uuid> {
    let device = space.writable_author()?;
    let room = space.create_archive_room(node, device, "vault", 1, vec![device]).await?.context("the admin is a shareholder")?;
    anyhow::ensure!(
        eventually(|| async { status(node, space.id(), room.id).await == Some(ArchiveStatus::Unlocked) }).await,
        "the single shareholder never finished its key generation: {:?}",
        status(node, space.id(), room.id).await
    );
    Ok(room.id)
}

#[tokio::test]
async fn a_single_shareholder_reopens_its_archive_with_its_own_answer() -> Result<()> {
    let (node, _dir) = local_node("solo").await?;
    let space = node.create_space_v2("vaults").await?;
    let room = ready_archive(&node, &space).await?;
    node.send_message(space.id(), room, "kept").await?;
    assert!(eventually(|| async { texts(&space, room).await == ["kept"] }).await, "the own message never showed");

    node.lock_archive(space.id(), room).await?;
    assert!(texts(&space, room).await.is_empty(), "a lock hides the history");
    assert_eq!(status(&node, space.id(), room).await, Some(ArchiveStatus::Locked));

    node.request_unlock(space.id(), room).await?;
    assert!(
        eventually(|| async { status(&node, space.id(), room).await == Some(ArchiveStatus::Unlocked) }).await,
        "k = 1 needs no other answer: {:?}",
        status(&node, space.id(), room).await
    );
    assert_eq!(texts(&space, room).await, ["kept"], "the reopened history holds the message once");
    node.shutdown().await
}

async fn cleartext(space: &Space, author: AuthorId, key: String) -> Result<Option<Vec<u8>>> {
    let Some(entry) = space.info.get_exact(author, key, false).await? else { return Ok(None) };
    Ok(Some(space.blobs.blobs().get_bytes(entry.content_hash()).await?.to_vec()))
}

fn read_only(ticket: &str) -> bool {
    ticket.parse::<DocTicket>().is_ok_and(|ticket| matches!(ticket.capability, iroh_docs::Capability::Read(_)))
}

#[tokio::test]
async fn a_v2_room_leaves_only_a_cleartext_read_pointer_in_the_info_doc() -> Result<()> {
    let (node, _dir) = local_node("pointers").await?;
    let space = node.create_space_v2("space").await?;
    let device = space.writable_author()?;
    let room = space.create_room(&node, device, "general").await?;
    let call = space.create_call_room(&node, device, "voice").await?;

    let bytes = cleartext(&space, device, format!("{ROOM_RELAY_PREFIX}{}", room.id)).await?.context("no room pointer")?;
    let pointer: RoomRelayRecord = postcard::from_bytes(&bytes)?;
    assert_eq!(pointer.id, room.id);
    assert!(read_only(&pointer.messages_ticket) && read_only(&pointer.media_ticket), "relays get read tickets only");
    let bytes = cleartext(&space, device, format!("{CALLROOM_RELAY_PREFIX}{}", call.id)).await?.context("no call room pointer")?;
    let pointer: CallRoomRelayRecord = postcard::from_bytes(&bytes)?;
    assert_eq!(pointer.id, call.id);
    assert!(read_only(&pointer.ticket));

    assert!(sealed_doc::scan_prefix(&space.info, ROOM_PREFIX, Scan::LatestPerKey).await?.is_empty(), "names and keys travel as grants only");
    assert!(sealed_doc::scan_prefix(&space.info, CALLROOM_PREFIX, Scan::LatestPerKey).await?.is_empty());
    let grants = space.group()?.grants().await;
    assert!(grants.rooms.iter().any(|grant| grant.id == room.id && grant.name == "general"));
    assert!(grants.call_rooms.iter().any(|grant| grant.id == call.id && grant.name == "voice"));
    node.shutdown().await
}

#[tokio::test]
async fn a_legacy_space_publishes_sealed_records_and_resolves_its_rooms() -> Result<()> {
    let (node, _dir) = local_node("legacy").await?;
    let mut events = node.events.subscribe();
    let space = node.create_space("legacy").await?;
    let author = space.writable_author()?;
    let room = space.create_room(&node, author, "general").await?;
    let call = space.create_call_room(&node, author, "voice").await?;

    let record = space.sealed()?.info.get_exact(&format!("{ROOM_PREFIX}{}", room.id)).await?.context("no sealed room record")?;
    let record: RoomRecord = postcard::from_bytes(&record.1)?;
    assert_eq!((record.id, record.name.as_str()), (room.id, "general"));
    let pointer: RoomRelayRecord = postcard::from_bytes(&cleartext(&space, author, format!("{ROOM_RELAY_PREFIX}{}", room.id)).await?.context("no pointer")?)?;
    assert!(read_only(&pointer.messages_ticket));
    let pointer: CallRoomRelayRecord = postcard::from_bytes(&cleartext(&space, author, format!("{CALLROOM_RELAY_PREFIX}{}", call.id)).await?.context("no pointer")?)?;
    assert!(read_only(&pointer.ticket));

    assert_eq!(space.room(room.id).await?.id, room.id);
    assert_eq!(space.call_room(call.id).await?.id, call.id);
    let unknown = Uuid::new_v4();
    assert_eq!(space.room(unknown).await.err().context("found")?.to_string(), format!("room {unknown} not found in space {}", space.id()));
    assert_eq!(space.call_room(unknown).await.err().context("found")?.to_string(), format!("call room {unknown} not found in space {}", space.id()));
    let (mut new_rooms, mut new_calls) = (0, 0);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while let Ok(Ok(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
        match event {
            AppEvent::NewRoom { room_id, .. } if room_id == room.id => new_rooms += 1,
            AppEvent::NewCallRoom { room_id, .. } if room_id == call.id => new_calls += 1,
            _ => {}
        }
    }
    assert_eq!((new_rooms, new_calls), (1, 1), "the creator hears of each room once");
    let snapshot = space.snapshot(node.presence()).await;
    assert_eq!(snapshot.rooms.iter().map(|r| r.id).collect::<Vec<_>>(), vec![room.id]);
    assert_eq!(snapshot.call_rooms.iter().map(|r| r.id).collect::<Vec<_>>(), vec![call.id]);
    assert!(snapshot.admin.is_none() && snapshot.device.is_none(), "a legacy space has no admin and no device");
    node.shutdown().await
}

#[tokio::test]
async fn member_records_count_only_under_their_signers_key() -> Result<()> {
    let (node, _dir) = local_node("members").await?;
    let space = node.create_space("members").await?;
    let me = space.writable_author()?;
    let docs = node.docs.as_ref().unwrap();
    let [honest, squatter, liar, fake_relay, relay] = [
        docs.author_create().await?,
        docs.author_create().await?,
        docs.author_create().await?,
        docs.author_create().await?,
        docs.author_create().await?,
    ];
    let victim = docs.author_create().await?;
    let member = |author: AuthorId, is_relay: bool| Member {
        author_id: author.to_string(),
        endpoint_id: author.to_string(),
        display_name: author.fmt_short().to_string(),
        joined_at: 1,
        is_relay,
    };
    let sealed = space.sealed()?;
    let put = |author: AuthorId, key: String, member: Member| async move {
        sealed.members.put(author, key, &postcard::to_allocvec(&member)?).await
    };
    put(honest, format!("{MEMBER_PREFIX}{honest}"), member(honest, false)).await?;
    put(squatter, format!("{MEMBER_PREFIX}{victim}"), member(squatter, false)).await?;
    put(liar, format!("{MEMBER_PREFIX}{liar}"), member(victim, false)).await?;
    space.members.set_bytes(fake_relay, format!("{RELAY_PREFIX}{fake_relay}"), postcard::to_allocvec(&member(fake_relay, false))?).await?;
    space.members.set_bytes(relay, format!("{RELAY_PREFIX}{relay}"), postcard::to_allocvec(&member(relay, true))?).await?;

    let mut listed: Vec<(String, bool)> = space.list_members().await?.into_iter().map(|m| (m.author_id, m.is_relay)).collect();
    listed.sort();
    let mut expected = vec![(me.to_string(), false), (honest.to_string(), false), (relay.to_string(), true)];
    expected.sort();
    assert_eq!(listed, expected);
    let squatted = space.members.get_exact(squatter, format!("{MEMBER_PREFIX}{victim}"), false).await?.context("no entry")?;
    let plaintext = sealed.members.open(&squatted).await.context("unreadable")?;
    assert!(decode_member(&squatted, MEMBER_PREFIX, &plaintext).is_none(), "a record under another author's key is refused");
    let own = space.members.get_exact(honest, format!("{MEMBER_PREFIX}{honest}"), false).await?.context("no entry")?;
    assert!(decode_member(&own, MEMBER_PREFIX, &sealed.members.open(&own).await.context("unreadable")?).is_some());
    assert_eq!(space.call_peers().await?, HashSet::from([node.endpoint.as_ref().unwrap().id().to_string(), honest.to_string()]), "relays never join calls");
    node.shutdown().await
}

#[tokio::test]
async fn archive_operations_need_an_encrypted_space_and_an_archive_room() -> Result<()> {
    let (node, _dir) = local_node("refusals").await?;
    let legacy = node.create_space("legacy").await?;
    let author = legacy.writable_author()?;
    let plain = legacy.create_room(&node, author, "general").await?;
    let refused = |result: Result<()>| result.unwrap_err().to_string();
    assert_eq!(refused(legacy.remove_archive_room(plain.id, &node.events).await), NO_GROUP);
    assert_eq!(refused(legacy.request_unlock(plain.id, &node.events).await.map(|_| ())), NO_GROUP);
    assert!(legacy.archive_rooms().await.is_empty());
    assert!(legacy.unlock_requests().await.is_empty());
    assert!(legacy.share_unlock(vec![Uuid::new_v4()], &node.events).await.is_empty());

    let space = node.create_space_v2("space").await?;
    let device = space.writable_author()?;
    let room = space.create_room(&node, device, "general").await?;
    assert_eq!(refused(space.request_unlock(room.id, &node.events).await.map(|_| ())), format!("room {} is not an archive room", room.id));
    assert_eq!(refused(node.lock_archive(space.id(), room.id).await), format!("room {} is not an archive room", room.id));
    assert!(space.archive_rooms().await.is_empty(), "an ordinary room is not removable as an archive");
    node.shutdown().await
}

fn grant(id: Uuid, messages: &str, media: &str, archive: Option<ArchiveSpec>, removed: bool) -> RoomGrant {
    RoomGrant { id, name: "granted".into(), messages_ticket: messages.into(), media_ticket: media.into(), key: [9; 32], archive, removed }
}

#[tokio::test]
async fn applied_grants_skip_rooms_this_device_may_not_have() -> Result<()> {
    let (node, _dir) = local_node("grants").await?;
    let space = node.create_space_v2("space").await?;
    let device = space.writable_author()?;
    let docs = node.docs.as_ref().unwrap();
    let mut tickets = Vec::new();
    for _ in 0..8 {
        tickets.push(docs.create().await?.share(ShareMode::Write, AddrInfoOptions::RelayAndAddresses).await?.to_string());
    }
    let mine = ArchiveSpec::new(1, vec![*device.as_bytes()])?;
    let others = ArchiveSpec::new(1, vec![[1; 32]])?;
    let (plain, foreign, removed, vault) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let grants = Grants {
        rooms: vec![
            grant(plain, &tickets[0], &tickets[1], None, false),
            grant(foreign, &tickets[2], &tickets[3], Some(others), false),
            grant(removed, &tickets[4], &tickets[5], Some(mine.clone()), true),
            grant(vault, &tickets[6], &tickets[7], Some(mine), false),
        ],
        ..Grants::default()
    };
    let mut events = node.events.subscribe();
    space.apply_grants(&grants, &node.events).await;
    let mut rooms: Vec<Uuid> = space.rooms.lock().await.iter().map(|room| room.id).collect();
    rooms.sort();
    let mut expected = vec![plain, vault];
    expected.sort();
    assert_eq!(rooms, expected, "neither a room of other shareholders nor a room that arrives removed is set up");
    assert!(space.room(vault).await?.is_archive());
    let mut announced = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let AppEvent::NewRoom { room_id, .. } | AppEvent::RoomRemoved { room_id, .. } = event {
            announced.push(room_id);
        }
    }
    assert!(!announced.contains(&foreign) && !announced.contains(&removed), "nothing is announced for them");
    space.apply_grants(&grants, &node.events).await;
    assert_eq!(space.rooms.lock().await.len(), 2, "applying the same grants again adds nothing");
    node.shutdown().await
}
