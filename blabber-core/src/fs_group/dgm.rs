use std::collections::{HashMap, HashSet};
use std::fmt;

use p2panda_encryption::traits::AckedGroupMembership;
use serde::{Deserialize, Serialize};

use super::types::{MemberId, MessageId};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Dgm;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DgmState {
    my_id: MemberId,
    members: HashSet<MemberId>,
    removed_members: HashSet<MemberId>,
    infos: HashMap<MemberId, MemberInfo>,
    remove_infos: HashMap<MessageId, RemoveInfo>,
    adds_by_msg: HashMap<MessageId, MemberId>,
    removes_by_msg: HashSet<MessageId>,
}

impl DgmState {
    pub(crate) fn new(my_id: MemberId) -> Self {
        Self {
            my_id,
            members: HashSet::new(),
            removed_members: HashSet::new(),
            infos: HashMap::new(),
            remove_infos: HashMap::new(),
            adds_by_msg: HashMap::new(),
            removes_by_msg: HashSet::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MemberInfo {
    actor: Option<MemberId>,
    remove_messages: Vec<MessageId>,
    acks: HashSet<MemberId>,
}

impl MemberInfo {
    fn new(actor: Option<MemberId>, initial_acks: &[MemberId]) -> Self {
        Self { actor, remove_messages: Vec::new(), acks: initial_acks.iter().copied().collect() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RemoveInfo {
    removed: HashSet<MemberId>,
    acks: HashSet<MemberId>,
}

#[derive(Debug)]
pub(crate) enum DgmError {
    UnrecognizedMember(MemberId),
    AlreadyAcked,
    AckingOwnRemoval,
    UnknownMessage(MessageId),
    Inconsistent,
}

impl fmt::Display for DgmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnrecognizedMember(id) => write!(f, "unrecognized member {id:?}"),
            Self::AlreadyAcked => f.write_str("already acked"),
            Self::AckingOwnRemoval => f.write_str("member acking their own removal"),
            Self::UnknownMessage(id) => write!(f, "unknown message {id:?}"),
            Self::Inconsistent => f.write_str("inconsistent membership state"),
        }
    }
}

impl std::error::Error for DgmError {}

impl AckedGroupMembership<MemberId, MessageId> for Dgm {
    type State = DgmState;
    type Error = DgmError;

    fn create(my_id: MemberId, initial_members: &[MemberId]) -> Result<Self::State, Self::Error> {
        let mut initial = initial_members.to_vec();
        if !initial.contains(&my_id) {
            initial.push(my_id);
        }
        let mut y = DgmState::new(my_id);
        for member in &initial {
            y.infos.insert(*member, MemberInfo::new(None, &initial));
            y.members.insert(*member);
        }
        Ok(y)
    }

    fn from_welcome(mut y: Self::State, y_welcome: Self::State) -> Result<Self::State, Self::Error> {
        y.members.extend(y_welcome.members);
        y.removed_members.extend(y_welcome.removed_members);
        y.infos.extend(y_welcome.infos);
        y.remove_infos.extend(y_welcome.remove_infos);
        y.adds_by_msg.extend(y_welcome.adds_by_msg);
        y.removes_by_msg.extend(y_welcome.removes_by_msg);
        Ok(y)
    }

    fn add(mut y: Self::State, adder: MemberId, added: MemberId, message_id: MessageId) -> Result<Self::State, Self::Error> {
        let mut added_info = MemberInfo::new(Some(adder), &[adder, added, y.my_id]);

        if y.members.contains(&adder) {
            y.members.insert(added);
            y.infos.insert(added, added_info);
        } else {
            let remove_messages = y
                .infos
                .get(&adder)
                .ok_or(DgmError::UnrecognizedMember(adder))?
                .remove_messages
                .clone();
            for remove_message in remove_messages {
                y.remove_infos
                    .get_mut(&remove_message)
                    .ok_or(DgmError::Inconsistent)?
                    .removed
                    .insert(added);
                added_info.remove_messages.push(remove_message);
            }
            y.removed_members.insert(added);
            y.infos.insert(added, added_info);
        }

        for member in y.members.iter().chain(y.removed_members.iter()) {
            let info = y.infos.get_mut(member).ok_or(DgmError::Inconsistent)?;
            if info.acks.contains(&adder) {
                info.acks.insert(added);
            }
        }

        for remove_message in &y.removes_by_msg {
            let info = y.remove_infos.get_mut(remove_message).ok_or(DgmError::Inconsistent)?;
            if info.acks.contains(&adder) {
                info.acks.insert(added);
            }
        }

        y.adds_by_msg.insert(message_id, added);
        Ok(y)
    }

    fn remove(mut y: Self::State, remover: MemberId, removed: &MemberId, message_id: MessageId) -> Result<Self::State, Self::Error> {
        let mut remove_result = Vec::new();
        let mut remove_info = RemoveInfo { removed: HashSet::from([*removed]), acks: HashSet::from([remover, y.my_id]) };

        if y.members.remove(removed) {
            y.infos.get_mut(removed).ok_or(DgmError::Inconsistent)?.remove_messages.push(message_id);
            y.removed_members.insert(*removed);
            remove_result.push(*removed);
        } else if y.removed_members.contains(removed) {
            y.infos
                .get_mut(removed)
                .ok_or(DgmError::UnrecognizedMember(*removed))?
                .remove_messages
                .push(message_id);
        } else {
            return Err(DgmError::UnrecognizedMember(*removed));
        }

        loop {
            let mut made_progress = false;

            for member in &y.members {
                let info = y.infos.get_mut(member).ok_or(DgmError::Inconsistent)?;
                let added_by_removed = info.actor.is_some_and(|actor| remove_info.removed.contains(&actor));
                if added_by_removed && !info.acks.contains(&remover) {
                    remove_result.push(*member);
                    y.removed_members.insert(*member);
                    info.remove_messages.push(message_id);
                    remove_info.removed.insert(*member);
                    made_progress = true;
                }
            }

            for member in &remove_result {
                y.members.remove(member);
            }

            for member in &y.removed_members {
                let info = y.infos.get(member).ok_or(DgmError::Inconsistent)?;
                let added_by_removed = info.actor.is_some_and(|actor| remove_info.removed.contains(&actor));
                if added_by_removed
                    && info.acks.contains(&remover)
                    && info.remove_messages.contains(&message_id)
                    && remove_info.removed.insert(*member)
                {
                    made_progress = true;
                }
            }

            if !made_progress {
                break;
            }
        }

        y.removes_by_msg.insert(message_id);
        y.remove_infos.insert(message_id, remove_info);
        Ok(y)
    }

    fn ack(mut y: Self::State, acker: MemberId, message_id: MessageId) -> Result<Self::State, Self::Error> {
        if let Some(added) = y.adds_by_msg.get(&message_id) {
            y.infos.get_mut(added).ok_or(DgmError::Inconsistent)?.acks.insert(acker);
            return Ok(y);
        }
        let remove_info = y.remove_infos.get_mut(&message_id).ok_or(DgmError::UnknownMessage(message_id))?;
        if !remove_info.acks.insert(acker) {
            return Err(DgmError::AlreadyAcked);
        }
        if remove_info.removed.contains(&acker) {
            return Err(DgmError::AckingOwnRemoval);
        }
        Ok(y)
    }

    fn members_view(y: &Self::State, viewer: &MemberId) -> Result<HashSet<MemberId>, Self::Error> {
        if *viewer == y.my_id {
            return Ok(y.members.clone());
        }

        let mut view = HashSet::new();
        for member in &y.members {
            if y.infos.get(member).ok_or(DgmError::Inconsistent)?.acks.contains(viewer) {
                view.insert(*member);
            }
        }

        for member in &y.removed_members {
            let info = y.infos.get(member).ok_or(DgmError::Inconsistent)?;
            let mut any_acked = false;
            for remove_message in &info.remove_messages {
                if y.remove_infos.get(remove_message).ok_or(DgmError::Inconsistent)?.acks.contains(viewer) {
                    any_acked = true;
                    break;
                }
            }
            if !any_acked && info.acks.contains(viewer) {
                view.insert(*member);
            }
        }

        Ok(view)
    }

    fn is_add(y: &Self::State, message_id: MessageId) -> bool {
        y.adds_by_msg.contains_key(&message_id)
    }

    fn is_remove(y: &Self::State, message_id: MessageId) -> bool {
        y.removes_by_msg.contains(&message_id)
    }
}
