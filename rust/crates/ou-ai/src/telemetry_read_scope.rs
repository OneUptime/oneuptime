//! Whose telemetry someone may read (Node's `TelemetryReadScope`): the resources (services,
//! hosts, clusters, monitors, ...) whose rows of a telemetry table they may read, as the
//! analytics permission layer works them out (`ModelPermission.getReadScope`).
//!
//! `ou-analytics-api` works a scope out ([`TelemetryReadScopes`]); OneUptime AI holds what a
//! tool reads to it when it runs a tool for someone who may read only some resources' telemetry
//! (see `PgClickHouseToolExecutor::with_telemetry_scopes`).

use async_trait::async_trait;
use ou_db_pg::InteractionProps;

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
                .map(|id| format!("'{}'", id.replace('\\', "\\\\").replace('\'', "\\'")))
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
}
