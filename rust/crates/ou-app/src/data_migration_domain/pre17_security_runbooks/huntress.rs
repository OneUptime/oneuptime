//! `MoveHuntressConnectionsToWorkflows` (#141) migration.

use super::{base64_decode_standard, decrypt_maybe_encrypted, is_unique_violation};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_billing::SubscriptionPlans;
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_db_pg::Slug;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

const HUNTRESS_DELIVERY_CACHE_NAMESPACE: &str = "huntress-workflow-delivery";
const HUNTRESS_DELIVERY_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MOVED_WORKFLOW_DESCRIPTION: &str =
    "Moved from Huntress connections when Huntress reports started opening incidents through Workflows.";

pub(super) fn is_valid_whsec_signing_secret(secret: &str) -> bool {
    let Some(encoded) = secret.strip_prefix("whsec_") else {
        return false;
    };
    base64_decode_standard(encoded).is_some_and(|raw| (16..=512).contains(&raw.len()))
}

pub(crate) struct HuntressWorkflowGraphInput<'a> {
    pub(crate) watched_organizations: Option<&'a str>,
    pub(crate) critical_severity_id: Option<Uuid>,
    pub(crate) high_severity_id: Option<Uuid>,
    pub(crate) low_severity_id: Option<Uuid>,
    pub(crate) resolve_when_closes: Option<bool>,
    pub(crate) label_ids: &'a [Uuid],
    pub(crate) on_call_policy_ids: &'a [Uuid],
    pub(crate) page_on_call_for: Option<&'a str>,
}

pub(crate) fn build_huntress_incident_workflow_graph(
    input: &HuntressWorkflowGraphInput<'_>,
) -> Value {
    let HuntressWorkflowGraphInput {
        watched_organizations,
        critical_severity_id,
        high_severity_id,
        low_severity_id,
        resolve_when_closes,
        label_ids,
        on_call_policy_ids,
        page_on_call_for,
    } = *input;
    let mut trigger_args = Map::new();
    if let Some(orgs) = watched_organizations {
        let lines: Vec<&str> = orgs
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if !lines.is_empty() {
            trigger_args.insert("organizations".to_string(), Value::String(lines.join("\n")));
        }
    }
    if let Some(id) = critical_severity_id {
        trigger_args.insert(
            "critical-incident-severity".to_string(),
            Value::String(id.to_string()),
        );
    }
    if let Some(id) = high_severity_id {
        trigger_args.insert(
            "high-incident-severity".to_string(),
            Value::String(id.to_string()),
        );
    }
    if let Some(id) = low_severity_id {
        trigger_args.insert(
            "low-incident-severity".to_string(),
            Value::String(id.to_string()),
        );
    }

    let mut label_tokens =
        vec!["{{local.components.huntress-1.returnValues.organization-label-id}}".to_string()];
    for id in label_ids {
        label_tokens.push(id.to_string());
    }

    let mut incident_args = Map::new();
    incident_args.insert(
        "what-happened".to_string(),
        json!("{{local.components.huntress-1.returnValues.event}}"),
    );
    incident_args.insert(
        "outside-id".to_string(),
        json!("{{local.components.huntress-1.returnValues.report-id}}"),
    );
    incident_args.insert("outside-id-field".to_string(), json!("huntressReportId"));
    incident_args.insert(
        "title".to_string(),
        json!("{{local.components.huntress-1.returnValues.incident-title}}"),
    );
    incident_args.insert(
        "description".to_string(),
        json!("{{local.components.huntress-1.returnValues.incident-description}}"),
    );
    incident_args.insert(
        "severity".to_string(),
        json!("{{local.components.huntress-1.returnValues.incident-severity-id}}"),
    );
    incident_args.insert(
        "note".to_string(),
        json!("{{local.components.huntress-1.returnValues.note}}"),
    );
    incident_args.insert("labels".to_string(), json!(label_tokens.join(", ")));
    if resolve_when_closes == Some(false) {
        incident_args.insert("note-instead-of-resolving".to_string(), Value::Bool(true));
    }

    struct StepDef {
        component_id: &'static str,
        metadata_id: &'static str,
        component_type: &'static str,
        from_port: Option<&'static str>,
        args: Map<String, Value>,
    }

    let mut defs = vec![
        StepDef {
            component_id: "huntress-1",
            metadata_id: "huntress-incident-report",
            component_type: "Trigger",
            from_port: None,
            args: trigger_args,
        },
        StepDef {
            component_id: "incident-from-another-tool-1",
            metadata_id: "incident-from-another-tool",
            component_type: "Component",
            from_port: Some("out"),
            args: incident_args,
        },
    ];

    if !on_call_policy_ids.is_empty() {
        let level = match page_on_call_for {
            Some("critical") => "critical",
            Some("low") => "low",
            _ => "high",
        };
        let has_cond = level != "low";
        if has_cond {
            let mut cond_args = Map::new();
            cond_args.insert("input-1-type".to_string(), json!("text"));
            cond_args.insert(
                "input-1".to_string(),
                json!("{{local.components.huntress-1.returnValues.severity}}"),
            );
            cond_args.insert(
                "operator".to_string(),
                json!(if level == "critical" { "==" } else { "!=" }),
            );
            cond_args.insert("input-2-type".to_string(), json!("text"));
            cond_args.insert(
                "input-2".to_string(),
                json!(if level == "critical" {
                    "critical"
                } else {
                    "low"
                }),
            );
            defs.push(StepDef {
                component_id: "if-page-1",
                metadata_id: "if-else",
                component_type: "Component",
                from_port: Some("opened"),
                args: cond_args,
            });
        }

        let mut page_args = Map::new();
        page_args.insert(
            "on-call-policies".to_string(),
            Value::Array(
                on_call_policy_ids
                    .iter()
                    .map(|id| Value::String(id.to_string()))
                    .collect(),
            ),
        );
        page_args.insert("about".to_string(), json!("incident"));
        page_args.insert(
            "incident-id".to_string(),
            json!("{{local.components.incident-from-another-tool-1.returnValues.record._id}}"),
        );
        defs.push(StepDef {
            component_id: "page-on-call-policy-1",
            metadata_id: "page-on-call-policy",
            component_type: "Component",
            from_port: Some(if has_cond { "yes" } else { "opened" }),
            args: page_args,
        });
    }

    let mut nodes = Vec::with_capacity(defs.len());
    let mut edges = Vec::with_capacity(defs.len().saturating_sub(1));
    let mut prev_node_id: Option<String> = None;

    for (idx, def) in defs.into_iter().enumerate() {
        let node_id = Uuid::new_v4().to_string();
        let internal_id = Uuid::new_v4().to_string();
        let y = 100 + (idx as i64) * 220;
        nodes.push(json!({
            "id": node_id,
            "type": "node",
            "position": { "x": 100, "y": y },
            "data": {
                "id": def.component_id,
                "nodeType": "Node",
                "componentType": def.component_type,
                "metadataId": def.metadata_id,
                "internalId": internal_id,
                "error": "",
                "arguments": Value::Object(def.args),
                "returnValues": {}
            }
        }));
        if let (Some(source), Some(from_port)) = (prev_node_id, def.from_port) {
            edges.push(json!({
                "id": Uuid::new_v4().to_string(),
                "source": source,
                "target": node_id,
                "sourceHandle": from_port,
                "targetHandle": "in"
            }));
        }
        prev_node_id = Some(node_id);
    }

    json!({
        "nodes": nodes,
        "edges": edges
    })
}

enum InsertHuntressOutcome {
    Created,
    AlreadyPresent,
    Failed,
}

async fn insert_workflow_for_huntress_connection(
    deps: &ExecutorDeps,
    row: &sqlx::postgres::PgRow,
    id: Uuid,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> InsertHuntressOutcome {
    let on_call_policy_ids: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId"
           FROM "HuntressConnectionOnCallDutyPolicy"
           WHERE "huntressConnectionId" = $1
           ORDER BY "onCallDutyPolicyId""#,
    )
    .bind(id)
    .fetch_all(&deps.pool)
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::error!(
                %id,
                error = %err,
                "MoveHuntressConnections: failed reading HuntressConnectionOnCallDutyPolicy; skipping connection"
            );
            return InsertHuntressOutcome::Failed;
        }
    };

    let label_ids: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT "labelId"
           FROM "HuntressConnectionLabel"
           WHERE "huntressConnectionId" = $1
           ORDER BY "labelId""#,
    )
    .bind(id)
    .fetch_all(&deps.pool)
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::error!(
                %id,
                error = %err,
                "MoveHuntressConnections: failed reading HuntressConnectionLabel; skipping connection"
            );
            return InsertHuntressOutcome::Failed;
        }
    };

    let taken_names: HashSet<String> = match sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "name" FROM "Workflow" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .flatten()
            .map(|n| n.trim().to_ascii_lowercase())
            .collect(),
        Err(err) => {
            tracing::error!(
                %id,
                %project_id,
                error = %err,
                "MoveHuntressConnections: failed reading existing Workflow names; skipping connection"
            );
            return InsertHuntressOutcome::Failed;
        }
    };

    let base_name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Huntress".to_string());
    let mut wf_name = base_name.clone();
    let mut suffix = 2usize;
    while taken_names.contains(&wf_name.to_ascii_lowercase()) {
        wf_name = format!("{base_name} ({suffix})");
        suffix += 1;
    }
    let slug = Slug::get_slug(&wf_name, Some(100));

    let watched_orgs: Option<String> = row.try_get("watchedOrganizations").ok().flatten();
    let critical_sev: Option<Uuid> = row.try_get("criticalIncidentSeverityId").ok().flatten();
    let high_sev: Option<Uuid> = row.try_get("highIncidentSeverityId").ok().flatten();
    let low_sev: Option<Uuid> = row.try_get("lowIncidentSeverityId").ok().flatten();
    let resolve_when_closes: Option<bool> = row
        .try_get("resolveIncidentWhenReportCloses")
        .ok()
        .flatten();
    let page_on_call_for: Option<String> = row.try_get("pageOnCallFor").ok().flatten();

    let graph = build_huntress_incident_workflow_graph(&HuntressWorkflowGraphInput {
        watched_organizations: watched_orgs.as_deref(),
        critical_severity_id: critical_sev,
        high_severity_id: high_sev,
        low_severity_id: low_sev,
        resolve_when_closes,
        label_ids: &label_ids,
        on_call_policy_ids: &on_call_policy_ids,
        page_on_call_for: page_on_call_for.as_deref(),
    });

    let signing_secret_raw: Option<String> = row.try_get("signingSecret").ok().flatten();
    let valid_signing_secret = signing_secret_raw
        .as_deref()
        .and_then(|s| decrypt_maybe_encrypted(s, encryption_secret, previous_encryption_secret))
        .filter(|plain| is_valid_whsec_signing_secret(plain));
    let encrypted_signing_secret = valid_signing_secret
        .as_deref()
        .map(|plain| encrypt(plain, encryption_secret));
    let is_signing_secret_set = encrypted_signing_secret.is_some();

    let webhook_secret_plain = id.to_string();
    let webhook_secret_encrypted = encrypt(&webhook_secret_plain, encryption_secret);
    let webhook_secret_hash = legacy_hash_bare(&webhook_secret_plain, encryption_secret);
    let created_by: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
    let trigger_args = graph["nodes"][0]["data"]["arguments"].clone();

    let insert_res = sqlx::query(
        r#"INSERT INTO "Workflow" (
               "_id", "version", "projectId", "name", "slug", "description",
               "isEnabled", "graph", "triggerId", "triggerArguments",
               "webhookSecretKey", "webhookSecretKeyHash",
               "webhookSigningSecret", "isWebhookSigningSecretSet",
               "createdByUserId", "createdByActorType"
           ) VALUES (
               $1, 1, $2, $3, $4, $5,
               true, $6::jsonb, 'huntress-incident-report', $7::jsonb,
               $8, $9,
               $10, $11,
               $12, 'System'
           )"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&wf_name)
    .bind(&slug)
    .bind(MOVED_WORKFLOW_DESCRIPTION)
    .bind(&graph)
    .bind(&trigger_args)
    .bind(&webhook_secret_encrypted)
    .bind(&webhook_secret_hash)
    .bind(&encrypted_signing_secret)
    .bind(is_signing_secret_set)
    .bind(created_by)
    .execute(&deps.pool)
    .await;

    let outcome = match insert_res {
        Ok(_) => InsertHuntressOutcome::Created,
        Err(err) if is_unique_violation(&err) => InsertHuntressOutcome::AlreadyPresent,
        Err(err) => {
            tracing::error!(%id, error = %err, "MoveHuntressConnections: failed creating Workflow");
            return InsertHuntressOutcome::Failed;
        }
    };

    let last_event_at: Option<DateTime<Utc>> = row.try_get("lastEventReceivedAt").ok().flatten();
    let last_error: Option<String> = row.try_get("lastError").ok().flatten();
    let last_error_at: Option<DateTime<Utc>> = row.try_get("lastErrorAt").ok().flatten();
    if last_event_at.is_some() || (last_error.is_some() && last_error_at.is_some()) {
        let _ = sqlx::query(
            r#"UPDATE "Workflow"
               SET "lastWebhookRequestAt" = COALESCE($2, "lastWebhookRequestAt"),
                   "lastWebhookError" = CASE WHEN $3 IS NOT NULL AND $4 IS NOT NULL THEN $3 ELSE "lastWebhookError" END,
                   "lastWebhookErrorAt" = CASE WHEN $3 IS NOT NULL AND $4 IS NOT NULL THEN $4 ELSE "lastWebhookErrorAt" END
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(last_event_at)
        .bind(&last_error)
        .bind(last_error_at)
        .execute(&deps.pool)
        .await;
    }

    outcome
}

async fn backfill_huntress_incident_reports(deps: &ExecutorDeps, id: Uuid, project_id: Uuid) {
    let reports = match sqlx::query(
        r#"SELECT "huntressIncidentReportId", "incidentId", "appliedMessageIds", "updatedAt"
           FROM "HuntressIncidentReport"
           WHERE "huntressConnectionId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_all(&deps.pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                %id,
                error = %err,
                "MoveHuntressConnections: failed reading HuntressIncidentReport rows"
            );
            return;
        }
    };

    let cutoff_7d = Utc::now() - ChronoDuration::days(7);
    for rep in reports {
        let report_id: Option<String> = rep.try_get("huntressIncidentReportId").ok().flatten();
        let incident_id: Option<Uuid> = rep.try_get("incidentId").ok().flatten();
        if let (Some(report_id), Some(incident_id)) =
            (report_id.as_deref().filter(|s| !s.is_empty()), incident_id)
        {
            let _ = sqlx::query(
                r#"UPDATE "Incident"
                   SET "customFields" = COALESCE("customFields", '{}'::jsonb)
                       || jsonb_build_object('huntressReportId', $1::text)
                   WHERE "_id" = $2
                     AND "projectId" = $3
                     AND NOT (COALESCE("customFields", '{}'::jsonb) ? 'huntressReportId')"#,
            )
            .bind(report_id)
            .bind(incident_id)
            .bind(project_id)
            .execute(&deps.pool)
            .await;
        }

        let updated_at: Option<DateTime<Utc>> = rep.try_get("updatedAt").ok().flatten();
        if let Some(updated_at) = updated_at.filter(|ts| *ts >= cutoff_7d) {
            let applied: Option<Value> = rep.try_get("appliedMessageIds").ok().flatten();
            if let Some(arr) = applied.and_then(|v| v.as_array().cloned()) {
                let ts_str = updated_at.to_rfc3339_opts(SecondsFormat::Millis, true);
                for item in arr {
                    if let Some(msg_id) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        let key = format!("{HUNTRESS_DELIVERY_CACHE_NAMESPACE}-{id}:{msg_id}");
                        if deps.cache.get(&key).await.ok().flatten().is_none() {
                            let _ = deps
                                .cache
                                .set(&key, ts_str.clone(), HUNTRESS_DELIVERY_TTL)
                                .await;
                        }
                    }
                }
            }
        }
    }
}

async fn notify_free_plan_owners_of_huntress_move(
    deps: &ExecutorDeps,
    plans: &SubscriptionPlans,
    project_id: Uuid,
    projects_told: &mut HashSet<Uuid>,
) {
    let Ok(Some(proj_row)) = sqlx::query(
        r#"SELECT "name", "paymentProviderPlanId"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    else {
        return;
    };

    let plan_id: Option<String> = proj_row.try_get("paymentProviderPlanId").ok().flatten();
    let is_free = plan_id
        .as_deref()
        .and_then(|pid| plans.plan_type(pid).ok())
        .is_some_and(|plan_name| plan_name == "Free");
    if !is_free {
        return;
    }

    projects_told.insert(project_id);
    let project_name: String = proj_row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "your project".to_string());
    let owner_emails: Vec<String> = match sqlx::query_scalar(
        r#"SELECT DISTINCT u."email"
           FROM "TeamPermission" tp
           JOIN "TeamMember" tm ON tm."teamId" = tp."teamId"
             AND tm."projectId" = tp."projectId"
             AND tm."hasAcceptedInvitation" = true
             AND tm."deletedAt" IS NULL
           JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
           WHERE tp."projectId" = $1
             AND tp."permission" = 'ProjectOwner'
             AND COALESCE(tp."isBlockPermission", false) = false
             AND tp."deletedAt" IS NULL
             AND u."email" IS NOT NULL AND u."email" <> ''"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    {
        Ok(emails) => emails,
        Err(err) => {
            tracing::error!(
                %project_id,
                error = %err,
                "MoveHuntressConnections: failed reading project owner emails"
            );
            return;
        }
    };

    let mail = deps.effective_mail_service();
    let subject = format!("Huntress reports stopped opening incidents in {project_name}");
    let message = format!(
        "Huntress connections moved to Workflows in {project_name}. The Free plan includes 0 workflow runs; upgrade in Project Settings &gt; Billing to resume opening incidents from Huntress reports."
    );
    for email in owner_emails {
        let mut vars = Map::new();
        vars.insert("subject".to_string(), Value::String(subject.clone()));
        vars.insert("message".to_string(), Value::String(message.clone()));
        let outgoing = OutgoingEmail {
            to_email: email,
            envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                body: Some(String::new()),
                language: None,
            },
            ..OutgoingEmail::default()
        };
        let _ = mail
            .send(
                &outgoing,
                &EmailSendOptions {
                    timeout: Some(Duration::from_secs(60)),
                    ..EmailSendOptions::default()
                },
            )
            .await;
    }
}

pub(super) async fn move_huntress_connections_to_workflows(
    deps: &ExecutorDeps,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<(), String> {
    let (has_conn_table, has_report_table): (bool, bool) = sqlx::query_as(
        r#"SELECT to_regclass('"HuntressConnection"') IS NOT NULL,
                  to_regclass('"HuntressIncidentReport"') IS NOT NULL"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    if !has_conn_table {
        return Ok(());
    }

    let connections = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "signingSecret", "pageOnCallFor",
                  "criticalIncidentSeverityId", "highIncidentSeverityId",
                  "lowIncidentSeverityId", "watchedOrganizations",
                  "resolveIncidentWhenReportCloses", "lastEventReceivedAt",
                  "lastError", "lastErrorAt", "createdByUserId"
           FROM "HuntressConnection"
           WHERE "deletedAt" IS NULL
           ORDER BY "_id""#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let billing_enabled = crate::billing_enabled(&deps.env);
    let plans = if billing_enabled {
        let env_pairs: Vec<(String, String)> = [
            "SUBSCRIPTION_PLAN_FREE",
            "SUBSCRIPTION_PLAN_GROWTH",
            "SUBSCRIPTION_PLAN_SCALE",
            "SUBSCRIPTION_PLAN_ENTERPRISE",
        ]
        .into_iter()
        .filter_map(|k| Some((k.to_string(), deps.env.get(k)?.to_string())))
        .collect();
        Some(SubscriptionPlans::from_env(env_pairs))
    } else {
        None
    };

    let mut projects_told: HashSet<Uuid> = HashSet::new();
    let mut moved_count: usize = 0;

    for row in connections {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let project_id: Uuid = row.try_get("projectId").map_err(|err| err.to_string())?;

        let existing: Option<Uuid> = match sqlx::query_scalar(
            r#"SELECT "_id" FROM "Workflow" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&deps.pool)
        .await
        {
            Ok(v) => v,
            Err(err) => {
                tracing::error!(%id, error = %err, "MoveHuntressConnections: failed checking existing workflow");
                continue;
            }
        };

        let mut moved_this = false;
        if existing.is_none() {
            match insert_workflow_for_huntress_connection(
                deps,
                &row,
                id,
                project_id,
                encryption_secret,
                previous_encryption_secret,
            )
            .await
            {
                InsertHuntressOutcome::Created => {
                    moved_this = true;
                    moved_count += 1;
                }
                InsertHuntressOutcome::AlreadyPresent => {}
                InsertHuntressOutcome::Failed => continue,
            }
        }

        // Backfill Incident.customFields.huntressReportId and Valkey delivery dedup keys.
        if has_report_table {
            backfill_huntress_incident_reports(deps, id, project_id).await;
        }

        // Optional cloud plan notice for Free plan projects (0 workflow runs).
        if moved_this && billing_enabled && !projects_told.contains(&project_id) {
            if let Some(plans) = &plans {
                notify_free_plan_owners_of_huntress_move(
                    deps,
                    plans,
                    project_id,
                    &mut projects_told,
                )
                .await;
            }
        }
    }

    tracing::info!(
        "MoveHuntressConnectionsToWorkflows: moved {moved_count} Huntress connection(s) to Workflows."
    );
    Ok(())
}
