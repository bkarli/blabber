use std::sync::Arc;

use tokio::sync::Mutex;

use super::*;
use crate::room::{Message, MessageContent};
use crate::threshold::{Blind, Dkg, SecretShare};

const ROOM: Uuid = Uuid::from_u128(2);

fn keys_and_share() -> (Params, PublicKey, SecretShare) {
    let me = [1u8; 32];
    let params = Params::new(Uuid::from_u128(1), ROOM, 1, vec![me]).unwrap();
    let (dkg, commit) = Dkg::start(&params, &me).unwrap();
    let commits = vec![commit];
    let share = match dkg.finish(&commits, &[]) {
        Ok((share, _, _)) => share,
        Err(complaint) => panic!("key generation failed: {complaint:?}"),
    };
    let public = threshold::public_key(&params, &commits).unwrap();
    (params, public, share)
}

fn keys() -> (Params, PublicKey) {
    let (params, public, _) = keys_and_share();
    (params, public)
}

fn root(dir: &tempfile::TempDir) -> MessageStoreRoot {
    MessageStoreRoot::new(dir.path().to_path_buf(), Zeroizing::new([7; 32]))
}

async fn opened(dir: &tempfile::TempDir) -> ArchiveLog {
    let (params, public) = keys();
    ArchiveLog::open(&root(dir), ROOM, params, public, Zeroizing::new([9; 32])).await.unwrap()
}

fn text(words: &str) -> MessageView {
    let message = Message { author: "author".into(), content: MessageContent::Text { text: words.into() }, sent_at: 1 };
    MessageView { id: Uuid::new_v4(), message }
}

fn records(dir: &tempfile::TempDir) -> usize {
    let bytes = read_log(&root(dir).room_file(ROOM, LOG_FILE)).unwrap();
    read_frames(&bytes, true).0.iter().filter(|frame| frame.kind == Some(RECORD)).count()
}

#[tokio::test]
async fn the_archive_store_keeps_its_records_sealed() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = opened(&dir).await;
    assert!(!log.locked(), "a fresh archive has nothing locked");
    let marker = "plaintext-that-must-stay-sealed";
    assert!(log.append(&text(marker)).await.unwrap());
    let same = text("same");
    assert!(log.append(&same).await.unwrap());
    assert!(!log.append(&same).await.unwrap(), "a message already sealed in this session is not appended again");
    assert!(!log.locked(), "this session's own segment stays readable");
    let path = root(&dir).room_file(ROOM, LOG_FILE);
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes.windows(marker.len()).any(|window| window == marker.as_bytes()));
    assert!(!root(&dir).room_file(ROOM, "messages.log").exists());

    let (other_params, other_public) = keys();
    let reopened = ArchiveLog::open(&root(&dir), ROOM, other_params, other_public, Zeroizing::new([0; 32])).await.unwrap();
    assert_eq!(reopened.headers().len(), 1, "open reads headers only and decrypts nothing");
    assert!(reopened.locked());

    let length = std::fs::metadata(&path).unwrap().len();
    std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(length - 3).unwrap();
    let mut cut = opened(&dir).await;
    assert_eq!(records(&dir), 1, "a cut-off last record is dropped");
    assert!(cut.append(&text("after the cut")).await.unwrap());
    assert_eq!(records(&dir), 2, "appending continues after the cut");
    assert_eq!(cut.headers().len(), 2, "a new session starts a new segment");
    let again = opened(&dir).await;
    assert_eq!((again.headers().len(), records(&dir)), (2, 2), "the log reopens cleanly after the cut and the append");

    let dir = tempfile::tempdir().unwrap();
    let mut log = opened(&dir).await;
    for i in 0..=SEGMENT_RECORDS {
        log.append(&text(&format!("m{i}"))).await.unwrap();
    }
    assert_eq!(log.headers().len(), 2, "a segment rolls over after 1024 records");
    assert!(!log.locked(), "rolling over doesn't lock this session's segments");
    let session = log.open_session().await.unwrap();
    assert_eq!(session.len(), SEGMENT_RECORDS as usize + 1, "both of this session's segments still open with their keys");
    log.lock();
    assert!(log.open_session().await.unwrap().is_empty(), "a lock drops every key of the session");
    assert_eq!(opened(&dir).await.headers().len(), 2);
}

async fn shown_then(order_lock_first: bool) -> (Vec<MessageView>, usize) {
    let dir = tempfile::tempdir().unwrap();
    let mut log = opened(&dir).await;
    let mut cache = Vec::new();
    assert!(matches!(deliver(&mut log, &mut cache, &text("first")).await, Delivered::Shown));
    let late = text("next");
    if order_lock_first {
        assert!(lock(&mut log, &mut cache));
        assert!(matches!(deliver(&mut log, &mut cache, &late).await, Delivered::Hidden), "a message after the lock is sealed and hidden");
    } else {
        assert!(matches!(deliver(&mut log, &mut cache, &late).await, Delivered::Shown));
        assert!(lock(&mut log, &mut cache));
    }
    (cache, records(&dir))
}

#[tokio::test]
async fn a_lock_and_a_delivery_end_the_same_in_either_order() {
    for lock_first in [true, false] {
        let (cache, sealed) = shown_then(lock_first).await;
        assert!(cache.is_empty(), "no message stays cached after the lock (lock first: {lock_first})");
        assert_eq!(sealed, 2, "both messages are sealed (lock first: {lock_first})");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lock_and_a_delivery_never_leave_a_cached_message_without_its_record() {
    for _ in 0..30 {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(opened(&dir).await));
        let cache = Arc::new(Mutex::new(Vec::new()));
        {
            let mut log = store.lock().await;
            let mut shown = cache.lock().await;
            assert!(matches!(deliver(&mut log, &mut shown, &text("first")).await, Delivered::Shown));
        }
        let late = text("racing the lock");
        let delivering = {
            let (store, cache, late) = (store.clone(), cache.clone(), late.clone());
            tokio::spawn(async move {
                let mut log = store.lock().await;
                let mut shown = cache.lock().await;
                deliver(&mut log, &mut shown, &late).await
            })
        };
        let locking = {
            let (store, cache) = (store.clone(), cache.clone());
            tokio::spawn(async move {
                let mut log = store.lock().await;
                let mut shown = cache.lock().await;
                lock(&mut log, &mut shown)
            })
        };
        let (_, locked) = (delivering.await.unwrap(), locking.await.unwrap());
        assert!(locked, "a lock after the first record locks the archive");
        assert!(cache.lock().await.is_empty(), "no message stays cached after the lock");
        assert_eq!(records(&dir), 2, "both messages are sealed, whichever came first");
    }
}

async fn unlocked(log: &mut ArchiveLog, params: &Params, public: &PublicKey, share: &SecretShare, max: usize) -> Vec<MessageView> {
    let headers = log.locked_headers(max);
    let (blind, _) = Blind::request(params, &headers).unwrap();
    let own = blind.own_answer(share).unwrap();
    let keys = blind.combine(public, &[(1, own)], &[9; 32]).unwrap();
    log.reseal(blind.segments().into_iter().zip(keys).collect()).await.unwrap()
}

fn texts(messages: &[MessageView]) -> Vec<String> {
    messages
        .iter()
        .map(|message| match &message.message.content {
            MessageContent::Text { text } => text.clone(),
            _ => String::new(),
        })
        .collect()
}

#[tokio::test]
async fn a_partial_unlock_keeps_the_uncovered_segments() {
    let dir = tempfile::tempdir().unwrap();
    let (params, public, share) = keys_and_share();
    let open = |dir: &tempfile::TempDir| {
        let (params, public) = (params.clone(), public.clone());
        let root = root(dir);
        async move { ArchiveLog::open(&root, ROOM, params, public, Zeroizing::new([9; 32])).await.unwrap() }
    };
    let mut sealed = Vec::new();
    for (day, words) in [(1, "oldest"), (2, "middle"), (3, "newest")] {
        let mut log = open(&dir).await;
        let mut message = text(words);
        message.message.sent_at = day;
        log.append(&message).await.unwrap();
        sealed.push(message);
    }
    let mut log = open(&dir).await;
    let mut live = text("live");
    live.message.sent_at = 4;
    log.append(&live).await.unwrap();
    assert!(log.append(&sealed[2]).await.unwrap(), "a redelivered message is sealed again in a new session");
    assert!(log.locked());
    assert_eq!(log.locked_headers(2).len(), 2);

    let first = unlocked(&mut log, &params, &public, &share, 2).await;
    assert_eq!(records(&dir), 4, "a message both in the history and in the session is written once");
    assert_eq!(texts(&first), ["middle", "newest", "live"], "the newest two segments and the session open, in sent_at order");
    assert!(log.locked(), "the uncovered segment stays locked");
    let again = open(&dir).await;
    assert_eq!(again.locked_headers(usize::MAX).len(), 3, "after a reopen the copied segment and the fresh ones are on disk");
    let second = unlocked(&mut log, &params, &public, &share, 2).await;
    assert_eq!(texts(&second), ["oldest", "middle", "newest", "live"], "the uncovered segment still reopens");
    assert!(!log.locked());

    let log = Arc::new(Mutex::new(open(&dir).await));
    let late = text("waited for the reseal");
    let resealing = {
        let (log, params, public) = (log.clone(), params.clone(), public.clone());
        let share: SecretShare = postcard::from_bytes(&postcard::to_allocvec(&share).unwrap()).unwrap();
        tokio::spawn(async move {
            let mut log = log.lock().await;
            unlocked(&mut log, &params, &public, &share, usize::MAX).await
        })
    };
    let appending = {
        let (log, late) = (log.clone(), late.clone());
        tokio::spawn(async move { log.lock().await.append(&late).await.unwrap() })
    };
    resealing.await.unwrap();
    assert!(appending.await.unwrap());
    let mut reopened = open(&dir).await;
    let everything = unlocked(&mut reopened, &params, &public, &share, usize::MAX).await;
    assert!(texts(&everything).contains(&"waited for the reseal".to_string()), "an append that waited on the store ends up in the new file");
    assert_eq!(everything.len(), 5, "every message once");
}

#[tokio::test]
async fn a_reseal_that_meets_a_broken_record_leaves_the_file_and_locks_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let (params, public, share) = keys_and_share();
    let store = root(&dir);
    let open = || ArchiveLog::open(&store, ROOM, params.clone(), public.clone(), Zeroizing::new([9; 32]));
    open().await.unwrap().append(&text("old")).await.unwrap();
    let path = root(&dir).room_file(ROOM, LOG_FILE);
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&path, &bytes).unwrap();

    let mut log = open().await.unwrap();
    let current = text("current");
    assert!(log.append(&current).await.unwrap());
    let before = std::fs::read(&path).unwrap();
    let headers = log.locked_headers(usize::MAX);
    let (blind, _) = Blind::request(&params, &headers).unwrap();
    let own = blind.own_answer(&share).unwrap();
    let keys = blind.combine(&public, &[(1, own)], &[9; 32]).unwrap();
    assert!(log.reseal(blind.segments().into_iter().zip(keys).collect()).await.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before, "a failed reseal leaves the file as it was");
    assert!(log.locked(), "after a failed reseal the session's segment is locked too");
    assert!(log.open_session().await.unwrap().is_empty(), "a failed reseal drops the session keys");
    assert_eq!(log.headers().len(), 2);
    assert!(log.append(&current).await.unwrap(), "the ids are dropped with the session");
    assert_eq!(log.headers().len(), 3, "the next message starts a new segment");
}

#[tokio::test]
async fn a_failed_reseal_rereads_the_headers_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let (params, public, share) = keys_and_share();
    let store = root(&dir);
    let open = || ArchiveLog::open(&store, ROOM, params.clone(), public.clone(), Zeroizing::new([9; 32]));
    open().await.unwrap().append(&text("old")).await.unwrap();
    let path = root(&dir).room_file(ROOM, LOG_FILE);
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&path, &bytes).unwrap();

    let mut stale = open().await.unwrap();
    assert_eq!(stale.headers().len(), 1);
    open().await.unwrap().append(&text("written by another handle")).await.unwrap();
    let headers = stale.locked_headers(usize::MAX);
    let (blind, _) = Blind::request(&params, &headers).unwrap();
    let own = blind.own_answer(&share).unwrap();
    let keys = blind.combine(&public, &[(1, own)], &[9; 32]).unwrap();
    assert!(stale.reseal(blind.segments().into_iter().zip(keys).collect()).await.is_err());
    assert_eq!(stale.headers().len(), 2, "after a failed reseal the headers match the file again");
}

#[tokio::test]
async fn a_log_with_an_unknown_record_kind_or_a_broken_header_does_not_open() {
    let (params, public) = keys();
    for broken in [frame(Some(7), b"junk").unwrap(), frame(Some(HEADER), b"\xff\xff").unwrap()] {
        let dir = tempfile::tempdir().unwrap();
        opened(&dir).await.append(&text("kept")).await.unwrap();
        let path = root(&dir).room_file(ROOM, LOG_FILE);
        append_record(&path, &broken).unwrap();
        assert!(ArchiveLog::open(&root(&dir), ROOM, params.clone(), public.clone(), Zeroizing::new([9; 32])).await.is_err());
    }
}

#[tokio::test]
async fn removing_the_room_files_deletes_the_folder_and_succeeds_when_it_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    opened(&dir).await.append(&text("gone")).await.unwrap();
    let other = Uuid::from_u128(3);
    std::fs::create_dir_all(root(&dir).room_file(other, LOG_FILE).parent().unwrap()).unwrap();
    remove_room_files(&root(&dir), ROOM).await.unwrap();
    assert!(!root(&dir).room_file(ROOM, LOG_FILE).parent().unwrap().exists());
    assert!(root(&dir).room_file(other, LOG_FILE).parent().unwrap().exists(), "another room's folder stays");
    remove_room_files(&root(&dir), ROOM).await.unwrap();
}

#[test]
fn the_device_key_depends_on_the_storage_key_the_space_and_the_room() {
    let (space, room) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let base = *device_key(&[1; 32], space, room);
    assert_eq!(base, *device_key(&[1; 32], space, room));
    assert_ne!(base, *device_key(&[2; 32], space, room));
    assert_ne!(base, *device_key(&[1; 32], room, room));
    assert_ne!(base, *device_key(&[1; 32], space, space));
}

#[tokio::test]
async fn a_lock_moves_the_generation() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = opened(&dir).await;
    let start = log.generation();
    log.lock();
    assert_eq!(log.generation(), start + 1);
}

#[tokio::test]
async fn a_message_already_cached_or_not_sealed_is_handled_at_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = opened(&dir).await;
    let known = text("already shown");
    let mut cache = vec![known.clone()];
    assert!(matches!(deliver(&mut log, &mut cache, &known).await, Delivered::Known), "a message already in the cache is not shown twice");
    assert_eq!(cache.len(), 1);

    let room_dir = root(&dir).room_file(ROOM, LOG_FILE).parent().unwrap().to_path_buf();
    std::fs::remove_dir_all(&room_dir).unwrap();
    std::fs::write(&room_dir, b"not a folder").unwrap();
    let unsealed = text("could not be sealed");
    assert!(matches!(deliver(&mut log, &mut cache, &unsealed).await, Delivered::Shown), "an unlocked room still shows a message whose append failed");
    assert_eq!(cache.len(), 2);
}
