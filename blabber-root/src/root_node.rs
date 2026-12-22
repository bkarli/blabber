use std::path::Path;

use anyhow::{Context, Result};
use blabber_core::identity::Identity;
use blabber_core::node::Node;
use zeroize::Zeroizing;

use crate::access::SlotPolicy;
use crate::config::Config;
use crate::space_manager::NodeSpaceManager;

/// A running blind relay: one identity, one node, many spaces.
pub struct RootNode {
    manager: NodeSpaceManager,
}

impl RootNode {
    /// Loads (or creates) the identity, starts the node, reloads the spaces
    /// it already relays and attaches the config's invites. With the `push`
    /// feature and a `[push.apns]` table, push notifications are enabled.
    pub async fn start(config: &Config) -> Result<Self> {
        let apns = config.push.as_ref().and_then(|push| push.apns.as_ref());

        #[cfg(feature = "push")]
        if let Some(apns) = apns {
            let sender = crate::push::apns::ApnsSender::new(apns)?;
            return Self::start_with_push(config, sender).await;
        }
        #[cfg(not(feature = "push"))]
        if apns.is_some() {
            eprintln!("warning: [push.apns] is configured, but this build has no `push` feature; ignoring it");
        }

        let node = Self::prepare(config)?;
        Self::finish(node, config, |_| {}).await
    }

    /// Like `start`, with push notifications sent through `sender`.
    #[cfg(feature = "push")]
    pub async fn start_with_push<S: crate::push::PushSender>(config: &Config, sender: S) -> Result<Self> {
        let mut node = Self::prepare(config)?;
        let push = crate::push::Push::mount(&mut node, &config.data_dir)?;
        Self::finish(node, config, move |manager| push.start(manager, sender)).await
    }

    /// Identity and an un-started node.
    fn prepare(config: &Config) -> Result<Node> {
        std::fs::create_dir_all(&config.data_dir)
            .with_context(|| format!("creating data_dir {}", config.data_dir.display()))?;

        let password = read_password_file(&config.password_file)?;

        let identity_path = config.data_dir.join("identity.bin");
        let identity = if identity_path.exists() {
            Identity::load_from_disk(&identity_path, &password)
                .context("failed to load identity (wrong password file contents?)")?
        } else {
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
    ) -> Result<Self> {
        node.run(&config.data_dir)
            .await
            .context("failed to start node (endpoint/gossip/blobs/docs/router)")?;
        if let Some(endpoint) = &node.endpoint {
            println!("endpoint id: {}", endpoint.id());
        }

        let loaded = node
            .load_spaces()
            .await
            .context("failed to load previously known spaces")?;
        println!("loaded {} previously known space(s)", loaded.len());

        let mut manager = NodeSpaceManager::new(node, SlotPolicy::new(config.max_spaces));
        setup(&mut manager);
        manager.attach_config_invites(&config.invites).await;
        log_events(manager.node());

        Ok(Self { manager })
    }

    pub fn manager(&self) -> &NodeSpaceManager {
        &self.manager
    }

    /// Applies a reloaded config: attaches new invites. `max_spaces`,
    /// `display_name` and `password_file` only change on restart.
    pub async fn reload(&self, config: &Config) {
        if config.max_spaces != self.manager.policy().max_spaces() {
            eprintln!("max_spaces changed in the config; restart to apply it");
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

fn read_password_file(path: &Path) -> Result<Zeroizing<String>> {
    let raw = Zeroizing::new(
        std::fs::read_to_string(path)
            .with_context(|| format!("reading password file {}", path.display()))?,
    );
    Ok(Zeroizing::new(raw.trim_end_matches(['\n', '\r']).to_string()))
}

fn log_events(node: &Node) {
    let mut rx = node.subscribe_events();
    tokio::spawn(async move {
        while let Ok(event) = rx.recv().await {
            println!("event: {event:?}");
        }
    });
}
