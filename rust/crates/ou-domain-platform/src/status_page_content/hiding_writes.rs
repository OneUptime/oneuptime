//! The writes that can take something off a status page (Node's `StatusPageOverviewCache`).
//!
//! What a status page shows is kept for some seconds, for everybody who opens it. A write that can
//! hide a part of it says so before it is answered, so that the next reader gets the page without
//! it. An update that can only change what the page goes on showing says nothing: it is seen once
//! what is kept runs out.

use super::shared_reads::StatusPageGenerations;
use async_trait::async_trait;
use ou_db_pg::written_rows::{RowsWritten, WrittenRowsListener};
use ou_db_pg::{HookRegistryError, PgHookRegistry};
use std::sync::Arc;

/// What a status page is set up with.
const CONFIGURATION_TABLES: [&str; 8] = [
    "StatusPage",
    "StatusPageGroup",
    "StatusPageResource",
    "StatusPageMonitorRule",
    "StatusPageMonitorGroupRule",
    "StatusPageHeaderLink",
    "StatusPageFooterLink",
    "StatusPageSSO",
];

/// What OneUptime notes on a page as it works. No reader sees it.
const UNSEEN_PAGE_COLUMNS: [&str; 2] = ["isOwnerNotifiedOfResourceCreation", "sendNextReportBy"];

/// The records a status page shows, and those that bring one there, each with the columns by
/// which an update can take one off the page.
const SHOWN_TABLES: [(&str, &[&str]); 12] = [
    (
        "Incident",
        &[
            "isVisibleOnStatusPage",
            "showPostmortemOnStatusPage",
            "isPrivate",
            "isScopedToStatusPages",
            "statusPages",
            "monitors",
        ],
    ),
    ("IncidentEpisode", &["isVisibleOnStatusPage", "isPrivate"]),
    ("IncidentEpisodeMember", &[]),
    ("IncidentEpisodePublicNote", &[]),
    ("IncidentPublicNote", &[]),
    (
        "ScheduledMaintenance",
        &[
            "isVisibleOnStatusPage",
            "publishOnStatusPageAt",
            "statusPages",
            "monitors",
        ],
    ),
    ("ScheduledMaintenancePublicNote", &[]),
    (
        "StatusPageAnnouncement",
        &[
            "showAnnouncementAt",
            "endAnnouncementAt",
            "statusPages",
            "monitors",
        ],
    ),
    ("Monitor", &["isArchived"]),
    ("MonitorGroup", &[]),
    ("MonitorGroupResource", &[]),
    ("Form", &["isEnabled", "requireSignIn"]),
];

/// Whether a write of one of the tables above can take something off a status page.
fn can_hide(written: &RowsWritten<'_>) -> bool {
    let columns = &written.columns;
    if columns.is_empty() {
        // Rows were made, deleted, or moved in their list, and which of it is not said.
        return true;
    }
    let shown = SHOWN_TABLES
        .iter()
        .find(|(table, _)| *table == written.table_name);
    match shown {
        Some((_, hiding)) => columns.iter().any(|column| hiding.contains(column)),
        None => columns
            .iter()
            .any(|column| !UNSEEN_PAGE_COLUMNS.contains(column)),
    }
}

#[async_trait]
impl WrittenRowsListener for StatusPageGenerations {
    async fn rows_written(&self, written: RowsWritten<'_>) {
        if can_hide(&written) {
            self.start_new(&written.project_ids).await;
        }
    }
}

/// Has every write through a service `registry` is handed to that can take something off a status
/// page start a new one of `generations`.
pub fn announce_writes(
    registry: &mut PgHookRegistry,
    generations: &Arc<StatusPageGenerations>,
) -> Result<(), HookRegistryError> {
    let shown = SHOWN_TABLES.iter().map(|(table, _)| table);
    for table in CONFIGURATION_TABLES.iter().chain(shown) {
        registry.tell_of_writes(table, Arc::clone(generations) as _)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{find_table, InMemoryPgExecutor, InteractionProps, PgService, PgServiceConfig};
    use serde_json::{json, Map, Value};
    use uuid::Uuid;

    const PROJECT: &str = "6f1c1c0e-8d4e-4a5b-9c43-3a4f0f5f7a01";

    fn hides(table: &str, columns: &[&str]) -> bool {
        can_hide(&RowsWritten {
            table_name: find_table(table).map_or("", |table| table.table_name),
            project_ids: vec![PROJECT.to_string()],
            columns: columns.to_vec(),
            are_deleted: false,
        })
    }

    #[test]
    fn an_update_that_can_hide_something_is_told_from_one_that_cannot() {
        for (table, columns) in [
            ("Incident", ["title", "isVisibleOnStatusPage"]),
            ("Incident", ["title", "isPrivate"]),
            ("Incident", ["title", "showPostmortemOnStatusPage"]),
            ("Incident", ["title", "isScopedToStatusPages"]),
            ("Incident", ["title", "monitors"]),
            ("IncidentEpisode", ["title", "isPrivate"]),
            ("ScheduledMaintenance", ["title", "publishOnStatusPageAt"]),
            ("ScheduledMaintenance", ["title", "statusPages"]),
            ("StatusPageAnnouncement", ["title", "endAnnouncementAt"]),
            ("StatusPageResource", ["order", "showCurrentStatus"]),
            ("StatusPage", ["sendNextReportBy", "pageTitle"]),
            ("Monitor", ["name", "isArchived"]),
            ("Form", ["name", "isEnabled"]),
            ("Form", ["name", "requireSignIn"]),
        ] {
            assert!(hides(table, &columns), "{table}: {columns:?}");
        }
        for (table, columns) in [
            ("Incident", ["title", "currentIncidentStateId"]),
            ("IncidentEpisode", ["title", "description"]),
            ("IncidentPublicNote", ["note", "postedAt"]),
            ("ScheduledMaintenance", ["title", "endsAt"]),
            ("StatusPageAnnouncement", ["title", "description"]),
            (
                "StatusPage",
                ["sendNextReportBy", "isOwnerNotifiedOfResourceCreation"],
            ),
            ("Monitor", ["name", "currentMonitorStatusId"]),
        ] {
            assert!(!hides(table, &columns), "{table}: {columns:?}");
        }
        for table in ["Incident", "IncidentPublicNote", "StatusPageGroup"] {
            assert!(hides(table, &[]), "a row of {table} that was deleted");
        }
    }

    /// A write counts for the projects whose rows it wrote, and for every project where it does
    /// not say whose they were.
    #[tokio::test]
    async fn a_new_generation_is_of_the_projects_that_are_named_alone() {
        let generations = StatusPageGenerations::new(Arc::new(LocalCacheBackend::new(100)), None);
        let elsewhere = Uuid::new_v4().to_string();
        let first = (
            generations.of(PROJECT).await,
            generations.of(&elsewhere).await,
        );
        generations.start_new(&[PROJECT.to_string()]).await;
        assert_ne!(generations.of(PROJECT).await, first.0);
        assert_eq!(generations.of(&elsewhere).await, first.1);
        generations.start_new(&[]).await;
        assert_ne!(generations.of(&elsewhere).await, first.1);
    }

    /// The columns named above are the tables' own, or lists of other records they have.
    #[test]
    fn every_table_and_column_named_here_is_one() {
        for (name, columns) in SHOWN_TABLES {
            let table = find_table(name);
            assert!(table.is_some(), "there is no table {name}");
            for column in columns {
                let is_known = table.is_some_and(|table| {
                    let mut lists = table.relations().iter();
                    table.find_column(column).is_some()
                        || lists.any(|list| list.property_name == *column)
                });
                assert!(is_known, "{name}.{column}");
            }
        }
    }

    /// A write through a server's database service starts a new generation once its rows are
    /// written; one that hides nothing, or that finds no row, does not.
    #[tokio::test]
    async fn what_leaves_a_page_starts_a_new_generation() -> Result<(), Box<dyn std::error::Error>>
    {
        let cache = Arc::new(LocalCacheBackend::new(100));
        let generations = Arc::new(StatusPageGenerations::new(cache, None));
        let mut hooks = PgHookRegistry::new();
        announce_writes(&mut hooks, &generations)?;
        let rows = Arc::new(InMemoryPgExecutor::new());
        let service = PgService::new(
            rows.clone(),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let row =
            |value: Value| -> Map<String, Value> { value.as_object().cloned().unwrap_or_default() };
        let ids = [Uuid::new_v4(), Uuid::new_v4()];
        for id in ids {
            let incident = json!({
                "_id": id, "projectId": PROJECT, "title": "API down",
                "isVisibleOnStatusPage": true,
            });
            rows.seed_row("Incident", row(incident));
        }
        let props = InteractionProps {
            tenant_id: Some(PROJECT.to_string()),
            ..InteractionProps::root()
        };
        let incidents = find_table("Incident").ok_or("no such table")?;
        let first = generations.of(PROJECT).await;

        for (id, change) in [
            (ids[0], json!({ "title": "API slow" })),
            (Uuid::new_v4(), json!({ "isVisibleOnStatusPage": false })),
        ] {
            (service.update_one_by_id(incidents, id, row(change), None, &props)).await?;
        }
        assert_eq!(generations.of(PROJECT).await, first);

        let mut seen = vec![first];
        let hidden = row(json!({ "isVisibleOnStatusPage": false }));
        (service.update_one_by_id(incidents, ids[0], hidden, None, &props)).await?;
        seen.push(generations.of(PROJECT).await);
        for (id, is_for_good) in [(ids[0], false), (ids[1], true)] {
            (service.delete_one_by_id(incidents, id, is_for_good, &props)).await?;
            seen.push(generations.of(PROJECT).await);
        }
        let count = seen.len();
        seen.sort();
        seen.dedup();
        assert_eq!(
            seen.len(),
            count,
            "a write that hides started no generation"
        );
        Ok(())
    }
}
