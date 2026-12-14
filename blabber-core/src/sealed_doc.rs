//! wrapper around the docs protocol for our encryption

use uuid::Uuid;
use anyhow::Result;
use zeroize::Zeroizing;
use n0_future::StreamExt;
use iroh_docs::engine::LiveEvent;
use tokio::{sync::Mutex, task::JoinHandle};
use std::{collections::HashMap, sync::Arc};
use iroh_blobs::{Hash, store::fs::FsStore};
use iroh_docs::{AuthorId, Entry, api::Doc, store::Query};

use crate::crypto;


pub enum OpenError {
    NotSynced,
    Invalid,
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
            return Ok(None); // failed to decrypt
        };

        // return the entry 
        Ok(Some((entry, plaintext))) 
    }

    pub async fn get_all(&self, prefix: &str) -> Result<Vec<(Entry, Zeroizing<Vec<u8>>)>> {
        // blind relay has no key ?
        // TODO relay
        
        let entries = self.doc
            .get_many(Query::single_latest_per_key().key_prefix(prefix))
            .await?;

        let mut entries = std::pin::pin!(entries);
        let mut result = Vec::new();

        while let Some(entry) = entries.next().await {
            let entry = entry?;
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
        on_entry: F,
    ) -> Result<JoinHandle<()>>
    where 
        F: Fn(Entry, Zeroizing<Vec<u8>>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let this = self.clone();
        let on_entry = Arc::new(on_entry);
        let pending: Arc<Mutex<HashMap<Hash, Entry>>> = Default::default();

        watch_doc(self.doc.clone(), label, move |event| {
            let this = this.clone();
            let on_entry = on_entry.clone();
            let pending = pending.clone();

            async move {
               let entry = match event {
                    // LiveEvent InsertLocal/InsertRemote means a new hash has been entried but
                    // doesnt mean that the Content is actually ready to be read or is not synced
                    // yet
                    LiveEvent::InsertRemote { entry, .. } | LiveEvent::InsertLocal { entry, .. } => entry,

                    // LiveEvent ContentReady means something that has already been registered as
                    // being entered is ready to be read
                    LiveEvent::ContentReady { hash } => {
                        let Some(entry) = pending.lock().await.remove(&hash) else { return };
                        entry
                    }
                    _ => { return }
               };

               // check if the entry matches the key
               if !entry.key().starts_with(prefix.as_bytes()) { return };

               // try and read the content of the event if not synced yet put on pending queue
               //
               // If decryption worked call the on_entry function
               match this.try_open(&entry).await {
                   Ok(plaintext) => on_entry(entry, plaintext).await, // the entry was successfully
                                                                      // decrypted 
                   Err(OpenError::NotSynced) => { // the entry was not yet synced
                        // put on queue
                        pending.lock().await.insert(entry.content_hash(), entry);
                   },
                   Err(OpenError::Invalid) => { // the entry was found but decryption failed
                        eprintln!("[Sealed Doc]: Decryption failed for hash {:?}", entry.content_hash())
                   }
               }
            }
        })
        .await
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
