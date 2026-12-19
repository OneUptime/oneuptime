//! PostgreSQL-backed [`BlockTargets`] replacing [`UnreadBlockTargets`] so creating
//! a `SecurityBlock` checks what the project protects and its configured blocklist destinations
//! instead of unconditionally refusing every address (`#14476`).
//!
//! An address or a range is held to everything the project protects
//! ([`crate::security_protected_addresses`]: its Protected Entities list, and its hosts, nodes,
//! cloud resources, load balancers, probes, network devices and endpoints, Address Names, edge,
//! Trusted Proxies, the ranges not on the internet, OneUptime Cloud's probes and Google Cloud's
//! front ends), and a domain, a URL or a file to everything the project protects of those
//! ([`crate::security_protected_indicators`]: its Protected Entities list, OneUptime's own host,
//! the endpoint products' services, its monitors' hosts, status pages' domains, verified domains,
//! cloud DNS names and zones, the empty file's hash): refused with what protects it as the caller
//! may be told it, and refused as one that could not be checked while any of those cannot be
//! read.

use super::common::SecurityDataHookDeps;
use super::security_block::{BlockDestination, BlockTargets, DestinationsFound, ProtectionCheck};
use super::security_block_rules::{Action, IndicatorType, IndicatorValue};
use crate::security_protected_addresses::describe_protection;
use async_trait::async_trait;
use ou_db_pg::{HookContext, InteractionProps};
use uuid::Uuid;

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
/// otherwise holds a value to everything the project protects, and enumerates live blocklist
/// feeds, Cloud WAFs, and blocking-enabled connections.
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

#[async_trait]
impl BlockTargets for PgBlockTargets {
    async fn find_protection(
        &self,
        _ctx: HookContext<'_>,
        project_id: &str,
        value: &IndicatorValue,
        props: &InteractionProps,
    ) -> ProtectionCheck {
        // Everything the project protects, its own list and what OneUptime protects of it by
        // itself: an address or a range (`SecurityProtectedAddresses.findProtection`), else a
        // domain, a URL or a file (`SecurityProtectedIndicators.findProtection`).
        let (Some(protected), Ok(project)) = (
            self.deps.protected_addresses.as_ref(),
            Uuid::parse_str(project_id.trim()),
        ) else {
            return ProtectionCheck::Unread;
        };
        let check = match value.block.as_ref() {
            Some(block) => protected.find_protection(project, block).await,
            None => protected.find_indicator_protection(project, value).await,
        };
        if let Some(protection) = check.protection {
            return ProtectionCheck::Protected {
                message: describe_protection(&value.value, &protection.as_seen_by(props)),
            };
        }
        if check.unread_sources.is_empty() {
            ProtectionCheck::Clear
        } else {
            ProtectionCheck::Unread
        }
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
