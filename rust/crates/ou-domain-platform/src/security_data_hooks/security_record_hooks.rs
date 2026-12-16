//! Model hooks for security & data records whose required/computed columns
//! Node's services populate (`#14474`, `#14475`, `#14476`, `#14477`, `#14442`):
//! - `SecurityUserErasureRequest` (`SecurityUserErasureRequestService.ts`):
//!   validates `userToErase`/`reference`, computes `tokens` (`ScrubHashToken`),
//!   stamps `requestedAt`, `status = 'Pending'`, zeroed counters, and `requestedByUserId`.
//! - `DataStore` (`DataStoreService.ts`):
//!   validates `name`, stamps `storeKey`, `discoveredFrom`, `firstSeenAt`, `lastSeenAt`,
//!   `provider`/`family` defaults, and probe due timestamps.
//! - `SecurityBlocklistFeed` (`SecurityBlocklistFeedService.ts`):
//!   defaults `firewall`, `name`, `family`, normalizes/validates `allowedSourceAddresses`
//!   (IPv4 & IPv6 addresses/CIDRs separated by newlines, commas, or spaces), generates
//!   the 64-hex-char secret, stores keyed hash + `secretHint` + `secretMadeAt`, returns
//!   the one-time plaintext secret on create, refuses direct secret-column writes on
//!   update, and queues blocklist reconciliation.
//! - `SecurityBlockCloudWaf` (`SecurityBlockCloudWafService.ts`):
//!   resolves `cloudResourceId` -> `CloudResource` to fill `cloudConnectionId`,
//!   `cloudProvider`, `wafId`, `name`, `region`, and defaults `clientAddress`/`status`.
//! - `SecurityHunt` (`SecurityHuntService.ts`):
//!   computes `nextRunAt` from the hunt's schedule on create and update.
//! - `SecurityPlaybookRun` (`SecurityPlaybookRunService.ts`):
//!   populates `playbookName`, `trigger`, `steps`, initial `stepResults`, `status = 'Queued'`,
//!   and enqueues `SecurityPlaybooks:RunPlaybook`.

use super::common::{
    date_text, enqueue, id_of, now, object, person_of, select, table, text_of, truthy_text_of,
    worker_job, SecurityDataHookDeps,
};
use super::network_address_block::parse as parse_address_block;
use super::security_blocklist_jobs::queue_reconcile;
use super::security_case::{build_initial_step_results, RUN_PLAYBOOK_JOB_NAME};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_crypto::legacy_hash_bare;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::collections::HashSet;
use std::time::Duration as StdDuration;
use uuid::Uuid;

// ============================================================================
// ScrubHashToken & Erasure Token Derivation (SecurityUserErasureRequestService.ts)
// ============================================================================

const PROJECT_KEY_DERIVATION_LABEL: &str = "oneuptime-telemetry-scrub-hash";
const SCRUB_HASH_TOKEN_PREFIX: &str = "[HASHED:";
const SCRUB_HASH_TOKEN_SUFFIX: &str = "]";
const SCRUB_HASH_TOKEN_HEX_LEN: usize = 16;

/// Maximum length of a user value accepted by a `SecurityUserErasureRequest`.
pub const SECURITY_USER_ERASURE_MAX_USER_LENGTH: usize = 512;
/// Maximum length of a ticket/reference string on a `SecurityUserErasureRequest`.
pub const SECURITY_USER_ERASURE_MAX_REFERENCE_LENGTH: usize = 100;

/// Pure RFC 2104 HMAC-SHA256 over `sha2::Sha256`.
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        block[..32].copy_from_slice(&hashed);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= block[i];
        opad[i] ^= block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

/// Returns `true` if `text` is already a `[HASHED:<16 lowercase hex>]` scrub token.
pub fn is_erasure_token(text: &str) -> bool {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix(SCRUB_HASH_TOKEN_PREFIX) else {
        return false;
    };
    let Some(hex_part) = rest.strip_suffix(SCRUB_HASH_TOKEN_SUFFIX) else {
        return false;
    };
    hex_part.len() == SCRUB_HASH_TOKEN_HEX_LEN
        && hex_part
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns `true` if `text` looks like an email address (`local@domain.tld`).
pub fn is_email_address(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

/// Exact port of Node's `ScrubHashToken.ofValue` (`ScrubHashToken.ts`).
pub fn compute_scrub_hash_token(project_id: &str, value: &str, encryption_secret: &str) -> String {
    let pid = project_id.trim().to_ascii_lowercase();
    let project_key = hmac_sha256(
        encryption_secret.as_bytes(),
        format!("{PROJECT_KEY_DERIVATION_LABEL}:{pid}").as_bytes(),
    );
    let digest = hmac_sha256(&project_key, value.as_bytes());
    let digest_hex = hex::encode(digest);

    let mut chosen: Option<&str> = None;
    let mut offset = 0usize;
    while offset + SCRUB_HASH_TOKEN_HEX_LEN <= digest_hex.len() {
        let slice = &digest_hex[offset..offset + SCRUB_HASH_TOKEN_HEX_LEN];
        if !slice.bytes().all(|b| b.is_ascii_digit()) {
            chosen = Some(slice);
            break;
        }
        offset += SCRUB_HASH_TOKEN_HEX_LEN;
    }

    let hex_token = match chosen {
        Some(s) => s.to_string(),
        None => format!("f{}", &digest_hex[1..SCRUB_HASH_TOKEN_HEX_LEN]),
    };
    format!("{SCRUB_HASH_TOKEN_PREFIX}{hex_token}{SCRUB_HASH_TOKEN_SUFFIX}")
}

/// Exact port of Node's `getErasureSpellings` (`Types/SecurityEvent/SecurityUserErasure.ts`).
pub fn get_erasure_spellings(user: &str) -> Vec<String> {
    let typed = user.trim();
    if typed.is_empty()
        || typed.chars().count() > SECURITY_USER_ERASURE_MAX_USER_LENGTH
        || is_erasure_token(typed)
    {
        return Vec::new();
    }
    let mut out = vec![typed.to_string()];
    if is_email_address(typed) {
        let lower = typed.to_ascii_lowercase();
        if lower != typed {
            out.push(lower);
        }
    }
    out
}

/// Exact port of Node's `getErasureTokens` (`SecurityUserErasureRequestService.ts`).
pub fn get_erasure_tokens(project_id: &str, user: &str, encryption_secret: &str) -> Vec<String> {
    let typed = user.trim();
    if is_erasure_token(typed) {
        return vec![typed.to_string()];
    }
    let mut seen = HashSet::new();
    let mut tokens = Vec::new();
    for spelling in get_erasure_spellings(typed) {
        let tok = compute_scrub_hash_token(project_id, &spelling, encryption_secret);
        if seen.insert(tok.clone()) {
            tokens.push(tok);
        }
    }
    tokens
}

/// Model hooks for `SecurityUserErasureRequest` (`#14442`, `#14475`).
#[derive(Debug, Clone, Default)]
pub struct SecurityUserErasureRequestHooks;

#[derive(Debug)]
struct ErasureCreateCarry {
    tokens: Vec<String>,
    user_to_erase: Option<String>,
    requested_by_user_id: Option<String>,
}

#[async_trait]
impl ModelHooks for SecurityUserErasureRequestHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = id_of(&create_by.data, "projectId")
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| {
                DbError::BadData(
                    "An erasure request is filed in a project. Choose the project, then file it again.".to_string(),
                )
            })?;
        create_by
            .data
            .entry("projectId".to_string())
            .or_insert_with(|| json!(project_id));

        let typed = text_of(&create_by.data, "userToErase")
            .unwrap_or("")
            .trim()
            .to_string();
        if typed.is_empty() {
            return Err(DbError::BadData(
                "Enter the user ID, email address or token of the person to erase.".to_string(),
            ));
        }
        if typed.chars().count() > SECURITY_USER_ERASURE_MAX_USER_LENGTH {
            return Err(DbError::BadData(
                "That is longer than any user Security Events keeps. Enter the user ID or email address as your logs hold it.".to_string(),
            ));
        }

        if let Some(reference) = text_of(&create_by.data, "reference").map(|s| s.trim().to_string())
        {
            if reference.chars().count() > SECURITY_USER_ERASURE_MAX_REFERENCE_LENGTH {
                return Err(DbError::BadData(format!(
                    "A reference is at most {SECURITY_USER_ERASURE_MAX_REFERENCE_LENGTH} characters, such as a ticket number. Shorten it, then file the request again."
                )));
            }
            if reference.is_empty() {
                create_by.data.insert("reference".to_string(), Value::Null);
            } else {
                create_by
                    .data
                    .insert("reference".to_string(), Value::String(reference));
            }
        }

        let tokens = get_erasure_tokens(&project_id, &typed, ctx.service.encryption_secret());
        if tokens.is_empty() {
            return Err(DbError::BadData(
                "Enter the user ID, email address or token of the person to erase.".to_string(),
            ));
        }

        let stored_user = (!is_erasure_token(&typed)).then_some(typed);
        match &stored_user {
            Some(u) => {
                create_by
                    .data
                    .insert("userToErase".to_string(), Value::String(u.clone()));
            }
            None => {
                create_by
                    .data
                    .insert("userToErase".to_string(), Value::Null);
            }
        }

        let requested_by_user_id = person_of(&create_by.props).map(ToString::to_string);
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(ErasureCreateCarry {
                tokens,
                user_to_erase: stored_user,
                requested_by_user_id,
            }),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(carry) = on_create.carry_forward.take::<ErasureCreateCarry>() else {
            return Ok(());
        };
        let current_now = now();
        let data = &mut on_create.create_by.data;
        data.insert("tokens".to_string(), json!(carry.tokens));
        match carry.user_to_erase {
            Some(u) => {
                data.insert("userToErase".to_string(), Value::String(u));
            }
            None => {
                data.insert("userToErase".to_string(), Value::Null);
            }
        }
        data.insert("status".to_string(), json!("Pending"));
        data.insert("requestedAt".to_string(), json!(date_text(current_now)));
        data.insert("attempts".to_string(), json!(0));
        data.insert("vaultEntriesDeleted".to_string(), json!(0));
        data.insert("eventsUnnamed".to_string(), json!(0));
        data.insert("casesUnnamed".to_string(), json!(0));
        data.insert("proposalsWithdrawn".to_string(), json!(0));
        if let Some(uid) = carry.requested_by_user_id {
            data.insert("requestedByUserId".to_string(), json!(uid));
        }
        Ok(())
    }
}

// ============================================================================
// DataStore Hooks (DataStoreService.ts, #14475 / #14477)
// ============================================================================

fn infer_data_store_provider_and_family(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "Amazon S3"
        | "Amazon RDS"
        | "Amazon Aurora"
        | "Amazon DynamoDB"
        | "Amazon Redshift"
        | "Amazon SQS"
        | "Amazon Kinesis"
        | "Amazon ElastiCache"
        | "AWS Secrets Manager" => (
            "AWS",
            if kind.contains("S3") {
                "ObjectStorage"
            } else if kind.contains("Redshift") {
                "DataWarehouse"
            } else {
                "Database"
            },
        ),
        "Google Cloud Storage"
        | "BigQuery"
        | "Google Cloud SQL"
        | "Google Cloud Spanner"
        | "Google Cloud Firestore" => (
            "GCP",
            if kind.contains("Storage") {
                "ObjectStorage"
            } else if kind == "BigQuery" {
                "DataWarehouse"
            } else {
                "Database"
            },
        ),
        "Azure Blob Storage" | "Azure SQL" | "Azure Cosmos DB" | "Azure Synapse" => (
            "Azure",
            if kind.contains("Blob") {
                "ObjectStorage"
            } else if kind.contains("Synapse") {
                "DataWarehouse"
            } else {
                "Database"
            },
        ),
        "Snowflake" | "Databricks" => ("SaaS", "DataWarehouse"),
        "Redis" | "Valkey" | "Memcached" => ("SelfManaged", "Cache"),
        "Kafka" | "RabbitMQ" => ("SelfManaged", "Queue"),
        "Elasticsearch" | "OpenSearch" => ("SelfManaged", "Search"),
        _ => ("SelfManaged", "Database"),
    }
}

/// Model hooks for `DataStore` (`DataStoreService.ts`).
#[derive(Debug, Clone, Default)]
pub struct DataStoreHooks;

#[async_trait]
impl ModelHooks for DataStoreHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = id_of(&create_by.data, "projectId")
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| DbError::BadData("A data store needs a project.".to_string()))?;
        create_by
            .data
            .entry("projectId".to_string())
            .or_insert_with(|| json!(project_id));

        let name = truthy_text_of(&create_by.data, "name")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DbError::BadData("Give the store a name.".to_string()))?
            .to_string();
        create_by
            .data
            .insert("name".to_string(), Value::String(name));

        let kind = truthy_text_of(&create_by.data, "kind")
            .unwrap_or("PostgreSQL")
            .to_string();
        create_by
            .data
            .entry("kind".to_string())
            .or_insert_with(|| Value::String(kind.clone()));

        create_by
            .data
            .entry("environment".to_string())
            .or_insert_with(|| json!("Unknown"));
        create_by
            .data
            .entry("isPublicByDesign".to_string())
            .or_insert_with(|| json!(false));
        create_by
            .data
            .entry("isAiData".to_string())
            .or_insert_with(|| json!(false));
        create_by
            .data
            .entry("isContentScanEnabled".to_string())
            .or_insert_with(|| json!(true));
        create_by
            .data
            .entry("isTableHealthEnabled".to_string())
            .or_insert_with(|| json!(true));

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let current_now = now();
        let kind = truthy_text_of(&on_create.create_by.data, "kind")
            .unwrap_or("PostgreSQL")
            .to_string();
        let (provider, family) = infer_data_store_provider_and_family(&kind);

        let data = &mut on_create.create_by.data;
        if truthy_text_of(data, "storeKey").is_none() {
            data.insert(
                "storeKey".to_string(),
                json!(format!("manual:{}", Uuid::new_v4())),
            );
        }
        data.entry("provider".to_string())
            .or_insert_with(|| json!(provider));
        data.entry("family".to_string())
            .or_insert_with(|| json!(family));
        data.entry("discoveredFrom".to_string())
            .or_insert_with(|| json!("Manual"));
        data.entry("firstSeenAt".to_string())
            .or_insert_with(|| json!(date_text(current_now)));
        data.entry("lastSeenAt".to_string())
            .or_insert_with(|| json!(date_text(current_now)));
        data.entry("exposure".to_string())
            .or_insert_with(|| json!("Unknown"));
        data.entry("sensitivity".to_string())
            .or_insert_with(|| json!("None"));
        data.entry("riskScore".to_string())
            .or_insert_with(|| json!(0));
        data.entry("findingCount".to_string())
            .or_insert_with(|| json!(0));
        data.entry("openIssueCount".to_string())
            .or_insert_with(|| json!(0));
        data.entry("isArchived".to_string())
            .or_insert_with(|| json!(false));

        // If a probe is assigned, mark due immediately so the probe claims it.
        if id_of(data, "scanProbeId").is_some() {
            data.entry("nextContentScanAt".to_string())
                .or_insert_with(|| json!(date_text(current_now)));
            data.entry("nextTableHealthAt".to_string())
                .or_insert_with(|| json!(date_text(current_now)));
        }

        Ok(())
    }
}

// ============================================================================
// SecurityBlocklistFeed Hooks (SecurityBlocklistFeedService.ts, #14475 / #14476)
// ============================================================================

/// Refusal when a non-internal API caller tries to write a blocklist feed's secret columns.
pub const SECRET_WRITTEN_HERE_MESSAGE: &str = "A feed's secret cannot be set through the API. Rotate or revoke it on the feed's page under Security Events > Blocklist Feeds, or with POST /security-blocklist-feed/:id/rotate-secret or /revoke-secret.";

const FEED_SECRET_COLUMNS: [&str; 6] = [
    "secret",
    "secretHint",
    "secretMadeAt",
    "previousSecret",
    "previousSecretExpiresAt",
    "revokedAt",
];

/// Maximum number of source addresses/ranges in a blocklist feed allowlist.
pub const SECURITY_BLOCKLIST_FEED_MAX_ALLOWED_SOURCES: usize = 50;

/// Default display name for a firewall type (`SECURITY_BLOCKLIST_FEED_FIREWALL_NAMES`).
pub fn blocklist_feed_default_name(firewall: &str) -> &'static str {
    match firewall {
        "PaloAlto" => "Palo Alto Networks",
        "FortiGate" => "FortiGate",
        "CheckPoint" => "Check Point",
        "Cisco" => "Cisco Secure Firewall",
        "OPNsense" => "OPNsense",
        "PfSense" => "pfSense",
        "Nftables" => "nftables",
        "Ipset" => "ipset and iptables",
        "Nginx" => "nginx",
        "HAProxy" => "HAProxy",
        "WindowsFirewall" => "Windows Firewall",
        _ => "Blocklist Feed",
    }
}

/// Default IP family for a firewall type (`getSecurityBlocklistFeedDefaultFamily`).
pub fn blocklist_feed_default_family(firewall: &str) -> &'static str {
    if firewall == "CheckPoint" {
        "IPv4"
    } else {
        "Both"
    }
}

/// Parses and validates a feed's `allowedSourceAddresses` text, splitting on
/// newlines, commas, and whitespace (`readSecurityBlocklistFeedAllowlist`).
pub fn parse_blocklist_feed_allowlist(raw: &str) -> Result<Vec<String>, String> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();

    for token in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(block) = parse_address_block(trimmed) else {
            return Err(format!(
                "{trimmed} is not an IP address or a range. Write each as an address, such as 203.0.113.7, or a range, such as 203.0.113.0/24."
            ));
        };
        if seen.insert(block.text.clone()) {
            entries.push(block.text);
        }
        if entries.len() > SECURITY_BLOCKLIST_FEED_MAX_ALLOWED_SOURCES {
            return Err(format!(
                "A feed takes at most {SECURITY_BLOCKLIST_FEED_MAX_ALLOWED_SOURCES} source addresses and ranges. Use a range that holds several."
            ));
        }
    }

    Ok(entries)
}

/// Generates a 64-lowercase-hex-character secret (`PresentedKey.generate()`).
pub fn generate_blocklist_feed_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Returns the last 4 characters of a blocklist feed secret (`getSecurityBlocklistFeedSecretHint`).
pub fn blocklist_feed_secret_hint(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 4 {
        secret.to_string()
    } else {
        chars[chars.len() - 4..].iter().collect()
    }
}

#[derive(Debug)]
struct BlocklistFeedCreateCarry {
    plaintext_secret: String,
}

/// Model hooks for `SecurityBlocklistFeed` (`#14475`, `#14476`).
#[derive(Debug, Clone)]
pub struct SecurityBlocklistFeedHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityBlocklistFeedHooks {
    /// Builds `SecurityBlocklistFeedHooks`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for SecurityBlocklistFeedHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = id_of(&create_by.data, "projectId")
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| DbError::BadData("A blocklist feed needs a project.".to_string()))?;
        create_by
            .data
            .entry("projectId".to_string())
            .or_insert_with(|| json!(project_id));

        let firewall = truthy_text_of(&create_by.data, "firewall")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Other")
            .to_string();
        create_by
            .data
            .insert("firewall".to_string(), Value::String(firewall.clone()));

        if truthy_text_of(&create_by.data, "name")
            .map(str::trim)
            .is_none_or(str::is_empty)
        {
            let default_name = blocklist_feed_default_name(&firewall);
            create_by
                .data
                .insert("name".to_string(), json!(default_name));
        } else if let Some(n) = text_of(&create_by.data, "name").map(|s| s.trim().to_string()) {
            create_by.data.insert("name".to_string(), Value::String(n));
        }

        if truthy_text_of(&create_by.data, "family")
            .map(str::trim)
            .is_none_or(str::is_empty)
        {
            create_by.data.insert(
                "family".to_string(),
                json!(blocklist_feed_default_family(&firewall)),
            );
        }

        if let Some(raw_allow) = create_by
            .data
            .get("allowedSourceAddresses")
            .and_then(Value::as_str)
            .map(ToString::to_string)
        {
            let entries = parse_blocklist_feed_allowlist(&raw_allow).map_err(DbError::BadData)?;
            if entries.is_empty() {
                create_by
                    .data
                    .insert("allowedSourceAddresses".to_string(), Value::Null);
            } else {
                create_by.data.insert(
                    "allowedSourceAddresses".to_string(),
                    Value::String(entries.join("\n")),
                );
            }
        }

        // Strip any client-supplied secret columns (server always mints the secret).
        for col in FEED_SECRET_COLUMNS {
            create_by.data.remove(col);
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let plaintext = generate_blocklist_feed_secret();
        let hash = legacy_hash_bare(&plaintext, ctx.service.encryption_secret());
        let hint = blocklist_feed_secret_hint(&plaintext);
        let current_now = now();

        let data = &mut on_create.create_by.data;
        data.insert("secret".to_string(), Value::String(hash));
        data.insert("secretHint".to_string(), Value::String(hint));
        data.insert("secretMadeAt".to_string(), json!(date_text(current_now)));

        on_create.carry_forward = CarryForward::new(BlocklistFeedCreateCarry {
            plaintext_secret: plaintext,
        });
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(carry) = on_create.carry_forward.take::<BlocklistFeedCreateCarry>() {
            created.insert("secret".to_string(), Value::String(carry.plaintext_secret));
        }
        if let Some(project_id) =
            id_of(&created, "projectId").or_else(|| id_of(&on_create.create_by.data, "projectId"))
        {
            queue_reconcile(
                self.deps.postgres.as_ref(),
                self.deps.cache.as_deref(),
                &project_id,
            )
            .await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root
            && FEED_SECRET_COLUMNS
                .iter()
                .any(|col| update_by.data.contains_key(*col))
        {
            return Err(DbError::NotAuthorized(
                SECRET_WRITTEN_HERE_MESSAGE.to_string(),
            ));
        }

        if let Some(raw_allow) = update_by
            .data
            .get("allowedSourceAddresses")
            .and_then(Value::as_str)
            .map(ToString::to_string)
        {
            let entries = parse_blocklist_feed_allowlist(&raw_allow).map_err(DbError::BadData)?;
            if entries.is_empty() {
                update_by
                    .data
                    .insert("allowedSourceAddresses".to_string(), Value::Null);
            } else {
                update_by.data.insert(
                    "allowedSourceAddresses".to_string(),
                    Value::String(entries.join("\n")),
                );
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(project_id) = on_update.update_by.props.normalized_tenant_id() {
            queue_reconcile(
                self.deps.postgres.as_ref(),
                self.deps.cache.as_deref(),
                &project_id,
            )
            .await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        Ok(OnDelete::new(delete_by))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(project_id) = on_delete.delete_by.props.normalized_tenant_id() {
            queue_reconcile(
                self.deps.postgres.as_ref(),
                self.deps.cache.as_deref(),
                &project_id,
            )
            .await;
        }
        Ok(())
    }
}

// ============================================================================
// SecurityBlockCloudWaf Hooks (SecurityBlockCloudWafService.ts, #14475)
// ============================================================================

#[derive(Debug)]
struct CloudWafCreateCarry {
    project_id: String,
    cloud_connection_id: String,
    cloud_provider: String,
    waf_id: String,
    name: String,
    region: Option<String>,
}

/// Model hooks for `SecurityBlockCloudWaf` (`#14475`).
#[derive(Debug, Clone)]
pub struct SecurityBlockCloudWafHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityBlockCloudWafHooks {
    /// Builds `SecurityBlockCloudWafHooks`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for SecurityBlockCloudWafHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = id_of(&create_by.data, "projectId")
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| {
                DbError::BadData(
                    "Choose the Web ACL or WAF policy to enforce your blocklist on.".to_string(),
                )
            })?;
        let cloud_resource_id = relation_id::read_consistent(
            &create_by.data,
            &["cloudResourceId", "cloudResource"],
            "Cloud Resource",
        )?;

        create_by
            .data
            .entry("clientAddress".to_string())
            .or_insert_with(|| json!("SourceIp"));

        // Resolve cloudConnectionId, cloudProvider, wafId, name, region from CloudResource
        // when not directly supplied by root callers.
        let resolved = if let Some(ref res_id) = cloud_resource_id {
            create_by
                .data
                .insert("cloudResourceId".to_string(), json!(res_id));
            create_by.data.remove("cloudResource");

            let res_table = table("CloudResource")?;
            let q = object([("_id", json!(res_id)), ("projectId", json!(project_id))]);
            let cols = select(&[
                "_id",
                "cloudConnectionId",
                "provider",
                "providerResourceId",
                "name",
                "region",
            ]);
            let row = ctx
                .service
                .find_by(
                    res_table,
                    q,
                    Some(&cols),
                    None,
                    0,
                    1,
                    &InteractionProps::root(),
                    false,
                )
                .await?
                .rows
                .into_iter()
                .next()
                .ok_or_else(|| {
                    DbError::BadData(
                        "That cloud WAF resource could not be found in this project.".to_string(),
                    )
                })?;

            let cloud_connection_id = id_of(&row, "cloudConnectionId").ok_or_else(|| {
                DbError::BadData(
                    "That cloud WAF resource has no cloud connection attached.".to_string(),
                )
            })?;
            let cloud_provider = truthy_text_of(&row, "provider")
                .unwrap_or("AWS")
                .to_string();
            let waf_id = truthy_text_of(&row, "providerResourceId")
                .map(ToString::to_string)
                .unwrap_or_else(|| res_id.clone());
            let name = truthy_text_of(&row, "name")
                .map(|s| s.chars().take(100).collect())
                .unwrap_or_else(|| "Cloud WAF".to_string());
            let region = truthy_text_of(&row, "region").map(ToString::to_string);

            CloudWafCreateCarry {
                project_id: project_id.clone(),
                cloud_connection_id,
                cloud_provider,
                waf_id,
                name,
                region,
            }
        } else {
            let cloud_connection_id =
                id_of(&create_by.data, "cloudConnectionId").ok_or_else(|| {
                    DbError::BadData(
                        "Choose the Web ACL or WAF policy to enforce your blocklist on."
                            .to_string(),
                    )
                })?;
            let cloud_provider = truthy_text_of(&create_by.data, "cloudProvider")
                .unwrap_or("AWS")
                .to_string();
            let waf_id = truthy_text_of(&create_by.data, "wafId")
                .ok_or_else(|| {
                    DbError::BadData(
                        "Choose the Web ACL or WAF policy to enforce your blocklist on."
                            .to_string(),
                    )
                })?
                .to_string();
            let name = truthy_text_of(&create_by.data, "name")
                .unwrap_or("Cloud WAF")
                .chars()
                .take(100)
                .collect();
            let region = truthy_text_of(&create_by.data, "region").map(ToString::to_string);
            CloudWafCreateCarry {
                project_id: project_id.clone(),
                cloud_connection_id,
                cloud_provider,
                waf_id,
                name,
                region,
            }
        };

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(resolved),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(carry) = on_create.carry_forward.take::<CloudWafCreateCarry>() else {
            return Ok(());
        };
        let data = &mut on_create.create_by.data;
        data.insert("projectId".to_string(), json!(carry.project_id));
        data.insert(
            "cloudConnectionId".to_string(),
            json!(carry.cloud_connection_id),
        );
        data.insert("cloudProvider".to_string(), json!(carry.cloud_provider));
        data.insert("wafId".to_string(), json!(carry.waf_id));
        data.insert("name".to_string(), json!(carry.name));
        if let Some(region) = carry.region {
            data.entry("region".to_string())
                .or_insert_with(|| json!(region));
        }
        data.entry("status".to_string())
            .or_insert_with(|| json!("Checking"));
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(project_id) =
            id_of(&created, "projectId").or_else(|| id_of(&on_create.create_by.data, "projectId"))
        {
            queue_reconcile(
                self.deps.postgres.as_ref(),
                self.deps.cache.as_deref(),
                &project_id,
            )
            .await;
        }
        Ok(created)
    }
}

// ============================================================================
// SecurityHunt Hooks (SecurityHuntService.ts, #14474 Finding 5)
// ============================================================================

/// Computes the next run timestamp for a `SecurityHunt` schedule (`Manual`, `Hourly`,
/// `EverySixHours`, `Daily`, `Weekly`, or human-readable equivalents).
pub fn compute_next_hunt_run_at(schedule: &str, from: DateTime<Utc>) -> Option<DateTime<Utc>> {
    match schedule.trim() {
        "" | "Manual" | "None" | "Never" | "Off" => None,
        "Every 15 Minutes" | "EveryFifteenMinutes" => Some(from + Duration::minutes(15)),
        "Hourly" | "Every Hour" | "EveryHour" => Some(from + Duration::hours(1)),
        "Every 6 Hours" | "EverySixHours" => Some(from + Duration::hours(6)),
        "Every 12 Hours" | "EveryTwelveHours" => Some(from + Duration::hours(12)),
        "Daily" | "Every Day" | "EveryDay" => Some(from + Duration::days(1)),
        "Weekly" | "Every Week" | "EveryWeek" => Some(from + Duration::days(7)),
        _ => Some(from + Duration::hours(1)),
    }
}

/// Model hooks for `SecurityHunt` (`#14474` Finding 5): sets `nextRunAt` on create and
/// schedule updates so scheduled hunts actually become due.
#[derive(Debug, Clone, Default)]
pub struct SecurityHuntHooks;

#[derive(Debug)]
struct HuntScheduleCarry {
    next_run_at: Option<DateTime<Utc>>,
    searched_up_to_at: Option<DateTime<Utc>>,
}

#[async_trait]
impl ModelHooks for SecurityHuntHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let schedule = truthy_text_of(&create_by.data, "schedule")
            .unwrap_or("Manual")
            .to_string();
        create_by
            .data
            .entry("schedule".to_string())
            .or_insert_with(|| Value::String(schedule.clone()));
        create_by
            .data
            .entry("timeRange".to_string())
            .or_insert_with(|| json!("Last 24 Hours"));

        let current_now = now();
        let next_run_at = compute_next_hunt_run_at(&schedule, current_now);
        let searched_up_to_at = next_run_at.map(|_| current_now);

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(HuntScheduleCarry {
                next_run_at,
                searched_up_to_at,
            }),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(carry) = on_create.carry_forward.take::<HuntScheduleCarry>() else {
            return Ok(());
        };
        if let Some(next_at) = carry.next_run_at {
            on_create
                .create_by
                .data
                .entry("nextRunAt".to_string())
                .or_insert_with(|| json!(date_text(next_at)));
        }
        if let Some(up_to) = carry.searched_up_to_at {
            on_create
                .create_by
                .data
                .entry("searchedUpToAt".to_string())
                .or_insert_with(|| json!(date_text(up_to)));
        }
        Ok(())
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(schedule) = text_of(&update_by.data, "schedule").map(ToString::to_string) {
            let current_now = now();
            match compute_next_hunt_run_at(&schedule, current_now) {
                Some(next_at) => {
                    update_by
                        .data
                        .entry("nextRunAt".to_string())
                        .or_insert_with(|| json!(date_text(next_at)));
                }
                None => {
                    update_by.data.insert("nextRunAt".to_string(), Value::Null);
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// SecurityPlaybookRun Hooks (SecurityPlaybookRunService.ts, #14476 Finding 1)
// ============================================================================

#[derive(Debug)]
struct PlaybookRunCreateCarry {
    playbook_name: String,
    trigger: String,
    steps: Vec<Value>,
    step_results: Vec<Value>,
    triggered_by_user_id: Option<String>,
}

/// Model hooks for `SecurityPlaybookRun` (`#14476` Finding 1): populates
/// `playbookName`, `trigger`, `steps`, `stepResults`, and `status = 'Queued'` from
/// the linked `SecurityPlaybook` and enqueues `SecurityPlaybooks:RunPlaybook`.
#[derive(Debug, Clone)]
pub struct SecurityPlaybookRunHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityPlaybookRunHooks {
    /// Builds `SecurityPlaybookRunHooks`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for SecurityPlaybookRunHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = id_of(&create_by.data, "projectId")
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| DbError::BadData("A playbook run needs a project.".to_string()))?;
        create_by
            .data
            .entry("projectId".to_string())
            .or_insert_with(|| json!(project_id));

        let playbook_id = relation_id::read_consistent(
            &create_by.data,
            &["securityPlaybookId", "securityPlaybook"],
            "Security Playbook",
        )?;

        let mut playbook_name = truthy_text_of(&create_by.data, "playbookName")
            .unwrap_or("Security Playbook")
            .to_string();
        let mut trigger = truthy_text_of(&create_by.data, "trigger")
            .unwrap_or("Manual")
            .to_string();
        let mut steps = create_by
            .data
            .get("steps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        if let Some(ref pb_id) = playbook_id {
            create_by
                .data
                .insert("securityPlaybookId".to_string(), json!(pb_id));
            create_by.data.remove("securityPlaybook");

            let pb_table = table("SecurityPlaybook")?;
            let q = object([("_id", json!(pb_id)), ("projectId", json!(project_id))]);
            let cols = select(&["_id", "name", "trigger", "steps"]);
            if let Some(pb) = ctx
                .service
                .find_by(
                    pb_table,
                    q,
                    Some(&cols),
                    None,
                    0,
                    1,
                    &InteractionProps::root(),
                    false,
                )
                .await?
                .rows
                .into_iter()
                .next()
            {
                if let Some(name) = truthy_text_of(&pb, "name") {
                    playbook_name = name.to_string();
                }
                if let Some(tr) = truthy_text_of(&pb, "trigger") {
                    if truthy_text_of(&create_by.data, "trigger").is_none() {
                        trigger = tr.to_string();
                    }
                }
                if steps.is_empty() {
                    if let Some(pb_steps) = pb.get("steps").and_then(Value::as_array) {
                        steps = pb_steps.clone();
                    }
                }
            }
        }

        let step_results = create_by
            .data
            .get("stepResults")
            .and_then(Value::as_array)
            .cloned()
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| build_initial_step_results(&steps));

        let triggered_by_user_id = id_of(&create_by.data, "triggeredByUserId")
            .or_else(|| person_of(&create_by.props).map(ToString::to_string));

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(PlaybookRunCreateCarry {
                playbook_name,
                trigger,
                steps,
                step_results,
                triggered_by_user_id,
            }),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(carry) = on_create.carry_forward.take::<PlaybookRunCreateCarry>() else {
            return Ok(());
        };
        let data = &mut on_create.create_by.data;
        data.insert("playbookName".to_string(), json!(carry.playbook_name));
        data.insert("trigger".to_string(), json!(carry.trigger));
        data.insert("steps".to_string(), Value::Array(carry.steps));
        data.insert("stepResults".to_string(), Value::Array(carry.step_results));
        data.entry("status".to_string())
            .or_insert_with(|| json!("Queued"));
        data.entry("currentStepIndex".to_string())
            .or_insert_with(|| json!(0));
        data.entry("threatIntelMatched".to_string())
            .or_insert_with(|| json!(false));
        if let Some(uid) = carry.triggered_by_user_id {
            data.insert("triggeredByUserId".to_string(), json!(uid));
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(run_id) = id_of(&created, "_id") else {
            return Ok(created);
        };
        let Some(project_id) =
            id_of(&created, "projectId").or_else(|| id_of(&on_create.create_by.data, "projectId"))
        else {
            return Ok(created);
        };
        let status = truthy_text_of(&created, "status").unwrap_or("Queued");
        if status == "Queued" {
            let job = worker_job(
                RUN_PLAYBOOK_JOB_NAME,
                json!({ "projectId": project_id, "runId": run_id }),
                StdDuration::ZERO,
                Some(format!("security-playbook-run-{run_id}")),
            );
            enqueue(
                self.deps.postgres.as_ref(),
                &job,
                "SecurityPlaybookRunHooks: could not enqueue SecurityPlaybooks:RunPlaybook:",
            )
            .await;
        }
        Ok(created)
    }
}
