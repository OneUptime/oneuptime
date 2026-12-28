//! What is kept of a deleted project where OneUptime is sold (`DeletedProjectService`): who had it,
//! how to reach them and what they paid for, so that somebody can ask what went wrong. On a
//! self-hosted server nobody would ask, and nothing is kept.

use super::extract_uuid_from_row;
use chrono::Utc;
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What is kept of the project itself, and what `"DeletedProject"` calls it.
const OF_THE_PROJECT: [(&str, &str); 14] = [
    ("_id", "projectId"),
    ("name", "projectName"),
    ("slug", "projectSlug"),
    ("createdAt", "projectCreatedAt"),
    ("createdByUserId", "projectCreatedByUserId"),
    ("planName", "planName"),
    ("paymentProviderPlanId", "paymentProviderPlanId"),
    ("paymentProviderCustomerId", "paymentProviderCustomerId"),
    (
        "paymentProviderSubscriptionId",
        "paymentProviderSubscriptionId",
    ),
    (
        "paymentProviderSubscriptionStatus",
        "paymentProviderSubscriptionStatus",
    ),
    (
        "paymentProviderSubscriptionSeats",
        "paymentProviderSubscriptionSeats",
    ),
    ("trialEndsAt", "trialEndsAt"),
    ("currentActiveMonitorsCount", "activeMonitorCount"),
    ("isBlocked", "wasProjectBlocked"),
];

/// What people said of their work when they signed up: what the project's creator said or, where
/// they left it empty, what the person who deleted it said.
const OF_THEIR_WORK: [&str; 4] = [
    "companyName",
    "companyPhoneNumber",
    "companySize",
    "jobRole",
];

fn selected<'a>(columns: impl Iterator<Item = &'a str>) -> Map<String, Value> {
    columns
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect()
}

/// The columns of a project to read before its delete for [`record_of`].
pub(super) fn read_of_the_project() -> Map<String, Value> {
    selected(OF_THE_PROJECT.iter().map(|(column, _)| *column))
}

/// What the person `id` said of themselves; nothing where there is no such person.
async fn person(service: &PgService, id: Option<Uuid>) -> Result<PgRow, DbError> {
    let (Some(id), Some(users)) = (id, find_table("User")) else {
        return Ok(PgRow::new());
    };
    let select = selected(["name", "email"].into_iter().chain(OF_THEIR_WORK));
    let props = InteractionProps::root_no_hooks();
    let found = service
        .find_one_by_id(users, id, Some(&select), &props)
        .await?;
    Ok(found.unwrap_or_default())
}

/// What is kept of `project`, which `delete_by` is about to delete.
pub(super) async fn record_of(
    service: &PgService,
    project: &PgRow,
    delete_by: &DeleteBy,
) -> Result<PgRow, DbError> {
    let deleted_by = delete_by.props.user_id.as_deref();
    let deleted_by = deleted_by.and_then(|id| Uuid::parse_str(id).ok());
    let creator = person(service, extract_uuid_from_row(project, "createdByUserId")).await?;
    let deleter = person(service, deleted_by).await?;
    let of = |row: &PgRow, column: &str| row.get(column).cloned().unwrap_or_default();
    let mut record: PgRow = OF_THE_PROJECT
        .iter()
        .map(|(column, name)| (name.to_string(), of(project, column)))
        .collect();
    record.extend(OF_THEIR_WORK.map(|column| {
        let said = [&creator, &deleter].map(|person| of(person, column));
        let said = said
            .into_iter()
            .find(|it| it.as_str().is_some_and(|it| !it.is_empty()));
        (column.to_string(), said.unwrap_or_default())
    }));
    record.extend(
        [
            ("projectDeletedAt", json!(Utc::now())),
            (
                "deletionReason",
                of(&delete_by.misc_data_props, "deletionReason"),
            ),
            ("projectDeletedByUserId", json!(deleted_by)),
            ("projectDeletedByUserName", of(&deleter, "name")),
            ("projectDeletedByUserEmail", of(&deleter, "email")),
            ("projectCreatedByUserName", of(&creator, "name")),
            ("projectCreatedByUserEmail", of(&creator, "email")),
        ]
        .map(|(name, value)| (name.to_string(), value)),
    );
    Ok(record)
}

/// Keeps `record` of a project that is gone.
pub(super) async fn keep(service: &PgService, record: PgRow) -> Result<(), DbError> {
    let table = find_table("DeletedProject");
    let table = table.ok_or(DbError::NotFound("DeletedProject".to_string()))?;
    let props = InteractionProps::root_no_hooks();
    service
        .create(table, record, &props, vec![])
        .await
        .map(drop)
}
