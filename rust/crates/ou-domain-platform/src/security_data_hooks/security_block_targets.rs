//! PostgreSQL-backed [`BlockTargets`] replacing [`UnreadBlockTargets`] so creating
//! a `SecurityBlock` checks what the project protects and its configured blocklist destinations
//! instead of unconditionally refusing every address (`#14476`).
//!
//! An address or a range is held to everything the project protects
//! ([`crate::security_protected_addresses`]: its Protected Entities list, and its hosts, nodes,
//! cloud resources, load balancers, probes, network devices and endpoints, Address Names, edge,
//! Trusted Proxies, the ranges not on the internet, OneUptime Cloud's probes and Google Cloud's
//! front ends), refused with what protects it as the caller may be told it, and refused as one
//! that could not be checked while any of those cannot be read. A domain, a URL or a file is held
//! to the Protected Entities list alone: what OneUptime protects of those by itself
//! (`SecurityProtectedIndicators`) is not read here yet, as the hooks register says.

use super::common::{object, select, text_of, SecurityDataHookDeps};
use super::network_address_block::{self, contains_block, parse as parse_address_block};
use super::security_block::{BlockDestination, BlockTargets, DestinationsFound, ProtectionCheck};
use super::security_block_rules::{Action, IndicatorType, IndicatorValue};
use crate::security_protected_addresses::describe_protection;
use async_trait::async_trait;
use ou_db_pg::{HookContext, InteractionProps};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Maximum protected entities read per project.
const PROTECTED_ENTITY_LIMIT: u32 = 10_000;

/// A concrete block destination discovered in PostgreSQL (firewall feed, cloud WAF,
/// or security event connection with blocking enabled).
#[derive(Debug, Clone)]
pub struct PgBlockDestination {
    /// Destination provider kind (`Feed`, `Cloudflare`, `AwsWaf`, `AzureWaf`, `CloudArmor`,
    /// `MicrosoftDefender`, `CrowdStrike`, `CrowdSec`).
    pub provider: String,
    /// Whether this destination enforces on endpoints rather than the edge.
    pub endpoint: bool,
    /// Whether this destination supports challenge actions natively.
    pub supports_challenge: bool,
}

impl BlockDestination for PgBlockDestination {
    fn enforces_on_every_machine(&self) -> bool {
        self.endpoint
    }

    fn supports(&self, indicator_type: IndicatorType, action: Action, _value: &str) -> bool {
        if action == Action::Challenge && !self.supports_challenge {
            // Feeds/endpoints cannot challenge; only edge WAFs/CrowdSec challenge natively.
            // Note: callers pass challenge_falls_back_to_block or Action::Block.
            return false;
        }
        match indicator_type {
            IndicatorType::IpAddress | IndicatorType::IpRange => true,
            IndicatorType::Asn => matches!(self.provider.as_str(), "Cloudflare"),
            IndicatorType::Domain | IndicatorType::Url => {
                matches!(
                    self.provider.as_str(),
                    "MicrosoftDefender" | "CrowdStrike" | "Cloudflare"
                )
            }
            IndicatorType::FileSha256 | IndicatorType::FileSha1 | IndicatorType::FileMd5 => {
                matches!(self.provider.as_str(), "MicrosoftDefender" | "CrowdStrike")
            }
        }
    }
}

/// Real PostgreSQL implementation of [`BlockTargets`].
///
/// Fails closed (`ProtectionCheck::Unread`) when what would protect a value cannot all be read;
/// otherwise holds an address or a range to everything the project protects, a domain, a URL or
/// a file to `"SecurityProtectedEntity"` (exact matches and wildcard host/domain patterns), and
/// enumerates live blocklist feeds, Cloud WAFs, and blocking-enabled connections.
#[derive(Debug, Clone)]
pub struct PgBlockTargets {
    deps: SecurityDataHookDeps,
}

impl PgBlockTargets {
    /// Constructs a PostgreSQL-backed [`BlockTargets`].
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

/// Checks whether `pattern` (from `SecurityProtectedEntity.value`) protects `candidate`.
pub fn protected_entity_matches(
    entity_type: &str,
    pattern: &str,
    candidate: &IndicatorValue,
) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() {
        return false;
    }

    // Address or CIDR protection: if both parse as network address blocks, check overlap
    // (either protected range contains candidate OR candidate range contains protected address).
    if let Some(cand_block) = candidate.block.as_ref() {
        if let Some(prot_block) = parse_address_block(pat) {
            return contains_block(&prot_block, cand_block)
                || contains_block(cand_block, &prot_block);
        }
        if let Some(canon) = network_address_block::canonical_address(pat) {
            if let Some(prot_block) = parse_address_block(&canon) {
                return contains_block(&prot_block, cand_block)
                    || contains_block(cand_block, &prot_block);
            }
        }
    }

    let pat_lower = pat.to_ascii_lowercase();
    let cand_lower = candidate.value.trim().to_ascii_lowercase();
    if pat_lower == cand_lower {
        return true;
    }

    // Wildcard domain/pattern support (`*.example.com` protects `api.example.com` and `example.com`).
    if let Some(suffix) = pat_lower.strip_prefix("*.") {
        if cand_lower == suffix || cand_lower.ends_with(&format!(".{suffix}")) {
            return true;
        }
        // URL host check: `https://api.example.com/path`
        if candidate.indicator_type == IndicatorType::Url {
            if let Ok(parsed) = url::Url::parse(&cand_lower) {
                if let Some(host) = parsed.host_str() {
                    if host == suffix || host.ends_with(&format!(".{suffix}")) {
                        return true;
                    }
                }
            }
        }
    }

    // Exact domain match against URL host
    if candidate.indicator_type == IndicatorType::Url
        && matches!(
            entity_type,
            "Domain" | "Host" | "Hostname" | "IP Address" | "IP"
        )
    {
        if let Ok(parsed) = url::Url::parse(&cand_lower) {
            if parsed.host_str() == Some(pat_lower.as_str()) {
                return true;
            }
        }
    }

    false
}

/// Directly queries `"SecurityProtectedEntity"` in PostgreSQL to check if `raw_value`
/// is protected for `project_id`, returning `Ok(Some((matched_value, description)))` when
/// protected, `Ok(None)` when clear, or `Err(...)` if PostgreSQL cannot be queried.
pub async fn find_protected_entity_match(
    pool: &PgPool,
    project_id: Uuid,
    raw_value: &str,
) -> Result<Option<(String, String)>, String> {
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let candidate =
        super::security_block_rules::read_indicator(trimmed).unwrap_or_else(|| IndicatorValue {
            indicator_type: IndicatorType::IpAddress,
            value: trimmed.to_string(),
            block: parse_address_block(trimmed),
            domain: None,
            address: None,
        });
    let rows = sqlx::query(
        r#"SELECT "entityType", "value", "description"
           FROM "SecurityProtectedEntity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT 10000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to read SecurityProtectedEntity: {err}"))?;

    for r in rows {
        let entity_type: String = r.try_get("entityType").unwrap_or_default();
        let value: String = r.try_get("value").unwrap_or_default();
        let desc: String = r
            .try_get::<Option<String>, _>("description")
            .unwrap_or(None)
            .unwrap_or_default();
        if protected_entity_matches(&entity_type, &value, &candidate) {
            return Ok(Some((value, desc)));
        }
    }
    Ok(None)
}

#[async_trait]
impl BlockTargets for PgBlockTargets {
    async fn find_protection(
        &self,
        ctx: HookContext<'_>,
        project_id: &str,
        value: &IndicatorValue,
        props: &InteractionProps,
    ) -> ProtectionCheck {
        // An address or a range: everything the project protects, its own list and what
        // OneUptime protects of it by itself (`SecurityProtectedAddresses.findProtection`).
        if let Some(block) = value.block.as_ref() {
            let (Some(addresses), Ok(project)) = (
                self.deps.protected_addresses.as_ref(),
                Uuid::parse_str(project_id.trim()),
            ) else {
                return ProtectionCheck::Unread;
            };
            let check = addresses.find_protection(project, block).await;
            if let Some(protection) = check.protection {
                return ProtectionCheck::Protected {
                    message: describe_protection(&value.value, &protection.as_seen_by(props)),
                };
            }
            return if check.unread_sources.is_empty() {
                ProtectionCheck::Clear
            } else {
                ProtectionCheck::Unread
            };
        }

        let Some(protected_table) = ou_db_pg::metadata::find_table("SecurityProtectedEntity")
        else {
            return ProtectionCheck::Unread;
        };

        let root = InteractionProps::root();
        let query = object([("projectId", json!(project_id))]);
        let cols = select(&["entityType", "value", "description"]);

        let rows = match ctx
            .service
            .find_by(
                protected_table,
                query,
                Some(&cols),
                None,
                0,
                PROTECTED_ENTITY_LIMIT,
                &root,
                false,
            )
            .await
        {
            Ok(found) => found.rows,
            Err(err) => {
                tracing::error!(
                    project_id,
                    error = %err,
                    "PgBlockTargets: failed to read SecurityProtectedEntity; failing closed"
                );
                return ProtectionCheck::Unread;
            }
        };

        for row in &rows {
            let entity_type = text_of(row, "entityType").unwrap_or("");
            let Some(pattern) = text_of(row, "value") else {
                continue;
            };
            if protected_entity_matches(entity_type, pattern, value) {
                let desc = text_of(row, "description")
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let detail = match desc {
                    Some(d) => format!(" ({d})"),
                    None => String::new(),
                };
                return ProtectionCheck::Protected {
                    message: format!(
                        "{} is protected by your project's Protected Entities list ({pattern}{detail}), so OneUptime did not block it.",
                        value.value
                    ),
                };
            }
        }

        // Also guard loopback/unspecified addresses from accidental self-lockout if listed
        // as own server addresses? Node checks SecurityProtectedEntity + automatic protections
        // (probes/monitors/incoming). Any explicit DB entries above are respected.
        ProtectionCheck::Clear
    }

    async fn find_destinations(
        &self,
        _ctx: HookContext<'_>,
        project_id: &str,
    ) -> DestinationsFound {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return DestinationsFound::default();
        };
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return DestinationsFound::default();
        };

        let mut destinations: Vec<Box<dyn BlockDestination>> = Vec::new();
        let mut failed_providers: Vec<String> = Vec::new();

        // 1. Active firewall blocklist feeds (not revoked).
        match sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "SecurityBlocklistFeed"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "revokedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_one(pool)
        .await
        {
            Ok(count) if count > 0 => {
                destinations.push(Box::new(PgBlockDestination {
                    provider: "Feed".to_string(),
                    endpoint: false,
                    supports_challenge: false,
                }));
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%err, project_id, "PgBlockTargets: could not list blocklist feeds");
                failed_providers.push("Feed".to_string());
            }
        }

        // 2. Cloud WAF destinations (`SecurityBlockCloudWaf`).
        match sqlx::query_scalar::<_, String>(
            r#"SELECT DISTINCT "cloudProvider" FROM "SecurityBlockCloudWaf"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("status", '') <> 'Removed'"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        {
            Ok(providers) => {
                for raw in providers {
                    let mapped = match raw.as_str() {
                        "AWS" => "AwsWaf",
                        "Azure" => "AzureWaf",
                        "GCP" | "GoogleCloud" => "CloudArmor",
                        other => other,
                    };
                    destinations.push(Box::new(PgBlockDestination {
                        provider: mapped.to_string(),
                        endpoint: false,
                        supports_challenge: mapped == "AwsWaf",
                    }));
                }
            }
            Err(err) => {
                tracing::warn!(%err, project_id, "PgBlockTargets: could not list Cloud WAFs");
                failed_providers.push("AwsWaf".to_string());
                failed_providers.push("AzureWaf".to_string());
                failed_providers.push("CloudArmor".to_string());
            }
        }

        // 3. Connected security products (`SecurityEventConnection`) with blocking enabled.
        match sqlx::query_scalar::<_, String>(
            r#"SELECT DISTINCT "provider" FROM "SecurityEventConnection"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("isEnabled", TRUE) = TRUE"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        {
            Ok(providers) => {
                for prov in providers {
                    match prov.as_str() {
                        "Cloudflare" => destinations.push(Box::new(PgBlockDestination {
                            provider: "Cloudflare".to_string(),
                            endpoint: false,
                            supports_challenge: true,
                        })),
                        "CrowdSec" => destinations.push(Box::new(PgBlockDestination {
                            provider: "CrowdSec".to_string(),
                            endpoint: false,
                            supports_challenge: true,
                        })),
                        "MicrosoftDefender" | "Microsoft Defender" => {
                            destinations.push(Box::new(PgBlockDestination {
                                provider: "MicrosoftDefender".to_string(),
                                endpoint: true,
                                supports_challenge: false,
                            }))
                        }
                        "CrowdStrike" | "CrowdStrike Falcon" => {
                            destinations.push(Box::new(PgBlockDestination {
                                provider: "CrowdStrike".to_string(),
                                endpoint: true,
                                supports_challenge: false,
                            }))
                        }
                        _ => {}
                    }
                }
            }
            Err(err) => {
                tracing::warn!(%err, project_id, "PgBlockTargets: could not list connections");
                failed_providers.push("Cloudflare".to_string());
                failed_providers.push("MicrosoftDefender".to_string());
                failed_providers.push("CrowdStrike".to_string());
                failed_providers.push("CrowdSec".to_string());
            }
        }

        DestinationsFound {
            destinations,
            failed_providers,
        }
    }
}
