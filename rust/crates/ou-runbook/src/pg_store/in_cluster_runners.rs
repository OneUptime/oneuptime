//! In-cluster Runners in PostgreSQL: what their registration reads and writes. What it decides is
//! in [`crate::in_cluster_runner`].

use super::runners_and_jobs::MAX_HOST_INFO_BYTES_READ;
use super::*;
use crate::agent_ai_settings::Line;
use crate::governance::generate_webhook_secret_key;
use crate::in_cluster_runner::{
    description, earlier_runner_name, is_runner_of, may_be_made, removed_line, Admission, Binding,
    ClusterAccess, Holdings, KnownRunner, Refusal, Registered, Registration, Told,
    AGENT_STAYS_AFTER_HOURS, RUNNER_UNUSED_AFTER_DAYS,
};
use crate::server_api::is_ai_agent_online;
use ou_db_pg::{
    announce_delete, announce_insert, announce_update, find_table, server_service,
    InteractionProps, RecordChange,
};
use ou_model_hooks::feed::BLUE_500;
use ou_model_hooks::resource_ai_access::settings::{FixesMode, Place};
use ou_model_hooks::runner::{kubernetes_agent_runner_name, KUBERNETES_AGENT_NAME_PREFIX};
use sqlx::PgConnection;

/// An admitted registration: the Runner's row as it is now, and why it was admitted.
struct Admitted {
    id: Uuid,
    name: String,
    posture: Map<String, Value>,
    /// None for a new Runner.
    admission: Option<Admission>,
}

impl PgRunbookStore {
    /// Registers the in-cluster Runner of a cluster
    /// (`KubernetesClusterAiAccessService.registerKubernetesAgentRunner`): the cluster's Runner
    /// gets a new key, or is made, and is bound to the cluster where no operator decided
    /// otherwise; the cluster's feed says so. A refused registration changes nothing.
    ///
    /// The cluster's row is held meanwhile, so that of two registrations at once the second one
    /// finds the first one's Runner.
    pub(crate) async fn register_in_cluster_runner(
        &self,
        asked: &Registration<'_>,
    ) -> Result<Result<Registered, Refusal>, PgRunbookStoreError> {
        let cluster_id = self
            .ensure_kubernetes_cluster(asked.project_id, asked.cluster)
            .await?;
        let runner_key = generate_webhook_secret_key();
        let mut tx = self.pool.begin().await?;
        let (access, is_agent_online) = cluster_access(&mut tx, cluster_id, asked).await?;
        if is_agent_online {
            return Ok(Err(Refusal::ai_agent_online(asked.cluster)));
        }
        let known = self.known_runner(&mut tx, &access, asked).await?;
        let known_id = known.as_ref().map(|(runner, _)| runner.id);
        let admitted = match known {
            Some((runner, runs_runbooks)) => {
                let admission = match runner.admits(asked) {
                    Ok(admission) => admission,
                    Err(refusal) => return Ok(Err(refusal)),
                };
                if admission != Admission::SameKey {
                    let holdings = Holdings {
                        runs_runbooks,
                        ..holdings(&mut tx, asked.project_id, runner.id, cluster_id).await?
                    };
                    if let Some(refusal) = holdings.refusal(&runner.name, asked.cluster) {
                        return Ok(Err(refusal));
                    }
                }
                self.re_key(&mut tx, runner, admission, asked, &runner_key)
                    .await?
            }
            None => {
                let (total, last_hour) = in_cluster_runners(&mut tx, asked).await?;
                if let Err(refusal) = may_be_made(total, last_hour) {
                    return Ok(Err(refusal));
                }
                self.make(&mut tx, asked, &runner_key).await?
            }
        };
        let binding = access.binding(known_id);
        bind(&mut tx, cluster_id, &access, &admitted, binding, asked.now).await?;
        tx.commit().await?;
        if admitted.admission.is_none() {
            announce_insert("Runner", &[admitted.id]).await;
        }
        record_binding(asked.project_id, cluster_id, &access, &admitted, binding).await;

        let told = Told {
            runner_id: admitted.id,
            runner: &admitted.name,
            access: &access,
            posture: &admitted.posture,
            binding,
            admission: admitted.admission,
        };
        // Best-effort, like every feed: what the registration did stands.
        let (says, colour) = told.line();
        let line = Line {
            says,
            details: Some(told.details()),
            colour,
        };
        self.tell_the_feed(Place::KubernetesCluster, asked.project_id, cluster_id, line)
            .await;
        Ok(Ok(Registered {
            runner_id: admitted.id,
            runner_key,
            cluster_id,
            binding,
        }))
    }

    /// The Runner that has the name of the registration's cluster, in any case, and whether it
    /// runs runbooks. By its name alone: a posture is whatever a Runner says. One that this
    /// server named otherwise before is the cluster's when it is bound to it.
    async fn known_runner(
        &self,
        tx: &mut PgConnection,
        access: &ClusterAccess,
        asked: &Registration<'_>,
    ) -> Result<Option<(KnownRunner, bool)>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "_id", "name", "key", "lastAlive", "connectionStatus",
                   "canRunRunbooks", LOWER("name") = LOWER($2) AS "isNamed",
                   CASE WHEN pg_column_size("hostInfo") > $5 THEN NULL
                        WHEN octet_length("hostInfo"::text) > $5 THEN NULL
                        ELSE "hostInfo" END AS "hostInfo"
            FROM "Runner"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
              AND (LOWER("name") = LOWER($2)
                   OR ("_id" = $3 AND LOWER("name") = LOWER($4)))
            ORDER BY LOWER("name") = LOWER($2) DESC, "createdAt"
            LIMIT 1
            FOR UPDATE
            "#,
        )
        .bind(asked.project_id)
        .bind(kubernetes_agent_runner_name(asked.cluster))
        .bind(access.runner_id)
        .bind(earlier_runner_name(asked.cluster))
        .bind(MAX_HOST_INFO_BYTES_READ)
        .fetch_optional(tx)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let name: String = row.try_get("name")?;
        let host_info: Value = row
            .try_get::<Option<Value>, _>("hostInfo")?
            .unwrap_or_default();
        if !row.try_get::<bool, _>("isNamed")? && !is_runner_of(&name, &host_info, asked.cluster) {
            return Ok(None);
        }
        let status: Option<String> = row.try_get("connectionStatus")?;
        let known = KnownRunner {
            id: row.try_get("_id")?,
            name,
            key: self.decrypt_secret_column(row.try_get("key")?),
            host_info,
            last_alive: row.try_get("lastAlive")?,
            status: connection_status_from_str(status.as_deref()),
        };
        Ok(Some((known, row.try_get("canRunRunbooks")?)))
    }

    /// Gives `runner` a new key: the one it had lets nobody in any more.
    async fn re_key(
        &self,
        tx: &mut PgConnection,
        runner: KnownRunner,
        admission: Admission,
        asked: &Registration<'_>,
        key: &str,
    ) -> Result<Admitted, PgRunbookStoreError> {
        let posture = runner.posture_now(asked);
        let name =
            if runner.name.to_lowercase() == earlier_runner_name(asked.cluster).to_lowercase() {
                kubernetes_agent_runner_name(asked.cluster)
            } else {
                runner.name
            };
        sqlx::query(
            r#"
            UPDATE "Runner"
            SET "name" = $2, "key" = $3, "hostInfo" = $4, "lastAlive" = $5,
                "connectionStatus" = 'connected',
                "agentVersion" = COALESCE($6, "agentVersion"),
                "updatedAt" = NOW(), "version" = "version" + 1
            WHERE "_id" = $1
            "#,
        )
        .bind(runner.id)
        .bind(&name)
        .bind(self.encrypt_secret_column(key))
        .bind(json!({ "kubernetes": posture }))
        .bind(asked.now)
        .bind(stored_version(asked))
        .execute(tx)
        .await?;
        Ok(Admitted {
            id: runner.id,
            name,
            posture,
            admission: Some(admission),
        })
    }

    /// Makes the cluster's in-cluster Runner, which runs kubectl for OneUptime AI and nothing
    /// else.
    async fn make(
        &self,
        tx: &mut PgConnection,
        asked: &Registration<'_>,
        key: &str,
    ) -> Result<Admitted, PgRunbookStoreError> {
        let id = Uuid::new_v4();
        let name = kubernetes_agent_runner_name(asked.cluster);
        let posture = asked.posture.clone();
        sqlx::query(
            r#"
            INSERT INTO "Runner" (
                "_id", "version", "projectId", "name", "slug", "description", "key",
                "agentVersion", "lastAlive", "connectionStatus", "hostInfo",
                "canRunRunbooks", "canRunAiCommands", "canRunCodeFixes", "createdByActorType"
            )
            VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'connected', $9, FALSE, TRUE, FALSE,
                    'System')
            "#,
        )
        .bind(id)
        .bind(asked.project_id)
        .bind(&name)
        .bind(slug_for(&name, id))
        .bind(description(asked.cluster))
        .bind(self.encrypt_secret_column(key))
        .bind(stored_version(asked))
        .bind(asked.now)
        .bind(json!({ "kubernetes": posture }))
        .execute(tx)
        .await?;
        Ok(Admitted {
            id,
            name,
            posture,
            admission: None,
        })
    }

    /// The in-cluster Runner an older kubernetes-agent chart registered for a cluster
    /// (`KubernetesClusterAiAccessService.getLegacyAgentRunnerForCluster`): the one of the
    /// cluster's name, or else the one bound to it, where that is in the cluster.
    pub async fn find_kubernetes_agent_runner(
        &self,
        project_id: Uuid,
        cluster_identifier: &str,
    ) -> Result<Option<RegisteredRunner>, PgRunbookStoreError> {
        let rows = sqlx::query(
            r#"
            SELECT r."_id", r."projectId", r."key", r."isGlobalRunner",
                   r."canRunRunbooks", r."canRunCodeFixes", r."canRunAiCommands",
                   r."agentVersion", r."name", r."takesCodeFixes",
                   r."connectionStatus", r."lastAlive",
                   CASE WHEN pg_column_size(r."hostInfo") > $4 THEN NULL
                        WHEN octet_length(r."hostInfo"::text) > $4 THEN NULL
                        ELSE r."hostInfo" END AS "hostInfo"
            FROM "Runner" r
            LEFT JOIN "KubernetesCluster" kc
              ON kc."aiAccessRunnerId" = r."_id"
             AND kc."projectId" = $1
             AND LOWER(kc."clusterIdentifier") = LOWER($2)
             AND kc."deletedAt" IS NULL
            WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
              AND (LOWER(r."name") = LOWER($3) OR kc."_id" IS NOT NULL)
            ORDER BY LOWER(r."name") = LOWER($3) DESC
            "#,
        )
        .bind(project_id)
        .bind(cluster_identifier)
        .bind(kubernetes_agent_runner_name(cluster_identifier))
        .bind(MAX_HOST_INFO_BYTES_READ)
        .fetch_all(&self.pool)
        .await?;
        for row in &rows {
            let name: String = row.try_get("name")?;
            let runner = self.row_to_runner(row)?;
            if is_runner_of(&name, &runner.host_info, cluster_identifier) {
                return Ok(Some(runner));
            }
        }
        Ok(None)
    }

    /// Removes the in-cluster Runner that an older chart ran in the cluster of the Kubernetes AI
    /// agent `agent_id` once nobody needs it, and says so in the cluster's feed
    /// (`KubernetesAiAgentService.retireLegacyRunnerIfUnused`). Whether it did.
    ///
    /// The agent has been there for a day. The Runner was heard from once, and not for a week. It
    /// holds nothing that an operator gave it, and no rule for automatic fixes names it: a rule
    /// for that Runner alone would become one for any.
    pub async fn remove_unused_in_cluster_runner(
        &self,
        agent_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool, PgRunbookStoreError> {
        let agents_place: Option<(Uuid, Uuid, String)> = sqlx::query_as(
            r#"
            SELECT a."projectId", c."_id", c."clusterIdentifier"
            FROM "KubernetesAiAgent" a
            JOIN "KubernetesCluster" c
              ON c."_id" = a."kubernetesClusterId" AND c."deletedAt" IS NULL
            WHERE a."_id" = $1 AND a."deletedAt" IS NULL AND a."createdAt" <= $2
            "#,
        )
        .bind(agent_id)
        .bind(now - ChronoDuration::hours(AGENT_STAYS_AFTER_HOURS))
        .fetch_optional(&self.pool)
        .await?;
        let Some((project_id, cluster_id, cluster)) = agents_place else {
            return Ok(false);
        };
        let Some(runner) = self
            .find_kubernetes_agent_runner(project_id, &cluster)
            .await?
        else {
            return Ok(false);
        };
        // The Runner's row is held meanwhile: one that comes back now is not removed.
        let mut tx = self.pool.begin().await?;
        let unused: Option<(String, bool, bool)> = sqlx::query_as(
            r#"
            SELECT r."name", r."canRunRunbooks",
                   EXISTS (
                     SELECT 1 FROM "AutoRemediationRuleRunner" named
                     JOIN "AutoRemediationRule" rule
                       ON rule."_id" = named."autoRemediationRuleId" AND rule."deletedAt" IS NULL
                     WHERE named."runnerId" = r."_id")
            FROM "Runner" r
            WHERE r."_id" = $1 AND r."deletedAt" IS NULL AND r."lastAlive" <= $2
            FOR UPDATE OF r
            "#,
        )
        .bind(runner.id)
        .bind(now - ChronoDuration::days(RUNNER_UNUSED_AFTER_DAYS))
        .fetch_optional(&mut *tx)
        .await?;
        let Some((name, runs_runbooks, is_in_a_rule)) = unused else {
            return Ok(false);
        };
        let held = Holdings {
            runs_runbooks,
            ..holdings(&mut tx, project_id, runner.id, cluster_id).await?
        };
        if is_in_a_rule || held != Holdings::default() {
            tracing::info!(
                runner_id = %runner.id, %cluster_id, is_in_a_rule, ?held,
                "kept the previous in-cluster Runner of a cluster: somebody gave it more than its defaults, or an AI rule names it"
            );
            return Ok(false);
        }
        sqlx::query(
            r#"UPDATE "Runner" SET "deletedAt" = NOW(), "updatedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(runner.id)
        .execute(&mut *tx)
        .await?;
        // That it was bound once stays known: a Runner that registers later is not bound again.
        let unbound = sqlx::query(
            r#"
            UPDATE "KubernetesCluster" SET "aiAccessRunnerId" = NULL, "updatedAt" = NOW()
            WHERE "_id" = $1 AND "aiAccessRunnerId" = $2
            "#,
        )
        .bind(cluster_id)
        .bind(runner.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::info!(
            runner_id = %runner.id, %cluster_id,
            "removed the previous in-cluster Runner of a cluster: its Kubernetes AI agent replaced it"
        );
        announce_delete("Runner", &[runner.id], project_id).await;
        if unbound.rows_affected() > 0 {
            announce_update("KubernetesCluster", &[cluster_id], &["aiAccessRunnerId"]).await;
        }
        let line = Line {
            says: removed_line(&name),
            details: None,
            colour: BLUE_500,
        };
        self.tell_the_feed(Place::KubernetesCluster, project_id, cluster_id, line)
            .await;
        Ok(true)
    }
}

/// An agent's version as its column keeps it.
fn stored_version(asked: &Registration<'_>) -> Option<String> {
    asked
        .agent_version
        .map(|version| version.chars().take(30).collect())
}

/// How AI reaches the cluster now, and whether through a Kubernetes AI agent that is online. The
/// cluster's row is held until the registration ends.
async fn cluster_access(
    tx: &mut PgConnection,
    cluster_id: Uuid,
    asked: &Registration<'_>,
) -> Result<(ClusterAccess, bool), PgRunbookStoreError> {
    let cluster = sqlx::query(
        r#"
        SELECT c."aiAccessRunnerId", c."isAiInvestigationEnabled", c."aiRemediationMode",
               c."aiAccessConfiguredAt" IS NOT NULL AS "isConfigured",
               c."aiAccessRunnerBoundAt" IS NOT NULL AS "hadARunner",
               c."aiAccessLastVerifiedAt" IS NOT NULL
                 OR COALESCE(c."aiAccessLastError", '') <> '' AS "hasBeenWorkedIn",
               EXISTS (
                   SELECT 1 FROM "Runner" r
                   WHERE r."_id" = c."aiAccessRunnerId" AND r."projectId" = c."projectId"
                     AND r."deletedAt" IS NULL
               ) AS "isRunnerThere"
        FROM "KubernetesCluster" c
        WHERE c."_id" = $1
        FOR UPDATE OF c
        "#,
    )
    .bind(cluster_id)
    .fetch_one(&mut *tx)
    .await?;
    let agent = sqlx::query(
        r#"
        SELECT "connectionStatus", "lastAliveAt", "posture"
        FROM "KubernetesAiAgent"
        WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
        LIMIT 1
        "#,
    )
    .bind(asked.project_id)
    .bind(cluster_id)
    .fetch_optional(&mut *tx)
    .await?;
    let mut is_agent_online = false;
    let mut ai_agent = None;
    if let Some(agent) = agent {
        let status: String = agent.try_get("connectionStatus")?;
        is_agent_online = is_ai_agent_online(
            agent.try_get("lastAliveAt")?,
            connection_status_from_str(Some(&status)),
            asked.now,
        );
        let posture: Option<Value> = agent.try_get("posture")?;
        ai_agent = Some(posture.unwrap_or_default());
    }
    let fixes: String = cluster.try_get("aiRemediationMode")?;
    let access = ClusterAccess {
        runner_id: cluster.try_get("aiAccessRunnerId")?,
        is_runner_there: cluster.try_get("isRunnerThere")?,
        had_a_runner: cluster.try_get("hadARunner")?,
        has_been_worked_in: cluster.try_get("hasBeenWorkedIn")?,
        is_configured: cluster.try_get("isConfigured")?,
        is_investigation_on: cluster.try_get("isAiInvestigationEnabled")?,
        fixes: FixesMode::read_stored(Some(&Value::String(fixes))),
        ai_agent,
    };
    Ok((access, is_agent_online))
}

/// What an operator gave the Runner `runner_id` beside its cluster.
async fn holdings(
    tx: &mut PgConnection,
    project_id: Uuid,
    runner_id: Uuid,
    cluster_id: Uuid,
) -> Result<Holdings, PgRunbookStoreError> {
    let row = sqlx::query(
        r#"
        SELECT
            (SELECT COUNT(*) FROM "CodeRepository"
             WHERE "projectId" = $1 AND "runnerId" = $2 AND "deletedAt" IS NULL) AS "repositories",
            (SELECT COUNT(*) FROM "RunbookVariable" variable
             JOIN "RunbookVariableRunner" assigned
               ON assigned."runbookVariableId" = variable."_id" AND assigned."runnerId" = $2
             WHERE variable."projectId" = $1 AND variable."isSecret" = TRUE
               AND variable."deletedAt" IS NULL) AS "secrets",
            (SELECT COUNT(*) FROM "KubernetesCluster"
             WHERE "projectId" = $1 AND "aiAccessRunnerId" = $2 AND "_id" <> $3
               AND "deletedAt" IS NULL) AS "otherClusters"
        "#,
    )
    .bind(project_id)
    .bind(runner_id)
    .bind(cluster_id)
    .fetch_one(tx)
    .await?;
    Ok(Holdings {
        runs_runbooks: false,
        repositories: row.try_get("repositories")?,
        secrets: row.try_get("secrets")?,
        other_clusters: row.try_get("otherClusters")?,
    })
}

/// How many in-cluster Runners the project has, and how many of them were made in the last hour.
async fn in_cluster_runners(
    tx: &mut PgConnection,
    asked: &Registration<'_>,
) -> Result<(i64, i64), PgRunbookStoreError> {
    let row = sqlx::query(
        r#"
        SELECT COUNT(*) AS "total", COUNT(*) FILTER (WHERE "createdAt" > $3) AS "lastHour"
        FROM "Runner"
        WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("name") LIKE $2
        "#,
    )
    .bind(asked.project_id)
    .bind(format!("{KUBERNETES_AGENT_NAME_PREFIX}%"))
    .bind(asked.now - ChronoDuration::hours(1))
    .fetch_one(tx)
    .await?;
    Ok((row.try_get("total")?, row.try_get("lastHour")?))
}

/// Binds the cluster to the Runner that registered, where the registration may.
async fn bind(
    tx: &mut PgConnection,
    cluster_id: Uuid,
    access: &ClusterAccess,
    runner: &Admitted,
    binding: Binding,
    now: DateTime<Utc>,
) -> Result<(), PgRunbookStoreError> {
    let query = match binding {
        Binding::First => sqlx::query(
            r#"
            UPDATE "KubernetesCluster"
            SET "aiAccessRunnerId" = $2, "aiAccessRunnerBoundAt" = $3,
                "isAiInvestigationEnabled" = TRUE, "aiRemediationMode" = $4,
                "aiAccessConfiguredAt" = $3, "updatedAt" = NOW()
            WHERE "_id" = $1
            "#,
        )
        .bind(cluster_id)
        .bind(runner.id)
        .bind(now)
        .bind(access.first_fixes(&runner.posture).name()),
        Binding::KeepingSettings => sqlx::query(
            r#"
            UPDATE "KubernetesCluster"
            SET "aiAccessRunnerId" = $2, "aiAccessRunnerBoundAt" = $3, "updatedAt" = NOW()
            WHERE "_id" = $1
            "#,
        )
        .bind(cluster_id)
        .bind(runner.id)
        .bind(now),
        Binding::Already | Binding::ToAnother | Binding::LeftUnbound => return Ok(()),
    };
    query.execute(tx).await?;
    Ok(())
}

/// Tells the audit log what [`bind`] changed of what a person may set themselves: the Runner that
/// AI reaches the cluster through and, the first time, what AI may do there. OneUptime changed it.
async fn record_binding(
    project_id: Uuid,
    cluster_id: Uuid,
    access: &ClusterAccess,
    runner: &Admitted,
    binding: Binding,
) {
    let settings = |runner_id: Option<Uuid>, is_investigation_on: bool, fixes: FixesMode| {
        Map::from_iter([
            ("aiAccessRunnerId".to_string(), json!(runner_id)),
            (
                "isAiInvestigationEnabled".to_string(),
                json!(is_investigation_on),
            ),
            ("aiRemediationMode".to_string(), json!(fixes.name())),
        ])
    };
    let after = match binding {
        Binding::First => settings(Some(runner.id), true, access.first_fixes(&runner.posture)),
        Binding::KeepingSettings => {
            settings(Some(runner.id), access.is_investigation_on, access.fixes)
        }
        Binding::Already | Binding::ToAnother | Binding::LeftUnbound => return,
    };
    let (Some(service), Some(clusters)) = (server_service(), find_table("KubernetesCluster"))
    else {
        return;
    };
    let before = settings(access.runner_id, access.is_investigation_on, access.fixes);
    let change = RecordChange::new(cluster_id, Some(project_id), Some(before), after);
    service
        .record_update_in_audit_log(clusters, change, &InteractionProps::root())
        .await;
}
