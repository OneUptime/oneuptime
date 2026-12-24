//! Stopped API key/SCIM owner notifications, incoming request redaction, and webhook masking.

use super::*;

// ============================================================================
// 9. NotifyOwnersOfStoppedApiKeysAndScim (#132)
// ============================================================================

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

async fn load_project_owner_emails(pool: &PgPool, project_id: Uuid) -> Result<Vec<String>, String> {
    let perm_rows = sqlx::query(
        r#"SELECT tp."teamId",
                  COALESCE(tp."isBlockPermission", false) AS "isBlockPermission",
                  EXISTS (
                      SELECT 1 FROM "TeamPermissionLabel" tpl
                      WHERE tpl."teamPermissionId" = tp."_id"
                  ) AS "hasLabels"
           FROM "TeamPermission" tp
           WHERE tp."projectId" = $1
             AND tp."permission" = 'ProjectOwner'
             AND tp."deletedAt" IS NULL
             AND tp."teamId" IS NOT NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut allow_teams: HashSet<Uuid> = HashSet::new();
    let mut block_teams: HashSet<Uuid> = HashSet::new();
    for row in perm_rows {
        let team_id: Uuid = row.try_get("teamId").map_err(|err| err.to_string())?;
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        let has_labels: bool = row.try_get("hasLabels").unwrap_or(false);
        if is_block {
            if !has_labels {
                block_teams.insert(team_id);
            }
        } else {
            allow_teams.insert(team_id);
        }
    }
    if allow_teams.is_empty() {
        return Ok(Vec::new());
    }

    let all_teams: Vec<Uuid> = allow_teams.union(&block_teams).copied().collect();
    let member_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "userId", "teamId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "teamId" = ANY($2::uuid[])
             AND "hasAcceptedInvitation" = true
             AND "deletedAt" IS NULL
             AND "userId" IS NOT NULL"#,
    )
    .bind(project_id)
    .bind(&all_teams)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut teams_by_user: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (uid, tid) in member_rows {
        teams_by_user.entry(uid).or_default().push(tid);
    }
    let owner_ids: Vec<Uuid> = teams_by_user
        .into_iter()
        .filter(|(_, teams)| {
            teams.iter().any(|t| allow_teams.contains(t))
                && !teams.iter().any(|t| block_teams.contains(t))
        })
        .map(|(uid, _)| uid)
        .collect();
    if owner_ids.is_empty() {
        return Ok(Vec::new());
    }

    let emails: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT "email"
           FROM "User"
           WHERE "_id" = ANY($1::uuid[])
             AND "deletedAt" IS NULL
             AND "email" IS NOT NULL
             AND "email" <> ''"#,
    )
    .bind(&owner_ids)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;
    Ok(emails)
}

pub(super) async fn notify_owners_of_stopped_api_keys_and_scim(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    if !crate::billing_enabled(&deps.env) {
        return Ok(());
    }

    let env_pairs: Vec<(String, String)> = [
        "SUBSCRIPTION_PLAN_FREE",
        "SUBSCRIPTION_PLAN_GROWTH",
        "SUBSCRIPTION_PLAN_SCALE",
        "SUBSCRIPTION_PLAN_ENTERPRISE",
    ]
    .into_iter()
    .filter_map(|k| Some((k.to_string(), deps.env.get(k)?.to_string())))
    .collect();
    let plans = SubscriptionPlans::from_env(env_pairs);
    let now = Utc::now();

    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "projectId" FROM "ApiKey"
           WHERE "deletedAt" IS NULL AND "projectId" IS NOT NULL AND "expiresAt" > $1
           UNION
           SELECT "projectId" FROM "ProjectSCIM"
           WHERE "deletedAt" IS NULL AND "projectId" IS NOT NULL
           UNION
           SELECT "projectId" FROM "StatusPageSCIM"
           WHERE "deletedAt" IS NULL AND "projectId" IS NOT NULL"#,
    )
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let mail = deps.effective_mail_service();
    let dashboard_base = deps.public_base_url();
    let mut notified: usize = 0;

    for project_id in project_ids {
        let project_row = match sqlx::query(
            r#"SELECT "name", "paymentProviderPlanId"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        {
            Ok(Some(r)) => r,
            _ => continue,
        };
        let plan_id: Option<String> = project_row.try_get("paymentProviderPlanId").ok().flatten();
        let Some(plan_id) = plan_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let Ok(plan_name) = plans.plan_type(plan_id) else {
            continue;
        };
        let api_key_allowed = plans
            .is_feature_accessible_on_current_plan("Growth", plan_name)
            .unwrap_or(true);
        let scim_allowed = plans
            .is_feature_accessible_on_current_plan("Scale", plan_name)
            .unwrap_or(true);
        if api_key_allowed && scim_allowed {
            continue;
        }

        let api_keys_count: i64 = if !api_key_allowed {
            sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "ApiKey"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "expiresAt" > now()"#,
            )
            .bind(project_id)
            .fetch_one(&deps.pool)
            .await
            .unwrap_or(0)
        } else {
            0
        };
        let scim_count: i64 = if !scim_allowed {
            let p: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "ProjectSCIM"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_one(&deps.pool)
            .await
            .unwrap_or(0);
            let sp: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "StatusPageSCIM"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_one(&deps.pool)
            .await
            .unwrap_or(0);
            p + sp
        } else {
            0
        };

        if api_keys_count == 0 && scim_count == 0 {
            continue;
        }

        let owner_emails = match load_project_owner_emails(&deps.pool, project_id).await {
            Ok(emails) if !emails.is_empty() => emails,
            _ => continue,
        };

        let claimed_at = Utc::now();
        let claimed: Option<Uuid> = match sqlx::query_scalar(
            r#"WITH "updated" AS (
                   UPDATE "Project"
                   SET "planCutoffNoticeSentAt" = $1
                   WHERE "_id" = $2
                     AND "deletedAt" IS NULL
                     AND "planCutoffNoticeSentAt" IS NULL
                   RETURNING "_id"
               ) SELECT "_id" FROM "updated""#,
        )
        .bind(claimed_at)
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        {
            Ok(v) => v,
            Err(_) => continue,
        };
        if claimed.is_none() {
            continue;
        }

        let project_name: String = project_row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_else(|| "your project".to_string());
        let subject = match (api_keys_count > 0, scim_count > 0) {
            (true, true) => {
                format!("API keys stopped working and SCIM stopped adding people in {project_name}")
            }
            (true, false) => format!("API keys stopped working in {project_name}"),
            _ => format!("SCIM stopped adding people in {project_name}"),
        };

        let billing_url = format!(
            "{}/dashboard/{project_id}/settings/billing",
            dashboard_base.trim_end_matches('/')
        );
        let mut paragraphs = Vec::new();
        paragraphs.push(format!(
            "Your project {} is on the {} plan.",
            escape_html(&project_name),
            escape_html(plan_name)
        ));
        if api_keys_count > 0 {
            paragraphs.push(format!(
                "It has {api_keys_count} active API key(s) that require the Growth plan or higher."
            ));
        }
        if scim_count > 0 {
            paragraphs.push(format!(
                "It has {scim_count} active SCIM connection(s) that require the Scale plan or higher."
            ));
        }
        paragraphs.push(format!(
            "Nothing was deleted. Upgrade the project in Project Settings &gt; Billing and Invoices &gt; Billing and they work fully again as they are: <br/> <a href=\"{}\">{}</a>",
            escape_html(&billing_url),
            escape_html(&billing_url)
        ));
        paragraphs.push(
            "Project Owners get this email once, because the project was already below the required plan.".to_string(),
        );
        let message = paragraphs.join(" <br/> <br/> ");

        let mut delivered = 0usize;
        for email in &owner_emails {
            let mut vars = Map::new();
            vars.insert("subject".to_string(), Value::String(subject.clone()));
            vars.insert("message".to_string(), Value::String(message.clone()));
            let outgoing = OutgoingEmail {
                to_email: email.clone(),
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
            let opts = EmailSendOptions {
                timeout: Some(Duration::from_secs(60)),
                ..EmailSendOptions::default()
            };
            if mail.send(&outgoing, &opts).await.is_ok() {
                delivered += 1;
            }
        }

        if delivered == 0 {
            let _ = sqlx::query(
                r#"UPDATE "Project"
                   SET "planCutoffNoticeSentAt" = NULL
                   WHERE "_id" = $1 AND "planCutoffNoticeSentAt" = $2"#,
            )
            .bind(project_id)
            .bind(claimed_at)
            .execute(&deps.pool)
            .await;
        } else {
            notified += 1;
        }
    }

    tracing::info!("NotifyOwnersOfStoppedApiKeysAndScim: notified {notified} project(s).");
    Ok(())
}

// ============================================================================
// 10. RedactLatestIncomingRequests (#162)
// ============================================================================

pub(super) async fn redact_latest_incoming_requests(pool: &PgPool) -> Result<(), String> {
    redact_latest_incoming_requests_with_page_size(pool, PAGE_SIZE).await
}

/// Each request that was kept once is kept as it came from now on, beside a copy for the
/// monitor's readers that goes by its Keep request content.
pub(super) async fn redact_latest_incoming_requests_with_page_size(
    pool: &PgPool,
    page_size: i64,
) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut rewritten = 0;

    loop {
        let monitors: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Monitor"
               WHERE "incomingMonitorRequest" IS NOT NULL
                 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(page_size)
        .bind(after_id)
        .fetch_all(pool)
        .await
        .map_err(|err| err.to_string())?;
        rewritten += write_readers_copies_again(pool, &monitors).await;
        if (monitors.len() as i64) < page_size {
            break;
        }
        after_id = monitors.last().copied();
    }

    tracing::info!("RedactLatestIncomingRequests: rewrote {rewritten} monitor row(s).");
    Ok(())
}

// ============================================================================
// 11. MaskWebhookAddressesInLogs (#189)
// ============================================================================

pub(super) async fn mask_webhook_addresses_in_logs(pool: &PgPool) -> Result<(), String> {
    let ok = mask_all_webhook_addresses_in_logs(pool).await;
    tracing::info!(
        all_pages_masked = ok,
        "MaskWebhookAddressesInLogs completed."
    );
    Ok(())
}
