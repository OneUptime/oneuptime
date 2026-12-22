//! Who reads what a fix posts (Node's `RemediationReadAudience`, and the parts of
//! `ReadAudienceReader` and `ReadAudiencePermission` a fix's own reads take, #9612).
//!
//! A fix OneUptime AI works out for an incident or an alert posts its pick, its reasoning and
//! its outcome to the record's feed and channels: everyone who may see the record reads them.
//! So what a fix reads by itself - the runbooks it chooses from, the incidents and alerts its
//! track records name - is read only as every one of them may read it:
//!
//! - a kind no team, custom role or API key of the project reads only by owner or label is read
//!   whole: nothing is lost in a project that narrows nobody;
//! - a kind somebody reads only by owner leaves out every record an owner sets apart, and one
//!   somebody reads only by label, or is blocked from by label, every record that carries a
//!   label;
//! - a private incident or alert is never read;
//! - what the fix names itself - the runbooks its rule names - is read whoever owns it and
//!   whatever labels it carries: the rule's author chose them, and the fix names them where it
//!   posts.
//!
//! What is left out is never named or counted: each read's own query leaves it out. The tools
//! the fix's run reads with leave out the project's other private incidents and alerts, as an
//! investigation's do ([`crate::toolbox::ToolCallerContext::shared_report_of`]).

use std::collections::{BTreeMap, BTreeSet};

use ou_db_pg::{
    find_table, leaves_reads_alone, operational_wildcard_for, DatabaseRequestType, LabelJoin,
    OwnerTableRegistry, RbacEngine,
};
use sqlx::PgPool;
use uuid::Uuid;

/// The kinds whose private records their owners alone read (`PRIVATE_KINDS`).
const PRIVATE_KINDS: [&str; 4] = ["Incident", "Alert", "IncidentEpisode", "AlertEpisode"];

/// The readers of a fix of an incident or an alert (`ReadAudience`), with what the fix names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FixAudience {
    /// The permissions some team or custom role of the project holds only for the records its
    /// members or the team own (`ownedOnlyPermissions`).
    owned_only_permissions: BTreeSet<String>,
    /// The permissions some team, custom role or API key holds only for records carrying some
    /// labels, or is blocked from for some labels (`labelledPermissions`).
    labelled_permissions: BTreeSet<String>,
    /// What the fix names itself, by model name (`named`).
    named: BTreeMap<&'static str, BTreeSet<Uuid>>,
}

impl FixAudience {
    /// The readers of a fix in `project_id` that names the runbooks `runbook_ids`
    /// (`RemediationReadAudience.forFix`). An error when they cannot be read: a fix that cannot
    /// tell who reads it is tried again, never run as OneUptime.
    pub async fn read(
        pool: &PgPool,
        project_id: Uuid,
        runbook_ids: &[Uuid],
    ) -> Result<Self, sqlx::Error> {
        // The project's rows that narrow somebody's reads (`readNarrowingRows`): a team's, or a
        // custom role's copy on a team, scoped to Owned - a block narrows by labels, or not at
        // all - and a team's, a custom role's or an API key's limited to or blocking labels.
        let rows: Vec<(String, bool)> = sqlx::query_as(
            r#"SELECT DISTINCT p."permission", TRUE AS "isOwnedOnly"
                 FROM "TeamPermission" p
                WHERE p."projectId" = $1 AND p."deletedAt" IS NULL AND p."scope" = 'Owned'
                  AND COALESCE(p."isBlockPermission", FALSE) = FALSE
                  AND COALESCE(p."permission", '') <> ''
               UNION
               SELECT DISTINCT p."permission", FALSE
                 FROM "TeamPermission" p
                WHERE p."projectId" = $1 AND p."deletedAt" IS NULL
                  AND COALESCE(p."permission", '') <> ''
                  AND EXISTS (SELECT 1 FROM "TeamPermissionLabel" l
                               WHERE l."teamPermissionId" = p."_id")
               UNION
               SELECT DISTINCT p."permission", FALSE
                 FROM "ApiKeyPermission" p
                WHERE p."projectId" = $1 AND p."deletedAt" IS NULL
                  AND COALESCE(p."permission", '') <> ''
                  AND EXISTS (SELECT 1 FROM "ApiKeyPermissionLabel" l
                               WHERE l."apiKeyPermissionId" = p."_id")"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await?;
        let mut audience = Self::default();
        for (permission, is_owned_only) in rows {
            if is_owned_only {
                audience.owned_only_permissions.insert(permission);
            } else {
                audience.labelled_permissions.insert(permission);
            }
        }
        if !runbook_ids.is_empty() {
            audience
                .named
                .insert("Runbook", runbook_ids.iter().copied().collect());
        }
        Ok(audience)
    }

    /// Whether no team, custom role or API key of the project reads anything only by owner or
    /// label (`narrowsNobody`): every kind is read whole, and only private records are left out.
    pub fn narrows_nobody(&self) -> bool {
        self.owned_only_permissions.is_empty() && self.labelled_permissions.is_empty()
    }

    /// Whether a permission that reads `table_name` - its own read permissions, or its
    /// wildcard - is among `permissions` (`isReadWithAnyOf`).
    fn is_read_with_any_of(table_name: &str, permissions: &BTreeSet<String>) -> bool {
        if permissions.is_empty() {
            return false;
        }
        let Some(table) = find_table(table_name) else {
            return false;
        };
        RbacEngine::table_permissions(table, DatabaseRequestType::Read)
            .iter()
            .copied()
            .chain(operational_wildcard_for(table, DatabaseRequestType::Read))
            .any(|permission| permissions.contains(permission))
    }

    /// Whether somebody reads `table_name` only by owner (`isNarrowedByOwners`).
    pub fn is_narrowed_by_owners(&self, table_name: &str) -> bool {
        OwnerTableRegistry::has_owner_tables(table_name)
            && !leaves_reads_alone(table_name)
            && Self::is_read_with_any_of(table_name, &self.owned_only_permissions)
    }

    /// Whether somebody reads `table_name` only for some labels, or is blocked from it for some
    /// (`isNarrowedByLabels`).
    pub fn is_narrowed_by_labels(&self, table_name: &str) -> bool {
        find_table(table_name).is_some_and(|table| table.access_control_column.is_some())
            && Self::is_read_with_any_of(table_name, &self.labelled_permissions)
    }

    /// The records of `table_name` the fix names itself (`getNamedIds`).
    pub fn named_ids(&self, table_name: &str) -> Vec<Uuid> {
        self.named
            .get(table_name)
            .map(|ids| ids.iter().copied().collect())
            .unwrap_or_default()
    }

    /// The records of `table_name` the audience reads, as a condition on the rows aliased
    /// `alias` (`getKeptCondition`, for a kind with labels and owners of its own): not private;
    /// owned by nobody, where some read of it is limited to owners; carrying no label, where
    /// some read of it is limited to or blocked from labels - or named by the fix, whose ids the
    /// caller binds as the `uuid[]` parameter `$named_param`. `None` when every record is read.
    pub fn kept_condition(
        &self,
        table_name: &str,
        alias: &str,
        named_param: usize,
    ) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if PRIVATE_KINDS.contains(&table_name) {
            parts.push(format!(r#"COALESCE({alias}."isPrivate", FALSE) = FALSE"#));
        }
        if self.is_narrowed_by_owners(table_name) {
            if let Some(owners) = OwnerTableRegistry::get(table_name) {
                parts.push(format!(
                    r#"NOT EXISTS (SELECT 1 FROM "{user}" o WHERE o."{fk}" = {alias}."_id" AND o."deletedAt" IS NULL)
                       AND NOT EXISTS (SELECT 1 FROM "{team}" o WHERE o."{fk}" = {alias}."_id" AND o."deletedAt" IS NULL)"#,
                    user = owners.owner_user_table,
                    team = owners.owner_team_table,
                    fk = owners.fk_column,
                ));
            }
        }
        if self.is_narrowed_by_labels(table_name) {
            if let Some(labels) = find_table(table_name).and_then(LabelJoin::of) {
                parts.push(format!(
                    r#"NOT EXISTS (SELECT 1 FROM "{join}" l WHERE l."{source}" = {alias}."_id")"#,
                    join = labels.join_table,
                    source = labels.source_fk,
                ));
            }
        }
        if parts.is_empty() {
            return None;
        }
        Some(format!(
            r#"(({}) OR {alias}."_id" = ANY(${named_param}::uuid[]))"#,
            parts.join(" AND ")
        ))
    }
}

impl FixAudience {
    /// [`FixAudience::kept_condition`], or a condition that keeps every row where the audience
    /// reads them all: either way the statement names `$named_param`, which the caller binds.
    pub fn kept_or_every_row(&self, table_name: &str, alias: &str, named_param: usize) -> String {
        self.kept_condition(table_name, alias, named_param)
            .unwrap_or_else(|| format!("(${named_param}::uuid[] IS NULL OR TRUE)"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audience(owned: &[&str], labelled: &[&str]) -> FixAudience {
        FixAudience {
            owned_only_permissions: owned.iter().map(|p| (*p).to_string()).collect(),
            labelled_permissions: labelled.iter().map(|p| (*p).to_string()).collect(),
            named: BTreeMap::new(),
        }
    }

    #[test]
    fn a_project_that_narrows_nobody_reads_every_runbook_and_leaves_out_private_records() {
        let audience = audience(&[], &[]);
        assert!(audience.narrows_nobody());
        assert_eq!(audience.kept_condition("Runbook", "r", 2), None);
        let kept = audience.kept_condition("Incident", "i", 3);
        assert_eq!(
            kept.as_deref(),
            Some(r#"((COALESCE(i."isPrivate", FALSE) = FALSE) OR i."_id" = ANY($3::uuid[]))"#)
        );
    }

    #[test]
    fn a_role_that_reads_runbooks_only_by_owner_or_label_sets_runbooks_apart() {
        let by_owner = audience(&["ReadRunbook"], &[]);
        assert!(by_owner.is_narrowed_by_owners("Runbook"));
        assert!(!by_owner.is_narrowed_by_labels("Runbook"));
        let kept = by_owner
            .kept_condition("Runbook", "r", 2)
            .unwrap_or_default();
        assert!(kept.contains(r#""RunbookOwnerUser""#), "{kept}");
        assert!(kept.contains(r#""RunbookOwnerTeam""#), "{kept}");
        assert!(!kept.contains("isPrivate"), "{kept}");

        let by_label = audience(&[], &["ReadRunbook"]);
        assert!(by_label.is_narrowed_by_labels("Runbook"));
        let kept = by_label
            .kept_condition("Runbook", "r", 2)
            .unwrap_or_default();
        assert!(kept.contains(r#""RunbookLabel""#), "{kept}");
        assert!(!kept.contains("Owner"), "{kept}");
    }

    #[test]
    fn a_read_that_keeps_every_row_still_names_its_parameter() {
        let audience = audience(&[], &[]);
        assert_eq!(
            audience.kept_or_every_row("Runbook", "r", 3),
            "($3::uuid[] IS NULL OR TRUE)"
        );
        let narrowed = audience_with(&["ReadRunbook"]);
        assert!(narrowed
            .kept_or_every_row("Runbook", "r", 3)
            .contains("$3::uuid[]"));
    }

    fn audience_with(owned: &[&str]) -> FixAudience {
        audience(owned, &[])
    }

    #[test]
    fn a_role_narrowed_on_another_kind_narrows_no_runbook() {
        let audience = audience(&["ReadMonitor"], &["ReadStatusPage"]);
        assert!(!audience.narrows_nobody());
        assert!(!audience.is_narrowed_by_owners("Runbook"));
        assert!(!audience.is_narrowed_by_labels("Runbook"));
        assert_eq!(audience.kept_condition("Runbook", "r", 2), None);
    }

    #[test]
    fn a_role_that_reads_everything_by_label_narrows_incidents_too() {
        let audience = audience(&[], &["ProjectMember"]);
        assert!(audience.is_narrowed_by_labels("Incident"));
        let kept = audience
            .kept_condition("Incident", "i", 3)
            .unwrap_or_default();
        assert!(kept.contains("isPrivate"), "{kept}");
        assert!(kept.contains(r#""IncidentLabel""#), "{kept}");
    }
}
