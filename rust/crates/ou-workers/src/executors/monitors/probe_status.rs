//! Probe disconnection grace, silence cutoff, and status-change notifications.

use super::*;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::owner_notifications::resolve_project_owner_user_ids;
use crate::executors::support::{failed, ExecutorDeps};
use crate::queues::QueueName;
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeSet, HashSet};
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// Checks the shared Redis/Valkey post-downtime grace window for `Probe:UpdateConnectionStatus`
/// (`ProbeConnectionDowntimeGrace.canMarkProbesDisconnected`). Fails open on cache error.
pub async fn can_mark_probes_disconnected_in_cache(
    cache: &dyn CacheBackend,
    grace_secs: u64,
) -> bool {
    can_mark_disconnected_in_cache(cache, PROBE_GRACE_NAMESPACE, grace_secs).await
}

/// [`can_mark_probes_disconnected_in_cache`] under the keys of `namespace`: a job of its own,
/// such as `Runner:UpdateLiveStatus` (`runner-connection-status`), keeps a grace of its own
/// (`new ProbeConnectionDowntimeGrace(window, namespace)`).
pub async fn can_mark_disconnected_in_cache(
    cache: &dyn CacheBackend,
    namespace: &str,
    grace_secs: u64,
) -> bool {
    let ticked_key = format!("{namespace}-ticked-recently");
    let grace_key = format!("{namespace}-disconnect-grace");
    let cooldown_key = format!("{namespace}-disconnect-grace-cooldown");

    let ticked_recently = match cache.get(&ticked_key).await {
        Ok(val) => val,
        Err(err) => {
            tracing::warn!(error = %err, "ProbeConnectionDowntimeGrace: cache unavailable, failing open");
            return true;
        }
    };

    if let Err(err) = cache
        .set(
            &ticked_key,
            "1".to_string(),
            StdDuration::from_secs(PROBE_GRACE_MISSED_TICK_SECS),
        )
        .await
    {
        tracing::warn!(error = %err, "ProbeConnectionDowntimeGrace: failed to refresh tick key");
        return true;
    }

    if ticked_recently.is_none() {
        let cooldown = match cache.get(&cooldown_key).await {
            Ok(val) => val,
            Err(_) => return true,
        };
        if cooldown.is_none() {
            let _ = cache
                .set(
                    &grace_key,
                    "1".to_string(),
                    StdDuration::from_secs(grace_secs.max(1)),
                )
                .await;
            let _ = cache
                .set(
                    &cooldown_key,
                    "1".to_string(),
                    StdDuration::from_secs(PROBE_GRACE_COOLDOWN_SECS.max(grace_secs)),
                )
                .await;
            return false;
        }
    }

    match cache.get(&grace_key).await {
        Ok(val) => val.is_none(),
        Err(_) => true,
    }
}

/// Computes the downtime-discounted silence cutoff from a set of receiving periods and
/// ingest-loss stretches (`ReceivingCoverage.getSilenceCutoff`, `#14425` Finding 1).
pub fn compute_receiving_silence_cutoff_from_periods(
    periods: &[(DateTime<Utc>, DateTime<Utc>)],
    loss_periods: &[(DateTime<Utc>, DateTime<Utc>)],
    silence_minutes: i64,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let now_ms = now.timestamp_millis();
    let receiving_ms = (silence_minutes.max(0)) * 60 * 1_000;
    let default_cutoff = DateTime::from_timestamp_millis(now_ms - receiving_ms).unwrap_or(now);

    let mut raw_gaps: Vec<(i64, i64)> = Vec::new();
    if !periods.is_empty() {
        let mut valid: Vec<(i64, i64)> = periods
            .iter()
            .map(|&(s, e)| {
                let sm = s.timestamp_millis();
                let em = e.timestamp_millis().max(sm).min(now_ms);
                (sm.min(em), em)
            })
            .collect();
        valid.sort_unstable_by_key(|(s, _)| *s);

        let mut merged: Vec<(i64, i64)> = Vec::new();
        for (s, e) in valid {
            if let Some(prev) = merged.last_mut() {
                if s - prev.1 <= RECEIVING_GAP_THRESHOLD_MS {
                    prev.1 = prev.1.max(e);
                    continue;
                }
            }
            merged.push((s, e));
        }

        for pair in merged.windows(2) {
            let prev_end = pair[0].1;
            let next_start = pair[1].0;
            if next_start > prev_end {
                raw_gaps.push((prev_end, next_start));
            }
            let grace_end = (next_start + RECEIVING_RECONNECT_GRACE_MS).min(now_ms);
            if grace_end > next_start {
                raw_gaps.push((next_start, grace_end));
            }
        }

        if let Some(&(_, last_end)) = merged.last() {
            if now_ms - last_end > RECEIVING_GAP_THRESHOLD_MS {
                let open_end = now_ms.min(last_end + RECEIVING_OPEN_GAP_MAX_TRUST_MS);
                if open_end > last_end {
                    raw_gaps.push((last_end, open_end));
                }
            }
        }
    }

    for &(s, e) in loss_periods {
        let sm = s.timestamp_millis();
        let em = e.timestamp_millis().min(now_ms);
        if em > sm {
            raw_gaps.push((sm, em));
        }
    }

    if raw_gaps.is_empty() {
        return default_cutoff;
    }

    // Merge overlapping/touching gaps using a sorted boundary sweep.
    let mut boundaries = BTreeSet::new();
    for &(s, e) in &raw_gaps {
        boundaries.insert(s);
        boundaries.insert(e);
    }
    let pts: Vec<i64> = boundaries.into_iter().collect();
    let mut normalized: Vec<(i64, i64)> = Vec::new();
    for pair in pts.windows(2) {
        let (ps, pe) = (pair[0], pair[1]);
        if raw_gaps.iter().any(|&(s, e)| s <= ps && e >= pe) {
            if let Some(prev) = normalized.last_mut() {
                if prev.1 == ps {
                    prev.1 = pe;
                    continue;
                }
            }
            normalized.push((ps, pe));
        }
    }

    let earliest_ms = now_ms - receiving_ms - RECEIVING_MAX_EXTENSION_MS;
    normalized.sort_unstable_by_key(|&(_, e)| std::cmp::Reverse(e));

    let mut cursor_ms = now_ms;
    let mut remaining_ms = receiving_ms;
    for (gs, ge) in normalized {
        if gs >= now_ms {
            continue;
        }
        let gap_end = ge.min(cursor_ms);
        if gap_end <= gs {
            continue;
        }
        let receiving_before = cursor_ms - gap_end;
        if receiving_before >= remaining_ms {
            break;
        }
        remaining_ms -= receiving_before;
        cursor_ms = gs;
        if cursor_ms - remaining_ms <= earliest_ms {
            return DateTime::from_timestamp_millis(earliest_ms).unwrap_or(default_cutoff);
        }
    }

    DateTime::from_timestamp_millis((cursor_ms - remaining_ms).max(earliest_ms))
        .unwrap_or(default_cutoff)
}

pub(super) async fn read_probe_stale_cutoff(pool: &PgPool, now: DateTime<Utc>) -> DateTime<Utc> {
    read_silence_cutoff(pool, now, PROBE_OFFLINE_AFTER_MINUTES).await
}

/// The moment a source silent since is silent for `silence_minutes` of the time OneUptime was
/// receiving (`ReceivingCoverage.getSilenceCutoff`): time OneUptime itself was down or behind
/// does not count against it. With no gap, `silence_minutes` ago.
pub(crate) async fn read_silence_cutoff(
    pool: &PgPool,
    now: DateTime<Utc>,
    silence_minutes: i64,
) -> DateTime<Utc> {
    let lookback_start = now - ChronoDuration::hours(25);
    let periods: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query(
        r#"SELECT "startedAt", "lastReceivingAt"
           FROM "InstanceReceivingPeriod"
           WHERE "deletedAt" IS NULL
             AND "lastReceivingAt" >= $1
             AND "startedAt" <= $2
           ORDER BY "startedAt" ASC
           LIMIT 2000"#,
    )
    .bind(lookback_start)
    .bind(now)
    .fetch_all(pool)
    .await
    .map(|rows| {
        rows.into_iter()
            .filter_map(|r| {
                let s: DateTime<Utc> = r.try_get("startedAt").ok()?;
                let e: DateTime<Utc> = r.try_get("lastReceivingAt").ok()?;
                Some((s, e))
            })
            .collect()
    })
    .unwrap_or_default();

    let loss_periods: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query(
        r#"SELECT "startedAt", "lastLostAt"
           FROM "InstanceIngestLossPeriod"
           WHERE "deletedAt" IS NULL
             AND "lastLostAt" >= $1
             AND "startedAt" <= $2
           ORDER BY "startedAt" ASC
           LIMIT 2000"#,
    )
    .bind(lookback_start)
    .bind(now)
    .fetch_all(pool)
    .await
    .map(|rows| {
        rows.into_iter()
            .filter_map(|r| {
                let s: DateTime<Utc> = r.try_get("startedAt").ok()?;
                let e: DateTime<Utc> = r.try_get("lastLostAt").ok()?;
                Some((s, e))
            })
            .collect()
    })
    .unwrap_or_default();

    compute_receiving_silence_cutoff_from_periods(&periods, &loss_periods, silence_minutes, now)
}

#[derive(Debug, Clone)]
pub(super) struct ProbeFlipCandidate {
    pub(super) id: Uuid,
    pub(super) project_id: Option<Uuid>,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) previous_status: Option<String>,
    pub(super) last_alive: Option<DateTime<Utc>>,
    pub(super) is_global_probe: bool,
    pub(super) new_status: &'static str,
}

pub(super) async fn notify_probe_owners_on_status_change(
    deps: &ExecutorDeps,
    probe: &ProbeFlipCandidate,
    now: DateTime<Utc>,
) {
    let Some(project_id) = probe.project_id else {
        return;
    };
    if probe.is_global_probe && deps.billing_enabled {
        return;
    }

    // Resolve explicit probe owners (ProbeOwnerUser + ProbeOwnerTeam -> TeamMember),
    // falling back to ProjectOwner users if the probe has no explicit owners.
    let explicit_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId"
           FROM (
               SELECT "userId" FROM "ProbeOwnerUser"
               WHERE "probeId" = $1 AND "deletedAt" IS NULL
               UNION
               SELECT tm."userId"
               FROM "ProbeOwnerTeam" pot
               INNER JOIN "TeamMember" tm ON tm."teamId" = pot."teamId"
               WHERE pot."probeId" = $1
                 AND pot."deletedAt" IS NULL
                 AND tm."deletedAt" IS NULL
                 AND COALESCE(tm."hasAcceptedInvitation", FALSE) = TRUE
           ) owners"#,
    )
    .bind(probe.id)
    .fetch_all(&deps.pool)
    .await
    .unwrap_or_default();

    let (owner_ids, has_explicit_owners) = if !explicit_users.is_empty() {
        (explicit_users, true)
    } else {
        let project_owners = resolve_project_owner_user_ids(&deps.pool, project_id)
            .await
            .unwrap_or_default();
        (project_owners, false)
    };

    if owner_ids.is_empty() {
        return;
    }

    let project_name: String = sqlx::query_scalar(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .ok()
    .flatten()
    .unwrap_or_else(|| "Project".to_string());

    let status_label = if probe.new_status == "connected" {
        "Connected"
    } else {
        "Disconnected"
    };
    let probe_name = if probe.name.trim().is_empty() {
        "Probe".to_string()
    } else {
        probe.name.clone()
    };
    let probe_description = if probe.description.trim().is_empty() {
        "No description provided".to_string()
    } else {
        probe.description.clone()
    };
    let view_probes_link = format!(
        "{}/dashboard/{}/settings/probes/{}",
        deps.public_base_url(),
        project_id,
        probe.id
    );
    let last_alive_str = probe.last_alive.unwrap_or(now).to_rfc3339();
    let subject = format!("[Probe {status_label}] {probe_name}");

    let notif_service = UserNotificationService::from_executor_deps(deps);
    for user_id in owner_ids {
        let mut vars = Map::new();
        vars.insert(
            "title".to_string(),
            Value::String(format!("{probe_name} is {status_label}")),
        );
        vars.insert("probeName".to_string(), Value::String(probe_name.clone()));
        vars.insert(
            "probeDescription".to_string(),
            Value::String(probe_description.clone()),
        );
        vars.insert(
            "projectName".to_string(),
            Value::String(project_name.clone()),
        );
        vars.insert(
            "probeStatus".to_string(),
            Value::String(status_label.to_string()),
        );
        vars.insert(
            "lastAlive".to_string(),
            Value::String(last_alive_str.clone()),
        );
        vars.insert(
            "viewProbesLink".to_string(),
            Value::String(view_probes_link.clone()),
        );
        if has_explicit_owners {
            vars.insert("isOwner".to_string(), Value::String("true".to_string()));
        }

        let sms_message = format!("Probe {probe_name} is {status_label}.");
        let call_message = format!(
            "This is a message from OneUptime. Probe {probe_name} is {status_label}. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        );
        let req = SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_PROBE_STATUS_CHANGED_OWNER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("ProbeConnectionStatusChange.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: sms_message.clone(),
            call_message,
            push_title: subject.clone(),
            push_body: sms_message,
            push_url: Some(view_probes_link.clone()),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        };
        if let Err(err) = notif_service.send_user_notification(&req).await {
            tracing::warn!(
                probe_id = %probe.id,
                user_id = %user_id,
                error = %err,
                "Probe:UpdateConnectionStatus: owner notification failed"
            );
        }
    }
}

/// Synchronizes `Probe.connectionStatus` (`'connected'` / `'disconnected'`) in both directions
/// using lowercase status values, discounts OneUptime's own downtime via
/// `ProbeConnectionDowntimeGrace` + `InstanceReceivingPeriod`, notifies probe owners on real
/// transitions (`connected` <-> `disconnected`, skipping `NULL -> anything`), and triggers
/// `ProbeStatusMonitor:CheckProbeStatus` (`#14425` Finding 1).
pub(super) async fn update_probe_connection_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let stale_cutoff = read_probe_stale_cutoff(&deps.pool, now).await;

    // Only enforce the Valkey post-downtime grace window when a shared Valkey backend is
    // configured (matching Node's Redis-backed ProbeConnectionDowntimeGrace; fails open otherwise).
    let can_disconnect = if let Some(valkey) = &deps.valkey {
        let grace_secs = u64::try_from(PROBE_OFFLINE_AFTER_MINUTES.max(1))
            .unwrap_or(3)
            .saturating_mul(60);
        can_mark_probes_disconnected_in_cache(valkey.as_ref(), grace_secs).await
    } else {
        true
    };

    let to_disconnect: Vec<ProbeFlipCandidate> = if can_disconnect {
        sqlx::query(
            r#"SELECT "_id", "projectId", "name", "description",
                      "connectionStatus", "lastAlive",
                      COALESCE("isGlobalProbe", FALSE) AS "isGlobalProbe"
               FROM "Probe"
               WHERE "deletedAt" IS NULL
                 AND ("lastAlive" IS NULL OR "lastAlive" <= $1)
                 AND ("connectionStatus" IS NULL OR "connectionStatus" <> 'disconnected')
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(stale_cutoff)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?
        .into_iter()
        .filter_map(|row| {
            Some(ProbeFlipCandidate {
                id: row.try_get("_id").ok()?,
                project_id: row.try_get("projectId").ok().flatten(),
                name: row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                description: row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                previous_status: row.try_get("connectionStatus").ok().flatten(),
                last_alive: row.try_get("lastAlive").ok().flatten(),
                is_global_probe: row.try_get("isGlobalProbe").ok().unwrap_or(false),
                new_status: "disconnected",
            })
        })
        .collect()
    } else {
        tracing::debug!(
            "Probe:UpdateConnectionStatus is in its post-downtime grace period - not marking any probe disconnected yet"
        );
        Vec::new()
    };

    // Connected flips never wait on downtime grace: a probe that is reporting is reporting.
    let to_connect: Vec<ProbeFlipCandidate> = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "description",
                  "connectionStatus", "lastAlive",
                  COALESCE("isGlobalProbe", FALSE) AS "isGlobalProbe"
           FROM "Probe"
           WHERE "deletedAt" IS NULL
             AND "lastAlive" > $1
             AND ("connectionStatus" IS NULL OR "connectionStatus" <> 'connected')
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(stale_cutoff)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?
    .into_iter()
    .filter_map(|row| {
        Some(ProbeFlipCandidate {
            id: row.try_get("_id").ok()?,
            project_id: row.try_get("projectId").ok().flatten(),
            name: row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default(),
            description: row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default(),
            previous_status: row.try_get("connectionStatus").ok().flatten(),
            last_alive: row.try_get("lastAlive").ok().flatten(),
            is_global_probe: row.try_get("isGlobalProbe").ok().unwrap_or(false),
            new_status: "connected",
        })
    })
    .collect();

    let to_connect_ids: HashSet<Uuid> = to_connect.iter().map(|p| p.id).collect();
    let mut flips: Vec<ProbeFlipCandidate> = to_disconnect
        .into_iter()
        .filter(|p| !to_connect_ids.contains(&p.id))
        .collect();
    flips.extend(to_connect);

    let mut updated_count = 0u64;
    let mut any_real_transition = false;

    for candidate in flips {
        if deadline.has_passed() {
            break;
        }
        let res = sqlx::query(
            r#"UPDATE "Probe"
               SET "connectionStatus" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "connectionStatus" IS DISTINCT FROM $2"#,
        )
        .bind(candidate.id)
        .bind(candidate.new_status)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if res.rows_affected() == 0 {
            continue;
        }
        updated_count = updated_count.saturating_add(1);

        // Skip owner notifications for NULL -> anything (matches ProbeService.onBeforeUpdate).
        if let Some(prev) = candidate.previous_status.as_deref() {
            if !prev.eq_ignore_ascii_case(candidate.new_status) {
                any_real_transition = true;
                notify_probe_owners_on_status_change(deps, &candidate, now).await;
            }
        }
    }

    if any_real_transition {
        let queue = PgJobQueue::new(deps.pool.clone());
        let job = EnqueueJob::new(
            QueueName::Worker.as_str(),
            json!({
                "jobName": CHECK_PROBE_STATUS_JOB_NAME,
                "data": {}
            }),
        );
        let _ = queue.enqueue(&job).await;
    }

    Ok(updated_count)
}
