//! wrapper around the docs protocol for our encryption

use uuid::Uuid;
use anyhow::Result;
use zeroize::Zeroizing;
use n0_future::{StreamExt, task::AbortOnDropHandle};
use iroh_docs::engine::LiveEvent;
use tokio::{sync::Mutex, task::JoinHandle};
use std::{collections::{HashMap, HashSet}, sync::Arc};
use iroh_blobs::{Hash, store::fs::FsStore};
use iroh_docs::{AuthorId, Entry, api::Doc, store::Query};

use crate::crypto;


pub enum OpenError {
    NotSynced,
    Invalid,
}

pub enum Change {
    Put(Zeroizing<Vec<u8>>),
    Deleted,
}

/// How to pick entries when reading a key prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scan {
    /// The newest entry per key, whoever signed it.
    LatestPerKey,
    /// Only entries whose key is `<prefix><signing author>`. For prefixes where
    /// each author writes only its own key (`member/`, `relay/`), so another
    /// writer of the doc can't shadow that key with a newer entry.
    OwnKeys,
    All,
}

/// True if `entry`'s key is `<prefix><the entry's signing author>`.
pub(crate) fn signed_by_key_owner(entry: &Entry, prefix: &str) -> bool {
    entry
        .key()
        .strip_prefix(prefix.as_bytes())
        .is_some_and(|claimed| claimed == entry.author().to_string().as_bytes())
}

/// Entries under `prefix` picked by `scan`, deletion markers excluded.
pub(crate) async fn scan_prefix(doc: &Doc, prefix: &str, scan: Scan) -> Result<Vec<Entry>> {
    let mut result = Vec::new();
    match scan {
        Scan::LatestPerKey => {
            let entries = doc.get_many(Query::single_latest_per_key().key_prefix(prefix)).await?;
            let mut entries = std::pin::pin!(entries);
            while let Some(entry) = entries.next().await {
                result.push(entry?);
            }
        }
        Scan::OwnKeys => {
            // a doc keeps one entry per (author, key), so after the filter
            // there is at most one entry per key
            let entries = doc.get_many(Query::all().key_prefix(prefix)).await?;
            let mut entries = std::pin::pin!(entries);
            while let Some(entry) = entries.next().await {
                let entry = entry?;
                if signed_by_key_owner(&entry, prefix) {
                    result.push(entry);
                }
            }
        }
        Scan::All => {
            let entries = doc.get_many(Query::all().key_prefix(prefix)).await?;
            let mut entries = std::pin::pin!(entries);
            while let Some(entry) = entries.next().await {
                result.push(entry?);
            }
        }
    }
    Ok(result)
}

#[derive(Clone)]
pub struct SealedDoc {
    doc: Doc,
    key: Arc<Zeroizing<[u8; 32]>>,
    blobs: FsStore,
    context: Uuid,
}

impl SealedDoc {
    // create a sealed Doc
    pub fn new(doc: Doc,
        key: Arc<Zeroizing<[u8; 32]>>,
        blobs: FsStore,
        context: Uuid,
    ) -> Self {
        Self { doc, key, blobs, context }
    }

    pub(crate) fn rekeyed(&self, key: Arc<Zeroizing<[u8; 32]>>) -> Self {
        Self { doc: self.doc.clone(), key, blobs: self.blobs.clone(), context: self.context }
    }

    /// getter for the doc
    pub fn doc(&self) -> &Doc { &self.doc }

    // bind value to context
    fn aad(&self, doc_key: &[u8]) -> Vec<u8> {
        let mut aad = Vec::with_capacity(16 + doc_key.len());
        aad.extend_from_slice(self.context.as_bytes());
        aad.extend_from_slice(doc_key);
        aad
    }

    /// put something into the the sealed doc
    pub async fn put(
        &self,
        author: AuthorId,
        doc_key: impl Into<Vec<u8>>,
        plaintext: &[u8]
    ) -> Result<()> {
        let doc_key = doc_key.into();
        let ciphter_text = crypto::encrypt(&self.key, plaintext, &self.aad(&doc_key))?;
        self.doc.set_bytes(author, doc_key, ciphter_text).await?;
        Ok(())
    }
    
    /// try_open used whenever you would like to open a entry in the doc 
    /// opening the entry can fail under two scenarios now
    ///     1. The doc has not synced yet
    ///         The content hash is there but the actual content is not
    ///     2. The provided key is wrong and decryption fails
    ///
    /// When its not synced yet the hash will be put on the cache for later fetching
    /// When the decryption fails the hash will be ignored
    pub async fn try_open(&self, entry: &Entry) -> Result<Zeroizing<Vec<u8>>, OpenError> {
        let bytes = self
            .blobs
            .blobs()
            .get_bytes(entry.content_hash())
            .await
            .map_err(|_| OpenError::NotSynced)?;

        crypto::decrypt(&self.key, &bytes, &self.aad(entry.key())).map_err(|_| OpenError::Invalid)
    }
    
    /// Open is the more pessimistic approach as try open as it will just return None if
    /// either the decryption fails or the doc is not synced yet 
    ///
    /// Used if you want the results immediatly 
    pub async fn open(&self, entry: &Entry) -> Option<Zeroizing<Vec<u8>>> {
        self.try_open(entry).await.ok()
    }
    
    /// get something from the sealed doc
    pub async fn get_exact(
        &self,
        doc_key: &str
    ) -> Result<Option<(Entry, Zeroizing<Vec<u8>>)>> {
        let Some(entry) = self.doc
            .get_one(Query::single_latest_per_key().key_exact(doc_key))
            .await? else {
            return Ok(None) // no entry under this key
        };

        let Some(plaintext) = self.open(&entry).await else {
            return Ok(None); // failed to decrypt or tombstone
        };

        // return the entry 
        Ok(Some((entry, plaintext))) 
    }

    pub async fn get_all(&self, prefix: &str) -> Result<Vec<(Entry, Zeroizing<Vec<u8>>)>> {
        self.get_all_with(prefix, Scan::LatestPerKey).await
    }

    pub async fn get_all_with(&self, prefix: &str, scan: Scan) -> Result<Vec<(Entry, Zeroizing<Vec<u8>>)>> {
        let mut result = Vec::new();

        for entry in scan_prefix(&self.doc, prefix, scan).await? {
            if entry.content_len() == 0 { // tombstone
                continue;
            }
            let Some(plaintext) = self.open(&entry).await else { continue };
            result.push((entry, plaintext));
        }
        Ok(result)
    }
    
    /// Watch the sealed doc live 
    ///
    /// If there is a new Live Event we decrypt the Entry as soon as the content gets available
    ///
    /// Entries whose content arrives later will be retried automatically
    /// Entries whose content can not be decrypted will be dropped
    ///
    /// see function try_open()
    ///
    /// It takes a function as argument that will be run once a message can finally be decrypted
    pub async fn watch<F, Fut>(
        &self,
        label: impl Into<String>,
        prefix: &'static str,
        on_change: F,
    ) -> Result<JoinHandle<()>>
    where 
        F: Fn(Entry, Change) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.watch_with(label, prefix, Scan::LatestPerKey, on_change).await
    }

    /// Same as `watch`, with the initial scan of existing entries picked by `scan`.
    pub async fn watch_with<F, Fut>(
        &self,
        label: impl Into<String>,
        prefix: &'static str,
        scan: Scan,
        on_change: F,
    ) -> Result<JoinHandle<()>>
    where
        F: Fn(Entry, Change) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let this = self.clone();
        let on_change = Arc::new(on_change);

        watch_available_with(self.doc.clone(), self.blobs.clone(), label, prefix, scan, move |entry| {
            let this = this.clone();
            let on_change = on_change.clone();

            async move {
                if entry.content_len() == 0 {
                    on_change(entry, Change::Deleted).await;
                    return;
                }
                match this.try_open(&entry).await {
                    Ok(plaintext) => on_change(entry, Change::Put(plaintext)).await,
                    Err(_) => eprintln!("dropping undecryptable entry"),
                }
            }
        })
        .await
    }

    pub async fn watch_available<F,Fut>(
        &self,
        label: impl Into<String>,
        prefix: &'static str,
        on_entry: F,
    ) -> Result<JoinHandle<()>>
    where 
        F: Fn(Entry) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        watch_available(self.doc.clone(), self.blobs.clone(), label, prefix, on_entry).await
    }
}

pub(crate) async fn watch_available<F, Fut>(
    doc: Doc,
    blobs: FsStore,
    label: impl Into<String>,
    prefix: &'static str,
    on_entry: F,
) -> Result<JoinHandle<()>>
where
    F: Fn(Entry) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    watch_available_with(doc, blobs, label, prefix, Scan::LatestPerKey, on_entry).await
}

/// Delivers existing entries (picked by `scan`), then live inserts, each once
/// its content is available locally.
pub(crate) async fn watch_available_with<F, Fut>(
    doc: Doc,
    blobs: FsStore,
    label: impl Into<String>,
    prefix: &'static str,
    scan: Scan,
    on_entry: F,
) -> Result<JoinHandle<()>>
where
    F: Fn(Entry) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let watcher = Arc::new(Watcher {
        blobs,
        prefix,
        on_entry,
        pending: Mutex::new(HashMap::new()),
        seen: Mutex::new(HashSet::new()),
    });

    let live = watcher.clone();
    let handle = AbortOnDropHandle::new(watch_doc(doc.clone(), label, move |event| {
    let watcher = live.clone();
        async move {
            match event {
                LiveEvent::InsertRemote { entry, .. } | LiveEvent::InsertLocal { entry, .. } => {
                    watcher.offer(entry).await
                }
                LiveEvent::ContentReady { hash } => watcher.content_ready(hash).await,
                _ => {}
            }
        }
    })
    .await?);
    

    // offer all existing entries to the watcher
    for entry in scan_prefix(&doc, prefix, scan).await? {
        watcher.offer(entry).await;
    }
    Ok(handle.detach())
}

struct Watcher<F> {
    blobs: FsStore,
    prefix: &'static str,
    on_entry: F,
    pending: Mutex<HashMap<Hash, Vec<Entry>>>,
    seen: Mutex<HashSet<([u8; 32], Vec<u8>, u64)>>,
}

impl <F, Fut> Watcher<F>
where 
    F: Fn(Entry) -> Fut,
    Fut: Future<Output = ()>,
{
    async fn is_available(&self, entry: &Entry) -> bool {
        entry.content_len() == 0 
            || self
                .blobs
                .blobs()
                .has(entry.content_hash())
                .await
                .unwrap_or(false)
    }
    
    async fn offer(&self, entry: Entry) {
        // check if the key checks out 
        if !entry.key().starts_with(self.prefix.as_bytes()) {
            return;
        }
        
        // if the entry is available
        if self.is_available(&entry).await {
            self.deliver(entry).await;
            return;
        }
        let hash = entry.content_hash();
        self.pending.lock().await.entry(hash).or_default().push(entry.clone());
        if self.is_available(&entry).await {
            self.content_ready(hash).await;
        }
    }

    async fn deliver(&self, entry: Entry) {
        let id = (*entry.author().as_bytes(), entry.key().to_vec(), entry.timestamp());

        if !self.seen.lock().await.insert(id) {
            return; // already inserted by scan or live stream
        }

        (self.on_entry)(entry).await;
    }
    
    async fn content_ready(&self, hash: Hash) {
        let Some(entries) = self.pending.lock().await.remove(&hash) else { return };
        for entry in entries {
            self.deliver(entry).await;
        }
    }

}

/// function that lets one watch a doc and then act on the event
pub async fn watch_doc<F, Fut>(doc: Doc, label: impl Into<String>, on_event: F) -> Result<JoinHandle<()>>
where
    F: Fn(LiveEvent) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let label = label.into();
    let events = doc.subscribe().await?;
    let handle = tokio::spawn(async move {
        let mut events = std::pin::pin!(events);
        while let Some(event) = events.next().await {
            match event {
                Ok(event) => on_event(event).await,
                Err(e) => eprintln!("[{label}] event error: {e}"),
            }
        }
    });

    Ok(handle)
}

#[cfg(test)]
#[path = "unit_tests/sealed_doc.rs"]
mod tests;
