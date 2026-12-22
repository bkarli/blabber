use std::fmt;

use p2panda_encryption::key_bundle::LongTermKeyBundle;
use p2panda_encryption::message_scheme::{ControlMessage, DirectMessage, Generation};
use p2panda_encryption::traits::{ForwardSecureGroupMessage, ForwardSecureMessageContent, IdentityHandle, OperationId};
use serde::{Deserialize, Serialize};

use super::dgm::Dgm;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct MemberId(pub(crate) [u8; 32]);

impl fmt::Debug for MemberId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MemberId({})", blake3::Hash::from_bytes(self.0).to_hex().get(..8).unwrap_or_default())
    }
}

impl fmt::Display for MemberId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl IdentityHandle for MemberId {}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
pub(crate) struct MessageId {
    pub(crate) sender: MemberId,
    pub(crate) seq: u64,
}

impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.sender, self.seq)
    }
}

impl OperationId for MessageId {}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum FsContent {
    Control {
        control: ControlMessage<MemberId, MessageId>,
        direct: Vec<DirectMessage<MemberId, MessageId, Dgm>>,
        bundles: Vec<(MemberId, LongTermKeyBundle)>,
    },
    Application {
        generation: Generation,
        ciphertext: Vec<u8>,
    },
    Handover {
        to: MemberId,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct FsMessage {
    pub(crate) sender: MemberId,
    pub(crate) seq: u64,
    pub(crate) clock: Vec<(MemberId, u64)>,
    pub(crate) content: FsContent,
}

impl FsMessage {
    pub(crate) fn id(&self) -> MessageId {
        MessageId { sender: self.sender, seq: self.seq }
    }

    pub(crate) fn seen_of(&self, member: MemberId) -> u64 {
        if member == self.sender {
            return self.seq;
        }
        self.clock.iter().find(|(id, _)| *id == member).map(|(_, n)| *n).unwrap_or(0)
    }
}

impl ForwardSecureGroupMessage<MemberId, MessageId, Dgm> for FsMessage {
    fn id(&self) -> MessageId {
        FsMessage::id(self)
    }

    fn sender(&self) -> MemberId {
        self.sender
    }

    fn content(&self) -> ForwardSecureMessageContent<MemberId, MessageId> {
        match &self.content {
            FsContent::Control { control, .. } => ForwardSecureMessageContent::Control(control.clone()),
            FsContent::Application { generation, ciphertext } => ForwardSecureMessageContent::Application {
                ciphertext: ciphertext.clone(),
                generation: *generation,
            },
            FsContent::Handover { .. } => ForwardSecureMessageContent::Application { ciphertext: Vec::new(), generation: Generation::default() },
        }
    }

    fn direct_messages(&self) -> Vec<DirectMessage<MemberId, MessageId, Dgm>> {
        match &self.content {
            FsContent::Control { direct, .. } => direct.clone(),
            FsContent::Application { .. } | FsContent::Handover { .. } => Vec::new(),
        }
    }
}
