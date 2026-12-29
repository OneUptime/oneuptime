use super::*;
use crate::cloud_connections::cloud_settings::{changed_connection, new_connection, CloudSettings};
use crate::cloud_reads::first_look::first_look;
use ou_db_pg::DbError;

/// Live `CloudConnectionClient` backed by `reqwest` + `ou_jobs::PgJobQueue`.
#[derive(Debug)]
pub struct LiveCloudConnectionClient {
    pub(super) pool: PgPool,
    pub(super) clouds: Option<Clouds>,
    pub(super) encryption_secret: Option<String>,
    pub(super) previous_encryption_secret: Option<String>,
}

impl LiveCloudConnectionClient {
    /// Creates a production `LiveCloudConnectionClient`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            clouds: None,
            encryption_secret: None,
            previous_encryption_secret: None,
        }
    }

    /// The server's own [`Clouds`]: a test of a connection asks through them, so it signs in to an
    /// AWS role with the server's AWS credentials, and what it finds of a saved connection's role
    /// holds for every read (`#10424`).
    #[must_use]
    pub fn with_clouds(mut self, clouds: Clouds) -> Self {
        self.clouds = Some(clouds);
        self
    }

    /// Supplies encryption secrets for decrypting stored `CloudConnection.secrets`.
    #[must_use]
    pub fn with_encryption_secrets(
        mut self,
        primary: impl Into<String>,
        previous: Option<String>,
    ) -> Self {
        self.encryption_secret = Some(primary.into());
        self.previous_encryption_secret = previous;
        self
    }

    pub(super) async fn load_saved_cloud(
        &self,
        connection_id: Uuid,
        project_id: Option<Uuid>,
        primary_secret: Option<&str>,
        previous_secret: Option<&str>,
    ) -> Result<Option<(String, Map<String, Value>, Map<String, Value>)>, DomainError> {
        let row = if let Some(pid) = project_id {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "CloudConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "CloudConnection"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .fetch_optional(&self.pool)
            .await
        }
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read saved cloud connection: {e}"))
        })?;

        let Some(row) = row else {
            return Ok(None);
        };
        let provider: String = row.try_get("provider").unwrap_or_default();
        let cfg_val: Option<Value> = row.try_get("config").unwrap_or(None);
        let secrets_raw: Option<String> = row.try_get("secrets_text").unwrap_or(None);
        let cfg = parse_optional_object(cfg_val.as_ref());
        let secrets = match secrets_raw.as_deref() {
            Some(raw) => decrypt_secrets_text(raw, primary_secret, previous_secret)?,
            None => Map::new(),
        };
        Ok(Some((provider, cfg, secrets)))
    }
}

/// Decodes a PEM-encoded RSA private key (PKCS#8 or PKCS#1) into an `RsaKeyPair`.
pub fn parse_rsa_private_key_pem(pem: &str) -> Result<RsaKeyPair, String> {
    let normalized = pem.replace("\\n", "\n");
    let mut is_pkcs1 = false;
    let mut is_pkcs8 = false;
    let mut b64 = String::new();
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.contains("BEGIN RSA PRIVATE KEY") {
            is_pkcs1 = true;
            continue;
        }
        if trimmed.contains("BEGIN PRIVATE KEY") {
            is_pkcs8 = true;
            continue;
        }
        if trimmed.starts_with("-----END ") || trimmed.is_empty() {
            continue;
        }
        b64.push_str(trimmed);
    }
    if b64.is_empty() || (!is_pkcs1 && !is_pkcs8) {
        return Err("Service account private_key is not a valid PEM RSA private key.".to_string());
    }
    let der = BASE64_STD
        .decode(b64.as_bytes())
        .map_err(|_| "Service account private_key contains invalid base64.".to_string())?;
    if is_pkcs8 {
        RsaKeyPair::from_pkcs8(&der)
            .or_else(|_| RsaKeyPair::from_der(&der))
            .map_err(|_| {
                "Service account private_key could not be loaded as PKCS#8 RSA key.".to_string()
            })
    } else {
        RsaKeyPair::from_der(&der)
            .or_else(|_| RsaKeyPair::from_pkcs8(&der))
            .map_err(|_| {
                "Service account private_key could not be loaded as PKCS#1 RSA key.".to_string()
            })
    }
}

/// Signs an OAuth2 JWT assertion (`RS256`) for a Google Cloud service account.
pub fn sign_gcp_service_account_jwt(
    client_email: &str,
    private_key_pem: &str,
    token_uri: &str,
    scope: &str,
    now_secs: i64,
) -> Result<String, String> {
    let key_pair = parse_rsa_private_key_pem(private_key_pem)?;
    let header_json = json!({ "alg": "RS256", "typ": "JWT" }).to_string();
    let claims_json = json!({
        "iss": client_email,
        "sub": client_email,
        "scope": scope,
        "aud": token_uri,
        "iat": now_secs - 60,
        "exp": now_secs + 3540,
    })
    .to_string();
    let signing_input = format!(
        "{}.{}",
        BASE64_URL.encode(header_json.as_bytes()),
        BASE64_URL.encode(claims_json.as_bytes())
    );
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    let rng = SystemRandom::new();
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
        .map_err(|_| "Failed to sign Google Cloud OAuth2 JWT assertion.".to_string())?;
    Ok(format!("{signing_input}.{}", BASE64_URL.encode(&sig)))
}

pub(super) fn cloud_fail(
    provider: &str,
    failure_kind: &str,
    message: impl Into<String>,
    duration_ms: u64,
) -> Value {
    json!({
        "provider": provider,
        "status": "fail",
        "failureKind": failure_kind,
        "message": message.into(),
        "accounts": [],
        "resourceCount": 0,
        "resourceTypes": [],
        "regions": [],
        "isSample": true,
        "durationMs": duration_ms,
    })
}

/// What a test of a connection answers (`testConnection`): what its first read will find, or
/// why it can read nothing.
pub(super) async fn test_cloud_connection(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    is_saved: bool,
    started: Instant,
) -> Value {
    let provider = settings.provider.as_str();
    let found = match first_look(clouds, settings, is_saved, Utc::now()).await {
        Ok(found) => found,
        Err(error) => {
            let kind = error.kind.as_str();
            return cloud_fail(provider, kind, error.message, elapsed_ms(started));
        }
    };
    let counts = |values: Vec<(String, i64)>, name: &str| -> Vec<Value> {
        values
            .into_iter()
            .map(|(value, count)| json!({ name: value, "count": count }))
            .collect()
    };
    let resource_count = found.resource_count();
    json!({
        "provider": provider,
        "status": if resource_count > 0 { "pass" } else { "warn" },
        "message": found.message,
        "accounts": found.accounts,
        "accountIds": found.account_ids,
        "resourceCount": resource_count,
        "resourceTypes": counts(found.resource_types(), "type"),
        "regions": counts(found.regions(), "region"),
        "isSample": found.is_sample,
        "durationMs": elapsed_ms(started),
    })
}

#[async_trait]
impl CloudConnectionClient for LiveCloudConnectionClient {
    async fn test_connection(
        &self,
        ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Value, DomainError> {
        let started = Instant::now();
        let primary_secret = ctx
            .encryption_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.encryption_secret.as_deref());
        let previous_secret = ctx
            .previous_encryption_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.previous_encryption_secret.as_deref());
        let project_id_str = ctx
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let scoped_project_id = project_id_str.and_then(|s| Uuid::parse_str(s).ok());

        // What a save would store of the form is what is tested.
        let form = (payload.get("config"), payload.get("secrets"));
        let (saved_connection_id, raw_provider, read) = if let Some(cid_raw) =
            payload.get("connectionId").and_then(Value::as_str)
        {
            let cid = Uuid::parse_str(cid_raw.trim())
                .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
            let Some((stored_provider, stored_cfg, stored_secrets)) = self
                .load_saved_cloud(cid, scoped_project_id, primary_secret, previous_secret)
                .await?
            else {
                return Err(DomainError::NotFound(
                    "Cloud connection not found.".to_string(),
                ));
            };
            // Lock provider to the saved connection's provider whenever connectionId is
            // given (#16547): never let caller-supplied JSON override stored_provider.
            let read = changed_connection(&stored_provider, (&stored_cfg, &stored_secrets), form);
            (Some(cid), stored_provider, read)
        } else {
            let provider = payload.get("provider").and_then(Value::as_str);
            let provider = provider.unwrap_or("").to_string();
            let read = new_connection(&provider, form.0, form.1);
            (None, provider, read)
        };
        let CloudSettings {
            provider,
            config,
            secrets,
            ..
        } = match read {
            Ok(settings) => settings,
            // What the form can still fix is the test's answer.
            Err(DbError::BadData(message)) => {
                let provider = normalize_cloud_provider(&raw_provider).unwrap_or(&raw_provider);
                return Ok(cloud_fail(provider, "settings", message, 0));
            }
            Err(error) => return Err(error.into()),
        };

        let own = match &self.clouds {
            Some(clouds) => Ok(clouds.clone()),
            // The server gives this client the clouds of its own: it is a test that has none.
            None => {
                let env = EnvSource::from_process_env().unwrap_or_else(|_| EnvSource::new());
                Clouds::new(Arc::new(env), None)
            }
        };
        let clouds = match own {
            Ok(clouds) => clouds,
            Err(error) => {
                let message = format!("The cloud could not be asked: {error}");
                return Ok(cloud_fail(
                    provider,
                    "unavailable",
                    message,
                    elapsed_ms(started),
                ));
            }
        };
        let settings = ConnectionSettings {
            project_id: scoped_project_id.unwrap_or_else(Uuid::nil),
            connection_id: saved_connection_id.unwrap_or_else(Uuid::nil),
            provider: provider.to_string(),
            config,
            secrets,
        };
        let is_saved = saved_connection_id.is_some();
        Ok(test_cloud_connection(&clouds, &settings, is_saved, started).await)
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(connection_id.trim())
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
        let enabled: Option<bool> = sqlx::query_scalar(
            r#"SELECT "isEnabled"
               FROM "CloudConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read cloud connection: {e}"))
        })?;

        match enabled {
            None => {
                return Err(DomainError::NotFound(
                    "Cloud connection not found.".to_string(),
                ));
            }
            Some(false) => {
                return Err(DomainError::BadData(
                    CONNECTION_DISABLED_MESSAGE.to_string(),
                ));
            }
            Some(true) => {}
        }

        let queue = PgJobQueue::new(self.pool.clone());
        let job = connection_read_job(
            CLOUD_CONNECTION_READ_QUEUE,
            "cloudConnectionId",
            connection_id,
            project_id,
        );
        let job_id = queue.enqueue(&job).await.map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not queue cloud connection read: {e}"))
        })?;
        Ok(json!({
            "queued": true,
            "connectionId": connection_id,
            "jobId": job_id,
        }))
    }

    async fn run_ai_access_test(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Vec<Value>, DomainError> {
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let rid = Uuid::parse_str(resource_id.trim())
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;

        let project_blocked: Option<bool> = sqlx::query_scalar(
            r#"SELECT COALESCE("isBlocked", false)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not verify project status: {e}"))
        })?;

        match project_blocked {
            None => return Err(DomainError::NotFound("Project not found.".to_string())),
            Some(true) => {
                return Ok(vec![json!({
                    "name": "project-status",
                    "status": "fail",
                    "reachable": false,
                    "message": "Project is currently blocked.",
                })]);
            }
            Some(false) => {}
        }

        let alive_cutoff = Utc::now() - chrono::Duration::minutes(5);
        let normalized_type = resource_type
            .trim()
            .to_ascii_lowercase()
            .replace(['-', '_'], "");

        if normalized_type == "kubernetescluster" || normalized_type == "kubernetes" {
            let row = sqlx::query(
                r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt", "posture"
                   FROM "KubernetesAiAgent"
                   WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
                   ORDER BY "lastAliveAt" DESC NULLS LAST
                   LIMIT 1"#,
            )
            .bind(pid)
            .bind(rid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("Failed to check Kubernetes AI agent: {e}"))
            })?;

            let Some(row) = row else {
                let msg = "No Kubernetes AI Agent is registered for this cluster.";
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessLastError" = $3, "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .bind(pid)
                .bind(msg)
                .execute(&self.pool)
                .await;
                return Ok(vec![json!({
                    "name": "agent-connection",
                    "status": "fail",
                    "reachable": false,
                    "agentId": Value::Null,
                    "agentVersion": Value::Null,
                    "message": msg,
                })]);
            };

            let agent_id: Uuid = row
                .try_get("_id")
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            let agent_version: Option<String> = row.try_get("agentVersion").unwrap_or(None);
            let conn_status: String = row.try_get("connectionStatus").unwrap_or_default();
            let last_alive: Option<chrono::DateTime<Utc>> =
                row.try_get("lastAliveAt").unwrap_or(None);
            let posture: Option<Value> = row.try_get("posture").unwrap_or(None);
            let online =
                conn_status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
            let message = if online {
                "Kubernetes AI Agent is connected and reachable.".to_string()
            } else {
                "Kubernetes AI Agent is registered but currently offline.".to_string()
            };
            if online {
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessLastVerifiedAt" = now(),
                           "aiAccessLastError" = NULL,
                           "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .bind(pid)
                .execute(&self.pool)
                .await;
            } else {
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessLastError" = $3, "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .bind(pid)
                .bind(&message)
                .execute(&self.pool)
                .await;
            }

            return Ok(vec![json!({
                "name": "agent-connection",
                "status": if online { "pass" } else { "fail" },
                "reachable": online,
                "agentId": agent_id.to_string(),
                "agentVersion": agent_version,
                "posture": posture,
                "lastAliveAt": last_alive.map(|t| t.to_rfc3339()),
                "message": message,
            })]);
        }

        let row = sqlx::query(
            r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt", "posture", "resourceType"
               FROM "ResourceAiAgent"
               WHERE "projectId" = $1
                 AND "resourceId" = $2
                 AND ($3 = '' OR LOWER(REPLACE(REPLACE("resourceType", '-', ''), '_', '')) = $3)
                 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(rid)
        .bind(&normalized_type)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Failed to check Resource AI agent: {e}"))
        })?;

        let Some(row) = row else {
            let msg =
                format!("No Resource AI Agent is registered for {resource_type} {resource_id}.");
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAccessLastError" = $3, "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .bind(&msg)
            .execute(&self.pool)
            .await;
            return Ok(vec![json!({
                "name": "agent-connection",
                "status": "fail",
                "reachable": false,
                "agentId": Value::Null,
                "agentVersion": Value::Null,
                "message": msg,
            })]);
        };

        let agent_id: Uuid = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let agent_version: Option<String> = row.try_get("agentVersion").unwrap_or(None);
        let conn_status: String = row.try_get("connectionStatus").unwrap_or_default();
        let last_alive: Option<chrono::DateTime<Utc>> = row.try_get("lastAliveAt").unwrap_or(None);
        let posture: Option<Value> = row.try_get("posture").unwrap_or(None);
        let online = conn_status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
        let message = if online {
            format!("Resource AI Agent for {resource_type} is connected and reachable.")
        } else {
            format!("Resource AI Agent for {resource_type} is registered but currently offline.")
        };
        if online {
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAccessLastVerifiedAt" = now(),
                       "aiAccessLastError" = NULL,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .execute(&self.pool)
            .await;
        } else {
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAccessLastError" = $3, "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .bind(&message)
            .execute(&self.pool)
            .await;
        }

        Ok(vec![json!({
            "name": "agent-connection",
            "status": if online { "pass" } else { "fail" },
            "reachable": online,
            "agentId": agent_id.to_string(),
            "agentVersion": agent_version,
            "posture": posture,
            "lastAliveAt": last_alive.map(|t| t.to_rfc3339()),
            "message": message,
        })])
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::cloud_connections::cloud_settings::tests::fresh_private_key;
    use sqlx::postgres::PgPoolOptions;

    #[test]
    fn a_private_key_is_read_from_its_pem() -> Result<(), Box<dyn std::error::Error>> {
        for pem in [
            "not-a-pem",
            "-----BEGIN PRIVATE KEY-----\n***bad***\n-----END PRIVATE KEY-----",
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----",
            "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----",
        ] {
            assert!(parse_rsa_private_key_pem(pem).is_err(), "{pem}");
        }
        assert!(parse_rsa_private_key_pem(&fresh_private_key()?).is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn what_a_client_cannot_read_is_an_error() -> Result<(), Box<dyn std::error::Error>> {
        let closed = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let client = LiveCloudConnectionClient::new(closed)
            .with_encryption_secrets("sec", Some("prev".to_string()));
        assert!(client
            .load_saved_cloud(Uuid::new_v4(), None, None, None)
            .await
            .is_err());
        let ctx = ConnectionTestContext::default();
        for connection_id in ["bad", &Uuid::new_v4().to_string()] {
            let payload = json!({ "connectionId": connection_id });
            assert!(client.test_connection(&ctx, &payload).await.is_err());
        }
        assert_eq!(
            client
                .test_connection(&ctx, &json!({"provider": "invalid"}))
                .await?["failureKind"],
            "settings"
        );
        let pid_str = Uuid::new_v4().to_string();
        let rid_str = Uuid::new_v4().to_string();
        assert!(client.read_now("bad", &rid_str).await.is_err());
        assert!(client.read_now(&pid_str, "bad").await.is_err());
        assert!(client.read_now(&pid_str, &rid_str).await.is_err());
        assert!(client
            .run_ai_access_test("bad", "aws", &rid_str)
            .await
            .is_err());
        assert!(client
            .run_ai_access_test(&pid_str, "aws", "bad")
            .await
            .is_err());
        assert!(client
            .run_ai_access_test(&pid_str, "aws", &rid_str)
            .await
            .is_err());
        Ok(())
    }
}
