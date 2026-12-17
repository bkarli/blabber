use std::collections::HashSet;
use std::future::Future;
use std::sync::Mutex as StdMutex;

use anyhow::{Context, Result};
use blabber_core::invite::RelayInvite;
use blabber_core::node::Node;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::access::SlotPolicy;

/// Result of attaching a relay ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attached {
    Joined(Uuid),
    AlreadyAttached(Uuid),
}

impl Attached {
    pub fn space_id(&self) -> Uuid {
        match self {
            Attached::Joined(id) | Attached::AlreadyAttached(id) => *id,
        }
    }
}

/// What the root node knows about one relayed space. Names of rooms are
/// never known to a blind relay, so only counts are reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceStatus {
    pub id: Uuid,
    pub name: String,
    pub rooms: usize,
    pub call_rooms: usize,
}

/// The one way to change which spaces a root node relays. A future network
/// API (e.g. selling relay slots) drives the node through this trait.
pub trait SpaceManager {
    /// Join the space of a relay invite ticket. Member invites are rejected.
    fn attach(&self, relay_ticket: &str) -> impl Future<Output = Result<Attached>> + Send;
    /// Stop relaying a space and forget it on disk.
    fn detach(&self, space_id: Uuid) -> impl Future<Output = Result<()>> + Send;
    fn list(&self) -> impl Future<Output = Vec<SpaceStatus>> + Send;
}

/// Callback run after the set of attached spaces changed.
type OnChange = Box<dyn Fn(&Node) + Send + Sync>;

/// `SpaceManager` over a running `blabber_core::Node`.
pub struct NodeSpaceManager {
    node: Node,
    policy: SlotPolicy,
    /// Serialises attach/detach so the slot check and the join are atomic.
    changes: Mutex<()>,
    /// Spaces listed in the config's `invites`: these come back on reload.
    from_config: StdMutex<HashSet<Uuid>>,
    /// Called after every successful attach or detach.
    on_change: Option<OnChange>,
}

impl NodeSpaceManager {
    pub fn new(node: Node, policy: SlotPolicy) -> Self {
        Self {
            node,
            policy,
            changes: Mutex::new(()),
            from_config: StdMutex::new(HashSet::new()),
            on_change: None,
        }
    }

    /// Registers a callback run after each attach or detach (e.g. to keep
    /// per-space state of an optional feature in step).
    pub fn on_spaces_changed(&mut self, f: impl Fn(&Node) + Send + Sync + 'static) {
        self.on_change = Some(Box::new(f));
    }

    fn changed(&self) {
        if let Some(f) = &self.on_change {
            f(&self.node);
        }
    }

    pub fn node(&self) -> &Node {
        &self.node
    }

    pub fn policy(&self) -> SlotPolicy {
        self.policy
    }

    pub fn into_node(self) -> Node {
        self.node
    }

    /// Attaches every config ticket, logging (not failing on) bad ones, and
    /// remembers which spaces the config pins.
    pub async fn attach_config_invites(&self, invites: &[String]) {
        for ticket in invites {
            match self.attach(ticket).await {
                Ok(Attached::Joined(id)) => println!("joined space {id} from config"),
                Ok(Attached::AlreadyAttached(id)) => {
                    self.from_config.lock().unwrap().insert(id);
                }
                Err(e) => eprintln!("failed to attach config invite (skipping): {e:#}"),
            }
            if let Ok(invite) = RelayInvite::deserialize_invite(ticket.trim().to_string()) {
                self.from_config.lock().unwrap().insert(invite.space_id);
            }
        }
    }
}

impl SpaceManager for NodeSpaceManager {
    async fn attach(&self, relay_ticket: &str) -> Result<Attached> {
        let invite = RelayInvite::deserialize_invite(relay_ticket.trim().to_string())
            .context("not a relay invite ticket (member invites carry the space key and are refused)")?;

        let _guard = self.changes.lock().await;

        if self.node.space(invite.space_id).is_ok() {
            return Ok(Attached::AlreadyAttached(invite.space_id));
        }
        self.policy.check_one_more(self.node.spaces().len())?;

        let space = self.node.join_space_relay(invite).await?;
        self.node.persist_space(&space).await?;
        self.changed();
        println!("joined space '{}' ({})", space.name(), space.id());
        Ok(Attached::Joined(space.id()))
    }

    async fn detach(&self, space_id: Uuid) -> Result<()> {
        let _guard = self.changes.lock().await;
        self.node.leave_space(space_id).await?;
        self.changed();
        if self.from_config.lock().unwrap().contains(&space_id) {
            eprintln!(
                "warning: space {space_id} is still listed in the config's `invites`; it will be re-attached on the next reload or restart unless you remove that ticket"
            );
        }
        println!("detached space {space_id}");
        Ok(())
    }

    async fn list(&self) -> Vec<SpaceStatus> {
        let mut out = Vec::new();
        for space in self.node.spaces() {
            out.push(SpaceStatus {
                id: space.id(),
                name: space.name().to_string(),
                rooms: space.rooms.lock().await.len(),
                call_rooms: space.call_rooms.lock().await.len(),
            });
        }
        out.sort_by_key(|s| s.id);
        out
    }
}
