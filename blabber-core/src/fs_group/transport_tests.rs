use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use iroh::EndpointAddr;
use iroh_blobs::store::fs::FsStore;
use iroh_docs::AuthorId;
use iroh_docs::api::Doc;
use iroh_docs::api::protocol::{AddrInfoOptions, ShareMode};
use iroh_docs::store::DownloadPolicy;
use tempfile::TempDir;
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use super::transport::{Delivery, FsSetup, FsTransport, bundle_key, member_of, message_key, read_bundle, read_message};
use super::{FsEvent, FsGroup, MemberId};
use crate::{Identity, Node};

const WAIT: u64 = 60;

struct Peer {
    node: Node,
    dir: TempDir,
    doc: Doc,
    author: AuthorId,
    admin: AuthorId,
    others: Vec<EndpointAddr>,
    transport: Option<FsTransport>,
    events: mpsc::UnboundedReceiver<Delivery>,
    texts: Vec<String>,
    last_tag: Option<u64>,
    removed: bool,
}

impl Peer {
    fn state_path(&self) -> PathBuf {
        self.dir.path().join("group.bin")
    }

    fn setup(&self) -> Result<FsSetup> {
        Ok(FsSetup {
            doc: self.doc.clone(),
            blobs: self.node.blobs.clone().context("blobs")?,
            endpoint: self.node.endpoint.clone().context("endpoint")?,
            author: self.author,
            admin: self.admin,
            path: self.state_path(),
            key: Zeroizing::new([7u8; 32]),
        })
    }

    async fn open(&mut self) -> Result<()> {
        let (sender, events) = mpsc::unbounded_channel();
        self.transport = Some(FsTransport::open(self.setup()?, sender).await?);
        self.events = events;
        Ok(())
    }

    async fn close(&mut self) {
        if let Some(transport) = self.transport.take() {
            transport.close().await;
        }
    }

    fn transport(&self) -> Result<&FsTransport> {
        self.transport.as_ref().context("transport is closed")
    }

    async fn resync(&self) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(WAIT), self.doc.start_sync(self.others.clone())).await.context("start_sync never returned")?
    }

    fn drain(&mut self) {
        while let Ok(Delivery { tag, event }) = self.events.try_recv() {
            self.last_tag = Some(tag);
            match event {
                FsEvent::Message { plaintext, .. } => self.texts.push(String::from_utf8_lossy(&plaintext).to_string()),
                FsEvent::RemovedOurselves => self.removed = true,
                _ => {}
            }
        }
    }

    async fn ack_all(&mut self) -> Result<()> {
        self.drain();
        if let Some(tag) = self.last_tag {
            self.transport()?.ack(tag).await?;
        }
        Ok(())
    }

    fn count(&self, text: &str) -> usize {
        self.texts.iter().filter(|t| *t == text).count()
    }

    async fn wait_for(&mut self, text: &str, seconds: u64) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        loop {
            self.drain();
            if self.count(text) > 0 {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn wait_members(&self, count: usize) -> Result<bool> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
        while tokio::time::Instant::now() < deadline {
            if self.transport()?.members().await.is_ok_and(|members| members.len() == count) {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(false)
    }

    async fn wait_welcomed(&self) -> Result<bool> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
        while tokio::time::Instant::now() < deadline {
            if self.transport()?.is_welcomed().await {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(false)
    }

    fn lock_dir(&self, locked: bool) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let mode = if locked { 0o500 } else { 0o700 };
        std::fs::set_permissions(self.dir.path(), std::fs::Permissions::from_mode(mode))?;
        Ok(())
    }
}

async fn started(name: &str) -> Result<(Node, TempDir)> {
    let mut node = Node::new(Identity::new(name));
    let dir = tempfile::tempdir()?;
    node.run(dir.path().to_path_buf()).await?;
    Ok((node, dir))
}

async fn peers(names: &[&str]) -> Result<Vec<Peer>> {
    let mut nodes = Vec::new();
    for name in names {
        nodes.push(started(name).await?);
    }
    let first = nodes[0].0.docs.as_ref().context("docs")?.create().await?;
    let ticket = first.share(ShareMode::Write, AddrInfoOptions::RelayAndAddresses).await?;
    let mut docs = vec![first];
    for (node, _) in &nodes[1..] {
        docs.push(node.docs.as_ref().context("docs")?.import(ticket.clone()).await?);
    }
    let addresses: Vec<EndpointAddr> =
        nodes.iter().map(|(node, _)| node.endpoint.as_ref().map(|e| e.addr()).context("endpoint")).collect::<Result<_>>()?;
    let mut authors = Vec::new();
    for (node, _) in &nodes {
        authors.push(node.docs.as_ref().context("docs")?.author_create().await?);
    }
    let admin = *authors.iter().max_by_key(|author| author.to_string()).context("no authors")?;
    let mut result = Vec::new();
    for (i, (((node, dir), doc), author)) in nodes.into_iter().zip(docs).zip(authors).enumerate() {
        let others: Vec<EndpointAddr> = addresses.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, a)| a.clone()).collect();
        let (_, events) = mpsc::unbounded_channel();
        let peer = Peer { node, dir, doc, author, admin, others, transport: None, events, texts: Vec::new(), last_tag: None, removed: false };
        peer.resync().await?;
        result.push(peer);
    }
    result.sort_by_key(|peer| (peer.author != admin, peer.author.to_string()));
    Ok(result)
}

async fn opened(names: &[&str]) -> Result<Vec<Peer>> {
    let mut group = peers(names).await?;
    for peer in &mut group {
        peer.open().await?;
    }
    Ok(group)
}

async fn admit(group: &[Peer], member: AuthorId) -> Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    loop {
        match group[0].transport()?.add(member).await {
            Ok(()) => return Ok(()),
            Err(e) if tokio::time::Instant::now() >= deadline => return Err(e).context("the member's bundle never arrived"),
            Err(_) => {
                for peer in group {
                    peer.resync().await?;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
    }
}

async fn admitted(names: &[&str]) -> Result<Vec<Peer>> {
    let group = opened(names).await?;
    group[0].transport()?.create().await?;
    for i in 1..group.len() {
        admit(&group, group[i].author).await?;
        anyhow::ensure!(group[i].wait_welcomed().await?, "member {i} was never welcomed");
    }
    for peer in &group {
        anyhow::ensure!(peer.wait_members(group.len()).await?, "a member never saw the whole group");
    }
    Ok(group)
}

async fn solo() -> Result<(Node, TempDir, Doc, FsStore)> {
    let (node, dir) = started("solo").await?;
    let doc = node.docs.as_ref().context("docs")?.create().await?;
    let blobs = node.blobs.clone().context("blobs")?;
    Ok((node, dir, doc, blobs))
}

#[tokio::test]
async fn members_exchange_messages_over_a_doc_and_a_removed_member_reads_nothing_new() -> Result<()> {
    let mut group = admitted(&["admin", "bob", "carol"]).await?;
    for (i, peer) in group.iter().enumerate() {
        peer.transport()?.send(format!("from-{i}").as_bytes()).await?;
    }
    for (i, peer) in group.iter_mut().enumerate() {
        for other in (0..3).filter(|o| *o != i) {
            let text = format!("from-{other}");
            assert!(peer.wait_for(&text, WAIT).await, "member {i} never read {text}");
        }
    }
    let carol = group[2].author;
    group[0].transport()?.remove(carol).await?;
    group[0].transport()?.send(b"after").await?;
    assert!(group[1].wait_for("after", WAIT).await, "bob never read the message after the removal");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while !group[2].removed && tokio::time::Instant::now() < deadline {
        group[2].drain();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(group[2].removed, "carol never learned she was removed");
    assert!(!group[2].wait_for("after", 3).await, "carol read a message sent after her removal");
    let members = group[1].transport()?.members().await?;
    assert_eq!(members.len(), 2);
    assert!(!members.contains(&member_of(carol)));
    Ok(())
}

#[tokio::test]
async fn a_member_that_restarts_reads_what_it_missed_once_and_nothing_it_acknowledged() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    group[0].transport()?.send(b"one").await?;
    assert!(group[1].wait_for("one", WAIT).await);
    group[1].ack_all().await?;
    group[1].close().await;
    group[0].transport()?.send(b"two").await?;
    group[1].texts.clear();
    group[1].open().await?;
    assert!(group[1].wait_for("two", WAIT).await, "bob did not read what he missed");
    group[0].transport()?.send(b"three").await?;
    assert!(group[1].wait_for("three", WAIT).await, "bob did not read a message sent after his restart");
    group[1].drain();
    assert_eq!(group[1].count("one"), 0, "bob got an acknowledged message again");
    assert_eq!(group[1].count("two"), 1, "bob got a message twice within one session");
    Ok(())
}

#[tokio::test]
async fn a_message_that_was_not_acknowledged_is_delivered_again_after_a_restart() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    group[0].transport()?.send(b"precious").await?;
    assert!(group[1].wait_for("precious", WAIT).await);
    group[1].close().await;
    group[1].texts.clear();
    group[1].open().await?;
    assert!(group[1].wait_for("precious", 10).await, "a decrypted message the app never acknowledged was lost");
    group[1].ack_all().await?;
    group[1].close().await;
    group[1].texts.clear();
    group[1].open().await?;
    assert!(!group[1].wait_for("precious", 3).await, "an acknowledged message came back");
    Ok(())
}

#[tokio::test]
async fn the_sender_gets_its_own_message_from_the_saved_inbox_until_it_acknowledges_it() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    let own = member_of(group[1].author);
    group[1].ack_all().await?;
    group[1].texts.clear();
    group[1].transport()?.send(b"mine").await?;
    let echoed = tokio::time::timeout(Duration::from_secs(WAIT), async {
        loop {
            match group[1].events.recv().await {
                Some(Delivery { event: FsEvent::Message { sender, plaintext, .. }, .. }) if plaintext.as_slice() == b"mine" => return Some(sender),
                Some(_) => {}
                None => return None,
            }
        }
    })
    .await?;
    assert_eq!(echoed, Some(own), "the sender's own message was not handed to it as its own");
    tokio::time::sleep(Duration::from_secs(2)).await;
    group[1].drain();
    assert_eq!(group[1].count("mine"), 0, "the sender got its own message twice");
    group[1].close().await;
    group[1].open().await?;
    assert!(group[1].wait_for("mine", 10).await, "an unacknowledged own message was lost on reopen");
    group[1].ack_all().await?;
    group[1].close().await;
    group[1].texts.clear();
    group[1].open().await?;
    assert!(!group[1].wait_for("mine", 3).await, "an acknowledged own message came back");

    group[1].lock_dir(true)?;
    let unsaved = group[1].transport()?.send(b"never").await;
    group[1].lock_dir(false)?;
    assert!(unsaved.is_err(), "send succeeded although the state could not be saved");
    assert!(!group[1].wait_for("never", 3).await, "a send whose save failed was handed back to the sender");
    Ok(())
}

#[tokio::test]
async fn a_message_saved_but_not_published_goes_out_when_the_member_reopens() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    group[1].transport()?.stage_without_publishing(b"staged").await?;
    group[1].close().await;
    assert!(!group[0].wait_for("staged", 3).await, "the staged message went out before the reopen");
    group[1].open().await?;
    assert!(group[0].wait_for("staged", WAIT).await, "the outbox was not published on reopen");
    Ok(())
}

#[tokio::test]
async fn a_send_whose_state_cannot_be_saved_is_not_published_and_the_seq_is_not_lost() -> Result<()> {
    let mut group = opened(&["admin"]).await?;
    group[0].transport()?.create().await?;
    group[0].lock_dir(true)?;
    let result = group[0].transport()?.send(b"unsaved").await;
    group[0].lock_dir(false)?;
    assert!(result.is_err(), "send succeeded although the state could not be saved");
    let author = group[0].author;
    assert!(group[0].doc.get_exact(author, message_key(author, 1), false).await?.is_none(), "published before saved");
    group[0].transport()?.send(b"saved").await?;
    assert!(group[0].doc.get_exact(author, message_key(author, 1), false).await?.is_some(), "the rolled back seq was skipped");
    assert!(group[0].doc.get_exact(author, message_key(author, 2), false).await?.is_none(), "the message whose save failed went out later");
    group[0].close().await;
    group[0].open().await?;
    Ok(())
}

#[tokio::test]
async fn a_message_received_while_the_state_cannot_be_saved_arrives_once_it_can() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    group[1].lock_dir(true)?;
    group[0].transport()?.send(b"while-locked").await?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    group[1].drain();
    let early = group[1].count("while-locked");
    group[1].lock_dir(false)?;
    assert_eq!(early, 0, "a message was handed out before its state was saved");
    assert!(group[1].wait_for("while-locked", WAIT).await, "the message was lost after the failed save");
    tokio::time::sleep(Duration::from_secs(2)).await;
    group[1].drain();
    assert_eq!(group[1].count("while-locked"), 1, "the message was handed out twice");
    Ok(())
}

#[tokio::test]
async fn plaintext_over_the_cap_is_refused() -> Result<()> {
    let group = opened(&["admin"]).await?;
    group[0].transport()?.create().await?;
    assert!(group[0].transport()?.send(&vec![0u8; (512 << 10) + 1]).await.is_err());
    group[0].transport()?.send(&vec![0u8; 512 << 10]).await?;
    Ok(())
}

#[tokio::test]
async fn reopening_with_another_admin_fails() -> Result<()> {
    let mut group = opened(&["admin", "bob"]).await?;
    group[1].close().await;
    group[1].admin = group[1].author;
    assert!(group[1].open().await.is_err(), "state with another admin was accepted");
    Ok(())
}

#[tokio::test]
async fn a_second_transport_on_the_same_state_file_is_refused_while_the_first_runs() -> Result<()> {
    let group = opened(&["admin"]).await?;
    let (sender, _events) = mpsc::unbounded_channel();
    assert!(FsTransport::open(group[0].setup()?, sender).await.is_err(), "two transports shared one state file");
    std::fs::create_dir(group[0].dir.path().join("sub"))?;
    let link = group[0].dir.path().join("alias");
    std::os::unix::fs::symlink(group[0].dir.path(), &link)?;
    let file_link = group[0].dir.path().join("alias.bin");
    std::os::unix::fs::symlink(group[0].state_path(), &file_link)?;
    for path in [group[0].dir.path().join("sub").join("..").join("group.bin"), link.join("group.bin"), file_link] {
        let mut setup = group[0].setup()?;
        setup.path = path.clone();
        let (sender, _events) = mpsc::unbounded_channel();
        assert!(FsTransport::open(setup, sender).await.is_err(), "a second transport opened the state file as {}", path.display());
    }
    Ok(())
}

#[tokio::test]
async fn a_restored_or_lost_state_file_is_refused_and_a_foreign_copy_stops_publishing() -> Result<()> {
    let mut group = opened(&["admin"]).await?;
    group[0].transport()?.create().await?;
    let backup = std::fs::read(group[0].state_path())?;
    group[0].transport()?.send(b"first").await?;
    group[0].close().await;
    std::fs::write(group[0].state_path(), &backup)?;
    let restored = group[0].open().await;
    assert!(restored.is_err(), "a restored state that would reuse a published seq was accepted");
    std::fs::remove_file(group[0].state_path())?;
    assert!(group[0].open().await.is_err(), "a lost state was replaced by a fresh one");

    let other = opened(&["admin"]).await?;
    other[0].transport()?.create().await?;
    let author = other[0].author;
    let foreign = b"from another copy".to_vec();
    let foreign_hash = iroh_blobs::Hash::new(&foreign);
    other[0].doc.set_bytes(author, message_key(author, 1), foreign).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while other[0].transport()?.halted().await.is_none() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(other[0].transport()?.halted().await.is_some(), "a foreign copy's entry went unnoticed");
    assert!(other[0].transport()?.send(b"more").await.is_err(), "a stopped transport still sends");
    let staged = other[0].transport()?.stage_without_publishing(b"queued before the stop").await?;
    tokio::time::sleep(Duration::from_secs(7)).await;
    let entry = other[0].doc.get_exact(author, message_key(author, staged.seq), false).await?;
    assert_eq!(entry.map(|entry| entry.content_hash()), Some(foreign_hash), "a stopped transport flushed its outbox");

    let third = opened(&["admin"]).await?;
    let author = third[0].author;
    let foreign = postcard::to_allocvec(FsGroup::new(member_of(author), member_of(author))?.bundle())?;
    third[0].doc.set_bytes(author, bundle_key(author), foreign).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while third[0].transport()?.halted().await.is_none() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(third[0].transport()?.halted().await.is_some(), "a foreign copy's key bundle went unnoticed");
    Ok(())
}

#[tokio::test]
async fn a_message_whose_data_never_arrived_is_fetched_later() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    group[0].transport()?.send(b"one").await?;
    assert!(group[1].wait_for("one", WAIT).await);
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let lost = group[0].transport()?.send(b"lost").await?;
    let admin = group[0].author;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_exact(admin, message_key(admin, lost.seq), false).await?.is_none() && tokio::time::Instant::now() < deadline {
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(group[1].doc.get_exact(admin, message_key(admin, lost.seq), false).await?.is_some(), "the entry never synced");
    group[1].doc.set_download_policy(DownloadPolicy::default()).await?;
    group[0].transport()?.send(b"next").await?;
    assert!(group[1].wait_for("lost", WAIT).await, "the missing data was never fetched");
    assert!(group[1].wait_for("next", WAIT).await, "the member stalled behind the missing entry");
    Ok(())
}

#[tokio::test]
async fn a_late_joiner_reads_messages_that_sort_before_its_welcome() -> Result<()> {
    let mut group = peers(&["admin", "bob", "carol"]).await?;
    group[0].open().await?;
    group[1].open().await?;
    group[0].transport()?.create().await?;
    admit(&group, group[1].author).await?;
    assert!(group[1].wait_welcomed().await?);
    group[2].open().await?;
    admit(&group, group[2].author).await?;
    group[2].close().await;
    assert!(group[1].wait_members(3).await?, "bob never saw carol join");
    group[1].transport()?.send(b"bob-after-the-add").await?;
    group[0].transport()?.send(b"admin-after-the-add").await?;
    assert!(group[0].wait_for("bob-after-the-add", WAIT).await);
    tokio::time::sleep(Duration::from_secs(2)).await;
    group[2].open().await?;
    assert!(group[2].wait_for("admin-after-the-add", WAIT).await, "carol missed the admin's message");
    assert!(group[2].wait_for("bob-after-the-add", WAIT).await, "carol missed bob's message that sorts before her welcome");
    Ok(())
}

#[tokio::test]
async fn a_newer_entry_from_another_author_under_the_welcome_key_does_not_hide_it() -> Result<()> {
    let mut group = opened(&["admin", "bob"]).await?;
    group[0].transport()?.create().await?;
    let bob = group[1].author;
    let admin = group[0].author;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[0].doc.get_exact(bob, bundle_key(bob), false).await?.is_none() && tokio::time::Instant::now() < deadline {
        group[0].resync().await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    group[1].close().await;
    admit(&group, bob).await?;
    let liar = group[0].node.docs.as_ref().context("docs")?.author_create().await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    group[0].doc.set_bytes(liar, message_key(admin, 1), b"junk".to_vec()).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    loop {
        let real = group[1].doc.get_exact(admin, message_key(admin, 1), false).await?;
        let fake = group[1].doc.get_exact(liar, message_key(admin, 1), false).await?;
        if real.is_some() && fake.is_some() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "entries never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    group[1].open().await?;
    assert!(group[1].wait_welcomed().await?, "a newer entry from another author hid the welcome");
    Ok(())
}

#[tokio::test]
async fn entries_that_lie_about_their_author_key_or_size_are_ignored() -> Result<()> {
    let (node, _dir, doc, blobs) = solo().await?;
    let docs = node.docs.as_ref().context("docs")?;
    let real = docs.author_create().await?;
    let liar = docs.author_create().await?;
    let mut group = FsGroup::new(member_of(real), member_of(real))?;
    let message = group.create()?;
    let bytes = postcard::to_allocvec(&message)?;

    let check = |author: AuthorId, key: String, value: Vec<u8>| {
        let doc = doc.clone();
        let blobs = blobs.clone();
        async move {
            doc.set_bytes(author, key.clone(), value).await?;
            let entry = doc.get_exact(author, key, false).await?.context("entry")?;
            anyhow::Ok(read_message(&blobs, &entry).await.is_some())
        }
    };
    assert!(check(real, message_key(real, 0), bytes.clone()).await?, "a genuine entry was refused");
    assert!(!check(liar, message_key(real, 0), bytes.clone()).await?, "an entry under another member's key was accepted");
    assert!(!check(liar, message_key(liar, 0), bytes.clone()).await?, "a message whose sender is not the signer was accepted");
    assert!(!check(real, format!("fsm/{real}/0"), bytes.clone()).await?, "a non-canonical key was accepted");
    assert!(!check(real, message_key(real, 1), bytes.clone()).await?, "a key whose seq differs from the message was accepted");
    let mut padded = bytes.clone();
    padded.resize(2 << 20, 0);
    assert!(check(real, message_key(real, 0), padded[..(1 << 20)].to_vec()).await?, "a padded entry within the cap was refused");
    assert!(!check(real, message_key(real, 0), padded.clone()).await?, "an oversized entry was accepted");

    let tag = blobs.blobs().add_bytes(padded).await?;
    doc.set_hash(real, message_key(real, 0), tag.hash, 100).await?;
    let understated = doc.get_exact(real, message_key(real, 0), false).await?.context("entry")?;
    assert_eq!(understated.content_len(), 100);
    assert!(read_message(&blobs, &understated).await.is_none(), "an entry that understates its size was read whole");

    let bundle = postcard::to_allocvec(group.bundle())?;
    doc.set_bytes(liar, bundle_key(real), bundle.clone()).await?;
    let forged = doc.get_exact(liar, bundle_key(real), false).await?.context("entry")?;
    assert!(read_bundle(&blobs, &forged).await.is_none(), "a bundle written by someone else was accepted");
    let mut big = bundle.clone();
    big.resize(32 << 10, 0);
    doc.set_bytes(real, bundle_key(real), big).await?;
    let oversized = doc.get_exact(real, bundle_key(real), false).await?.context("entry")?;
    assert!(read_bundle(&blobs, &oversized).await.is_none(), "an oversized bundle was accepted");
    doc.set_bytes(real, bundle_key(real), bundle).await?;
    let genuine = doc.get_exact(real, bundle_key(real), false).await?.context("entry")?;
    assert_eq!(read_bundle(&blobs, &genuine).await.map(|(member, _)| member), Some(member_of(real)));
    Ok(())
}

#[tokio::test]
async fn crash_child() -> Result<()> {
    let Ok(dir) = std::env::var("FS_CRASH_DIR") else { return Ok(()) };
    let dir = PathBuf::from(dir);
    let bundle_only = std::env::var("FS_CRASH_BUNDLE").is_ok();
    let mut node = Node::new(Identity::new("crash"));
    node.run(dir.clone()).await?;
    let docs = node.docs.as_ref().context("docs")?;
    let doc = docs.create().await?;
    let author = docs.author_create().await?;
    let admin = if bundle_only { docs.author_create().await? } else { author };
    tokio::time::sleep(Duration::from_secs(2)).await;
    std::fs::write(dir.join("ids"), format!("{}\n{}", doc.id(), author))?;
    let setup = FsSetup {
        doc,
        blobs: node.blobs.clone().context("blobs")?,
        endpoint: node.endpoint.clone().context("endpoint")?,
        author,
        admin,
        path: dir.join("group.bin"),
        key: Zeroizing::new([7u8; 32]),
    };
    let (sender, _events) = mpsc::unbounded_channel();
    let transport = FsTransport::open(setup, sender).await?;
    if bundle_only {
        std::process::abort();
    }
    transport.create().await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    transport.send(b"right before the crash").await?;
    std::process::abort();
}

async fn crashed(bundle_only: bool) -> Result<(Node, TempDir, Doc, AuthorId)> {
    let dir = tempfile::tempdir()?;
    let mut child = std::process::Command::new(std::env::current_exe()?);
    child.args(["fs_group::transport_tests::crash_child", "--exact", "--nocapture"]).env("FS_CRASH_DIR", dir.path());
    if bundle_only {
        child.env("FS_CRASH_BUNDLE", "1");
    }
    assert!(!child.status()?.success(), "the child was supposed to crash");
    let ids = std::fs::read_to_string(dir.path().join("ids"))?;
    let (namespace, author) = ids.split_once('\n').context("ids")?;
    let mut node = Node::new(Identity::new("crash"));
    node.run(dir.path().to_path_buf()).await?;
    let doc = node.docs.as_ref().context("docs")?.open(namespace.parse()?).await?.context("doc")?;
    let author: AuthorId = author.parse()?;
    Ok((node, dir, doc, author))
}

#[tokio::test]
async fn a_message_published_right_before_a_crash_is_still_in_the_doc_and_readable() -> Result<()> {
    let (node, _dir, doc, author) = crashed(false).await?;
    let entry = doc.get_exact(author, message_key(author, 1), false).await?.context("a message published before the crash was lost")?;
    let blobs = node.blobs.clone().context("blobs")?;
    assert!(read_message(&blobs, &entry).await.is_some(), "the entry survived the crash but its content did not");
    Ok(())
}

#[tokio::test]
async fn a_key_bundle_published_right_before_a_crash_is_still_readable() -> Result<()> {
    let (node, _dir, doc, author) = crashed(true).await?;
    let entry = doc.get_exact(author, bundle_key(author), false).await?.context("the bundle published before the crash was lost")?;
    let blobs = node.blobs.clone().context("blobs")?;
    assert!(read_bundle(&blobs, &entry).await.is_some(), "the bundle entry survived the crash but its content did not");
    Ok(())
}

#[tokio::test]
async fn a_state_file_removed_while_running_stops_the_transport_instead_of_starting_over() -> Result<()> {
    let group = opened(&["admin"]).await?;
    let transport = group[0].transport()?;
    transport.create().await?;
    transport.send(b"first").await?;
    let author = group[0].author;
    let before = group[0].doc.get_exact(author, message_key(author, 1), false).await?.context("seq 1")?.content_hash();
    std::fs::remove_file(group[0].state_path())?;
    group[0].lock_dir(true)?;
    let failed = transport.send(b"unsaved").await;
    group[0].lock_dir(false)?;
    assert!(failed.is_err(), "a send succeeded although its state could not be saved");
    assert!(transport.halted().await.is_some(), "the transport kept running without a saved state");
    assert!(transport.is_welcomed().await, "the transport started over with a fresh group");
    assert!(transport.send(b"again").await.is_err(), "a stopped transport still sends");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = group[0].doc.get_exact(author, message_key(author, 1), false).await?.context("seq 1")?.content_hash();
    assert_eq!(before, after, "a published seq was replaced");
    Ok(())
}

#[tokio::test]
async fn a_cancelled_send_whose_save_fails_is_never_published() -> Result<()> {
    let mut group = opened(&["admin"]).await?;
    group[0].transport()?.create().await?;
    let author = group[0].author;
    group[0].lock_dir(true)?;
    let mut cancelled = false;
    for _ in 0..20 {
        if tokio::time::timeout(Duration::ZERO, group[0].transport()?.send(b"cancelled")).await.is_err() {
            cancelled = true;
            break;
        }
    }
    assert!(cancelled, "no send was ever cancelled while its save was running");
    tokio::time::sleep(Duration::from_secs(7)).await;
    let published = group[0].doc.get_exact(author, message_key(author, 1), false).await?.is_some();
    group[0].lock_dir(false)?;
    assert!(!published, "a message whose state was never saved was published");
    assert!(group[0].transport()?.halted().await.is_none(), "the transport stopped");
    let sent = group[0].transport()?.send(b"after").await?;
    assert_eq!(sent.seq, 1, "the unsaved seq was skipped");
    group[0].close().await;
    group[0].open().await?;
    Ok(())
}

#[tokio::test]
async fn two_live_copies_of_one_state_that_send_at_once_stop_one_of_them() -> Result<()> {
    let group = opened(&["admin"]).await?;
    group[0].transport()?.create().await?;
    let mut setup = group[0].setup()?;
    setup.path = group[0].dir.path().join("copy.bin");
    std::fs::copy(group[0].state_path(), &setup.path)?;
    let (sender, _events) = mpsc::unbounded_channel();
    let copy = FsTransport::open(setup, sender).await?;
    let first = group[0].transport()?;
    let (one, two) = tokio::join!(first.send(b"one"), copy.send(b"two"));
    let refused = one.is_err() || two.is_err();
    let stopped = first.halted().await.is_some() || copy.halted().await.is_some();
    copy.close().await;
    assert!(stopped, "two copies published the same seq and neither stopped");
    assert!(refused, "the send that found another copy's entry reported success");
    Ok(())
}

#[tokio::test]
async fn of_two_live_copies_on_two_replicas_one_stops_once_their_entries_meet() -> Result<()> {
    let mut group = peers(&["admin", "copy"]).await?;
    let admin = group[0].author;
    let secret = group[0].node.docs.as_ref().context("docs")?.author_export(admin).await?.context("export")?;
    group[1].node.docs.as_ref().context("docs")?.author_import(secret).await?;
    group[0].open().await?;
    group[0].transport()?.create().await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_exact(admin, message_key(admin, 0), false).await?.is_none()
        || group[1].doc.get_exact(admin, bundle_key(admin), false).await?.is_none()
    {
        assert!(tokio::time::Instant::now() < deadline, "never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let mut setup = group[1].setup()?;
    setup.author = admin;
    setup.path = group[1].dir.path().join("copy.bin");
    std::fs::copy(group[0].state_path(), &setup.path)?;
    let (sender, _events) = mpsc::unbounded_channel();
    let copy = FsTransport::open(setup, sender).await?;
    group[0].doc.leave().await?;
    group[1].doc.leave().await?;
    let first = group[0].transport()?;
    let (one, two) = tokio::join!(first.send(b"one"), copy.send(b"two"));
    assert_eq!(one?.seq, two?.seq);
    group[0].resync().await?;
    group[1].resync().await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while first.halted().await.is_none() && copy.halted().await.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "two copies on two replicas published one seq twice and neither stopped");
        group[0].resync().await?;
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    copy.close().await;
    Ok(())
}

#[tokio::test]
async fn a_key_bundle_whose_content_was_never_stored_is_published_again_on_open() -> Result<()> {
    let mut group = peers(&["x", "y"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let author = group[0].author;
    let secret = group[0].node.docs.as_ref().context("docs")?.author_export(author).await?.context("author")?;
    group[1].node.docs.as_ref().context("docs")?.author_import(secret).await?;
    group[0].open().await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_exact(author, bundle_key(author), false).await?.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "the bundle entry never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    group[0].close().await;
    std::fs::copy(group[0].state_path(), group[1].state_path())?;
    let first = group.remove(0);
    first.node.shutdown().await?;
    group[0].doc.set_download_policy(DownloadPolicy::default()).await?;
    group[0].author = author;
    group[0].open().await?;
    let blobs = group[0].node.blobs.clone().context("blobs")?;
    let entry = group[0].doc.get_exact(author, bundle_key(author), false).await?.context("entry")?;
    assert!(read_bundle(&blobs, &entry).await.is_some(), "the own key bundle stayed unreadable, so nobody can add this member");
    Ok(())
}

#[tokio::test]
async fn a_flood_of_junk_entries_does_not_keep_the_admins_messages_from_being_fetched() -> Result<()> {
    let mut group = peers(&["admin", "bob"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_sync_peers().await?.unwrap_or_default().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no sync peer recorded");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    for peer in &mut group {
        peer.open().await?;
    }
    let admin = group[0].author;
    let docs = group[0].node.docs.clone().context("docs")?;
    let junk = loop {
        let candidate = docs.author_create().await?;
        if candidate.to_string() < admin.to_string() {
            break candidate;
        }
    };
    let doc = group[0].doc.clone();
    let flood = tokio::spawn(async move {
        let mut seq = 0u64;
        loop {
            for _ in 0..2 {
                let hash = iroh_blobs::Hash::new(format!("junk {seq}").as_bytes());
                let _ = doc.set_hash(junk, message_key(junk, seq), hash, 100).await;
                seq += 1;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
    group[0].transport()?.create().await?;
    admit(&group, group[1].author).await?;
    let start = tokio::time::Instant::now();
    let mut welcomed = false;
    while start.elapsed() < Duration::from_secs(40) {
        group[1].resync().await?;
        if group[1].transport()?.is_welcomed().await {
            welcomed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    flood.abort();
    assert!(welcomed, "another doc writer's junk kept the admin's welcome from being fetched");
    Ok(())
}

#[tokio::test]
async fn data_whose_first_download_failed_is_fetched_once_it_can_be() -> Result<()> {
    let mut group = peers(&["admin", "bob"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_sync_peers().await?.unwrap_or_default().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no sync peer recorded");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    group[1].open().await?;
    let writer = group[0].node.docs.as_ref().context("docs")?.author_create().await?;
    let data = b"stored only later".to_vec();
    let hash = iroh_blobs::Hash::new(&data);
    group[0].doc.set_hash(writer, message_key(writer, 0), hash, data.len() as u64).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_exact(writer, message_key(writer, 0), false).await?.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "the entry never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    tokio::time::sleep(Duration::from_secs(8)).await;
    group[0].node.blobs.as_ref().context("blobs")?.blobs().add_bytes(data).await?;
    let blobs = group[1].node.blobs.clone().context("blobs")?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while !matches!(blobs.blobs().status(hash).await?, iroh_blobs::api::proto::BlobStatus::Complete { .. }) {
        assert!(tokio::time::Instant::now() < deadline, "data whose first download failed was never fetched again");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Ok(())
}

#[tokio::test]
async fn junk_seen_long_before_the_welcome_does_not_keep_it_from_being_fetched() -> Result<()> {
    let mut group = peers(&["admin", "bob"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_sync_peers().await?.unwrap_or_default().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no sync peer recorded");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let docs = group[0].node.docs.clone().context("docs")?;
    let mut count = 0usize;
    for writer in 0..200 {
        let junk = docs.author_create().await?;
        for seq in 0..3u64 {
            let hash = iroh_blobs::Hash::new(format!("junk {writer} {seq}").as_bytes());
            group[0].doc.set_hash(junk, message_key(junk, seq), hash, 100).await?;
            count += 1;
        }
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    loop {
        let entries = group[1].doc.get_many(iroh_docs::store::Query::key_prefix("fsm/")).await?;
        if n0_future::StreamExt::count(entries).await >= count {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the junk never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    for peer in &mut group {
        peer.open().await?;
    }
    tokio::time::sleep(Duration::from_secs(6)).await;
    group[0].transport()?.create().await?;
    admit(&group, group[1].author).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    let mut round = 0;
    while !group[1].transport()?.is_welcomed().await {
        assert!(tokio::time::Instant::now() < deadline, "junk seen before the welcome kept it from being fetched");
        round += 1;
        if round % 10 == 0 {
            group[1].resync().await?;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
}

#[tokio::test]
async fn an_entry_that_understates_its_size_is_not_downloaded_whole() -> Result<()> {
    let mut group = peers(&["admin", "bob"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_sync_peers().await?.unwrap_or_default().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no sync peer recorded");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    group[1].open().await?;
    let hash = group[0].node.blobs.as_ref().context("blobs")?.blobs().add_bytes(vec![0x5au8; 8 << 20]).await?.hash;
    let writer = group[0].node.docs.as_ref().context("docs")?.author_create().await?;
    group[0].doc.set_hash(writer, message_key(writer, 0), hash, 100).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_exact(writer, message_key(writer, 0), false).await?.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "the entry never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    tokio::time::sleep(Duration::from_secs(20)).await;
    let status = group[1].node.blobs.as_ref().context("blobs")?.blobs().status(hash).await?;
    assert!(!matches!(status, iroh_blobs::api::proto::BlobStatus::Complete { .. }), "an entry claiming 100 bytes made the fetcher download 8 MiB");
    Ok(())
}

#[tokio::test]
async fn a_state_opened_through_a_symlink_keeps_its_lease_after_the_first_save() -> Result<()> {
    let mut group = opened(&["admin"]).await?;
    group[0].close().await;
    let link = group[0].dir.path().join("alias.bin");
    std::os::unix::fs::symlink(group[0].state_path(), &link)?;
    let mut first = group[0].setup()?;
    first.path = link.clone();
    let (sender, _first_events) = mpsc::unbounded_channel();
    let first = FsTransport::open(first, sender).await?;
    first.create().await?;
    assert!(std::fs::symlink_metadata(&link)?.file_type().is_symlink(), "a save replaced the symlink with a file of its own");
    let mut second = group[0].setup()?;
    second.path = link;
    let (sender, _second_events) = mpsc::unbounded_channel();
    let second = FsTransport::open(second, sender).await;
    let opened_twice = second.is_ok();
    first.close().await;
    if let Ok(second) = second {
        second.close().await;
    }
    assert!(!opened_twice, "a second transport opened the same state file while the first ran");
    Ok(())
}

#[tokio::test]
async fn an_older_own_entry_with_other_content_stops_the_transport_after_a_restart() -> Result<()> {
    let mut group = opened(&["admin"]).await?;
    let admin = group[0].author;
    group[0].transport()?.create().await?;
    group[0].transport()?.send(b"one").await?;
    group[0].transport()?.send(b"two").await?;
    group[0].close().await;
    group[0].open().await?;
    assert!(group[0].transport()?.halted().await.is_none(), "an honest restart stopped the transport");
    group[0].doc.set_bytes(admin, message_key(admin, 1), b"other content".to_vec()).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[0].transport()?.halted().await.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "an own entry under an older published seq with other content did not stop the transport");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}

#[tokio::test]
async fn messages_acknowledged_together_stay_acknowledged() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    group[0].transport()?.send(b"one").await?;
    group[0].transport()?.send(b"two").await?;
    assert!(group[1].wait_for("one", WAIT).await);
    assert!(group[1].wait_for("two", WAIT).await);
    group[1].ack_all().await?;
    group[1].close().await;
    group[1].texts.clear();
    group[1].open().await?;
    assert!(!group[1].wait_for("one", 3).await, "a message acknowledged by a later tag came back");
    assert_eq!(group[1].count("two"), 0, "the acknowledged message came back");
    Ok(())
}

#[tokio::test]
async fn data_missing_at_an_offline_peer_does_not_hold_up_the_outbox() -> Result<()> {
    let mut group = peers(&["admin", "bob"]).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[0].doc.get_sync_peers().await?.unwrap_or_default().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no sync peer recorded");
        group[0].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    group[0].open().await?;
    group[0].transport()?.create().await?;
    let bob = group.pop().context("bob")?;
    bob.node.shutdown().await?;
    let junk = group[0].node.docs.as_ref().context("docs")?.author_create().await?;
    for seq in 0..40u64 {
        let hash = iroh_blobs::Hash::new(format!("never stored {seq}").as_bytes());
        group[0].doc.set_hash(junk, message_key(junk, seq), hash, 100).await?;
    }
    tokio::time::sleep(Duration::from_secs(6)).await;
    let staged = group[0].transport()?.stage_without_publishing(b"staged").await?;
    let start = tokio::time::Instant::now();
    let admin = group[0].author;
    while group[0].doc.get_exact(admin, message_key(admin, staged.seq), false).await?.is_none() {
        assert!(start.elapsed() < Duration::from_secs(11), "the outbox waited for the fetch loop");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

#[tokio::test]
async fn entries_under_a_malformed_key_are_not_fetched() -> Result<()> {
    let group = opened(&["admin", "bob"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let liar = group[0].node.docs.as_ref().context("docs")?.author_create().await?;
    let tag = group[0].node.blobs.as_ref().context("blobs")?.blobs().add_bytes(vec![9u8; 1 << 20]).await?;
    group[0].doc.set_hash(liar, "fsm/garbage-key", tag.hash, 100).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_exact(liar, "fsm/garbage-key", false).await?.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "the entry never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    tokio::time::sleep(Duration::from_secs(12)).await;
    let status = group[1].node.blobs.as_ref().context("blobs")?.blobs().status(tag.hash).await?;
    assert!(!matches!(status, iroh_blobs::api::proto::BlobStatus::Complete { .. }), "the blob of a malformed entry was downloaded");
    Ok(())
}

#[test]
fn a_saved_state_leaves_queued_messages_out() -> Result<()> {
    let admin = MemberId([1u8; 32]);
    let bob = MemberId([2u8; 32]);
    let mut alice = FsGroup::new(admin, admin)?;
    let mut member = FsGroup::new(bob, admin)?;
    let create = alice.create()?;
    alice.register_bundle(bob, member.bundle().clone())?;
    let add = alice.add(bob)?;
    member.receive(&create)?;
    member.receive(&add)?;
    anyhow::ensure!(member.is_welcomed(), "bob was not welcomed");
    let skipped = alice.send(b"first")?;
    let big = vec![7u8; 200 << 10];
    let mut later = Vec::new();
    for _ in 0..5 {
        later.push(alice.send(&big)?);
    }
    for message in &later {
        member.receive(message)?;
    }
    assert!(member.to_bytes()?.len() > 5 * (200 << 10), "the later messages were not queued behind the skipped one");
    assert!(member.backup()?.len() < 64 << 10, "the saved state carries the queue");
    let received = member.receive(&skipped)?;
    assert!(!received.events.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_state_file_leaves_messages_queued_behind_a_gap_out() -> Result<()> {
    let (node, dir, doc, blobs) = solo().await?;
    let docs = node.docs.as_ref().context("docs")?;
    let admin = docs.author_create().await?;
    let bob = docs.author_create().await?;
    let path = dir.path().join("bob.bin");
    let setup = FsSetup {
        doc: doc.clone(),
        blobs: blobs.clone(),
        endpoint: node.endpoint.clone().context("endpoint")?,
        author: bob,
        admin,
        path: path.clone(),
        key: Zeroizing::new([7u8; 32]),
    };
    let (sender, _events) = mpsc::unbounded_channel();
    let transport = FsTransport::open(setup, sender).await?;
    let publish = |message: super::FsMessage| {
        let doc = doc.clone();
        async move { doc.set_bytes(admin, message_key(admin, message.seq), postcard::to_allocvec(&message)?).await }
    };
    let entry = doc.get_exact(bob, bundle_key(bob), false).await?.context("bob's bundle")?;
    let (_, bundle) = read_bundle(&blobs, &entry).await.context("readable bundle")?;
    let mut group = FsGroup::new(member_of(admin), member_of(admin))?;
    publish(group.create()?).await?;
    group.register_bundle(member_of(bob), bundle)?;
    publish(group.add(member_of(bob))?).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while !transport.is_welcomed().await && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(transport.is_welcomed().await, "bob was not welcomed");
    let _skipped = group.send(b"never published")?;
    let big = vec![7u8; 200 << 10];
    for _ in 0..5 {
        publish(group.send(&big)?).await?;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    let size = std::fs::metadata(&path)?.len();
    assert!(size < 64 << 10, "the state file carries the queued messages: {size} bytes");
    Ok(())
}

#[tokio::test]
async fn a_state_whose_own_bundle_was_replaced_or_whose_file_is_gone_is_refused() -> Result<()> {
    let mut group = opened(&["admin"]).await?;
    group[0].transport()?.create().await?;
    group[0].close().await;
    let author = group[0].author;
    let first = group[0].state_path();
    let second = group[0].dir.path().join("second.bin");
    group[0].doc.del(author, bundle_key(author)).await?;
    std::fs::rename(&first, &second)?;
    assert!(group[0].open().await.is_err(), "a lost state was accepted although the doc holds this member's messages");
    let mut stranger = opened(&["admin"]).await?;
    let author = stranger[0].author;
    stranger[0].close().await;
    let foreign = postcard::to_allocvec(FsGroup::new(member_of(author), member_of(author))?.bundle())?;
    stranger[0].doc.set_bytes(author, bundle_key(author), foreign).await?;
    assert!(stranger[0].open().await.is_err(), "a state whose bundle was replaced in the doc was accepted");
    Ok(())
}

async fn welcomed_while_entries_copy_the_welcomes_hash() -> Result<bool> {
    let mut group = opened(&["admin", "bob"]).await?;
    group[0].transport()?.create().await?;
    let bob = group[1].author;
    let admin = group[0].author;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[0].doc.get_exact(bob, bundle_key(bob), false).await?.is_none() && tokio::time::Instant::now() < deadline {
        group[0].resync().await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    group[1].close().await;
    group[1].doc.leave().await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    admit(&group, bob).await?;
    let entries = group[0].doc.get_many(iroh_docs::store::Query::author(admin).key_prefix("fsm/")).await?;
    let entries: Vec<_> = n0_future::StreamExt::collect::<Vec<_>>(entries).await;
    let add = entries.into_iter().filter_map(|e| e.ok()).max_by_key(|e| e.key().to_vec()).context("no add")?;
    let docs = group[0].node.docs.clone().context("docs")?;
    let mut liars = Vec::new();
    while liars.len() < 2 {
        let a = docs.author_create().await?;
        if a.as_bytes() > admin.as_bytes() {
            liars.push(a);
        }
    }
    group[0].doc.set_hash(liars[0], message_key(liars[0], 0), add.content_hash(), add.content_len()).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    group[1].resync().await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_exact(admin, add.key(), false).await?.is_none() || group[1].doc.get_exact(liars[0], message_key(liars[0], 0), false).await?.is_none() {
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "entries never synced");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    group[1].doc.set_download_policy(DownloadPolicy::default()).await?;
    group[1].open().await?;
    group[0].doc.set_hash(liars[1], message_key(liars[1], 0), add.content_hash(), add.content_len()).await?;
    group[1].resync().await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    while tokio::time::Instant::now() < deadline {
        if group[1].transport()?.is_welcomed().await {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(false)
}

#[tokio::test]
async fn an_entry_copying_the_welcomes_hash_does_not_keep_it_from_being_delivered() -> Result<()> {
    assert!(welcomed_while_entries_copy_the_welcomes_hash().await?, "an entry copying the welcome's hash kept bob from being welcomed");
    Ok(())
}

async fn bob_fetching_only_through_the_transport() -> Result<Vec<Peer>> {
    let mut group = peers(&["admin", "bob"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_sync_peers().await?.unwrap_or_default().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no sync peer recorded");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    group[1].open().await?;
    Ok(group)
}

async fn wait_for_entry(group: &[Peer], writer: AuthorId) -> Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_exact(writer, message_key(writer, 0), false).await?.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "the entry never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
}

async fn wait_until_complete(group: &[Peer], hash: iroh_blobs::Hash, what: &str) -> Result<()> {
    let blobs = group[1].node.blobs.clone().context("blobs")?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    loop {
        let status = blobs.blobs().status(hash).await?;
        if matches!(status, iroh_blobs::api::proto::BlobStatus::Complete { .. }) {
            return Ok(());
        }
        assert!(tokio::time::Instant::now() < deadline, "{what}: last status {status:?}");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn an_honest_multi_chunk_entry_is_fetched_whole() -> Result<()> {
    let group = bob_fetching_only_through_the_transport().await?;
    let data: Vec<u8> = (0..(700u32 << 10)).map(|i| (i % 251) as u8).collect();
    let hash = group[0].node.blobs.as_ref().context("blobs")?.blobs().add_bytes(data.clone()).await?.hash;
    let writer = group[0].node.docs.as_ref().context("docs")?.author_create().await?;
    group[0].doc.set_hash(writer, message_key(writer, 0), hash, data.len() as u64).await?;
    wait_for_entry(&group, writer).await?;
    wait_until_complete(&group, hash, "an honest 700 KiB entry was never fetched").await
}

#[tokio::test]
async fn an_honest_entry_sharing_its_hash_with_a_lying_one_is_fetched() -> Result<()> {
    let group = bob_fetching_only_through_the_transport().await?;
    let data: Vec<u8> = (0..(300u32 << 10)).map(|i| (i % 253) as u8).collect();
    let hash = group[0].node.blobs.as_ref().context("blobs")?.blobs().add_bytes(data.clone()).await?.hash;
    let docs = group[0].node.docs.clone().context("docs")?;
    let liar = docs.author_create().await?;
    group[0].doc.set_hash(liar, message_key(liar, 0), hash, 100).await?;
    wait_for_entry(&group, liar).await?;
    tokio::time::sleep(Duration::from_secs(12)).await;
    let writer = docs.author_create().await?;
    group[0].doc.set_hash(writer, message_key(writer, 0), hash, data.len() as u64).await?;
    wait_for_entry(&group, writer).await?;
    wait_until_complete(&group, hash, "an honest entry whose hash a liar used first was never fetched").await
}

async fn welcomed_when_the_welcome_is_completed_elsewhere(mode: u8) -> Result<bool> {
    let mut group = opened(&["admin", "bob"]).await?;
    group[0].transport()?.create().await?;
    let bob = group[1].author;
    let admin = group[0].author;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[0].doc.get_exact(bob, bundle_key(bob), false).await?.is_none() && tokio::time::Instant::now() < deadline {
        group[0].resync().await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    group[1].close().await;
    group[1].doc.leave().await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    admit(&group, bob).await?;
    let entries = group[0].doc.get_many(iroh_docs::store::Query::author(admin).key_prefix("fsm/")).await?;
    let entries: Vec<_> = n0_future::StreamExt::collect::<Vec<_>>(entries).await;
    let add = entries.into_iter().filter_map(|e| e.ok()).max_by_key(|e| e.key().to_vec()).context("no add")?;
    let bytes = group[0].node.blobs.as_ref().context("blobs")?.blobs().get_bytes(add.content_hash()).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    group[1].resync().await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_exact(admin, add.key(), false).await?.is_none() {
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "entries never synced");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    group[1].doc.set_download_policy(DownloadPolicy::default()).await?;
    group[1].open().await?;
    if mode == 1 {
        group[1].node.blobs.as_ref().context("blobs")?.blobs().add_bytes(bytes.clone()).await?;
    } else if mode == 2 {
        let docs0 = group[0].node.docs.clone().context("docs")?;
        let other = docs0.create().await?;
        let writer = docs0.author_create().await?;
        other.set_bytes(writer, b"junk/0".to_vec(), bytes.clone()).await?;
        let ticket = other.share(ShareMode::Read, AddrInfoOptions::RelayAndAddresses).await?;
        let _copy = tokio::time::timeout(Duration::from_secs(WAIT), group[1].node.docs.as_ref().context("docs")?.import(ticket)).await??;
        let blobs = group[1].node.blobs.clone().context("blobs")?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
        while !blobs.blobs().has(add.content_hash()).await? {
            anyhow::ensure!(tokio::time::Instant::now() < deadline, "other doc never synced");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    group[1].resync().await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    while tokio::time::Instant::now() < deadline {
        if group[1].transport()?.is_welcomed().await {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(false)
}

#[tokio::test]
async fn a_welcome_whose_content_arrived_through_another_doc_is_delivered() -> Result<()> {
    assert!(welcomed_when_the_welcome_is_completed_elsewhere(2).await?, "a welcome completed through another doc was never delivered");
    Ok(())
}

#[tokio::test]
async fn a_welcome_whose_content_was_imported_locally_is_delivered() -> Result<()> {
    assert!(welcomed_when_the_welcome_is_completed_elsewhere(1).await?, "a welcome completed by a local import was never delivered");
    Ok(())
}

async fn delivered_while_a_member_copies_another_members_hash() -> Result<bool> {
    let mut group = admitted(&["admin", "bob", "carol", "mallory"]).await?;
    group[2].transport()?.send(b"warm").await?;
    anyhow::ensure!(group[1].wait_for("warm", WAIT).await, "warm-up never arrived");
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    group[1].close().await;
    let victim = group[2].author;
    let mut last = None;
    for i in 0..9 {
        last = Some(group[2].transport()?.send(format!("v{i}").as_bytes()).await?);
    }
    let seq = last.context("no send")?.seq;
    let entry = group[2].doc.get_exact(victim, message_key(victim, seq), false).await?.context("own entry")?;
    let mallory = group[3].author;
    group[3].doc.set_hash(mallory, message_key(mallory, 1000), entry.content_hash(), entry.content_len()).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    loop {
        let have_victim = group[1].doc.get_exact(victim, message_key(victim, seq), false).await?.is_some();
        let have_copy = group[1].doc.get_exact(mallory, message_key(mallory, 1000), false).await?.is_some();
        if have_victim && have_copy {
            break;
        }
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "entries never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    group[1].open().await?;
    let ok = group[1].wait_for("v8", 45).await;
    group[2].transport()?.send(b"v9").await?;
    let later = group[1].wait_for("v9", 30).await;
    Ok(ok && later)
}

#[tokio::test]
async fn a_member_copying_another_members_hash_does_not_stall_its_stream() -> Result<()> {
    assert!(delivered_while_a_member_copies_another_members_hash().await?, "a member copying another member's hash stalled that member's stream at bob");
    Ok(())
}

#[tokio::test]
async fn the_doc_watcher_delivers_every_entry_parked_on_one_hash() -> Result<()> {
    let group = peers(&["x", "y"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let docs = group[0].node.docs.clone().context("docs")?;
    let mut writers = Vec::new();
    for _ in 0..4 {
        writers.push(docs.author_create().await?);
    }
    for writer in &writers[..3] {
        group[0].doc.set_bytes(*writer, format!("w/{writer}").into_bytes(), b"same content".to_vec()).await?;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    loop {
        let entries = group[1].doc.get_many(iroh_docs::store::Query::key_prefix("w/")).await?;
        if n0_future::StreamExt::count(entries).await >= 3 {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the entries never synced");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let (sender, mut delivered) = mpsc::unbounded_channel();
    let blobs = group[1].node.blobs.clone().context("blobs")?;
    let _watch = crate::sealed_doc::watch_available_with(group[1].doc.clone(), blobs, "test", "w/", crate::sealed_doc::Scan::All, move |entry| {
        let _ = sender.send(entry.author());
        async {}
    })
    .await?;
    group[1].doc.set_download_policy(DownloadPolicy::default()).await?;
    group[0].doc.set_bytes(writers[3], format!("w/{}", writers[3]).into_bytes(), b"same content".to_vec()).await?;
    let mut seen = std::collections::HashSet::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while seen.len() < writers.len() {
        assert!(tokio::time::Instant::now() < deadline, "only {} of {} entries sharing one hash were delivered", seen.len(), writers.len());
        group[1].resync().await?;
        if let Ok(Some(author)) = tokio::time::timeout(Duration::from_millis(500), delivered.recv()).await {
            seen.insert(author);
        }
    }
    Ok(())
}

#[tokio::test]
async fn reopening_does_not_save_the_state_again_for_every_message_already_read() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    for i in 0..60 {
        group[0].transport()?.send(format!("m{i}").as_bytes()).await?;
    }
    assert!(group[1].wait_for("m59", WAIT).await, "bob never read the messages");
    group[1].ack_all().await?;
    group[1].close().await;
    group[1].open().await?;
    let before = group[1].transport()?.saves().await;
    tokio::time::sleep(Duration::from_secs(8)).await;
    let saves = group[1].transport()?.saves().await - before;
    assert!(saves < 10, "reopening saved the state {saves} times for 60 messages already read");
    Ok(())
}

#[tokio::test]
async fn members_keep_reading_each_other_after_an_admin_key_update() -> Result<()> {
    let mut group = admitted(&["admin", "bob", "carol"]).await?;
    group[0].transport()?.update().await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    group[1].transport()?.send(b"bob after the update").await?;
    group[0].transport()?.send(b"admin after the update").await?;
    assert!(group[0].wait_for("bob after the update", WAIT).await, "the admin never read bob after the update");
    assert!(group[2].wait_for("bob after the update", WAIT).await, "carol never read bob after the update");
    assert!(group[2].wait_for("admin after the update", WAIT).await, "carol never read the admin after the update");
    Ok(())
}

async fn own_bundle(peer: &Peer) -> Result<p2panda_encryption::key_bundle::LongTermKeyBundle> {
    let blobs = peer.node.blobs.clone().context("blobs")?;
    let entry = peer.doc.get_exact(peer.author, bundle_key(peer.author), false).await?.context("no own bundle in the doc")?;
    Ok(read_bundle(&blobs, &entry).await.context("own bundle unreadable")?.1)
}

#[tokio::test]
async fn a_renewed_key_bundle_is_published_registered_by_the_admin_and_survives_reopening() -> Result<()> {
    use p2panda_encryption::key_bundle::{Lifetime, LongTermKeyBundle, PreKey};
    use p2panda_encryption::traits::KeyBundle;
    let mut group = admitted(&["admin", "bob"]).await?;
    let bob = group[1].author;
    let renewed = group[1].transport()?.renew_now().await?;
    assert_eq!(own_bundle(&group[1]).await?, renewed, "the renewed bundle is not in the doc");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[0].transport()?.registered_bundle(bob).await.as_ref() != Some(&renewed) {
        assert!(tokio::time::Instant::now() < deadline, "the admin never registered the renewed bundle");
        group[0].resync().await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    group[1].close().await;
    group[1].open().await?;
    assert!(group[1].transport()?.halted().await.is_none(), "reopening with the renewed bundle stopped the transport");
    group[1].transport()?.renew_without_publishing().await?;
    assert_eq!(own_bundle(&group[1]).await?, renewed, "a renewal that was only saved is already in the doc");
    group[1].close().await;
    group[1].open().await?;
    assert!(group[1].transport()?.halted().await.is_none(), "an older own bundle in the doc stopped the transport");
    let republished = own_bundle(&group[1]).await?;
    assert_ne!(republished, renewed, "opening did not publish the saved renewal");
    assert!(republished.lifetime().not_after() >= renewed.lifetime().not_after());
    group[0].transport()?.send(b"after the renewals").await?;
    assert!(group[1].wait_for("after the renewals", WAIT).await, "bob stopped reading after renewing");
    let lifetime = Lifetime::from_range(republished.lifetime().not_before() + 1, republished.lifetime().not_after());
    let newer = LongTermKeyBundle::new(*republished.identity_key(), PreKey::new(*republished.signed_prekey(), lifetime), *republished.prekey_signature());
    newer.verify()?;
    group[1].doc.set_bytes(bob, bundle_key(bob), postcard::to_allocvec(&newer)?).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].transport()?.halted().await.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "an own bundle of another copy with the same expiry did not stop the transport");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let admin = group[0].author;
    let foreign = FsGroup::new(MemberId([9; 32]), MemberId([9; 32]))?;
    group[0].doc.set_bytes(admin, bundle_key(admin), postcard::to_allocvec(foreign.bundle())?).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[0].transport()?.halted().await.is_none() {
        assert!(tokio::time::Instant::now() < deadline, "a foreign own bundle did not stop the transport");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}

#[tokio::test]
async fn reopening_reads_no_message_that_was_already_delivered() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    for i in 0..30 {
        group[0].transport()?.send(format!("m{i}").as_bytes()).await?;
    }
    assert!(group[1].wait_for("m29", WAIT).await, "bob never read the messages");
    group[1].ack_all().await?;
    group[1].close().await;
    group[1].open().await?;
    tokio::time::sleep(Duration::from_secs(8)).await;
    let reads = group[1].transport()?.reads();
    assert_eq!(reads, 0, "reopening read {reads} message blobs that were already delivered");
    group[0].transport()?.send(b"new one").await?;
    assert!(group[1].wait_for("new one", WAIT).await, "bob did not read a new message after reopening");
    assert!(group[1].transport()?.reads() >= 1);
    Ok(())
}

async fn wait_halted(transport: &FsTransport) -> Result<bool> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while transport.halted().await.is_none() {
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(true)
}

#[tokio::test]
async fn a_halted_transport_refuses_create_even_once_welcomed() -> Result<()> {
    let group = opened(&["admin"]).await?;
    let transport = group[0].transport()?;
    transport.create().await?;
    transport.create().await?;
    let author = group[0].author;
    group[0].doc.set_bytes(author, message_key(author, 5), b"from another copy".to_vec()).await?;
    assert!(wait_halted(transport).await?, "a foreign own entry did not stop the transport");
    assert!(transport.create().await.is_err(), "a stopped transport accepted create");
    Ok(())
}

#[tokio::test]
async fn a_send_cancelled_during_its_save_is_handed_out_and_published_by_the_next_tick() -> Result<()> {
    let mut group = opened(&["admin"]).await?;
    group[0].transport()?.create().await?;
    let author = group[0].author;
    let mut cancelled = None;
    for i in 0..20u64 {
        let text = format!("try-{i}");
        let next = max_seq(&group[0].doc, author).await? + 1;
        if tokio::time::timeout(Duration::ZERO, group[0].transport()?.send(text.as_bytes())).await.is_ok() {
            continue;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while group[0].doc.get_exact(author, message_key(author, next), false).await?.is_none() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if group[0].doc.get_exact(author, message_key(author, next), false).await?.is_some() {
            cancelled = Some((next, text));
            break;
        }
    }
    let (seq, text) = cancelled.context("no send was ever cancelled while its save was running")?;
    assert!(group[0].wait_for(&text, 20).await, "the echo of a send whose save was cancelled was never handed out");
    assert!(group[0].doc.get_exact(author, message_key(author, seq), false).await?.is_some(), "the cancelled send was never published");
    assert!(group[0].transport()?.halted().await.is_none());
    Ok(())
}

#[tokio::test]
async fn an_own_bundle_completed_after_the_watcher_parked_it_still_stops_the_transport() -> Result<()> {
    let group = opened(&["admin"]).await?;
    let author = group[0].author;
    super::TEST_LIFETIME.with(|lifetime| lifetime.set(Some(60 * 60 * 24)));
    let foreign = FsGroup::new(member_of(author), member_of(author)).map(|group| group.bundle().clone());
    super::TEST_LIFETIME.with(|lifetime| lifetime.set(None));
    let foreign = postcard::to_allocvec(&foreign?)?;
    let hash = iroh_blobs::Hash::new(&foreign);
    group[0].doc.set_hash(author, bundle_key(author), hash, foreign.len() as u64).await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(group[0].transport()?.halted().await.is_none(), "an own bundle entry without content stopped the transport");
    group[0].node.blobs.as_ref().context("blobs")?.blobs().add_bytes(foreign).await?;
    assert!(wait_halted(group[0].transport()?).await?, "a different own bundle completed locally went unnoticed");
    Ok(())
}

#[tokio::test]
async fn the_tick_renews_and_publishes_a_bundle_that_expires_soon() -> Result<()> {
    use p2panda_encryption::traits::KeyBundle;
    super::TEST_LIFETIME.with(|lifetime| lifetime.set(Some(60 * 60 * 24)));
    let group = opened(&["admin"]).await?;
    let first = own_bundle(&group[0]).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let renewed = loop {
        let current = own_bundle(&group[0]).await?;
        if current != first {
            break current;
        }
        assert!(tokio::time::Instant::now() < deadline, "a bundle expiring within the renewal window was never renewed");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    super::TEST_LIFETIME.with(|lifetime| lifetime.set(None));
    assert_eq!(renewed.identity_key(), first.identity_key());
    assert!(renewed.lifetime().not_after() > first.lifetime().not_after(), "the renewed bundle does not expire later");
    assert!(group[0].transport()?.halted().await.is_none(), "renewing on the tick stopped the transport");
    Ok(())
}

#[tokio::test]
async fn an_older_own_bundle_seen_while_running_is_replaced_instead_of_stopping_the_transport() -> Result<()> {
    let group = opened(&["admin"]).await?;
    let author = group[0].author;
    let old = own_bundle(&group[0]).await?;
    let renewed = group[0].transport()?.renew_now().await?;
    assert_eq!(own_bundle(&group[0]).await?, renewed);
    group[0].doc.set_bytes(author, bundle_key(author), postcard::to_allocvec(&old)?).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while own_bundle(&group[0]).await? != renewed {
        assert!(tokio::time::Instant::now() < deadline, "the current bundle was never published again over the older one");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(group[0].transport()?.halted().await.is_none(), "an older own bundle stopped the transport");
    Ok(())
}

#[tokio::test]
async fn a_refeed_reads_no_message_that_was_already_delivered() -> Result<()> {
    let mut group = admitted(&["admin", "bob"]).await?;
    for i in 0..30 {
        group[0].transport()?.send(format!("m{i}").as_bytes()).await?;
    }
    assert!(group[1].wait_for("m29", WAIT).await, "bob never read the messages");
    group[1].ack_all().await?;
    let before = group[1].transport()?.reads();
    group[1].lock_dir(true)?;
    group[0].transport()?.send(b"while-locked").await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].transport()?.reads() == before && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let read = group[1].transport()?.reads() > before;
    group[1].transport()?.saves().await;
    group[1].lock_dir(false)?;
    assert!(read, "bob never read the message sent while his state was locked");
    assert!(group[1].wait_for("while-locked", WAIT).await, "the message was lost after the failed save");
    let reads = group[1].transport()?.reads() - before;
    assert!(reads < 15, "the refeed after a failed save read {reads} message blobs, most of them already delivered");
    Ok(())
}

#[tokio::test]
async fn the_admin_ignores_a_renewed_bundle_of_a_removed_device() -> Result<()> {
    let group = admitted(&["admin", "bob", "carol"]).await?;
    let (bob, carol) = (group[1].author, group[2].author);
    group[0].transport()?.remove(bob).await?;
    let renewed_bob = group[1].transport()?.renew_now().await?;
    let blobs = group[0].node.blobs.clone().context("blobs")?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    let mut round = 0;
    loop {
        let entry = group[0].doc.get_exact(bob, bundle_key(bob), false).await?;
        let found = match entry {
            Some(entry) => read_bundle(&blobs, &entry).await.map(|(_, bundle)| bundle),
            None => None,
        };
        if found.as_ref() == Some(&renewed_bob) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the removed device's renewed bundle never reached the admin");
        round += 1;
        if round % 5 == 0 {
            group[0].resync().await?;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let renewed_carol = group[2].transport()?.renew_now().await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[0].transport()?.registered_bundle(carol).await.as_ref() != Some(&renewed_carol) {
        assert!(tokio::time::Instant::now() < deadline, "the admin never registered the current member's renewed bundle");
        round += 1;
        if round % 5 == 0 {
            group[0].resync().await?;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_ne!(group[0].transport()?.registered_bundle(bob).await, Some(renewed_bob), "the admin registered a removed device's bundle");
    Ok(())
}

async fn reads_settled(peer: &Peer, before: u64) -> Result<u64> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    let mut round = 0;
    while peer.transport()?.reads() == before {
        assert!(tokio::time::Instant::now() < deadline, "the admin never read the entry of a sender it does not know");
        round += 1;
        if round % 10 == 0 {
            peer.resync().await?;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let mut reads = peer.transport()?.reads();
    loop {
        tokio::time::sleep(Duration::from_secs(11)).await;
        let now = peer.transport()?.reads();
        if now == reads {
            return Ok(reads);
        }
        assert!(tokio::time::Instant::now() < deadline, "the admin kept reading entries");
        reads = now;
    }
}

#[tokio::test]
async fn an_add_hands_on_the_refeed_an_earlier_add_left_for_an_ignored_sender() -> Result<()> {
    let mut group = opened(&["admin", "bob", "carol"]).await?;
    group[0].transport()?.create().await?;
    let (bob, carol) = (group[1].author, group[2].author);
    let blobs = group[0].node.blobs.clone().context("blobs")?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    let mut round = 0u32;
    for member in [bob, carol] {
        loop {
            let readable = match group[0].doc.get_exact(member, bundle_key(member), false).await? {
                Some(entry) => read_bundle(&blobs, &entry).await.is_some(),
                None => false,
            };
            if readable {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "a member's bundle never reached the admin");
            round += 1;
            if round % 10 == 1 {
                group[0].resync().await?;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    group[1].close().await;
    group[2].close().await;
    let message = FsGroup::new(member_of(bob), member_of(bob))?.create()?;
    let before = group[0].transport()?.reads();
    group[1].doc.set_bytes(bob, message_key(bob, message.seq), postcard::to_allocvec(&message)?).await?;
    let ignored = reads_settled(&group[0], before).await?;
    group[0].transport()?.add(bob).await?;
    group[0].transport()?.add(carol).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while group[0].transport()?.reads() == ignored {
        assert!(tokio::time::Instant::now() < deadline, "the refeed the first add left was lost by the second add");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}

#[tokio::test]
async fn waiting_for_a_bundle_returns_once_it_arrives() -> Result<()> {
    let group = opened(&["admin"]).await?;
    let member = group[0].node.docs.as_ref().context("docs")?.author_create().await?;
    let bundle = postcard::to_allocvec(FsGroup::new(member_of(member), member_of(group[0].admin))?.bundle())?;
    let doc = group[0].doc.clone();
    let writer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        doc.set_bytes(member, bundle_key(member), bundle).await
    });
    let waited = group[0].transport()?.wait_for_bundle(member).await;
    writer.await??;
    assert!(waited.is_ok(), "waiting for a bundle that arrived five seconds later failed: {waited:?}");
    Ok(())
}

async fn plant_junk(group: &[Peer], writers: usize, per_writer: u64, below: Option<AuthorId>) -> Result<Vec<AuthorId>> {
    let docs = group[0].node.docs.clone().context("docs")?;
    let mut planted = Vec::new();
    while planted.len() < writers {
        let junk = docs.author_create().await?;
        if below.is_some_and(|below| junk.to_string() >= below.to_string()) {
            continue;
        }
        for seq in 0..per_writer {
            let hash = iroh_blobs::Hash::new(format!("junk {junk} {seq}").as_bytes());
            group[0].doc.set_hash(junk, message_key(junk, seq), hash, 100).await?;
        }
        planted.push(junk);
    }
    let total = writers * per_writer as usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    let mut round = 0;
    loop {
        let entries = group[1].doc.get_many(iroh_docs::store::Query::key_prefix("fsm/")).await?;
        let entries: Vec<_> = n0_future::StreamExt::collect(entries).await;
        let mut synced = 0;
        for entry in entries {
            if planted.contains(&entry?.author()) {
                synced += 1;
            }
        }
        if synced >= total {
            return Ok(planted);
        }
        assert!(tokio::time::Instant::now() < deadline, "the junk never synced");
        round += 1;
        if round % 10 == 0 {
            group[1].resync().await?;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn one_writers_backlog_of_junk_does_not_hold_back_another_writers_entry() -> Result<()> {
    let group = bob_fetching_only_through_the_transport().await?;
    let junk = plant_junk(&group, 1, 96, None).await?[0];
    let writer = loop {
        let candidate = group[0].node.docs.as_ref().context("docs")?.author_create().await?;
        if candidate.to_string() > junk.to_string() {
            break candidate;
        }
    };
    let data = b"an honest entry behind a backlog".to_vec();
    let hash = group[0].node.blobs.as_ref().context("blobs")?.blobs().add_bytes(data.clone()).await?.hash;
    group[0].doc.set_hash(writer, message_key(writer, 0), hash, data.len() as u64).await?;
    let blobs = group[1].node.blobs.clone().context("blobs")?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    let mut round = 0;
    while !matches!(blobs.blobs().status(hash).await?, iroh_blobs::api::proto::BlobStatus::Complete { .. }) {
        assert!(tokio::time::Instant::now() < deadline, "one writer's junk backlog kept another writer's entry from being fetched");
        round += 1;
        if round % 10 == 0 {
            group[1].resync().await?;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_members_message_is_fetched_before_junk_from_many_other_writers() -> Result<()> {
    let mut group = admitted(&["admin", "bob", "carol"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    plant_junk(&group, 96, 1, Some(group[2].author)).await?;
    group[2].transport()?.send(b"from carol behind the junk").await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(50);
    let mut round = 0;
    while !group[1].wait_for("from carol behind the junk", 1).await {
        assert!(tokio::time::Instant::now() < deadline, "junk from writers outside the group kept a member's message from being fetched");
        round += 1;
        if round % 10 == 0 {
            group[1].resync().await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn missing_data_is_fetched_from_the_peers_the_owner_named() -> Result<()> {
    let group = bob_fetching_only_through_the_transport().await?;
    let (holder, _holder_dir) = started("holder").await?;
    let data = b"held only by a named peer".to_vec();
    let hash = holder.blobs.as_ref().context("blobs")?.blobs().add_bytes(data.clone()).await?.hash;
    let writer = group[0].node.docs.as_ref().context("docs")?.author_create().await?;
    group[0].doc.set_hash(writer, message_key(writer, 0), hash, data.len() as u64).await?;
    wait_for_entry(&group, writer).await?;
    group[1].transport()?.set_peers(vec![holder.endpoint.as_ref().context("endpoint")?.id()]);
    wait_until_complete(&group, hash, "data held only by a named peer was never fetched").await
}

async fn max_seq(doc: &Doc, author: AuthorId) -> Result<u64> {
    let entries = doc.get_many(iroh_docs::store::Query::author(author).key_prefix(format!("fsm/{author}/"))).await?;
    let entries: Vec<_> = n0_future::StreamExt::collect(entries).await;
    let mut max = None;
    for entry in entries {
        let key = String::from_utf8(entry?.key().to_vec())?;
        max = max.max(key.rsplit('/').next().and_then(|seq| seq.parse::<u64>().ok()));
    }
    max.context("no entries of that author")
}

#[tokio::test]
async fn the_fetch_loop_skips_entries_the_welcome_counts_as_delivered() -> Result<()> {
    let mut group = peers(&["admin", "bob", "carol"]).await?;
    group[1].doc.set_download_policy(DownloadPolicy::NothingExcept(vec![])).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    while group[1].doc.get_sync_peers().await?.unwrap_or_default().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no sync peer recorded");
        group[1].resync().await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    for peer in &mut group {
        peer.open().await?;
    }
    group[0].transport()?.create().await?;
    admit(&group, group[2].author).await?;
    anyhow::ensure!(group[2].wait_welcomed().await?, "carol was never welcomed");
    group[1].close().await;
    for i in 0..40 {
        group[2].transport()?.send(format!("c{i}").as_bytes()).await?;
    }
    assert!(group[0].wait_for("c39", WAIT).await, "the admin never read carol");
    admit(&group, group[1].author).await?;
    let (admin, carol) = (group[0].author, group[2].author);
    let carol_before = max_seq(&group[0].doc, carol).await?;
    let admin_last = max_seq(&group[0].doc, admin).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(WAIT);
    let mut round = 0u32;
    while group[1].doc.get_exact(carol, message_key(carol, carol_before), false).await?.is_none()
        || group[1].doc.get_exact(admin, message_key(admin, admin_last), false).await?.is_none()
    {
        assert!(tokio::time::Instant::now() < deadline, "the entries never synced");
        round += 1;
        if round % 10 == 1 {
            group[1].resync().await?;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    group[1].open().await?;
    anyhow::ensure!(group[1].wait_welcomed().await?, "bob was never welcomed");
    for i in 0..4 {
        let text = format!("after-{i}");
        group[0].transport()?.send(text.as_bytes()).await?;
        assert!(group[1].wait_for(&text, WAIT).await, "bob never read {text}");
    }
    let blobs = group[1].node.blobs.clone().context("blobs")?;
    let mut fetched = 0;
    for seq in 0..=carol_before {
        let entry = group[1].doc.get_exact(carol, message_key(carol, seq), false).await?.context("carol's entry is gone")?;
        if matches!(blobs.blobs().status(entry.content_hash()).await?, iroh_blobs::api::proto::BlobStatus::Complete { .. }) {
            fetched += 1;
        }
    }
    let total = carol_before + 1;
    assert!(fetched * 2 < total, "the fetch loop fetched {fetched} of the {total} entries of carol the welcome counts as delivered");
    Ok(())
}
