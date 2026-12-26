//! Says in the server's log which Enterprise Edition features stop with the license and which
//! resume, and whose SCIM team locks are lifted then: the guides send an administrator there
//! for both (Node's `EnterpriseEdition.recordFeatureStateChange`, `RelaxedScimTeamLocksReport`).
//!
//! Whoever asks whether a feature works is answered from the license as this process read it last
//! ([`super::LicensedFeatures`]). It is read again here every minute, so a license that ends, or
//! that is activated through another process, counts in this one within a minute.

use std::future::Future;
use std::time::Duration;

use sqlx::PgPool;
use tokio::time::MissedTickBehavior;

use super::{is_feature_active, license_snapshot, EnterpriseLicenseSnapshot, LicensingRelay};

/// How often the license is looked at.
const LOOKS_EVERY: Duration = Duration::from_secs(60);

/// SCIM, as a license names it.
const SCIM: &str = "scim";

/// The features that stop with the license, as it names them and as the log does.
const STOP_WITH_THE_LICENSE: [(&str, &str); 7] = [
    (SCIM, "SCIM provisioning"),
    ("audit-logs", "audit logging"),
    ("telemetry-retention", "retention overrides"),
    (
        "status-page-branding",
        "removing Powered by OneUptime from status pages",
    ),
    ("backups", "scheduled backups"),
    (
        "custom-notification-channels",
        "custom notification channels",
    ),
    ("help-and-support", "help and support settings"),
];

/// Starts to look at this server's license, until `shutdown`. The Community Edition has none: it
/// says once which team locks of an Enterprise server it does not keep. With billing on the
/// plans decide, and no license ends.
pub(crate) fn watch(
    is_enterprise: bool,
    billing_enabled: bool,
    licensing: LicensingRelay,
    pool: PgPool,
    shutdown: impl Future<Output = ()> + Send + 'static,
) {
    if is_enterprise && billing_enabled {
        return;
    }
    tokio::spawn(async move {
        if !is_enterprise {
            say_team_locks(&pool, TeamLocks::NotOnCommunity).await;
            return;
        }
        let mut told = Told::new(pool);
        let mut looks = tokio::time::interval(LOOKS_EVERY);
        looks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => return,
                _ = looks.tick() => {}
            }
            if let Some(license) = license_snapshot(licensing.get()).await {
                told.look(&license).await;
            }
        }
    });
}

/// What the log was told of the license.
struct Told {
    pool: PgPool,
    /// The features that stopped. All work until a license is known not to cover them.
    stopped: Vec<&'static str>,
}

impl Told {
    fn new(pool: PgPool) -> Self {
        Self {
            pool,
            stopped: Vec::new(),
        }
    }

    /// Says what stopped with `license` and what resumed since the last look.
    async fn look(&mut self, license: &EnterpriseLicenseSnapshot) {
        let (mut stopped, mut resumed, mut team_locks) = (Vec::new(), Vec::new(), None);
        for (feature, name) in STOP_WITH_THE_LICENSE {
            let works = is_feature_active(false, Some(license), feature);
            let worked = !self.stopped.contains(&feature);
            if works == worked {
                continue;
            }
            if works {
                self.stopped.retain(|stopped| *stopped != feature);
                resumed.push(name);
            } else {
                self.stopped.push(feature);
                stopped.push(name);
            }
            if feature == SCIM {
                team_locks = Some(if works {
                    TeamLocks::Back
                } else {
                    TeamLocks::Lifted
                });
            }
        }
        if !stopped.is_empty() {
            tracing::warn!(
                operator_notice = true,
                "{}",
                stopped_line(&stopped, license)
            );
        }
        if !resumed.is_empty() {
            let have = if resumed.len() == 1 {
                "it has"
            } else {
                "they have"
            };
            tracing::info!(
                operator_notice = true,
                "The OneUptime Enterprise license covers {} again: {have} resumed.",
                listed(&resumed)
            );
        }
        if let Some(team_locks) = team_locks {
            say_team_locks(&self.pool, team_locks).await;
        }
    }
}

/// The line for the features `names`, which `license` does not cover.
fn stopped_line(names: &[&str], license: &EnterpriseLicenseSnapshot) -> String {
    let what = listed(names);
    let (has, it, them) = if names.len() == 1 {
        ("has", "it", "it")
    } else {
        ("have", "they", "them")
    };
    let why = if license.is_usable() {
        format!(
            "The OneUptime Enterprise license does not include {what}: {it} {has} stopped until a license that includes {them} is activated."
        )
    } else {
        format!(
            "The OneUptime Enterprise license has lapsed (status: {}): {what} {has} stopped until a license is activated.",
            license.status.as_str()
        )
    };
    let status = license
        .message
        .as_deref()
        .filter(|message| !message.is_empty())
        .map(|message| format!(" License status: {message}"))
        .unwrap_or_default();
    format!("{why}{status} A master admin can activate or renew the license on Settings > License in the Admin Dashboard.")
}

/// `names` as a sentence lists them: "a", "a and b", "a, b and c".
fn listed<S: std::borrow::Borrow<str>>(names: &[S]) -> String {
    match names {
        [] => String::new(),
        [name] => name.borrow().to_string(),
        [first @ .., last] => format!("{} and {}", first.join(", "), last.borrow()),
    }
}

/// What became of the team locks: while a project's SCIM Push Groups is on, only its identity
/// provider changes its teams (`ou_model_hooks::scim_team_locks`).
#[derive(Debug, Clone, Copy)]
enum TeamLocks {
    /// The Community Edition has no SCIM.
    NotOnCommunity,
    /// The license stopped covering SCIM.
    Lifted,
    /// It covers SCIM again.
    Back,
}

/// Says which projects' team locks are lifted, or back. Nothing when no project has any.
async fn say_team_locks(pool: &PgPool, team_locks: TeamLocks) {
    let (count, projects) = match projects_with_push_groups(pool).await {
        Ok((0, _)) => return,
        Ok(found) => found,
        Err(error) => {
            tracing::error!(%error, "Could not read which projects have SCIM Push Groups on, to say what became of their team locks.");
            return;
        }
    };
    let more = count.saturating_sub(projects.len() as u64);
    let ids = if more == 0 {
        listed(&projects)
    } else {
        format!("{} and {more} more", projects.join(", "))
    };
    let lifted = format!(
        "Not enforced: {count} project(s) with SCIM Push Groups on, whose teams can be edited in OneUptime again (project ids: {ids})."
    );
    match team_locks {
        TeamLocks::NotOnCommunity => tracing::warn!(
            operator_notice = true,
            "Community Edition: this server has SCIM team locks from an Enterprise Edition install that it does not enforce, because SCIM provisioning is part of the OneUptime Enterprise Edition. {lifted} The settings are kept unchanged and are enforced again when this server runs the Enterprise Edition image with a valid license, or in its trial or grace period."
        ),
        TeamLocks::Lifted => tracing::warn!(
            operator_notice = true,
            "OneUptime Enterprise license lapsed: this server has SCIM team locks that it no longer enforces, because SCIM provisioning has stopped until a license that includes it is activated. {lifted} The settings are kept unchanged and are enforced again as soon as a license is activated, without a restart."
        ),
        TeamLocks::Back => tracing::info!(
            operator_notice = true,
            "The OneUptime Enterprise license covers SCIM provisioning again, so its team locks are enforced again: {count} project(s) with SCIM Push Groups on, whose teams their identity provider manages (project ids: {ids})."
        ),
    }
}

/// How many projects have SCIM Push Groups on, and the first twenty of them.
async fn projects_with_push_groups(pool: &PgPool) -> Result<(u64, Vec<String>), sqlx::Error> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT "projectId"::text, COUNT(*) OVER ()
             FROM "ProjectSCIM"
            WHERE "enablePushGroups" AND "deletedAt" IS NULL
            GROUP BY "projectId"
            ORDER BY MIN("createdAt"), "projectId"
            LIMIT 20"#,
    )
    .fetch_all(pool)
    .await?;
    let count = rows.first().map_or(0, |(_, count)| count.unsigned_abs());
    Ok((
        count,
        rows.into_iter().map(|(project, _)| project).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::licensing::{EnterpriseLicenseFeatures, EnterpriseLicenseStatus};
    use ou_testkit::{or_skip, CapturedLog};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const OKTA: &str = "00000000-0000-4000-8000-00000000000a";
    const ENTRA: &str = "00000000-0000-4000-8000-00000000000b";
    const WITHOUT_PUSH_GROUPS: &str = "00000000-0000-4000-8000-00000000000c";

    fn license(status: EnterpriseLicenseStatus, features: &[&str]) -> EnterpriseLicenseSnapshot {
        EnterpriseLicenseSnapshot {
            status,
            features: EnterpriseLicenseFeatures::Listed(
                features.iter().map(ToString::to_string).collect(),
            ),
            grace_ends_at: Some(chrono::Utc::now() + chrono::Duration::days(3)),
            ..EnterpriseLicenseSnapshot::missing(Some("It ended on 1 May 2026."))
        }
    }

    /// The lines that are written for the operator while `work` goes on.
    async fn lines_of(work: impl Future<Output = ()>) -> Vec<String> {
        let log = CapturedLog::default();
        let listening = log.listen();
        work.await;
        drop(listening);
        let mark = " operator_notice=true";
        let lines = log.lines();
        lines
            .iter()
            .filter_map(|line| line.strip_suffix(mark))
            .map(str::to_string)
            .collect()
    }

    /// Two projects with SCIM Push Groups on, one of them with two configurations, and one with
    /// SCIM alone.
    async fn configure_scim(pool: &PgPool) -> TestResult {
        for (project, slug) in [(OKTA, "a"), (ENTRA, "b"), (WITHOUT_PUSH_GROUPS, "c")] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $2, $2)"#,
            )
            .bind(project)
            .bind(slug)
            .execute(pool)
            .await?;
        }
        for (project, pushes_groups, minute) in [
            (OKTA, true, 1),
            (ENTRA, true, 2),
            (OKTA, true, 3),
            (WITHOUT_PUSH_GROUPS, false, 4),
        ] {
            sqlx::query(
                r#"INSERT INTO "ProjectSCIM" ("version", "projectId", "name", "bearerToken", "enablePushGroups", "createdAt")
                   VALUES (1, $1::uuid, 'SCIM', 'token', $2, '2026-01-01'::timestamptz + make_interval(mins => $3))"#,
            )
            .bind(project)
            .bind(pushes_groups)
            .bind(minute)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_license_that_ends_and_one_that_comes_back_are_in_the_log_once() -> TestResult {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        configure_scim(&pool).await?;
        let mut told = Told::new(pool);
        let valid = license(EnterpriseLicenseStatus::Valid, &["*"]);
        assert!(lines_of(told.look(&valid)).await.is_empty());

        let ended = license(EnterpriseLicenseStatus::Expired, &["*"]);
        assert_eq!(
            lines_of(told.look(&ended)).await,
            [
                "WARN The OneUptime Enterprise license has lapsed (status: expired): SCIM provisioning, audit logging, retention overrides, removing Powered by OneUptime from status pages, scheduled backups, custom notification channels and help and support settings have stopped until a license is activated. License status: It ended on 1 May 2026. A master admin can activate or renew the license on Settings > License in the Admin Dashboard.".to_string(),
                format!("WARN OneUptime Enterprise license lapsed: this server has SCIM team locks that it no longer enforces, because SCIM provisioning has stopped until a license that includes it is activated. Not enforced: 2 project(s) with SCIM Push Groups on, whose teams can be edited in OneUptime again (project ids: {OKTA} and {ENTRA}). The settings are kept unchanged and are enforced again as soon as a license is activated, without a restart."),
            ]
        );
        assert!(lines_of(told.look(&ended)).await.is_empty());

        // One that covers less brings back what it covers.
        let smaller = license(EnterpriseLicenseStatus::Valid, &["scim"]);
        assert_eq!(
            lines_of(told.look(&smaller)).await,
            [
                "INFO The OneUptime Enterprise license covers SCIM provisioning again: it has resumed.".to_string(),
                format!("INFO The OneUptime Enterprise license covers SCIM provisioning again, so its team locks are enforced again: 2 project(s) with SCIM Push Groups on, whose teams their identity provider manages (project ids: {OKTA} and {ENTRA})."),
            ]
        );
        let without_scim = license(EnterpriseLicenseStatus::Valid, &["audit-logs"]);
        let lines = lines_of(told.look(&without_scim)).await;
        assert!(lines[0].starts_with("WARN The OneUptime Enterprise license does not include SCIM provisioning: it has stopped until a license that includes it is activated."), "{lines:?}");
        assert_eq!(
            lines[1],
            "INFO The OneUptime Enterprise license covers audit logging again: it has resumed."
        );
        assert!(
            lines[2].contains("this server has SCIM team locks that it no longer enforces"),
            "{lines:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_community_edition_says_whose_team_locks_it_does_not_keep() -> TestResult {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        // Where nobody has SCIM there is nothing to say.
        let lifted = || say_team_locks(&pool, TeamLocks::NotOnCommunity);
        assert!(lines_of(lifted()).await.is_empty());
        configure_scim(&pool).await?;
        assert_eq!(
            lines_of(lifted()).await,
            [format!("WARN Community Edition: this server has SCIM team locks from an Enterprise Edition install that it does not enforce, because SCIM provisioning is part of the OneUptime Enterprise Edition. Not enforced: 2 project(s) with SCIM Push Groups on, whose teams can be edited in OneUptime again (project ids: {OKTA} and {ENTRA}). The settings are kept unchanged and are enforced again when this server runs the Enterprise Edition image with a valid license, or in its trial or grace period.")]
        );
        Ok(())
    }

    #[test]
    fn a_line_names_as_many_as_there_are() {
        assert_eq!(listed::<&str>(&[]), "");
        assert_eq!(listed(&["a"]), "a");
        assert_eq!(listed(&["a", "b"]), "a and b");
        assert_eq!(listed(&["a", "b", "c"]), "a, b and c");
    }
}
