//! UniFFI bridge exposing `blabber-core` to the native iOS (Swift) app.
//!
//! The public surface mirrors the Tauri command layer in
//! `blabber-app/src-tauri`: a single [`BlabberClient`] object with methods for
//! identities, spaces, rooms, messages, media and calls, plus an
//! [`EventListener`] foreign trait that receives `AppEvent`s.

mod client;
mod dto;
mod error;
mod push;

pub use client::{BlabberClient, EventListener};
pub use dto::*;
pub use error::BlabberError;

uniffi::setup_scaffolding!();
