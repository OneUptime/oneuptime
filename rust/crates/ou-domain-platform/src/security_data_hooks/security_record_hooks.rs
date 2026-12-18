//! Model hooks for security & data records whose required/computed columns
//! Node's services populate (`#14474`, `#14475`, `#14476`, `#14477`, `#14442`):
//! - `SecurityUserErasureRequest` (`SecurityUserErasureRequestService.ts`):
//!   validates `userToErase`/`reference`, computes `tokens` (`ScrubHashToken`),
//!   stamps `requestedAt`, `status = 'Pending'`, zeroed counters, and `requestedByUserId`.
//! - `SecurityBlocklistFeed` (`SecurityBlocklistFeedService.ts`):
//!   defaults `firewall`, `name`, `family`, normalizes/validates `allowedSourceAddresses`
//!   (IPv4 & IPv6 addresses/CIDRs separated by newlines, commas, or spaces), generates
//!   the 64-hex-char secret, stores keyed hash + `secretHint` + `secretMadeAt`, returns
//!   the one-time plaintext secret on create, refuses direct secret-column writes on
//!   update, and queues blocklist reconciliation.
//! - `SecurityBlockCloudWaf` (`SecurityBlockCloudWafService.ts`):
//!   resolves `cloudResourceId` -> `CloudResource` to fill `cloudConnectionId`,
//!   `cloudProvider`, `wafId`, `name`, `region`, and defaults `clientAddress`/`status`.
//!
//! A `SecurityPlaybookRun`'s hooks are `ou-domain-security`'s, with the engine that runs it.

use super::common::{
    date_text, id_of, now, object, person_of, select, table, text_of, truthy_text_of,
    SecurityDataHookDeps,
};
use super::network_address_block::parse as parse_address_block;
use super::security_blocklist_jobs::{queue_reconcile, queue_reconciles, ReconcileOptions};
use async_trait::async_trait;
use ou_crypto::legacy_hash_bare;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PgRow, UpdateBy,
};
use ou_security::log_parsers::js::{js_prefix, js_trim};
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::collections::HashSet;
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

/// What reads a feed (`SecurityBlocklistFeedFirewall`), in the order its form offers them.
pub const BLOCKLIST_FEED_FIREWALLS: [&str; 12] = [
    "PaloAlto",
    "FortiGate",
    "CheckPoint",
    "Cisco",
    "OPNsense",
    "PfSense",
    "Nftables",
    "Ipset",
    "Nginx",
    "HAProxy",
    "WindowsFirewall",
    "Other",
];

/// The addresses a feed serves (`SecurityBlocklistFeedFamily`).
pub const BLOCKLIST_FEED_FAMILIES: [&str; 3] = ["Both", "IPv4", "IPv6"];

/// What a feed whose name is cleared is told.
pub const BLOCKLIST_FEED_NAME_REQUIRED: &str =
    "Give the feed a name: the firewall or proxy that reads it, such as Palo Alto edge firewall.";

/// What a feed asked to serve another family of addresses is told.
pub const BLOCKLIST_FEED_FAMILY_REFUSED: &str = "A feed serves Both, IPv4 or IPv6 addresses.";

/// The longest name a feed keeps.
const BLOCKLIST_FEED_NAME_MAX_LENGTH: usize = 100;

/// What only OneUptime reads of a feed (`SERVER_ONLY_COLUMNS`): left out of what any other
/// caller selects.
const FEED_SERVER_ONLY_COLUMNS: [&str; 4] =
    ["secret", "previousSecret", "servedValues", "servedBodyMd5"];

/// The name a feed made for `firewall` gets when nobody gives one
/// (`getSecurityBlocklistFeedDefaultName`): "FortiGate feed", or "Blocklist feed" for a firewall
/// of no maker's.
pub fn blocklist_feed_default_name(firewall: &str) -> String {
    let maker = match firewall {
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
        _ => return "Blocklist feed".to_string(),
    };
    format!("{maker} feed")
}

/// Default IP family for a firewall type (`getSecurityBlocklistFeedDefaultFamily`).
pub fn blocklist_feed_default_family(firewall: &str) -> &'static str {
    if firewall == "CheckPoint" {
        "IPv4"
    } else {
        "Both"
    }
}

/// Whether a write leaves `value` unsaid as JavaScript reads it: absent, `null`, `false`, `0` or
/// empty text.
fn is_unsaid(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Number(number)) => number.as_f64() == Some(0.0),
        Some(_) => false,
    }
}

/// `normalizeSettings`: what a person writes of a feed, the one way - a name trimmed and never
/// empty, a firewall and what it serves from their lists, and an allowlist read the way
/// addresses are kept, one a line.
///
/// # Errors
///
/// What cannot be read, in the words the feed form shows.
pub fn normalize_blocklist_feed_settings(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(name) = data.get("name") {
        let name = name.as_str().map(js_trim).unwrap_or_default();
        if name.is_empty() {
            return Err(DbError::BadData(BLOCKLIST_FEED_NAME_REQUIRED.to_string()));
        }
        let name = js_prefix(name, BLOCKLIST_FEED_NAME_MAX_LENGTH).to_string();
        data.insert("name".to_string(), Value::String(name));
    }
    if data.get("firewall").is_some_and(|firewall| {
        !firewall
            .as_str()
            .is_some_and(|firewall| BLOCKLIST_FEED_FIREWALLS.contains(&firewall))
    }) {
        return Err(DbError::BadData(format!(
            "A feed's firewall is one of {}.",
            BLOCKLIST_FEED_FIREWALLS.join(", ")
        )));
    }
    if data.get("family").is_some_and(|family| {
        !family
            .as_str()
            .is_some_and(|family| BLOCKLIST_FEED_FAMILIES.contains(&family))
    }) {
        return Err(DbError::BadData(BLOCKLIST_FEED_FAMILY_REFUSED.to_string()));
    }
    if let Some(allowlist) = data.get("allowedSourceAddresses") {
        let entries = parse_blocklist_feed_allowlist(allowlist.as_str().unwrap_or_default())
            .map_err(DbError::BadData)?;
        data.insert(
            "allowedSourceAddresses".to_string(),
            if entries.is_empty() {
                Value::Null
            } else {
                Value::String(entries.join("\n"))
            },
        );
    }
    Ok(())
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

    async fn queue_reconciles(&self, project_ids: &[String]) {
        let project_ids: Vec<&str> = project_ids.iter().map(String::as_str).collect();
        queue_reconciles(
            self.deps.postgres.as_ref(),
            self.deps.cache.as_deref(),
            &project_ids,
            ReconcileOptions::default(),
        )
        .await;
    }
}

/// The projects whose feeds a delete removes, carried to its success.
struct FeedProjects(Vec<String>);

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

        // A feed's firewall is Other unless said, and it is named after its firewall unless
        // someone names it.
        if is_unsaid(create_by.data.get("firewall")) {
            create_by
                .data
                .insert("firewall".to_string(), json!("Other"));
        }
        let firewall = text_of(&create_by.data, "firewall")
            .unwrap_or_default()
            .to_string();
        if text_of(&create_by.data, "name")
            .map(js_trim)
            .is_none_or(str::is_empty)
        {
            create_by.data.insert(
                "name".to_string(),
                Value::String(blocklist_feed_default_name(&firewall)),
            );
        }
        // What its firewall's maker documents: IPv4 for Check Point, both for the rest.
        if is_unsaid(create_by.data.get("family")) {
            create_by.data.insert(
                "family".to_string(),
                json!(blocklist_feed_default_family(&firewall)),
            );
        }
        normalize_blocklist_feed_settings(&mut create_by.data)?;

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

        normalize_blocklist_feed_settings(&mut update_by.data)?;

        Ok(OnUpdate::new(update_by))
    }

    /// A feed changed - what it serves, its secret - says so on its blocks' rows at once: the
    /// projects of the feeds it changed are reconciled.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut project_ids: Vec<String> = Vec::new();
        for id in updated_ids {
            let feed = ctx
                .service
                .find_one_by_id(
                    ctx.table,
                    *id,
                    Some(&select(&["_id", "projectId"])),
                    &InteractionProps::root(),
                )
                .await?;
            if let Some(project_id) = feed.as_ref().and_then(|feed| id_of(feed, "projectId")) {
                if !project_ids.contains(&project_id) {
                    project_ids.push(project_id);
                }
            }
        }
        self.queue_reconciles(&project_ids).await;
        Ok(())
    }

    /// The feeds the delete removes, with the delete held to exactly them: every project that
    /// loses one has its blocks reconciled, and none that keeps its feeds does.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let feeds = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "projectId"]),
            )
            .await?;
        let mut project_ids: Vec<String> = Vec::new();
        for project_id in feeds.iter().filter_map(|feed| id_of(feed, "projectId")) {
            if !project_ids.contains(&project_id) {
                project_ids.push(project_id);
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(FeedProjects(project_ids)),
        ))
    }

    /// A deleted feed is no longer a destination: its blocks' rows say so at once.
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(FeedProjects(project_ids)) = on_delete.carry_forward.take::<FeedProjects>() {
            self.queue_reconciles(&project_ids).await;
        }
        Ok(())
    }

    /// What only OneUptime reads is left out of what any other caller selects, rather than the
    /// read refused: a client that selects every column the docs show is answered the rest.
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if !find_by.props.is_root {
            if let Some(select) = find_by.select.as_mut() {
                for column in FEED_SERVER_ONLY_COLUMNS {
                    select.remove(column);
                }
            }
        }
        Ok(OnFind::new(find_by))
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
