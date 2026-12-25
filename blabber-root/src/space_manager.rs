use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use blabber_core::invite::RelayInvite;
use blabber_core::node::Node;
use blabber_core::space::Space;
use blabber_core::storage::atomic_write;
use uuid::Uuid;

use crate::access::SlotPolicy;
use crate::log;

const JOIN_WARNING: Duration = Duration::from_secs(60);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Attach,
    Detach,
}

struct Reservation<'a> {
    in_flight: &'a StdMutex<HashMap<Uuid, Change>>,
    id: Uuid,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.in_flight.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&self.id);
    }
}

#[derive(Default)]
struct ConfigSpaces {
    ids: HashSet<Uuid>,
    dirty: bool,
}

/// `SpaceManager` over a running `blabber_core::Node`.
pub struct NodeSpaceManager {
    node: Node,
    policy: SlotPolicy,
    in_flight: StdMutex<HashMap<Uuid, Change>>,
    /// Spaces listed in the config's `invites`: these come back on reload.
    from_config: StdMutex<HashSet<Uuid>>,
    config_spaces: StdMutex<ConfigSpaces>,
    config_record: Option<PathBuf>,
    /// Called after every successful attach or detach.
    on_change: Option<OnChange>,
}

impl NodeSpaceManager {
    pub fn new(node: Node, policy: SlotPolicy) -> Self {
        Self {
            node,
            policy,
            in_flight: StdMutex::new(HashMap::new()),
            from_config: StdMutex::new(HashSet::new()),
            config_spaces: StdMutex::new(ConfigSpaces::default()),
            config_record: None,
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

    pub fn track_config_spaces(&mut self, record: PathBuf, invites: &[String]) {
        let spaces = match std::fs::read_to_string(&record) {
            Ok(text) => {
                let mut ids = HashSet::new();
                for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                    match Uuid::parse_str(line) {
                        Ok(id) => {
                            ids.insert(id);
                        }
                        Err(e) => log::warn(format_args!("ignoring {line:?} in {}: {e}", record.display())),
                    }
                }
                ConfigSpaces { ids, dirty: false }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let ids = config_ids(invites)
                    .0
                    .into_iter()
                    .filter(|id| self.node.space(*id).is_ok())
                    .collect();
                ConfigSpaces { ids, dirty: true }
            }
            Err(e) => {
                log::warn(format_args!(
                    "reading {}: {e}; leaving it as it is, so only spaces this run attached from the config can be detached",
                    record.display()
                ));
                *self.config_spaces.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner()) = ConfigSpaces::default();
                self.config_record = None;
                return;
            }
        };
        *self.config_spaces.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner()) = spaces;
        self.config_record = Some(record);
    }

    /// Detaches the config-attached spaces whose ticket is gone, then attaches
    /// every config ticket, logging (not failing on) bad ones.
    pub async fn attach_config_invites(&self, invites: &[String]) {
        let (wanted, unparsable) = config_ids(invites);
        *self.from_config.lock().unwrap() = wanted.clone();

        if unparsable > 0 {
            log::warn(format_args!(
                "{unparsable} config ticket(s) don't parse; detaching no space this round"
            ));
        } else {
            let gone: Vec<Uuid> = self.config_spaces.lock().unwrap().ids.difference(&wanted).copied().collect();
            for id in gone {
                if self.node.space(id).is_ok() {
                    if let Err(e) = self.detach(id).await {
                        log::warn(format_args!(
                            "failed to detach space {id}, whose ticket was removed from the config (retrying on the next reload): {e:#}"
                        ));
                        continue;
                    }
                    log::info(format_args!("detached space {id}: its ticket was removed from the config"));
                }
                self.forget_config_space(id);
            }
        }

        for ticket in invites {
            let recorded = RelayInvite::deserialize_invite(ticket.trim().to_string())
                .ok()
                .map(|invite| invite.space_id)
                .filter(|id| self.node.space(*id).is_err() && self.record_config_space(*id));
            match self.attach(ticket).await {
                Ok(Attached::Joined(id)) => log::info(format_args!("joined space {id} from config")),
                Ok(Attached::AlreadyAttached(id)) => {
                    if recorded.is_some() {
                        self.forget_config_space(id);
                    }
                }
                Err(e) => {
                    log::warn(format_args!("failed to attach config invite (skipping): {e:#}"));
                    if let Some(id) = recorded {
                        self.forget_config_space(id);
                    }
                }
            }
        }
        self.save_config_spaces();
    }

    fn record_config_space(&self, id: Uuid) -> bool {
        let inserted = {
            let mut spaces = self.config_spaces.lock().unwrap();
            let inserted = spaces.ids.insert(id);
            spaces.dirty |= inserted;
            inserted
        };
        if inserted {
            self.save_config_spaces();
        }
        inserted
    }

    fn forget_config_space(&self, id: Uuid) {
        {
            let mut spaces = self.config_spaces.lock().unwrap();
            spaces.dirty |= spaces.ids.remove(&id);
        }
        self.save_config_spaces();
    }

    fn save_config_spaces(&self) {
        let Some(record) = &self.config_record else {
            return;
        };
        let text = {
            let spaces = self.config_spaces.lock().unwrap();
            if !spaces.dirty {
                return;
            }
            let mut ids: Vec<Uuid> = spaces.ids.iter().copied().collect();
            ids.sort();
            ids.iter().map(|id| format!("{id}\n")).collect::<String>()
        };
        match atomic_write(record, text.as_bytes()) {
            Ok(()) => self.config_spaces.lock().unwrap().dirty = false,
            Err(e) => log::warn(format_args!("writing {}: {e:#}; retrying on the next reload", record.display())),
        }
    }

    fn reserve(&self, id: Uuid, change: Change) -> Result<Reservation<'_>> {
        let mut in_flight = self.in_flight.lock().unwrap();
        if in_flight.contains_key(&id) {
            bail!("space {id} is already being attached or detached; try again once that is done");
        }
        in_flight.insert(id, change);
        Ok(Reservation { in_flight: &self.in_flight, id })
    }

    fn reserve_attach(&self, id: Uuid) -> Result<Option<Reservation<'_>>> {
        let mut in_flight = self.in_flight.lock().unwrap();
        if in_flight.contains_key(&id) {
            bail!("space {id} is already being attached or detached; try again once that is done");
        }
        if self.node.space(id).is_ok() {
            return Ok(None);
        }
        let joining = in_flight
            .iter()
            .filter(|(other, change)| **change == Change::Attach && self.node.space(**other).is_err())
            .count();
        self.policy.check_one_more(self.node.spaces().len() + joining)?;
        in_flight.insert(id, Change::Attach);
        Ok(Some(Reservation { in_flight: &self.in_flight, id }))
    }

    async fn join(&self, invite: RelayInvite) -> Result<Space> {
        let id = invite.space_id;
        let join = self.node.join_space_relay(invite);
        tokio::pin!(join);
        tokio::select! {
            joined = &mut join => return joined,
            _ = tokio::time::sleep(JOIN_WARNING) => log::warn(format_args!(
                "joining space {id} has taken more than {} s; still waiting",
                JOIN_WARNING.as_secs()
            )),
        }
        join.await
    }

    async fn undo_join(&self, id: Uuid) {
        if self.node.space(id).is_ok()
            && let Err(e) = self.node.leave_space(id).await
        {
            log::warn(format_args!("undoing the join of space {id}: {e:#}"));
        }
    }
}

fn config_ids(invites: &[String]) -> (HashSet<Uuid>, usize) {
    let mut ids = HashSet::new();
    let mut unparsable = 0;
    for ticket in invites {
        match RelayInvite::deserialize_invite(ticket.trim().to_string()) {
            Ok(invite) => {
                ids.insert(invite.space_id);
            }
            Err(_) => unparsable += 1,
        }
    }
    (ids, unparsable)
}

impl SpaceManager for NodeSpaceManager {
    async fn attach(&self, relay_ticket: &str) -> Result<Attached> {
        let invite = RelayInvite::deserialize_invite(relay_ticket.trim().to_string())
            .context("not a relay invite ticket (member invites carry the space key and are refused)")?;
        let id = invite.space_id;

        let Some(_reservation) = self.reserve_attach(id)? else {
            return Ok(Attached::AlreadyAttached(id));
        };

        let space = match self.join(invite).await {
            Ok(space) => space,
            Err(e) => {
                self.undo_join(id).await;
                return Err(e);
            }
        };
        if let Err(e) = self.node.persist_space(&space).await {
            self.undo_join(id).await;
            return Err(e.context(format!("storing the invite of space {id} failed, so the join was undone")));
        }
        self.changed();
        log::info(format_args!("joined space '{}' ({})", space.name(), space.id()));
        Ok(Attached::Joined(id))
    }

    async fn detach(&self, space_id: Uuid) -> Result<()> {
        let _reservation = self.reserve(space_id, Change::Detach)?;
        self.node.leave_space(space_id).await?;
        self.changed();
        if self.from_config.lock().unwrap().contains(&space_id) {
            log::warn(format_args!(
                "warning: space {space_id} is still listed in the config's `invites`; it will be re-attached on the next reload or restart unless you remove that ticket"
            ));
        }
        log::info(format_args!("detached space {space_id}"));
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

#[cfg(test)]
#[path = "unit_tests/space_manager.rs"]
mod tests;
