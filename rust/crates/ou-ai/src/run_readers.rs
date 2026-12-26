//! Who reads what OneUptime AI writes when nobody asked for it, and what it reads the project
//! with for them (Node's `ReadAudienceReader.forSubject` with
//! `ReadAudiencePermission.getReadProps`, #9576, #9612).
//!
//! An investigation's report, the triage of an insight or of a security case, a fix with its
//! reasons and what a runbook's AI step answers are read by everyone who may see the record they
//! are written on. So such a run reads the project only as every one of them may: what a label
//! or an owner keeps from one of them is neither named nor counted in any answer of its tools,
//! nor are its logs, traces, metrics, exceptions and profiles. What the record names itself, and
//! what a fix acts on, is read whoever owns it and whatever labels it carries.
//!
//! A run whose readers cannot be worked out has nothing to read with: it is tried again.

use crate::agentic::ObservabilityToolExecutor;
use crate::code_reads::installed_repository_readers;
use crate::code_task::RepositoryReaders;
use crate::command_reach::CommandReach;
use crate::evidence_for_viewer::ViewerScopedToolExecutor;
use crate::run_shared::RunShared;
use crate::toolbox::ClickHouseQueryClient;
use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY};
use ou_db_pg::read_audience_reader::{
    for_subject, read_narrowing_permissions, ReadAudienceOptions, ReadAudienceSubject,
};
use ou_db_pg::{
    find_table, DbError, PgRow, PgService, PgServiceConfig, ReadAudience, SqlxPgExecutor,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Everyone who reads what a run writes, and what the run reads the project through for them.
#[derive(Debug, Clone)]
pub struct RunReaders {
    audience: ReadAudience,
    pool: PgPool,
    service: Arc<PgService>,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    code_repositories: CodeRepositoryAllowance,
}

impl RunReaders {
    /// The readers of a run about `subject`: of an incident or an alert, a security case or an
    /// insight, or of a project's runbooks when it names none. Without the server's own
    /// `service` the project is read through one of the pool's.
    ///
    /// # Errors
    ///
    /// They could not be worked out.
    pub async fn of_subject(
        pool: &PgPool,
        service: Option<&Arc<PgService>>,
        clickhouse: Option<&Arc<dyn ClickHouseQueryClient>>,
        subject: &ReadAudienceSubject,
    ) -> Result<Self, String> {
        let audience = for_subject(pool, subject, ReadAudienceOptions::default())
            .await
            .map_err(|error| error.to_string())?;
        Ok(Self::known(pool, service, clickhouse, audience))
    }

    /// The readers `audience` was worked out for already.
    pub(crate) fn known(
        pool: &PgPool,
        service: Option<&Arc<PgService>>,
        clickhouse: Option<&Arc<dyn ClickHouseQueryClient>>,
        audience: ReadAudience,
    ) -> Self {
        let service = service.map_or_else(
            || {
                Arc::new(PgService::new(
                    Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                    PgServiceConfig::without_key(),
                ))
            },
            Arc::clone,
        );
        Self {
            audience,
            pool: pool.clone(),
            service,
            clickhouse: clickhouse.map(Arc::clone),
            code_repositories: EVERY_CODE_REPOSITORY,
        }
    }

    /// The run's tools read, and name, only `repositories`: those its AI rules allow, of those
    /// all of its readers may read.
    pub(crate) fn with_code_repositories(mut self, repositories: CodeRepositoryAllowance) -> Self {
        self.code_repositories = repositories;
        self
    }

    /// What the run reads the project's connected repositories with, only those its AI rules
    /// allow; none on a server that reads none.
    pub(crate) fn repositories(&self) -> Option<RepositoryReaders> {
        installed_repository_readers()
            .map(|readers| readers.held_to(self.code_repositories.clone()))
    }

    /// What all of them may read.
    pub(crate) fn audience(&self) -> &ReadAudience {
        &self.audience
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// What the run reads the project's records through.
    pub(crate) fn service(&self) -> &PgService {
        &self.service
    }

    /// Where the project's logs, traces and metrics are, on a server that keeps them.
    pub(crate) fn clickhouse(&self) -> Option<&Arc<dyn ClickHouseQueryClient>> {
        self.clickhouse.as_ref()
    }

    /// The `columns` of the records of `table` that match `query` and that all of them may read,
    /// the newest `limit`.
    pub(crate) async fn find(
        &self,
        table: &str,
        query: Map<String, Value>,
        columns: &[&str],
        limit: usize,
    ) -> Result<Vec<PgRow>, String> {
        let table = find_table(table).ok_or_else(|| format!("{table} is not a table"))?;
        let mut find = self.audience.find_by(query);
        find.select = Some(
            columns
                .iter()
                .map(|column| ((*column).to_string(), Value::Bool(true)))
                .collect(),
        );
        find.sort = json!({ "createdAt": "DESC" }).as_object().cloned();
        find.limit = u32::try_from(limit).unwrap_or(u32::MAX);
        let found = self.service.find_with(table, find).await;
        found
            .map(|found| found.rows)
            .map_err(|error| error.to_string())
    }

    /// The tools that read the project for them. They run no command.
    pub fn tools(&self) -> Arc<dyn ObservabilityToolExecutor> {
        Arc::new(self.executor())
    }

    /// The tools of the run `run_id`: the same, and read-only commands on what `reach` holds,
    /// counted as the run's. They share `run_shared` with its other tools.
    pub(crate) fn tools_of_run(
        &self,
        run_id: Uuid,
        reach: CommandReach,
        run_shared: Arc<RunShared>,
    ) -> Arc<dyn ObservabilityToolExecutor> {
        Arc::new(
            self.executor()
                .with_ai_run_id(Some(run_id))
                .with_command_reach(Arc::new(reach))
                .with_run_shared(run_shared),
        )
    }

    fn executor(&self) -> ViewerScopedToolExecutor {
        ViewerScopedToolExecutor::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            self.clickhouse.clone(),
            None,
            self.audience.read_props(),
            self.audience.project_id,
        )
        .with_code_repositories(self.code_repositories.clone())
    }
}

/// Whether everyone who may read one record of the project may read any other of its kind that is
/// not private: no team, custom role or API key reads anything only by owner or by label.
pub(crate) async fn everyone_reads_alike(pool: &PgPool, project_id: Uuid) -> Result<bool, DbError> {
    let narrowing = read_narrowing_permissions(pool, project_id).await?;
    Ok(narrowing.owned_only_permissions.is_empty() && narrowing.labelled_permissions.is_empty())
}
