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
//! read. Where the project's blocklist is enforced is every destination of every kind it has
//! ([`crate::security_block_destinations`]).

use super::common::SecurityDataHookDeps;
use super::security_block::{BlockDestination, BlockTargets, DestinationsFound, ProtectionCheck};
use super::security_block_rules::IndicatorValue;
use crate::security_block_destinations::find_for_project;
use crate::security_protected_addresses::describe_protection;
use async_trait::async_trait;
use ou_db_pg::{HookContext, InteractionProps};
use uuid::Uuid;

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
        ctx: HookContext<'_>,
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
            let seen = protection.as_seen_by(ctx.service, props).await;
            return ProtectionCheck::Protected {
                message: describe_protection(&value.value, &seen),
            };
        }
        if check.unread_sources.is_empty() {
            ProtectionCheck::Clear
        } else {
            ProtectionCheck::Unread
        }
    }

    async fn find_destinations(&self, ctx: HookContext<'_>, project_id: &str) -> DestinationsFound {
        // Every destination of every kind the project has (`SecurityBlockDestinations
        // .findForProject`), read as OneUptime.
        let Ok(project) = Uuid::parse_str(project_id.trim()) else {
            return DestinationsFound::default();
        };
        let found = find_for_project(ctx.service, project).await;
        DestinationsFound {
            destinations: found
                .destinations
                .into_iter()
                .map(|destination| Box::new(destination) as Box<dyn BlockDestination>)
                .collect(),
            failed_providers: found
                .failed_providers
                .iter()
                .map(|(provider, _)| provider.as_str().to_string())
                .collect(),
        }
    }
}
