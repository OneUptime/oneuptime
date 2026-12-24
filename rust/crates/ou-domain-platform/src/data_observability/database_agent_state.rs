//! The Database Agents a database can be read through, and whether each can read one now (Node's
//! `DataObservabilityDatabaseAgents.ts`, at `9d77202ce4e`).
//!
//! A database server is the Databases product's record, so both are read as OneUptime, and only
//! what choosing one needs is handed back, of the servers the caller is told of
//! ([`DatabaseReach::readable_servers`]).

use crate::data_observability::database_agents::{
    database_agent_engine_of_kind, DATABASE_SERVER_RESOURCE_TYPE,
};
use crate::data_observability::js::js_trim;
use crate::data_observability::read_scope::{db, DatabaseReach};
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::work::{
    database_agent_engine_of_system, read_database_agent_posture,
    DatabaseAgentDataObservabilityPosture, DatabaseAgentEngine, DATABASE_AGENT_MIN_WORK_VERSION,
    DATABASE_AGENT_SERVER_WIDE_WORK_VERSION,
};
use ou_db_pg::DbError;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// The most servers the agent picker lists.
const MAX_AGENTS_LISTED: i64 = 200;
/// How long after it was last heard from an agent counts as online
/// (`RESOURCE_AI_AGENT_ALIVE_WINDOW_IN_MINUTES`).
const ALIVE_WINDOW_IN_MINUTES: i64 = 5;

/// Whether a Database Agent can read a database now (`DataObservabilityAgentState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseAgentState {
    /// On, connected, of an engine it reads.
    Ready,
    /// The database server has no Database Agent of its own registered.
    NoAgent,
    /// Its agent has not been heard from for a while.
    Offline,
    /// Its agent is older than Data Observability's agent work.
    NeedsUpdate,
    /// Its agent's own setting leaves Data Observability off.
    TurnedOff,
    /// Its engine is not one the agent reads for Data Observability yet.
    EngineNotSupported,
}

impl DatabaseAgentState {
    /// The state on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::NoAgent => "NoAgent",
            Self::Offline => "Offline",
            Self::NeedsUpdate => "NeedsUpdate",
            Self::TurnedOff => "TurnedOff",
            Self::EngineNotSupported => "EngineNotSupported",
        }
    }
}

/// The kind a database read through a Database Agent is collected as, by the agent's engine.
const fn kind_of_engine(engine: DatabaseAgentEngine) -> &'static str {
    match engine {
        DatabaseAgentEngine::Postgresql => "PostgreSQL",
        DatabaseAgentEngine::Mysql => "MySQL",
    }
}

/// A database server, with the Database Agent registered as it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentOfServer {
    /// The database server.
    pub database_server_id: Uuid,
    /// Its name.
    pub name: String,
    /// Its engine, as its collector reports it.
    pub system: Option<String>,
    agent: Option<RegisteredAgent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RegisteredAgent {
    version: Option<String>,
    is_online: bool,
    posture: Option<DatabaseAgentDataObservabilityPosture>,
}

impl AgentOfServer {
    fn from_row(row: &PgRow, now: DateTime<Utc>) -> Result<Self, sqlx::Error> {
        let agent_id: Option<Uuid> = row.try_get("agentId")?;
        let agent = match agent_id {
            Some(_) => {
                let status: Option<String> = row.try_get("connectionStatus")?;
                let last_alive_at: Option<DateTime<Utc>> = row.try_get("lastAliveAt")?;
                let posture: Option<Value> = row.try_get("posture")?;
                Some(RegisteredAgent {
                    version: row.try_get("agentVersion")?,
                    is_online: status.as_deref() == Some("connected")
                        && last_alive_at.is_some_and(|at| {
                            now - at <= Duration::minutes(ALIVE_WINDOW_IN_MINUTES)
                        }),
                    posture: posture
                        .as_ref()
                        .and_then(|posture| posture.get("dataObservability"))
                        .and_then(read_database_agent_posture),
                })
            }
            None => None,
        };
        Ok(Self {
            database_server_id: row.try_get("serverId")?,
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            system: row
                .try_get::<Option<String>, _>("dbSystem")?
                .filter(|system| !system.is_empty()),
            agent,
        })
    }

    /// Whether its agent can read a database of it, speaking `min_work_version` of the
    /// conversation (`getDatabaseAgentState`).
    pub fn state(&self, min_work_version: u32) -> DatabaseAgentState {
        if database_agent_engine_of_system(self.system.as_deref()).is_none() {
            return DatabaseAgentState::EngineNotSupported;
        }
        let Some(agent) = &self.agent else {
            return DatabaseAgentState::NoAgent;
        };
        if !agent.is_online {
            return DatabaseAgentState::Offline;
        }
        match &agent.posture {
            Some(posture) if posture.work_version >= min_work_version => {
                if posture.is_on {
                    DatabaseAgentState::Ready
                } else {
                    DatabaseAgentState::TurnedOff
                }
            }
            _ => DatabaseAgentState::NeedsUpdate,
        }
    }

    fn to_json(&self) -> Value {
        let engine = database_agent_engine_of_system(self.system.as_deref());
        let agent = self.agent.as_ref();
        json!({
            "databaseServerId": self.database_server_id.to_string(),
            "name": self.name,
            "engine": self.system,
            "kind": engine.map(kind_of_engine),
            "state": self.state(DATABASE_AGENT_MIN_WORK_VERSION).as_str(),
            "agentVersion": agent
                .and_then(|agent| agent.version.as_deref())
                .filter(|version| !version.is_empty()),
            "runsCustomSql": agent
                .and_then(|agent| agent.posture.as_ref())
                .is_some_and(|posture| posture.runs_custom_sql),
        })
    }
}

/// What a store needs of its Database Agent (`getRequiredDatabaseAgentWorkVersion`): the second
/// version to read every database of a MySQL server at once, the first otherwise.
fn required_work_version(kind: Option<&str>, database_name: Option<&str>) -> u32 {
    let is_server_wide = database_agent_engine_of_kind(kind)
        .is_some_and(DatabaseAgentEngine::supports_server_wide)
        && js_trim(database_name.unwrap_or_default()).is_empty();
    if is_server_wide {
        DATABASE_AGENT_SERVER_WIDE_WORK_VERSION
    } else {
        DATABASE_AGENT_MIN_WORK_VERSION
    }
}

/// Whether a store's Database Agent can read this very store now
/// (`getDatabaseAgentStateForStore`).
pub fn agent_state_for_store(
    agent: Option<&AgentOfServer>,
    kind: Option<&str>,
    database_name: Option<&str>,
) -> DatabaseAgentState {
    agent.map_or(DatabaseAgentState::NoAgent, |agent| {
        agent.state(required_work_version(kind, database_name))
    })
}

/// Every database server of the project with a Database Agent of its own that the caller is told
/// of, by name, with whether it can read a database now (`DataObservabilityDatabaseAgents.list`).
pub async fn list_database_agents(
    pool: &PgPool,
    project_id: Uuid,
    databases: &DatabaseReach<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<Value>, DbError> {
    let rows = sqlx::query(
        r#"SELECT s."_id" AS "serverId", s."name", s."dbSystem", a."_id" AS "agentId",
                  a."agentVersion", a."posture", a."lastAliveAt", a."connectionStatus"
           FROM "ResourceAiAgent" a
           INNER JOIN "DatabaseServer" s
             ON s."_id" = a."resourceId" AND s."projectId" = a."projectId"
           WHERE a."projectId" = $1 AND a."resourceType" = $2 AND a."deletedAt" IS NULL
             AND s."deletedAt" IS NULL AND s."isArchived" = false
           ORDER BY s."name" ASC, s."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(DATABASE_SERVER_RESOURCE_TYPE)
    .bind(MAX_AGENTS_LISTED)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let agents = rows
        .iter()
        .map(|row| AgentOfServer::from_row(row, now))
        .collect::<Result<Vec<_>, _>>()
        .map_err(db)?;
    let servers: Vec<Uuid> = agents
        .iter()
        .map(|agent| agent.database_server_id)
        .collect();
    let told = databases.readable_servers(pool, &servers).await?;
    Ok(agents
        .iter()
        .filter(|agent| {
            told.as_ref()
                .is_none_or(|told| told.contains(&agent.database_server_id))
        })
        .map(AgentOfServer::to_json)
        .collect())
}

/// The servers named, each with its agent, by server (`readByServer`): a database's page and the
/// list of databases. A server not found is absent.
pub async fn read_agents_by_server(
    pool: &PgPool,
    project_id: Uuid,
    server_ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<HashMap<Uuid, AgentOfServer>, sqlx::Error> {
    if server_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT s."_id" AS "serverId", s."name", s."dbSystem", a."_id" AS "agentId",
                  a."agentVersion", a."posture", a."lastAliveAt", a."connectionStatus"
           FROM "DatabaseServer" s
           LEFT JOIN "ResourceAiAgent" a
             ON a."resourceId" = s."_id" AND a."projectId" = s."projectId"
                AND a."resourceType" = $3 AND a."deletedAt" IS NULL
           WHERE s."projectId" = $1 AND s."_id" = ANY($2) AND s."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(server_ids)
    .bind(DATABASE_SERVER_RESOURCE_TYPE)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| AgentOfServer::from_row(row, now).map(|agent| (agent.database_server_id, agent)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(system: &str, agent: Option<(bool, Option<Value>)>) -> AgentOfServer {
        AgentOfServer {
            database_server_id: Uuid::nil(),
            name: "orders".to_string(),
            system: Some(system.to_string()),
            agent: agent.map(|(is_online, posture)| RegisteredAgent {
                version: Some("10.0.1".to_string()),
                is_online,
                posture: posture.as_ref().and_then(read_database_agent_posture),
            }),
        }
    }

    #[test]
    fn an_agent_reads_a_database_once_it_is_on_online_and_new_enough() {
        let on = |version: u32| Some(json!({ "isOn": true, "workVersion": version }));
        for (agent, kind, database, state) in [
            (
                server("redis", Some((true, on(2)))),
                "Redis",
                None,
                DatabaseAgentState::EngineNotSupported,
            ),
            (
                server("postgresql", None),
                "PostgreSQL",
                Some("app"),
                DatabaseAgentState::NoAgent,
            ),
            (
                server("postgresql", Some((false, on(2)))),
                "PostgreSQL",
                Some("app"),
                DatabaseAgentState::Offline,
            ),
            (
                server("postgresql", Some((true, None))),
                "PostgreSQL",
                Some("app"),
                DatabaseAgentState::NeedsUpdate,
            ),
            (
                server(
                    "postgresql",
                    Some((true, Some(json!({ "isOn": false, "workVersion": 2 })))),
                ),
                "PostgreSQL",
                Some("app"),
                DatabaseAgentState::TurnedOff,
            ),
            (
                server("postgresql", Some((true, on(1)))),
                "PostgreSQL",
                Some("app"),
                DatabaseAgentState::Ready,
            ),
            // Every database of a MySQL server takes the conversation's second version.
            (
                server("mysql", Some((true, on(1)))),
                "MySQL",
                Some(" "),
                DatabaseAgentState::NeedsUpdate,
            ),
            (
                server("mysql", Some((true, on(1)))),
                "MySQL",
                Some("app"),
                DatabaseAgentState::Ready,
            ),
            (
                server("mysql", Some((true, on(2)))),
                "MySQL",
                None,
                DatabaseAgentState::Ready,
            ),
        ] {
            assert_eq!(
                agent_state_for_store(Some(&agent), Some(kind), database),
                state
            );
        }
        assert_eq!(
            agent_state_for_store(None, Some("MySQL"), None),
            DatabaseAgentState::NoAgent
        );
    }
}
