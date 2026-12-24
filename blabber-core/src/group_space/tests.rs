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
