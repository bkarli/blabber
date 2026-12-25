use super::*;
use std::time::Duration;

use anyhow::Context;

use iroh::{Endpoint, endpoint::presets, protocol::Router};
use iroh_blobs::{ALPN as BLOBS_ALPN, BlobsProtocol};
use iroh_docs::{ALPN as DOCS_ALPN, api::protocol::{AddrInfoOptions, ShareMode}, protocol::Docs};
use iroh_gossip::{Gossip, ALPN as GOSSIP_ALPN};
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(20);

struct Local {
    _dir: tempfile::TempDir,
    blobs: FsStore,
    docs: Docs,
    router: Router,
}

async fn local() -> Result<Local> {
    let dir = tempfile::tempdir()?;
    let endpoint = Endpoint::builder(presets::Minimal).bind().await?;
    let gossip = Gossip::builder().spawn(endpoint.clone());
    let blobs = FsStore::load(dir.path().join("blobs")).await?;
    let docs = Docs::memory().spawn(endpoint.clone(), blobs.clone().into(), gossip.clone()).await?;
    let router = Router::builder(endpoint)
        .accept(GOSSIP_ALPN, gossip)
        .accept(BLOBS_ALPN, BlobsProtocol::new(&blobs, None))
        .accept(DOCS_ALPN, docs.clone())
        .spawn();
    Ok(Local { _dir: dir, blobs, docs, router })
}

fn key(seed: u8) -> Arc<Zeroizing<[u8; 32]>> {
    Arc::new(Zeroizing::new([seed; 32]))
}

async fn sealed(node: &Local, context: Uuid) -> Result<(SealedDoc, AuthorId)> {
    let doc = node.docs.create().await?;
    let author = node.docs.author_create().await?;
    Ok((SealedDoc::new(doc, key(1), node.blobs.clone(), context), author))
}

async fn entry(doc: &Doc, author: AuthorId, doc_key: &str) -> Result<Entry> {
    doc.get_exact(author, doc_key.as_bytes().to_vec(), false).await?.context("no entry")
}

fn keys(entries: &[(Entry, Zeroizing<Vec<u8>>)]) -> Vec<String> {
    entries.iter().map(|(entry, _)| String::from_utf8_lossy(entry.key()).into_owned()).collect()
}

type Seen = (String, Option<Vec<u8>>);

fn recorder() -> (impl Fn(Entry, Change) -> std::future::Ready<()> + Send + Sync + 'static, mpsc::UnboundedReceiver<Seen>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let on_change = move |entry: Entry, change: Change| {
        let key = String::from_utf8_lossy(entry.key()).into_owned();
        let value = match change {
            Change::Put(plaintext) => Some(plaintext.to_vec()),
            Change::Deleted => None,
        };
        let _ = tx.send((key, value));
        std::future::ready(())
    };
    (on_change, rx)
}

async fn next(rx: &mut mpsc::UnboundedReceiver<Seen>) -> Seen {
    tokio::time::timeout(WAIT, rx.recv()).await.expect("nothing was delivered").expect("the watcher ended")
}

#[tokio::test]
async fn a_value_opens_only_under_its_own_doc_key_context_and_key() -> Result<()> {
    let node = local().await?;
    let context = Uuid::new_v4();
    let (doc, author) = sealed(&node, context).await?;
    doc.put(author, "p/a", b"hello").await?;

    let (found, plaintext) = doc.get_exact("p/a").await?.context("the value did not open")?;
    assert_eq!(plaintext.as_slice(), b"hello");
    assert_eq!(found.key(), b"p/a");
    assert!(doc.get_exact("p/missing").await?.is_none());

    let original = entry(doc.doc(), author, "p/a").await?;
    doc.doc().set_hash(author, "p/b", original.content_hash(), original.content_len()).await?;
    let copied = entry(doc.doc(), author, "p/b").await?;
    assert!(matches!(doc.try_open(&copied).await, Err(OpenError::Invalid)), "a value copied under another doc key must not open");
    assert!(doc.get_exact("p/b").await?.is_none());

    let other_context = SealedDoc::new(doc.doc().clone(), key(1), node.blobs.clone(), Uuid::new_v4());
    assert!(matches!(other_context.try_open(&original).await, Err(OpenError::Invalid)), "a value must not open under another context");

    let other_key = doc.rekeyed(key(2));
    assert!(matches!(other_key.try_open(&original).await, Err(OpenError::Invalid)));
    assert!(other_key.open(&original).await.is_none());
    assert!(other_key.get_exact("p/a").await?.is_none());
    assert_eq!(doc.open(&original).await.as_deref().map(Vec::as_slice), Some(b"hello".as_slice()));
    node.router.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_entry_whose_content_is_not_local_is_reported_as_not_synced() -> Result<()> {
    let node = local().await?;
    let (doc, author) = sealed(&node, Uuid::new_v4()).await?;
    let missing = Hash::new(b"content this node never stored");
    doc.doc().set_hash(author, "p/x", missing, 30).await?;
    let pending = entry(doc.doc(), author, "p/x").await?;
    assert!(matches!(doc.try_open(&pending).await, Err(OpenError::NotSynced)));
    assert!(doc.get_exact("p/x").await?.is_none());
    node.router.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn get_all_skips_tombstones_and_undecryptable_entries() -> Result<()> {
    let node = local().await?;
    let (doc, author) = sealed(&node, Uuid::new_v4()).await?;
    doc.put(author, "p/a", b"one").await?;
    doc.doc().set_bytes(author, "p/b", b"not a sealed value".to_vec()).await?;
    doc.put(author, "p/c", b"three").await?;
    doc.put(author, "p/d", b"gone").await?;
    doc.doc().del(author, "p/d").await?;
    doc.put(author, "q/e", b"other prefix").await?;

    let all = doc.get_all("p/").await?;
    assert_eq!(keys(&all), ["p/a", "p/c"]);
    assert_eq!(all.iter().map(|(_, plaintext)| plaintext.to_vec()).collect::<Vec<_>>(), [b"one".to_vec(), b"three".to_vec()]);
    node.router.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn scans_pick_the_latest_entry_only_the_owners_or_every_entry() -> Result<()> {
    let node = local().await?;
    let (doc, owner) = sealed(&node, Uuid::new_v4()).await?;
    let other = node.docs.author_create().await?;
    let owned = format!("member/{owner}");
    doc.put(owner, owned.clone(), b"by the owner").await?;
    doc.put(other, owned.clone(), b"shadow by another author").await?;
    doc.put(other, format!("member/{other}"), b"other's own").await?;

    let latest = doc.get_all_with("member/", Scan::LatestPerKey).await?;
    let shadowed = latest.iter().find(|(entry, _)| entry.key() == owned.as_bytes()).context("no entry under the owner's key")?;
    assert_eq!(shadowed.0.author(), other, "the newest entry per key wins, whoever signed it");
    assert_eq!(latest.len(), 2);

    let own = doc.get_all_with("member/", Scan::OwnKeys).await?;
    assert_eq!(own.len(), 2);
    for (entry, _) in &own {
        assert!(signed_by_key_owner(entry, "member/"));
    }
    let mine = own.iter().find(|(entry, _)| entry.key() == owned.as_bytes()).context("the owner's entry was hidden")?;
    assert_eq!(mine.1.as_slice(), b"by the owner");

    let every = doc.get_all_with("member/", Scan::All).await?;
    assert_eq!(every.len(), 3);
    node.router.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn the_watcher_delivers_existing_then_live_entries_and_reports_deletions() -> Result<()> {
    let node = local().await?;
    let (doc, author) = sealed(&node, Uuid::new_v4()).await?;
    doc.put(author, "p/old", b"before").await?;
    let (on_change, mut rx) = recorder();
    let _watch = AbortOnDropHandle::new(doc.watch("test", "p/", on_change).await?);

    assert_eq!(next(&mut rx).await, ("p/old".into(), Some(b"before".to_vec())));
    doc.put(author, "p/new", b"after").await?;
    assert_eq!(next(&mut rx).await, ("p/new".into(), Some(b"after".to_vec())));

    doc.put(author, "q/elsewhere", b"other prefix").await?;
    doc.doc().set_bytes(author, "p/bad", b"not a sealed value".to_vec()).await?;
    doc.doc().del(author, "p/new").await?;
    assert_eq!(next(&mut rx).await, ("p/new".into(), None), "only the deletion follows: another prefix and an undecryptable entry are dropped");
    doc.put(author, "p/last", b"end").await?;
    assert_eq!(next(&mut rx).await, ("p/last".into(), Some(b"end".to_vec())));
    assert!(rx.try_recv().is_err());
    node.router.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn watching_own_keys_ignores_an_entry_shadowing_the_owners_key() -> Result<()> {
    let node = local().await?;
    let (doc, owner) = sealed(&node, Uuid::new_v4()).await?;
    let other = node.docs.author_create().await?;
    let owned = format!("member/{owner}");
    doc.put(owner, owned.clone(), b"by the owner").await?;
    doc.put(other, owned.clone(), b"shadow by another author").await?;
    let (on_change, mut rx) = recorder();
    let _watch = AbortOnDropHandle::new(doc.watch_with("test", "member/", Scan::OwnKeys, on_change).await?);
    assert_eq!(next(&mut rx).await, (owned, Some(b"by the owner".to_vec())));
    doc.put(owner, "member/zzzz", b"end").await?;
    assert_eq!(next(&mut rx).await.0, "member/zzzz", "the shadowing entry was delivered too");
    node.router.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_entry_that_syncs_before_its_content_is_delivered_once_the_content_arrives() -> Result<()> {
    let a = local().await?;
    let b = local().await?;
    let context = Uuid::new_v4();
    let (writer, author) = sealed(&a, context).await?;
    let values: Vec<Vec<u8>> = (0..3u8).map(|i| vec![i; 256 * 1024]).collect();
    for (i, value) in values.iter().enumerate() {
        writer.put(author, format!("p/{i}"), value).await?;
    }
    let ticket = writer.doc().share(ShareMode::Read, AddrInfoOptions::Addresses).await?;

    let replica = b.docs.import_namespace(ticket.capability.clone()).await?;
    let reader = SealedDoc::new(replica.clone(), key(1), b.blobs.clone(), context);
    let (ready_tx, mut ready_rx) = mpsc::unbounded_channel();
    let statuses = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = statuses.clone();
    let _ready = AbortOnDropHandle::new(
        watch_doc(replica.clone(), "ready", move |event| {
            match event {
                LiveEvent::ContentReady { hash } => {
                    let _ = ready_tx.send(hash);
                }
                LiveEvent::InsertRemote { content_status, .. } => recorded.lock().unwrap().push(content_status),
                _ => {}
            }
            std::future::ready(())
        })
        .await?,
    );
    let (on_change, mut rx) = recorder();
    let _watch = AbortOnDropHandle::new(reader.watch("test", "p/", on_change).await?);
    replica.start_sync(ticket.nodes.clone()).await?;

    let mut delivered = Vec::new();
    for _ in 0..values.len() {
        delivered.push(next(&mut rx).await);
    }
    delivered.sort();
    let expected: Vec<Seen> = values.iter().enumerate().map(|(i, value)| (format!("p/{i}"), Some(value.clone()))).collect();
    assert_eq!(delivered, expected);
    assert!(tokio::time::timeout(WAIT, ready_rx.recv()).await?.is_some(), "the content arrived after its entry");
    assert!(
        statuses.lock().unwrap().iter().any(|status| matches!(status, iroh_docs::ContentStatus::Missing)),
        "no entry arrived before its content, so nothing was parked"
    );
    writer.put(author, "p/end", b"end").await?;
    assert_eq!(next(&mut rx).await.0, "p/end", "no entry was delivered twice");
    a.router.shutdown().await?;
    b.router.shutdown().await?;
    Ok(())
}
