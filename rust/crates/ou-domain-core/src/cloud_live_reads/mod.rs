//! Live reads of a cloud account, on the server (Node's
//! `Server/Utils/CloudConnection/CloudLiveRead.ts`).
//!
//! The cloud catalog's reads (`describe`, `recent-events`, `target-health`, `quota-usage`,
//! `read-logs`) run here, through the account's existing read-only cloud connection, so an
//! investigation reads the cloud as it is now - not only OneUptime's copy from up to ten minutes
//! ago - without the Cloud AI agent. One read, in order:
//!
//! 1. The command is read with the account's cloud's catalog grammar; anything that is not one
//!    of the reads that run here is refused, and the answer names the read by the catalog's
//!    canonical command.
//! 2. The account is loaded (pinned to the project and to the cloud its type is in).
//!    `read-logs` is refused unless someone let AI read the account's logs - log lines can hold
//!    customer data. An account no connection reads cannot be read live.
//! 3. The resource must be in the account: its id names the account, or the account's inventory
//!    lists it.
//! 4. The connection is loaded and must still read the account.
//! 5. At most [`CLOUD_LIVE_READS_PER_MINUTE`] live reads a minute per account, and a budget of
//!    [`CLOUD_LIVE_READ_MAX_REQUESTS`] requests in [`CLOUD_LIVE_READ_MAX_DURATION`] for the read.
//! 6. The cloud's reader reads, and its answer is cut to [`CLOUD_LIVE_READ_MAX_OUTPUT_CHARS`] at
//!    a line, the connection's secrets and the generic secret and personal-data rules redacted,
//!    and a closing `tool_result` tag defused.
//!
//! It never fails: every failure is an outcome with `ok: false` and a reason an operator can act
//! on - a missing permission is named, with the setup command that adds it - with the
//! connection's secrets redacted.
//!
//! Each cloud has its reader: AWS ([`aws`]), Azure ([`azure`]) and Google Cloud ([`gcp`]).

pub mod aws;
pub mod aws_xml;
pub mod azure;
pub mod format;
pub mod gcp;

use crate::cloud_costs::records::ReadError;
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Utc};
use format::{live_text, slice_whole, utf16_len};
use ou_cache::AtomicCacheBackend;
use ou_resource_policy::cloud_catalog::{
    is_same_cloud_resource_id, parse_cloud_command, CloudCommandKind, CloudOperationRunsOn,
    CloudProvider, ParsedCloudCommand, ParsedCloudResource, CLOUD_OPERATIONS, CLOUD_PROGRAM,
};
use ou_resource_policy::types::AiResourceType;
use ou_resource_policy::{render_resource_display_command, tokenize_resource_command};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// One read's budget: requests, and how long it may take.
pub const CLOUD_LIVE_READ_MAX_REQUESTS: u32 = 20;
pub const CLOUD_LIVE_READ_MAX_DURATION: Duration = Duration::from_secs(25);
/// The longest answer handed back; a longer one is cut at a line.
pub const CLOUD_LIVE_READ_MAX_OUTPUT_CHARS: usize = 64 * 1024;
/// At most this many live reads of one account a minute (`CloudLiveReadRateLimit`).
pub const CLOUD_LIVE_READS_PER_MINUTE: u64 = 30;

pub const CLOUD_LIVE_READ_LOGS_OFF_MESSAGE: &str = "AI may not read this account's logs. A person can allow it with \"Let AI read this account's logs during investigations\", under Advanced in the account's setup: Let AI fix problems on its Overview, or Change on its AI agent page.";

const REDACTED: &str = "[REDACTED]";
const RATE_LIMIT_NAMESPACE: &str = "cloud-live-read";
const RATE_LIMIT_WINDOW_MS: i64 = 60 * 1000;

fn truncation_note() -> String {
    format!(
        "… (cut at {} KB: ask for less with --limit, --hours or --minutes to read the rest)",
        CLOUD_LIVE_READ_MAX_OUTPUT_CHARS / 1024
    )
}

/// One live read to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveReadRequest {
    pub project_id: Uuid,
    pub resource_type: AiResourceType,
    /// The `CloudAccount` row's id.
    pub cloud_account_id: Uuid,
    pub command: String,
}

/// What one live read returned (`CloudLiveReadOutcome`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveReadOutcome {
    pub ok: bool,
    /// The command as read (the catalog's canonical form).
    pub display_command: String,
    /// The answer, for the model; "" when the read failed.
    pub output: String,
    pub error_message: Option<String>,
    pub redaction_count: u64,
    pub is_truncated: bool,
}

/// The generic secret and personal-data rules a model's text goes through
/// (`ToolResultSerializer.redact`): the text, and how many it redacted.
pub type GenericRedactor = Arc<dyn Fn(&str) -> (String, u64) + Send + Sync>;

/// What a live read reads with.
#[derive(Clone)]
pub struct LiveReadDeps {
    pub pool: PgPool,
    pub clouds: Clouds,
    /// The shared cache the per-account limit is counted in; in this process without one.
    pub cache: Option<Arc<dyn AtomicCacheBackend>>,
    pub encryption_secret: String,
    pub previous_encryption_secret: Option<String>,
    pub redact_generic: GenericRedactor,
    pub max_requests: u32,
    pub max_duration: Duration,
}

impl std::fmt::Debug for LiveReadDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveReadDeps")
            .field("max_requests", &self.max_requests)
            .field("max_duration", &self.max_duration)
            .finish_non_exhaustive()
    }
}

/// The resource as the account's inventory last listed it (`CloudLiveReadInventoryRow`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InventoryRow {
    pub name: String,
    /// The provider's type: `AWS::ECS::Service`, `Microsoft.Web/sites`, `cloud_run_revision`.
    pub resource_type: String,
    pub region: String,
    pub properties: Map<String, Value>,
    pub tags: Map<String, Value>,
    /// When the inventory last listed it; `None` for a resource found from its metrics.
    pub inventoried_at: Option<DateTime<Utc>>,
}

/// What one read reads (`CloudLiveReadTarget`).
#[derive(Debug, Clone)]
pub struct LiveReadTarget {
    pub command: ParsedCloudCommand,
    pub resource: ParsedCloudResource,
    /// The AWS account id, the Azure subscription id or the Google Cloud project id.
    pub account_id: String,
    pub inventory: Option<InventoryRow>,
}

/// Why a read failed (`CloudLiveReadError`, `LlmProviderError`, `CloudReadBudgetSpent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveReadFailure {
    /// The read does not apply here (what does is said).
    Refused(String),
    /// The connection may not make a call the read needs.
    Permission {
        permission: Option<String>,
        message: String,
    },
    /// The cloud has no such resource.
    NotFound(String),
    /// The read's budget ran out.
    BudgetSpent,
    /// The cloud's client failed (a refused credential, a throttled or failed call).
    Cloud(CloudError),
}

impl From<ReadError> for LiveReadFailure {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::BudgetSpent => Self::BudgetSpent,
            ReadError::Cloud(error) => Self::Cloud(error),
        }
    }
}

impl From<CloudError> for LiveReadFailure {
    fn from(error: CloudError) -> Self {
        Self::Cloud(error)
    }
}

/// What recognises a failure that means the cloud has no such resource, and says so.
pub type NotFoundRecogniser<'a> = Option<&'a (dyn Fn(&CloudError) -> Option<String> + Sync)>;

/// `callCloud`: one call of a read, made - a refused permission becomes a failure that names the
/// permission the call needs, and a failure `not_found` recognises becomes a not-found one.
pub fn called<T>(
    permission: &str,
    not_found: NotFoundRecogniser<'_>,
    result: Result<T, ReadError>,
) -> Result<T, LiveReadFailure> {
    match result {
        Ok(value) => Ok(value),
        Err(ReadError::BudgetSpent) => Err(LiveReadFailure::BudgetSpent),
        Err(ReadError::Cloud(error)) => {
            if error.kind == FailureKind::Permission {
                return Err(LiveReadFailure::Permission {
                    permission: Some(permission.to_string()),
                    message: error.message,
                });
            }
            if let Some(missing) = not_found.and_then(|recognise| recognise(&error)) {
                return Err(LiveReadFailure::NotFound(missing));
            }
            Err(LiveReadFailure::Cloud(error))
        }
    }
}

/// The catalog operations that run here, on the server (`getCloudServerReadNames`).
pub fn server_read_names() -> Vec<&'static str> {
    CLOUD_OPERATIONS
        .iter()
        .filter(|operation| operation.runs_on == CloudOperationRunsOn::Server)
        .map(|operation| operation.name)
        .collect()
}

/// `capCloudLiveReadOutput`: an answer cut to `max_chars` at the last line break that fits,
/// with a note saying it was cut, so no line - and no secret on one - is cut in half.
pub fn cap_output(text: &str, max_chars: usize) -> (String, bool) {
    if utf16_len(text) <= max_chars {
        return (text.to_string(), false);
    }
    let note = truncation_note();
    let room = max_chars.saturating_sub(utf16_len(&note) + 1);
    let within = slice_whole(text, room + 1);
    let kept = match within.rfind('\n').filter(|at| *at > 0) {
        Some(at) => &text[..at],
        None => slice_whole(text, room),
    };
    (format!("{kept}\n{note}"), true)
}

/// `defuseToolResultClose`: nothing left that closes the `tool_result` the answer is framed in
/// (`</tool_result` becomes `<\/tool_result`), the tag compared without regard to case.
pub fn defuse_tool_result_close(text: &str) -> String {
    const TAG: &str = "</tool_result";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let candidate = &rest[at..];
        let closes = candidate
            .get(..TAG.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(TAG));
        if closes {
            out.push_str("<\\/");
            rest = &candidate[2..];
        } else {
            out.push('<');
            rest = &candidate[1..];
        }
    }
    out.push_str(rest);
    out
}

/// The 12-digit account a role ARN is in, or "".
pub fn account_of_role_arn(role_arn: &str) -> String {
    let account = role_arn.split(':').nth(4).unwrap_or_default();
    if account.len() == 12 && account.bytes().all(|b| b.is_ascii_digit()) {
        account.to_string()
    } else {
        String::new()
    }
}

fn refusal(display_command: &str, message: impl Into<String>) -> LiveReadOutcome {
    LiveReadOutcome {
        ok: false,
        display_command: display_command.to_string(),
        output: String::new(),
        error_message: Some(message.into()),
        redaction_count: 0,
        is_truncated: false,
    }
}

/// The account the read reads.
#[derive(Debug, Clone)]
struct Account {
    account_id: String,
    name: Option<String>,
    cloud_connection_id: Option<Uuid>,
    is_ai_log_read_enabled: bool,
}

/// The connection that reads it.
#[derive(Debug, Clone)]
pub(crate) struct Connection {
    id: Uuid,
    project_id: Uuid,
    pub(crate) provider: String,
    config: Option<Value>,
    secrets_text: String,
    pub(crate) is_enabled: bool,
    pub(crate) pull_state: Map<String, Value>,
}

impl Connection {
    /// Its settings, with its secrets opened by `encryption_secret` or the one before it.
    pub(crate) fn settings(
        &self,
        encryption_secret: &str,
        previous_encryption_secret: Option<&str>,
    ) -> Result<ConnectionSettings, CloudError> {
        ConnectionSettings::from_row(
            self.project_id,
            self.id,
            &self.provider,
            self.config.as_ref(),
            &self.secrets_text,
            encryption_secret,
            previous_encryption_secret,
        )
    }
}

async fn read_account(
    pool: &PgPool,
    project_id: Uuid,
    account_id: Uuid,
    provider: CloudProvider,
) -> Result<Option<Account>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "accountId", "name", "cloudConnectionId", "isAiLogReadEnabled"
             FROM "CloudAccount"
            WHERE "_id" = $1 AND "projectId" = $2 AND "provider" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(account_id)
    .bind(project_id)
    .bind(provider.key())
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Account {
        account_id: row
            .try_get::<Option<String>, _>("accountId")?
            .unwrap_or_default(),
        name: row.try_get("name")?,
        cloud_connection_id: row.try_get("cloudConnectionId")?,
        is_ai_log_read_enabled: row
            .try_get::<Option<bool>, _>("isAiLogReadEnabled")?
            .unwrap_or(false),
    }))
}

/// A connection of the project; none when it is gone.
pub(crate) async fn read_connection(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<Option<Connection>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "provider", "config", "secrets"::text AS "secrets",
                  "isEnabled", "pullState"
             FROM "CloudConnection"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Connection {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        provider: row
            .try_get::<Option<String>, _>("provider")?
            .unwrap_or_default(),
        config: row.try_get("config")?,
        secrets_text: row
            .try_get::<Option<String>, _>("secrets")?
            .unwrap_or_default(),
        is_enabled: row
            .try_get::<Option<bool>, _>("isEnabled")?
            .unwrap_or(false),
        pull_state: row
            .try_get::<Option<Value>, _>("pullState")?
            .and_then(|state| state.as_object().cloned())
            .unwrap_or_default(),
    }))
}

/// `findInventoryRow`: the resource's row in the account's inventory - a live Cloud Resource of
/// the same project, cloud and account with this provider id (Azure's compared
/// case-insensitively) - or `None`.
async fn find_inventory_row(
    pool: &PgPool,
    project_id: Uuid,
    provider: CloudProvider,
    account_id: &str,
    resource_id: &str,
) -> Result<Option<InventoryRow>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "name", "providerResourceId", "cloudResourceType", "cloudRegion",
                  "cloudProperties", "cloudTags", "inventoriedAt"
             FROM "CloudResource"
            WHERE "projectId" = $1 AND "cloudProvider" = $2 AND "cloudAccountId" = $3
              AND ("providerResourceId" = $4 OR ($5 AND LOWER("providerResourceId") = LOWER($4)))
              AND "isArchived" = false AND "deletedAt" IS NULL
            LIMIT 1"#,
    )
    .bind(project_id)
    .bind(provider.key())
    .bind(account_id)
    .bind(resource_id)
    .bind(provider == CloudProvider::Azure)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let listed: Option<String> = row.try_get("providerResourceId")?;
    if listed.as_deref().is_some_and(|listed| {
        !listed.is_empty() && !is_same_cloud_resource_id(provider, listed, resource_id)
    }) {
        return Ok(None);
    }
    let object = |value: Option<Value>| {
        value
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    };
    Ok(Some(InventoryRow {
        name: row
            .try_get::<Option<String>, _>("name")?
            .unwrap_or_default(),
        resource_type: row
            .try_get::<Option<String>, _>("cloudResourceType")?
            .unwrap_or_default(),
        region: row
            .try_get::<Option<String>, _>("cloudRegion")?
            .unwrap_or_default(),
        properties: object(row.try_get("cloudProperties")?),
        tags: object(row.try_get("cloudTags")?),
        inventoried_at: row.try_get("inventoriedAt")?,
    }))
}

/// `isInAccount`: its id names the account (an Azure subscription id compared without regard to
/// case), or the account's inventory lists it.
fn is_in_account(
    provider: CloudProvider,
    resource: &ParsedCloudResource,
    account_id: &str,
    is_in_inventory: bool,
) -> bool {
    if is_in_inventory {
        return true;
    }
    let named = resource.account_id.trim();
    if named.is_empty() {
        return false;
    }
    if provider == CloudProvider::Azure {
        named.to_lowercase() == account_id.trim().to_lowercase()
    } else {
        named == account_id.trim()
    }
}

/// Takes one read of the account's minute (`CloudLiveReadRateLimit.take`): in the shared cache,
/// where every replica counts against the same window, else in this process.
async fn take_live_read(deps: &LiveReadDeps, cloud_account_id: Uuid, now_ms: i64) -> bool {
    let window = now_ms.div_euclid(RATE_LIMIT_WINDOW_MS);
    if let Some(cache) = deps.cache.as_ref() {
        let key = format!("{RATE_LIMIT_NAMESPACE}-{cloud_account_id}:{window}");
        match cache
            .increment_if_below(&key, 1, CLOUD_LIVE_READS_PER_MINUTE, Duration::from_secs(120))
            .await
        {
            Ok(count) => return count.is_some(),
            Err(error) => tracing::debug!(
                "Cloud live reads of account {cloud_account_id} are counted in this process: the cache could not be reached ({error})."
            ),
        }
    }
    deps.clouds
        .app_service_reads
        .lock()
        .take_local(&cloud_account_id.to_string(), now_ms)
}

/// Every secret value of the connection: its secret settings, and on their own the private key
/// and key id inside a Google service account key.
fn secret_values_of(settings: &ConnectionSettings) -> Vec<String> {
    let mut values: Vec<String> = settings
        .secrets
        .values()
        .filter_map(|value| match value {
            Value::String(text) if text.trim().len() >= 4 => Some(text.trim().to_string()),
            _ => None,
        })
        .collect();
    let key = settings.secret_text("serviceAccountJson");
    if let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(&key) {
        for field in ["private_key", "private_key_id"] {
            if let Some(Value::String(value)) = parsed.get(field) {
                if value.chars().count() >= 8 {
                    values.push(value.clone());
                }
            }
        }
    }
    values
}

/// `redact`: the text with the connection's secrets, and the rules an agent's output goes
/// through, redacted - and how many were.
fn redact(
    deps: &LiveReadDeps,
    text: &str,
    secrets: &[String],
    resource_type: AiResourceType,
) -> (String, u64) {
    let mut text = text.to_string();
    let mut count = 0u64;
    for secret in secrets {
        if secret.chars().count() < 4 {
            continue;
        }
        let found = text.matches(secret.as_str()).count();
        if found > 0 {
            count += found as u64;
            text = text.replace(secret.as_str(), REDACTED);
        }
    }
    let structured = ou_command_redaction::resource::redact_resource_command_output_with_count(
        resource_type,
        CLOUD_PROGRAM,
        &text,
    );
    let (generic, generic_count) = (deps.redact_generic)(&structured.text);
    (
        generic,
        count + structured.redaction_count as u64 + generic_count,
    )
}

/// `answer`: cut first, at a line, so the redaction reads at most the cap; cut again if a
/// redaction lengthened a line.
fn answer(
    deps: &LiveReadDeps,
    display_command: &str,
    text: &str,
    secrets: &[String],
    resource_type: AiResourceType,
) -> LiveReadOutcome {
    let (capped, was_cut) = cap_output(text, CLOUD_LIVE_READ_MAX_OUTPUT_CHARS);
    let (redacted, count) = redact(deps, &capped, secrets, resource_type);
    let (recapped, recut) = cap_output(
        &defuse_tool_result_close(&redacted),
        CLOUD_LIVE_READ_MAX_OUTPUT_CHARS,
    );
    LiveReadOutcome {
        ok: true,
        display_command: display_command.to_string(),
        output: recapped,
        error_message: None,
        redaction_count: count,
        is_truncated: was_cut || recut,
    }
}

/// How the cloud's connection setup is named in a refusal.
fn setup_hint(provider: Option<CloudProvider>) -> &'static str {
    match provider {
        Some(CloudProvider::Gcp) => gcp::GCP_LIVE_READ_SETUP_HINT,
        Some(CloudProvider::Aws) => aws::AWS_LIVE_READ_SETUP_HINT,
        Some(CloudProvider::Azure) => azure::AZURE_LIVE_READ_SETUP_HINT,
        None => "Run the cloud connection's setup command again: it adds the read permissions live reads use.",
    }
}

/// `describeFailure`: why a read failed, in words an operator can act on, secrets redacted.
fn describe_failure(
    deps: &LiveReadDeps,
    failure: &LiveReadFailure,
    provider: Option<CloudProvider>,
    kind: Option<&CloudCommandKind>,
    secrets: &[String],
    resource_type: AiResourceType,
) -> String {
    let cloud = provider.map_or("The cloud", CloudProvider::name);
    let catalog_permissions = kind
        .filter(|kind| !kind.permissions.is_empty())
        .map(|kind| kind.permissions.join(", "))
        .unwrap_or_else(|| "the read permission this read needs".to_string());
    let said = |message: &str| {
        let shown = live_text(message, 400, false);
        if shown.is_empty() {
            String::new()
        } else {
            format!(" ({cloud} said: {shown})")
        }
    };
    let message = match failure {
        LiveReadFailure::Permission {
            permission,
            message,
        } => format!(
            "{cloud} refused the read: the account's cloud connection may not call {}, which this read needs. {}{}",
            permission.clone().unwrap_or_else(|| catalog_permissions.clone()),
            setup_hint(provider),
            said(message)
        ),
        LiveReadFailure::Refused(message) | LiveReadFailure::NotFound(message) => message.clone(),
        LiveReadFailure::BudgetSpent => {
            let seconds = deps.max_duration.as_secs_f64().round() as u64;
            format!(
                "The read stopped at its limit of {} request{} in {seconds} second{} before it finished. Ask for less (a smaller --limit, --hours or --minutes), or continue with OneUptime's stored copy (query_cloud_resource).",
                deps.max_requests,
                if deps.max_requests == 1 { "" } else { "s" },
                if seconds == 1 { "" } else { "s" }
            )
        }
        LiveReadFailure::Cloud(error) => match error.kind {
            FailureKind::Permission => format!(
                "{cloud} refused the read: the account's cloud connection may not call {catalog_permissions}, which this read needs. {}{}",
                setup_hint(provider),
                said(&error.message)
            ),
            // Never "credential: ..." - the output redaction reads that as a secret.
            FailureKind::Authentication => format!(
                "{cloud} did not let the account's cloud connection sign in. {} Check the connection: run its setup command again and paste what it prints.",
                error.message
            ),
            FailureKind::RateLimited => format!(
                "{cloud} asked OneUptime to slow down, so the read stopped: {} Read again in a minute.",
                error.message
            ),
            FailureKind::Settings => format!(
                "The account's cloud connection cannot be read: {}",
                error.message
            ),
            _ => error.message.clone(),
        },
    };
    let scrubbed = crate::cloud_savings::cloud::scrub(
        &message,
        &secrets.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    redact(deps, &scrubbed, secrets, resource_type).0
}

/// One live read of the account. Never fails: every failure is an outcome with `ok: false`
/// and a reason.
pub async fn run(deps: &LiveReadDeps, request: &LiveReadRequest) -> LiveReadOutcome {
    let mut display_command = request.command.clone();
    let Some(provider) = CloudProvider::of(request.resource_type) else {
        return refusal(
            &display_command,
            "This resource is not a cloud account, so it has no live cloud reads.",
        );
    };
    let argv = match tokenize_resource_command(&request.command) {
        Ok(argv) => argv,
        Err(reason) => return refusal(&display_command, reason),
    };
    let command = match parse_cloud_command(provider, &argv) {
        Ok(command) => command,
        Err(reason) => {
            return refusal(
                &display_command,
                format!("The command is not a cloud read: {reason}."),
            )
        }
    };
    display_command = render_resource_display_command(
        &std::iter::once(CLOUD_PROGRAM.to_string())
            .chain(command.canonical_args.iter().cloned())
            .collect::<Vec<_>>(),
    );
    let Some(resource) = command
        .resource
        .clone()
        .filter(|_| command.operation.runs_on == CloudOperationRunsOn::Server)
    else {
        return refusal(
            &display_command,
            format!(
                "cloud {} is not a live read: the reads that run on OneUptime are {}.",
                command.operation.name,
                server_read_names().join(", ")
            ),
        );
    };
    let kind = command.kind_spec.clone();
    let mut secrets: Vec<String> = Vec::new();
    let failed = |failure: LiveReadFailure, secrets: &[String]| LiveReadOutcome {
        ok: false,
        display_command: display_command.clone(),
        output: String::new(),
        error_message: Some(describe_failure(
            deps,
            &failure,
            Some(provider),
            Some(&kind),
            secrets,
            request.resource_type,
        )),
        redaction_count: 0,
        is_truncated: false,
    };
    let internal = |error: sqlx::Error| {
        tracing::error!("A live read of a cloud account failed: {error}");
        refusal(
            &display_command,
            "The live read failed in OneUptime before the cloud answered.",
        )
    };

    let account = match read_account(
        &deps.pool,
        request.project_id,
        request.cloud_account_id,
        provider,
    )
    .await
    {
        Ok(Some(account)) if !account.account_id.is_empty() => account,
        Ok(_) => {
            return refusal(
                &display_command,
                format!(
                    "This {} account was not found in the project.",
                    provider.name()
                ),
            )
        }
        Err(error) => return internal(error),
    };
    let account_label = match account
        .name
        .as_deref()
        .filter(|name| *name != account.account_id)
    {
        Some(name) if !name.is_empty() => {
            format!(
                "\"{}\" ({})",
                live_text(name, 100, false),
                account.account_id
            )
        }
        _ => account.account_id.clone(),
    };
    if command.operation.name == "read-logs" && !account.is_ai_log_read_enabled {
        return refusal(&display_command, CLOUD_LIVE_READ_LOGS_OFF_MESSAGE);
    }
    let Some(connection_id) = account.cloud_connection_id else {
        return refusal(
            &display_command,
            format!("No cloud connection reads {account_label}, so it cannot be read live. Connect it under Cloud → Connect: live reads go through its read-only connection."),
        );
    };
    let inventory = match find_inventory_row(
        &deps.pool,
        request.project_id,
        provider,
        &account.account_id,
        &resource.id,
    )
    .await
    {
        Ok(row) => row,
        Err(error) => return internal(error),
    };
    if !is_in_account(
        provider,
        &resource,
        &account.account_id,
        inventory.is_some(),
    ) {
        return refusal(
            &display_command,
            format!(
                "{} is not in {account_label}: its id names {} and the account's inventory does not list it, so it is not read through this account's connection.",
                live_text(&resource.id, 300, false),
                if resource.account_id.is_empty() {
                    "no account".to_string()
                } else {
                    format!("another account ({})", resource.account_id)
                }
            ),
        );
    }
    let connection = match read_connection(&deps.pool, request.project_id, connection_id).await {
        Ok(Some(connection)) if connection.provider == provider.key() => connection,
        Ok(_) => {
            return refusal(
                &display_command,
                format!("The cloud connection that read {account_label} no longer exists, so it cannot be read live. Connect it again under Cloud → Connect."),
            )
        }
        Err(error) => return internal(error),
    };
    if !connection.is_enabled {
        return refusal(
            &display_command,
            format!("The cloud connection that reads {account_label} is turned off, so it cannot be read live. Turn the connection on to read it."),
        );
    }
    let now = chrono::Utc::now();
    if !take_live_read(deps, request.cloud_account_id, now.timestamp_millis()).await {
        return refusal(
            &display_command,
            format!("{account_label} has been read live {CLOUD_LIVE_READS_PER_MINUTE} times in the last minute, the most OneUptime reads one account. Read it again in a minute, or continue with OneUptime's stored copy (query_cloud_resource)."),
        );
    }
    let settings = match connection.settings(
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
    ) {
        Ok(settings) => settings,
        Err(error) => return failed(LiveReadFailure::Cloud(error), &secrets),
    };
    secrets.extend(secret_values_of(&settings));
    let target = LiveReadTarget {
        command,
        resource,
        account_id: account.account_id.clone(),
        inventory,
    };
    let budget = crate::cloud_costs::records::ReadBudget::new(deps.max_requests, deps.max_duration);
    let read = match provider {
        CloudProvider::Gcp => {
            let projects = if crate::cloud_costs::gcp::is_organization(&settings) {
                crate::cloud_costs::gcp::organization_projects(&connection.pull_state)
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect()
            } else {
                crate::cloud_costs::gcp::named_projects(&settings)
            };
            if !projects.is_empty() && !projects.contains(&target.account_id) {
                Err(not_read_by_connection(&target.account_id, "project"))
            } else {
                gcp::read(&deps.clouds, &settings, &target, &budget, now, &mut secrets).await
            }
        }
        CloudProvider::Azure => {
            let named =
                crate::cloud_savings::cloud::split_list(&settings.config_text("subscriptionIds"));
            let served = target.account_id.to_lowercase();
            if !named.is_empty() && !named.iter().any(|id| id.to_lowercase() == served) {
                Err(not_read_by_connection(&target.account_id, "subscription"))
            } else {
                azure::read(&deps.clouds, &settings, &target, &budget, now, &mut secrets).await
            }
        }
        CloudProvider::Aws => {
            read_aws(
                deps,
                &settings,
                &connection.pull_state,
                &target,
                &budget,
                now,
                &mut secrets,
            )
            .await
        }
    };
    match read {
        Ok(text) => answer(
            deps,
            &display_command,
            &text,
            &secrets,
            request.resource_type,
        ),
        Err(failure) => failed(failure, &secrets),
    }
}

/// `readAws`: the account held to what the connection reads - an organization's accounts it
/// last listed (or the role's own), else the one account it reads - then signed in to as the
/// connection says (a role it assumes with the project's external id in that account, or its
/// access key), and read.
async fn read_aws(
    deps: &LiveReadDeps,
    settings: &ConnectionSettings,
    pull_state: &Map<String, Value>,
    target: &LiveReadTarget,
    budget: &crate::cloud_costs::records::ReadBudget,
    now: chrono::DateTime<chrono::Utc>,
    secrets: &mut Vec<String>,
) -> Result<String, LiveReadFailure> {
    let account_id = target.account_id.as_str();
    let role_account = account_of_role_arn(&settings.config_text("roleArn"));
    let is_organization = crate::cloud_costs::aws::is_organization(settings);
    if is_organization {
        let listed = crate::cloud_costs::aws::organization_accounts(pull_state)
            .iter()
            .any(|(member, _)| member == account_id);
        if !listed && role_account != account_id {
            return Err(LiveReadFailure::Refused(format!(
                "The account's cloud connection reads an AWS Organization, and {account_id} is not one of the accounts it last listed, so it is not read through it."
            )));
        }
    } else {
        let reads = if settings.config_text("authMethod") == "aws-access-key" {
            pull_state
                .get("accounts")
                .and_then(Value::as_array)
                .and_then(|accounts| accounts.first())
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        } else {
            role_account
        };
        if !reads.is_empty() && reads != account_id {
            return Err(LiveReadFailure::Refused(format!(
                "The account's cloud connection reads AWS account {reads}, not {account_id}, so {account_id} is not read live through it."
            )));
        }
    }
    let region = target
        .resource
        .region
        .clone()
        .unwrap_or_else(|| "us-east-1".to_string());
    let call = match crate::cloud_savings::aws::sign_in(&deps.clouds, settings, &region, account_id)
        .await
    {
        Ok(call) => call,
        // A setting OneUptime refused before AWS was asked to sign in - a role that lets
        // OneUptime in without the project's external id, a server with no AWS identity -
        // is said as it is: AWS did not refuse anything.
        Err(error) if error.kind != FailureKind::Settings => {
            return Err(LiveReadFailure::Cloud(CloudError {
                message: format!(
                    "OneUptime could not sign in to the connection's role{}: {}",
                    if is_organization {
                        format!(" in account {account_id}")
                    } else {
                        String::new()
                    },
                    error.message
                ),
                kind: FailureKind::Authentication,
                status: error.status,
                body: error.body,
            }))
        }
        Err(error) => return Err(LiveReadFailure::Cloud(error)),
    };
    let keys = call.keys();
    secrets.push(keys.secret_access_key.clone());
    if let Some(token) = keys.session_token.as_ref() {
        secrets.push(token.clone());
    }
    aws::read(&deps.clouds, keys, target, budget, now).await
}

fn not_read_by_connection(account_id: &str, noun: &str) -> LiveReadFailure {
    LiveReadFailure::Refused(format!(
        "The account's cloud connection does not read the {noun} {account_id} any more, so it is not read live through it. Connect the {noun} again under Cloud → Connect."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use ou_resource_policy::cloud_catalog::parse_cloud_command;
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;

    #[test]
    fn an_answer_is_cut_at_a_line_and_never_closes_its_frame() {
        let text = ["a", "b", "c", "d"].map(|c| c.repeat(60)).join("\n");
        let (cut, was_cut) = cap_output(&text, 200);
        assert!(was_cut);
        assert!(cut.starts_with(&format!("{}\n…", "a".repeat(60))), "{cut}");
        assert!(cut.ends_with("to read the rest)"), "{cut}");
        assert!(!cut.contains("bbbb"), "a line is never cut in half: {cut}");
        assert_eq!(cap_output("short", 120), ("short".to_string(), false));
        assert_eq!(
            defuse_tool_result_close("x </TOOL_RESULT> y <b> </tool_result"),
            "x <\\/TOOL_RESULT> y <b> <\\/tool_result"
        );
        assert_eq!(
            account_of_role_arn("arn:aws:iam::123456789012:role/OneUptime"),
            "123456789012"
        );
        assert_eq!(account_of_role_arn("arn:aws:iam::12:role/x"), "");
        assert_eq!(
            server_read_names(),
            [
                "describe",
                "recent-events",
                "target-health",
                "quota-usage",
                "read-logs"
            ]
        );
    }

    #[tokio::test]
    async fn called_account_matching_secrets_redaction_and_failure_messages_cover_all_variants(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // From conversions & called()
        assert!(matches!(
            LiveReadFailure::from(ReadError::BudgetSpent),
            LiveReadFailure::BudgetSpent
        ));
        assert!(matches!(
            LiveReadFailure::from(ReadError::Cloud(CloudError::settings("bad"))),
            LiveReadFailure::Cloud(_)
        ));
        assert!(matches!(
            LiveReadFailure::from(CloudError::settings("bad")),
            LiveReadFailure::Cloud(_)
        ));
        assert_eq!(called("ec2:Describe", None, Ok(42)), Ok(42));
        assert!(matches!(
            called::<()>("ec2:Describe", None, Err(ReadError::BudgetSpent)),
            Err(LiveReadFailure::BudgetSpent)
        ));
        assert!(matches!(
            called::<()>(
                "ec2:Describe",
                None,
                Err(ReadError::Cloud(CloudError {
                    kind: FailureKind::Permission,
                    ..CloudError::settings("denied")
                }))
            ),
            Err(LiveReadFailure::Permission {
                permission: Some(ref p),
                ..
            }) if p == "ec2:Describe"
        ));
        let nf = |err: &CloudError| (err.status == Some(404)).then(|| "missing!".to_string());
        assert!(matches!(
            called::<()>(
                "ec2:Describe",
                Some(&nf),
                Err(ReadError::Cloud(CloudError::from_status("x", 404, "not found".into())))
            ),
            Err(LiveReadFailure::NotFound(ref m)) if m == "missing!"
        ));
        assert!(matches!(
            called::<()>(
                "ec2:Describe",
                Some(&nf),
                Err(ReadError::Cloud(CloudError::settings("other")))
            ),
            Err(LiveReadFailure::Cloud(_))
        ));

        // is_in_account across AWS / Azure / inventory
        let az_cmd = parse_cloud_command(
            CloudProvider::Azure,
            &[
                "cloud".into(),
                "describe".into(),
                "/subscriptions/ABCDEF12-3456-7890-ABCD-EF1234567890/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1".into(),
            ],
        )
        .map_err(|e| e.to_string())?;
        let az_res = az_cmd.resource.as_ref().ok_or("az resource")?;
        assert!(is_in_account(
            CloudProvider::Azure,
            az_res,
            "abcdef12-3456-7890-abcd-ef1234567890",
            false
        ));
        assert!(!is_in_account(
            CloudProvider::Azure,
            az_res,
            "00000000-0000-0000-0000-000000000000",
            false
        ));
        assert!(is_in_account(
            CloudProvider::Azure,
            az_res,
            "00000000-0000-0000-0000-000000000000",
            true
        ));
        let aws_cmd = parse_cloud_command(
            CloudProvider::Aws,
            &[
                "cloud".into(),
                "describe".into(),
                "arn:aws:ec2:us-east-1:123456789012:instance/i-12345678".into(),
            ],
        )
        .map_err(|e| e.to_string())?;
        let aws_res = aws_cmd.resource.as_ref().ok_or("aws resource")?;
        assert!(is_in_account(
            CloudProvider::Aws,
            aws_res,
            "123456789012",
            false
        ));
        assert!(!is_in_account(
            CloudProvider::Aws,
            aws_res,
            "999999999999",
            false
        ));

        // secret_values_of including GCP serviceAccountJson
        let sa_json = json!({
            "private_key": "-----BEGIN PRIVATE KEY-----LONGSECRET-----END PRIVATE KEY-----",
            "private_key_id": "keyid12345678"
        })
        .to_string();
        let settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "gcp".to_string(),
            config: Map::new(),
            secrets: Map::from_iter([
                ("clientSecret".into(), json!("my-client-secret")),
                ("short".into(), json!("ab")),
                ("serviceAccountJson".into(), json!(sa_json)),
            ]),
        };
        let secrets = secret_values_of(&settings);
        assert!(secrets.iter().any(|s| s == "my-client-secret"));
        assert!(secrets.iter().any(|s| s == "keyid12345678"));
        assert!(!secrets.iter().any(|s| s == "ab"));

        // describe_failure + answer + setup_hint + Debug on LiveReadDeps
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:5432/postgres")?;
        let deps = LiveReadDeps {
            pool,
            clouds: Clouds::local(
                "http://127.0.0.1:1",
                AwsKeys {
                    access_key_id: "k".to_string(),
                    secret_access_key: "s".to_string(),
                    session_token: None,
                },
            )?,
            cache: None,
            encryption_secret: "enc".to_string(),
            previous_encryption_secret: None,
            redact_generic: Arc::new(|s| (s.to_string(), 0)),
            max_requests: 1,
            max_duration: Duration::from_secs(1),
        };
        assert!(format!("{deps:?}").contains("max_requests"));
        assert!(setup_hint(Some(CloudProvider::Aws)).contains("AWS"));
        assert!(setup_hint(Some(CloudProvider::Azure)).contains("Azure"));
        assert!(setup_hint(Some(CloudProvider::Gcp)).contains("Google"));
        assert!(setup_hint(None).contains("setup command"));

        let out = answer(
            &deps,
            "cloud describe x",
            "leaked my-client-secret and </tool_result>",
            &secrets,
            AiResourceType::AwsAccount,
        );
        assert!(out.ok);
        assert!(!out.output.contains("my-client-secret"));
        assert!(out.output.contains("<\\/tool_result>"));
        assert!(out.redaction_count >= 1);

        let kind = &aws_cmd.kind_spec;
        for failure in [
            LiveReadFailure::Permission {
                permission: None,
                message: "secret my-client-secret".into(),
            },
            LiveReadFailure::Refused("refused".into()),
            LiveReadFailure::NotFound("gone".into()),
            LiveReadFailure::BudgetSpent,
            LiveReadFailure::Cloud(CloudError {
                kind: FailureKind::Permission,
                ..CloudError::settings("perm")
            }),
            LiveReadFailure::Cloud(CloudError {
                kind: FailureKind::Authentication,
                ..CloudError::settings("auth")
            }),
            LiveReadFailure::Cloud(CloudError {
                kind: FailureKind::RateLimited,
                ..CloudError::settings("slow")
            }),
            LiveReadFailure::Cloud(CloudError::settings("cfg")),
            LiveReadFailure::Cloud(CloudError {
                kind: FailureKind::Other,
                ..CloudError::settings("misc")
            }),
        ] {
            let msg = describe_failure(
                &deps,
                &failure,
                Some(CloudProvider::Aws),
                Some(kind),
                &secrets,
                AiResourceType::AwsAccount,
            );
            assert!(!msg.is_empty());
            assert!(!msg.contains("my-client-secret"));
        }
        assert!(not_read_by_connection("123", "account")
            .eq(&LiveReadFailure::Refused(
                "The account's cloud connection does not read the account 123 any more, so it is not read live through it. Connect the account again under Cloud → Connect.".into()
            )));

        // is_in_account & secret_values_of with GCP serviceAccountJson
        let gcp_settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "gcp".into(),
            config: Map::new(),
            secrets: Map::from_iter([(
                "serviceAccountJson".into(),
                json!(json!({
                    "private_key": "-----BEGIN PRIVATE KEY-----longsecret",
                    "private_key_id": "key-id-12345678"
                })
                .to_string()),
            )]),
        };
        let sv = secret_values_of(&gcp_settings);
        assert!(sv.iter().any(|s| s == "key-id-12345678"));

        assert!(is_in_account(
            CloudProvider::Aws,
            &aws_cmd.resource.clone().ok_or("res")?,
            "other",
            true
        ));
        let az_res = ParsedCloudResource {
            provider: CloudProvider::Azure,
            id: "/subscriptions/ABC/vm".into(),
            account_id: "ABC".into(),
            region: Some("eastus".into()),
            zone: None,
            kind: Some("vm"),
            parts: std::collections::BTreeMap::new(),
        };
        assert!(is_in_account(CloudProvider::Azure, &az_res, "abc", false));
        let empty_res = ParsedCloudResource {
            account_id: String::new(),
            ..az_res.clone()
        };
        assert!(!is_in_account(CloudProvider::Aws, &empty_res, "123", false));

        // take_live_read with LocalCacheBackend & without cache
        let cid = Uuid::new_v4();
        let deps_cached = LiveReadDeps {
            cache: Some(Arc::new(ou_cache::LocalCacheBackend::new(100))),
            ..deps
        };
        assert!(take_live_read(&deps_cached, cid, 1_700_000_000_000).await);

        // run() early refusals: non-cloud resource, bad tokenization, unknown command
        let non_cloud = run(
            &deps_cached,
            &LiveReadRequest {
                project_id: Uuid::new_v4(),
                resource_type: AiResourceType::Host,
                cloud_account_id: Uuid::new_v4(),
                command: "cloud describe x".into(),
            },
        )
        .await;
        assert!(!non_cloud.ok);

        let bad_quote = run(
            &deps_cached,
            &LiveReadRequest {
                project_id: Uuid::new_v4(),
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: Uuid::new_v4(),
                command: "cloud describe \"unterminated".into(),
            },
        )
        .await;
        assert!(!bad_quote.ok);

        let bad_cmd = run(
            &deps_cached,
            &LiveReadRequest {
                project_id: Uuid::new_v4(),
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: Uuid::new_v4(),
                command: "cloud nonsense".into(),
            },
        )
        .await;
        assert!(!bad_cmd.ok);

        // PG paths: read_account, read_connection, find_inventory_row, run() missing account & disabled connection
        let Some((_db, pg)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let acct_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'LiveReadP', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("lr-{}", pid.simple()))
        .execute(&pg)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'AWS Off', 'aws', '{}'::jsonb, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(conn_id)
        .bind(pid)
        .execute(&pg)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "projectId", "cloudConnectionId", "provider", "accountId", "name", "isAiLogReadEnabled", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, 'aws', '111122223333', 'Prod', FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(acct_id)
        .bind(pid)
        .bind(conn_id)
        .execute(&pg)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResource" (
                   "_id", "projectId", "cloudConnectionId", "name", "slug", "resourceIdentifier", "providerResourceId",
                   "cloudProvider", "cloudResourceType", "cloudRegion", "cloudAccountId",
                   "isArchived", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'i-1', $4, 'arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0',
                         'arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0',
                         'aws', 'AWS::EC2::Instance', 'us-east-1', '111122223333', FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(conn_id)
        .bind(format!("cr-{}", Uuid::new_v4().simple()))
        .execute(&pg)
        .await?;

        assert!(read_account(&pg, pid, acct_id, CloudProvider::Aws)
            .await?
            .is_some());
        assert!(read_account(&pg, pid, Uuid::new_v4(), CloudProvider::Aws)
            .await?
            .is_none());
        assert!(read_connection(&pg, pid, conn_id).await?.is_some());
        assert!(read_connection(&pg, pid, Uuid::new_v4()).await?.is_none());
        assert!(find_inventory_row(
            &pg,
            pid,
            CloudProvider::Aws,
            "111122223333",
            "arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0",
        )
        .await?
        .is_some());

        let pg_deps = LiveReadDeps {
            pool: pg,
            ..deps_cached
        };
        let missing_acct = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: Uuid::new_v4(),
                command:
                    "cloud describe arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0"
                        .into(),
            },
        )
        .await;
        assert!(!missing_acct.ok);

        let disabled_conn = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: acct_id,
                command:
                    "cloud describe arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0"
                        .into(),
            },
        )
        .await;
        assert!(!disabled_conn.ok);

        // read-logs refused when isAiLogReadEnabled = false
        let logs_off = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: acct_id,
                command: "cloud read-logs arn:aws:lambda:us-east-1:111122223333:function:demo"
                    .into(),
            },
        )
        .await;
        assert!(!logs_off.ok);
        assert!(logs_off
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("logs"));

        // Resource in another account -> !is_in_account refusal (both another account and no account)
        let other_acct_res = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: acct_id,
                command:
                    "cloud describe arn:aws:ec2:us-east-1:999988887777:instance/i-0123456789abcdef0"
                        .into(),
            },
        )
        .await;
        assert!(!other_acct_res.ok);
        assert!(other_acct_res
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("another account"));

        // Account with no cloudConnectionId -> refused
        let unlinked_acct = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudAccount" (
                   "_id", "projectId", "name", "provider", "accountId", "environment",
                   "isAiInvestigationEnabled", "isAiLogReadEnabled", "aiRemediationMode",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, '222233334444', 'aws', '222233334444', 'Production', TRUE, TRUE, 'Off', NOW(), NOW(), 1)"#,
        )
        .bind(unlinked_acct)
        .bind(pid)
        .execute(&pg_deps.pool)
        .await?;
        let no_conn = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: unlinked_acct,
                command:
                    "cloud describe arn:aws:ec2:us-east-1:222233334444:instance/i-0123456789abcdef0"
                        .into(),
            },
        )
        .await;
        assert!(!no_conn.ok);

        // Enable AWS connection with roleArn naming ANOTHER account -> hits read_aws non-org account mismatch!
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "isEnabled" = TRUE,
                   "config" = '{"roleArn":"arn:aws:iam::999988887777:role/OneUptime"}'::jsonb,
                   "secrets" = '{}'::jsonb
               WHERE "_id" = $1"#,
        )
        .bind(conn_id)
        .execute(&pg_deps.pool)
        .await?;
        let wrong_aws = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: acct_id,
                command:
                    "cloud describe arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0"
                        .into(),
            },
        )
        .await;
        assert!(!wrong_aws.ok);
        assert!(wrong_aws
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("999988887777"));

        // Switch AWS connection to org mode without listing 111122223333 -> hits read_aws org refusal!
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "config" = '{"readScope":"organization","roleArn":"arn:aws:iam::999988887777:role/Org"}'::jsonb,
                   "pullState" = '{"accounts":[]}'::jsonb
               WHERE "_id" = $1"#,
        )
        .bind(conn_id)
        .execute(&pg_deps.pool)
        .await?;
        let wrong_org = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: acct_id,
                command:
                    "cloud describe arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0"
                        .into(),
            },
        )
        .await;
        assert!(!wrong_org.ok);
        assert!(wrong_org
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("AWS Organization"));

        // Switch AWS connection to matching roleArn -> enters sign_in and hits Settings/Auth failure wrapping!
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "config" = '{"roleArn":"arn:aws:iam::111122223333:role/OneUptime"}'::jsonb
               WHERE "_id" = $1"#,
        )
        .bind(conn_id)
        .execute(&pg_deps.pool)
        .await?;
        let sign_in_err = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: acct_id,
                command:
                    "cloud describe arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0"
                        .into(),
            },
        )
        .await;
        assert!(!sign_in_err.ok);

        // GCP + Azure not_read_by_connection refusals
        let gcp_conn = Uuid::new_v4();
        let gcp_acct = Uuid::new_v4();
        let az_conn = Uuid::new_v4();
        let az_acct = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "createdAt", "updatedAt", "version")
               VALUES
                 ($1, $3, 'GCPConn', 'gcp', '{"projectIds":"other-proj"}'::jsonb, '{}'::jsonb, TRUE, NOW(), NOW(), 1),
                 ($2, $3, 'AzConn', 'azure', '{"subscriptionIds":"other-sub"}'::jsonb, '{}'::jsonb, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(gcp_conn)
        .bind(az_conn)
        .bind(pid)
        .execute(&pg_deps.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudAccount" (
                   "_id", "projectId", "cloudConnectionId", "name", "provider", "accountId", "environment",
                   "isAiInvestigationEnabled", "isAiLogReadEnabled", "aiRemediationMode",
                   "createdAt", "updatedAt", "version"
               ) VALUES
                 ($1, $5, $2, 'MyGCP', 'gcp', 'shop-prod', 'Production', TRUE, TRUE, 'Off', NOW(), NOW(), 1),
                 ($3, $5, $4, 'MyAz', 'azure', 'sub-1', 'Production', TRUE, TRUE, 'Off', NOW(), NOW(), 1)"#,
        )
        .bind(gcp_acct)
        .bind(gcp_conn)
        .bind(az_acct)
        .bind(az_conn)
        .bind(pid)
        .execute(&pg_deps.pool)
        .await?;
        let gcp_refused = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::GoogleCloudProject,
                cloud_account_id: gcp_acct,
                command: "cloud describe //compute.googleapis.com/projects/shop-prod/zones/us-central1-a/instances/vm1".into(),
            },
        )
        .await;
        assert!(!gcp_refused.ok);
        assert!(gcp_refused
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("shop-prod"));
        let az_refused = run(
            &pg_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AzureSubscription,
                cloud_account_id: az_acct,
                command: "cloud describe /subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1".into(),
            },
        )
        .await;
        assert!(!az_refused.ok);
        assert!(az_refused
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("sub-1"));

        // Closed pool triggers internal(sqlx::Error) closure cleanly
        let closed_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed_pool.close().await;
        let closed_deps = LiveReadDeps {
            pool: closed_pool,
            ..pg_deps
        };
        let internal_err = run(
            &closed_deps,
            &LiveReadRequest {
                project_id: pid,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: acct_id,
                command:
                    "cloud describe arn:aws:ec2:us-east-1:111122223333:instance/i-0123456789abcdef0"
                        .into(),
            },
        )
        .await;
        assert!(!internal_err.ok);
        assert!(internal_err
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("before the cloud answered"));
        Ok(())
    }
}
