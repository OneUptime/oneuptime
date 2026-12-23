use super::*;

impl PgRunbookStore {
    // ========================================================================
    // Runner (`"Runner"` + `"KubernetesCluster"`)
    // ========================================================================

    /// Reads a non-deleted `Runner` row by ID, enriching in-cluster kubernetes-agent metadata
    /// from `"KubernetesCluster"."aiAccessRunnerId"` (and `hostInfo`) when present.
    pub async fn get_runner(
        &self,
        runner_id: Uuid,
    ) -> Result<Option<RegisteredRunner>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT r."_id", r."projectId", r."key", r."isGlobalRunner",
                   r."canRunRunbooks", r."canRunCodeFixes", r."canRunAiCommands",
                   r."agentVersion", r."hostInfo", r."takesCodeFixes",
                   r."connectionStatus", r."lastAlive",
                   kc."clusterIdentifier" AS "boundClusterIdentifier"
            FROM "Runner" r
            LEFT JOIN "KubernetesCluster" kc
              ON kc."aiAccessRunnerId" = r."_id" AND kc."deletedAt" IS NULL
            WHERE r."_id" = $1 AND r."deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(runner_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(self.row_to_runner(&row)?))
    }

    /// Resolves which Runner may execute a runbook step following Node's
    /// `decideRunnerByDefaultOrder` (`packages/Common/Types/Runner/RunnerChoice.ts`):
    /// picked project Runner -> project default Runner -> Global Runner (only when the
    /// step type permits it, `Project.useGlobalRunners` is true, and a global Runner
    /// that can run runbooks exists). Picking a Global Runner UUID resolves through the
    /// Global Runner path (never `Custom(rid)`), enforcing Bash/SSH/Kubernetes refusal,
    /// `Project.useGlobalRunners`, global timeout clamping, and global concurrency caps (`A4-T6-09`).
    pub async fn resolve_step_runner(
        &self,
        project_id: Uuid,
        step_type: RunbookStepType,
        chosen_runner_id: Option<Uuid>,
    ) -> Result<StepRunnerResolution, PgRunbookStoreError> {
        self.resolve_step_runner_choice(project_id, step_type, chosen_runner_id, false)
            .await
    }

    /// Resolves which Runner may execute a runbook step, honoring explicit `"global"` choice
    /// (`picked_global_choice == true`) as well as Global Runner UUIDs (`A4-T6-09`).
    pub async fn resolve_step_runner_choice(
        &self,
        project_id: Uuid,
        step_type: RunbookStepType,
        chosen_runner_id: Option<Uuid>,
        picked_global_choice: bool,
    ) -> Result<StepRunnerResolution, PgRunbookStoreError> {
        let step_label = match step_type {
            RunbookStepType::JavaScript => "JavaScript",
            RunbookStepType::Bash => "Bash",
            RunbookStepType::Ssh => "SSH",
            RunbookStepType::Kubernetes => "Kubernetes",
            RunbookStepType::Kubectl => "Kubectl",
            RunbookStepType::McpProxy => "MCP",
            _ => "runbook",
        };
        let step_subject = format!("This {step_label} step");

        let mut picked_global = picked_global_choice;
        if let Some(rid) = chosen_runner_id {
            let row: Option<(bool,)> = sqlx::query_as(
                r#"
                SELECT COALESCE("isGlobalRunner", FALSE)
                FROM "Runner"
                WHERE "_id" = $1
                  AND "deletedAt" IS NULL
                  AND ("projectId" = $2 OR "isGlobalRunner" = TRUE)
                LIMIT 1
                "#,
            )
            .bind(rid)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?;
            let Some((is_global_runner,)) = row else {
                return Ok(StepRunnerResolution::Refused(format!(
                    "{step_subject} picked a Runner that is not one of this project's Runners any more. It may have been deleted. Open the step and pick another Runner."
                )));
            };
            if !is_global_runner {
                return Ok(StepRunnerResolution::Custom(rid));
            }
            // Picking a Global Runner UUID routes through the Global Runner policy checks below
            // (skipping project default, refusing Bash/SSH/Kubernetes, enforcing useGlobalRunners,
            // and returning `StepRunnerResolution::Global` so global caps & timeouts apply).
            picked_global = true;
        }

        if !picked_global {
            // Check project default Runner (`Runner.isProjectDefault = TRUE`).
            let project_default: Option<Uuid> = sqlx::query_scalar(
                r#"
                SELECT "_id" FROM "Runner"
                WHERE "projectId" = $1
                  AND "isProjectDefault" = TRUE
                  AND "deletedAt" IS NULL
                ORDER BY "createdAt" ASC
                LIMIT 1
                "#,
            )
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(default_id) = project_default {
                return Ok(StepRunnerResolution::Custom(default_id));
            }
        }

        if !step_type.is_global_runner_allowed() {
            let msg = if picked_global {
                format!(
                    "{step_subject} picked a global Runner, but {step_label} steps run on a Runner of your own, inside your network: global Runners run JavaScript steps only. Open the step and pick one of your Runners."
                )
            } else {
                format!(
                    "{step_subject} has no Runner. {step_label} steps run on a Runner of your own, inside your network: global Runners run JavaScript steps only. Pick one of your Runners for the step, or make one the project's default Runner under Runbooks → Runners."
                )
            };
            return Ok(StepRunnerResolution::Refused(msg));
        }

        let uses_global: bool = sqlx::query_scalar(
            r#"
            SELECT COALESCE("useGlobalRunners", TRUE)
            FROM "Project"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or(true);
        if !uses_global {
            let msg = if picked_global {
                format!(
                    "{step_subject} picked a global Runner, but this project does not use global Runners. Pick one of your Runners for the step, or turn global Runners on under Runbooks → Runners."
                )
            } else {
                format!(
                    "{step_subject} has no Runner of its own, and this project does not use global Runners. Pick one of your Runners for the step, make one the project's default Runner, or turn global Runners on under Runbooks → Runners."
                )
            };
            return Ok(StepRunnerResolution::Refused(msg));
        }

        let has_global: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM "Runner"
                WHERE "isGlobalRunner" = TRUE
                  AND "canRunRunbooks" = TRUE
                  AND "deletedAt" IS NULL
            )
            "#,
        )
        .fetch_one(&self.pool)
        .await?;
        if !has_global {
            let msg = if picked_global {
                format!(
                    "{step_subject} picked a global Runner, but there is no global Runner available to run it. Pick one of your Runners for the step under Runbooks → Runners."
                )
            } else {
                format!(
                    "{step_subject} has no Runner of its own, and there is no global Runner to run it. Pick one of your Runners for the step, or make one the project's default Runner under Runbooks → Runners."
                )
            };
            return Ok(StepRunnerResolution::Refused(msg));
        }

        Ok(StepRunnerResolution::Global)
    }

    /// Finds an existing in-cluster kubernetes-agent Runner bound to `(project_id, cluster_identifier)`.
    pub async fn find_kubernetes_agent_runner(
        &self,
        project_id: Uuid,
        cluster_identifier: &str,
    ) -> Result<Option<RegisteredRunner>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT r."_id", r."projectId", r."key", r."isGlobalRunner",
                   r."canRunRunbooks", r."canRunCodeFixes", r."canRunAiCommands",
                   r."agentVersion", r."hostInfo", r."takesCodeFixes",
                   r."connectionStatus", r."lastAlive",
                   kc."clusterIdentifier" AS "boundClusterIdentifier"
            FROM "Runner" r
            INNER JOIN "KubernetesCluster" kc
              ON kc."aiAccessRunnerId" = r."_id"
             AND kc."projectId" = $1
             AND kc."clusterIdentifier" = $2
             AND kc."deletedAt" IS NULL
            WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .bind(cluster_identifier)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(self.row_to_runner(&row)?))
    }

    pub(super) fn row_to_runner(
        &self,
        row: &sqlx::postgres::PgRow,
    ) -> Result<RegisteredRunner, PgRunbookStoreError> {
        let host_info: Value = row
            .try_get::<Option<Value>, _>("hostInfo")?
            .unwrap_or_else(|| Value::Object(Map::new()));
        let bound_cluster: Option<String> = row.try_get("boundClusterIdentifier")?;
        let host_cluster = host_info
            .get("clusterIdentifier")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let cluster_identifier = bound_cluster.clone().or(host_cluster);
        let is_kubernetes_agent = bound_cluster.is_some()
            || host_info
                .get("isKubernetesAgentMode")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let conn_status_raw: Option<String> = row.try_get("connectionStatus")?;
        let takes_code_fixes: Option<bool> = row.try_get("takesCodeFixes")?;
        let diagnostic_log_lines = host_info
            .get("diagnosticLogLines")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let raw_key: String = row.try_get("key")?;
        let key = self
            .decrypt_secret_column(Some(raw_key.clone()))
            .unwrap_or(raw_key);

        Ok(RegisteredRunner {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            key,
            is_global_runner: row.try_get("isGlobalRunner")?,
            is_kubernetes_agent,
            cluster_identifier,
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: row.try_get("canRunRunbooks")?,
                can_run_code_fix_tasks: row.try_get("canRunCodeFixes")?,
                can_run_ai_commands: row.try_get("canRunAiCommands")?,
            },
            version: row.try_get("agentVersion")?,
            host_info,
            takes_code_fixes: takes_code_fixes.unwrap_or(false),
            connection_status: connection_status_from_str(conn_status_raw.as_deref()),
            last_alive: row.try_get("lastAlive")?,
            diagnostic_log_lines,
        })
    }

    /// Inserts or updates a `Runner` row (and binds `"KubernetesCluster"."aiAccessRunnerId"`
    /// when `runner.is_kubernetes_agent` and `runner.cluster_identifier` are set).
    pub async fn upsert_runner(
        &self,
        runner: &RegisteredRunner,
    ) -> Result<(), PgRunbookStoreError> {
        let name = if let Some(ref cluster) = runner.cluster_identifier {
            format!("k8s-runner-{cluster}")
        } else if runner.is_global_runner {
            "global-runner".to_string()
        } else {
            "runner".to_string()
        };
        let short_name: String = name.chars().take(100).collect();
        let slug = slug_for(&short_name, runner.id);
        let mut host_info = runner.host_info.clone();
        if let Some(obj) = host_info.as_object_mut() {
            if runner.is_kubernetes_agent {
                obj.insert("isKubernetesAgentMode".to_string(), Value::Bool(true));
            }
            if let Some(ref cluster) = runner.cluster_identifier {
                obj.insert(
                    "clusterIdentifier".to_string(),
                    Value::String(cluster.clone()),
                );
            }
            if !runner.diagnostic_log_lines.is_empty() {
                obj.insert(
                    "diagnosticLogLines".to_string(),
                    json!(runner.diagnostic_log_lines),
                );
            }
        }
        let agent_version: Option<String> = runner
            .version
            .as_deref()
            .map(|v| v.chars().take(30).collect());
        let stored_key = if runner.key.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
            runner.key.clone()
        } else {
            self.encrypt_secret_column(&runner.key)
        };

        sqlx::query(
            r#"
            INSERT INTO "Runner" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "name", "slug", "key", "agentVersion", "lastAlive",
                "connectionStatus", "hostInfo", "canRunRunbooks",
                "canRunAiCommands", "isGlobalRunner", "takesCodeFixes",
                "canRunCodeFixes"
            )
            VALUES (
                $1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7,
                $8, $9, $10, $11, $12, $13, $14
            )
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "Runner"."version" + 1,
                "key" = EXCLUDED."key",
                "agentVersion" = COALESCE(EXCLUDED."agentVersion", "Runner"."agentVersion"),
                "lastAlive" = COALESCE(EXCLUDED."lastAlive", "Runner"."lastAlive"),
                "connectionStatus" = EXCLUDED."connectionStatus",
                "hostInfo" = EXCLUDED."hostInfo",
                "canRunRunbooks" = EXCLUDED."canRunRunbooks",
                "canRunAiCommands" = EXCLUDED."canRunAiCommands",
                "isGlobalRunner" = EXCLUDED."isGlobalRunner",
                "takesCodeFixes" = EXCLUDED."takesCodeFixes",
                "canRunCodeFixes" = EXCLUDED."canRunCodeFixes"
            "#,
        )
        .bind(runner.id)
        .bind(runner.project_id)
        .bind(&short_name)
        .bind(&slug)
        .bind(&stored_key)
        .bind(agent_version.as_deref())
        .bind(runner.last_alive)
        .bind(connection_status_to_str(runner.connection_status))
        .bind(&host_info)
        .bind(runner.capabilities.can_run_runbooks)
        .bind(runner.capabilities.can_run_ai_commands)
        .bind(runner.is_global_runner)
        .bind(runner.takes_code_fixes)
        .bind(runner.capabilities.can_run_code_fix_tasks)
        .execute(&self.pool)
        .await?;

        if runner.is_kubernetes_agent {
            if let (Some(project_id), Some(cluster_identifier)) =
                (runner.project_id, runner.cluster_identifier.as_deref())
            {
                let cluster_id = self
                    .ensure_kubernetes_cluster(project_id, cluster_identifier)
                    .await?;
                sqlx::query(
                    r#"
                    UPDATE "KubernetesCluster"
                    SET "aiAccessRunnerId" = $2,
                        "aiAccessRunnerBoundAt" = COALESCE("aiAccessRunnerBoundAt", NOW()),
                        "updatedAt" = NOW()
                    WHERE "_id" = $1
                    "#,
                )
                .bind(cluster_id)
                .bind(runner.id)
                .execute(&self.pool)
                .await?;
            }
        }
        Ok(())
    }

    /// Updates a `Runner`'s live heartbeat fields in PostgreSQL.
    pub async fn record_runner_heartbeat(
        &self,
        runner_id: Uuid,
        now: DateTime<Utc>,
        version: Option<&str>,
        host_info: Option<&Value>,
        takes_code_fixes: bool,
    ) -> Result<(), PgRunbookStoreError> {
        let short_ver: Option<String> = version.map(|v| v.chars().take(30).collect());
        sqlx::query(
            r#"
            UPDATE "Runner"
            SET "lastAlive" = $2,
                "connectionStatus" = 'connected',
                "agentVersion" = COALESCE($3, "agentVersion"),
                "hostInfo" = COALESCE($4, "hostInfo"),
                "takesCodeFixes" = $5,
                "markedOfflineAt" = NULL,
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(runner_id)
        .bind(now)
        .bind(short_ver.as_deref())
        .bind(host_info)
        .bind(takes_code_fixes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Marks a `Runner` disconnected in PostgreSQL.
    pub async fn mark_runner_disconnected(
        &self,
        runner_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "Runner"
            SET "connectionStatus" = 'disconnected',
                "markedOfflineAt" = $2,
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(runner_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Finds or creates a `"KubernetesCluster"` row for `(project_id, cluster_identifier)`.
    pub async fn ensure_kubernetes_cluster(
        &self,
        project_id: Uuid,
        cluster_identifier: &str,
    ) -> Result<Uuid, PgRunbookStoreError> {
        if let Some(existing) = sqlx::query_scalar::<_, Uuid>(
            r#"
            SELECT "_id"
            FROM "KubernetesCluster"
            WHERE "projectId" = $1 AND "clusterIdentifier" = $2 AND "deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .bind(cluster_identifier)
        .fetch_optional(&self.pool)
        .await?
        {
            return Ok(existing);
        }

        let id = Uuid::new_v4();
        let short_name: String = cluster_identifier.chars().take(100).collect();
        let slug = slug_for(&short_name, id);
        sqlx::query(
            r#"
            INSERT INTO "KubernetesCluster" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "name", "slug", "clusterIdentifier"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5)
            "#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&short_name)
        .bind(&slug)
        .bind(&short_name)
        .execute(&self.pool)
        .await?;
        // Its feed says how it came, as `KubernetesClusterService` wrote it when an agent's
        // registration made one, and its project's label and owner rules are applied
        // (`onCreateSuccess`).
        let record = id.to_string();
        write_discovered_line_in(&self.pool, "KubernetesCluster", &record).await;
        apply_rules_to_discovered_resource(
            &self.pool,
            "KubernetesCluster",
            &project_id.to_string(),
            &record,
        )
        .await;
        Ok(id)
    }

    // ========================================================================
    // RunnerJob (`"RunnerJob"`)
    // ========================================================================

    /// Reads a `RunnerJob` and its `assignedAgentId` from PostgreSQL.
    pub async fn get_job(
        &self,
        job_id: Uuid,
    ) -> Result<Option<(RunnerJob, Option<Uuid>)>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT j."_id", j."createdAt", j."projectId", j."runbookExecutionId",
                   j."stepId", j."assignedAgentId", j."status", j."script",
                   j."timeoutInMs", j."output", j."exitCode", j."errorMessage",
                   j."claimedAt", j."leaseExpiresAt", j."stepType", j."targetAgentId",
                   j."payload", j."origin", j."targetKubernetesAiAgentId",
                   j."targetResourceAiAgentId", j."runsOnGlobalRunner",
                   kc."clusterIdentifier" AS "clusterIdentifier",
                   ra."resourceIdentifier" AS "resourceIdentifier"
            FROM "RunnerJob" j
            LEFT JOIN "KubernetesCluster" kc ON kc."_id" = j."kubernetesClusterId"
            LEFT JOIN "ResourceAiAgent" ra ON ra."_id" = j."targetResourceAiAgentId"
            WHERE j."_id" = $1 AND j."deletedAt" IS NULL
            "#,
        )
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let assigned: Option<Uuid> = row.try_get("assignedAgentId")?;
        let job = self.hydrate_job_from_row(&row).await?;
        Ok(Some((job, assigned)))
    }

    /// Loads all non-deleted `RunnerJob`s belonging to `execution_id`.
    pub async fn list_jobs_for_execution(
        &self,
        execution_id: Uuid,
    ) -> Result<Vec<(RunnerJob, Option<Uuid>)>, PgRunbookStoreError> {
        let rows = sqlx::query(
            r#"
            SELECT j."_id", j."createdAt", j."projectId", j."runbookExecutionId",
                   j."stepId", j."assignedAgentId", j."status", j."script",
                   j."timeoutInMs", j."output", j."exitCode", j."errorMessage",
                   j."claimedAt", j."leaseExpiresAt", j."stepType", j."targetAgentId",
                   j."payload", j."origin", j."targetKubernetesAiAgentId",
                   j."targetResourceAiAgentId", j."runsOnGlobalRunner",
                   kc."clusterIdentifier" AS "clusterIdentifier",
                   ra."resourceIdentifier" AS "resourceIdentifier"
            FROM "RunnerJob" j
            LEFT JOIN "KubernetesCluster" kc ON kc."_id" = j."kubernetesClusterId"
            LEFT JOIN "ResourceAiAgent" ra ON ra."_id" = j."targetResourceAiAgentId"
            WHERE j."runbookExecutionId" = $1 AND j."deletedAt" IS NULL
            ORDER BY j."createdAt" ASC
            "#,
        )
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let assigned: Option<Uuid> = row.try_get("assignedAgentId")?;
            let job = self.hydrate_job_from_row(row).await?;
            out.push((job, assigned));
        }
        Ok(out)
    }

    pub(super) async fn hydrate_job_from_row(
        &self,
        row: &sqlx::postgres::PgRow,
    ) -> Result<RunnerJob, PgRunbookStoreError> {
        let status_raw: String = row.try_get("status")?;
        let status = job_status_from_str(&status_raw);
        let step_type_raw: String = row.try_get("stepType")?;
        let origin_raw: String = row.try_get("origin")?;
        let timeout_i32: i32 = row.try_get("timeoutInMs")?;
        let output: Option<String> = row.try_get("output")?;
        let exit_code: Option<i32> = row.try_get("exitCode")?;
        let error_message: Option<String> = row.try_get("errorMessage")?;
        let payload: Value = row
            .try_get::<Option<Value>, _>("payload")?
            .unwrap_or_else(|| Value::Object(Map::new()));
        let runbook_execution_id: Option<Uuid> = row.try_get("runbookExecutionId")?;
        let step_id: String = row.try_get("stepId")?;

        let result = if status.is_terminal()
            || output.is_some()
            || exit_code.is_some()
            || error_message.is_some()
        {
            Some(RunnerJobResult {
                success: status == RunnerJobStatus::Completed,
                output: output.unwrap_or_default(),
                structured_output: None,
                exit_code,
                error_message,
            })
        } else {
            None
        };

        let mut cluster_identifier: Option<String> = row.try_get("clusterIdentifier")?;
        if cluster_identifier.is_none() {
            cluster_identifier = payload
                .get("clusterIdentifier")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
        }
        let mut resource_identifier: Option<String> = row.try_get("resourceIdentifier")?;
        if resource_identifier.is_none() {
            resource_identifier = payload
                .get("resourceIdentifier")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
        }

        // Hydrate inputs, trigger, secret_variable_names, external_mcp_server_id from parent execution if present.
        let mut inputs = Value::Object(Map::new());
        let mut trigger = None;
        let mut secret_variable_names = Vec::new();
        let mut external_mcp_server_id = None;
        if let Some(exec_id) = runbook_execution_id {
            if let Ok(Some(exec)) = self.get_execution(exec_id).await {
                inputs = Value::Object(exec.inputs);
                trigger = Some(exec.trigger_type.as_str().to_string());
                if let Some(step_state) = exec.step_executions.iter().find(|s| s.step.id == step_id)
                {
                    secret_variable_names = step_state.step.secret_variable_names.clone();
                    external_mcp_server_id = step_state.step.external_mcp_server_id;
                    if cluster_identifier.is_none() {
                        cluster_identifier = step_state.step.cluster_identifier.clone();
                    }
                    if resource_identifier.is_none() {
                        resource_identifier = step_state.step.resource_identifier.clone();
                    }
                }
            }
        }

        Ok(RunnerJob {
            job_id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            runbook_execution_id,
            runner_id: row.try_get("targetAgentId")?,
            kubernetes_ai_agent_id: row.try_get("targetKubernetesAiAgentId")?,
            resource_ai_agent_id: row.try_get("targetResourceAiAgentId")?,
            cluster_identifier,
            resource_identifier,
            origin: job_origin_from_str(&origin_raw),
            step_id,
            step_type: step_type_from_str(&step_type_raw),
            status,
            script: row.try_get("script")?,
            payload,
            secret_variable_names,
            external_mcp_server_id,
            inputs,
            trigger,
            timeout_in_ms: u64::try_from(timeout_i32.max(1)).unwrap_or(30_000),
            created_at: row.try_get("createdAt")?,
            claimed_at: row.try_get("claimedAt")?,
            lease_expires_at: row.try_get("leaseExpiresAt")?,
            resolved_secret_values: Vec::new(),
            result,
        })
    }

    /// Inserts a newly created `RunnerJob` in PostgreSQL without modifying any existing row
    /// (`ON CONFLICT ("_id") DO NOTHING`, `A4-T6-03`). Returns `true` when the row was inserted.
    pub async fn insert_job_if_new(
        &self,
        job: &RunnerJob,
        assigned_agent_id: Option<Uuid>,
        claim_deadline_at: Option<DateTime<Utc>>,
    ) -> Result<bool, PgRunbookStoreError> {
        let cluster_uuid = match job.cluster_identifier.as_deref() {
            Some(cid) if !cid.is_empty() => {
                Some(self.ensure_kubernetes_cluster(job.project_id, cid).await?)
            }
            _ => None,
        };
        let deadline = claim_deadline_at.unwrap_or_else(|| {
            job.created_at + ChronoDuration::milliseconds(DEFAULT_CLAIM_TIMEOUT_MS as i64)
        });
        let timeout_i32 = i32::try_from(job.timeout_in_ms).unwrap_or(30_000);
        let runs_on_global = job.runner_id.is_none()
            && job.kubernetes_ai_agent_id.is_none()
            && job.resource_ai_agent_id.is_none()
            && job.step_type.is_global_runner_allowed();
        let output = job.result.as_ref().map(|r| r.output.as_str());
        let exit_code = job.result.as_ref().and_then(|r| r.exit_code);
        let error_message = job.result.as_ref().and_then(|r| r.error_message.as_deref());
        let completed_at = if job.status.is_terminal() {
            Some(Utc::now())
        } else {
            None
        };
        let step_id_short: String = job.step_id.chars().take(100).collect();

        let res = sqlx::query(
            r#"
            INSERT INTO "RunnerJob" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "runbookExecutionId", "stepId", "assignedAgentId", "status",
                "script", "timeoutInMs", "output", "exitCode", "errorMessage",
                "claimDeadlineAt", "claimedAt", "leaseExpiresAt", "completedAt",
                "stepType", "targetAgentId", "payload", "origin",
                "kubernetesClusterId", "targetKubernetesAiAgentId",
                "targetResourceAiAgentId", "runsOnGlobalRunner"
            )
            VALUES (
                $1, $2, NOW(), 1, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                $19, $20, $21, $22, $23, $24
            )
            ON CONFLICT ("_id") DO NOTHING
            "#,
        )
        .bind(job.job_id)
        .bind(job.created_at)
        .bind(job.project_id)
        .bind(job.runbook_execution_id)
        .bind(&step_id_short)
        .bind(assigned_agent_id)
        .bind(job_status_to_str(job.status))
        .bind(&job.script)
        .bind(timeout_i32)
        .bind(output)
        .bind(exit_code)
        .bind(error_message)
        .bind(deadline)
        .bind(job.claimed_at)
        .bind(job.lease_expires_at)
        .bind(completed_at)
        .bind(step_type_to_str(job.step_type))
        .bind(job.runner_id)
        .bind(&job.payload)
        .bind(job_origin_to_str(job.origin))
        .bind(cluster_uuid)
        .bind(job.kubernetes_ai_agent_id)
        .bind(job.resource_ai_agent_id)
        .bind(runs_on_global)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Transitions a `RunnerJob` to `TimedOut` ONLY if its current PostgreSQL status is in
    /// `allowed_source_statuses` (strict source-state guard preventing a stale worker from
    /// timing out a freshly claimed or completed job, `A4-T6-03`).
    pub async fn timeout_job_from_status(
        &self,
        job_id: Uuid,
        allowed_source_statuses: &[RunnerJobStatus],
        error_message: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, PgRunbookStoreError> {
        let allowed: Vec<&str> = allowed_source_statuses
            .iter()
            .copied()
            .map(job_status_to_str)
            .collect();
        let res = sqlx::query(
            r#"
            UPDATE "RunnerJob"
            SET "status" = 'TimedOut',
                "errorMessage" = $2,
                "completedAt" = $3,
                "updatedAt" = $3,
                "version" = "version" + 1
            WHERE "_id" = $1
              AND "status" = ANY($4)
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(job_id)
        .bind(error_message)
        .bind(now)
        .bind(&allowed)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Transitions a non-terminal `RunnerJob` to `Cancelled` in PostgreSQL (`A4-T6-03`).
    pub async fn cancel_job_if_active(
        &self,
        job_id: Uuid,
        error_message: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool, PgRunbookStoreError> {
        let res = sqlx::query(
            r#"
            UPDATE "RunnerJob"
            SET "status" = 'Cancelled',
                "errorMessage" = COALESCE($2, "errorMessage"),
                "completedAt" = $3,
                "updatedAt" = $3,
                "version" = "version" + 1
            WHERE "_id" = $1
              AND "status" IN ('Pending', 'Claimed', 'Running')
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(job_id)
        .bind(error_message)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Inserts or updates a `RunnerJob` in PostgreSQL, never regressing a `Claimed`/`Running`
    /// job back to `Pending` or wiping an active lease (`A4-T6-03`).
    pub async fn upsert_job(
        &self,
        job: &RunnerJob,
        assigned_agent_id: Option<Uuid>,
        claim_deadline_at: Option<DateTime<Utc>>,
    ) -> Result<(), PgRunbookStoreError> {
        let cluster_uuid = match job.cluster_identifier.as_deref() {
            Some(cid) if !cid.is_empty() => {
                Some(self.ensure_kubernetes_cluster(job.project_id, cid).await?)
            }
            _ => None,
        };
        let deadline = claim_deadline_at.unwrap_or_else(|| {
            job.created_at + ChronoDuration::milliseconds(DEFAULT_CLAIM_TIMEOUT_MS as i64)
        });
        let timeout_i32 = i32::try_from(job.timeout_in_ms).unwrap_or(30_000);
        let runs_on_global = job.runner_id.is_none()
            && job.kubernetes_ai_agent_id.is_none()
            && job.resource_ai_agent_id.is_none()
            && job.step_type.is_global_runner_allowed();
        let output = job.result.as_ref().map(|r| r.output.as_str());
        let exit_code = job.result.as_ref().and_then(|r| r.exit_code);
        let error_message = job.result.as_ref().and_then(|r| r.error_message.as_deref());
        let completed_at = if job.status.is_terminal() {
            Some(Utc::now())
        } else {
            None
        };
        let step_id_short: String = job.step_id.chars().take(100).collect();

        sqlx::query(
            r#"
            INSERT INTO "RunnerJob" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "runbookExecutionId", "stepId", "assignedAgentId", "status",
                "script", "timeoutInMs", "output", "exitCode", "errorMessage",
                "claimDeadlineAt", "claimedAt", "leaseExpiresAt", "completedAt",
                "stepType", "targetAgentId", "payload", "origin",
                "kubernetesClusterId", "targetKubernetesAiAgentId",
                "targetResourceAiAgentId", "runsOnGlobalRunner"
            )
            VALUES (
                $1, $2, NOW(), 1, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                $19, $20, $21, $22, $23, $24
            )
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "RunnerJob"."version" + 1,
                "assignedAgentId" = COALESCE(EXCLUDED."assignedAgentId", "RunnerJob"."assignedAgentId"),
                "status" = EXCLUDED."status",
                "output" = COALESCE(EXCLUDED."output", "RunnerJob"."output"),
                "exitCode" = COALESCE(EXCLUDED."exitCode", "RunnerJob"."exitCode"),
                "errorMessage" = COALESCE(EXCLUDED."errorMessage", "RunnerJob"."errorMessage"),
                "claimedAt" = COALESCE(EXCLUDED."claimedAt", "RunnerJob"."claimedAt"),
                "leaseExpiresAt" = COALESCE(EXCLUDED."leaseExpiresAt", "RunnerJob"."leaseExpiresAt"),
                "completedAt" = COALESCE(EXCLUDED."completedAt", "RunnerJob"."completedAt")
            WHERE "RunnerJob"."status" NOT IN ('Succeeded', 'Completed', 'Failed', 'Cancelled', 'TimedOut')
              AND NOT (EXCLUDED."status" = 'Pending' AND "RunnerJob"."status" IN ('Claimed', 'Running'))
              AND NOT (EXCLUDED."status" = 'Claimed' AND "RunnerJob"."status" = 'Running')
            "#,
        )
        .bind(job.job_id)
        .bind(job.created_at)
        .bind(job.project_id)
        .bind(job.runbook_execution_id)
        .bind(&step_id_short)
        .bind(assigned_agent_id)
        .bind(job_status_to_str(job.status))
        .bind(&job.script)
        .bind(timeout_i32)
        .bind(output)
        .bind(exit_code)
        .bind(error_message)
        .bind(deadline)
        .bind(job.claimed_at)
        .bind(job.lease_expires_at)
        .bind(completed_at)
        .bind(step_type_to_str(job.step_type))
        .bind(job.runner_id)
        .bind(&job.payload)
        .bind(job_origin_to_str(job.origin))
        .bind(cluster_uuid)
        .bind(job.kubernetes_ai_agent_id)
        .bind(job.resource_ai_agent_id)
        .bind(runs_on_global)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Atomically claims the next eligible `Pending` `RunnerJob` using PostgreSQL
    /// `FOR UPDATE SKIP LOCKED`, enforcing `claimDeadlineAt > now` and project scoping,
    /// and setting `status = 'Claimed'`, `assignedAgentId`, `claimedAt`, and `leaseExpiresAt`.
    #[allow(clippy::too_many_arguments)]
    pub async fn claim_next_runner_job(
        &self,
        runner_id: Uuid,
        project_id: Option<Uuid>,
        is_global_runner: bool,
        allowed_origins: &[RunnerJobOrigin],
        allowed_step_types: &[RunbookStepType],
        cluster_identifier: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Option<RunnerJob>, PgRunbookStoreError> {
        let origins: Vec<&str> = allowed_origins
            .iter()
            .copied()
            .map(job_origin_to_str)
            .collect();
        let step_types: Vec<&str> = allowed_step_types
            .iter()
            .copied()
            .map(step_type_to_str)
            .collect();
        let lease_expires_at = now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64);

        let claimed_id: Option<Uuid> = if is_global_runner {
            // Node's `claimNextGlobalJob`: never a job of a project that has turned global
            // Runners off, read on this claim, and never more than
            // `MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT` of one project's jobs at once. One global
            // claim at a time, under a transaction's advisory lock, so two claims made at the
            // same moment cannot both read room in one project's count.
            let mut tx = self.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(GLOBAL_RUNNER_CLAIM_LOCK_KEY)
                .execute(&mut *tx)
                .await?;
            let claimed: Option<Uuid> = sqlx::query_scalar(
                r#"
                WITH next_job AS (
                    SELECT j."_id"
                    FROM "RunnerJob" j
                    WHERE j."status" = 'Pending'
                      AND j."deletedAt" IS NULL
                      AND j."claimDeadlineAt" > $4
                      AND (j."runsOnGlobalRunner" = true OR j."targetAgentId" = $1)
                      AND (j."targetAgentId" IS NULL OR j."targetAgentId" = $1)
                      AND j."origin" = ANY($2)
                      AND j."stepType" = ANY($3)
                      AND EXISTS (
                          SELECT 1 FROM "Project" p
                          WHERE p."_id" = j."projectId"
                            AND p."useGlobalRunners" = true
                            AND p."deletedAt" IS NULL
                      )
                      AND (
                          SELECT COUNT(*) FROM "RunnerJob" r
                          WHERE r."projectId" = j."projectId"
                            AND r."runsOnGlobalRunner" = true
                            AND r."status" IN ('Claimed', 'Running')
                            AND r."deletedAt" IS NULL
                      ) < $6
                    ORDER BY j."createdAt" ASC, j."_id" ASC
                    FOR UPDATE OF j SKIP LOCKED
                    LIMIT 1
                )
                UPDATE "RunnerJob" j
                SET "status" = 'Claimed',
                    "assignedAgentId" = $1,
                    "claimedAt" = $4,
                    "leaseExpiresAt" = $5,
                    "updatedAt" = NOW(),
                    "version" = j."version" + 1
                FROM next_job
                WHERE j."_id" = next_job."_id"
                RETURNING j."_id"
                "#,
            )
            .bind(runner_id)
            .bind(&origins)
            .bind(&step_types)
            .bind(now)
            .bind(lease_expires_at)
            .bind(MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT)
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            claimed
        } else {
            sqlx::query_scalar(
                r#"
                WITH next_job AS (
                    SELECT j."_id"
                    FROM "RunnerJob" j
                    LEFT JOIN "KubernetesCluster" kc ON kc."_id" = j."kubernetesClusterId"
                    WHERE j."status" = 'Pending'
                      AND j."deletedAt" IS NULL
                      AND j."claimDeadlineAt" > $4
                      AND ($7::uuid IS NULL OR j."projectId" = $7)
                      AND j."targetAgentId" = $1
                      AND j."origin" = ANY($2)
                      AND j."stepType" = ANY($3)
                      AND (
                          j."stepType" <> 'Kubectl'
                          OR j."kubernetesClusterId" IS NULL
                          OR kc."clusterIdentifier" = $6
                      )
                    ORDER BY j."createdAt" ASC, j."_id" ASC
                    FOR UPDATE OF j SKIP LOCKED
                    LIMIT 1
                )
                UPDATE "RunnerJob" j
                SET "status" = 'Claimed',
                    "assignedAgentId" = $1,
                    "claimedAt" = $4,
                    "leaseExpiresAt" = $5,
                    "updatedAt" = NOW(),
                    "version" = j."version" + 1
                FROM next_job
                WHERE j."_id" = next_job."_id"
                RETURNING j."_id"
                "#,
            )
            .bind(runner_id)
            .bind(&origins)
            .bind(&step_types)
            .bind(now)
            .bind(lease_expires_at)
            .bind(cluster_identifier)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        };

        let Some(job_id) = claimed_id else {
            return Ok(None);
        };
        Ok(self.get_job(job_id).await?.map(|(job, _)| job))
    }

    /// Atomically claims the next `Pending` AI-origin job for a dedicated Kubernetes AI agent or
    /// Resource AI agent using `FOR UPDATE SKIP LOCKED`, enforcing `claimDeadlineAt > now`,
    /// project scoping (`j."projectId" = project_id`), and AI-only origins.
    pub async fn claim_next_dedicated_ai_agent_job(
        &self,
        agent_id: Uuid,
        project_id: Uuid,
        is_kubernetes_ai_agent: bool,
        expected_identifier: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<RunnerJob>, PgRunbookStoreError> {
        let lease_expires_at = now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64);

        let claimed_id: Option<Uuid> = if is_kubernetes_ai_agent {
            sqlx::query_scalar(
                r#"
                WITH next_job AS (
                    SELECT j."_id"
                    FROM "RunnerJob" j
                    INNER JOIN "KubernetesCluster" kc ON kc."_id" = j."kubernetesClusterId"
                    WHERE j."status" = 'Pending'
                      AND j."deletedAt" IS NULL
                      AND j."claimDeadlineAt" > $3
                      AND j."projectId" = $5
                      AND kc."projectId" = $5
                      AND j."origin" = ANY(ARRAY['AiRemediation', 'AiInvestigation'])
                      AND j."targetKubernetesAiAgentId" = $1
                      AND j."stepType" = 'Kubectl'
                      AND kc."clusterIdentifier" = $2
                    ORDER BY j."createdAt" ASC, j."_id" ASC
                    FOR UPDATE OF j SKIP LOCKED
                    LIMIT 1
                )
                UPDATE "RunnerJob" j
                SET "status" = 'Claimed',
                    "assignedAgentId" = $1,
                    "claimedAt" = $3,
                    "leaseExpiresAt" = $4,
                    "updatedAt" = NOW(),
                    "version" = j."version" + 1
                FROM next_job
                WHERE j."_id" = next_job."_id"
                RETURNING j."_id"
                "#,
            )
            .bind(agent_id)
            .bind(expected_identifier)
            .bind(now)
            .bind(lease_expires_at)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        } else {
            sqlx::query_scalar(
                r#"
                WITH next_job AS (
                    SELECT j."_id"
                    FROM "RunnerJob" j
                    INNER JOIN "ResourceAiAgent" ra ON ra."_id" = j."targetResourceAiAgentId"
                    WHERE j."status" = 'Pending'
                      AND j."deletedAt" IS NULL
                      AND j."claimDeadlineAt" > $3
                      AND j."projectId" = $5
                      AND ra."projectId" = $5
                      AND j."origin" = ANY(ARRAY['AiRemediation', 'AiInvestigation'])
                      AND j."targetResourceAiAgentId" = $1
                      AND j."stepType" = 'ResourceCommand'
                      AND ra."resourceIdentifier" = $2
                    ORDER BY j."createdAt" ASC, j."_id" ASC
                    FOR UPDATE OF j SKIP LOCKED
                    LIMIT 1
                )
                UPDATE "RunnerJob" j
                SET "status" = 'Claimed',
                    "assignedAgentId" = $1,
                    "claimedAt" = $3,
                    "leaseExpiresAt" = $4,
                    "updatedAt" = NOW(),
                    "version" = j."version" + 1
                FROM next_job
                WHERE j."_id" = next_job."_id"
                RETURNING j."_id"
                "#,
            )
            .bind(agent_id)
            .bind(expected_identifier)
            .bind(now)
            .bind(lease_expires_at)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        };

        let Some(job_id) = claimed_id else {
            return Ok(None);
        };
        Ok(self.get_job(job_id).await?.map(|(job, _)| job))
    }

    /// Renews a `RunnerJob`'s lease in PostgreSQL if still owned by `owner_id` and not expired.
    pub async fn heartbeat_job(
        &self,
        job_id: Uuid,
        owner_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool, PgRunbookStoreError> {
        let next_lease = now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64);
        let res = sqlx::query(
            r#"
            UPDATE "RunnerJob"
            SET "status" = 'Running',
                "startedAt" = COALESCE("startedAt", $3),
                "leaseExpiresAt" = $4,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "_id" = $1
              AND "assignedAgentId" = $2
              AND "status" IN ('Claimed', 'Running')
              AND ("leaseExpiresAt" IS NULL OR "leaseExpiresAt" >= $3)
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(job_id)
        .bind(owner_id)
        .bind(now)
        .bind(next_lease)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Records a terminal result for a `RunnerJob` in PostgreSQL if held by `owner_id`.
    /// Returns `Ok(Some(runbook_execution_id))` if accepted, `Ok(None)` if not held or already terminal.
    pub async fn submit_job_result(
        &self,
        job_id: Uuid,
        owner_id: Uuid,
        result: &RunnerJobResult,
        now: DateTime<Utc>,
    ) -> Result<Option<Option<Uuid>>, PgRunbookStoreError> {
        let final_status = if result.success {
            job_status_to_str(RunnerJobStatus::Completed)
        } else {
            job_status_to_str(RunnerJobStatus::Failed)
        };
        let row = sqlx::query(
            r#"
            UPDATE "RunnerJob"
            SET "status" = $3,
                "output" = $4,
                "exitCode" = $5,
                "errorMessage" = $6,
                "leaseExpiresAt" = NULL,
                "completedAt" = $7,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "_id" = $1
              AND "assignedAgentId" = $2
              AND "status" IN ('Claimed', 'Running')
              AND "deletedAt" IS NULL
            RETURNING "runbookExecutionId"
            "#,
        )
        .bind(job_id)
        .bind(owner_id)
        .bind(final_status)
        .bind(&result.output)
        .bind(result.exit_code)
        .bind(result.error_message.as_deref())
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;

        match row {
            Some(r) => Ok(Some(r.try_get("runbookExecutionId")?)),
            None => Ok(None),
        }
    }

    /// Cancels all non-terminal `RunnerJob`s belonging to `execution_id`.
    pub async fn cancel_jobs_for_execution(
        &self,
        execution_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<u64, PgRunbookStoreError> {
        let res = sqlx::query(
            r#"
            UPDATE "RunnerJob"
            SET "status" = 'Cancelled',
                "errorMessage" = 'Runbook execution was cancelled.',
                "leaseExpiresAt" = NULL,
                "completedAt" = $2,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "runbookExecutionId" = $1
              AND "status" IN ('Pending', 'Claimed', 'Running')
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(execution_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }
}
