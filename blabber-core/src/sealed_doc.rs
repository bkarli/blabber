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
        let entries = self.doc
            .get_many(Query::single_latest_per_key().key_prefix(prefix))
            .await?;

        let mut entries = std::pin::pin!(entries);
        let mut result = Vec::new();

        while let Some(entry) = entries.next().await {
            let entry = entry?;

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
        let this = self.clone();
        let on_change = Arc::new(on_change);

        watch_available(self.doc.clone(), self.blobs.clone(), label, prefix, move |entry| {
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
    

    let entries = doc
        .get_many(Query::single_latest_per_key().key_prefix(prefix))
        .await?;

    let mut entries = std::pin::pin!(entries);
    // offer all entries to watcher
    while let Some(entry) = entries.next().await {
        watcher.offer(entry?).await;
    }
    Ok(handle.detach())
}

struct Watcher<F> {
    blobs: FsStore,
    prefix: &'static str,
    on_entry: F,
    pending: Mutex<HashMap<Hash, Entry>>,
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
        let entry = if self.is_available(&entry).await {
            entry // set entry
        } else {
            let hash = entry.content_hash();
            self.pending.lock().await.insert(hash, entry.clone());
            
            // check if the entry is available
            if !self.is_available(&entry).await {
                return; // if not return and ContentReady will pick it up
            }

            let Some(entry) = self.pending.lock().await.remove(&hash) else {
                return; // ContentReady already picked it up
            };
            entry
        };

        let id = (*entry.author().as_bytes(), entry.key().to_vec(), entry.timestamp());

        if !self.seen.lock().await.insert(id) {
            return; // already inserted by scan or live stream
        }

        (self.on_entry)(entry).await;
    }
    
    async fn content_ready(&self, hash: Hash) {
        let Some(entry) = self.pending.lock().await.remove(&hash) else { return };
        self.offer(entry).await;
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
