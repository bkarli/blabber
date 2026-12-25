use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use iroh::endpoint::TransportAddrUsage;
use iroh::{Endpoint, EndpointId};
use serde::{Deserialize, Serialize};

use crate::space::Member;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionKind {
    Direct,
    Relayed,
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MemberView {
    #[serde(flatten)]
    pub member: Member,
    pub is_me: bool,
    pub online: bool,
    pub connection: ConnectionKind,
}

#[derive(Clone, Default)]
pub struct Connections {
    kinds: Arc<StdMutex<HashMap<EndpointId, ConnectionKind>>>,
}

impl Connections {
    pub fn get(&self, id: &EndpointId) -> ConnectionKind {
        self.kinds
            .lock()
            .unwrap()
            .get(id)
            .copied()
            .unwrap_or(ConnectionKind::Unknown)
    }

    pub fn set(&self, id: EndpointId, kind: ConnectionKind) -> bool {
        self.kinds.lock().unwrap().insert(id, kind) != Some(kind)
    }
}

#[derive(Clone)]
pub struct Presence {
    local: EndpointId,
    pub connections: Connections,
    relay_connected: Arc<AtomicBool>,
}

impl Presence {
    pub fn new(local: EndpointId) -> Self {
        Self { local, connections: Connections::default(), relay_connected: Arc::default() }
    }

    pub fn online(&self) -> bool {
        self.relay_connected.load(Ordering::Relaxed)
    }

    pub(crate) fn set_online(&self, online: bool) -> bool {
        self.relay_connected.swap(online, Ordering::Relaxed) != online
    }

    pub fn view(&self, member: Member, online: bool) -> MemberView {
        let endpoint = member.endpoint_id.parse::<EndpointId>().ok();
        let is_me = endpoint == Some(self.local);
        let connection = match endpoint {
            Some(id) if !is_me => self.connections.get(&id),
            _ => ConnectionKind::Unknown,
        };
        MemberView { member, is_me, online: online || is_me, connection }
    }
}

pub async fn classify_connection(endpoint: &Endpoint, id: EndpointId) -> ConnectionKind {
    let Some(info) = endpoint.remote_info(id).await else {
        return ConnectionKind::Unknown;
    };
    let active: Vec<_> = info
        .addrs()
        .filter(|a| matches!(a.usage(), TransportAddrUsage::Active))
        .collect();
    if active.iter().any(|a| a.addr().is_ip()) {
        ConnectionKind::Direct
    } else if active.iter().any(|a| a.addr().is_relay()) {
        ConnectionKind::Relayed
    } else {
        ConnectionKind::Unknown
    }
}

#[cfg(test)]
#[path = "unit_tests/presence.rs"]
mod tests;
