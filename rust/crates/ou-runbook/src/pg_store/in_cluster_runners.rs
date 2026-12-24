//! In-cluster Runners in PostgreSQL: what their registration reads and writes. What it decides is
//! in [`crate::in_cluster_runner`].

use super::*;
use crate::governance::generate_webhook_secret_key;
use crate::in_cluster_runner::{
    description, earlier_runner_name, is_runner_of, may_be_made, runner_name, Admission, Binding,
    ClusterAccess, Holdings, KnownRunner, Refusal, Registered, Registration, Told,
};
use crate::server_api::is_ai_agent_online;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable};
use ou_model_hooks::resource_ai_access::settings::FixesMode;
use ou_model_hooks::runner::KUBERNETES_AGENT_NAME_PREFIX;
use sqlx::PgConnection;

const CLUSTER_FEED: FeedTable = FeedTable {
    table: "KubernetesClusterFeed",
    record_column: "kubernetesClusterId",
    event_type_column: "kubernetesClusterFeedEventType",
};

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

        let told = Told {
            runner_id: admitted.id,
            runner: &admitted.name,
            access: &access,
            posture: &admitted.posture,
            binding,
            admission: admitted.admission,
        };
        self.tell_the_cluster(asked.project_id, cluster_id, &told)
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
            SELECT "_id", "name", "key", "hostInfo", "lastAlive", "connectionStatus",
                   "canRunRunbooks", LOWER("name") = LOWER($2) AS "isNamed"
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
        .bind(runner_name(asked.cluster))
        .bind(access.runner_id)
        .bind(earlier_runner_name(asked.cluster))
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
                runner_name(asked.cluster)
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
        let name = runner_name(asked.cluster);
        let posture = asked.posture.clone();
        sqlx::query(
            r#"
            INSERT INTO "Runner" (
                "_id", "version", "projectId", "name", "slug", "description", "key",
                "agentVersion", "lastAlive", "connectionStatus", "hostInfo",
                "canRunRunbooks", "canRunAiCommands", "canRunCodeFixes"
            )
            VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'connected', $9, FALSE, TRUE, FALSE)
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

    /// Says on the cluster's feed what a registration did. Best-effort, like every feed.
    async fn tell_the_cluster(&self, project_id: Uuid, cluster_id: Uuid, told: &Told<'_>) {
        let (line, colour) = told.line();
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::default(),
        );
        create_feed_item(
            &service,
            CLUSTER_FEED,
            FeedItem {
                record_id: cluster_id.to_string(),
                project_id: project_id.to_string(),
                event_type: "KubernetesClusterUpdated".to_string(),
                feed_info_in_markdown: line,
                more_information_in_markdown: Some(told.details()),
                display_color: Some(colour.to_string()),
                user_id: None,
                posted_at: None,
                extra: Map::new(),
            },
        )
        .await;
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
                   r."agentVersion", r."name", r."hostInfo", r."takesCodeFixes",
                   r."connectionStatus", r."lastAlive",
                   kc."clusterIdentifier" AS "boundClusterIdentifier"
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
        .bind(runner_name(cluster_identifier))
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
