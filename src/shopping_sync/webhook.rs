//! The Webhook destination (docs/SHOPPING_LISTS.md section 6.4): one POST of JSON after every
//! batch of changes of a list it is switched on for. One-way: nothing comes back.
//!
//! # The request
//!
//! `POST <shopping.destination.url>` with `Content-Type: application/json`, a 10 second
//! timeout, no redirects followed, and this body (the whole list, so a receiver needs no state
//! of its own):
//!
//! ```json
//! {"event": "list_changed",
//!  "list": ListSummary, "items": [Item], "recipes": [ListRecipe], "revision": 7,
//!  "change": 412, "changed_item_ids": ["…"], "removed_item_ids": ["…"],
//!  "sent_at": "2026-12-12T09:22:00Z"}
//! ```
//!
//! `list`, `items` and `recipes` are the objects of `GET /api/shopping/lists/{list}`
//! (docs/SHOPPING_API.md); `items` holds open and ticked lines. `change` is the newest outbox
//! id the request covers; `changed_item_ids` the lines added or changed since the last
//! request, `removed_item_ids` the lines gone since (removed, or cleared from the cart).
//! `POST /api/shopping/destination/test` sends `{"event": "test", "sent_at"}`.
//!
//! # The signature
//!
//! Every request is signed with HMAC-SHA256 of the exact body bytes, keyed with the secret
//! (`shopping.destination.secret`), in the two forms the incoming git webhook accepts
//! (`src/routes.rs`):
//!
//! * `X-Simmer-Signature: <hex>` (as `X-Forgejo-Signature` / `X-Gitea-Signature`);
//! * `X-Hub-Signature-256: sha256=<hex>` (as GitHub's, which n8n and Node-RED check).
//!
//! Also `X-Simmer-Event` (`list_changed` or `test`) and `X-Simmer-Delivery` (a new uuid per
//! request). Without a secret nothing is sent: the push fails with a sentence saying so, as
//! Simmer refuses unsigned webhooks coming in.
//!
//! # Answers
//!
//! Any 2xx is success. A redirect is not followed and counts as a failure, as does any other
//! status or no answer in 10 seconds; the dispatcher retries with a growing delay. A request
//! that failed is never sent again as it was: the next one carries the list as it is then.
//!
//! "Mapping" a list is switching the webhook on for it: the remote list is the list's own id;
//! there are no lists to pick from and none to create.

use std::sync::Arc;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use serde_json::{json, Value};
use sha2::Sha256;

use super::{
    http_client, status_error, transport_error, Batch, BoxFut, Capabilities, Destination, DestinationSettings, DestinationType, Pulled, PushOutcome, RemoteList, SyncError,
    TestReport,
};

/// How long one request may take ([`DestinationSettings::webhook_timeout`], which only tests
/// change).
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// The header with the bare hex signature.
pub const SIGNATURE_HEADER: &str = "x-simmer-signature";
/// The header with `sha256=<hex>`.
pub const HUB_SIGNATURE_HEADER: &str = "x-hub-signature-256";

pub static TYPE: DestinationType = DestinationType { name: "webhook", title: "Webhook", needs_url: true, build };

fn build(s: &DestinationSettings) -> Result<Arc<dyn Destination>, String> {
    let client = http_client(s, s.webhook_timeout)?;
    Ok(Arc::new(Webhook { url: s.url.clone(), secret: s.secret.clone(), client }))
}

/// The webhook of the settings.
pub struct Webhook {
    url: String,
    secret: Option<String>,
    client: reqwest::Client,
}

/// The hex HMAC-SHA256 of `body` with `secret`.
pub fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

impl Webhook {
    fn secret(&self) -> Result<&str, SyncError> {
        self.secret.as_deref().filter(|s| !s.is_empty()).ok_or_else(|| {
            SyncError::settings("the webhook has no signing secret, so nothing is sent; set shopping.destination.secret (Simmer sends only signed webhooks)")
        })
    }

    async fn send(&self, event: &str, body: &Value) -> Result<reqwest::StatusCode, SyncError> {
        let secret = self.secret()?;
        let bytes = serde_json::to_vec(body).map_err(|e| SyncError::remote(format!("cannot write the webhook's body: {e}")))?;
        let sig = sign(secret, &bytes);
        let resp = self
            .client
            .post(&self.url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(SIGNATURE_HEADER, &sig)
            .header(HUB_SIGNATURE_HEADER, format!("sha256={sig}"))
            .header("x-simmer-event", event)
            .header("x-simmer-delivery", uuid::Uuid::new_v4().to_string())
            .body(bytes)
            .send()
            .await
            .map_err(|e| transport_error("the webhook", &e))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(status);
        }
        let location = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string);
        Err(status_error("the webhook", status, location.as_deref()))
    }
}

/// The body of a batch (see the module documentation).
pub fn body(batch: &Batch, sent_at: chrono::DateTime<chrono::Utc>) -> Value {
    let ctx = batch.context.as_ref();
    let removed: Vec<String> = batch.deletes.iter().filter_map(|d| d.item_id).map(|u| u.to_string()).collect();
    let changed: Vec<String> = batch.creates.iter().map(|c| c.item_id).chain(batch.updates.iter().map(|u| u.item_id)).map(|u| u.to_string()).collect();
    json!({
        "event": "list_changed",
        "list": ctx.map(|c| json!(c.detail.list)),
        "items": ctx.map(|c| json!(c.detail.items)).unwrap_or(json!([])),
        "recipes": ctx.map(|c| json!(c.detail.recipes)).unwrap_or(json!([])),
        "revision": ctx.map(|c| c.detail.list.revision),
        "change": ctx.map(|c| c.change),
        "changed_item_ids": changed,
        "removed_item_ids": removed,
        "sent_at": sent_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    })
}

impl Destination for Webhook {
    fn kind(&self) -> &'static str {
        TYPE.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { whole_list: true, ..Capabilities::default() }
    }

    fn test(&self) -> BoxFut<'_, Result<TestReport, SyncError>> {
        Box::pin(async move {
            let body = json!({"event": "test", "sent_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)});
            let status = self.send("test", &body).await?;
            Ok(TestReport { product: "a webhook receiver".into(), version: None, found: vec![format!("The receiver answered {status} to a signed test request.")] })
        })
    }

    fn lists(&self) -> BoxFut<'_, Result<Vec<RemoteList>, SyncError>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn create_list<'a>(&'a self, _name: &'a str) -> BoxFut<'a, Result<RemoteList, SyncError>> {
        Box::pin(async { Err(SyncError::unsupported("a webhook has no lists; switch it on for a list instead")) })
    }

    fn push<'a>(&'a self, _remote_list: &'a str, batch: &'a Batch) -> BoxFut<'a, Result<PushOutcome, SyncError>> {
        Box::pin(async move {
            self.send("list_changed", &body(batch, chrono::Utc::now())).await?;
            Ok(PushOutcome::all_done(batch))
        })
    }

    fn pull<'a>(&'a self, _remote_list: &'a str, _cursor: Option<&'a str>) -> BoxFut<'a, Result<Pulled, SyncError>> {
        Box::pin(async { Err(SyncError::unsupported("a webhook sends only")) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_is_the_incoming_webhooks() {
        // RFC 4231 test case 2
        assert_eq!(sign("Jefe", b"what do ya want for nothing?"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }
}
