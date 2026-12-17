//! APNs sender (token-based auth with the operator's `.p8` key).

use std::fs::File;

use a2::{
    Client, ClientConfig, DefaultNotificationBuilder, Endpoint, ErrorReason, NotificationBuilder,
    NotificationOptions,
};
use anyhow::{Context, Result};
use serde::Serialize;

use super::{Platform, PushPayload, PushSender, SendOutcome};
use crate::config::ApnsConfig;

pub struct ApnsSender {
    client: Client,
    topic: String,
}

#[derive(Serialize)]
struct Ids {
    space_id: String,
    room_id: String,
}

impl ApnsSender {
    pub fn new(config: &ApnsConfig) -> Result<Self> {
        let key = File::open(&config.key_path)
            .with_context(|| format!("opening APNs key {}", config.key_path.display()))?;
        let endpoint = if config.sandbox { Endpoint::Sandbox } else { Endpoint::Production };
        let client = Client::token(key, config.key_id.clone(), config.team_id.clone(), ClientConfig::new(endpoint))
            .context("creating APNs client (is key_path a valid .p8 key?)")?;
        Ok(Self { client, topic: config.topic.clone() })
    }
}

impl PushSender for ApnsSender {
    async fn send(&self, platform: Platform, device_token: &str, payload: PushPayload) -> SendOutcome {
        if platform != Platform::Ios {
            return SendOutcome::Failed("the APNs sender only delivers to iOS".to_string());
        }
        let ids = Ids { space_id: payload.space_id.to_string(), room_id: payload.room_id.to_string() };
        // generic text: the app's notification service extension replaces it
        // with the decrypted message (mutable-content)
        let options = NotificationOptions { apns_topic: Some(&self.topic), ..Default::default() };
        let mut request = DefaultNotificationBuilder::new()
            .set_title("Blabber")
            .set_body("New activity")
            .set_mutable_content()
            .build(device_token, options);
        if let Err(e) = request.add_custom_data("blabber", &ids) {
            return SendOutcome::Failed(format!("building payload: {e}"));
        }

        match self.client.send(request).await {
            Ok(_) => SendOutcome::Delivered,
            Err(a2::Error::ResponseError(response))
                if response.code == 410
                    || response.error.as_ref().is_some_and(|e| matches!(e.reason, ErrorReason::Unregistered | ErrorReason::BadDeviceToken)) =>
            {
                SendOutcome::Unregistered
            }
            Err(e) => SendOutcome::Failed(e.to_string()),
        }
    }
}
