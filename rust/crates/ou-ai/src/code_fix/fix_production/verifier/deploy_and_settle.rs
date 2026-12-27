//! Deploy detection, commit comparison, baseline persistence, and verdict settlement.

use super::super::check::FixProductionStatus;
use super::super::telemetry::{clickhouse_time, count};
use super::super::verdict::{
    decide_deploy_wait, deploy_contains_fix, fit_verdict, FixProductionVerdict,
    FIX_PRODUCTION_THRESHOLDS,
};
use super::*;
use crate::code_fix::lessons::capture::CaptureOutcome;
use crate::insight_scan::attention::is_only_noted;
use crate::pipelines::ClosedLoopEventNotification;
use crate::recent_changes::{
    first_value, COMMIT_SHA_KEYS, REPOSITORY_URL_KEYS, SOURCE_KEYS, VERSION_KEYS,
};
use crate::AiError;
use chrono::{DateTime, Duration, Utc};
use ou_code_host::github::app::commit_compare::{CommitComparison, CommitReadToken};
use ou_code_host::github::binding::is_repository_installation_bound;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::CodeHostHttpErrorKind;
use ou_code_host::hosts::types::is_commit_sha;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_ch::statement::{ChParamType, ParamOptions, Statement};
use ou_db_ch::QuerySettings;
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use std::collections::hash_map::Entry;
use std::sync::Arc;
use uuid::Uuid;

impl FixProductionVerifier {
    /// The deploy that shipped the fix (`awaitDeploy`): the one its row records once it is
    /// watched, else the first recorded deploy since the merge that contains it. None while
    /// there is none - and when none did in time, or the host never said which commit the pull
    /// request merged as, the fix is settled unverifiable on the way.
    pub async fn await_deploy(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        service_id: Option<Uuid>,
        merged_at: DateTime<Utc>,
    ) -> Result<Option<ShippedFix>, AiError> {
        if fix.production_status.as_deref() == Some(FixProductionStatus::Watching.as_str()) {
            if let Some(deployed_at) = fix.deployed_at {
                return Ok(Some(ShippedFix {
                    deployed_at,
                    deployed_version: fix.deployed_version.clone(),
                    deployed_commit_sha: fix.deployed_commit_sha.clone(),
                    is_new: false,
                }));
            }
        }
        if fix.merge_commit_sha.is_none() {
            self.settle(
                fix,
                run,
                FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "GitHub did not say which commit the pull request merged as, so no deploy can be matched to the fix.",
                ),
                None,
            )
            .await?;
            return Ok(None);
        }
        let deploy = self
            .find_deploy_containing_fix(fix, service_id, merged_at, run)
            .await?;
        let Some(deploy) = deploy else {
            if let Some(waited) = decide_deploy_wait(merged_at, run.now) {
                self.settle(fix, run, waited, None).await?;
            }
            return Ok(None);
        };
        Ok(Some(ShippedFix {
            deployed_at: deploy.time,
            deployed_version: deploy.version,
            deployed_commit_sha: Some(deploy.commit_sha),
            is_new: true,
        }))
    }

    /// The version to read a deployed fix's telemetry by: the deploy's, once the service's own
    /// telemetry names it - else none, and the fix is read from the rollout grace on
    /// (`versionToRead`).
    pub async fn version_to_read(
        &self,
        project_id: Uuid,
        service_id: Option<Uuid>,
        shipped: &ShippedFix,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        let (Some(version), Some(service_id)) = (
            shipped
                .deployed_version
                .as_deref()
                .filter(|version| !version.is_empty()),
            service_id,
        ) else {
            return Ok(None);
        };
        let reports = self
            .telemetry
            .reports_version(project_id, service_id, version, shipped.deployed_at, now)
            .await?;
        Ok(reports.then(|| version.to_string()))
    }

    /// A read a check depends on, that may fail (`readOrSettle`): while there is time left the
    /// failure fails the check, which is tried again next time; once the time to tell is over,
    /// the fix is settled unverifiable instead of being retried for good.
    pub async fn read_or_settle<T>(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        is_over: bool,
        summary: &str,
        read: Result<T, String>,
    ) -> Result<Option<T>, AiError> {
        match read {
            Ok(value) => Ok(Some(value)),
            Err(error) if !is_over => Err(AiError::Internal(error)),
            Err(error) => {
                tracing::debug!(
                    "Fix verification: fix pull request {} could not be read in time, and is not verified: {error}",
                    fix.id
                );
                self.settle(
                    fix,
                    run,
                    FixProductionVerdict::new(FixProductionStatus::Unverifiable, summary),
                    None,
                )
                .await?;
                Ok(None)
            }
        }
    }

    /// The changes recorded since the merge, oldest first: the fix's service's and the whole
    /// project's, read apart so a busy project's other services cannot crowd the fix's deploy
    /// out of the read (`readChangesSinceMerge`). A fix with no service reads every change of
    /// the project. Only changes that name a commit are read.
    pub(super) async fn read_changes_since_merge(
        &self,
        project_id: Uuid,
        service_id: Option<Uuid>,
        merged_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Vec<RecordedDeployChange>, String> {
        let commit_keys: Vec<String> = COMMIT_SHA_KEYS.iter().map(ToString::to_string).collect();
        let statement = |scope: Option<Option<Uuid>>| {
            let mut statement = Statement::from_sql(
                "SELECT _id, time, primaryEntityId, attributes FROM ChangeEventV1 WHERE projectId = ",
            );
            statement
                .push_param(ChParamType::String, project_id.to_string())
                .push_sql(" AND time >= ")
                .push_param(ChParamType::DateTime64, clickhouse_time(merged_at))
                .push_sql(" AND time <= ")
                .push_param(ChParamType::DateTime64, clickhouse_time(now))
                .push_sql(" AND hasAny(attributeKeys, ");
            statement.push_text_array_param(&commit_keys, ParamOptions::plain());
            statement.push_sql(")");
            match scope {
                Some(Some(service_id)) => {
                    statement
                        .push_sql(" AND primaryEntityId = ")
                        .push_param(ChParamType::String, service_id.to_string());
                }
                Some(None) => {
                    statement.push_sql(" AND primaryEntityId IS NULL");
                }
                None => {}
            }
            statement
                .push_sql(" ORDER BY time ASC LIMIT ")
                .push_param(ChParamType::UInt64, MAX_CHANGES_READ.to_string());
            statement
        };
        let scopes: Vec<Option<Option<Uuid>>> = match service_id {
            Some(service_id) => vec![Some(Some(service_id)), Some(None)],
            None => vec![None],
        };
        let settings = QuerySettings::interactive();
        let reads = futures::future::join_all(scopes.into_iter().map(|scope| {
            let statement = statement(scope);
            let settings = settings.clone();
            async move {
                self.clickhouse
                    .query_statement_rows::<Value>(&statement, &settings)
                    .await
                    .map_err(|error| error.to_string())
            }
        }))
        .await;
        let mut changes = Vec::new();
        for read in reads {
            for row in read? {
                let Some(time) = row
                    .get("time")
                    .and_then(|time| ou_db_ch::parse_datetime_value(time).ok())
                else {
                    continue;
                };
                changes.push(RecordedDeployChange {
                    id: row
                        .get("_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    time,
                    attributes: row
                        .get("attributes")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default(),
                });
            }
        }
        changes.sort_by_key(|change| change.time);
        Ok(changes)
    }

    /// The first deploy of the fix's service - or of the whole project - recorded since the
    /// merge that contains the fix's commit (`findDeployContainingFix`).
    pub async fn find_deploy_containing_fix(
        &self,
        fix: &FollowedFix,
        service_id: Option<Uuid>,
        merged_at: DateTime<Utc>,
        run: &mut VerifierRun,
    ) -> Result<Option<FixDeploy>, AiError> {
        let Some(fix_commit_sha) = fix.merge_commit_sha.clone() else {
            return Ok(None);
        };
        let repository = fix.repository_name();
        let changes = self
            .read_changes_since_merge(fix.project_id, service_id, merged_at, run.now)
            .await
            .map_err(AiError::Internal)?;
        let mut compares = 0_usize;
        for change in changes {
            let commit_sha = first_value(&change.attributes, COMMIT_SHA_KEYS);
            let source = first_value(&change.attributes, SOURCE_KEYS);
            let repository_url = first_value(&change.attributes, REPOSITORY_URL_KEYS);
            let Some(commit_sha) = commit_sha.filter(|sha| is_commit_sha(sha.trim())) else {
                continue;
            };
            if OWN_CHANGE_SOURCES.contains(&source.as_deref().unwrap_or_default())
                || !is_same_repository(repository.as_ref(), repository_url.as_deref())
            {
                continue;
            }
            let deploy = FixDeploy {
                change_id: change.id,
                time: change.time,
                // Held to its column's length.
                version: first_value(&change.attributes, VERSION_KEYS)
                    .map(|version| js_prefix(&version, MAX_DEPLOYED_VERSION_LENGTH)),
                commit_sha,
            };
            if deploy_contains_fix(&deploy.commit_sha, &fix_commit_sha, None) {
                return Ok(Some(deploy));
            }
            let Some(repository) = repository.as_ref() else {
                continue;
            };
            let key = compare_key(
                fix.project_id,
                repository,
                &fix_commit_sha,
                &deploy.commit_sha,
            );
            let mut status = self.known_compares.lock().get(&key);
            if status.is_none() {
                if compares >= MAX_COMPARES_PER_FIX || run.failed_compares.contains(&key) {
                    continue;
                }
                compares += 1;
                status = self
                    .compare(
                        fix,
                        repository,
                        &fix_commit_sha,
                        &deploy.commit_sha,
                        &key,
                        run,
                    )
                    .await;
            }
            if deploy_contains_fix(&deploy.commit_sha, &fix_commit_sha, status.as_deref()) {
                return Ok(Some(deploy));
            }
        }
        Ok(None)
    }

    /// Occurrences of the exception in the deployed fix (`countOccurrencesSinceDeploy`): in its
    /// version when the deploy reported one the service's telemetry names too - so old pods
    /// still draining do not count - and otherwise from the rollout grace after it on.
    pub(super) async fn count_occurrences_since_deploy(
        &self,
        exception: &WatchedException,
        fingerprints: &[String],
        shipped: &ShippedFix,
        now: DateTime<Utc>,
        service_id: Option<Uuid>,
    ) -> Result<u64, AiError> {
        let version = self
            .version_to_read(
                exception.project_id,
                service_id.or(exception.primary_entity_id),
                &ShippedFix {
                    is_new: false,
                    ..shipped.clone()
                },
                now,
            )
            .await
            .map_err(AiError::Internal)?;
        match version {
            Some(version) => {
                self.count_occurrences(
                    exception.project_id,
                    fingerprints,
                    shipped.deployed_at,
                    now,
                    Some(&version),
                )
                .await
            }
            None => {
                self.count_occurrences(
                    exception.project_id,
                    fingerprints,
                    shipped.deployed_at
                        + Duration::minutes(FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes),
                    now,
                    None,
                )
                .await
            }
        }
    }

    /// The exception's occurrences - each once - between `start` and `end`, by its group's
    /// fingerprints, in one release when asked (`countOccurrences`).
    pub(super) async fn count_occurrences(
        &self,
        project_id: Uuid,
        fingerprints: &[String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        release: Option<&str>,
    ) -> Result<u64, AiError> {
        if end <= start || fingerprints.is_empty() {
            return Ok(0);
        }
        let mut statement =
            Statement::from_sql("SELECT count() AS cnt FROM ExceptionItemV3 WHERE projectId = ");
        statement.push_param(ChParamType::String, project_id.to_string());
        if let [fingerprint] = fingerprints {
            statement
                .push_sql(" AND fingerprint = ")
                .push_param(ChParamType::String, fingerprint.clone());
        } else {
            statement.push_sql(" AND fingerprint IN (");
            for (index, fingerprint) in fingerprints.iter().enumerate() {
                if index > 0 {
                    statement.push_sql(", ");
                }
                statement.push_param(ChParamType::String, fingerprint.clone());
            }
            statement.push_sql(")");
        }
        statement
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(" AND time <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(end));
        if let Some(release) = release {
            statement.push_sql(" AND release = ");
            statement.push_text_param(release, ParamOptions::plain());
        }
        statement.push_sql(" AND duplicateOf = ''");
        let rows = self
            .clickhouse
            .query_statement_rows::<Value>(&statement, &QuerySettings::interactive())
            .await
            .map_err(|error| AiError::Internal(error.to_string()))?;
        Ok(rows.first().map_or(0, |row| count(row, "cnt")))
    }

    /// The code host's compare of the fix's commit with a deploy's (`compare`): GitHub's, or
    /// for a repository on GitLab, Forgejo or Gitea its server's. An answer is remembered for
    /// good; a failure - no token, a rate limit, the server down - is asked again next run.
    pub(super) async fn compare(
        &self,
        fix: &FollowedFix,
        repository: &(String, String),
        fix_commit_sha: &str,
        deploy_commit_sha: &str,
        key: &str,
        run: &mut VerifierRun,
    ) -> Option<String> {
        let hosted_at = fix
            .repository
            .as_ref()
            .and_then(|repository| repository.hosted_at.as_deref());
        if CodeRepositoryType::read(hosted_at) != CodeRepositoryType::GitHub {
            return self
                .compare_on_code_host(fix, fix_commit_sha, deploy_commit_sha, key, run)
                .await;
        }
        let answered = match (self.token_for(fix, run).await, self.github_app.as_ref()) {
            (Some(token), Some(github_app)) => Some(
                github_app
                    .compare_commits(
                        token,
                        &repository.0,
                        &repository.1,
                        fix_commit_sha,
                        deploy_commit_sha,
                    )
                    .await,
            ),
            _ => None,
        };
        match answered {
            Some(Ok(CommitComparison::Answered(status)))
                if COMPARE_STATUSES.contains(&status.as_str()) =>
            {
                self.known_compares.lock().remember(key, &status);
                return Some(status);
            }
            // No such commit in the repository, or no history the two share.
            Some(Ok(CommitComparison::Unrelated)) => {
                self.known_compares.lock().remember(key, "");
                return None;
            }
            // An answer GitHub does not document is not taken as one.
            Some(Ok(CommitComparison::Answered(_))) => {}
            Some(Err(error)) => tracing::debug!(
                "Fix verification: could not compare {fix_commit_sha} with {deploy_commit_sha}: {error}"
            ),
            None => {}
        }
        run.failed_compares.insert(key.to_string());
        None
    }

    /// Whether a deploy contains the fix, asked of the fix's repository's own server through
    /// its connection (`compareOnCodeHost`): "ahead" when it does, "diverged" when it does not,
    /// "" for a commit the repository does not have. A plain Git server has no API to ask: only
    /// a deploy of the fix's own commit counts there.
    pub(super) async fn compare_on_code_host(
        &self,
        fix: &FollowedFix,
        fix_commit_sha: &str,
        deploy_commit_sha: &str,
        key: &str,
        run: &mut VerifierRun,
    ) -> Option<String> {
        if let Some(reader) = self.reader_for(fix, run).await {
            if reader.can_compare_commits() {
                match reader.contains_commit(fix_commit_sha, deploy_commit_sha).await {
                    Ok(contains) => {
                        let status = if contains { "ahead" } else { "diverged" };
                        self.known_compares.lock().remember(key, status);
                        return Some(status.to_string());
                    }
                    Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => {
                        self.known_compares.lock().remember(key, "");
                        return None;
                    }
                    Err(error) => tracing::debug!(
                        "Fix verification: could not compare {fix_commit_sha} with {deploy_commit_sha} on the repository's server: {error}"
                    ),
                }
            }
        }
        run.failed_compares.insert(key.to_string());
        None
    }

    /// The fix's repository's server, read once a run (`readerFor`).
    pub(super) async fn reader_for<'run>(
        &self,
        fix: &FollowedFix,
        run: &'run mut VerifierRun,
    ) -> Option<&'run mut CodeHostConnectionApi> {
        let repository_id = fix.repository.as_ref()?.id;
        if let Entry::Vacant(vacant) = run.readers.entry(repository_id) {
            let reader = match &self.code_hosts {
                Some(code_hosts) => match CodeHostConnectionApi::for_repository(
                    Arc::clone(code_hosts.db()),
                    Arc::clone(code_hosts.transport()),
                    repository_id,
                )
                .await
                {
                    Ok(reader) => reader,
                    Err(error) => {
                        tracing::debug!(
                            "Fix verification: no reader for repository {repository_id}: {error}"
                        );
                        None
                    }
                },
                None => None,
            };
            vacant.insert(reader);
        }
        run.readers.get_mut(&repository_id)?.as_mut()
    }

    /// A read-only token of the installation the fix's repository is bound through - never one
    /// of another project's installation (`tokenFor`). It reads commits and pull requests.
    pub(super) async fn token_for<'run>(
        &self,
        fix: &FollowedFix,
        run: &'run mut VerifierRun,
    ) -> Option<&'run CommitReadToken> {
        let repository = fix.repository.as_ref()?;
        let installation_id = repository.github_app_installation_id.clone()?;
        if let Entry::Vacant(vacant) = run.tokens.entry(installation_id.clone()) {
            let mut token = None;
            if let Some(github_app) = &self.github_app {
                match is_repository_installation_bound(
                    &self.db,
                    repository.project_id,
                    Some(&installation_id),
                )
                .await
                {
                    Ok(true) => match github_app.commit_read_token(&installation_id).await {
                        Ok(minted) => token = Some(minted),
                        Err(error) => tracing::debug!(
                            "Fix verification: no token for GitHub App installation {installation_id}: {error}"
                        ),
                    },
                    Ok(false) => {}
                    Err(error) => tracing::debug!(
                        "Fix verification: no token for GitHub App installation {installation_id}: {error}"
                    ),
                }
            }
            vacant.insert(token);
        }
        run.tokens.get(&installation_id)?.as_ref()
    }

    /// What the check measured before the merge, kept for every later check (`saveBaseline`):
    /// the sections a check's own never replaces are kept beside it; any other is not.
    pub async fn save_baseline(
        &self,
        fix: &mut FollowedFix,
        section: &str,
        value: Value,
    ) -> Result<(), AiError> {
        self.write_baseline(fix, section, value, None).await
    }

    /// [`Self::save_baseline`], and with it what people are `owed` of the fix from then on.
    pub async fn save_baseline_owing(
        &self,
        fix: &mut FollowedFix,
        section: &str,
        value: Value,
        owed: &OwedNotice,
    ) -> Result<(), AiError> {
        self.write_baseline(fix, section, value, Some(owed)).await
    }

    async fn write_baseline(
        &self,
        fix: &mut FollowedFix,
        section: &str,
        value: Value,
        owed: Option<&OwedNotice>,
    ) -> Result<(), AiError> {
        let mut baseline: Map<String, Value> = PRESERVED_BASELINE_SECTIONS
            .iter()
            .filter(|key| **key != section)
            .filter_map(|key| {
                fix.production_baseline
                    .get(*key)
                    .filter(|value| !value.is_null())
                    .map(|value| ((*key).to_string(), value.clone()))
            })
            .collect();
        baseline.insert(section.to_string(), value);
        let statement = if fix.is_linked_data_security_fix() {
            SAVE_LINKED_FIX_BASELINE_SQL
        } else {
            SAVE_BASELINE_SQL
        };
        let mut transaction = self.pool.begin().await.map_err(database_error)?;
        sqlx::query(statement)
            .bind(fix.id)
            .bind(Value::Object(baseline.clone()))
            .execute(&mut *transaction)
            .await
            .map_err(database_error)?;
        if let Some(owed) = owed {
            owed.write_on(&mut transaction)
                .await
                .map_err(database_error)?;
        }
        transaction.commit().await.map_err(database_error)?;
        fix.production_baseline = baseline;
        Ok(())
    }

    /// Writes `productionStatus`, `productionStatusAt`, and `productionSummary` directly on a
    /// linked Data Security fix (`FixProductionVerifier.writeFix`, used when a telemetry leak
    /// baseline is unreadable on link creation).
    pub async fn write_linked_fix_verdict(
        &self,
        fix: &mut FollowedFix,
        status: FixProductionStatus,
        summary: &str,
        at: DateTime<Utc>,
    ) -> Result<(), AiError> {
        let verdict = fit_verdict(FixProductionVerdict::new(status, summary));
        let statement = if fix.is_linked_data_security_fix() {
            SETTLE_LINKED_FIX_SQL
        } else {
            SETTLE_SQL
        };
        sqlx::query(statement)
            .bind(fix.id)
            .bind(verdict.status.as_str())
            .bind(&verdict.summary)
            .bind(Some(at))
            .bind(None::<DateTime<Utc>>)
            .bind(None::<String>)
            .bind(None::<String>)
            .execute(&self.pool)
            .await
            .map_err(database_error)?;
        fix.production_status = Some(verdict.status.as_str().to_string());
        fix.production_summary = Some(verdict.summary);
        fix.production_status_at = Some(at);
        if fix.is_linked_data_security_fix() {
            fix.linked_fix_shown_written = true;
        }
        Ok(())
    }

    /// Records a verdict on the fix (`settle`); the status's time moves only when the status
    /// does. A check that learns nothing new writes nothing. A fix newly regressed teaches its
    /// repository a lesson, and one newly verified or regressed is announced to the agents and
    /// MCP clients that follow its project.
    pub async fn settle(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
        verdict: FixProductionVerdict,
        deploy: Option<&ShippedFix>,
    ) -> Result<(), AiError> {
        // Held to its column, so a long name never fails the write.
        let verdict = fit_verdict(verdict);
        let status_changed = fix.production_status.as_deref() != Some(verdict.status.as_str());
        if !status_changed
            && fix.production_summary.as_deref() == Some(verdict.summary.as_str())
            && deploy.is_none()
        {
            return Ok(());
        }
        let statement = if fix.is_linked_data_security_fix() {
            SETTLE_LINKED_FIX_SQL
        } else {
            SETTLE_SQL
        };
        sqlx::query(statement)
            .bind(fix.id)
            .bind(verdict.status.as_str())
            .bind(&verdict.summary)
            .bind(status_changed.then_some(run.now))
            .bind(deploy.map(|deploy| deploy.deployed_at))
            .bind(
                deploy
                    .and_then(|deploy| deploy.deployed_version.clone())
                    .filter(|version| !version.is_empty()),
            )
            .bind(
                deploy
                    .and_then(|deploy| deploy.deployed_commit_sha.clone())
                    .filter(|sha| !sha.is_empty()),
            )
            .execute(&self.pool)
            .await
            .map_err(database_error)?;
        fix.production_status = Some(verdict.status.as_str().to_string());
        fix.production_summary = Some(verdict.summary.clone());
        if status_changed {
            fix.production_status_at = Some(run.now);
        }
        if let Some(deploy) = deploy {
            fix.deployed_at = Some(deploy.deployed_at);
            if let Some(version) = deploy.deployed_version.clone().filter(|v| !v.is_empty()) {
                fix.deployed_version = Some(version);
            }
            if let Some(sha) = deploy
                .deployed_commit_sha
                .clone()
                .filter(|sha| !sha.is_empty())
            {
                fix.deployed_commit_sha = Some(sha);
            }
        }
        if fix.is_linked_data_security_fix() {
            fix.linked_fix_shown_written = true;
            return Ok(());
        }
        let is_newly_decided = status_changed
            && matches!(
                verdict.status,
                FixProductionStatus::Verified | FixProductionStatus::Regressed
            );
        if is_newly_decided {
            self.after_verdict(fix, &verdict, deploy, run.now).await;
        }
        if status_changed && verdict.status == FixProductionStatus::Regressed {
            self.keep_regression_lesson(fix, &verdict, run.now).await;
            let summary = Some(verdict.summary.as_str())
                .filter(|summary| !summary.is_empty())
                .or(fix.production_summary.as_deref())
                .unwrap_or_default()
                .to_string();
            self.record_regression_demotion(fix, &summary, run.now)
                .await;
        }
        let is_decided = matches!(
            verdict.status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        );
        if status_changed && is_decided {
            self.publish_verdict(fix, &verdict).await;
        }
        Ok(())
    }

    /// The lesson a fix newly regressed teaches its repository, so the next fix there is told
    /// not to repeat it (`CodeRepositoryLessonStore.captureFromProductionRegression`). Best
    /// effort: one that cannot be kept, or that its repository's readers may not all see, is
    /// logged.
    pub(super) async fn keep_regression_lesson(
        &self,
        fix: &FollowedFix,
        verdict: &FixProductionVerdict,
        now: DateTime<Utc>,
    ) {
        let Some(lessons) = &self.lessons else {
            return;
        };
        let kept = lessons
            .capture_production_regression(
                fix.id,
                &verdict.summary,
                fix.deployed_version.as_deref(),
                now,
            )
            .await;
        match kept {
            CaptureOutcome::Recorded(recorded) => tracing::info!(
                "Fix verification: fix pull request {} regressed; its repository keeps {} new and {} reinforced lesson(s).",
                fix.id,
                recorded.added_count,
                recorded.reinforced_count
            ),
            CaptureOutcome::Skipped(reason) => tracing::debug!(
                "Fix verification: fix pull request {} regressed; no lesson kept ({reason}).",
                fix.id
            ),
        }
    }

    /// `fix.verified` or `fix.regressed`, to the agents and MCP clients that follow the
    /// project (`McpEventBroadcaster.publishFixVerdict`). Best effort.
    pub(super) async fn publish_verdict(&self, fix: &FollowedFix, verdict: &FixProductionVerdict) {
        let Some(publisher) = &self.publisher else {
            return;
        };
        let mut details = Map::new();
        details.insert("pullRequestRecordId".to_string(), json!(fix.id.to_string()));
        if let Some(ai_run_id) = fix.ai_run_id {
            details.insert("aiRunId".to_string(), json!(ai_run_id.to_string()));
        }
        if let Some(version) = &fix.deployed_version {
            details.insert("deployedVersion".to_string(), json!(version));
        }
        if let Some(sha) = &fix.deployed_commit_sha {
            details.insert("deployedCommitSha".to_string(), json!(sha));
        }
        let summary = if verdict.summary.is_empty() {
            fix.production_summary.clone().unwrap_or_default()
        } else {
            verdict.summary.clone()
        };
        publisher
            .publish(ClosedLoopEventNotification {
                event_type: if verdict.status == FixProductionStatus::Verified {
                    "fix.verified".to_string()
                } else {
                    "fix.regressed".to_string()
                },
                project_id: fix.project_id.to_string(),
                service_id: None,
                service_name: None,
                code_repository_id: fix.code_repository_id.map(|id| id.to_string()),
                repository_full_name: None,
                pull_request_number: fix
                    .pull_request_number
                    .and_then(|number| u64::try_from(number).ok()),
                pull_request_url: fix.pull_request_url.clone(),
                severity: None,
                summary,
                details,
                is_private_record: false,
            })
            .await;
    }

    /// A fix shown working in production resolves its exception; one that did not reopens it,
    /// as an occurrence after a person's resolve reopens it at ingest (`markException`).
    pub(super) async fn mark_exception(
        &self,
        exception: &WatchedException,
        is_resolved: bool,
        now: DateTime<Utc>,
    ) -> Result<(), AiError> {
        if exception.is_resolved == is_resolved {
            return Ok(());
        }
        let now = json!(now.to_rfc3339());
        let data: Map<String, Value> = if is_resolved {
            Map::from_iter([
                ("isResolved".to_string(), json!(true)),
                ("markedAsResolvedAt".to_string(), now),
            ])
        } else {
            Map::from_iter([
                ("isResolved".to_string(), json!(false)),
                ("regressedAt".to_string(), now),
            ])
        };
        let table = ou_db_pg::metadata::find_table("TelemetryException")
            .ok_or_else(|| AiError::Internal("The exceptions' table is not known.".to_string()))?;
        self.db
            .update_one_by_id(table, exception.id, data, None, &InteractionProps::root())
            .await
            .map_err(database_error)?;
        Ok(())
    }

    /// A verified fix resolves the insight that asked for it; a regressed one puts it back where
    /// it was (`markInsight`): in front of people, or among what is only noted. An insight someone
    /// dismissed stays dismissed, and one already where the verdict would put it is left as it is.
    /// A failure is logged: the verdict stands either way.
    pub(super) async fn mark_insight(
        &self,
        fix: &FollowedFix,
        insight_id: Uuid,
        status: FixProductionStatus,
    ) {
        let marked = async {
            let current: Option<(String, String, Option<String>, bool)> = sqlx::query_as(
                r#"SELECT "status", "severity", "classification", "humanVerdictAt" IS NOT NULL
                   FROM "AIInsight"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(insight_id)
            .bind(fix.project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)?;
            let Some((current, severity, judged, answered)) = current else {
                return Ok(());
            };
            if current == INSIGHT_DISMISSED {
                return Ok(());
            }
            let next = if status == FixProductionStatus::Verified {
                INSIGHT_RESOLVED
            } else if is_only_noted(&severity, judged.as_deref(), answered) {
                INSIGHT_NOTED
            } else {
                INSIGHT_ACTION_REQUIRED
            };
            if current == next {
                return Ok(());
            }
            let table = ou_db_pg::metadata::find_table("AIInsight").ok_or_else(|| {
                AiError::Internal("The insights' table is not known.".to_string())
            })?;
            self.db
                .update_one_by_id(
                    table,
                    insight_id,
                    Map::from_iter([("status".to_string(), json!(next))]),
                    None,
                    &InteractionProps::root(),
                )
                .await
                .map_err(database_error)?;
            Ok::<(), AiError>(())
        };
        if let Err(error) = marked.await {
            tracing::error!(
                "Fix verification: could not update insight {insight_id} after fix pull request {} was decided: {error}",
                fix.id
            );
        }
    }
}

#[cfg(test)]
#[path = "deploy_and_settle_tests.rs"]
mod coverage_tests;
