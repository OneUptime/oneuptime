//! Who reads what a fix posts (Node's `RemediationReadAudience`, #9612).
//!
//! A fix OneUptime AI works out for an incident or an alert - a runbook it picks, the commands it
//! runs or proposes, the changes it makes through the project's MCP servers - posts its plan, its
//! reasoning and its outcome to the record's feed, card and channels: everyone who may see the
//! record reads them. So a fix reads as an investigation does ([`crate::run_readers`]), its tools
//! and its starting context alike.
//!
//! Beside what the record names itself, what the fix acts on is read whoever owns it and whatever
//! labels it carries: the cluster or resource of its round, which the round's announcement named
//! before it started, and the Runners, clusters and runbooks of its rule, which the rule's author
//! chose. Refusing one would stop the fixes people asked for, and name it anyway in saying why.

use ou_db_pg::find_table;
use ou_db_pg::read_audience::kind_name;
use ou_db_pg::read_audience_reader::ReadAudienceSubject;
use uuid::Uuid;

use crate::investigation::QueuedRunServices;
use crate::run_readers::RunReaders;

use super::suggestion::Subject;

/// The readers of a fix of `subject` that acts on `targets`, records by their table
/// (`forFix`).
///
/// # Errors
///
/// They could not be worked out: the fix reads nothing and is tried again.
pub(super) async fn fix_readers(
    services: &QueuedRunServices,
    project_id: Uuid,
    subject: Subject,
    targets: impl IntoIterator<Item = (&'static str, Uuid)>,
) -> Result<RunReaders, String> {
    let mut read_for = ReadAudienceSubject {
        project_id,
        ..ReadAudienceSubject::default()
    };
    match subject {
        Subject::Incident(id) => read_for.incident_id = Some(id),
        Subject::Alert(id) => read_for.alert_id = Some(id),
    }
    for (table, id) in targets {
        let kind = find_table(table).map_or(table, kind_name);
        let named = read_for.targets.entry(kind.to_string()).or_default();
        named.push(id.to_string());
    }
    RunReaders::of_subject(
        &services.pool,
        services.model_service.as_ref(),
        services.clickhouse.as_ref(),
        &read_for,
    )
    .await
}
