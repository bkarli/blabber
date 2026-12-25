use super::*;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use blabber_core::identity::Identity;

fn manager(max_spaces: Option<usize>) -> NodeSpaceManager {
    NodeSpaceManager::new(Node::new(Identity::new("unit-root")), SlotPolicy::new(max_spaces))
}

fn unreachable_ticket(space_id: Uuid) -> String {
    RelayInvite {
        space_id,
        space_name: "unit".to_string(),
        info_ticket: "garbage".to_string(),
        member_ticket: "garbage".to_string(),
        push_key: None,
    }
    .serialize_invite()
    .unwrap()
}

async fn attach_error(manager: &NodeSpaceManager, ticket: &str) -> String {
    format!("{:#}", manager.attach(ticket).await.err().expect("attach must fail"))
}

#[tokio::test]
async fn a_ticket_with_surrounding_whitespace_is_read() {
    let manager = manager(Some(0));
    let ticket = format!("  {}\n\t", unreachable_ticket(Uuid::new_v4()));
    let error = attach_error(&manager, &ticket).await;
    assert!(error.contains("slot limit reached"), "the trimmed ticket must parse and reach the slot check: {error}");
}

#[tokio::test]
async fn the_slot_check_refuses_exactly_at_the_limit() {
    let ticket = unreachable_ticket(Uuid::new_v4());

    let error = attach_error(&manager(Some(0)), &ticket).await;
    assert!(error.contains("slot limit reached: 0 of 0"), "{error}");

    let error = attach_error(&manager(Some(1)), &ticket).await;
    assert!(!error.contains("slot limit"), "one free slot must let the join start: {error}");

    let error = attach_error(&manager(None), &ticket).await;
    assert!(!error.contains("slot limit"), "{error}");
}

#[tokio::test]
async fn a_ticket_that_is_no_relay_invite_is_refused_before_the_slot_check() {
    let manager = manager(Some(0));
    for ticket in ["", "not a ticket", "MFRGGZDFMZTWQ2LK"] {
        let error = attach_error(&manager, ticket).await;
        assert!(error.contains("not a relay invite ticket"), "{ticket:?}: {error}");
    }
}

#[tokio::test]
async fn detaching_an_unknown_space_fails_and_reports_no_change() {
    let mut manager = manager(None);
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = changes.clone();
    manager.on_spaces_changed(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let id = Uuid::new_v4();
    let error = format!("{:#}", manager.detach(id).await.err().expect("an unknown id must fail"));
    assert!(error.contains(&format!("space {id} not found")), "{error}");
    assert_eq!(changes.load(Ordering::SeqCst), 0);
    assert!(manager.list().await.is_empty());
}

#[tokio::test]
async fn config_invites_pin_every_relay_ticket_even_one_that_failed() {
    let manager = manager(Some(0));
    let pinned = Uuid::new_v4();
    manager
        .attach_config_invites(&["garbage".to_string(), format!(" {} ", unreachable_ticket(pinned))])
        .await;
    let from_config = manager.from_config.lock().unwrap().clone();
    assert_eq!(from_config, HashSet::from([pinned]));
    assert!(manager.list().await.is_empty());
}

#[tokio::test]
async fn a_ticket_removed_from_the_config_is_no_longer_pinned_after_a_reload() {
    let manager = manager(None);
    let id = Uuid::new_v4();
    manager.attach_config_invites(&[unreachable_ticket(id)]).await;
    manager.attach_config_invites(&[]).await;
    assert!(
        !manager.from_config.lock().unwrap().contains(&id),
        "the ticket was removed from the config, so detaching its space must not warn about it"
    );
}

#[tokio::test]
async fn an_attach_in_flight_holds_back_only_its_own_space() {
    let manager = manager(None);
    let busy = Uuid::new_v4();
    let reservation = manager.reserve(busy, Change::Attach).unwrap();

    let other = tokio::time::timeout(std::time::Duration::from_secs(5), manager.attach(&unreachable_ticket(Uuid::new_v4())))
        .await
        .expect("an attach of another space must not wait for the one in flight");
    let error = format!("{:#}", other.err().expect("the node has no docs engine"));
    assert!(!error.contains("already being attached"), "{error}");

    for error in [attach_error(&manager, &unreachable_ticket(busy)).await, format!("{:#}", manager.detach(busy).await.err().unwrap())] {
        assert!(error.contains(&format!("space {busy} is already being attached or detached")), "{error}");
    }
    drop(reservation);
    let error = attach_error(&manager, &unreachable_ticket(busy)).await;
    assert!(!error.contains("already being attached"), "the reservation ends with its attach: {error}");
    assert!(manager.in_flight.lock().unwrap().is_empty(), "a failed attach leaves no reservation behind");
}

#[tokio::test]
async fn a_space_being_joined_counts_against_the_slot_limit() {
    let manager = manager(Some(1));
    let _reservation = manager.reserve_attach(Uuid::new_v4()).unwrap().expect("a free slot");
    let error = attach_error(&manager, &unreachable_ticket(Uuid::new_v4())).await;
    assert!(error.contains("slot limit reached: 1 of 1"), "{error}");
}

#[tokio::test]
async fn config_spaces_are_read_from_their_record_and_written_back_sorted() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("config_spaces");
    let mut ids = [Uuid::new_v4(), Uuid::new_v4()];
    std::fs::write(&record, format!("{}\n\nnot an id\n{}\n", ids[0], ids[1])).unwrap();
    let mut manager = manager(None);
    manager.track_config_spaces(record.clone(), &[]);
    assert_eq!(manager.config_spaces.lock().unwrap().ids, HashSet::from(ids));

    manager.attach_config_invites(&["garbage".to_string()]).await;
    assert_eq!(manager.config_spaces.lock().unwrap().ids, HashSet::from(ids), "an unparsable ticket detaches nothing");
    assert!(std::fs::read_to_string(&record).unwrap().contains("not an id"), "nothing changed, so nothing is written");

    manager.attach_config_invites(&[unreachable_ticket(ids[0])]).await;
    assert_eq!(manager.config_spaces.lock().unwrap().ids, HashSet::from([ids[0]]), "a space that isn't attached is just forgotten");
    assert_eq!(std::fs::read_to_string(&record).unwrap(), format!("{}\n", ids[0]));

    ids.sort();
    let mut manager = self::manager(None);
    manager.track_config_spaces(dir.path().join("missing"), &[unreachable_ticket(ids[0])]);
    assert!(manager.config_spaces.lock().unwrap().ids.is_empty(), "without a record only attached config spaces count");
    manager.attach_config_invites(&[]).await;
    assert_eq!(std::fs::read_to_string(dir.path().join("missing")).unwrap(), "", "a missing record is written once");
}

#[tokio::test]
async fn a_config_space_is_recorded_before_its_join_and_forgotten_when_the_join_fails() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("config_spaces");
    let id = Uuid::new_v4();
    let mut manager = manager(None);
    manager.track_config_spaces(record.clone(), &[]);
    assert!(manager.record_config_space(id), "a new id is recorded");
    assert_eq!(std::fs::read_to_string(&record).unwrap(), format!("{id}\n"), "the record is on disk before the join starts");
    assert!(!manager.record_config_space(id), "an id already recorded is not recorded twice");
    manager.forget_config_space(id);
    assert_eq!(std::fs::read_to_string(&record).unwrap(), "");

    manager.attach_config_invites(&[unreachable_ticket(id)]).await;
    assert!(manager.config_spaces.lock().unwrap().ids.is_empty(), "a join that fails leaves no record behind");
    assert_eq!(std::fs::read_to_string(&record).unwrap(), "");
}

#[tokio::test]
async fn a_record_that_cannot_be_read_is_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("config_spaces");
    std::fs::write(&record, [0xff, 0xfe, b'\n']).unwrap();
    let mut manager = manager(None);
    manager.track_config_spaces(record.clone(), &[unreachable_ticket(Uuid::new_v4())]);
    assert!(manager.config_spaces.lock().unwrap().ids.is_empty());
    manager.attach_config_invites(&[unreachable_ticket(Uuid::new_v4())]).await;
    assert_eq!(std::fs::read(&record).unwrap(), [0xff, 0xfe, b'\n'], "an unreadable record is never overwritten");
}
