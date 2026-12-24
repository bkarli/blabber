use super::*;
use std::time::Instant;

const DEV: [u8; 32] = [9; 32];

type Tamper = dyn Fn(&mut [Dkg], &[Commit], &mut [(u32, Shares)]);

fn devices(n: usize) -> Vec<[u8; 32]> {
    (0..n).map(|i| [i as u8 + 1; 32]).collect()
}

fn params_for(room: u128, k: u8, n: usize) -> Params {
    Params::new(Uuid::from_u128(1), Uuid::from_u128(room), k, devices(n)).unwrap()
}

struct Setup {
    params: Params,
    commits: Vec<Commit>,
    shares: Vec<SecretShare>,
    roots: Vec<RoomRoot>,
    confirms: Vec<Confirm>,
    public: PublicKey,
}

fn start_all(params: &Params) -> (Vec<Dkg>, Vec<Commit>) {
    params.shareholders().iter().map(|device| Dkg::start(params, device).unwrap()).unzip()
}

fn deal(dkgs: &[Dkg], commits: &[Commit]) -> Vec<(u32, Shares)> {
    dkgs.iter().map(|dkg| (dkg.index(), dkg.shares(commits).unwrap())).collect()
}

fn setup(k: u8, n: usize) -> Setup {
    let params = params_for(2, k, n);
    let (dkgs, commits) = start_all(&params);
    assert!(commits.iter().enumerate().all(|(i, commit)| verify_commit(&params, i as u32 + 1, commit)));
    let dealt = deal(&dkgs, &commits);
    let mut shares = Vec::new();
    let mut roots = Vec::new();
    let mut confirms = Vec::new();
    for dkg in dkgs {
        let (share, root, confirm) = dkg.finish(&commits, &dealt).unwrap();
        shares.push(share);
        roots.push(root);
        confirms.push(confirm);
    }
    let public = public_key(&params, &commits).unwrap();
    Setup { params, commits, shares, roots, confirms, public }
}

fn sealed(setup: &Setup, count: usize) -> (Vec<Header>, Vec<Zeroizing<[u8; 32]>>) {
    (0..count).map(|_| seal(&setup.public, &setup.params, Uuid::new_v4(), &DEV).unwrap()).unzip()
}

fn answer_of(setup: &Setup, blind: &Blind, points: &[[u8; 32]], index: u32) -> (u32, Answer) {
    (index, answer(&setup.shares[index as usize - 1], &setup.params, blind.request_id(), points).unwrap())
}

fn subsets(n: u32, k: u32) -> Vec<Vec<u32>> {
    (0u32..1 << n)
        .filter(|mask| mask.count_ones() == k)
        .map(|mask| (1..=n).filter(|i| mask & (1 << (i - 1)) != 0).collect())
        .collect()
}

fn same_keys(opened: &[Zeroizing<[u8; 32]>], sealed: &[Zeroizing<[u8; 32]>]) -> bool {
    opened.len() == sealed.len() && opened.iter().zip(sealed).all(|(a, b)| **a == **b)
}

#[test]
fn any_k_answers_open_every_segment() {
    for (k, n) in [(1u8, 1usize), (1, 3), (2, 3), (3, 5), (16, 16)] {
        let started = Instant::now();
        let setup = setup(k, n);
        assert!(setup.roots.iter().all(|root| root.r == setup.roots[0].r), "({k},{n}) room roots differ");
        let (headers, keys) = sealed(&setup, 3);
        let (blind, points) = Blind::request(&setup.params, &headers).unwrap();
        let all = if matches!((k, n), (2, 3) | (3, 5)) { subsets(n as u32, k as u32) } else { vec![(1..=k as u32).collect()] };
        for subset in all {
            let answers: Vec<(u32, Answer)> = subset
                .iter()
                .map(|&i| if i == 1 { (1, blind.own_answer(&setup.shares[0]).unwrap()) } else { answer_of(&setup, &blind, &points, i) })
                .collect();
            let opened = blind.combine(&setup.public, &answers, &DEV).unwrap();
            assert!(same_keys(&opened, &keys), "({k},{n}) subset {subset:?} opened other keys");
            assert!(blind.combine(&setup.public, &answers, &[8; 32]).is_err(), "({k},{n}) a wrong dev opened");
        }
        eprintln!("({k},{n}) took {:?}", started.elapsed());
    }
}

#[test]
fn invalid_answers_are_rejected_and_skipped() {
    let setup = setup(2, 3);
    let (headers, keys) = sealed(&setup, 3);
    let (blind, points) = Blind::request(&setup.params, &headers).unwrap();
    let valid = |index| answer_of(&setup, &blind, &points, index).1;
    let base = RistrettoPoint::mul_base(&Scalar::ONE);
    let with_partials = |change: &dyn Fn(&mut Vec<Point>)| {
        let mut answer = valid(2);
        change(&mut answer.partials.0);
        answer
    };
    let other_params = params_for(3, 2, 3);
    let identity = RistrettoPoint::mul_base(&Scalar::ZERO);
    let bad: Vec<(&str, u32, Answer)> = vec![
        ("tampered partial", 2, with_partials(&|p| p[0] = Point::new(p[0].point + base))),
        ("swapped partials", 2, with_partials(&|p| p.swap(0, 1))),
        ("shifted partials", 2, with_partials(&|p| {
            p[0] = Point::new(p[0].point + base);
            p[1] = Point::new(p[1].point - base);
        })),
        ("one partial too few", 2, with_partials(&|p| {
            p.pop();
        })),
        ("one partial too many", 2, with_partials(&|p| p.push(p[0]))),
        ("relabelled index", 3, valid(2)),
        ("other request id", 2, answer(&setup.shares[1], &setup.params, Uuid::new_v4(), &points).unwrap()),
        ("other request id relabelled", 2, {
            let mut answer = answer(&setup.shares[1], &setup.params, Uuid::new_v4(), &points).unwrap();
            answer.request = blind.request_id();
            answer
        }),
        ("other point list", 2, {
            let mut other = points.clone();
            other.swap(0, 1);
            answer(&setup.shares[1], &setup.params, blind.request_id(), &other).unwrap()
        }),
        ("other ctx", 2, answer(&setup.shares[1], &other_params, blind.request_id(), &points).unwrap()),
        ("identity partial", 2, with_partials(&|p| p[0] = Point { bytes: identity.compress().to_bytes(), point: identity })),
    ];
    for (name, index, answer) in bad {
        let alone = [(index, answer.clone()), (1, valid(1))];
        assert!(blind.combine(&setup.public, &alone, &DEV).is_err(), "{name} was accepted");
        let skipped = [(index, answer), (1, valid(1)), (3, valid(3))];
        let opened = blind.combine(&setup.public, &skipped, &DEV).unwrap();
        assert!(same_keys(&opened, &keys), "{name} was not skipped");
    }
    assert!(blind.combine(&setup.public, &[(1, valid(1))], &DEV).is_err());
    assert!(blind.combine(&setup.public, &[(2, valid(2)), (2, valid(2))], &DEV).is_err(), "one index counted twice");
    let repeated = [(2, valid(2)), (2, valid(2)), (3, valid(3))];
    assert!(same_keys(&blind.combine(&setup.public, &repeated, &DEV).unwrap(), &keys), "a repeated index was not skipped");
}

#[test]
fn key_generation_rejects_bad_commits_and_shares() {
    let params = params_for(2, 2, 3);
    let complaint_from = |tamper: &Tamper| {
        let (mut dkgs, commits) = start_all(&params);
        let mut dealt = deal(&dkgs, &commits);
        tamper(&mut dkgs, &commits, &mut dealt);
        dkgs.remove(1).finish(&commits, &dealt).err()
    };
    assert_eq!(complaint_from(&|_, _, _| {}), None);
    assert_eq!(complaint_from(&|dkgs, commits, dealt| {
        dkgs[0].coefficients[1] = random_scalar().to_bytes();
        dealt[0].1 = dkgs[0].shares(commits).unwrap();
    }), Some(Complaint { against: 1 }), "a share off its commitments");
    assert_eq!(complaint_from(&|_, _, dealt| {
        dealt[0].1.shares.0.retain(|entry| entry.to != 3);
    }), Some(Complaint { against: 1 }), "a missing j");
    assert_eq!(complaint_from(&|_, _, dealt| {
        let copy = dealt[0].1.shares[0].clone();
        dealt[0].1.shares.0.push(copy);
    }), Some(Complaint { against: 1 }), "a duplicate j");
    assert_eq!(complaint_from(&|dkgs, commits, dealt| {
        dkgs[0].ctx = *params_for(3, 2, 3).ctx();
        dealt[0].1 = dkgs[0].seal_shares(commits).unwrap();
    }), Some(Complaint { against: 1 }), "shares and contribution under another ctx");
    let (mut dkgs, commits) = start_all(&params);
    let dealt = deal(&dkgs, &commits);
    let mut swapped = commits.clone();
    swapped[1] = Dkg::start(&params, &params.shareholders()[1]).unwrap().1;
    assert_eq!(dkgs.remove(1).finish(&swapped, &dealt).err(), Some(Complaint { against: 2 }), "another commit in our own slot");

    let (_, commits) = start_all(&params);
    let mut bad_pop = commits[0].clone();
    bad_pop.pop.z = PublicScalar(bad_pop.pop.z.0 + Scalar::ONE);
    assert!(!verify_commit(&params, 1, &bad_pop), "a wrong proof of possession");
    let mut short = commits[0].clone();
    short.commitments.0.pop();
    assert!(!verify_commit(&params, 1, &short), "a coefficient missing");
    let mut long = commits[0].clone();
    long.commitments.0.push(long.commitments[0]);
    assert!(!verify_commit(&params, 1, &long), "a coefficient too many");
    let mut other_enc = commits[0].clone();
    other_enc.enc = commits[1].enc;
    assert!(!verify_commit(&params, 1, &other_enc), "a proof that skips E_i");
    let mut other_higher = commits[0].clone();
    other_higher.commitments.0[1] = commits[1].commitments[1];
    assert!(!verify_commit(&params, 1, &other_higher), "a proof that skips a higher commitment");
    let target = RistrettoPoint::mul_base(&random_scalar());
    let others: RistrettoPoint = commits[1..].iter().map(|commit| commit.commitments[0].point).sum();
    let mut rogue = commits[0].clone();
    rogue.commitments.0[0] = Point::new(target - others);
    assert!(!verify_commit(&params, 1, &rogue), "a rogue-key commit");
    assert!(!verify_commit(&params, 2, &commits[0]), "a replayed commit");
    assert!(!verify_commit(&params_for(3, 2, 3), 1, &commits[0]), "a commit of another room");
    let (dkgs, _) = start_all(&params);
    let mut with_bad = commits.clone();
    with_bad[2] = bad_pop;
    assert!(dkgs[0].shares(&with_bad).is_err());
}

#[test]
fn every_device_derives_the_same_keys() {
    let setup = setup(3, 5);
    let again = public_key(&setup.params, &setup.commits).unwrap();
    assert_eq!(again, setup.public);
    for share in &setup.shares {
        let x = secret_scalar(&share.x).unwrap();
        assert_eq!(Some(&Point::new(RistrettoPoint::mul_base(&x))), setup.public.share(share.index()));
    }
    assert!(setup.confirms.iter().all(|confirm| *confirm == setup.confirms[0]));
    let mut other = setup.commits.clone();
    other[0] = Dkg::start(&setup.params, &setup.params.shareholders()[0]).unwrap().1;
    assert_ne!(digest(&setup.params, &other).unwrap(), setup.confirms[0].digest);

    let params = params_for(2, 2, 3);
    let (mut dkgs, commits) = start_all(&params);
    let mut dealt = deal(&dkgs, &commits);
    dkgs[0].kappa = [7; 32];
    let second = dkgs[0].shares(&commits).unwrap();
    let to_three = second.shares.iter().find(|entry| entry.to == 3).unwrap().clone();
    for entry in dealt[0].1.shares.0.iter_mut().filter(|entry| entry.to == 3) {
        *entry = to_three.clone();
    }
    let three = dkgs.remove(2).finish(&commits, &dealt).unwrap().2;
    let two = dkgs.remove(1).finish(&commits, &dealt).unwrap().2;
    assert_eq!(two.digest, three.digest);
    assert_ne!(two.check, three.check, "different contributions gave the same room root");

    let ctx = *setup.params.ctx();
    let mut chain = setup.roots[0].r;
    for e in 1..=20_009u32 {
        chain = epoch_step(&ctx, &chain, e);
    }
    assert_eq!(setup.roots[0].key(&setup.params, 20_009).key, chain);
    let far_root = RoomRoot { r: setup.roots[0].r };
    let roundtrip: RoomRoot = postcard::from_bytes(&Zeroizing::new(postcard::to_allocvec(&far_root).unwrap())).unwrap();
    assert_eq!(roundtrip.r, far_root.r);
    let share: SecretShare = postcard::from_bytes(&Zeroizing::new(postcard::to_allocvec(&setup.shares[0]).unwrap())).unwrap();
    assert_eq!((share.index, share.x), (setup.shares[0].index, setup.shares[0].x));
    let public: PublicKey = postcard::from_bytes(&postcard::to_allocvec(&setup.public).unwrap()).unwrap();
    assert_eq!(public, setup.public);
    let fingerprint_of = fingerprint(&setup.params, &setup.public);
    assert_eq!(fingerprint_of[..], hash(FINGERPRINT, &[Part::Bytes(&ctx), Part::Bytes(&setup.public.y.bytes)])[..16]);
    let other_room = params_for(3, 3, 5);
    assert_ne!(fingerprint(&other_room, &setup.public), fingerprint_of);
    for root in setup.roots {
        let mut window = root.window(&setup.params, 20_000);
        let key = window.key(20_009).unwrap();
        assert_eq!(key.key, chain);
        assert!(window.key(20_004).is_some(), "deriving forward dropped a lower key");
        assert!(window.key(19_999).is_none());
        assert_ne!(*key.chat(), *key.unlock());
        assert_ne!(*key.chat(), key.key);
        assert_ne!(*key.unlock(), key.key);
        window.erase_below(20_005);
        assert!(window.key(20_004).is_none());
        assert_eq!(window.key(20_009).unwrap().key, chain);
        assert!(window.key(20_005 + MAX_WINDOW).is_none());
        assert!(window.key(u32::MAX).is_none());
        let reloaded: KeyWindow = postcard::from_bytes(&Zeroizing::new(postcard::to_allocvec(&window).unwrap())).unwrap();
        assert_eq!((reloaded.low, &reloaded.keys), (window.low, &window.keys));
    }
    let mut far = far_root.window(&setup.params, 0);
    far.erase_below(20_009);
    assert_eq!(far.key(20_009).unwrap().key, chain);
    assert_eq!(far.keys.len(), 1);

    let (dkgs, commits) = start_all(&params);
    let dealt = deal(&dkgs, &commits);
    let encoded = Zeroizing::new(postcard::to_allocvec(&dkgs[1]).unwrap());
    let decoded: Dkg = postcard::from_bytes(&encoded).unwrap();
    let mut dkgs = dkgs;
    let (share_a, root_a, confirm_a) = dkgs.remove(1).finish(&commits, &dealt).unwrap();
    let (share_b, root_b, confirm_b) = decoded.finish(&commits, &dealt).unwrap();
    assert_eq!(share_a.x, share_b.x);
    assert_eq!(root_a.r, root_b.r);
    assert_eq!(confirm_a, confirm_b);
}

#[test]
fn wire_types_refuse_malformed_input() {
    let encode = |bytes: [u8; 32]| postcard::to_allocvec(&bytes).unwrap();
    assert!(postcard::from_bytes::<PublicScalar>(&encode([0xff; 32])).is_err(), "non-canonical scalar");
    assert!(postcard::from_bytes::<Point>(&encode([0xff; 32])).is_err(), "non-canonical point");
    assert!(postcard::from_bytes::<Point>(&encode([0; 32])).is_err(), "identity point");
    let setup = setup(2, 3);
    let point = setup.public.y;
    assert!(postcard::from_bytes::<Point>(&postcard::to_allocvec(&point).unwrap()).is_ok());
    let seventeen = postcard::to_allocvec(&vec![point; MAX_SHAREHOLDERS + 1]).unwrap();
    assert!(postcard::from_bytes::<Bounded<Point, MAX_SHAREHOLDERS>>(&seventeen).is_err(), "oversized commitments");
    let mut commit = postcard::to_allocvec(&setup.commits[0]).unwrap();
    commit.splice(0..1, postcard::to_allocvec(&(MAX_SHAREHOLDERS as u32 + 1)).unwrap());
    assert!(postcard::from_bytes::<Commit>(&commit).is_err(), "oversized commit");
    let long_ciphertext = postcard::to_allocvec(&vec![0u8; SHARE_CIPHERTEXT + 1]).unwrap();
    assert!(postcard::from_bytes::<Bounded<u8, SHARE_CIPHERTEXT>>(&long_ciphertext).is_err(), "oversized share");
    let (headers, _) = sealed(&setup, 1);
    let (blind, points) = Blind::request(&setup.params, &headers).unwrap();
    let valid_answer = answer(&setup.shares[1], &setup.params, blind.request_id(), &points).unwrap();
    let shares = setup.commits.len();
    assert_eq!(postcard::from_bytes::<Commit>(&postcard::to_allocvec(&setup.commits[0]).unwrap()).unwrap(), setup.commits[0]);
    assert_eq!(postcard::from_bytes::<Header>(&postcard::to_allocvec(&headers[0]).unwrap()).unwrap(), headers[0]);
    assert_eq!(postcard::from_bytes::<Answer>(&postcard::to_allocvec(&valid_answer).unwrap()).unwrap(), valid_answer);
    assert_eq!(shares, 3);
    let mut answer = answer(&setup.shares[1], &setup.params, blind.request_id(), &points).unwrap();
    answer.partials.0 = vec![answer.partials[0]; MAX_SEGMENTS + 1];
    assert!(postcard::from_bytes::<Answer>(&postcard::to_allocvec(&answer).unwrap()).is_err(), "oversized answer");
    assert!(Blind::request(&setup.params, &[]).is_err());
    assert!(Blind::request(&setup.params, &vec![headers[0].clone(); MAX_SEGMENTS + 1]).is_err());
    assert!(Blind::request(&setup.params, &vec![headers[0].clone(); MAX_SEGMENTS]).is_ok());
    assert!(super::answer(&setup.shares[1], &setup.params, blind.request_id(), &[[0; 32]]).is_err());
    assert!(Params::new(Uuid::nil(), Uuid::nil(), 2, vec![[1; 32], [1; 32]]).is_err());
    assert!(Params::new(Uuid::nil(), Uuid::nil(), 3, devices(2)).is_err());
    assert!(Params::new(Uuid::nil(), Uuid::nil(), 0, devices(2)).is_err());
    assert!(Params::new(Uuid::nil(), Uuid::nil(), 1, devices(MAX_SHAREHOLDERS + 1)).is_err());
}

fn time<T>(f: impl FnOnce() -> T) -> (T, std::time::Duration) {
    let started = Instant::now();
    let value = f();
    (value, started.elapsed())
}

fn unlock_timings(k: u8, n: usize, segments: usize) -> [std::time::Duration; 3] {
    let setup = setup(k, n);
    let (header, _) = seal(&setup.public, &setup.params, Uuid::new_v4(), &DEV).unwrap();
    let headers: Vec<Header> = (0..segments).map(|_| seal(&setup.public, &setup.params, Uuid::new_v4(), &DEV).map(|(h, _)| h).unwrap_or(header.clone())).collect();
    let ((blind, points), request) = time(|| Blind::request(&setup.params, &headers).unwrap());
    let (first, one_answer) = time(|| answer_of(&setup, &blind, &points, 1));
    let mut answers = vec![first];
    answers.extend((2..=k as u32).map(|i| answer_of(&setup, &blind, &points, i)));
    let (opened, combine) = time(|| blind.combine(&setup.public, &answers, &DEV).unwrap());
    assert_eq!(opened.len(), segments);
    [request, one_answer, combine]
}

#[test]
#[ignore]
fn unlocking_is_fast() {
    let cpu = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|info| info.lines().find(|line| line.starts_with("model name")).map(str::to_owned))
        .unwrap_or_else(|| "unknown cpu".into());
    eprintln!("{cpu}");
    let [request, one_answer, combine] = unlock_timings(3, 5, 1024);
    eprintln!("k=3 n=5 1024 segments: request {request:?}, answer {one_answer:?}, verify and combine {combine:?}");
    assert!(request.as_millis() < 250);
    assert!(one_answer.as_millis() < 250);
    assert!(combine.as_millis() < 750);
    let [request, one_answer, combine] = unlock_timings(16, 16, 4096);
    eprintln!("k=16 n=16 4096 segments: request {request:?}, answer {one_answer:?}, verify and combine {combine:?}");
    assert!((request + one_answer + combine).as_secs() < 10);
}
