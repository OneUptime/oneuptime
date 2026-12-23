use super::*;

impl PgRunbookStore {
    // ========================================================================
    // Kubernetes AI Agent (`"KubernetesAiAgent"`)
    // ========================================================================

    /// Reads a `KubernetesAiAgent` by ID. Note: `agent.key` holds the stored `"keyHash"`
    /// when loaded from PostgreSQL; authenticate using [`Self::verify_agent_key`].
    pub async fn get_kubernetes_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<RegisteredKubernetesAiAgent>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT a."_id", a."projectId", kc."clusterIdentifier", a."keyHash",
                   a."connectionStatus", a."lastAliveAt", a."agentVersion"
            FROM "KubernetesAiAgent" a
            INNER JOIN "KubernetesCluster" kc ON kc."_id" = a."kubernetesClusterId"
            WHERE a."_id" = $1 AND a."deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let conn_raw: String = row.try_get("connectionStatus")?;
        let key_hash: Option<String> = row.try_get("keyHash")?;
        Ok(Some(RegisteredKubernetesAiAgent {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            cluster_identifier: row.try_get("clusterIdentifier")?,
            key: key_hash.unwrap_or_default(),
            connection_status: connection_status_from_str(Some(&conn_raw)),
            last_alive: row.try_get("lastAliveAt")?,
            version: row.try_get("agentVersion")?,
        }))
    }

    /// Finds the `KubernetesAiAgent` registered for `(project_id, cluster_identifier)`.
    pub async fn find_kubernetes_ai_agent_by_cluster(
        &self,
        project_id: Uuid,
        cluster_identifier: &str,
    ) -> Result<Option<RegisteredKubernetesAiAgent>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT a."_id", a."projectId", kc."clusterIdentifier", a."keyHash",
                   a."connectionStatus", a."lastAliveAt", a."agentVersion"
            FROM "KubernetesAiAgent" a
            INNER JOIN "KubernetesCluster" kc ON kc."_id" = a."kubernetesClusterId"
            WHERE a."projectId" = $1
              AND kc."clusterIdentifier" = $2
              AND a."deletedAt" IS NULL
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
        let conn_raw: String = row.try_get("connectionStatus")?;
        let key_hash: Option<String> = row.try_get("keyHash")?;
        Ok(Some(RegisteredKubernetesAiAgent {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            cluster_identifier: row.try_get("clusterIdentifier")?,
            key: key_hash.unwrap_or_default(),
            connection_status: connection_status_from_str(Some(&conn_raw)),
            last_alive: row.try_get("lastAliveAt")?,
            version: row.try_get("agentVersion")?,
        }))
    }

    /// Inserts or updates a `KubernetesAiAgent` row, storing `sha256_hex(plaintext_key)` in `"keyHash"`,
    /// and returns the bound `"KubernetesCluster"."_id"` UUID.
    pub async fn upsert_kubernetes_ai_agent(
        &self,
        agent: &RegisteredKubernetesAiAgent,
        plaintext_key: &str,
    ) -> Result<Uuid, PgRunbookStoreError> {
        let cluster_id = self
            .ensure_kubernetes_cluster(agent.project_id, &agent.cluster_identifier)
            .await?;
        let key_hash = sha256_hex(plaintext_key);
        let now = agent.last_alive.unwrap_or_else(Utc::now);

        sqlx::query(
            r#"
            INSERT INTO "KubernetesAiAgent" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "kubernetesClusterId", "keyHash", "agentVersion",
                "lastAliveAt", "connectionStatus", "lastRegisteredAt"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $6)
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "KubernetesAiAgent"."version" + 1,
                "keyHash" = EXCLUDED."keyHash",
                "agentVersion" = COALESCE(EXCLUDED."agentVersion", "KubernetesAiAgent"."agentVersion"),
                "lastAliveAt" = EXCLUDED."lastAliveAt",
                "connectionStatus" = EXCLUDED."connectionStatus",
                "lastRegisteredAt" = EXCLUDED."lastRegisteredAt"
            "#,
        )
        .bind(agent.id)
        .bind(agent.project_id)
        .bind(cluster_id)
        .bind(&key_hash)
        .bind(agent.version.as_deref())
        .bind(now)
        .bind(connection_status_to_str(agent.connection_status))
        .execute(&self.pool)
        .await?;
        Ok(cluster_id)
    }

    /// How many agents of `table` the project holds, and how many of them were created since
    /// `since` (`assertAgentMayBeCreated`'s two counts).
    pub async fn count_ai_agents(
        &self,
        table: AiAgentTable,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<(i64, i64), PgRunbookStoreError> {
        let row = sqlx::query(table.counts_sql())
            .bind(project_id)
            .bind(since)
            .fetch_one(&self.pool)
            .await?;
        Ok((row.try_get("total")?, row.try_get("lastHour")?))
    }

    /// Removes the project's resource AI agents not heard from since `before`, or never
    /// (`ResourceAiAgentService.reclaimLongOfflineAgents`): how many.
    pub async fn reclaim_resource_ai_agents_silent_since(
        &self,
        project_id: Uuid,
        before: DateTime<Utc>,
    ) -> Result<u64, PgRunbookStoreError> {
        let removed = sqlx::query(
            r#"UPDATE "ResourceAiAgent" SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ("lastAliveAt" IS NULL OR "lastAliveAt" < $2)"#,
        )
        .bind(project_id)
        .bind(before)
        .execute(&self.pool)
        .await?;
        Ok(removed.rows_affected())
    }

    /// Updates `KubernetesAiAgent` liveness timestamp & connected status.
    pub async fn heartbeat_kubernetes_ai_agent(
        &self,
        agent_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "KubernetesAiAgent"
            SET "lastAliveAt" = $2,
                "connectionStatus" = 'connected',
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Marks `KubernetesAiAgent` disconnected.
    pub async fn disconnect_kubernetes_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "KubernetesAiAgent"
            SET "connectionStatus" = 'disconnected',
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ========================================================================
    // Resource AI Agent (`"ResourceAiAgent"`)
    // ========================================================================

    /// Reads a `ResourceAiAgent` by ID (`agent.key` holds `"keyHash"`).
    pub async fn get_resource_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<RegisteredResourceAiAgent>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "resourceType", "resourceIdentifier",
                   "keyHash", "connectionStatus", "lastAliveAt", "agentVersion"
            FROM "ResourceAiAgent"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let conn_raw: String = row.try_get("connectionStatus")?;
        let resource_identifier: String = row
            .try_get::<Option<String>, _>("resourceIdentifier")?
            .unwrap_or_default();
        let key_hash: Option<String> = row.try_get("keyHash")?;
        Ok(Some(RegisteredResourceAiAgent {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            resource_type: row.try_get("resourceType")?,
            resource_identifier: resource_identifier.clone(),
            resource_name: resource_identifier,
            key: key_hash.unwrap_or_default(),
            connection_status: connection_status_from_str(Some(&conn_raw)),
            last_alive: row.try_get("lastAliveAt")?,
            version: row.try_get("agentVersion")?,
        }))
    }

    /// Finds the `ResourceAiAgent` registered for `(project_id, resource_type, resource_identifier)`.
    ///
    /// The agent of the resource `resource_id` comes first, whatever name it registered under:
    /// a resource has one agent.
    pub async fn find_resource_ai_agent(
        &self,
        project_id: Uuid,
        resource_type: &str,
        resource_identifier: &str,
        resource_id: Option<Uuid>,
    ) -> Result<Option<RegisteredResourceAiAgent>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "resourceType", "resourceIdentifier",
                   "keyHash", "connectionStatus", "lastAliveAt", "agentVersion"
            FROM "ResourceAiAgent"
            WHERE "projectId" = $1
              AND "resourceType" = $2
              AND ("resourceIdentifier" = $3 OR "resourceId" = $4)
              AND "deletedAt" IS NULL
            ORDER BY ("resourceId" IS NOT DISTINCT FROM $4) DESC, "createdAt" ASC
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .bind(resource_type)
        .bind(resource_identifier)
        .bind(resource_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let conn_raw: String = row.try_get("connectionStatus")?;
        let ident: String = row
            .try_get::<Option<String>, _>("resourceIdentifier")?
            .unwrap_or_default();
        let key_hash: Option<String> = row.try_get("keyHash")?;
        Ok(Some(RegisteredResourceAiAgent {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            resource_type: row.try_get("resourceType")?,
            resource_identifier: ident.clone(),
            resource_name: ident,
            key: key_hash.unwrap_or_default(),
            connection_status: connection_status_from_str(Some(&conn_raw)),
            last_alive: row.try_get("lastAliveAt")?,
            version: row.try_get("agentVersion")?,
        }))
    }

    /// Reads the stored `"resourceId"` UUID of a `ResourceAiAgent`.
    pub async fn get_resource_ai_agent_resource_id(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        let row: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT "resourceId"
            FROM "ResourceAiAgent"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Inserts or updates a `ResourceAiAgent` row, storing `sha256_hex(plaintext_key)` in `"keyHash"`,
    /// and returns the bound `"resourceId"` UUID.
    pub async fn upsert_resource_ai_agent(
        &self,
        agent: &RegisteredResourceAiAgent,
        plaintext_key: &str,
        explicit_resource_id: Option<Uuid>,
    ) -> Result<Uuid, PgRunbookStoreError> {
        let key_hash = sha256_hex(plaintext_key);
        let now = agent.last_alive.unwrap_or_else(Utc::now);
        let resource_id = match explicit_resource_id {
            Some(rid) => rid,
            None => self
                .get_resource_ai_agent_resource_id(agent.id)
                .await?
                .unwrap_or_else(|| {
                    deterministic_resource_uuid(
                        agent.project_id,
                        &agent.resource_type,
                        &agent.resource_identifier,
                    )
                }),
        };

        sqlx::query(
            r#"
            INSERT INTO "ResourceAiAgent" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "resourceType", "resourceId", "resourceIdentifier", "keyHash",
                "agentVersion", "lastAliveAt", "connectionStatus", "lastRegisteredAt"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $8, $9, $8)
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "ResourceAiAgent"."version" + 1,
                "keyHash" = EXCLUDED."keyHash",
                "resourceId" = EXCLUDED."resourceId",
                "resourceIdentifier" = EXCLUDED."resourceIdentifier",
                "agentVersion" = COALESCE(EXCLUDED."agentVersion", "ResourceAiAgent"."agentVersion"),
                "lastAliveAt" = EXCLUDED."lastAliveAt",
                "connectionStatus" = EXCLUDED."connectionStatus",
                "lastRegisteredAt" = EXCLUDED."lastRegisteredAt"
            "#,
        )
        .bind(agent.id)
        .bind(agent.project_id)
        .bind(&agent.resource_type)
        .bind(resource_id)
        .bind(&agent.resource_identifier)
        .bind(&key_hash)
        .bind(agent.version.as_deref())
        .bind(now)
        .bind(connection_status_to_str(agent.connection_status))
        .execute(&self.pool)
        .await?;
        Ok(resource_id)
    }

    /// The row of the resource an agent names itself by, in its project (Node's
    /// `resolveResource`); none while OneUptime has not seen that resource, or for a type it
    /// keeps no rows of.
    pub async fn find_agent_resource(
        &self,
        project_id: Uuid,
        resource_type: &str,
        resource_identifier: &str,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        if resource_type == DATABASE_SERVER_RESOURCE_TYPE {
            return self
                .find_database_server_of_agent(project_id, resource_identifier)
                .await;
        }
        let Some((_, statement)) = AGENT_RESOURCE_STATEMENTS
            .iter()
            .find(|(of, _)| *of == resource_type)
        else {
            return Ok(None);
        };
        Ok(sqlx::query_scalar(*statement)
            .bind(project_id)
            .bind(resource_identifier.trim())
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The database a Database Agent serves (`resolveDatabaseServerId`): the one whose id it
    /// was given (`DATABASE_SERVER_ID`), or the one that owns the endpoint it names as
    /// `<system>|<address>[:<port>]`.
    pub(super) async fn find_database_server_of_agent(
        &self,
        project_id: Uuid,
        resource_identifier: &str,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        let identifier = resource_identifier.trim();
        if let Ok(pinned) = Uuid::parse_str(identifier) {
            return Ok(sqlx::query_scalar(
                r#"SELECT "_id" FROM "DatabaseServer"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(pinned)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?);
        }
        let endpoint = database_endpoint_of_identity(identifier);
        Ok(sqlx::query_scalar(
            r#"SELECT ds."_id" FROM "DatabaseServer" ds
               LEFT JOIN "DatabaseServerEndpoint" de
                 ON de."databaseServerId" = ds."_id" AND de."deletedAt" IS NULL
                AND de."projectId" = ds."projectId" AND de."endpoint" = $3
               WHERE ds."projectId" = $1 AND ds."deletedAt" IS NULL
                 AND (de."_id" IS NOT NULL OR LOWER(ds."databaseIdentifier") = LOWER($2))
               ORDER BY (de."_id" IS NOT NULL) DESC, ds."createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(identifier)
        .bind(endpoint.unwrap_or_default())
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Keeps `posture` on the agent's row, when it differs from the one there.
    pub async fn set_resource_ai_agent_posture(
        &self,
        agent_id: Uuid,
        posture: &Value,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"UPDATE "ResourceAiAgent" SET "posture" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "posture" IS DISTINCT FROM $2"#,
        )
        .bind(agent_id)
        .bind(posture)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Ties an agent that registered before OneUptime had seen its resource to the resource's
    /// row, once there is one; an agent whose resource is known is left as it is.
    pub async fn tie_agent_to_resource(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        let Some(row) = sqlx::query(
            r#"SELECT "projectId", "resourceType", "resourceIdentifier", "resourceId"
               FROM "ResourceAiAgent" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let project_id: Uuid = row.try_get("projectId")?;
        let resource_type: String = row.try_get("resourceType")?;
        let identifier: Option<String> = row.try_get("resourceIdentifier")?;
        let resource_id: Uuid = row.try_get("resourceId")?;
        let identifier = identifier.unwrap_or_default();
        // Only the id made up for a resource nobody had seen is replaced.
        if identifier.trim().is_empty()
            || resource_id != deterministic_resource_uuid(project_id, &resource_type, &identifier)
        {
            return Ok(Some(resource_id));
        }
        let Some(found) = self
            .find_agent_resource(project_id, &resource_type, &identifier)
            .await?
            .filter(|found| *found != resource_id)
        else {
            return Ok(Some(resource_id));
        };
        // A resource has one agent: where another holds it already, this one keeps its own id.
        let tied = sqlx::query(
            r#"UPDATE "ResourceAiAgent" AS agent SET "resourceId" = $2
               WHERE agent."_id" = $1
                 AND NOT EXISTS (
                   SELECT 1 FROM "ResourceAiAgent" other
                   WHERE other."projectId" = agent."projectId"
                     AND other."resourceType" = agent."resourceType"
                     AND other."resourceId" = $2
                     AND other."deletedAt" IS NULL)"#,
        )
        .bind(agent_id)
        .bind(found)
        .execute(&self.pool)
        .await?;
        Ok(Some(if tied.rows_affected() == 1 {
            found
        } else {
            resource_id
        }))
    }

    /// Updates `ResourceAiAgent` liveness timestamp & connected status.
    pub async fn heartbeat_resource_ai_agent(
        &self,
        agent_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "ResourceAiAgent"
            SET "lastAliveAt" = $2,
                "connectionStatus" = 'connected',
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Marks `ResourceAiAgent` disconnected.
    pub async fn disconnect_resource_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "ResourceAiAgent"
            SET "connectionStatus" = 'disconnected',
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Constant-time check of a presented AI agent key against the agent's stored `keyHash`: the
    /// hash of what was presented must be it, as Node's `KubernetesAiAgentService` and
    /// `ResourceAiAgentService` compared, so the stored hash itself lets nobody in.
    pub fn verify_agent_key(presented: &str, stored_key_hash: &str) -> bool {
        !presented.is_empty()
            && !stored_key_hash.is_empty()
            && timing_safe_equal(&sha256_hex(presented), stored_key_hash)
    }

    // ========================================================================
    // ExternalMcpServer, TelemetryIngestionKey, RunbookSecret
    // ========================================================================

    /// Whether `Project.enableAi` is on for `project_id` (Node's `AiCommandKillSwitch.isAiOff`,
    /// negated): a project that is gone may not run AI commands.
    pub async fn is_project_ai_enabled(
        &self,
        project_id: Uuid,
    ) -> Result<bool, PgRunbookStoreError> {
        let enabled: Option<Option<bool>> = sqlx::query_scalar(
            r#"
            SELECT "enableAi"
            FROM "Project"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        // `enableAi === false` is off; a row without a value is on, as in Node.
        Ok(enabled.is_some_and(|enabled| enabled != Some(false)))
    }

    /// Whether the job `job_id` is a Test access job (`AiCommandKillSwitch.isAccessTestJob`): an
    /// `AiInvestigation` command no AI run and no remediation suggestion sent, which Enable AI
    /// never holds.
    pub async fn is_ai_access_test_job(&self, job_id: Uuid) -> Result<bool, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "origin", "aiRunId", "autoRemediationSuggestionId"
            FROM "RunnerJob"
            WHERE "_id" = $1
            "#,
        )
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(false);
        };
        let origin: Option<String> = row.try_get("origin")?;
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId")?;
        let suggestion_id: Option<Uuid> = row.try_get("autoRemediationSuggestionId")?;
        Ok(origin.as_deref() == Some("AiInvestigation")
            && ai_run_id.is_none()
            && suggestion_id.is_none())
    }

    /// A stored secret, decrypted, trimmed; `None` when empty or not readable with this
    /// server's `ENCRYPTION_SECRET`.
    pub(super) fn decrypted_secret(&self, stored: Option<String>) -> Option<String> {
        self.decrypt_secret_column(stored)
            .map(|plain| plain.trim().to_string())
            .filter(|plain| !plain.is_empty())
    }

    /// The saved headers of an `ExternalMcpServer` (`readExternalMcpServerHeaders`), each value
    /// decrypted: Node encrypts every value and keeps the names readable; a value written before
    /// that, or by this server's CRUD, is read as it is. The proxy's own metadata
    /// (`_oneuptimeRunnerProxy`, an object) and empty values are left out.
    pub(super) fn decrypted_mcp_headers(&self, stored: Option<Value>) -> Vec<(String, String)> {
        let map = match stored {
            Some(Value::Object(map)) => map,
            // A column encrypted whole holds the JSON of the headers.
            Some(Value::String(text)) => match self
                .decrypt_secret_column(Some(text))
                .and_then(|plain| serde_json::from_str::<Value>(&plain).ok())
            {
                Some(Value::Object(map)) => map,
                _ => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        let mut headers = Vec::new();
        for (name, value) in map {
            let Value::String(value) = value else {
                continue;
            };
            let name = name.trim().to_string();
            let Some(value) = self.decrypted_secret(Some(value)) else {
                continue;
            };
            if !name.is_empty() {
                headers.push((name, value));
            }
        }
        headers
    }

    /// Loads an `ExternalMcpServer` of `project_id` for an `McpProxy` job, its sign-in secrets
    /// decrypted (Node's `prepareMcpProxyClaim`): the headers to send - `Authorization: Bearer`
    /// for `BearerToken`, the saved headers for `Headers` - or the OAuth client for
    /// `OAuthClientCredentials`, and the values to keep out of the job's output. `None` when
    /// there is no such server in the project; a disabled server is returned with
    /// `is_enabled: false`.
    pub async fn get_external_mcp_server(
        &self,
        id: Uuid,
        project_id: Uuid,
    ) -> Result<Option<ExternalMcpServerConfig>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "url", "authType", "bearerToken", "headers",
                   "transport", "isEnabled", "oauthTokenUrl", "oauthClientId",
                   "oauthClientSecret", "oauthScope", "oauthAudience"
            FROM "ExternalMcpServer"
            WHERE "_id" = $1
              AND "projectId" = $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let text = |name: &str| -> Result<Option<String>, PgRunbookStoreError> {
            Ok(row
                .try_get::<Option<String>, _>(name)?
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()))
        };
        let auth_type = text("authType")?.unwrap_or_default();
        let mut headers: HashMap<String, String> = HashMap::new();
        let mut secret_values = Vec::new();
        let mut oauth = None;
        match auth_type.as_str() {
            // "Bearer" is how rows written by the first Rust releases name it.
            "BearerToken" | "Bearer" => {
                if let Some(token) = self.decrypted_secret(row.try_get("bearerToken")?) {
                    headers.insert("Authorization".to_string(), format!("Bearer {token}"));
                    secret_values.push(token);
                }
            }
            "Headers" => {
                for (name, value) in self.decrypted_mcp_headers(row.try_get("headers")?) {
                    secret_values.push(value.clone());
                    headers.insert(name, value);
                }
            }
            "OAuthClientCredentials" => {
                let client_secret = self.decrypted_secret(row.try_get("oauthClientSecret")?);
                if let (Some(token_url), Some(client_id), Some(client_secret)) = (
                    text("oauthTokenUrl")?,
                    text("oauthClientId")?,
                    client_secret,
                ) {
                    let mut client = Map::new();
                    client.insert("tokenUrl".to_string(), Value::String(token_url));
                    client.insert("clientId".to_string(), Value::String(client_id));
                    client.insert(
                        "clientSecret".to_string(),
                        Value::String(client_secret.clone()),
                    );
                    if let Some(scope) = text("oauthScope")? {
                        client.insert("scope".to_string(), Value::String(scope));
                    }
                    if let Some(audience) = text("oauthAudience")? {
                        client.insert("audience".to_string(), Value::String(audience));
                    }
                    oauth = Some(Value::Object(client));
                    secret_values.push(client_secret);
                }
            }
            _ => {}
        }
        let transport = text("transport")?.unwrap_or_else(|| "http".to_string());

        Ok(Some(ExternalMcpServerConfig {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            endpoint: row.try_get("url")?,
            transport,
            headers,
            oauth,
            secret_values,
            is_enabled: row.try_get::<Option<bool>, _>("isEnabled")?.unwrap_or(true),
        }))
    }

    /// Resolves a `"TelemetryIngestionKey"` token to its owning `projectId`
    /// (checking enabled status, expiry, SHA-256 hash, raw key, and `ou_crypto`-encrypted
    /// `SaltedAES` `secretKey` columns using `encryption_secret`/`previous_encryption_secret`
    /// in constant time, `#14470` #1).
    pub async fn resolve_telemetry_ingest_project(
        &self,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        Ok(self
            .resolve_telemetry_ingest_key(token, now)
            .await?
            .map(|key| key.project_id))
    }

    /// The telemetry ingestion key `token` is, as an agent's registration presents it: its
    /// project, its type and the service it is pinned to (`TelemetryIngest`'s policy).
    pub async fn resolve_telemetry_ingest_key(
        &self,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PresentedIngestKey>, PgRunbookStoreError> {
        let token_hash = sha256_hex(token);
        let rows = sqlx::query(
            r#"
            SELECT "_id", "projectId", "secretKey", "secretKeyHash", "keyType", "pinnedServiceName",
                   "requestsPerMinuteLimit"
            FROM "TelemetryIngestionKey"
            WHERE "isEnabled" = true
              AND "deletedAt" IS NULL
              AND ("expiresAt" IS NULL OR "expiresAt" > $1)
              AND ("secretKeyHash" = $2 OR "secretKey" = $3)
            LIMIT 4
            "#,
        )
        .bind(now)
        .bind(&token_hash)
        .bind(token)
        .fetch_all(&self.pool)
        .await?;

        for row in rows {
            let project_id: Uuid = row.try_get("projectId")?;
            let secret_key: String = row.try_get("secretKey")?;
            let secret_key_hash: Option<String> = row.try_get("secretKeyHash")?;
            let hash_matches = secret_key_hash
                .as_deref()
                .is_some_and(|h| timing_safe_equal(&token_hash, h));
            let decrypted_matches = self
                .decrypt_secret_column(Some(secret_key.clone()))
                .is_some_and(|plain| timing_safe_equal(token, &plain));
            if hash_matches || timing_safe_equal(token, &secret_key) || decrypted_matches {
                return Ok(Some(PresentedIngestKey::of_row(project_id, &row)));
            }
        }

        // Encrypted-at-rest fallback: when `"secretKey"` holds a `SaltedAES` ciphertext
        // (`U2FsdGVkX1...`) without a populated `"secretKeyHash"`, decrypt with `ou_crypto`
        // (honoring `encryption_secret` + `previous_encryption_secret` rotation).
        if self.encryption_secret.is_some() {
            let enc_rows = sqlx::query(
                r#"
                SELECT "_id", "projectId", "secretKey", "keyType", "pinnedServiceName",
                       "requestsPerMinuteLimit"
                FROM "TelemetryIngestionKey"
                WHERE "isEnabled" = true
                  AND "deletedAt" IS NULL
                  AND ("expiresAt" IS NULL OR "expiresAt" > $1)
                  AND "secretKey" LIKE 'U2FsdGVkX1%'
                "#,
            )
            .bind(now)
            .fetch_all(&self.pool)
            .await?;

            for row in enc_rows {
                let project_id: Uuid = row.try_get("projectId")?;
                let secret_key: String = row.try_get("secretKey")?;
                if let Some(plain) = self.decrypt_secret_column(Some(secret_key)) {
                    if timing_safe_equal(token, &plain) {
                        return Ok(Some(PresentedIngestKey::of_row(project_id, &row)));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Authenticates a `ouca_<cloudAccountId>_<64-hex>` Cloud AI Agent key against
    /// `"CloudAccount"."aiAgentKeys"` (matching `CloudAiAgentKeyAuthentication.ts`, `#14470` #2).
    ///
    /// Promotes a matched non-expired `pending` key to `current` and sets
    /// `isOwnKeyRequired = true` on `"CloudAccount"."aiAgentKeys"`.
    pub async fn resolve_cloud_ai_agent_key(
        &self,
        presented_key: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<CloudAiAgentAuthResult>, PgRunbookStoreError> {
        let Some((cloud_account_id, _)) = parse_cloud_ai_agent_key(presented_key) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT ca."_id", ca."projectId", ca."provider", ca."accountId", ca."aiAgentKeys"
            FROM "CloudAccount" ca
            INNER JOIN "Project" p ON p."_id" = ca."projectId"
            WHERE ca."_id" = $1
              AND ca."deletedAt" IS NULL
              AND p."deletedAt" IS NULL
              AND p."isBlocked" = false
            LIMIT 1
            "#,
        )
        .bind(cloud_account_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let project_id: Uuid = row.try_get("projectId")?;
        let provider: String = row.try_get("provider")?;
        let account_id: String = row.try_get("accountId")?;
        let Some(mut keys_val) = row.try_get::<Option<Value>, _>("aiAgentKeys")? else {
            return Ok(None);
        };
        let Some(keys_obj) = keys_val.as_object_mut() else {
            return Ok(None);
        };

        let presented_hash = sha256_hex(presented_key.trim());

        // 1. Check `current.hash`.
        let matched_current = keys_obj
            .get("current")
            .and_then(Value::as_object)
            .and_then(|c| c.get("hash"))
            .and_then(Value::as_str)
            .is_some_and(|h| timing_safe_equal(&presented_hash, h));

        if matched_current {
            return Ok(Some(CloudAiAgentAuthResult {
                project_id,
                cloud_account_id,
                provider,
                account_id,
            }));
        }

        // 2. Check non-expired `pending` keys (within 24h of `madeAt`/`createdAt`).
        let cutoff = now - ChronoDuration::hours(CLOUD_AI_AGENT_PENDING_KEY_LIFETIME_HOURS);
        let matched_pending_idx =
            keys_obj
                .get("pending")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().position(|entry| {
                        let Some(obj) = entry.as_object() else {
                            return false;
                        };
                        let Some(h) = obj.get("hash").and_then(Value::as_str) else {
                            return false;
                        };
                        let not_expired = obj
                            .get("madeAt")
                            .or_else(|| obj.get("createdAt"))
                            .and_then(Value::as_str)
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|dt| dt.with_timezone(&Utc))
                            .is_none_or(|made_at| made_at >= cutoff);
                        not_expired && timing_safe_equal(&presented_hash, h)
                    })
                });

        let Some(idx) = matched_pending_idx else {
            return Ok(None);
        };

        // Promote matched pending key to `current` and enforce `isOwnKeyRequired = true`.
        if let Some(pending_arr) = keys_obj.get_mut("pending").and_then(Value::as_array_mut) {
            let mut promoted = pending_arr.remove(idx);
            if let Some(obj) = promoted.as_object_mut() {
                obj.entry("firstUsedAt".to_string())
                    .or_insert_with(|| Value::String(now.to_rfc3339()));
            }
            keys_obj.insert("current".to_string(), promoted);
            keys_obj.insert("isOwnKeyRequired".to_string(), Value::Bool(true));
            keys_obj.remove("revokedAt");
            sqlx::query(
                r#"
                UPDATE "CloudAccount"
                SET "aiAgentKeys" = $2,
                    "updatedAt" = NOW(),
                    "version" = "version" + 1
                WHERE "_id" = $1 AND "deletedAt" IS NULL
                "#,
            )
            .bind(cloud_account_id)
            .bind(&keys_val)
            .execute(&self.pool)
            .await?;
        }

        Ok(Some(CloudAiAgentAuthResult {
            project_id,
            cloud_account_id,
            provider,
            account_id,
        }))
    }

    /// Loads ephemeral `"RunbookSecret"` values for `project_id` and `names` at claim time.
    /// When `is_global_runner` is `true`, only secrets with `"isAvailableToGlobalRunners" = true`
    /// are returned.
    pub async fn load_project_secrets(
        &self,
        project_id: Uuid,
        names: &[String],
        is_global_runner: bool,
    ) -> Result<HashMap<String, String>, PgRunbookStoreError> {
        if names.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            r#"
            SELECT "name", "secretValue"
            FROM "RunbookSecret"
            WHERE "projectId" = $1
              AND "name" = ANY($2)
              AND "deletedAt" IS NULL
              AND ($3 = false OR "isAvailableToGlobalRunners" = true)
            "#,
        )
        .bind(project_id)
        .bind(names)
        .bind(is_global_runner)
        .fetch_all(&self.pool)
        .await?;

        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let name: String = row.try_get("name")?;
            let val: Option<String> = row.try_get("secretValue")?;
            if let Some(secret) = self.decrypt_secret_column(val) {
                out.insert(name, secret);
            }
        }
        Ok(out)
    }

    /// Reads the `runbookId` of `execution_id` when it belongs to `project_id`.
    pub async fn get_execution_runbook_id(
        &self,
        execution_id: Uuid,
        project_id: Uuid,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "runbookId"
            FROM "RunbookExecution"
            WHERE "_id" = $1
              AND "projectId" = $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(execution_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(match row {
            Some(r) => r.try_get::<Option<Uuid>, _>("runbookId")?,
            None => None,
        })
    }

    /// Inserts or updates a `"RunbookVariable"` row and replaces its `"RunbookVariableRunner"`
    /// assignments inside a single transaction. Encrypts `"secretValue"` when `encryption_secret`
    /// is configured.
    pub async fn upsert_runbook_variable(
        &self,
        var: &RunbookVariableRecord,
    ) -> Result<(), PgRunbookStoreError> {
        let stored_value = if var.is_secret {
            None
        } else {
            var.value.clone()
        };
        let stored_secret = if var.is_secret {
            var.secret_value
                .as_deref()
                .map(|v| self.encrypt_secret_column(v))
        } else {
            None
        };

        let mut tx = self.pool.begin().await?;
        sqlx::query(
            r#"
            INSERT INTO "RunbookVariable" (
                "_id", "createdAt", "updatedAt", "version",
                "projectId", "runbookId", "name", "isSecret",
                "value", "secretValue", "isAvailableToGlobalRunners"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "RunbookVariable"."version" + 1,
                "runbookId" = EXCLUDED."runbookId",
                "name" = EXCLUDED."name",
                "isSecret" = EXCLUDED."isSecret",
                "value" = EXCLUDED."value",
                "secretValue" = EXCLUDED."secretValue",
                "isAvailableToGlobalRunners" = EXCLUDED."isAvailableToGlobalRunners",
                "deletedAt" = NULL
            "#,
        )
        .bind(var.id)
        .bind(var.project_id)
        .bind(var.runbook_id)
        .bind(&var.name)
        .bind(var.is_secret)
        .bind(stored_value)
        .bind(stored_secret)
        .bind(var.is_available_to_global_runners)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            DELETE FROM "RunbookVariableRunner"
            WHERE "runbookVariableId" = $1
            "#,
        )
        .bind(var.id)
        .execute(&mut *tx)
        .await?;

        for runner_id in &var.runner_ids {
            sqlx::query(
                r#"
                INSERT INTO "RunbookVariableRunner" ("runbookVariableId", "runnerId")
                VALUES ($1, $2)
                ON CONFLICT DO NOTHING
                "#,
            )
            .bind(var.id)
            .bind(runner_id)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Loads referenced `"RunbookVariable"` rows (plus their `"RunbookVariableRunner"` ACLs),
    /// falling back to project-global `"WorkflowVariable"` rows for missing globals as Node's
    /// `RunbookVariableResolver` does, decrypting secret columns with key-rotation support.
    pub async fn load_runbook_variables(
        &self,
        project_id: Uuid,
        runbook_id: Option<Uuid>,
        references: &[RunbookVariableReference],
    ) -> Result<Vec<RunbookVariableRecord>, PgRunbookStoreError> {
        if references.is_empty() {
            return Ok(Vec::new());
        }

        let mut global_names: Vec<String> = Vec::new();
        let mut local_names: Vec<String> = Vec::new();
        for reference in references {
            match reference.scope {
                RunbookVariableScope::Global => {
                    if !global_names.contains(&reference.name) {
                        global_names.push(reference.name.clone());
                    }
                }
                RunbookVariableScope::Local => {
                    if runbook_id.is_some() && !local_names.contains(&reference.name) {
                        local_names.push(reference.name.clone());
                    }
                }
            }
        }

        let mut records: Vec<RunbookVariableRecord> = Vec::new();
        let mut found_globals: HashSet<String> = HashSet::new();

        if !global_names.is_empty() {
            let rows = sqlx::query(
                r#"
                SELECT "_id", "projectId", "runbookId", "name", "isSecret",
                       "value", "secretValue", "isAvailableToGlobalRunners"
                FROM "RunbookVariable"
                WHERE "projectId" = $1
                  AND "runbookId" IS NULL
                  AND "name" = ANY($2)
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(project_id)
            .bind(&global_names)
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let name: String = row.try_get("name")?;
                let is_secret: bool = row.try_get("isSecret")?;
                let value: Option<String> = row.try_get("value")?;
                let raw_secret: Option<String> = row.try_get("secretValue")?;
                let secret_value = if is_secret {
                    self.decrypt_secret_column(raw_secret)
                } else {
                    None
                };
                let is_available_to_global_runners: bool =
                    row.try_get("isAvailableToGlobalRunners")?;
                found_globals.insert(name.clone());
                records.push(RunbookVariableRecord {
                    id,
                    project_id,
                    runbook_id: None,
                    name,
                    is_secret,
                    value,
                    secret_value,
                    is_available_to_global_runners,
                    allow_all_project_runners: false,
                    runner_ids: Vec::new(),
                });
            }
        }

        if let Some(rid) = runbook_id {
            if !local_names.is_empty() {
                let rows = sqlx::query(
                    r#"
                    SELECT "_id", "projectId", "runbookId", "name", "isSecret",
                           "value", "secretValue", "isAvailableToGlobalRunners"
                    FROM "RunbookVariable"
                    WHERE "projectId" = $1
                      AND "runbookId" = $2
                      AND "name" = ANY($3)
                      AND "deletedAt" IS NULL
                    "#,
                )
                .bind(project_id)
                .bind(rid)
                .bind(&local_names)
                .fetch_all(&self.pool)
                .await?;

                for row in rows {
                    let id: Uuid = row.try_get("_id")?;
                    let name: String = row.try_get("name")?;
                    let is_secret: bool = row.try_get("isSecret")?;
                    let value: Option<String> = row.try_get("value")?;
                    let raw_secret: Option<String> = row.try_get("secretValue")?;
                    let secret_value = if is_secret {
                        self.decrypt_secret_column(raw_secret)
                    } else {
                        None
                    };
                    let is_available_to_global_runners: bool =
                        row.try_get("isAvailableToGlobalRunners")?;
                    records.push(RunbookVariableRecord {
                        id,
                        project_id,
                        runbook_id: Some(rid),
                        name,
                        is_secret,
                        value,
                        secret_value,
                        is_available_to_global_runners,
                        allow_all_project_runners: false,
                        runner_ids: Vec::new(),
                    });
                }
            }
        }

        if !records.is_empty() {
            let var_ids: Vec<Uuid> = records.iter().map(|r| r.id).collect();
            let join_rows = sqlx::query(
                r#"
                SELECT "runbookVariableId", "runnerId"
                FROM "RunbookVariableRunner"
                WHERE "runbookVariableId" = ANY($1)
                "#,
            )
            .bind(&var_ids)
            .fetch_all(&self.pool)
            .await?;

            let mut runner_map: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
            for row in join_rows {
                let var_id: Uuid = row.try_get("runbookVariableId")?;
                let runner_id: Uuid = row.try_get("runnerId")?;
                runner_map.entry(var_id).or_default().push(runner_id);
            }
            for rec in &mut records {
                if let Some(ids) = runner_map.remove(&rec.id) {
                    rec.runner_ids = ids;
                }
            }
        }

        // Fallback for missing global names to shared project-level `"WorkflowVariable"` rows,
        // matching Node's `RunbookVariableResolver.resolve` (non-secret or OAuth/secret globals).
        let missing_globals: Vec<String> = global_names
            .iter()
            .filter(|name| !found_globals.contains(name.as_str()))
            .cloned()
            .collect();
        if !missing_globals.is_empty() {
            if let Ok(wf_rows) = sqlx::query(
                r#"
                SELECT "_id", "name", "isSecret", "content", "variableType", "oauthAccessToken"
                FROM "WorkflowVariable"
                WHERE "projectId" = $1
                  AND "workflowId" IS NULL
                  AND "name" = ANY($2)
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(project_id)
            .bind(&missing_globals)
            .fetch_all(&self.pool)
            .await
            {
                for row in wf_rows {
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let Ok(name) = row.try_get::<String, _>("name") else {
                        continue;
                    };
                    let variable_type = row
                        .try_get::<Option<String>, _>("variableType")
                        .ok()
                        .flatten();
                    let is_oauth2 = variable_type
                        .as_deref()
                        .is_some_and(|t| t.trim().eq_ignore_ascii_case("oauth2"));
                    let is_secret =
                        row.try_get::<bool, _>("isSecret").unwrap_or(false) || is_oauth2;
                    let (value, secret_value) = if is_oauth2 {
                        let raw_oauth_token = row
                            .try_get::<Option<String>, _>("oauthAccessToken")
                            .ok()
                            .flatten();
                        let decrypted = self.decrypt_secret_column(raw_oauth_token);
                        (None, decrypted)
                    } else {
                        let raw_content =
                            row.try_get::<Option<String>, _>("content").ok().flatten();
                        let resolved = if is_secret {
                            self.decrypt_secret_column(raw_content)
                        } else {
                            raw_content
                        };
                        (
                            (!is_secret).then(|| resolved.clone()).flatten(),
                            is_secret.then_some(resolved).flatten(),
                        )
                    };
                    records.push(RunbookVariableRecord {
                        id,
                        project_id,
                        runbook_id: None,
                        name,
                        is_secret,
                        value,
                        secret_value,
                        // WorkflowVariable secrets are never available to shared Global Runners,
                        // but are shared across the owning project's own Project Runners (`A5-T6-05`).
                        is_available_to_global_runners: false,
                        allow_all_project_runners: true,
                        runner_ids: Vec::new(),
                    });
                }
            }
        }

        Ok(records)
    }

    /// Reloads the decrypted secret values that were exposed to `job` from PostgreSQL
    /// so `POST /runner-ingest/jobs/:jobId/result` scrubs secrets reliably across replicas
    /// and restarts (`RunnerJobService.getSecretValuesGivenToJob`, `A4-T6-08`).
    pub async fn load_secret_values_for_job(
        &self,
        job: &RunnerJob,
    ) -> Result<Vec<String>, PgRunbookStoreError> {
        if job.origin.is_ai_origin() {
            return Ok(Vec::new());
        }

        if job.step_type == RunbookStepType::McpProxy {
            let mut secrets: Vec<String> = Vec::new();
            if let Some(env_map) = job
                .payload
                .get("stdio")
                .and_then(Value::as_object)
                .and_then(|s| s.get("env"))
                .and_then(Value::as_object)
            {
                for env_val in env_map.values() {
                    if let Some(s) = env_val.as_str() {
                        if s.len() >= 4 {
                            secrets.push(s.to_owned());
                        }
                    }
                }
            }

            let server_id = job.external_mcp_server_id.or_else(|| {
                job.payload
                    .get("serverId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())
            });
            let Some(server_id) = server_id else {
                return Ok(secrets);
            };

            let row = sqlx::query(
                r#"
                SELECT "bearerToken", "headers", "oauthClientSecret"
                FROM "ExternalMcpServer"
                WHERE "_id" = $1
                  AND "projectId" = $2
                  AND "deletedAt" IS NULL
                LIMIT 1
                "#,
            )
            .bind(server_id)
            .bind(job.project_id)
            .fetch_optional(&self.pool)
            .await?;

            let Some(row) = row else {
                return Ok(secrets);
            };

            if let Some(token) = self.decrypted_secret(row.try_get("bearerToken")?) {
                secrets.push(token);
            }
            if let Some(oauth_secret) = self.decrypted_secret(row.try_get("oauthClientSecret")?) {
                secrets.push(oauth_secret);
            }
            for (_name, value) in self.decrypted_mcp_headers(row.try_get("headers")?) {
                secrets.push(value.clone());
                let trimmed = value.trim();
                let lower = trimmed.to_ascii_lowercase();
                if let Some(rest) = lower.strip_prefix("bearer ") {
                    let inner = trimmed[trimmed.len() - rest.len()..].trim();
                    if inner.len() >= 4 {
                        secrets.push(inner.to_owned());
                    }
                } else if let Some(rest) = lower.strip_prefix("basic ") {
                    let inner = trimmed[trimmed.len() - rest.len()..].trim();
                    if inner.len() >= 4 {
                        secrets.push(inner.to_owned());
                    }
                }
            }
            return Ok(secrets);
        }

        let mut references = crate::variables::get_runbook_job_variable_references(job);
        for raw_name in &job.secret_variable_names {
            let trimmed = raw_name.trim();
            if trimmed.is_empty() {
                continue;
            }
            for scope in [RunbookVariableScope::Global, RunbookVariableScope::Local] {
                let candidate = RunbookVariableReference {
                    scope,
                    name: trimmed.to_owned(),
                };
                if !references.contains(&candidate) {
                    references.push(candidate);
                }
            }
        }
        if references.is_empty() {
            return Ok(Vec::new());
        }

        let mut runbook_id: Option<Uuid> = None;
        let needs_local = references
            .iter()
            .any(|r| r.scope == RunbookVariableScope::Local);
        if needs_local {
            if let Some(exec_id) = job.runbook_execution_id {
                let exec_row = sqlx::query(
                    r#"
                    SELECT "projectId", "runbookId"
                    FROM "RunbookExecution"
                    WHERE "_id" = $1 AND "deletedAt" IS NULL
                    LIMIT 1
                    "#,
                )
                .bind(exec_id)
                .fetch_optional(&self.pool)
                .await?;
                if let Some(row) = exec_row {
                    let exec_project_id: Uuid = row.try_get("projectId")?;
                    if exec_project_id == job.project_id {
                        runbook_id = row.try_get("runbookId")?;
                    }
                }
            }
        }

        let records = self
            .load_runbook_variables(job.project_id, runbook_id, &references)
            .await?;
        let secrets = records
            .into_iter()
            .filter(|rec| rec.is_secret)
            .filter_map(|rec| rec.secret_value)
            .filter(|val| !val.is_empty())
            .collect();
        Ok(secrets)
    }
}
