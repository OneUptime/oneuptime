//! A project's Data Security settings (Node's `DataSecuritySettingService.getOrCreateForProject`
//! at `9d77202ce4e`): its row, made with the defaults the first time it is needed.

use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{json, Map};
use sqlx::PgPool;
use uuid::Uuid;

/// What the evaluation and its integrations read of the settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// Whether the project's stores are checked at all.
    pub is_configuration_scan_enabled: bool,
    /// Whether a Critical issue opens a security case.
    pub open_cases_for_critical_issues: bool,
    /// Whether a Critical issue raises an alert.
    pub raise_alerts_for_critical_issues: bool,
    /// The severity it is raised at.
    pub alert_severity_id: Option<Uuid>,
    /// Whether a Critical issue declares an incident.
    pub declare_incidents_for_critical_issues: bool,
    /// The severity it is declared at.
    pub incident_severity_id: Option<Uuid>,
    /// Whether a store's owners are emailed about its new issues.
    pub notify_owners: bool,
    /// How many hours lie between two scans of a store.
    pub content_scan_interval_in_hours: i64,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Settings {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            is_configuration_scan_enabled: row.try_get("isConfigurationScanEnabled")?,
            open_cases_for_critical_issues: row.try_get("openCasesForCriticalIssues")?,
            raise_alerts_for_critical_issues: row.try_get("raiseAlertsForCriticalIssues")?,
            alert_severity_id: row.try_get("alertSeverityId")?,
            declare_incidents_for_critical_issues: row
                .try_get("declareIncidentsForCriticalIssues")?,
            incident_severity_id: row.try_get("incidentSeverityId")?,
            notify_owners: row.try_get("notifyOwners")?,
            content_scan_interval_in_hours: row
                .try_get::<i32, _>("contentScanIntervalInHours")?
                .into(),
        })
    }
}

async fn read(pool: &PgPool, project_id: Uuid) -> Result<Option<Settings>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "isConfigurationScanEnabled", "openCasesForCriticalIssues",
                  "raiseAlertsForCriticalIssues", "alertSeverityId",
                  "declareIncidentsForCriticalIssues", "incidentSeverityId", "notifyOwners",
                  "contentScanIntervalInHours"
           FROM "DataSecuritySetting" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
}

/// `getOrCreateForProject`: the project's settings, made with the defaults when it has none;
/// another server that makes them first is no failure.
pub async fn settings_of(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Settings, String> {
    if let Some(settings) = read(pool, project_id).await.map_err(|e| e.to_string())? {
        return Ok(settings);
    }
    let table = find_table("DataSecuritySetting").ok_or("the settings table is unknown")?;
    let row = Map::from_iter([("projectId".to_string(), json!(project_id.to_string()))]);
    let made: Result<_, DbError> = service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await;
    match read(pool, project_id).await.map_err(|e| e.to_string())? {
        Some(settings) => Ok(settings),
        None => Err(match made {
            Ok(_) => "the project's Data Security settings were not saved".to_string(),
            Err(error) => error.to_string(),
        }),
    }
}
