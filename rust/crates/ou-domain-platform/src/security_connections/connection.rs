//! A `SecurityEventConnection` as its runs read it: its settings with its credentials decrypted,
//! and where its polls have got to.

use crate::security_data_hooks::common::{date_of, id_of, select, table, text_of};
use chrono::{DateTime, Utc};
use ou_db_pg::{InteractionProps, PgRow, PgService};
use ou_model_hooks::saved_credentials::{title_of, SECURITY_EVENT_CONNECTION};
use ou_security_connectors::settings::{blocking_of, definition_of, parse_json_object};
use ou_security_connectors::{ConnectorSettings, Provider};
use serde_json::{Map, Value};
use std::fmt;
use uuid::Uuid;

/// The interval of a connection whose own is missing or zero.
const DEFAULT_POLL_INTERVAL_MINUTES: i64 = 5;

/// Refuses `settings` that take a saved connection somewhere else than `was_at`, its settings so
/// far, with a credential that is not among those `given` with them.
pub(crate) fn check_saved_credentials(
    was_at: &Map<String, Value>,
    settings: &ConnectorSettings,
    given: &Map<String, Value>,
) -> Result<(), String> {
    let fields = settings.provider.definition().secret_fields;
    SECURITY_EVENT_CONNECTION.check_documents(
        (was_at, &settings.config),
        (&settings.secrets, given),
        |key| title_of(fields, key),
    )
}

const COLUMNS: [&str; 18] = [
    "_id",
    "projectId",
    "name",
    "provider",
    "config",
    "secrets",
    "alertingOnly",
    "isEnabled",
    "pollIntervalInMinutes",
    "caseMinimumSeverity",
    "createdAt",
    "lastPolledAt",
    "lastSuccessfulPollAt",
    "lastEventIngestedAt",
    "lastError",
    "lastPollResult",
    "cursor",
    "blockingSettings",
];

/// One connection.
#[derive(Clone)]
pub struct Connection {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: String,
    /// Its product, when it is one of the catalog's.
    pub provider: Option<Provider>,
    /// Whether it is polled on its schedule.
    pub is_enabled: bool,
    /// How often, in minutes.
    pub poll_interval_in_minutes: i64,
    /// The severity an imported alert opens a case from.
    pub case_minimum_severity: Option<String>,
    /// When it was made.
    pub created_at: Option<DateTime<Utc>>,
    /// When it was last polled.
    pub last_polled_at: Option<DateTime<Utc>>,
    /// When a poll last read its window to the end.
    pub last_successful_poll_at: Option<DateTime<Utc>>,
    /// When an event last came through it.
    pub last_event_ingested_at: Option<DateTime<Utc>>,
    /// Why the last poll failed, or did not read everything.
    pub last_error: Option<String>,
    /// The last poll's result.
    pub last_poll_result: Map<String, Value>,
    /// The end of the last window read to its end.
    pub cursor: Option<String>,
    row: PgRow,
}

/// Its row holds its credentials: it is not printed.
impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("provider", &self.provider)
            .field("is_enabled", &self.is_enabled)
            .finish_non_exhaustive()
    }
}

impl Connection {
    /// The connection `id`, read as OneUptime itself; `None` when there is none.
    ///
    /// # Errors
    ///
    /// When PostgreSQL cannot be read.
    pub async fn read(service: &PgService, id: Uuid) -> Result<Option<Self>, String> {
        let table = table("SecurityEventConnection").map_err(|error| error.to_string())?;
        let row = service
            .find_one_by_id(
                table,
                id,
                Some(&select(&COLUMNS)),
                &InteractionProps::root(),
            )
            .await
            .map_err(|error| format!("The connection could not be read: {error}"))?;
        Ok(row.and_then(Self::of_row))
    }

    pub(super) fn of_row(row: PgRow) -> Option<Self> {
        let id = |column: &str| id_of(&row, column).and_then(|id| Uuid::parse_str(&id).ok());
        let text = |column: &str| text_of(&row, column).map(str::to_string);
        let date = |column: &str| row.get(column).and_then(date_of);
        let interval = row
            .get("pollIntervalInMinutes")
            .and_then(Value::as_i64)
            .filter(|minutes| *minutes != 0)
            .unwrap_or(DEFAULT_POLL_INTERVAL_MINUTES);
        Some(Self {
            id: id("_id")?,
            project_id: id("projectId")?,
            name: text("name").unwrap_or_default(),
            provider: text_of(&row, "provider").and_then(Provider::parse),
            is_enabled: row.get("isEnabled") != Some(&Value::Bool(false)),
            poll_interval_in_minutes: interval.max(1),
            case_minimum_severity: text("caseMinimumSeverity"),
            created_at: date("createdAt"),
            last_polled_at: date("lastPolledAt"),
            last_successful_poll_at: date("lastSuccessfulPollAt"),
            last_event_ingested_at: date("lastEventIngestedAt"),
            last_error: text("lastError").filter(|error| !error.is_empty()),
            last_poll_result: row
                .get("lastPollResult")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            cursor: text("cursor"),
            row,
        })
    }

    /// Its settings and credentials (`getConnectorSettings`). Never for a response or a log.
    ///
    /// # Errors
    ///
    /// When what is stored is none a product reads.
    pub fn settings(&self) -> Result<ConnectorSettings, String> {
        let definition = definition_of(self.row.get("provider"))?;
        Ok(ConnectorSettings {
            provider: definition.provider,
            config: parse_json_object(self.row.get("config"), "Configuration")?,
            secrets: parse_json_object(self.row.get("secrets"), "Credentials")?,
            alerting_only: self.row.get("alertingOnly") != Some(&Value::Bool(false)),
            blocking: blocking_of(
                self.row.get("blockingSettings"),
                &self.project_id.to_string(),
            ),
        })
    }

    /// Whether the connection's setting `key` is on: a `true` in its configuration.
    pub fn config_is_on(&self, key: &str) -> bool {
        parse_json_object(self.row.get("config"), "Configuration")
            .is_ok_and(|config| config.get(key) == Some(&Value::Bool(true)))
    }

    /// The connection's raw stored `blockingSettings` JSON value, if any.
    pub fn blocking_settings_raw(&self) -> Option<&Value> {
        self.row.get("blockingSettings")
    }
}
