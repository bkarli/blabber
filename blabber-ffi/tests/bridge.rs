use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blabber_ffi::{AppEventFfi, ArchiveStatusFfi, BlabberClient, EventListener, MessageContentFfi};
use tempfile::TempDir;

#[derive(Default)]
struct Recorder(Mutex<Vec<AppEventFfi>>);

impl EventListener for Recorder {
    fn on_event(&self, event: AppEventFfi) {
        self.0.lock().unwrap().push(event);
    }
}

impl Recorder {
    fn any(&self, f: impl Fn(&AppEventFfi) -> bool) -> bool {
        self.0.lock().unwrap().iter().any(f)
    }

    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn any_after(&self, from: usize, f: impl Fn(&AppEventFfi) -> bool) -> bool {
        self.0.lock().unwrap().iter().skip(from).any(f)
    }
}

struct Peer {
    client: Arc<BlabberClient>,
    events: Arc<Recorder>,
    _dir: TempDir,
}

fn peer(name: &str) -> Peer {
    let dir = tempfile::tempdir().unwrap();
    let client = BlabberClient::new(dir.path().to_string_lossy().into_owned()).unwrap();
    let events = Arc::new(Recorder::default());
    client.set_event_listener(events.clone());
    client.create_identity(name.into(), "pw".into()).unwrap();
    Peer { client, events, _dir: dir }
}

fn wait_for(secs: u64, mut check: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    check()
}

fn knows_member(client: &BlabberClient, space_id: &str, count: usize) -> bool {
    client
        .snapshot()
        .map(|s| s.spaces.iter().any(|sp| sp.id == space_id && sp.members.len() >= count))
        .unwrap_or(false)
}

fn shared_space(a: &Peer, b: &Peer) -> String {
    let space = a.client.create_server("Test".into(), false).unwrap();
    let invite = a.client.get_invite(space.id.clone()).unwrap();
    let joined = b.client.join_space(invite).unwrap();
    assert_eq!(joined.id, space.id);
    assert!(
        wait_for(60, || knows_member(&a.client, &space.id, 2) && knows_member(&b.client, &space.id, 2)),
        "peers never saw each other as members"
    );
    space.id
}

#[test]
fn identity_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let client = BlabberClient::new(dir.path().to_string_lossy().into_owned()).unwrap();

    assert!(client.snapshot().is_err());
    assert_eq!(client.create_identity("Alice".into(), "pw".into()).unwrap(), "Alice");
    assert!(client.create_identity("Alice".into(), "pw".into()).is_err());
    assert_eq!(client.list_identities().unwrap(), vec!["Alice".to_string()]);

    client.logout().unwrap();
    assert!(client.snapshot().is_err());
    assert!(client.verify_password("Alice".into(), "pw".into()));
    assert!(!client.verify_password("Alice".into(), "wrong".into()));
    assert!(!client.verify_password("Nobody".into(), "pw".into()));
    assert!(client.snapshot().is_err(), "verify_password started a session");
    assert!(client.login("Alice".into(), "wrong".into()).is_err());
    assert_eq!(client.login("Alice".into(), "pw".into()).unwrap(), "Alice");

    let space = client.create_server("Mine".into(), false).unwrap();
    client.logout().unwrap();
    client.login("Alice".into(), "pw".into()).unwrap();
    let snap = client.snapshot().unwrap();
    assert!(snap.spaces.iter().any(|s| s.id == space.id), "space not restored after login");

    client.delete_identity("Alice".into()).unwrap();
    assert!(client.list_identities().unwrap().is_empty());
}

#[test]
fn input_is_validated() {
    let a = peer("Alice");
    assert!(a.client.create_server("  ".into(), false).is_err());
    assert!(a.client.join_space("".into()).is_err());
    assert!(a.client.leave_space("not-a-uuid".into()).is_err());
    assert!(a.client.create_room(uuid_str(), "room".into()).is_err());
    assert!(a.client.render_voice_frames(960).iter().all(|s| *s == 0.0));
    a.client.push_voice_frames(vec![0.5; 960]);
    let err = a
        .client
        .create_identity(format!("a{}", "!".repeat(300)), "pw".into())
        .unwrap_err();
    assert!(err.to_string().contains("255"), "unexpected error: {err}");
    assert_eq!(a.client.list_identities().unwrap(), vec!["Alice".to_string()]);
    assert!(a.client.my_endpoint_id().is_ok());
}

fn uuid_str() -> String {
    "00000000-0000-4000-8000-000000000000".into()
}

#[test]
fn rooms_and_messages_sync_between_two_clients() {
    let a = peer("Alice");
    let b = peer("Bob");
    let space_id = shared_space(&a, &b);

    let room = a.client.create_room(space_id.clone(), "general".into()).unwrap();
    assert!(
        wait_for(60, || b.events.any(|e| matches!(e, AppEventFfi::NewRoom { room_id, .. } if *room_id == room.id))),
        "bob never got NewRoom"
    );

    a.client.send_message(space_id.clone(), room.id.clone(), "hello bob".into()).unwrap();
    assert!(a.client.send_message(space_id.clone(), room.id.clone(), "   ".into()).is_err());

    let got = wait_for(60, || {
        b.events.any(|e| matches!(e, AppEventFfi::NewMessage { message, .. }
            if matches!(&message.content, MessageContentFfi::Text { text } if text == "hello bob")))
    });
    assert!(got, "bob never got the message");

    let listed = b.client.list_messages(space_id.clone(), room.id.clone()).unwrap();
    assert_eq!(listed.len(), 1);
    let snap = b.client.snapshot().unwrap();
    assert!(snap.unread.contains(&room.id));
    let alice = snap.spaces[0].members.iter().find(|m| !m.is_me).expect("alice missing");
    assert_eq!(alice.display_name, "Alice");

    b.client.set_active_room(Some(space_id.clone()), Some(room.id.clone())).unwrap();
    assert!(!b.client.snapshot().unwrap().unread.contains(&room.id));

    b.client.leave_space(space_id.clone()).unwrap();
    assert!(b.client.snapshot().unwrap().spaces.is_empty());
}

#[test]
fn an_encrypted_space_is_administered_through_the_bridge() {
    let a = peer("Alice");
    let b = peer("Bob");
    let space = a.client.create_server("Secret".into(), true).unwrap();
    assert!(space.admin.is_some() && space.admin == space.device, "the creator is the admin");
    let invite = a.client.get_invite(space.id.clone()).unwrap();
    let joined = b.client.join_space(invite).unwrap();
    assert_eq!(joined.id, space.id);
    assert_eq!(joined.admin, space.admin, "the joiner knows the admin");
    let device = joined.device.clone().expect("the joiner has its own device");
    assert_ne!(Some(device.clone()), space.admin);

    assert!(
        wait_for(60, || a.events.any(|e| matches!(e, AppEventFfi::JoinRequestsChanged { space_id } if *space_id == space.id))),
        "the admin was told about the join request"
    );
    let request = {
        let mut found = None;
        wait_for(60, || {
            found = a.client.join_requests(space.id.clone()).unwrap().into_iter().find(|r| r.device == device);
            found.is_some()
        });
        found.expect("the join request reaches the admin")
    };
    assert_eq!(request.display_name, "Bob");
    assert_eq!(request.endpoint_id, b.client.my_endpoint_id().unwrap());
    assert!(b.client.join_requests(space.id.clone()).is_err(), "only the admin sees join requests");

    a.client.admit(space.id.clone(), request.device.clone(), request.endpoint_id.clone()).unwrap();
    assert!(
        wait_for(60, || b.client.snapshot().map(|s| s.spaces.iter().any(|sp| sp.id == space.id && sp.members.iter().any(|m| m.author_id == device))).unwrap_or(false)),
        "the admitted device sees itself as a member"
    );
    let room = a.client.create_room(space.id.clone(), "general".into()).unwrap();
    assert!(b.client.create_room(space.id.clone(), "nope".into()).is_err(), "only the admin creates rooms");
    assert!(wait_for(60, || b.client.snapshot().map(|s| s.spaces.iter().any(|sp| sp.rooms.iter().any(|r| r.id == room.id))).unwrap_or(false)));

    let own = a.client.my_endpoint_id().unwrap();
    let relay_listed = |peer: &Peer, relay: &str, wanted: bool| {
        wait_for(60, || {
            peer.client
                .snapshot()
                .map(|s| s.spaces.iter().any(|sp| sp.id == space.id && sp.members.iter().any(|m| m.is_relay && m.endpoint_id == relay) == wanted))
                .unwrap_or(false)
        })
    };
    assert!(a.client.approve_relay(space.id.clone(), own, "Root".into()).is_err(), "the admin's own endpoint is a member, no relay");
    let relay = iroh::SecretKey::generate().public().to_string();
    assert!(b.client.approve_relay(space.id.clone(), relay.clone(), "Root".into()).is_err(), "only the admin approves relays");
    a.client.approve_relay(space.id.clone(), relay.clone(), "Root".into()).unwrap();
    assert!(relay_listed(&b, &relay, true), "the member lists the approved relay");
    a.client.remove_relay(space.id.clone(), relay.clone()).unwrap();
    assert!(relay_listed(&b, &relay, false), "the member drops the removed relay");

    assert!(b.client.make_admin(space.id.clone(), request.device.clone(), false).is_err(), "only the admin hands over");
    assert!(a.client.leave_space(space.id.clone()).is_err(), "the admin left without a successor");

    let identity = request.endpoint_id.clone();
    assert_eq!(a.client.remove_member(space.id.clone(), identity).unwrap(), 1);
    assert!(
        wait_for(60, || b.client.snapshot().map(|s| s.spaces.iter().any(|sp| sp.id == space.id && sp.members.is_empty())).unwrap_or(false)),
        "the removed device sees no members"
    );
    assert!(a.client.snapshot().unwrap().broken.is_empty());
}

fn archive_status(client: &BlabberClient, space_id: &str, room_id: &str) -> Option<ArchiveStatusFfi> {
    client
        .snapshot()
        .ok()?
        .spaces
        .into_iter()
        .find(|sp| sp.id == space_id)?
        .archives
        .remove(room_id)
        .map(|view| view.status)
}

#[test]
fn an_archive_room_is_unlocked_through_the_bridge() {
    let a = peer("Alice");
    let b = peer("Bob");
    let space = a.client.create_server("Vault".into(), true).unwrap();
    let admin = space.device.clone().unwrap();
    let joined = b.client.join_space(a.client.get_invite(space.id.clone()).unwrap()).unwrap();
    let member = joined.device.clone().unwrap();
    let mut request = None;
    assert!(wait_for(60, || {
        request = a.client.join_requests(space.id.clone()).unwrap().into_iter().find(|r| r.device == member);
        request.is_some()
    }));
    let request = request.unwrap();
    a.client.admit(space.id.clone(), request.device, request.endpoint_id).unwrap();
    assert!(wait_for(60, || knows_member(&a.client, &space.id, 2) && knows_member(&b.client, &space.id, 2)));

    let room = a
        .client
        .create_archive_room(space.id.clone(), " vault ".into(), 2, vec![admin.clone(), member.clone()])
        .unwrap()
        .expect("the admin is a shareholder, so it gets the room");
    assert_eq!(room.name, "vault");
    for peer in [&a, &b] {
        assert!(
            wait_for(120, || archive_status(&peer.client, &space.id, &room.id) == Some(ArchiveStatusFfi::Unlocked)),
            "both shareholders finish the key setup"
        );
    }

    a.client.send_message(space.id.clone(), room.id.clone(), "from alice".into()).unwrap();
    b.client.send_message(space.id.clone(), room.id.clone(), "from bob".into()).unwrap();
    assert!(wait_for(60, || b.client.list_messages(space.id.clone(), room.id.clone()).unwrap().len() == 2));

    b.client.lock_archive(space.id.clone(), room.id.clone()).unwrap();
    assert!(b.client.list_messages(space.id.clone(), room.id.clone()).unwrap().is_empty(), "a locked room lists nothing");
    assert_eq!(archive_status(&b.client, &space.id, &room.id), Some(ArchiveStatusFfi::Locked));

    assert_eq!(
        b.client.request_unlock(space.id.clone(), room.id.clone()).unwrap(),
        ArchiveStatusFfi::Unlocking { approvals: 1, needed: 2 }
    );
    let mut asked = Vec::new();
    assert!(
        wait_for(60, || {
            asked = a.client.unlock_requests(space.id.clone()).unwrap();
            asked.iter().any(|r| r.device == member && r.room_id == room.id)
                && a.events.any(|e| matches!(e, AppEventFfi::UnlockRequestsChanged { space_id } if *space_id == space.id))
        }),
        "the other shareholder lists the request and was told about it"
    );
    let seen = b.events.len();
    let ids: Vec<String> = asked.iter().map(|r| r.request.clone()).collect();
    assert_eq!(a.client.share_unlock(space.id.clone(), ids.clone()).unwrap(), ids);

    assert!(
        wait_for(60, || b.events.any_after(seen, |e| matches!(
            e,
            AppEventFfi::ArchiveChanged { room_id, archive, .. }
                if *room_id == room.id && archive.status == ArchiveStatusFfi::Unlocked
        )) && b.client.list_messages(space.id.clone(), room.id.clone()).unwrap().len() == 2),
        "the requester is unlocked and has its history back"
    );
    let mut texts: Vec<String> = b
        .client
        .list_messages(space.id.clone(), room.id.clone())
        .unwrap()
        .into_iter()
        .filter_map(|m| match m.content {
            MessageContentFfi::Text { text } => Some(text),
            _ => None,
        })
        .collect();
    texts.sort();
    assert_eq!(texts, ["from alice", "from bob"]);
}

#[test]
fn background_refresh_finds_messages_sent_while_logged_out() {
    let a = peer("Alice");
    let b = peer("Bob");
    let space_id = shared_space(&a, &b);
    let room = a.client.create_room(space_id.clone(), "general".into()).unwrap();
    assert!(wait_for(60, || b.events.any(|e| matches!(e, AppEventFfi::NewRoom { room_id, .. } if *room_id == room.id))));
    b.client.set_active_room(Some(space_id.clone()), Some(room.id.clone())).unwrap();
    b.client.set_active_room(None, None).unwrap();
    b.client.logout().unwrap();

    a.client.send_message(space_id.clone(), room.id.clone(), "while you were away".into()).unwrap();

    b.client.login("Bob".into(), "pw".into()).unwrap();
    let started = std::time::Instant::now();
    let unread = b.client.refresh_unread(20).unwrap();
    assert!(started.elapsed() <= Duration::from_secs(21));
    assert_eq!(unread, vec![room.id.clone()], "the new message wasn't picked up");
    assert!(b.client.refresh_unread(0).unwrap().contains(&room.id));
    assert!(peer("Carol").client.refresh_unread(1).unwrap().is_empty());
}

#[test]
fn media_round_trip() {
    let a = peer("Alice");
    let b = peer("Bob");
    let space_id = shared_space(&a, &b);
    let room = a.client.create_room(space_id.clone(), "files".into()).unwrap();
    assert!(wait_for(60, || b.events.any(|e| matches!(e, AppEventFfi::NewRoom { room_id, .. } if *room_id == room.id))));

    let payload: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
    a.client
        .send_file(space_id.clone(), room.id.clone(), "data.bin".into(), "application/octet-stream".into(), payload.clone())
        .unwrap();

    let mut key = None;
    assert!(wait_for(60, || {
        for e in b.events.0.lock().unwrap().iter() {
            if let AppEventFfi::NewMessage { message, .. } = e {
                if let MessageContentFfi::File { media_key, size, .. } = &message.content {
                    assert_eq!(*size, payload.len() as u64);
                    key = Some(media_key.clone());
                }
            }
        }
        key.is_some()
    }));
    let key = key.unwrap();
    let mut bytes = None;
    assert!(wait_for(60, || {
        bytes = b.client.get_media(space_id.clone(), room.id.clone(), key.clone()).unwrap();
        bytes.is_some()
    }));
    assert_eq!(bytes.unwrap(), payload);
}

#[cfg(feature = "ios-voice")]
mod voice {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    fn sine(phase: &mut f32) -> Vec<f32> {
        (0..960)
            .map(|_| {
                *phase += 2.0 * std::f32::consts::PI * 440.0 / 48_000.0;
                0.5 * phase.sin()
            })
            .collect()
    }

    fn loudest_heard(a: &Peer, b: &Peer, millis: u64) -> f32 {
        let mut phase = 0.0;
        let mut loudest: f32 = 0.0;
        for _ in 0..millis / 20 {
            a.client.push_voice_frames(sine(&mut phase));
            loudest = loudest.max(rms(&b.client.render_voice_frames(960)));
            std::thread::sleep(Duration::from_millis(20));
        }
        loudest
    }

    #[test]
    fn voice_flows_between_two_clients_and_respects_mute() {
        let a = peer("Alice");
        let b = peer("Bob");
        let space_id = shared_space(&a, &b);
        let call = a.client.create_call_room(space_id.clone(), "voice".into()).unwrap();
        assert!(wait_for(60, || b.events.any(|e| matches!(e, AppEventFfi::NewCallRoom { room_id, .. } if *room_id == call.id))));

        let state = a.client.join_call_room(space_id.clone(), call.id.clone()).unwrap();
        assert_eq!(state.room_id, call.id);
        assert!(!state.muted);
        assert!(
            wait_for(5, || a.events.any(|e| matches!(e, AppEventFfi::SoundEffect { name } if name == "call-join"))),
            "core's call-join sound never reached the listener"
        );
        b.client.join_call_room(space_id.clone(), call.id.clone()).unwrap();

        let mut heard = 0.0;
        assert!(
            wait_for(30, || {
                heard = loudest_heard(&a, &b, 1000);
                heard > 0.05
            }),
            "bob never heard alice (loudest rms {heard})"
        );

        let muted = a.client.set_muted(true).unwrap().expect("in a call");
        assert!(muted.muted);
        loudest_heard(&a, &b, 600);
        let silent = loudest_heard(&a, &b, 1000);
        assert!(silent < 0.01, "audio still flowing while muted (rms {silent})");

        a.client.leave_call_room().unwrap();
        assert!(a.client.snapshot().unwrap().call.is_none());
        assert!(a.client.render_voice_frames(960).iter().all(|s| *s == 0.0));
        b.client.leave_call_room().unwrap();
    }
}

#[test]
fn background_refresh_gets_a_message_from_a_member_who_is_not_the_creator() {
    let a = peer("Alice");
    let b = peer("Bob");
    let c = peer("Carol");
    let space_id = shared_space(&a, &b);
    c.client.join_space(a.client.get_invite(space_id.clone()).unwrap()).unwrap();
    assert!(wait_for(60, || knows_member(&b.client, &space_id, 3) && knows_member(&c.client, &space_id, 3)));
    let room = a.client.create_room(space_id.clone(), "general".into()).unwrap();
    for p in [&b, &c] {
        assert!(wait_for(60, || p.events.any(|e| matches!(e, AppEventFfi::NewRoom { room_id, .. } if *room_id == room.id))));
    }
    c.client.send_message(space_id.clone(), room.id.clone(), "warm-up".into()).unwrap();
    assert!(wait_for(60, || b.client.list_messages(space_id.clone(), room.id.clone()).unwrap().len() == 1));
    b.client.set_active_room(Some(space_id.clone()), Some(room.id.clone())).unwrap();
    b.client.set_active_room(None, None).unwrap();

    b.client.logout().unwrap();
    a.client.logout().unwrap();
    c.client.send_message(space_id.clone(), room.id.clone(), "alice is offline".into()).unwrap();

    b.client.login("Bob".into(), "pw".into()).unwrap();
    let unread = b.client.refresh_unread(20).unwrap();
    assert_eq!(unread, vec![room.id.clone()], "carol's message didn't reach bob while the room's creator was offline");
}
