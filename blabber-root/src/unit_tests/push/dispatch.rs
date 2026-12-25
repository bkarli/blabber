use super::*;
use crate::push::Platform;
use crate::push::store::Registration;
use tempfile::TempDir;

type Sent = Vec<(Platform, String, PushPayload)>;

#[derive(Clone, Default)]
struct Fake {
    sent: Arc<StdMutex<Sent>>,
    outcomes: Arc<StdMutex<HashMap<String, SendOutcome>>>,
}

impl Fake {
    fn answering(outcomes: &[(&str, SendOutcome)]) -> Self {
        let fake = Self::default();
        fake.outcomes.lock().unwrap().extend(outcomes.iter().map(|(token, outcome)| (token.to_string(), outcome.clone())));
        fake
    }

    fn sent(&self) -> Sent {
        self.sent.lock().unwrap().clone()
    }

    fn tokens(&self) -> Vec<String> {
        self.sent().into_iter().map(|(_, token, _)| token).collect()
    }
}

impl PushSender for Fake {
    async fn send(&self, platform: Platform, device_token: &str, payload: PushPayload) -> SendOutcome {
        self.sent.lock().unwrap().push((platform, device_token.to_string(), payload));
        self.outcomes.lock().unwrap().get(device_token).cloned().unwrap_or(SendOutcome::Delivered)
    }
}

fn reg(author: &str, token: &str) -> Registration {
    Registration { author_id: author.into(), platform: Platform::Ios, device_token: token.into() }
}

fn store(entries: &[(Uuid, Registration)]) -> (Arc<TokenStore>, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = TokenStore::open(&dir.path().join("push/tokens.bin")).unwrap();
    for (space, registration) in entries {
        store.register(*space, registration.clone()).unwrap();
    }
    (Arc::new(store), dir)
}

fn activity(space_id: Uuid, room_id: Uuid, author: &str) -> AppEvent {
    AppEvent::RelayActivity { space_id, room_id, author_id: author.into() }
}

#[tokio::test]
async fn activity_pushes_every_other_device_of_the_space_with_its_ids() {
    let (space, other, room) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (store, _dir) = store(&[
        (space, reg("alice", "a1")),
        (space, reg("bob", "b1")),
        (space, reg("bob", "b2")),
        (other, reg("carol", "c1")),
    ]);
    let fake = Fake::default();
    let dispatcher = Dispatcher::new(fake.clone(), store);

    dispatcher.handle(&activity(space, room, "alice")).await;
    let payload = PushPayload { space_id: space, room_id: room };
    assert_eq!(fake.sent(), vec![(Platform::Ios, "b1".to_string(), payload), (Platform::Ios, "b2".to_string(), payload)]);

    dispatcher.handle(&AppEvent::OnlineChanged { online: true }).await;
    assert_eq!(fake.sent().len(), 2);
}

#[tokio::test]
async fn a_burst_in_one_room_pushes_once_while_other_rooms_and_later_windows_push_again() {
    assert_eq!(COALESCE_WINDOW, Duration::from_secs(30));
    let (space, room, other_room) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (store, _dir) = store(&[(space, reg("bob", "b1"))]);
    let fake = Fake::default();
    let dispatcher = Dispatcher::new(fake.clone(), store.clone());
    assert_eq!(dispatcher.window, COALESCE_WINDOW);

    dispatcher.handle(&activity(space, room, "alice")).await;
    dispatcher.handle(&activity(space, room, "carol")).await;
    assert_eq!(fake.tokens(), ["b1"]);
    dispatcher.handle(&activity(space, other_room, "alice")).await;
    assert_eq!(fake.sent().iter().map(|(_, _, p)| p.room_id).collect::<Vec<_>>(), [room, other_room]);

    let short = Fake::default();
    let dispatcher = Dispatcher::with_window(short.clone(), store, Duration::from_millis(200));
    let first = Instant::now();
    dispatcher.handle(&activity(space, room, "alice")).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    dispatcher.handle(&activity(space, room, "alice")).await;
    assert_eq!(short.tokens(), ["b1"]);
    tokio::time::sleep_until(first + Duration::from_millis(300)).await;
    dispatcher.handle(&activity(space, room, "alice")).await;
    assert_eq!(short.tokens(), ["b1", "b1"]);
}

#[tokio::test]
async fn the_senders_own_device_claims_no_slot() {
    let (space, room) = (Uuid::new_v4(), Uuid::new_v4());
    let (store, _dir) = store(&[(space, reg("alice", "a1")), (space, reg("bob", "b1"))]);
    let fake = Fake::default();
    let dispatcher = Dispatcher::new(fake.clone(), store);

    dispatcher.handle(&activity(space, room, "alice")).await;
    dispatcher.handle(&activity(space, room, "bob")).await;
    assert_eq!(fake.tokens(), ["b1", "a1"]);
}

#[tokio::test]
async fn expired_slots_are_pruned() {
    let (store, _dir) = store(&[]);
    let dispatcher = Dispatcher::with_window(Fake::default(), store, Duration::from_millis(50));
    let room = Uuid::new_v4();
    assert!(dispatcher.claim_slot("a", room));
    assert!(!dispatcher.claim_slot("a", room));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(dispatcher.claim_slot("b", room));
    assert_eq!(dispatcher.last_sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_unregistered_token_is_forgotten_in_every_space_and_a_failed_one_is_kept() {
    let (space, other, room) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (store, dir) = store(&[
        (space, reg("bob", "dead")),
        (space, reg("bob", "flaky")),
        (space, reg("bob", "fine")),
        (other, reg("bob", "dead")),
    ]);
    let fake = Fake::answering(&[("dead", SendOutcome::Unregistered), ("flaky", SendOutcome::Failed("timeout".into()))]);
    let dispatcher = Dispatcher::new(fake.clone(), store.clone());

    dispatcher.handle(&activity(space, room, "alice")).await;
    assert_eq!(fake.tokens(), ["dead", "flaky", "fine"]);
    assert_eq!(store.for_space(space), vec![reg("bob", "flaky"), reg("bob", "fine")]);
    assert!(store.for_space(other).is_empty());
    let reopened = TokenStore::open(&dir.path().join("push/tokens.bin")).unwrap();
    assert_eq!(reopened.for_space(space), vec![reg("bob", "flaky"), reg("bob", "fine")]);
    assert!(reopened.for_space(other).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_spawned_task_goes_on_after_a_lag_and_ends_when_the_channel_closes() {
    let (space, dropped, kept) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (store, _dir) = store(&[(space, reg("bob", "b1"))]);
    let fake = Fake::default();
    let (events, receiver) = broadcast::channel(1);
    events.send(activity(space, dropped, "alice")).unwrap();
    events.send(activity(space, kept, "alice")).unwrap();
    let task = Dispatcher::new(fake.clone(), store).spawn(receiver);

    let deadline = Instant::now() + Duration::from_secs(10);
    while fake.sent().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fake.sent(), vec![(Platform::Ios, "b1".to_string(), PushPayload { space_id: space, room_id: kept })]);

    drop(events);
    tokio::time::timeout(Duration::from_secs(10), task).await.expect("the task ends once the channel is closed").unwrap();
}
