//! What OneUptime AI's toolbox reads of this domain (`ou_ai::incidents_tool_reads`), as Node's
//! toolbox read it: how pages reach the person whose paging it sets up ([`crate::readiness`]),
//! and, as whoever asks may see it:
//!
//! - `get_setup_health`: the project's Setup Health (`SetupHealthService.getForCaller`), each
//!   finding with the page that fixes it ([`crate::setup_health::tool`]);
//! - `who_is_told`: who a monitor - named by its id, its name or its address - tells when it goes
//!   down (`WhoIsToldService.getForMonitor`), in the card's words
//!   ([`crate::who_is_told::for_model`]);
//! - what became of a test page that was sent from an answer of Ask AI, as the Dashboard's result
//!   of it says (`OnCallTestPageService.getResult`).
//!
//! The app installs it at boot ([`ou_ai::incidents_tool_reads::install_incidents_tool_reader`]).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::incidents_tool_reads::{
    no_monitor_named, FoundMonitor, IncidentsToolRead, IncidentsToolReader,
};
use ou_ai::setup_actions::monitor_records::parse_website_address;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::paging_methods::Reach;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::incidents_api::monitor_who_is_told;
use crate::oncall_api::read_test_page_result;
use crate::readiness;
use crate::setup_health::service::answer_for_caller;
use crate::setup_health::tool::tool_data;
use crate::state::IncidentsDomainState;
use crate::who_is_told::for_model::describe_for_model;

/// OneUptime AI's reads of the incidents domain.
#[derive(Debug, Clone)]
pub struct IncidentsAiToolReader {
    state: Arc<IncidentsDomainState>,
}

impl IncidentsAiToolReader {
    /// A reader of `state`'s projects.
    pub fn new(state: Arc<IncidentsDomainState>) -> Self {
        Self { state }
    }

    /// Filters `candidates` to monitors `props` may read in `project_id`, as Node's
    /// `MonitorService.findBy` / `findOneBy` read them (`props: ctx.props`).
    async fn readable_monitor_ids(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        candidates: &[Uuid],
    ) -> Result<HashSet<Uuid>, String> {
        if candidates.is_empty() || props.reads_everything() {
            return Ok(candidates.iter().copied().collect());
        }
        let service = match self.state.record_service() {
            Some(service) => service,
            None => match self.state.incidents_store.pg_pool() {
                Some(pool) => Arc::new(PgService::new(
                    Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                    PgServiceConfig {
                        encryption_secret: self.state.encryption_secret.clone(),
                        ..PgServiceConfig::without_key()
                    },
                )),
                None => return Ok(candidates.iter().copied().collect()),
            },
        };
        let Some(table) = find_table("Monitor") else {
            return Ok(HashSet::new());
        };
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({
                "_type": "Includes",
                "value": candidates.iter().map(ToString::to_string).collect::<Vec<_>>()
            }),
        );
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let limit = u32::try_from(candidates.len()).unwrap_or(100);
        let found = service
            .find_by(table, query, Some(&select), None, 0, limit, props, false)
            .await
            .map_err(|error| error.to_string())?;
        Ok(found
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str))
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect())
    }

    /// The monitor `named` names, by its id, else by its name (case aside), else - for
    /// "https://example.com" - by the name the website setup gives an address: an exact name
    /// first, then the newest, held to the monitors `props` may read (`findMonitor`).
    async fn find_monitor(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        named: &str,
    ) -> Result<Option<Uuid>, String> {
        if named.is_empty() {
            return Ok(None);
        }
        let project = project_id.to_string();
        let store = &self.state.incidents_store;
        if is_valid_uuid(named) {
            let monitor = store
                .get_monitor(&named.to_lowercase())
                .await
                .map_err(|error| error.to_string())?;
            let Some(id) = monitor
                .filter(|monitor| monitor.project_id.eq_ignore_ascii_case(&project))
                .and_then(|monitor| Uuid::parse_str(&monitor.id).ok())
            else {
                return Ok(None);
            };
            let readable = self.readable_monitor_ids(project_id, props, &[id]).await?;
            return Ok(readable.contains(&id).then_some(id));
        }
        // `QueryHelper.findWithSameTextAnyOf`: each name lower-cased and trimmed.
        let mut candidates = vec![named.trim().to_lowercase()];
        if let Some(address) = parse_website_address(named) {
            candidates.push(address.monitor_name.trim().to_lowercase());
        }
        let monitors: Vec<(Uuid, Option<String>)> = match store.pg_pool() {
            Some(pool) => sqlx::query_as(
                r#"SELECT "_id", "name" FROM "Monitor"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("name") = ANY($2)
                   ORDER BY "createdAt" DESC
                   LIMIT 100"#,
            )
            .bind(project_id)
            .bind(&candidates)
            .fetch_all(pool)
            .await
            .map_err(|error| format!("Could not read the monitors: {error}"))?,
            None => store
                .list_monitors(&project)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter(|monitor| candidates.contains(&monitor.name.to_lowercase()))
                .filter_map(|monitor| {
                    Uuid::parse_str(&monitor.id)
                        .ok()
                        .map(|id| (id, Some(monitor.name)))
                })
                .take(10)
                .collect(),
        };
        let ids: Vec<Uuid> = monitors.iter().map(|(id, _)| *id).collect();
        let readable = self.readable_monitor_ids(project_id, props, &ids).await?;
        let readable_monitors: Vec<&(Uuid, Option<String>)> = monitors
            .iter()
            .filter(|(id, _)| readable.contains(id))
            .take(10)
            .collect();
        let lower = named.trim().to_lowercase();
        Ok(readable_monitors
            .iter()
            .find(|(_, name)| name.as_deref().unwrap_or_default().trim().to_lowercase() == lower)
            .or_else(|| readable_monitors.first())
            .map(|(id, _)| *id))
    }
}

/// `ObjectID.isValidUUID`: the 8-4-4-4-12 hex form.
fn is_valid_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

#[async_trait]
impl IncidentsToolReader for IncidentsAiToolReader {
    async fn setup_health(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        include_dismissed: bool,
    ) -> Result<IncidentsToolRead, String> {
        let answer = answer_for_caller(&self.state, project_id, props, false)
            .await
            .map_err(|error| error.to_string())?;
        Ok(IncidentsToolRead::json(
            &tool_data(&answer, include_dismissed),
            answer.findings.len(),
        ))
    }

    async fn who_is_told(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        monitor: &str,
    ) -> Result<IncidentsToolRead, String> {
        let Some(monitor_id) = self.find_monitor(project_id, props, monitor).await? else {
            return Err(no_monitor_named(monitor));
        };
        // As the person may see it: what they may not read of the chain is taken out.
        let result = monitor_who_is_told(
            &self.state,
            props,
            &project_id.to_string(),
            &monitor_id.to_string(),
        )
        .await
        .map_err(|error| error.to_string())?;
        let criteria = result
            .get("criteria")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        Ok(IncidentsToolRead {
            text: describe_for_model(&result),
            row_count: criteria,
            found_monitor: Some(FoundMonitor {
                id: monitor_id,
                name: result["monitorName"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            }),
        })
    }

    async fn reach_of(&self, project_id: Uuid, user_id: Uuid) -> Result<Option<Reach>, String> {
        readiness::reach_of(
            self.state.oncall_store.as_ref(),
            &project_id.to_string(),
            &user_id.to_string(),
        )
        .await
        .map_err(|error| error.to_string())
    }

    async fn test_page_result(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        execution_log_id: Uuid,
    ) -> Result<Map<String, Value>, String> {
        // Whoever asks, in the project they ask in: the result itself says who may read it.
        let asker = InteractionProps {
            tenant_id: Some(project_id.to_string()),
            ..props.clone()
        };
        read_test_page_result(&self.state, &asker, &execution_log_id.to_string())
            .await
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_hyphenated_form_is_an_id() {
        assert!(is_valid_uuid("0B6B4FD3-4d3f-4f2e-9f43-6a1e2f3b4c5d"));
        assert!(!is_valid_uuid("0b6b4fd34d3f4f2e9f436a1e2f3b4c5d"));
        assert!(!is_valid_uuid("example.com"));
    }
}
