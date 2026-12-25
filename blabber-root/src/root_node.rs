use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use blabber_core::identity::Identity;
use blabber_core::node::Node;
use blabber_core::storage::sanitize_path_component;
use blabber_core::AppEvent;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::watch;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::access::SlotPolicy;
use crate::config::Config;
use crate::log::{self, Level};
use crate::space_manager::NodeSpaceManager;

const RELAY_ACTIVITY_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug)]
pub struct StartStopped;

impl fmt::Display for StartStopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the start was stopped")
    }
}

impl std::error::Error for StartStopped {}

/// A running blind relay: one identity, one node, many spaces.
pub struct RootNode {
    manager: NodeSpaceManager,
}

impl RootNode {
    /// Loads (or creates) the identity, starts the node, reloads the spaces
    /// it already relays and attaches the config's invites. With the `push`
    /// feature and a `[push.apns]` table, push notifications are enabled.
    pub async fn start(config: &Config) -> Result<Self> {
        Self::start_until(config, watch::channel(false).1).await
    }

    pub async fn start_until(config: &Config, stop: watch::Receiver<bool>) -> Result<Self> {
        let apns = config.push.as_ref().and_then(|push| push.apns.as_ref());

        #[cfg(feature = "push")]
        if let Some(apns) = apns {
            let sender = crate::push::apns::ApnsSender::new(apns)?;
            return Self::start_with_push_until(config, sender, stop).await;
        }
        #[cfg(not(feature = "push"))]
        if apns.is_some() {
            eprintln!("warning: [push.apns] is configured, but this build has no `push` feature; ignoring it");
        }

        let node = Self::prepare(config)?;
        log_events(node.subscribe_events(), log::emit);
        Self::finish(node, config, |_| {}, stop).await
    }

    /// Like `start`, with push notifications sent through `sender`.
    #[cfg(feature = "push")]
    pub async fn start_with_push<S: crate::push::PushSender>(config: &Config, sender: S) -> Result<Self> {
        Self::start_with_push_until(config, sender, watch::channel(false).1).await
    }

    #[cfg(feature = "push")]
    async fn start_with_push_until<S: crate::push::PushSender>(
        config: &Config,
        sender: S,
        stop: watch::Receiver<bool>,
    ) -> Result<Self> {
        let mut node = Self::prepare(config)?;
        log_events(node.subscribe_events(), log::emit);
        let push = crate::push::Push::mount(&mut node, &config.data_dir)?;
        Self::finish(node, config, move |manager| push.start(manager, sender), stop).await
    }

    /// Identity and an un-started node.
    fn prepare(config: &Config) -> Result<Node> {
        std::fs::create_dir_all(&config.data_dir)
            .with_context(|| format!("creating data_dir {}", config.data_dir.display()))?;

        let password = read_password_file(&config.password_file)?;

        let identity_path = config.data_dir.join("identity.bin");
        let identity = if identity_path.exists() {
            let identity = Identity::load_from_disk(&identity_path, &password)
                .context("failed to load identity (wrong password file contents?)")?;
            if sanitize_path_component(&identity.display_name).is_none() {
                return Err(ConfigError(format!(
                    "the identity in {} has the display name {:?}, which has no letter, digit, '-' or '_' and so can't name its storage directory; delete {} and set a usable display_name to create a new identity (this changes the endpoint id)",
                    identity_path.display(),
                    identity.display_name,
                    identity_path.display()
                ))
                .into());
            }
            if identity.display_name != config.display_name {
                log::warn(format_args!(
                    "display_name {:?} in the config differs from {:?} stored in {}; the stored name is used",
                    config.display_name,
                    identity.display_name,
                    identity_path.display()
                ));
            }
            identity
        } else {
            if sanitize_path_component(&config.display_name).is_none() {
                return Err(ConfigError(format!(
                    "display_name {:?} has no letter, digit, '-' or '_', so it can't name the storage directory; choose another name (no identity was created)",
                    config.display_name
                ))
                .into());
            }
            let identity = Identity::new(config.display_name.as_str());
            identity
                .store(&password, &identity_path)
                .context("failed to persist newly created identity")?;
            identity
        };

        Ok(Node::new(identity))
    }

    /// Runs the node, reloads known spaces, lets `setup` hook into the
    /// manager, then attaches the config's invites.
    async fn finish(
        mut node: Node,
        config: &Config,
        setup: impl FnOnce(&mut NodeSpaceManager),
        mut stop: watch::Receiver<bool>,
    ) -> Result<Self> {
        let ran = tokio::select! {
            ran = node.run(&config.data_dir) => Some(ran),
            _ = stopped(&mut stop) => None,
        };
        let Some(ran) = ran else {
            return Self::stop_start(node).await;
        };
        ran.context("failed to start node (endpoint/gossip/blobs/docs/router)")?;
        if let Some(endpoint) = &node.endpoint {
            log::info(format_args!("endpoint id: {}", endpoint.id()));
        }

        let loaded = tokio::select! {
            loaded = node.load_spaces() => Some(loaded),
            _ = stopped(&mut stop) => None,
        };
        let Some(loaded) = loaded else {
            return Self::stop_start(node).await;
        };
        let loaded = loaded.context("failed to load previously known spaces")?;
        log::info(format_args!("loaded {} previously known space(s)", loaded.len()));

        let mut manager = NodeSpaceManager::new(node, SlotPolicy::new(config.max_spaces));
        setup(&mut manager);
        manager.track_config_spaces(config.data_dir.join(CONFIG_SPACES), &config.invites);
        let attached = tokio::select! {
            _ = manager.attach_config_invites(&config.invites) => true,
            _ = stopped(&mut stop) => false,
        };
        if !attached {
            return Self::stop_start(manager.into_node()).await;
        }

        Ok(Self { manager })
    }

    async fn stop_start(node: Node) -> Result<Self> {
        node.shutdown().await.context("failed to shut down cleanly")?;
        log::info("shutdown complete");
        Err(StartStopped.into())
    }

    pub fn manager(&self) -> &NodeSpaceManager {
        &self.manager
    }

    /// Applies a reloaded config: attaches new invites. `max_spaces`,
    /// `display_name` and `password_file` only change on restart.
    pub async fn reload(&self, config: &Config) {
        if config.max_spaces != self.manager.policy().max_spaces() {
            log::warn("max_spaces changed in the config; restart to apply it");
        }
        self.manager.attach_config_invites(&config.invites).await;
    }

    pub async fn shutdown(self) -> Result<()> {
        self.manager
            .into_node()
            .shutdown()
            .await
            .context("failed to shut down cleanly")
    }
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    if stop.wait_for(|stopped| *stopped).await.is_err() {
        std::future::pending::<()>().await;
    }
}

fn read_password_file(path: &Path) -> Result<Zeroizing<String>> {
    let raw = Zeroizing::new(
        std::fs::read_to_string(path)
            .with_context(|| format!("reading password file {}", path.display()))?,
    );
    Ok(Zeroizing::new(raw.trim_end_matches(['\n', '\r']).to_string()))
}

pub const CONFIG_SPACES: &str = "config_spaces";

fn log_events(events: broadcast::Receiver<AppEvent>, sink: impl FnMut(Level, String) + Send + 'static) {
    tokio::spawn(event_log(events, sink));
}

async fn event_log(mut events: broadcast::Receiver<AppEvent>, mut sink: impl FnMut(Level, String) + Send) {
    let mut activity: BTreeMap<Uuid, u64> = BTreeMap::new();
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + RELAY_ACTIVITY_INTERVAL, RELAY_ACTIVITY_INTERVAL);
    loop {
        tokio::select! {
            received = events.recv() => match received {
                Ok(AppEvent::RelayActivity { space_id, .. }) => *activity.entry(space_id).or_default() += 1,
                Ok(event) => sink(Level::Info, format!("event: {event:?}")),
                Err(RecvError::Lagged(skipped)) => sink(Level::Warn, format!("the event log fell behind and skipped {skipped} event(s)")),
                Err(RecvError::Closed) => break,
            },
            _ = tick.tick() => report_activity(&mut activity, &mut sink),
        }
    }
    report_activity(&mut activity, &mut sink);
}

fn report_activity(activity: &mut BTreeMap<Uuid, u64>, sink: &mut impl FnMut(Level, String)) {
    for (space_id, count) in std::mem::take(activity) {
        sink(Level::Info, format!("relay activity in space {space_id}: {count} new entr{}", if count == 1 { "y" } else { "ies" }));
    }
}

#[cfg(test)]
#[path = "unit_tests/root_node.rs"]
mod tests;
