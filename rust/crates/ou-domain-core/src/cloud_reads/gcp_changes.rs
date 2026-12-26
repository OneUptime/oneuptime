//! What changed in a Google Cloud connection's projects (`GcpChanges.ts`,
//! `GcpCloudConnector.readChanges`): each project's Admin Activity audit log, and Service
//! Health's events about it every quarter hour.
//!
//! - **Audit log.** `entries:list` of `cloudaudit.googleapis.com/activity` since where the last
//!   read stopped, oldest first, five hundred a page. Gets, lists and long-running operation
//!   polls are left out, and so is Compute Engine's instance metadata OneUptime's own agents set.
//! - **Service Health.** The incidents Google published that affect the project. A project
//!   without the Service Health API is asked again a day later.

use super::aws_changes::{ChangesResult, CloudAuditRecord};
use super::change_window::{
    change_place, health_window_start, is_health_paused, is_older_than, keep_new_changes,
    mark_health_read, pause_health, window_start, LogOrder, LookBack,
};
use super::changes::{ChangeKind, CloudChange, TouchedResource};
use super::gcp_inventory::{gcp_zone_region, mark_project_read_for, project_read_at};
use crate::cloud_costs::gcp::{
    encode, is_organization, named_projects, organization_projects, read_key, request, sign_in,
};
use crate::cloud_costs::records::{order_least_recently_read, ReadBudget, ReadError};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use serde_json::{json, Map, Value};

/// The most pages of a project's audit log one read reads (`GCP_CHANGE_MAX_PAGES`).
pub const GCP_CHANGE_MAX_PAGES: usize = 5;
/// Projects read at once.
const CONCURRENCY: usize = 3;
/// How often Service Health is read (`HEALTH_INTERVAL_MS`).
const HEALTH_INTERVAL_MINUTES: i64 = 15;
/// How long a project without Service Health is left before it is asked again.
const HEALTH_PAUSE_HOURS: i64 = 24;
const LOGGING_API: &str = "logging.googleapis.com";
const SERVICE_HEALTH_API: &str = "servicehealth.googleapis.com";

/// Methods that change nothing (`NOISY_METHOD_PARTS`).
const NOISY_METHOD_PARTS: [&str; 4] = [
    ".get",
    ".list",
    "google.longrunning.operations",
    "setcommoninstancemetadata",
];

fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| ou_model_hooks::js::trim(text).to_string())
        .unwrap_or_default()
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// One audit log entry as a change (`readGcpAuditEntry`); none for a read or an entry without
/// its id, its method or its time.
pub fn read_gcp_audit_entry(entry: &Value, project_id: &str) -> Option<CloudChange> {
    let payload = entry.get("protoPayload");
    let method_name = read_text(payload.and_then(|payload| payload.get("methodName")));
    let service_name = read_text(payload.and_then(|payload| payload.get("serviceName")));
    let resource_name = read_text(payload.and_then(|payload| payload.get("resourceName")));
    let event_id = read_text(entry.get("insertId"));
    let time = parse_time(&read_text(entry.get("timestamp")))?;
    let lowered = method_name.to_lowercase();
    if event_id.is_empty()
        || method_name.is_empty()
        || NOISY_METHOD_PARTS.iter().any(|part| lowered.contains(part))
    {
        return None;
    }
    let labels = entry
        .get("resource")
        .and_then(|resource| resource.get("labels"));
    let location = ["zone", "region", "location"]
        .iter()
        .map(|key| read_text(labels.and_then(|labels| labels.get(*key))))
        .find(|location| !location.is_empty())
        .unwrap_or_default();
    let code = payload
        .and_then(|payload| payload.get("status"))
        .and_then(|status| status.get("code"));
    Some(CloudChange {
        kind: ChangeKind::Change,
        provider: "gcp".to_string(),
        account_id: project_id.to_string(),
        region: if location.is_empty() || location == "global" {
            String::new()
        } else {
            gcp_zone_region(&location)
        },
        time,
        event_id,
        operation: method_name,
        actor: read_text(
            payload
                .and_then(|payload| payload.get("authenticationInfo"))
                .and_then(|info| info.get("principalEmail")),
        ),
        actor_identity: None,
        actor_session: None,
        grants_access: None,
        changes_posture: None,
        removes_protection: None,
        resources: if service_name.is_empty() || resource_name.is_empty() {
            Vec::new()
        } else {
            vec![TouchedResource {
                id: if resource_name.starts_with("//") {
                    resource_name
                } else {
                    format!("//{service_name}/{resource_name}")
                },
                resource_type: Some(read_text(
                    entry
                        .get("resource")
                        .and_then(|resource| resource.get("type")),
                ))
                .filter(|resource_type| !resource_type.is_empty()),
            }]
        },
        // A number other than 0 is a failure; a status without a code is none.
        failed: code.and_then(Value::as_f64).is_some_and(|code| code != 0.0),
        title: None,
        description: None,
    })
}

/// One Service Health event as a health change (`readGcpHealthEvent`).
pub fn read_gcp_health_event(event: &Value, project_id: &str) -> Option<CloudChange> {
    let name = read_text(event.get("name"));
    let updated = Some(read_text(event.get("updateTime")))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| read_text(event.get("startTime")));
    let time = parse_time(&updated)?;
    if name.is_empty() {
        return None;
    }
    let state = read_text(event.get("state"));
    let mut products: Vec<String> = Vec::new();
    for impact in event
        .get("eventImpacts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let product = read_text(
            impact
                .get("product")
                .and_then(|product| product.get("productName")),
        );
        if !product.is_empty() && !products.contains(&product) {
            products.push(product);
        }
    }
    let title = read_text(event.get("title"));
    let description = read_text(event.get("description"));
    Some(CloudChange {
        kind: ChangeKind::Health,
        provider: "gcp".to_string(),
        account_id: project_id.to_string(),
        region: String::new(),
        time,
        event_id: format!("{name}|{state}|{}", iso(time)),
        operation: Some(read_text(event.get("category")))
            .filter(|category| !category.is_empty())
            .unwrap_or_else(|| "INCIDENT".to_string()),
        actor: String::new(),
        actor_identity: None,
        actor_session: None,
        grants_access: None,
        changes_posture: None,
        removes_protection: None,
        resources: Vec::new(),
        failed: false,
        title: Some(format!(
            "Google Cloud Service Health: {}{}",
            if !title.is_empty() {
                title
            } else if !products.is_empty() {
                products.join(", ")
            } else {
                "an incident".to_string()
            },
            if state.is_empty() {
                String::new()
            } else {
                format!(" ({})", state.to_lowercase())
            }
        )),
        description: if !description.is_empty() {
            Some(description)
        } else if !products.is_empty() {
            Some(format!("Affects {}.", products.join(", ")))
        } else {
            None
        },
    })
}

/// A project's Admin Activity audit log between `start` and `end`, oldest first, five pages of
/// five hundred at most (`listAuditEntries`): the entries, and whether every page was read.
pub async fn list_audit_entries(
    clouds: &Clouds,
    token: &str,
    project_id: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<(Vec<Value>, bool), ReadError> {
    let mut entries = Vec::new();
    let mut page_token = String::new();
    let log_name = format!("projects/{project_id}/logs/cloudaudit.googleapis.com%2Factivity");
    let url = format!("{}/entries:list", clouds.endpoints.gcp_logging());
    for _ in 0..GCP_CHANGE_MAX_PAGES {
        let mut body = json!({
            "resourceNames": [format!("projects/{project_id}")],
            "filter": format!(
                "logName=\"{log_name}\" AND timestamp>=\"{}\" AND timestamp<\"{}\"",
                iso(start),
                iso(end)
            ),
            "orderBy": "timestamp asc",
            "pageSize": 500,
        });
        if !page_token.is_empty() {
            body["pageToken"] = Value::from(page_token.clone());
        }
        let answer = request(
            clouds,
            token,
            &url,
            Some(&body),
            "audit log request",
            LOGGING_API,
            budget,
        )
        .await?;
        entries.extend(
            answer
                .get("entries")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .cloned(),
        );
        let next = read_text(answer.get("nextPageToken"));
        if next.is_empty() || next == page_token {
            return Ok((entries, true));
        }
        page_token = next;
    }
    Ok((entries, false))
}

/// The Service Health events of a project updated since `start` (`listServiceHealthEvents`).
pub async fn list_service_health_events(
    clouds: &Clouds,
    token: &str,
    project_id: &str,
    start: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<Vec<Value>, ReadError> {
    let url = format!(
        "{}/projects/{}/locations/global/events?filter={}&pageSize=100",
        clouds.endpoints.gcp_service_health(),
        encode(project_id),
        encode(&format!("update_time>={}", iso(start)))
    );
    let answer = request(
        clouds,
        token,
        &url,
        None,
        "service health request",
        SERVICE_HEALTH_API,
        budget,
    )
    .await?;
    Ok(answer
        .get("events")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .cloned()
        .collect())
}

/// `GcpCloudConnector.readChanges`: each project's audit log since where the last read stopped,
/// three at a time, the project read least recently first; and Service Health when it is due.
pub async fn read_changes(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
    keep_audit_records: bool,
) -> Result<ChangesResult, CloudError> {
    let audit = keep_audit_records;
    read_projects(clouds, settings, state, now, budget, audit, None).await
}

/// What changed in the projects that `look_back` names. Service Health is not asked.
pub(super) async fn look_back(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    budget: &ReadBudget,
    look_back: &LookBack,
) -> Result<ChangesResult, CloudError> {
    let (until, look_back) = (look_back.until, Some(look_back));
    read_projects(clouds, settings, state, until, budget, false, look_back).await
}

async fn read_projects(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
    keep_audit_records: bool,
    look_back: Option<&LookBack>,
) -> Result<ChangesResult, CloudError> {
    let mut result = ChangesResult {
        complete: true,
        ..ChangesResult::default()
    };
    let candidates: Vec<String> = if is_organization(settings) {
        organization_projects(state)
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    } else {
        named_projects(settings)
    };
    let is_read = |id: &String| look_back.is_none_or(|look_back| look_back.place(id).is_some());
    let candidates: Vec<String> = candidates.into_iter().filter(is_read).collect();
    let projects = order_least_recently_read(candidates, |project| {
        project_read_at(state, project, "changesReadAt")
    });
    let since = look_back.map(|look_back| look_back.since);
    let key = read_key(settings)?;
    let token = match sign_in(clouds, settings, &key).await {
        Ok(token) => token,
        Err(ReadError::Cloud(error)) => return Err(error),
        Err(ReadError::BudgetSpent) => {
            result.complete = false;
            return Ok(result);
        }
    };
    let starts: Vec<DateTime<Utc>> = projects
        .iter()
        .map(|project| window_start(state, &change_place(project, ""), now, since))
        .collect();
    let outcomes: Vec<Result<(Vec<Value>, bool), ReadError>> = stream::iter(
        projects
            .iter()
            .zip(starts)
            .map(|(project, start)| list_audit_entries(clouds, &token, project, start, now, budget))
            .collect::<Vec<_>>(),
    )
    .buffered(CONCURRENCY)
    .collect()
    .await;
    let mut refused = false;
    let mut busy: Vec<&str> = Vec::new();
    for (project_id, outcome) in projects.iter().zip(outcomes) {
        match outcome {
            Ok((entries, complete)) => {
                if keep_audit_records {
                    result
                        .audit_records
                        .extend(entries.iter().map(|entry| CloudAuditRecord {
                            account_id: project_id.clone(),
                            record: entry.clone(),
                        }));
                }
                let changes: Vec<CloudChange> = entries
                    .iter()
                    .filter_map(|entry| read_gcp_audit_entry(entry, project_id))
                    .collect();
                result.changes.extend(keep_new_changes(
                    state,
                    &change_place(project_id, ""),
                    changes,
                    now,
                    complete,
                    look_back.is_some(),
                    LogOrder::OldestFirst,
                ));
                if !complete {
                    busy.push(project_id);
                }
                mark_project_read_for(state, project_id, "changesReadAt", now);
            }
            Err(ReadError::BudgetSpent) => result.complete = false,
            Err(ReadError::Cloud(error)) => {
                result.complete = false;
                if error.kind == FailureKind::Authentication {
                    return Err(error);
                }
                mark_project_read_for(state, project_id, "changesReadAt", now);
                if error.kind == FailureKind::Permission {
                    refused = true;
                } else {
                    result.warnings.push(format!(
                        "Could not read what changed in {project_id}: {}",
                        error.message
                    ));
                }
            }
        }
    }
    if !busy.is_empty() {
        result.warnings.push(format!(
            "More changed in {} than one read takes: the next read carries on from the newest change read.",
            busy.iter().take(5).copied().collect::<Vec<_>>().join(", ")
        ));
    }
    if refused {
        result.warnings.push(
            "The service account may not read a project's audit log. Run the setup command again: it gives it the Logs Viewer role."
                .to_string(),
        );
    }

    if look_back.is_none() && is_older_than(state, "healthReadAt", HEALTH_INTERVAL_MINUTES, now) {
        for project_id in &projects {
            if budget.is_spent() {
                break;
            }
            if is_health_paused(state, project_id, now) {
                continue;
            }
            let start = health_window_start(state, project_id, now);
            match list_service_health_events(clouds, &token, project_id, start, budget).await {
                Ok(events) => {
                    let changes: Vec<CloudChange> = events
                        .iter()
                        .filter_map(|event| read_gcp_health_event(event, project_id))
                        .collect();
                    result.changes.extend(keep_new_changes(
                        state,
                        &change_place(project_id, "health"),
                        changes,
                        now,
                        true,
                        false,
                        // Read whole: its cursor moves to now whatever the order.
                        LogOrder::NewestFirst,
                    ));
                    mark_health_read(state, project_id, now);
                }
                // A project whose Service Health API is off, or that the service account may
                // not read, is asked again a day later; anything else, next time.
                Err(ReadError::Cloud(error))
                    if matches!(error.kind, FailureKind::Permission | FailureKind::Settings) =>
                {
                    pause_health(
                        state,
                        project_id,
                        now,
                        ChronoDuration::hours(HEALTH_PAUSE_HOURS),
                    );
                }
                Err(_) => {}
            }
        }
        state.insert("healthReadAt".to_string(), Value::from(iso(now)));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::changes::json::or_null;
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use base64::Engine;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_audit_entry_and_a_health_event_become_the_changes_node_made_of_them() -> TestResult {
        let node: Value = serde_json::from_str(super::super::changes::tests_fixture())?;
        for case in node["audits"].as_array().ok_or("no audits")? {
            let read = read_gcp_audit_entry(&case[0], "p");
            assert_eq!(or_null(read), case[1], "{}", case[0]);
        }
        for case in node["healthEvents"].as_array().ok_or("no health events")? {
            let read = read_gcp_health_event(&case[0], "p");
            assert_eq!(or_null(read), case[1], "{}", case[0]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn gcp_read_changes_covers_audit_health_org_errors_and_budget() -> TestResult {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'static> = key.as_der()?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        let sa = json!({
            "client_email": "chg@shop-prod.iam.gserviceaccount.com",
            "private_key": pem,
            "project_id": "shop-prod"
        })
        .to_string();

        let mode = Arc::new(AtomicU8::new(0));
        let mode_post = Arc::clone(&mode);
        let mode_get = Arc::clone(&mode);
        let app = Router::new().route(
            "/{*rest}",
            post(move |Path(rest): Path<String>, body: String| {
                let mode_post = Arc::clone(&mode_post);
                async move {
                    if rest.contains("entries:list") {
                        let m = mode_post.load(Ordering::SeqCst);
                        if m == 1 {
                            return (
                                StatusCode::FORBIDDEN,
                                json!({"error": {"message": "Permission denied"}}).to_string(),
                            );
                        }
                        if m == 2 {
                            return (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                json!({"error": {"message": "logging down"}}).to_string(),
                            );
                        }
                        if !body.contains("pageToken") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "entries": [{
                                        "insertId": "ins-1",
                                        "timestamp": "2026-12-18T10:00:00Z",
                                        "resource": { "type": "gce_instance", "labels": { "instance_id": "1001", "zone": "us-central1-a" } },
                                        "protoPayload": {
                                            "serviceName": "compute.googleapis.com",
                                            "methodName": "v1.compute.instances.insert",
                                            "resourceName": "projects/shop-prod/zones/us-central1-a/instances/vm-1",
                                            "authenticationInfo": { "principalEmail": "ops@example.com" }
                                        }
                                    }],
                                    "nextPageToken": "p2"
                                })
                                .to_string(),
                            );
                        }
                        return (StatusCode::OK, json!({ "entries": [] }).to_string());
                    }
                    (
                        StatusCode::OK,
                        json!({ "access_token": "gcp-chg-tok", "expires_in": 3600 }).to_string(),
                    )
                }
            })
            .get(move |Path(rest): Path<String>| {
                let mode_get = Arc::clone(&mode_get);
                async move {
                    if rest.contains("/events") {
                        if mode_get.load(Ordering::SeqCst) == 1 {
                            return (
                                StatusCode::FORBIDDEN,
                                json!({"error": {"message": "API not enabled"}}).to_string(),
                            );
                        }
                        return (
                            StatusCode::OK,
                            json!({
                                "events": [{
                                    "name": "projects/shop-prod/locations/global/events/ev-1",
                                    "title": "Compute outage",
                                    "state": "ACTIVE",
                                    "updateTime": "2026-12-18T10:02:00Z",
                                    "eventImpacts": [{ "product": { "productName": "Compute Engine" } }]
                                }]
                            })
                            .to_string(),
                        );
                    }
                    (StatusCode::OK, json!({}).to_string())
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:05:00Z")?.with_timezone(&Utc);
        let settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "gcp".into(),
            config: Map::from_iter([
                ("readScope".into(), json!("organization")),
                ("organizationId".into(), json!("12345")),
            ]),
            secrets: Map::from_iter([("serviceAccountJson".into(), json!(sa))]),
        };
        let mut state = Map::from_iter([(
            "organizationAccounts".into(),
            json!([{"id": "shop-prod", "name": "Shop Prod"}]),
        )]);
        let budget = ReadBudget::new(100, Duration::from_secs(10));

        // 1. Happy path: paginated audit log + keep_audit_records + Service Health event
        let r1 = read_changes(&clouds, &settings, &mut state, now, &budget, true)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(r1.complete);
        assert_eq!(r1.audit_records.len(), 1);
        assert!(!r1.changes.is_empty());

        // 2. Permission error -> refused warning + pauses health
        mode.store(1, Ordering::SeqCst);
        state.remove("healthReadAt");
        let r2 = read_changes(&clouds, &settings, &mut state, now, &budget, false)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!r2.complete);
        assert!(r2.warnings.iter().any(|w| w.contains("Logs Viewer")));

        // 3. Non-permission 500 error -> project warning; paused health skipped
        mode.store(2, Ordering::SeqCst);
        state.remove("healthReadAt");
        let r3 = read_changes(&clouds, &settings, &mut state, now, &budget, false)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!r3.complete);
        assert!(r3.warnings.iter().any(|w| w.contains("shop-prod")));

        // 4. Budget spent -> incomplete
        let zero = ReadBudget::new(0, Duration::from_secs(10));
        let r4 = read_changes(&clouds, &settings, &mut state, now, &zero, false)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!r4.complete);

        srv.abort();
        Ok(())
    }
}
