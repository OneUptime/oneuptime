use super::device_management_words::Tested;
use super::*;
use crate::device_management::api::{Api, Budget, Stop};
use crate::device_management::device::Provider;
use crate::device_management::transport::Transport;
use crate::device_management::{esper, intune, settings, soti, workspace_one};
use std::sync::Arc;
use std::time::Duration;

/// Budget for one `POST /api/device-management-connection/test` probe: a handful of read-only
/// calls and short backoff so a rate-limited test reports promptly.
const TEST_BUDGET: Budget = Budget {
    max_requests: 8,
    max_duration: Duration::from_secs(60),
    longest_pause: Duration::from_secs(2),
};

struct DeviceManagementInputs {
    raw_provider: String,
    cfg: Map<String, Value>,
    sec: Map<String, Value>,
}

async fn resolve_device_management_inputs(
    pool: Option<&PgPool>,
    project_id: &str,
    payload: &Value,
    encryption_secret: Option<&str>,
    previous_encryption_secret: Option<&str>,
) -> Result<Result<DeviceManagementInputs, Value>, DomainError> {
    let incoming_cfg = parse_optional_object(payload.get("config"));
    let incoming_sec = parse_optional_object(payload.get("secrets"));

    let Some(cid_raw) = payload.get("connectionId").and_then(Value::as_str) else {
        let raw_provider = payload
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        return Ok(Ok(DeviceManagementInputs {
            raw_provider,
            cfg: incoming_cfg,
            sec: incoming_sec,
        }));
    };

    let cid = Uuid::parse_str(cid_raw.trim())
        .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
    let pid = Uuid::parse_str(project_id.trim())
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let Some(pg) = pool else {
        return Err(DomainError::NotFound(
            "Device management connection not found.".to_string(),
        ));
    };
    let row = sqlx::query(
        r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
           FROM "DeviceManagementConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_optional(pg)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!(
            "Could not read saved device management connection: {e}"
        ))
    })?;
    let Some(row) = row else {
        return Err(DomainError::NotFound(
            "Device management connection not found.".to_string(),
        ));
    };
    let stored_provider: String = row.try_get("provider").unwrap_or_default();
    let stored_cfg = parse_optional_object(
        row.try_get::<Option<Value>, _>("config")
            .unwrap_or(None)
            .as_ref(),
    );
    let stored_sec_raw: Option<String> = row.try_get("secrets_text").unwrap_or(None);
    let stored_sec = match stored_sec_raw.as_deref() {
        Some(raw) => decrypt_secrets_text(raw, encryption_secret, previous_encryption_secret)?,
        None => Map::new(),
    };
    // Lock provider to the saved connection's provider whenever connectionId is given
    // (#16547): never let caller-supplied JSON override stored_provider.
    let raw_provider = stored_provider.clone();
    let stored_tenant_raw = str_field(&stored_cfg, "tenant");
    let incoming_tenant_raw = str_field(&incoming_cfg, "tenant");
    if !incoming_tenant_raw.is_empty() && !stored_tenant_raw.is_empty() {
        let effective_provider =
            normalize_device_management_provider(&stored_provider).unwrap_or("esper");
        let stored_norm =
            settings::tenant_of(effective_provider, Some(&Value::Object(stored_cfg.clone())));
        let incoming_norm = settings::tenant_of(
            effective_provider,
            Some(&Value::Object(incoming_cfg.clone())),
        );
        let matches_stored = if !stored_norm.is_empty() && !incoming_norm.is_empty() {
            stored_norm.eq_ignore_ascii_case(&incoming_norm)
        } else {
            stored_tenant_raw.eq_ignore_ascii_case(incoming_tenant_raw)
        };
        if !matches_stored {
            return Ok(Err(json!({
                "provider": effective_provider,
                "status": "fail",
                "failureKind": "settings",
                "message": "A saved connection is tested with its own tenant. Create a new connection for another tenant.",
                "tenant": if stored_norm.is_empty() { stored_tenant_raw } else { stored_norm.as_str() },
                "durationMs": 0,
            })));
        }
    }
    Ok(Ok(DeviceManagementInputs {
        raw_provider,
        cfg: merge_settings_map(&stored_cfg, &incoming_cfg),
        sec: merge_secrets_map(&stored_sec, &incoming_sec),
    }))
}

/// `tested` names the tenant as a person knows it, `tenant` as the connection holds it.
fn pass_result(
    tested: &Tested,
    tenant: &str,
    device_count: Option<u64>,
    role: Option<String>,
    started: Instant,
) -> Value {
    let provider = tested.provider;
    let title = &tested.tenant;
    let devices_word = |n: u64| if n == 1 { "device" } else { "devices" };
    let message = match (provider, device_count) {
        (Provider::Esper, Some(n)) => format!(
            "Connected to the Esper tenant {title}: {n} {} to import, Android and Apple.",
            devices_word(n)
        ),
        (Provider::Esper, None) => format!("Connected to the Esper tenant {title}."),
        (Provider::Intune, Some(n)) => format!(
            "Connected to the Intune tenant {title}: {n} {} to import.",
            devices_word(n)
        ),
        (Provider::Intune, None) => format!("Connected to the Intune tenant {title}."),
        (Provider::WorkspaceOne, Some(n)) => format!(
            "Connected to {} at {title}: {n} {} to import.",
            provider.title(),
            devices_word(n)
        ),
        (Provider::WorkspaceOne, None) => {
            format!("Connected to {} at {title}.", provider.title())
        }
        (Provider::Soti, Some(n)) => format!(
            "Connected to {} at {title}: {n} {} to import.",
            provider.title(),
            devices_word(n)
        ),
        (Provider::Soti, None) => format!("Connected to {} at {title}.", provider.title()),
    };

    let mut out = Map::new();
    out.insert("provider".to_string(), json!(provider.as_str()));
    out.insert("status".to_string(), json!("pass"));
    out.insert("message".to_string(), json!(message));
    out.insert("tenant".to_string(), json!(tenant));
    if let Some(role) = role.filter(|r| !r.is_empty()) {
        out.insert("role".to_string(), json!(role));
    }
    if let Some(count) = device_count {
        out.insert("deviceCount".to_string(), json!(count));
    }
    out.insert("durationMs".to_string(), json!(elapsed_ms(started)));
    Value::Object(out)
}

fn stop_result(tested: &Tested, tenant: &str, stop: Stop, started: Instant) -> Value {
    let failed = tested.failed(stop);
    json!({
        "provider": tested.provider.as_str(),
        "status": "fail",
        "failureKind": failed.kind.as_str(),
        "message": failed.message,
        "remediation": failed.remediation,
        "tenant": tenant,
        "durationMs": elapsed_ms(started),
    })
}

/// Tests a device management connection (`esper`, `intune`, `workspaceone`, `soti`) through
/// `device_management::{settings, api}` and the supplied egress-guarded [`Transport`] (#16094).
pub async fn test_device_management_connection(
    pool: Option<&PgPool>,
    project_id: &str,
    payload: &Value,
    encryption_secret: Option<&str>,
    previous_encryption_secret: Option<&str>,
    transport: Arc<dyn Transport>,
) -> Result<Value, DomainError> {
    let started = Instant::now();
    let inputs = match resolve_device_management_inputs(
        pool,
        project_id,
        payload,
        encryption_secret,
        previous_encryption_secret,
    )
    .await?
    {
        Ok(inputs) => inputs,
        Err(early_response) => return Ok(early_response),
    };

    let provider_str = if inputs.raw_provider.trim().is_empty() {
        "esper"
    } else if let Some(normalized) = normalize_device_management_provider(&inputs.raw_provider) {
        normalized
    } else {
        return Ok(json!({
            "provider": inputs.raw_provider,
            "status": "fail",
            "failureKind": "settings",
            "message": "Choose a supported device management provider: Esper, Microsoft Intune, Workspace ONE, or SOTI MobiControl.",
            "tenant": "",
            "durationMs": 0,
        }));
    };

    let cfg_value = Value::Object(inputs.cfg);
    let parsed_settings = match settings::read_settings(provider_str, Some(&cfg_value), &inputs.sec)
    {
        Ok(parsed) => parsed,
        Err(message) => {
            return Ok(json!({
                "provider": provider_str,
                "status": "fail",
                "failureKind": "settings",
                "message": message,
                "tenant": settings::tenant_of(provider_str, Some(&cfg_value)),
                "durationMs": 0,
            }));
        }
    };

    let provider = parsed_settings.provider;
    let tenant = parsed_settings.tenant.clone();
    let title = match (provider, cfg_value.get("cloud").and_then(Value::as_str)) {
        (Provider::Intune, Some(cloud)) => settings::intune_tenant_title(&tenant, cloud),
        _ => tenant.clone(),
    };
    let tested = Tested::new(&parsed_settings, title);
    let mut api = match Api::new(parsed_settings, transport, TEST_BUDGET) {
        Ok(api) => api,
        Err(failure) => return Ok(stop_result(&tested, &tenant, failure.into(), started)),
    };

    let outcome: Result<(Option<u64>, Option<String>), Stop> = match provider {
        Provider::Esper => esper::probe_connection(&mut api).await,
        Provider::Intune => intune::probe_connection(&mut api)
            .await
            .map(|count| (count, None)),
        Provider::WorkspaceOne => workspace_one::probe_connection(&mut api)
            .await
            .map(|count| (count, None)),
        Provider::Soti => soti::probe_connection(&mut api)
            .await
            .map(|count| (count, None)),
    };

    Ok(match outcome {
        Ok((device_count, role)) => pass_result(&tested, &tenant, device_count, role, started),
        Err(stop) => stop_result(&tested, &tenant, stop, started),
    })
}

/// Verifies a `DeviceManagementConnection` exists & is enabled, then queues a named
/// `"DeviceManagementConnection:Read"` job onto the `"Worker"` queue.
pub async fn enqueue_device_management_read_now(
    pool: &PgPool,
    project_id: &str,
    connection_id: &str,
) -> Result<Value, DomainError> {
    let pid = Uuid::parse_str(project_id.trim())
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let cid = Uuid::parse_str(connection_id.trim())
        .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;

    let enabled: Option<bool> = sqlx::query_scalar(
        r#"SELECT "isEnabled"
           FROM "DeviceManagementConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_optional(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("Could not read device management connection: {e}"))
    })?;

    match enabled {
        None => {
            return Err(DomainError::NotFound(
                "Device management connection not found.".to_string(),
            ));
        }
        Some(false) => {
            return Err(DomainError::BadData(
                CONNECTION_DISABLED_MESSAGE.to_string(),
            ));
        }
        Some(true) => {}
    }

    let queue = PgJobQueue::new(pool.clone());
    let job = connection_read_job(
        DEVICE_MANAGEMENT_READ_QUEUE,
        "deviceManagementConnectionId",
        connection_id,
        project_id,
    );
    let job_id = queue.enqueue(&job).await.map_err(|e| {
        DomainError::ServiceUnavailable(format!("Could not queue device management read: {e}"))
    })?;
    Ok(json!({
        "queued": true,
        "connectionId": connection_id,
        "jobId": job_id,
    }))
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::cloud_savings::cloud::FailureKind;
    use crate::device_management::api::Failure;
    use crate::device_management::transport::{Answer, Request, Unsent};
    use async_trait::async_trait;
    use sqlx::postgres::PgPoolOptions;

    #[derive(Debug)]
    struct StaticTransport {
        status: u16,
    }

    #[async_trait]
    impl Transport for StaticTransport {
        async fn send(&self, _req: Request) -> Result<Answer, Unsent> {
            Ok(Answer {
                status: self.status,
                headers: BTreeMap::new(),
                text: "{}".to_string(),
                json: Some(json!({})),
            })
        }
    }

    #[tokio::test]
    async fn device_management_live_client_helpers_and_error_paths_cover_all_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. pass_result all 4 providers with count=1, count=2, and None; stop_result each kind
        let now = Instant::now();
        for provider in [
            Provider::Esper,
            Provider::Intune,
            Provider::WorkspaceOne,
            Provider::Soti,
        ] {
            let tested = Tested {
                provider,
                tenant: "t1".to_string(),
                is_oauth: false,
            };
            let p_none = pass_result(&tested, "t1", None, None, now);
            assert_eq!(p_none["status"], "pass");
            let p_one = pass_result(&tested, "t1", Some(1), Some("admin".to_string()), now);
            assert_eq!(p_one["deviceCount"], 1);
            assert_eq!(p_one["role"], "admin");
            let p_two = pass_result(&tested, "t1", Some(2), None, now);
            assert_eq!(p_two["deviceCount"], 2);
            for (kind, name) in [
                (FailureKind::Authentication, "authentication"),
                (FailureKind::Permission, "permission"),
                (FailureKind::Settings, "settings"),
                (FailureKind::RateLimited, "rate-limited"),
                (FailureKind::Unavailable, "unavailable"),
                (FailureKind::Other, "other"),
            ] {
                let refused = Failure::new(kind, "The service said so.");
                let failed = stop_result(&tested, "t1", refused.into(), now);
                assert_eq!(failed["status"], "fail");
                assert_eq!(failed["failureKind"], name);
                assert_eq!(failed["tenant"], "t1");
            }
            let s_budget = stop_result(&tested, "t1", Stop::BudgetSpent, now);
            assert_eq!(s_budget["failureKind"], "rate-limited");
        }

        // 2. resolve_device_management_inputs & test_device_management_connection error paths
        let tr: Arc<dyn Transport> = Arc::new(StaticTransport { status: 401 });
        let pid = Uuid::new_v4().to_string();
        let cid = Uuid::new_v4().to_string();

        // Bad connectionId / bad projectId / missing pool
        assert!(test_device_management_connection(
            None,
            &pid,
            &json!({"connectionId": "bad-uuid"}),
            None,
            None,
            tr.clone(),
        )
        .await
        .is_err());
        assert!(test_device_management_connection(
            None,
            "bad-pid",
            &json!({"connectionId": cid}),
            None,
            None,
            tr.clone(),
        )
        .await
        .is_err());
        assert!(test_device_management_connection(
            None,
            &pid,
            &json!({"connectionId": cid}),
            None,
            None,
            tr.clone(),
        )
        .await
        .is_err());

        // Closed pool triggers ServiceUnavailable in resolve_device_management_inputs & enqueue_device_management_read_now
        let closed = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        assert!(test_device_management_connection(
            Some(&closed),
            &pid,
            &json!({"connectionId": cid}),
            None,
            None,
            tr.clone(),
        )
        .await
        .is_err());
        assert!(enqueue_device_management_read_now(&closed, "bad", &cid)
            .await
            .is_err());
        assert!(enqueue_device_management_read_now(&closed, &pid, "bad")
            .await
            .is_err());
        assert!(enqueue_device_management_read_now(&closed, &pid, &cid)
            .await
            .is_err());

        // Blank provider defaults to esper (fails settings validation), unknown provider fails settings
        let blank_res = test_device_management_connection(
            None,
            &pid,
            &json!({"provider": ""}),
            None,
            None,
            tr.clone(),
        )
        .await?;
        assert_eq!(blank_res["provider"], "esper");
        assert_eq!(blank_res["status"], "fail");

        let unknown_res = test_device_management_connection(
            None,
            &pid,
            &json!({"provider": "unknown-mdm"}),
            None,
            None,
            tr,
        )
        .await?;
        assert_eq!(unknown_res["failureKind"], "settings");
        Ok(())
    }
}
