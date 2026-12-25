use super::*;

const SPACE: Uuid = Uuid::from_u128(1);

impl ArchiveFile {
    fn receive_now(&mut self, space: Uuid, spec: Option<&ArchiveSpec>, room: Uuid, sender: &[u8; 32], body: &[u8]) -> Outcome {
        self.receive(space, spec, room, sender, body, 20_000 * DAY_MS, &HashSet::new(), true)
    }
}
const ROOM: Uuid = Uuid::from_u128(2);

struct Device {
    id: [u8; 32],
    file: ArchiveFile,
}

fn id(index: usize) -> [u8; 32] {
    [index as u8 + 1; 32]
}

fn fresh(k: u8, n: u8) -> (ArchiveSpec, Vec<Device>) {
    let ids: Vec<[u8; 32]> = (0..usize::from(n)).map(id).collect();
    let spec = ArchiveSpec::new(k, ids.clone()).unwrap();
    let devices = ids
        .into_iter()
        .map(|id| {
            let mut file = ArchiveFile::default();
            assert!(file.initialize(SPACE, &[(ROOM, spec.clone())], &id));
            Device { id, file }
        })
        .collect();
    (spec, devices)
}

fn status(device: &Device, spec: &ArchiveSpec) -> ArchiveStatus {
    device.file.view(ROOM, spec, &HashSet::new()).status
}

fn deliver(devices: &mut [Device], spec: &ArchiveSpec, from: usize, body: &[u8]) -> Vec<Outcome> {
    let sender = devices[from].id;
    devices.iter_mut().map(|device| device.file.receive_now(SPACE, Some(spec), ROOM, &sender, body)).collect()
}

fn take_owed(device: &mut Device) -> Vec<Vec<u8>> {
    let owed: Vec<Vec<u8>> = device.file.owed().into_iter().map(|(_, body)| body).collect();
    for body in &owed {
        device.file.sent(ROOM, body);
    }
    owed
}

fn run(devices: &mut [Device], spec: &ArchiveSpec) -> Vec<Vec<Vec<u8>>> {
    let mut sent = vec![Vec::new(); devices.len()];
    loop {
        let mut progressed = false;
        for from in 0..devices.len() {
            for body in take_owed(&mut devices[from]) {
                deliver(devices, spec, from, &body);
                sent[from].push(body);
                progressed = true;
            }
        }
        if !progressed {
            return sent;
        }
    }
}

fn deliver_to(devices: &mut [Device], spec: &ArchiveSpec, from: usize, body: &[u8], to: &[usize]) -> Vec<bool> {
    let sender = devices[from].id;
    to.iter().map(|&i| devices[i].file.receive_now(SPACE, Some(spec), ROOM, &sender, body).changed).collect()
}

fn reloaded(file: &ArchiveFile) -> ArchiveFile {
    postcard::from_bytes(&postcard::to_allocvec(file).unwrap()).unwrap()
}

fn commit_of(device: &Device) -> Vec<u8> {
    device.file.owed().into_iter().next().unwrap().1
}

fn failed_and_erased(device: &Device) -> bool {
    let archive = &device.file.rooms[&ROOM];
    archive.stage == Stage::Failed
        && archive.secrets.dkg.is_none()
        && archive.secrets.share.is_none()
        && archive.secrets.root.is_none()
        && archive.commits.is_empty()
        && archive.shares.is_empty()
        && archive.live.window.is_none()
        && archive.live.newest.is_empty()
}

#[test]
fn key_generation_follows_the_spec() {
    let (spec, mut devices) = fresh(2, 3);
    let first_commit = commit_of(&devices[0]);
    let sent = run(&mut devices, &spec);
    assert!(sent.iter().all(|bodies| bodies.len() == 3), "one Commit, one Shares and one Verdict each");
    assert!(devices.iter().all(|device| status(device, &spec) == ArchiveStatus::Unlocked));
    let views: Vec<ArchiveView> = devices.iter().map(|device| device.file.view(ROOM, &spec, &HashSet::new())).collect();
    assert!(views[0].fingerprint.is_some() && views.iter().all(|view| view.fingerprint == views[0].fingerprint));
    assert_eq!(sent[0][0], first_commit, "the owed Commit is sent byte for byte");
    for (from, bodies) in sent.iter().enumerate() {
        for body in bodies {
            let outcomes = deliver(&mut devices, &spec, from, body);
            assert!(outcomes.iter().all(|outcome| !outcome.changed && outcome.send.is_empty()), "a redelivered message changes nothing");
        }
    }

    let (spec, mut devices) = fresh(2, 3);
    let commit = commit_of(&devices[1]);
    let stranger = [9u8; 32];
    assert!(!devices[0].file.receive_now(SPACE, Some(&spec), ROOM, &stranger, &commit).changed, "a sender outside S is ignored");
    let other_room = Uuid::from_u128(3);
    assert!(!devices[0].file.receive_now(SPACE, Some(&spec), other_room, &id(1), &commit).changed, "no saved spec");
    assert!(!devices[0].file.receive_now(SPACE, None, ROOM, &id(1), b"junk").changed, "garbage for a room without a spec");
    let mut outsider = ArchiveFile::default();
    assert!(!outsider.initialize(SPACE, &[(ROOM, spec.clone())], &stranger), "a device outside S keeps no state");
    assert!(!outsider.receive_now(SPACE, Some(&spec), ROOM, &id(1), b"junk").changed);
    let other_spec = ArchiveSpec::new(1, spec.shareholders.clone()).unwrap();
    assert!(!devices[0].file.receive_now(SPACE, Some(&other_spec), ROOM, &id(1), &commit).changed, "another spec");
    assert!(!devices[0].file.receive_now(SPACE, Some(&spec), ROOM, &id(1), b"junk").changed, "a garbage body");
    assert!(devices[0].file.receive_now(SPACE, Some(&spec), ROOM, &id(1), &commit).changed);
    let third = commit_of(&devices[2]);
    assert!(!devices[0].file.receive_now(SPACE, Some(&spec), ROOM, &id(1), &third).changed, "a second Commit");

    let resent = commit_of(&devices[2]);
    let reloaded: ArchiveFile = postcard::from_bytes(&postcard::to_allocvec(&devices[2].file).unwrap()).unwrap();
    assert_eq!(reloaded.owed()[0].1, resent, "an owed message survives a save and is resent byte for byte");

    let (spec, mut devices) = fresh(2, 3);
    let third = commit_of(&devices[2]);
    let outcome = devices[0].file.receive_now(SPACE, Some(&spec), ROOM, &id(1), &third);
    assert!(outcome.changed && failed_and_erased(&devices[0]), "a first Commit that fails verification fails the room");

    let complaint = encode(&ArchiveBody::Verdict(Verdict::Complaint(Complaint { against: 1 }))).unwrap();
    let (spec, mut devices) = fresh(2, 3);
    assert!(devices[0].file.receive_now(SPACE, Some(&spec), ROOM, &id(2), &complaint).changed);
    assert!(failed_and_erased(&devices[0]), "a complaint fails the room");
    let confirm = encode(&ArchiveBody::Verdict(Verdict::Confirm(Confirm { digest: [0; 32], check: [0; 32] }))).unwrap();
    assert!(!devices[0].file.receive_now(SPACE, Some(&spec), ROOM, &id(2), &confirm).changed, "failed is final");

    let (spec, mut devices) = fresh(2, 3);
    assert!(devices[1].file.receive_now(SPACE, Some(&spec), ROOM, &id(2), &confirm).changed);
    assert!(!devices[1].file.receive_now(SPACE, Some(&spec), ROOM, &id(2), &complaint).changed, "a Complaint after a Confirm");
    run(&mut devices, &spec);
    assert!(failed_and_erased(&devices[1]), "a Confirm with another digest and check fails the room");
    assert_eq!(status(&devices[1], &spec), ArchiveStatus::Failed);

    let (spec, mut devices) = fresh(2, 3);
    for from in 0..devices.len() {
        for body in take_owed(&mut devices[from]) {
            deliver(&mut devices, &spec, from, &body);
        }
    }
    let shares: Vec<Vec<u8>> = (0..devices.len()).map(|i| take_owed(&mut devices[i]).remove(0)).collect();
    assert!(matches!(postcard::from_bytes::<ArchiveBody>(&shares[1]), Ok(ArchiveBody::Shares(_))));
    deliver(&mut devices, &spec, 1, &shares[2]);
    deliver(&mut devices, &spec, 0, &shares[0]);
    deliver(&mut devices, &spec, 2, &shares[2]);
    run(&mut devices, &spec);
    assert!(devices.iter().all(|device| status(device, &spec) == ArchiveStatus::Failed), "a bad share makes its receiver complain");
}

#[test]
fn only_the_first_message_of_a_kind_and_own_echoes_count() {
    let (spec, mut devices) = fresh(2, 3);
    let commits: Vec<Vec<u8>> = (0..3).map(|i| take_owed(&mut devices[i]).remove(0)).collect();
    for (from, commit) in commits.iter().enumerate() {
        deliver(&mut devices, &spec, from, commit);
    }
    assert!(deliver_to(&mut devices, &spec, 1, &commits[1], &[0]).iter().all(|changed| !changed), "a redelivered Commit during setup");
    let shares: Vec<Vec<u8>> = (0..3).map(|i| take_owed(&mut devices[i]).remove(0)).collect();
    assert_eq!(deliver_to(&mut devices, &spec, 1, &shares[1], &[0]), vec![true]);
    assert_eq!(deliver_to(&mut devices, &spec, 1, &shares[1], &[0]), vec![false], "a redelivered Shares during setup");
    assert_eq!(deliver_to(&mut devices, &spec, 1, &shares[2], &[0]), vec![false], "a second Shares from one sender");
    deliver(&mut devices, &spec, 1, &shares[1]);
    deliver(&mut devices, &spec, 0, &shares[0]);
    deliver(&mut devices, &spec, 2, &shares[2]);

    devices[0].file = reloaded(&devices[0].file);
    let confirms: Vec<Vec<u8>> = (0..3).map(|i| take_owed(&mut devices[i]).remove(0)).collect();
    deliver_to(&mut devices, &spec, 1, &confirms[1], &[0]);
    deliver_to(&mut devices, &spec, 2, &confirms[2], &[0]);
    assert_eq!(status(&devices[0], &spec), ArchiveStatus::SettingUp, "its own Confirm counts only through its echo");
    devices[0].file = reloaded(&devices[0].file);
    deliver_to(&mut devices, &spec, 0, &confirms[0], &[0]);
    assert_eq!(status(&devices[0], &spec), ArchiveStatus::Unlocked);
    for (from, confirm) in confirms.iter().enumerate() {
        deliver_to(&mut devices, &spec, from, confirm, &[1, 2]);
    }
    let views: Vec<ArchiveView> = devices.iter().map(|device| device.file.view(ROOM, &spec, &HashSet::new())).collect();
    assert!(views.iter().all(|view| view.status == ArchiveStatus::Unlocked && view.fingerprint == views[0].fingerprint), "a reload in the middle keeps one key");
}

fn ready_room() -> (ArchiveSpec, Vec<Device>) {
    let (spec, mut devices) = fresh(2, 3);
    run(&mut devices, &spec);
    assert!(devices.iter().all(|device| status(device, &spec) == ArchiveStatus::Unlocked));
    (spec, devices)
}

fn at(day: u32) -> u64 {
    u64::from(day) * DAY_MS + 5_000
}

fn says(devices: &mut [Device], from: usize, day: u32, words: &str) -> Vec<u8> {
    let content = MessageContent::Text { text: words.into() };
    devices[from].file.seal(SPACE, ROOM, &id(from), &content, at(day), day).unwrap()
}

fn hears(device: &mut Device, spec: &ArchiveSpec, from: usize, body: &[u8], today: u32, current: &[usize]) -> Option<String> {
    let current: HashSet<[u8; 32]> = current.iter().map(|&index| id(index)).collect();
    match device.file.receive(SPACE, Some(spec), ROOM, &id(from), body, u64::from(today) * DAY_MS, &current, true).opened {
        Some((MessageContent::Text { text }, _)) => Some(text),
        _ => None,
    }
}

fn low_of(device: &Device) -> Option<u32> {
    device.file.rooms[&ROOM].live.window.as_ref().map(|window| window.low())
}

fn root_kept(device: &Device) -> bool {
    device.file.rooms[&ROOM].secrets.root.is_some()
}

#[test]
fn live_messages_follow_the_room_keys() {
    let all = [0, 1, 2];
    let (spec, mut devices) = ready_room();
    let (a100, c100) = (says(&mut devices, 0, 100, "a100"), says(&mut devices, 2, 100, "c100"));
    assert!(hears(&mut devices[1], &spec, 0, &a100, 100, &all).is_some());
    assert!(hears(&mut devices[1], &spec, 2, &c100, 100, &all).is_some());
    assert_eq!(low_of(&devices[1]), Some(93));
    let (a101, c95) = (says(&mut devices, 0, 101, "a101"), says(&mut devices, 2, 95, "c95"));
    assert!(hears(&mut devices[1], &spec, 0, &a101, 130, &all).is_some(), "the real current day opens after a local clock jump");
    assert_eq!(low_of(&devices[1]), Some(93), "a local clock jump of 30 days alone erases nothing");
    assert!(hears(&mut devices[1], &spec, 2, &c95, 130, &all).is_some());

    let (spec, mut devices) = ready_room();
    let (a100, c100) = (says(&mut devices, 0, 100, "a100"), says(&mut devices, 2, 100, "c100"));
    hears(&mut devices[1], &spec, 0, &a100, 100, &all);
    hears(&mut devices[1], &spec, 2, &c100, 100, &all);
    let a110 = says(&mut devices, 0, 110, "a110");
    assert!(hears(&mut devices[1], &spec, 0, &a110, 110, &all).is_some());
    for day in 101..=110 {
        let backlog = says(&mut devices, 2, day, "backlog");
        assert!(hears(&mut devices[1], &spec, 2, &backlog, 110, &all).is_some(), "C's day {day} after A's newer message");
    }
    assert_eq!(low_of(&devices[1]), Some(103));

    let (spec, mut devices) = ready_room();
    let (a100, a140, a110, a102) = (
        says(&mut devices, 0, 100, "a100"),
        says(&mut devices, 0, 140, "a140"),
        says(&mut devices, 0, 110, "a110"),
        says(&mut devices, 0, 102, "a102"),
    );
    hears(&mut devices[1], &spec, 0, &a100, 140, &all);
    hears(&mut devices[1], &spec, 0, &a140, 140, &all);
    assert_eq!(low_of(&devices[1]), Some(103), "a silent current shareholder holds h back down to the floor");
    assert!(hears(&mut devices[1], &spec, 0, &a110, 140, &all).is_some());
    assert!(hears(&mut devices[1], &spec, 0, &a102, 140, &all).is_none(), "below the 37-day floor");
    let (spec, mut devices) = ready_room();
    let (a100, a140, a110) = (says(&mut devices, 0, 100, "a100"), says(&mut devices, 0, 140, "a140"), says(&mut devices, 0, 110, "a110"));
    hears(&mut devices[1], &spec, 0, &a100, 140, &[0, 1]);
    hears(&mut devices[1], &spec, 0, &a140, 140, &[0, 1]);
    assert_eq!(low_of(&devices[1]), Some(133), "a removed shareholder doesn't hold h back");
    assert!(hears(&mut devices[1], &spec, 0, &a110, 140, &[0, 1]).is_none());

    let (spec, mut devices) = ready_room();
    let (a100, c90, a101, c85) = (
        says(&mut devices, 0, 100, "a100"),
        says(&mut devices, 2, 90, "c90"),
        says(&mut devices, 0, 101, "a101"),
        says(&mut devices, 2, 85, "c85"),
    );
    hears(&mut devices[1], &spec, 0, &a100, 101, &all);
    assert!(hears(&mut devices[1], &spec, 2, &c90, 101, &all).is_some(), "C's first messages, 10 days older than A's newest");
    devices[1].file = reloaded(&devices[1].file);
    assert!(hears(&mut devices[1], &spec, 0, &a101, 101, &all).is_some());
    assert!(hears(&mut devices[1], &spec, 2, &c85, 101, &all).is_some(), "after a reload a newer message from A keeps C's backlog");

    let (spec, mut devices) = fresh(2, 3);
    for _round in 0..2 {
        let bodies: Vec<Vec<u8>> = (0..3).map(|i| take_owed(&mut devices[i]).remove(0)).collect();
        for (from, body) in bodies.iter().enumerate() {
            deliver(&mut devices, &spec, from, body);
        }
    }
    let confirms: Vec<Vec<u8>> = (0..3).map(|i| take_owed(&mut devices[i]).remove(0)).collect();
    for (from, confirm) in confirms.iter().enumerate() {
        deliver_to(&mut devices, &spec, from, confirm, if from == 2 { &[0, 1] } else { &[0, 1, 2] });
    }
    assert_eq!(status(&devices[2], &spec), ArchiveStatus::SettingUp);
    let early = says(&mut devices, 0, 100, "between finish and ready");
    assert!(hears(&mut devices[2], &spec, 0, &early, 100, &all).is_some(), "a Chat between finish and Ready opens");

    let (spec, mut devices) = ready_room();
    let (a100, c100, a90, a200) = (
        says(&mut devices, 0, 100, "a100"),
        says(&mut devices, 2, 100, "c100"),
        says(&mut devices, 0, 90, "a90"),
        says(&mut devices, 0, 200, "a200"),
    );
    hears(&mut devices[1], &spec, 0, &a100, 100, &all);
    hears(&mut devices[1], &spec, 2, &c100, 100, &all);
    assert!(hears(&mut devices[1], &spec, 0, &a90, 100, &all).is_none(), "below the window");
    assert!(hears(&mut devices[1], &spec, 0, &a200, 100, &all).is_none(), "beyond local day + 30");
    let params = spec.params(SPACE, ROOM).unwrap();
    let key = devices[0].file.rooms[&ROOM].secrets.root.as_ref().unwrap().key(&params, 100);
    let content = MessageContent::Text { text: "wrong day".into() };
    let ciphertext = seal_chat(&key, params.ctx(), &id(0), 100, &content, at(101)).unwrap();
    let wrong_day = encode(&ArchiveBody::Chat { e: 100, ciphertext }).unwrap();
    assert!(hears(&mut devices[1], &spec, 0, &wrong_day, 101, &all).is_none(), "sent_at must lie on its epoch's day");
    assert!(hears(&mut devices[1], &spec, 2, &a100, 100, &all).is_none(), "the AAD names the real sender");
    let marker = "plaintext-that-must-not-travel";
    let sealed = says(&mut devices, 0, 100, marker);
    assert!(!sealed.windows(marker.len()).any(|window| window == marker.as_bytes()));

    let (spec, mut devices) = ready_room();
    let (own, a100, c70) = (says(&mut devices, 1, 100, "own"), says(&mut devices, 0, 100, "a100"), says(&mut devices, 2, 70, "c70"));
    let echo = devices[1].file.receive(SPACE, Some(&spec), ROOM, &id(1), &own, 140 * DAY_MS, &HashSet::new(), true);
    assert!(echo.opened.is_some() && !echo.changed && root_kept(&devices[1]), "an own echo keeps R and writes nothing");
    assert!(hears(&mut devices[1], &spec, 0, &a100, 140, &all).is_some());
    assert!(!root_kept(&devices[1]), "R is erased once a body from another shareholder opens");
    assert_eq!(low_of(&devices[1]), Some(63), "a clock 40 days ahead erases nothing");
    assert!(hears(&mut devices[1], &spec, 2, &c70, 140, &all).is_some());
    assert!(hears(&mut devices[1], &spec, 1, &own, 140, &all).is_some());
}

fn changed_by(device: &mut Device, spec: &ArchiveSpec, from: usize, body: &[u8], today: u32) -> bool {
    let current: HashSet<[u8; 32]> = [0, 1, 2].iter().map(|&index| id(index)).collect();
    device.file.receive(SPACE, Some(spec), ROOM, &id(from), body, u64::from(today) * DAY_MS, &current, true).changed
}

#[test]
fn the_window_is_capped_saved_and_dropped_on_failure() {
    let all = [0, 1, 2];
    let (spec, mut devices) = ready_room();
    let (a120, c120, a100) = (says(&mut devices, 0, 120, "a120"), says(&mut devices, 2, 120, "c120"), says(&mut devices, 0, 100, "a100"));
    hears(&mut devices[1], &spec, 0, &a120, 100, &all);
    hears(&mut devices[1], &spec, 2, &c120, 100, &all);
    assert_eq!(low_of(&devices[1]), Some(93), "clocks ahead of this device's day move h and f only up to today");
    assert!(hears(&mut devices[1], &spec, 0, &a100, 100, &all).is_some());
    let (spec, mut devices) = ready_room();
    let a120 = says(&mut devices, 0, 120, "a120");
    hears(&mut devices[1], &spec, 0, &a120, 100, &all);
    assert_eq!(low_of(&devices[1]), Some(63), "a clock ahead moves the floor f only up to today while another shareholder is silent");

    let (spec, mut devices) = ready_room();
    let (a100, c110, c101, a110) = (
        says(&mut devices, 0, 100, "a100"),
        says(&mut devices, 2, 110, "c110"),
        says(&mut devices, 2, 101, "c101"),
        says(&mut devices, 0, 110, "a110"),
    );
    for (from, body) in [(0, &a100), (2, &c110), (2, &c101), (0, &a110)] {
        hears(&mut devices[1], &spec, from, body, 110, &all);
    }
    assert_eq!(low_of(&devices[1]), Some(103), "n_s is the largest opened day, not the latest");

    let (spec, mut devices) = ready_room();
    let (a100, c100, a100b) = (says(&mut devices, 0, 100, "a100"), says(&mut devices, 2, 100, "c100"), says(&mut devices, 0, 100, "again"));
    assert!(changed_by(&mut devices[1], &spec, 0, &a100, 100), "turning R into the window is saved");
    let saved = reloaded(&devices[1].file);
    assert!(saved.rooms[&ROOM].secrets.root.is_none() && saved.rooms[&ROOM].live.window.is_some(), "the saved state has no R and keeps its window");
    assert!(changed_by(&mut devices[1], &spec, 2, &c100, 100));
    assert!(!changed_by(&mut devices[1], &spec, 0, &a100, 100), "a redelivered message writes nothing");
    assert!(!changed_by(&mut devices[1], &spec, 0, &a100b, 100), "another message of a known day writes nothing");
    devices[1].file = reloaded(&devices[1].file);
    assert_eq!((low_of(&devices[1]), devices[1].file.rooms[&ROOM].live.high), (Some(93), Some(100)), "h and the window survive a reload");

    let (edge, below, ahead, beyond) = (
        says(&mut devices, 0, 93, "edge"),
        says(&mut devices, 0, 92, "below"),
        says(&mut devices, 0, 130, "ahead"),
        says(&mut devices, 0, 131, "beyond"),
    );
    assert!(hears(&mut devices[1], &spec, 0, &edge, 100, &all).is_some(), "the window's low end opens");
    assert!(hears(&mut devices[1], &spec, 0, &below, 100, &all).is_none(), "one day below it doesn't");
    assert!(hears(&mut devices[1], &spec, 0, &ahead, 100, &all).is_some(), "local day + 30 opens");
    assert!(hears(&mut devices[1], &spec, 0, &beyond, 100, &all).is_none(), "local day + 31 doesn't");
    let content = MessageContent::Text { text: "from the future".into() };
    assert!(devices[0].file.seal(SPACE, ROOM, &id(0), &content, at(131), 100).is_err(), "sending more than 30 days ahead is refused");

    let (spec, mut devices) = fresh(2, 3);
    for _round in 0..2 {
        let bodies: Vec<Vec<u8>> = (0..3).map(|i| take_owed(&mut devices[i]).remove(0)).collect();
        for (from, body) in bodies.iter().enumerate() {
            deliver(&mut devices, &spec, from, body);
        }
    }
    let confirms: Vec<Vec<u8>> = (0..3).map(|i| take_owed(&mut devices[i]).remove(0)).collect();
    for (from, confirm) in confirms.iter().enumerate() {
        deliver_to(&mut devices, &spec, from, confirm, if from == 1 { &[0, 1] } else { &[0, 1, 2] });
    }
    let early = says(&mut devices, 0, 100, "early");
    assert!(hears(&mut devices[2], &spec, 0, &early, 100, &all).is_some());
    assert!(low_of(&devices[2]).is_some(), "the window exists before Ready");
    let complaint = encode(&ArchiveBody::Verdict(Verdict::Complaint(Complaint { against: 3 }))).unwrap();
    deliver_to(&mut devices, &spec, 1, &complaint, &[2]);
    assert!(failed_and_erased(&devices[2]), "a failed room drops its window too");
}

const NOW: u64 = 100 * DAY_MS + 5_000;

fn everyone(indices: &[usize]) -> HashSet<[u8; 32]> {
    indices.iter().map(|&index| id(index)).collect()
}

fn unlock_for(devices: &mut [Device], spec: &ArchiveSpec, requester: usize, segments: usize) -> (Uuid, Vec<Zeroizing<[u8; 32]>>) {
    let params = spec.params(SPACE, ROOM).unwrap();
    let public = devices[requester].file.rooms[&ROOM].public.clone().unwrap();
    let sealed: Vec<_> = (0..segments).map(|_| threshold::seal(&public, &params, Uuid::new_v4(), &[4; 32]).unwrap()).collect();
    let headers: Vec<_> = sealed.iter().map(|(header, _)| header.clone()).collect();
    let (blind, points) = Blind::request(&params, &headers).unwrap();
    let request = blind.request_id();
    assert!(devices[requester].file.start_unlock(SPACE, ROOM, blind, points, 7, NOW).unwrap().is_none());
    assert_eq!(devices[requester].file.unlock_progress(ROOM), Some((1, u32::from(spec.k))), "the requester's own answer counts at once");
    (request, sealed.into_iter().map(|(_, key)| key).collect())
}

fn send_all(devices: &mut [Device], spec: &ArchiveSpec, from: usize, to: &[usize], current: &[usize]) -> Vec<Outcome> {
    let bodies = take_owed(&mut devices[from]);
    let current = everyone(current);
    let mut outcomes = Vec::new();
    for body in &bodies {
        for &target in to {
            outcomes.push(devices[target].file.receive(SPACE, Some(spec), ROOM, &id(from), body, NOW, &current, true));
        }
    }
    outcomes
}

fn sealed_answer(devices: &mut [Device], spec: &ArchiveSpec, from: usize, request: Uuid, answering: Uuid, points: &[[u8; 32]]) -> Vec<u8> {
    let params = spec.params(SPACE, ROOM).unwrap();
    let archive = devices[from].file.rooms.get_mut(&ROOM).unwrap();
    let answer = threshold::answer(archive.secrets.share.as_ref().unwrap(), &params, answering, points).unwrap();
    archive.seal_unlock(&params, &id(from), KIND_ANSWER, request, day_of(NOW), &postcard::to_allocvec(&answer).unwrap()).unwrap()
}

#[test]
fn unlock_requests_and_answers_follow_the_spec() {
    let (spec, mut devices) = fresh(3, 3);
    run(&mut devices, &spec);
    let all = [0, 1, 2];
    let (request, keys) = unlock_for(&mut devices, &spec, 1, 2);
    let request_body = devices[1].file.owed().into_iter().map(|(_, body)| body).next_back().unwrap();
    assert!(!devices[0].file.receive(SPACE, Some(&spec), ROOM, &id(1), &request_body, NOW, &everyone(&[0, 2]), true).listed, "a request from a removed device is ignored");
    assert!(!devices[0].file.receive(SPACE, Some(&spec), ROOM, &id(2), &request_body, NOW, &everyone(&all), true).listed, "a request re-posted by another shareholder fails to open");
    let outcomes = send_all(&mut devices, &spec, 1, &[0, 2], &all);
    assert!(outcomes.iter().any(|outcome| outcome.listed));
    let listed = devices[0].file.unlock_requests(ROOM, NOW, &everyone(&all));
    assert_eq!(listed.iter().map(|(id, device, _)| (*id, *device)).collect::<Vec<_>>(), vec![(request, id(1))]);
    assert!(devices[0].file.unlock_requests(ROOM, NOW + REQUEST_TTL_MS, &everyone(&all)).is_empty(), "a request older than 24 h is not listed");
    let points = devices[0].file.points[&(ROOM, 2, request)].clone();

    let current = everyone(&all);
    let wrong = sealed_answer(&mut devices, &spec, 0, request, Uuid::new_v4(), &points);
    devices[1].file.receive(SPACE, Some(&spec), ROOM, &id(0), &wrong, NOW, &current, true);
    assert_eq!(devices[1].file.unlock_progress(ROOM), Some((1, 3)), "an answer whose proof is for another request is ignored");
    let genuine = sealed_answer(&mut devices, &spec, 0, request, request, &points);
    devices[1].file.receive(SPACE, Some(&spec), ROOM, &[9; 32], &genuine, NOW, &current, true);
    devices[1].file.receive(SPACE, Some(&spec), ROOM, &id(2), &genuine, NOW, &current, true);
    assert_eq!(devices[1].file.unlock_progress(ROOM), Some((1, 3)), "an answer from outside S or relabelled to another index is ignored");
    devices[1].file.receive(SPACE, Some(&spec), ROOM, &id(0), &genuine, NOW, &current, true);
    devices[1].file.receive(SPACE, Some(&spec), ROOM, &id(0), &genuine, NOW, &current, true);
    assert_eq!(devices[1].file.unlock_progress(ROOM), Some((2, 3)), "a second answer from one index is ignored");

    let params = spec.params(SPACE, ROOM).unwrap();
    let foreign_close = devices[2].file.rooms.get_mut(&ROOM).unwrap().seal_unlock(&params, &id(2), KIND_CLOSED, request, day_of(NOW), &[]).unwrap();
    devices[0].file.receive(SPACE, Some(&spec), ROOM, &id(2), &foreign_close, NOW, &current, true);
    assert_eq!(devices[0].file.unlock_requests(ROOM, NOW, &current).len(), 1, "an UnlockClosed from anyone but the requester is ignored");

    assert!(devices[2].file.unlock_requests(ROOM, NOW, &everyone(&[0, 2])).is_empty(), "a request from a removed device is not listed");
    assert!(devices[2].file.share(SPACE, ROOM, &[request], NOW, &everyone(&[0, 2])).is_empty(), "a removed requester is not answered");
    assert!(devices[2].file.share(SPACE, ROOM, &[request], NOW + REQUEST_TTL_MS, &current).is_empty(), "an expired request is not answered");
    assert_eq!(devices[2].file.share(SPACE, ROOM, &[Uuid::new_v4(), request], NOW, &current), vec![request], "share answers only listed ids");
    assert!(devices[2].file.share(SPACE, ROOM, &[request], NOW, &current).is_empty(), "a second share is a no-op");
    assert!(devices[2].file.unlock_requests(ROOM, NOW, &current).is_empty(), "an answered request is no longer listed");
    let answer_c = devices[2].file.owed().into_iter().map(|(_, body)| body).next_back().unwrap();
    let outcome = devices[1].file.receive(SPACE, Some(&spec), ROOM, &id(2), &answer_c, NOW, &current, true);
    let pending = outcome.combine.expect("k valid answers are ready to combine");
    assert_eq!(devices[1].file.unlock_progress(ROOM), Some((3, 3)), "a combine in progress still counts as unlocking");
    assert_eq!(pending.request(), request);
    let opened = pending.combine(&devices[1].file.rooms[&ROOM].public.clone().unwrap(), &[4; 32]).unwrap();
    assert!(opened.iter().map(|(_, key)| **key).eq(keys.iter().map(|key| **key)), "the combined keys open every covered segment");
    assert_eq!(pending.generation(), 7);

    let (spec, mut devices) = fresh(3, 3);
    run(&mut devices, &spec);
    let (first, _) = unlock_for(&mut devices, &spec, 1, 1);
    send_all(&mut devices, &spec, 1, &[0, 2], &all);
    let (second, _) = unlock_for(&mut devices, &spec, 1, 1);
    let bodies = take_owed(&mut devices[1]);
    let new_request = bodies.last().unwrap().clone();
    devices[0].file.receive(SPACE, Some(&spec), ROOM, &id(1), &new_request, NOW, &current, true);
    let listed: Vec<Uuid> = devices[0].file.unlock_requests(ROOM, NOW, &current).into_iter().map(|(id, _, _)| id).collect();
    assert_eq!(listed, vec![second], "a newer request from the same device replaces the older, even before its close arrives");
    assert!(devices[0].file.effects.iter().any(|effect| matches!(effect, Effect::Delete { request, .. } if *request == first)), "the older request's points are deleted");
    for body in &bodies {
        devices[2].file.receive(SPACE, Some(&spec), ROOM, &id(1), body, NOW, &current, true);
    }
    let points = devices[0].file.points[&(ROOM, 2, second)].clone();
    let late = sealed_answer(&mut devices, &spec, 0, second, second, &points);
    assert!(!devices[1].file.close_unlock(SPACE, ROOM, Some(first), NOW), "closing an older request leaves the newer one open");
    assert!(devices[1].file.close_unlock(SPACE, ROOM, Some(second), NOW));
    send_all(&mut devices, &spec, 1, &[0, 2], &all);
    assert!(devices[0].file.unlock_requests(ROOM, NOW, &current).is_empty(), "a closed request is no longer listed");
    assert!(devices[1].file.receive(SPACE, Some(&spec), ROOM, &id(0), &late, NOW, &current, true).combine.is_none());
    assert_eq!(devices[1].file.unlock_progress(ROOM), None, "an answer after the close is ignored");
    assert!(devices[0].file.share(SPACE, ROOM, &[second], NOW, &current).is_empty(), "a closed request can't be answered");

    let (spec, mut devices) = fresh(3, 3);
    run(&mut devices, &spec);
    let (stale, _) = unlock_for(&mut devices, &spec, 1, 1);
    send_all(&mut devices, &spec, 1, &[0], &all);
    assert_eq!(devices[0].file.expire_unlocks(NOW, &current), (false, false), "nothing expires early");
    assert_eq!(devices[0].file.expire_unlocks(NOW + REQUEST_TTL_MS, &current), (true, true), "expiry drops a request older than 24 h");
    assert!(devices[0].file.unlock_requests(ROOM, NOW, &current).is_empty());
    assert!(devices[0].file.effects.iter().any(|effect| matches!(effect, Effect::Delete { request, .. } if *request == stale)));
    assert!(devices[1].file.close_stale_unlocks(SPACE, NOW), "an open own request is closed at the next start");
    assert!(devices[1].file.rooms[&ROOM].unlocks.own.is_none());
}

#[test]
fn a_removed_requester_drops_out_of_the_list_on_expiry() {
    let (spec, mut devices) = fresh(3, 3);
    run(&mut devices, &spec);
    let (request, _) = unlock_for(&mut devices, &spec, 1, 1);
    send_all(&mut devices, &spec, 1, &[0], &[0, 1, 2]);
    assert_eq!(devices[0].file.expire_unlocks(NOW, &everyone(&[0, 2])), (true, true), "a requester removed from the group is dropped");
    assert!(devices[0].file.unlock_requests(ROOM, NOW, &everyone(&[0, 1, 2])).is_empty());
    assert!(devices[0].file.effects.iter().any(|effect| matches!(effect, Effect::Delete { request: gone, .. } if *gone == request)));
}

#[test]
fn a_request_id_reposted_by_another_shareholder_is_not_listed() {
    let (spec, mut devices) = fresh(3, 3);
    run(&mut devices, &spec);
    let current = everyone(&[0, 1, 2]);
    let (request, _) = unlock_for(&mut devices, &spec, 1, 1);
    send_all(&mut devices, &spec, 1, &[0], &[0, 1, 2]);
    let params = spec.params(SPACE, ROOM).unwrap();
    let points = devices[0].file.points[&(ROOM, 2, request)].clone();
    let squatter = devices[2].file.rooms.get_mut(&ROOM).unwrap();
    let forged = squatter.seal_unlock(&params, &id(2), KIND_REQUEST, request, day_of(NOW), &postcard::to_allocvec(&points).unwrap()).unwrap();
    let outcome = devices[0].file.receive(SPACE, Some(&spec), ROOM, &id(2), &forged, NOW, &current, true);
    assert!(!outcome.listed, "the same request id from a second sender is ignored");
    assert_eq!(devices[0].file.unlock_requests(ROOM, NOW, &current).len(), 1);
    assert_eq!(devices[0].file.share(SPACE, ROOM, &[request], NOW, &current), vec![request]);
    let answers = devices[0].file.owed().iter().filter(|(_, body)| matches!(postcard::from_bytes::<ArchiveBody>(body), Ok(ArchiveBody::Answer { .. }))).count();
    assert_eq!(answers, 1, "one approval answers one request");

    let (second, _) = unlock_for(&mut devices, &spec, 1, 1);
    assert_ne!(second, request);
    assert_eq!(devices[1].file.unlock_progress(ROOM), Some((1, 3)), "a new request starts its own count");
}

#[test]
fn removal_is_final_and_idempotent() {
    let (spec, mut devices) = fresh(2, 3);
    run(&mut devices, &spec);
    let current = everyone(&[0, 1, 2]);
    let (request, _) = unlock_for(&mut devices, &spec, 1, 1);
    let bodies = take_owed(&mut devices[1]);
    for body in &bodies {
        for target in [0, 2] {
            devices[target].file.receive(SPACE, Some(&spec), ROOM, &id(1), body, NOW, &current, true);
        }
    }
    assert_eq!(devices[0].file.share(SPACE, ROOM, &[request], NOW, &current), vec![request]);
    assert!(!devices[0].file.owed().is_empty(), "the answer is owed before the removal");
    assert_eq!(devices[2].file.unlock_requests(ROOM, NOW, &current).len(), 1);
    let points = devices[2].file.points[&(ROOM, 2, request)].clone();
    let late = sealed_answer(&mut devices, &spec, 2, request, request, &points);

    assert_eq!(devices[0].file.remove(ROOM), (true, false), "an answered request no longer counts as listed");
    assert_eq!(devices[1].file.remove(ROOM), (true, false));
    assert_eq!(devices[2].file.remove(ROOM), (true, true), "a listed request is reported, so the list is refreshed");
    for device in &devices {
        assert!(!device.file.has(ROOM), "the room's state is gone");
        assert!(device.file.owed().is_empty(), "owed archive bytes are discarded");
        assert!(device.file.unlock_progress(ROOM).is_none(), "the open request and its blinding are dropped");
        assert!(device.file.points.keys().all(|(room, _, _)| *room != ROOM), "the request points are dropped");
        assert!(!reloaded(&device.file).has(ROOM), "the saved state has no entry for the room");
        assert!(device.file.unlock_requests(ROOM, NOW, &current).is_empty());
        assert!(device.file.view(ROOM, &spec, &current).status == ArchiveStatus::SettingUp);
    }
    assert_eq!(devices[2].file.remove(ROOM), (false, false), "a second removal changes nothing, so nothing is written");
    let outcome = devices[1].file.receive(SPACE, Some(&spec), ROOM, &id(2), &late, NOW, &current, true);
    assert!(!outcome.changed && outcome.send.is_empty() && outcome.combine.is_none() && !outcome.listed, "a message for a removed room changes nothing");
    assert!(devices[2].file.share(SPACE, ROOM, &[request], NOW, &current).is_empty(), "a removed room answers nothing");
    assert!(devices[2].file.ready(ROOM).is_err() && devices[2].file.sealing(SPACE, ROOM).is_none(), "a removed room seals nothing");
}

#[tokio::test]
async fn listed_requests_stay_answerable_after_a_restart() {
    let (spec, mut devices) = fresh(3, 3);
    run(&mut devices, &spec);
    let all = everyone(&[0, 1, 2]);
    let (request, _) = unlock_for(&mut devices, &spec, 1, 2);
    send_all(&mut devices, &spec, 1, &[0], &[0, 1, 2]);
    let points = devices[0].file.points[&(ROOM, 2, request)].clone();
    let dir = tempfile::tempdir().unwrap();
    let key = || Zeroizing::new([3u8; 32]);
    let state = dir.path().join("fs").join("archive.bin");
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();

    let store = ArchiveStore::open(state.clone(), key(), SPACE).await.unwrap();
    let listed = std::mem::take(&mut devices[0].file);
    store.run(move |file| {
        *file = listed;
        (true, ())
    })
    .await
    .unwrap();
    assert!(points_file(&state, ROOM, 2, request).exists(), "the points are written before the state is saved");
    drop(store);

    let reopened = ArchiveStore::open(state.clone(), key(), SPACE).await.unwrap();
    assert!(reopened.is_ready(ROOM).is_ok(), "a ready room is ready again after a restart");
    assert_eq!(reopened.file.lock().await.points.get(&(ROOM, 2, request)), Some(&points), "the points come back from their file");
    let answered = reopened.run(move |file| {
        let answered = file.share(SPACE, ROOM, &[request], NOW, &all);
        (true, answered)
    })
    .await
    .unwrap();
    assert_eq!(answered, vec![request], "a request listed before the restart can still be answered");
    drop(reopened);
    assert!(ArchiveStore::open(state.clone(), key(), Uuid::new_v4()).await.is_err(), "the state is bound to its space");
    assert!(ArchiveStore::open(state, Zeroizing::new([4u8; 32]), SPACE).await.is_err(), "the state is bound to its key");

    let own_state = dir.path().join("own").join("archive.bin");
    std::fs::create_dir_all(own_state.parent().unwrap()).unwrap();
    let store = ArchiveStore::open(own_state.clone(), key(), SPACE).await.unwrap();
    let requester = std::mem::take(&mut devices[1].file);
    assert!(requester.rooms[&ROOM].unlocks.own.is_some());
    store.run(move |file| {
        *file = requester;
        (true, ())
    })
    .await
    .unwrap();
    drop(store);
    let reopened = ArchiveStore::open(own_state, key(), SPACE).await.unwrap();
    assert!(reopened.file.lock().await.rooms[&ROOM].unlocks.own.is_none(), "an own request left open is closed at the next start");
}

#[test]
fn an_unlock_body_opens_only_as_the_kind_it_was_sealed_as() {
    let (spec, mut devices) = fresh(2, 2);
    run(&mut devices, &spec);
    let params = spec.params(SPACE, ROOM).unwrap();
    let request = Uuid::new_v4();
    let today = day_of(NOW);
    let archive = devices[0].file.rooms.get_mut(&ROOM).unwrap();
    let body = archive.seal_unlock(&params, &id(0), KIND_REQUEST, request, today, b"points").unwrap();
    let Ok(ArchiveBody::UnlockRequest { ciphertext, e, .. }) = postcard::from_bytes::<ArchiveBody>(&body) else { panic!("not a request") };
    let receiver = devices[1].file.rooms.get_mut(&ROOM).unwrap();
    assert_eq!(receiver.open_unlock(&params, &id(0), KIND_REQUEST, request, e, &ciphertext, today).as_deref().map(|p| p.as_slice()), Some(b"points".as_slice()));
    assert!(receiver.open_unlock(&params, &id(0), KIND_ANSWER, request, e, &ciphertext, today).is_none(), "a request can't be replayed as an answer");
    assert!(receiver.open_unlock(&params, &id(0), KIND_CLOSED, request, e, &ciphertext, today).is_none());
    assert!(receiver.open_unlock(&params, &id(0), KIND_REQUEST, Uuid::new_v4(), e, &ciphertext, today).is_none(), "the request id is bound");
}

#[test]
fn closed_request_ids_are_remembered_for_two_days() {
    let (spec, mut devices) = fresh(3, 3);
    run(&mut devices, &spec);
    let all = everyone(&[0, 1, 2]);
    unlock_for(&mut devices, &spec, 1, 1);
    let body = devices[1].file.owed().into_iter().map(|(_, body)| body).next_back().unwrap();
    let repost = |devices: &mut [Device], now: u64| devices[0].file.receive(SPACE, Some(&spec), ROOM, &id(1), &body, now, &all, true).listed;
    assert!(repost(&mut devices, NOW));
    let expired = NOW + REQUEST_TTL_MS;
    assert_eq!(devices[0].file.expire_unlocks(expired, &all), (true, true));
    let later = expired + REQUEST_TTL_MS * 3 / 2;
    devices[0].file.expire_unlocks(later, &all);
    assert!(!repost(&mut devices, later), "a closed id is still known a day and a half after it closed");
    assert!(devices[0].file.unlock_requests(ROOM, later, &all).is_empty());
    let gone = expired + REQUEST_TTL_MS * 2;
    assert_eq!(devices[0].file.expire_unlocks(gone, &all), (true, false), "after two days the closed id is pruned");
}
