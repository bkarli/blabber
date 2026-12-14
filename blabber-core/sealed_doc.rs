//! wrapper around the docs protocol for our encryption

use uuid::Uuid;
use anyhow::Result;
use std::sync::Arc;
use zeroize::Zeroizing;
use iroh_blobs::store::fs::FsStore;
use iroh_docs::{AuthorId, Entry, api::Doc, store::Query};

use crate::crypto;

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

    pub async fn open(&self, entry: &Entry) -> Option<Zeroizing<Vec<u8>>> {
        let bytes = self.blobs.blobs().get_bytes(entry.content_hash()).await.ok()?;
        crypto::decrypt(&self.key, &bytes, &self.aad(entry.key())).ok()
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

}


