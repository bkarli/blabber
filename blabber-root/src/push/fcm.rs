//! FCM sender for Android (HTTP v1 API, authenticated with the Firebase
//! project's service account key).
//!
//! The push is a high-priority *data* message carrying only the space and
//! room ids; the app's messaging service turns it into a notification itself.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Mutex;

use super::{Platform, PushPayload, PushSender, SendOutcome};
use crate::config::FcmConfig;

const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";

/// The fields used from a service account JSON key file.
#[derive(Deserialize)]
struct ServiceAccount {
    project_id: String,
    client_email: String,
    private_key: String,
    #[serde(default = "default_token_uri")]
    token_uri: String,
}

fn default_token_uri() -> String {
    "https://oauth2.googleapis.com/token".to_string()
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: String,
    expires_in: u64,
}

struct AccessToken {
    value: String,
    valid_until: SystemTime,
}

pub struct FcmSender {
    http: reqwest::Client,
    project_id: String,
    client_email: String,
    token_uri: String,
    key: RsaKeyPair,
    token: Mutex<Option<AccessToken>>,
}

impl FcmSender {
    pub fn new(config: &FcmConfig) -> Result<Self> {
        Self::from_service_account(&config.service_account)
    }

    pub fn from_service_account(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading FCM service account {}", path.display()))?;
        let account: ServiceAccount = serde_json::from_str(&raw)
            .with_context(|| format!("parsing FCM service account {}", path.display()))?;
        let key = RsaKeyPair::from_pkcs8(&pem_to_der(&account.private_key)?)
            .map_err(|e| anyhow::anyhow!("FCM service account private_key is not an RSA PKCS#8 key: {e}"))?;

        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder_with_provider(rustls::crypto::ring::default_provider().into())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .timeout(Duration::from_secs(15))
            .build()
            .context("creating the FCM HTTP client")?;

        Ok(Self {
            http,
            project_id: account.project_id,
            client_email: account.client_email,
            token_uri: account.token_uri,
            key,
            token: Mutex::new(None),
        })
    }

    /// A self-signed JWT for the OAuth token exchange (RFC 7523).
    fn assertion(&self) -> Result<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = URL_SAFE_NO_PAD.encode(
            json!({
                "iss": self.client_email,
                "scope": SCOPE,
                "aud": self.token_uri,
                "iat": now,
                "exp": now + 3600,
            })
            .to_string(),
        );
        let message = format!("{header}.{claims}");
        let mut signature = vec![0u8; self.key.public().modulus_len()];
        self.key
            .sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), message.as_bytes(), &mut signature)
            .map_err(|_| anyhow::anyhow!("signing the FCM token request failed"))?;
        Ok(format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }

    /// A cached OAuth access token, renewed a minute before it expires.
    async fn access_token(&self) -> Result<String> {
        let mut slot = self.token.lock().await;
        if let Some(token) = slot.as_ref().filter(|t| t.valid_until > SystemTime::now()) {
            return Ok(token.value.clone());
        }
        let form = format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}",
            self.assertion()?
        );
        let response = self
            .http
            .post(&self.token_uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await
            .context("requesting an FCM access token")?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            bail!("FCM access token request failed ({status}): {body}");
        }
        let reply: TokenReply = serde_json::from_str(&body).context("parsing the FCM access token")?;
        let valid_until = SystemTime::now() + Duration::from_secs(reply.expires_in.saturating_sub(60));
        *slot = Some(AccessToken { value: reply.access_token.clone(), valid_until });
        Ok(reply.access_token)
    }

    async fn try_send(&self, device_token: &str, payload: PushPayload) -> Result<SendOutcome> {
        let access = self.access_token().await?;
        let room_id = payload.room_id.to_string();
        let message = json!({
            "message": {
                "token": device_token,
                "data": { "space_id": payload.space_id.to_string(), "room_id": room_id },
                // high priority wakes the app's messaging service even in Doze;
                // one pending push per room is enough
                "android": { "priority": "HIGH", "ttl": "3600s", "collapse_key": room_id },
            }
        });
        let url = format!("https://fcm.googleapis.com/v1/projects/{}/messages:send", self.project_id);
        let response = self.http.post(url).bearer_auth(access).json_body(&message).send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(SendOutcome::Delivered);
        }
        let body = response.text().await.unwrap_or_default();
        // 404 UNREGISTERED: the app was uninstalled or the token rotated;
        // 400 for a token that was never valid
        let dead = status.as_u16() == 404
            || body.contains("UNREGISTERED")
            || (status.as_u16() == 400 && body.contains("registration token"));
        if dead {
            return Ok(SendOutcome::Unregistered);
        }
        if status.as_u16() == 401 {
            *self.token.lock().await = None; // renew on the next push
        }
        Ok(SendOutcome::Failed(format!("FCM {status}: {body}")))
    }
}

impl PushSender for FcmSender {
    async fn send(&self, platform: Platform, device_token: &str, payload: PushPayload) -> SendOutcome {
        if platform != Platform::Android {
            return SendOutcome::Failed("the FCM sender only delivers to Android".to_string());
        }
        match self.try_send(device_token, payload).await {
            Ok(outcome) => outcome,
            Err(e) => SendOutcome::Failed(format!("{e:#}")),
        }
    }
}

/// The DER bytes of a PEM `PRIVATE KEY` block.
fn pem_to_der(pem: &str) -> Result<Vec<u8>> {
    let body: String = pem
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("-----") && !line.is_empty())
        .collect();
    STANDARD.decode(body).context("decoding the service account private_key")
}

/// `RequestBuilder::json` needs reqwest's `json` feature; this is the same
/// without pulling it in.
trait JsonBody {
    fn json_body(self, value: &serde_json::Value) -> Self;
}

impl JsonBody for reqwest::RequestBuilder {
    fn json_body(self, value: &serde_json::Value) -> Self {
        self.header("content-type", "application/json").body(value.to_string())
    }
}
