//! Whose telemetry someone may read (Node's `TelemetryReadScope`): the resources (services,
//! hosts, clusters, monitors, ...) whose rows of a telemetry table they may read, as the
//! analytics permission layer works them out (`ModelPermission.getReadScope`).
//!
//! `ou-analytics-api` works a scope out ([`TelemetryReadScopes`]); OneUptime AI holds what a
//! tool reads to it when it runs a tool for someone who may read only some resources' telemetry
//! (see `PgClickHouseToolExecutor::with_telemetry_scopes`).

use std::collections::BTreeSet;

use async_trait::async_trait;
use ou_db_pg::{InteractionProps, RbacEngine, ReadAudience};
use uuid::Uuid;

use crate::feature_flags::cohorts::ServiceFilter;

/// A resource id no row carries, for "reads nothing" (`TelemetryReadScopeUtil.NO_RESOURCE_ID`):
/// an empty list would read as no filter.
pub const NO_RESOURCE_ID: &str = "00000000-0000-0000-0000-000000000000";

/// The column a telemetry row names its resource in (`@OwnedThrough`'s `primaryEntityId`).
pub const RESOURCE_COLUMN: &str = "primaryEntityId";

/// The resources whose rows of one telemetry table someone may read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetryScope {
    /// Every resource of the project when `None`; otherwise exactly these (an empty list reads
    /// nothing at all, never "no filter").
    pub readable_ids: Option<Vec<String>>,
    /// The resources a block with labels takes away, whatever `readable_ids` says.
    pub blocked_ids: Vec<String>,
}

impl TelemetryScope {
    /// Every resource, nothing taken away: someone who reads the whole table.
    pub fn project_wide() -> Self {
        Self::default()
    }

    /// No resource at all: someone who may not read the table.
    pub fn nothing() -> Self {
        Self {
            readable_ids: Some(Vec::new()),
            blocked_ids: Vec::new(),
        }
    }

    /// The rows of the telemetry table `table` a run reads for `audience`
    /// (`ReadAudiencePermission.getTelemetryScope`): every resource's, less those an owner or a
    /// label sets apart from one of its readers. All of a table whose rows name no resource.
    pub fn of_audience(audience: &ReadAudience, table: &str) -> Self {
        let names_resources = ou_schema_ir::find_ch_table(table)
            .is_some_and(|table| table.find_column(RESOURCE_COLUMN).is_some());
        if !names_resources {
            return Self::project_wide();
        }
        Self {
            readable_ids: None,
            blocked_ids: audience.telemetry_blocked_ids(),
        }
    }

    /// Whether it reaches every resource with nothing taken away.
    pub fn is_project_wide(&self) -> bool {
        self.readable_ids.is_none() && self.blocked_ids.is_empty()
    }

    /// The scope as ClickHouse conditions on the resource column, none when it is project-wide
    /// (`TelemetryReadScopeUtil.toServiceFilter`, appended as `appendServiceFilter` does). Ids
    /// are written lower case and quoted as text.
    pub fn conditions(&self) -> Vec<String> {
        let quoted = |ids: &[String]| {
            ids.iter()
                .map(|id| id.trim().to_lowercase())
                .filter(|id| !id.is_empty())
                .map(|id| ou_db_ch::quote_clickhouse_string(&id))
                .collect::<Vec<_>>()
        };
        let mut conditions = Vec::new();
        if let Some(readable) = &self.readable_ids {
            let blocked: Vec<String> = quoted(&self.blocked_ids);
            let mut kept: Vec<String> = quoted(readable)
                .into_iter()
                .filter(|id| !blocked.contains(id))
                .collect();
            if kept.is_empty() {
                kept.push(format!("'{NO_RESOURCE_ID}'"));
            }
            conditions.push(format!("{RESOURCE_COLUMN} IN ({})", kept.join(", ")));
        }
        let blocked = quoted(&self.blocked_ids);
        if !blocked.is_empty() {
            conditions.push(format!("{RESOURCE_COLUMN} NOT IN ({})", blocked.join(", ")));
        }
        conditions
    }

    /// Converts this scope plus optional `requested` and `excluded` service IDs into a
    /// [`ServiceFilter`] for `cohorts::read` (`TelemetryReadScopeUtil.toServiceFilter`).
    pub fn to_service_filter(
        &self,
        requested: Option<&[String]>,
        excluded: Option<&[String]>,
    ) -> ServiceFilter {
        let norm = |id: &str| id.trim().to_lowercase();
        let mut left_out: BTreeSet<String> = self
            .blocked_ids
            .iter()
            .map(|id| norm(id))
            .filter(|id| !id.is_empty())
            .collect();
        if let Some(excl) = excluded {
            for id in excl {
                let n = norm(id);
                if !n.is_empty() {
                    left_out.insert(n);
                }
            }
        }
        let excluded_service_ids = if left_out.is_empty() {
            None
        } else {
            Some(left_out.iter().cloned().collect())
        };

        let mut service_ids: Option<Vec<String>> = match requested {
            Some(req) if !req.is_empty() => {
                let req_norm: Vec<String> = req
                    .iter()
                    .map(|id| norm(id))
                    .filter(|id| !id.is_empty())
                    .collect();
                let filtered: Vec<String> = match &self.readable_ids {
                    Some(readable) => {
                        let readable_set: BTreeSet<String> = readable
                            .iter()
                            .map(|id| norm(id))
                            .filter(|id| !id.is_empty())
                            .collect();
                        req_norm
                            .into_iter()
                            .filter(|id| readable_set.contains(id) && !left_out.contains(id))
                            .collect()
                    }
                    None => req_norm
                        .into_iter()
                        .filter(|id| !left_out.contains(id))
                        .collect(),
                };
                Some(filtered)
            }
            _ => self.readable_ids.as_ref().map(|readable| {
                readable
                    .iter()
                    .map(|id| norm(id))
                    .filter(|id| !id.is_empty() && !left_out.contains(id))
                    .collect()
            }),
        };
        if let Some(ref mut ids) = service_ids {
            if ids.is_empty() {
                ids.push(NO_RESOURCE_ID.to_string());
            }
        }
        ServiceFilter {
            service_ids,
            excluded_service_ids,
        }
    }
}

/// Who may always read the company AI tools' chats, their services' spans
/// (`LLM_CONVERSATION_ADMIN_PERMISSIONS`).
pub const COMPANY_AI_CHAT_READERS: [&str; 2] = ["ProjectOwner", "ProjectAdmin"];

/// Whether `props` may read the company AI tools' chats in `project_id`
/// (`LlmConversationPrivacy.mayReadRestricted`): OneUptime itself, a server admin, or someone
/// who holds the project's owner or admin role, with no block without labels on either. Never a
/// run whose findings others read (`restrictSystemScope`).
pub fn reads_company_ai_chats(props: &InteractionProps, project_id: Uuid) -> bool {
    if props.audience().is_some() {
        return false;
    }
    if props.is_root || props.is_master_admin {
        return true;
    }
    let held = RbacEngine::held_permissions_for(props, Some(&project_id.to_string()));
    held.find_table_wide_block(&COMPANY_AI_CHAT_READERS)
        .is_none()
        && held.is_granted_any(&COMPANY_AI_CHAT_READERS, None)
}

/// Works out whose telemetry someone may read, table by table: `ou-analytics-api`'s read scopes
/// on a server.
#[async_trait]
pub trait TelemetryReadScopes: Send + Sync {
    /// The resources whose rows of the telemetry table `table` `props` may read: none when they
    /// may not read the table at all.
    async fn read_scope(
        &self,
        props: &InteractionProps,
        table: &str,
    ) -> Result<TelemetryScope, String>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};

    #[test]
    fn only_owners_and_admins_read_the_company_ai_tools_chats() {
        const PROJECT: &str = "a1111111-1111-4111-8111-111111111111";
        const OTHER_PROJECT: &str = "b2222222-2222-4222-8222-222222222222";
        let project = Uuid::parse_str(PROJECT).unwrap_or_default();
        let other_project = Uuid::parse_str(OTHER_PROJECT).unwrap_or_default();
        let with = |permissions: Vec<UserPermission>| {
            let mut props = InteractionProps::for_user("user", Some(PROJECT.to_owned()));
            props.user_tenant_access_permission.insert(
                PROJECT.to_owned(),
                UserTenantAccessPermission {
                    permissions,
                    is_sso_sign_in_awaited: false,
                },
            );
            props
        };
        let block = |permission: &str| UserPermission {
            is_block_permission: true,
            ..UserPermission::allow(permission)
        };
        for role in COMPANY_AI_CHAT_READERS {
            assert!(
                reads_company_ai_chats(&with(vec![UserPermission::allow(role)]), project),
                "{role}"
            );
            // Held in this project, not in another.
            assert!(
                !reads_company_ai_chats(&with(vec![UserPermission::allow(role)]), other_project),
                "{role}"
            );
        }
        for permission in [
            "ProjectMember",
            "Viewer",
            "TelemetryAdmin",
            "ReadTelemetryServiceTraces",
        ] {
            assert!(
                !reads_company_ai_chats(&with(vec![UserPermission::allow(permission)]), project),
                "{permission}"
            );
        }
        // A team's block on either role takes the chats away, as Node's `holdsAnyOf` does.
        for blocked in COMPANY_AI_CHAT_READERS {
            assert!(
                !reads_company_ai_chats(
                    &with(vec![
                        UserPermission::allow("ProjectOwner"),
                        UserPermission::allow("ProjectAdmin"),
                        block(blocked),
                    ]),
                    project
                ),
                "{blocked}"
            );
        }
        assert!(reads_company_ai_chats(&InteractionProps::root(), project));
    }

    #[test]
    fn a_scope_is_written_as_conditions_on_the_resource() {
        assert!(TelemetryScope::project_wide().is_project_wide());
        assert!(TelemetryScope::project_wide().conditions().is_empty());
        assert_eq!(
            TelemetryScope::nothing().conditions(),
            vec![format!("primaryEntityId IN ('{NO_RESOURCE_ID}')")]
        );
        let scope = TelemetryScope {
            readable_ids: Some(vec!["A1".to_string(), "b2".to_string()]),
            blocked_ids: vec!["b2".to_string(), "c'3".to_string()],
        };
        assert!(!scope.is_project_wide());
        assert_eq!(
            scope.conditions(),
            vec![
                "primaryEntityId IN ('a1')".to_string(),
                r"primaryEntityId NOT IN ('b2', 'c\'3')".to_string(),
            ]
        );
        // Only blocks: every resource less those.
        let blocked = TelemetryScope {
            readable_ids: None,
            blocked_ids: vec!["d4".to_string()],
        };
        assert_eq!(
            blocked.conditions(),
            vec!["primaryEntityId NOT IN ('d4')".to_string()]
        );
    }

    /// A run whose findings others read reads every resource's rows but those set apart from one
    /// of them, and no company AI tool's chats.
    #[test]
    fn a_run_that_reads_for_others_leaves_out_what_is_set_apart_from_one_of_them() {
        let audience = ReadAudience {
            telemetry_blocked_ids: vec!["D4".to_string()],
            ..ReadAudience::default()
        };
        for table in ["LogItemV3", "SpanItemV3", "MetricItemV3", "ExceptionItemV3"] {
            assert_eq!(
                TelemetryScope::of_audience(&audience, table).conditions(),
                vec!["primaryEntityId NOT IN ('d4')".to_string()],
                "{table}"
            );
            let nobody_limited = ReadAudience::default();
            assert!(TelemetryScope::of_audience(&nobody_limited, table).is_project_wide());
        }
        // The rows of these belong to no resource.
        for table in ["AuditLogV2", "CloudCostV1"] {
            assert!(TelemetryScope::of_audience(&audience, table).is_project_wide());
        }
        assert!(!reads_company_ai_chats(&audience.read_props(), Uuid::nil()));
    }
}

#[cfg(test)]
#[path = "telemetry_read_scope_tests.rs"]
mod coverage_tests;
