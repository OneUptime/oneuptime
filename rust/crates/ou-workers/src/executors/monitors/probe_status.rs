//! Probe disconnection grace and status-change notifications.

use super::affected_monitors::tell_owners_of_affected_monitors;
use super::probe_behind_notice::BehindNews;
use super::*;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::owner_events::date_for;
use crate::executors::owner_notifications::{
    build_whatsapp_payload, load_user_locale_prefs, resolve_project_owner_user_ids,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::queues::QueueName;
use crate::receiving_coverage::{ComesBack, ReceivingCoverage};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_model_hooks::probe_flags::{put_monitor_flags_right, refresh_monitors_of_probe};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::HashSet;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// How often the monitors' flags are compared with their probes.
const MONITOR_FLAGS_COMPARED_EVERY: StdDuration = StdDuration::from_secs(60 * 60);
/// The cache key that says they were, within that time.
const MONITOR_FLAGS_COMPARED_KEY: &str = "monitor-probe-flags-compared";

/// Whether the grace after OneUptime's own downtime has passed for `Probe:UpdateConnectionStatus`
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

impl ProbeFlipCandidate {
    pub(super) fn is_disconnected(&self) -> bool {
        self.new_status == "disconnected"
    }

    /// Its new status, as people read it.
    pub(super) fn status_label(&self) -> &'static str {
        if self.is_disconnected() {
            "Disconnected"
        } else {
            "Connected"
        }
    }

    /// Its name, as messages write it.
    pub(super) fn shown_name(&self) -> String {
        if self.name.trim().is_empty() {
            "Probe".to_string()
        } else {
            self.name.clone()
        }
    }
}

/// Tells the probe's owners, or the project's when it has none, that it connected or
/// disconnected, or that it is behind on its network devices, and since when: in their own time
/// zone and on their own clock.
pub(super) async fn notify_probe_owners_on_status_change(
    deps: &ExecutorDeps,
    probe: &ProbeFlipCandidate,
    behind: Option<&BehindNews>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let Some(project_id) = probe.project_id else {
        return Ok(());
    };
    if probe.is_global_probe && deps.billing_enabled {
        return Ok(());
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
    .await?;
    let has_explicit_owners = !explicit_users.is_empty();
    let owner_ids = if has_explicit_owners {
        explicit_users
    } else {
        resolve_project_owner_user_ids(&deps.pool, project_id).await?
    };
    if owner_ids.is_empty() {
        return Ok(());
    }

    let project_name: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await?;
    let project_name = project_name
        .flatten()
        .unwrap_or_else(|| "Project".to_string());

    let status = behind.map_or_else(|| probe.status_label(), |_| "Behind");
    let probe_name = probe.shown_name();
    let probe_description = if probe.description.trim().is_empty() {
        "No description provided".to_string()
    } else {
        probe.description.clone()
    };
    let view_probes_link = format!(
        "{}/dashboard/{project_id}/monitors/settings/probes/{}",
        deps.public_base_url(),
        probe.id
    );
    let since = behind.map_or(probe.last_alive.unwrap_or(now), |behind| behind.since);
    let sentence = format!("Probe {probe_name} is {status}.");
    let (sms, call) = match behind {
        Some(behind) => (
            format!("Probe {probe_name} is {status} {}", behind.in_an_sms),
            format!("{sentence} {}", behind.in_a_call),
        ),
        None => (sentence.clone(), sentence),
    };

    let notif_service = UserNotificationService::from_executor_deps(deps);
    for user_id in owner_ids {
        let prefs = load_user_locale_prefs(&deps.pool, user_id).await;
        let mut vars = Map::new();
        let mut set = |key: &str, value: String| {
            vars.insert(key.to_string(), Value::String(value));
        };
        set("title", format!("{probe_name} is {status}"));
        set("probeName", probe_name.clone());
        set("probeDescription", probe_description.clone());
        set("projectName", project_name.clone());
        set("probeStatus", status.to_string());
        set("lastAlive", date_for(since, &prefs));
        if let Some(behind) = behind {
            set("statusDetails", behind.in_an_email.clone());
        }
        set("viewProbesLink", view_probes_link.clone());
        if has_explicit_owners {
            set("isOwner", "true".to_string());
        }

        let req = SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_PROBE_STATUS_CHANGED_OWNER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: format!("[Probe {status}] {probe_name}"),
                is_subject_literal: true,
                template_type: Some("ProbeConnectionStatusChange.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: build_notification_sms(&sms),
            call_message: format!(
                "This is a message from OneUptime. {call} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
            ),
            push_title: format!("Probe {status}: {probe_name}"),
            push_body: format!(
                "Probe {probe_name} is {status} in {project_name}. Click to view details."
            ),
            push_url: Some(view_probes_link.clone()),
            whatsapp: Some(build_whatsapp_payload(
                WhatsAppTemplateId::ProbeStatusChangedOwnerNotification,
                &[
                    ("probe_name", probe_name.clone()),
                    ("probe_status", status.to_string()),
                    ("probe_link", view_probes_link.clone()),
                ],
            )),
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        };
        if let Err(err) = notif_service.start_user_notification(&req).await {
            tracing::warn!(
                probe_id = %probe.id,
                user_id = %user_id,
                error = %err,
                "Probe:UpdateConnectionStatus: owner notification failed"
            );
        }
    }
    Ok(())
}

/// Synchronizes `Probe.connectionStatus` (`'connected'` / `'disconnected'`) in both directions
/// using lowercase status values, discounts OneUptime's own downtime via
/// `ProbeConnectionDowntimeGrace` + `InstanceReceivingPeriod`, has the probe's monitors say
/// whether anything checks them still, notifies their owners and the probe's on real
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
    // Three minutes of the time OneUptime was receiving. While that cannot be read no probe is
    // called disconnected: the next run looks again (#17766).
    let coverage = ReceivingCoverage::new(deps.pool.clone());
    let cutoff_of =
        |comes_back| coverage.get_heartbeat_cutoff(PROBE_OFFLINE_AFTER_MINUTES, now, comes_back);
    let stale_cutoff = cutoff_of(ComesBack::SOON).await.map_err(failed)?;
    // One that was started while OneUptime was away registers when its pause is over, which is a
    // longer one in the releases before (#18698).
    let old_ones_cutoff = cutoff_of(ComesBack::of_release(None))
        .await
        .map_err(failed)?;
    let may_still_register = |row: &PgRow| {
        let release: Option<String> = row.try_get("reportedVersion").ok().flatten();
        let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
        ComesBack::of_release(release.as_deref()) != ComesBack::SOON
            && last_alive.is_some_and(|at| at > old_ones_cutoff)
    };

    let grace_secs = u64::try_from(PROBE_OFFLINE_AFTER_MINUTES.max(1))
        .unwrap_or(3)
        .saturating_mul(60);
    let can_disconnect =
        can_mark_probes_disconnected_in_cache(deps.cache.as_ref(), grace_secs).await;

    let to_disconnect: Vec<ProbeFlipCandidate> = if can_disconnect {
        sqlx::query(
            r#"SELECT "_id", "projectId", "name", "description",
                      "connectionStatus", "lastAlive", "reportedVersion",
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
        .filter(|row| !may_still_register(row))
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
    let mut has_failed_refresh = false;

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

        let refreshed =
            refresh_monitors_of_probe(&deps.pool, candidate.id, deps.billing_enabled).await;
        let changed_monitors = match refreshed {
            Ok(changed) => changed,
            Err(err) => {
                tracing::error!(
                    probe_id = %candidate.id,
                    error = %err,
                    "Probe:UpdateConnectionStatus: could not refresh the monitors of the probe"
                );
                has_failed_refresh = true;
                Vec::new()
            }
        };

        // Skip owner notifications for NULL -> anything (matches ProbeService.onBeforeUpdate).
        if let Some(prev) = candidate.previous_status.as_deref() {
            if !prev.eq_ignore_ascii_case(candidate.new_status) {
                any_real_transition = true;
                let told = [
                    tell_owners_of_affected_monitors(deps, &candidate, &changed_monitors).await,
                    notify_probe_owners_on_status_change(deps, &candidate, None, now).await,
                ];
                for err in told.into_iter().filter_map(Result::err) {
                    tracing::error!(
                        probe_id = %candidate.id,
                        error = %err,
                        "Probe:UpdateConnectionStatus: owner notification failed"
                    );
                }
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

    if !deadline.has_passed() {
        compare_monitor_flags(deps, has_failed_refresh).await;
    }

    Ok(updated_count)
}

/// Puts right the monitors whose flags a probe's change did not reach: what a server before this
/// one left, or one that stopped between the two. Every monitor is read for it, so it is done
/// once an hour, and in a run whose own refresh failed (`is_due`).
async fn compare_monitor_flags(deps: &ExecutorDeps, is_due: bool) {
    if !is_due {
        match deps.cache.get(MONITOR_FLAGS_COMPARED_KEY).await {
            Ok(None) => {}
            Ok(Some(_)) => return,
            Err(err) => {
                tracing::warn!(error = %err, "Probe:UpdateConnectionStatus: the cache did not say when the monitors' flags were compared last");
                return;
            }
        }
    }
    let kept = match put_monitor_flags_right(&deps.pool, deps.billing_enabled).await {
        Ok(put_right) => {
            if put_right > 0 {
                tracing::info!(
                    "Probe:UpdateConnectionStatus: {put_right} monitor(s) said something else than their probes, and were put right"
                );
            }
            deps.cache
                .set(
                    MONITOR_FLAGS_COMPARED_KEY,
                    "1".to_string(),
                    MONITOR_FLAGS_COMPARED_EVERY,
                )
                .await
        }
        Err(err) => {
            tracing::error!(error = %err, "Probe:UpdateConnectionStatus: could not compare the monitors' flags with their probes; the next run tries again");
            deps.cache.delete(MONITOR_FLAGS_COMPARED_KEY).await
        }
    };
    if let Err(err) = kept {
        tracing::warn!(error = %err, "Probe:UpdateConnectionStatus: could not keep when the monitors' flags were compared");
    }
}
