use super::*;

#[test]
fn a_lock_marks_the_session_and_restarts_the_live_count() {
    let mut session = ArchiveSession::default();
    session.live.insert(Uuid::new_v4(), "other".into());
    session.live.insert(Uuid::new_v4(), "me".into());
    assert_eq!(session.count(Some("me")), 1, "own messages don't count");
    session.relock(&None, true);
    assert!(session.locked, "a ready archive without an open log is locked");
    assert_eq!(session.count(Some("me")), 0, "a lock restarts the live count");
    session.relock(&None, false);
    assert!(!session.locked, "an archive still setting up has nothing to lock");
}

#[test]
fn a_removed_archive_stays_locked() {
    let mut session = ArchiveSession::default();
    session.live.insert(Uuid::new_v4(), "other".into());
    session.relock(&Some(RoomStore::Removed), false);
    assert!(session.locked, "a removed archive is locked whatever its keys say");
    assert_eq!(session.count(None), 0);
}
