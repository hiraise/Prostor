//! The delivery side of outgoing webhooks (AUT-102, plan §8.5). A rule queues deliveries
//! through `ctx.webhook`; the engine's apply step enqueues one job per address on the
//! transaction's own connection — the transactional outbox — so a rollback drops them and a
//! commit is what sends. Each job posts its payload once and answers failure with
//! [`JobError::Retry`]: the runner gives it three retries with backoff. Ordering is not
//! guaranteed and every attempt is logged per delivery to the rule log (AUT-115's console).
//!
//! The token never rides the job's payload: a secret setting crosses as its key and is
//! unsealed here, at delivery time, so the `jobs` table holds no credential (AUT-054).

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use prostor_domain::{Actor, ProjectId};
use prostor_store::PgPool;
use prostor_store::automation as store;
use prostor_store::jobs::{Enqueue, JobError, JobKind};
use sqlx::PgConnection;

use super::http::{self, Body};

/// The header the shared token rides in when the rule names none (§8.5).
pub const TOKEN_HEADER: &str = "x-prostor-token";

/// The shortest a shared token may be (§8.5): shorter fails the delivery, not the rule —
/// the run has long committed by the time the job first fires.
pub const TOKEN_MIN: usize = 32;

/// One delivery the queue carries from `ctx.webhook` to the engine's apply step.
#[derive(Debug, Clone, PartialEq)]
pub struct WebhookQueued {
    pub url: String,
    pub header: String,
    pub token: Option<WebhookToken>,
    pub event: String,
    pub payload: Json,
}

/// The token as the rule spoke it: spelled out, or the setting it lives in.
#[derive(Debug, Clone, PartialEq)]
pub enum WebhookToken {
    Plain(String),
    Setting(String),
}

/// One outgoing delivery (§8.5): `automation.webhook`. `module`, `set` and `project` name the
/// rule the log lines answer to and the attachment a delivery still requires; `token_key` is
/// the secret setting to unseal, when the token was one.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookDelivery {
    pub module: i64,
    pub set: i64,
    pub project: ProjectId,
    pub url: String,
    pub header: String,
    pub token_key: Option<String>,
    pub token: Option<String>,
    pub event: String,
    pub payload: Json,
}

impl JobKind for WebhookDelivery {
    const KIND: &'static str = "automation.webhook";
    /// One attempt and three retries (§8.5).
    const MAX_ATTEMPTS: i32 = 4;
}

/// How long one delivery may take, connect and body together (§8.5).
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Enqueues one delivery inside the caller's — the engine's — transaction: the outbox proper.
/// The system account initiates, nobody is notified, and the unique key keeps the fixpoint's
/// re-runs from doubling a delivery: one queued or running job per issue, event and address.
pub async fn enqueue(
    conn: &mut PgConnection,
    queued: &WebhookQueued,
    set: i64,
    module: i64,
    issue: i64,
    project: ProjectId,
) -> Result<(), sqlx::Error> {
    let (token_key, token) = match &queued.token {
        Some(WebhookToken::Setting(key)) => (Some(key.clone()), None),
        Some(WebhookToken::Plain(text)) => (None, Some(text.clone())),
        None => (None, None),
    };
    let job = WebhookDelivery {
        module,
        set,
        project,
        url: queued.url.clone(),
        header: queued.header.clone(),
        token_key,
        token,
        event: queued.event.clone(),
        payload: queued.payload.clone(),
    };
    prostor_store::jobs::enqueue(
        conn,
        &job,
        Enqueue {
            initiator: Actor::System,
            unique_key: Some(format!(
                "automation.webhook:{issue}:{}:{}",
                job.event,
                url_key(&job.url)
            )),
            priority: 0,
            run_at: None,
        },
    )
    .await?;
    Ok(())
}

/// A bounded key of the address: the first eight bytes of its SHA-256, as hex.
fn url_key(url: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(url.as_bytes());
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The job: posts the payload once. A delivery whose set came off the project — or whose
/// module went off there — ends quietly: the configuration asked for silence, and retrying
/// would not change it.
pub async fn deliver(pool: &PgPool, job: WebhookDelivery) -> Result<(), JobError> {
    let mut conn = pool.acquire().await?;
    let modules = store::modules(&mut *conn, job.set).await?;
    if !modules.iter().any(|module| module.id == job.module) {
        return Ok(());
    }
    let attached = store::attachments(&mut *conn, job.set)
        .await?
        .into_iter()
        .any(|(project, archived)| project == job.project && !archived);
    let enabled = store::module_states(&mut *conn, job.project, &[job.set])
        .await?
        .into_iter()
        .any(|state| state.module_id == job.module && state.enabled);
    if !attached || !enabled {
        return Ok(());
    }
    // The token opens here and stays in this frame: a plain one the script spelled out, or
    // the secret setting the rule named, unsealed with the instance key.
    let mut headers: Vec<(String, String)> = Vec::new();
    let token = match (&job.token_key, &job.token) {
        (Some(key), _) => open_secret(&mut conn, job.set, job.project, key).await?,
        (None, Some(text)) => Some(text.clone()),
        (None, None) => None,
    };
    if let Some(token) = token {
        if token.chars().count() < TOKEN_MIN {
            note(
                &mut conn,
                &job,
                "error",
                &format!(
                    "webhook {}: the token is shorter than {TOKEN_MIN} characters; not delivered",
                    job.event
                ),
            )
            .await?;
            return Ok(());
        }
        headers.push((job.header.clone(), token));
    }
    let shared = http::shared().ok_or_else(|| {
        JobError::Fail("this instance has no outbound HTTP client registered".to_owned())
    })?;
    if let Err(refused) = http::guard("POST", &job.url, shared.allow_private) {
        note(
            &mut conn,
            &job,
            "error",
            &format!("webhook {}: {refused}", job.event),
        )
        .await?;
        return Err(JobError::Fail(refused));
    }
    let bytes = serde_json::to_vec(&job.payload)
        .map_err(|error| JobError::Fail(format!("the payload does not serialize: {error}")))?;
    let answer = http::call(
        shared,
        http::Call {
            method: "POST".to_owned(),
            url: job.url.clone(),
            headers,
            body: Body::Text {
                content_type: "application/json".to_owned(),
                bytes,
            },
            timeout: TIMEOUT,
            budget: 64 * 1024,
        },
    )
    .await;
    match answer {
        Ok(answer) if (200..300).contains(&answer.status) => {
            note(
                &mut conn,
                &job,
                "info",
                &format!(
                    "webhook {} delivered to {}: HTTP {}",
                    job.event, job.url, answer.status
                ),
            )
            .await?;
            Ok(())
        }
        Ok(answer) => {
            note(
                &mut conn,
                &job,
                "error",
                &format!(
                    "webhook {} to {} answered HTTP {}; will retry",
                    job.event, job.url, answer.status
                ),
            )
            .await?;
            Err(JobError::Retry(format!(
                "the address answered HTTP {}",
                answer.status
            )))
        }
        Err(error) => {
            note(
                &mut conn,
                &job,
                "error",
                &format!(
                    "webhook {} to {} failed: {error}; will retry",
                    job.event, job.url
                ),
            )
            .await?;
            Err(JobError::Retry(error))
        }
    }
}

/// One line of this delivery in the rule log (AUT-115's console shows it).
async fn note(
    conn: &mut PgConnection,
    job: &WebhookDelivery,
    level: &str,
    message: &str,
) -> Result<(), JobError> {
    store::append_log(conn, job.set, job.module, Some(job.project), level, message).await?;
    Ok(())
}

/// Unseals one secret setting of the set and project, with the instance key: `None` when the
/// setting is gone or this instance cannot open it.
async fn open_secret(
    conn: &mut PgConnection,
    set: i64,
    project: ProjectId,
    key: &str,
) -> Result<Option<String>, JobError> {
    let rows = store::settings_all(conn, set, project).await?;
    let scope = rows
        .into_iter()
        .find(|row| row.key == key)
        .and_then(|row| row.sealed);
    let Some((scope, sealed)) = scope else {
        return Ok(None);
    };
    let Some(instance_key) = super::secret_key() else {
        return Ok(None);
    };
    Ok(instance_key.open(&super::setting_name(set, scope, key), &sealed))
}
