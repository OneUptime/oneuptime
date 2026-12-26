//! `AI:EvaluateAdaptiveAutonomy`: a rule whose fixes stopped helping asks for approval again,
//! and its owners and its incident's feed are told; a rule whose fixes people approve and that
//! help is kept as ready to stop asking; a detector people keep dismissing is held to a higher
//! bar; and a sweep that runs out of time goes on from where it stopped.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_ai::adaptive_autonomy::{evaluate_all, AutonomyReport, AutonomyServices};
use ou_ai::owner_notices;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_model_hooks::feed::YELLOW_500;
use ou_notifications::test_mail::TestMail;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{Entry, TestResult, World};

/// A world whose rules are evaluated, with the cache that remembers, and the workers' jobs that
/// email the owners.
struct Autonomy {
    world: World,
    services: AutonomyServices,
    cache: Arc<LocalCacheBackend>,
    jobs: DomainExecutorRegistry,
    mail: TestMail,
}

impl Autonomy {
    async fn new() -> TestResult<Option<Self>> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let services = AutonomyServices {
            pool: world.pool.clone(),
            db: Arc::clone(&world.services.db),
            cache: cache.clone(),
            dashboard_url: "https://oneuptime.test/dashboard".to_string(),
        };
        let mail = TestMail::default();
        let db = Arc::clone(&world.services.db);
        let deps = ExecutorDeps::new(world.pool.clone(), Arc::clone(&db), cache.clone())
            .with_mail_service(mail.service(db));
        let mut jobs = DomainExecutorRegistry::ported_only();
        owner_notices::register_executors(&mut jobs, &deps);
        Ok(Some(Self {
            world,
            services,
            cache,
            jobs,
            mail,
        }))
    }

    /// Tells the owners what they are owed now: how many notices could not be told.
    async fn tell_owners(&self) -> TestResult<usize> {
        Ok(run_owed_notices(&self.jobs, &self.world.pool).await?.len())
    }

    async fn sweep(&self, now: DateTime<Utc>) -> TestResult<AutonomyReport> {
        Ok(evaluate_all(&self.services, now, &|| true).await?)
    }

    /// The value kept under `key`.
    async fn kept(&self, key: &str) -> TestResult<Value> {
        let kept = self.cache.get(key).await?.ok_or(format!("no {key}"))?;
        Ok(serde_json::from_str(&kept)?)
    }

    /// An owner of the project.
    async fn owner(&self, email: &str) -> TestResult {
        let slug = Uuid::new_v4().simple().to_string();
        let user: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "User" (version, email, slug) VALUES (1, $1, $2) RETURNING "_id""#,
        )
        .bind(email)
        .bind(&slug)
        .fetch_one(&self.world.pool)
        .await?;
        sqlx::query(
            r#"WITH team AS (
                   INSERT INTO "Team" (version, "projectId", name, slug)
                   VALUES (1, $1, 'Owners', $3) RETURNING "_id"
               ), permission AS (
                   INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission,
                       "isBlockPermission")
                   SELECT 1, $1, "_id", 'ProjectOwner', FALSE FROM team
               )
               INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               SELECT 1, $1, "_id", $2, TRUE FROM team"#,
        )
        .bind(self.world.project_id)
        .bind(user)
        .bind(&slug)
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    /// `count` fixes of `rule` for the incident that were judged `verification`, an hour apart,
    /// the last an hour before `before`.
    async fn fixes(
        &self,
        rule: Uuid,
        count: i32,
        status: &str,
        verification: Option<&str>,
        before: DateTime<Utc>,
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
                   "autoRemediationRuleId", "suggestionType", "status", "executionMode",
                   "verificationStatus", "createdAt", "verificationCompletedAt")
               SELECT 1, $1, $2, $3, 'Runbook', $4, 'FullAuto', $5,
                      $6 - hours * interval '1 hour' - interval '10 minutes',
                      CASE WHEN $5 IS NULL THEN NULL ELSE $6 - hours * interval '1 hour' END
               FROM generate_series(1, $7) hours"#,
        )
        .bind(self.world.project_id)
        .bind(self.world.incident_id)
        .bind(rule)
        .bind(status)
        .bind(verification)
        .bind(before)
        .bind(count)
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    async fn mode_of(&self, rule: Uuid) -> TestResult<String> {
        Ok(sqlx::query_scalar(
            r#"SELECT "executionMode" FROM "AutoRemediationRule" WHERE "_id" = $1"#,
        )
        .bind(rule)
        .fetch_one(&self.world.pool)
        .await?)
    }
}

#[tokio::test]
async fn a_rule_whose_fixes_stopped_helping_asks_again_and_everybody_is_told() -> TestResult {
    let autonomy = ou_testkit::or_skip!(Autonomy::new().await?);
    let world = &autonomy.world;
    autonomy.owner("owner@oneuptime.test").await?;
    let runbook = world.runbook("Restart checkout").await?;
    let rule = world
        .runbook_rule("Incident", "Restart <checkout>", runbook, false)
        .await?;
    let helps = world
        .runbook_rule("Incident", "Clear the cache", runbook, false)
        .await?;
    let now = Utc::now();
    autonomy
        .fixes(rule, 3, "AutoExecuted", Some("Failed"), now)
        .await?;
    autonomy
        .fixes(helps, 3, "AutoExecuted", Some("Verified"), now)
        .await?;
    autonomy
        .fixes(helps, 2, "AutoExecuted", Some("Failed"), now)
        .await?;

    // Three failures are too few to judge it by, and three in five is enough to help.
    assert_eq!(autonomy.sweep(now).await?.turned_down, 0);

    autonomy
        .fixes(rule, 1, "Approved", Some("Failed"), now)
        .await?;
    autonomy
        .fixes(
            rule,
            1,
            "Approved",
            Some("Verified"),
            now - Duration::hours(6),
        )
        .await?;
    let report = autonomy.sweep(now).await?;
    assert_eq!((report.projects, report.turned_down), (1, 1));
    assert_eq!(autonomy.mode_of(rule).await?, "Suggest");
    assert_eq!(autonomy.mode_of(helps).await?, "FullAuto");

    // The mail server is away, so the owners are told by the next run.
    autonomy.mail.refuse(1);
    assert_eq!(autonomy.tell_owners().await?, 1);
    assert!(autonomy.mail.taken().is_empty());
    assert_eq!(autonomy.tell_owners().await?, 0);
    assert_eq!(
        autonomy.mail.taken(),
        [(
            "owner@oneuptime.test".to_string(),
            "[OneUptime AI · Shop] Auto-remediation rule \"Restart <checkout>\" demoted to approval-required (20% verified)".to_string()
        )]
    );
    let page = format!(
        "https://oneuptime.test/dashboard/{}/incidents/ai/settings",
        world.project_id
    );
    let emails = autonomy.mail.bodies();
    let [email] = &emails[..] else {
        return Err(format!("one email was expected: {emails:?}").into());
    };
    let says = format!("OneUptime AI automatically switched rule &quot;Restart &lt;checkout&gt;&quot; from FullAuto to Suggest (approval required) because its rolling 30-day verified-fixed rate dropped to 20% (1 verified, 4 failed across 5 settled runs), below the 60% safety floor. Future matches will propose fixes for one-click approval until an admin reviews the rule and re-enables autonomous execution. <br/> <br/> Review AI rule settings here: <a href=\"{page}\">{page}</a>");
    assert!(email.contains(&says), "{email} does not say {says}");

    let feed = world.incident_feed().await?;
    let [Entry {
        event_type,
        markdown,
        color,
    }] = &feed[..]
    else {
        return Err(format!("one entry was expected: {feed:?}").into());
    };
    assert_eq!(
        (event_type.as_str(), color.as_str()),
        ("AutoRemediation", YELLOW_500)
    );
    for line in [
        "**Adaptive Autonomy Policy: Rule Demoted to Approval Required**".to_string(),
        format!("- **Rule:** Restart \\<checkout> (`{rule}`)"),
        "- **Rolling verified-fixed rate (30d):** 20% (1/5 verified, 4 failed)".to_string(),
        "- **Recent consecutive failures:** 4".to_string(),
    ] {
        assert!(markdown.contains(&line), "{markdown} does not say {line}");
    }
    // The incident's channels are not told: nothing changed for it.
    assert_eq!(world.channels.posted().len(), 0);

    // A person lets it fix without asking again: the old failures count no more.
    sqlx::query(
        r#"UPDATE "AutoRemediationRule" SET "executionMode" = 'FullAuto', "updatedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(rule)
    .bind(now + Duration::hours(1))
    .execute(&world.pool)
    .await?;
    let two_days_later = now + Duration::days(2);
    assert_eq!(autonomy.sweep(two_days_later).await?.turned_down, 0);
    autonomy
        .fixes(rule, 5, "AutoExecuted", Some("Failed"), two_days_later)
        .await?;
    assert_eq!(autonomy.sweep(two_days_later).await?.turned_down, 1);
    // Somebody lets it fix again before the owners could be told: they are not told late.
    sqlx::query(
        r#"UPDATE "AutoRemediationRule" SET "executionMode" = 'FullAuto' WHERE "_id" = $1"#,
    )
    .bind(rule)
    .execute(&world.pool)
    .await?;
    assert_eq!(autonomy.tell_owners().await?, 0);
    assert_eq!(autonomy.mail.taken().len(), 1);
    let state = autonomy
        .kept(&format!(
            "ai-adaptive-rule-state-{}:{rule}",
            world.project_id
        ))
        .await?;
    assert_eq!(state["demotionCount"], json!(2));
    Ok(())
}

#[tokio::test]
async fn a_rule_people_trust_is_kept_as_ready_and_changed_by_nobody() -> TestResult {
    let autonomy = ou_testkit::or_skip!(Autonomy::new().await?);
    let project = autonomy.world.project_id;
    let rule = autonomy
        .world
        .ai_rule("Incident", "Restart checkout")
        .await?;
    let now = Utc::now();
    autonomy
        .fixes(rule, 19, "Approved", Some("Verified"), now)
        .await?;
    let key = format!("ai-adaptive-promotion-recs-{project}");
    assert_eq!(autonomy.sweep(now).await?.ready, 0);
    assert_eq!(autonomy.kept(&key).await?["recommendations"], json!([]));

    autonomy.fixes(rule, 1, "Dismissed", None, now).await?;
    assert_eq!(autonomy.sweep(now).await?.ready, 1);

    let mut kept = autonomy.kept(&key).await?;
    let ready = kept["recommendations"][0].take();
    assert_eq!(ready["ruleId"], json!(rule.to_string()));
    assert_eq!(ready["projectId"], json!(project.to_string()));
    assert_eq!(
        (&ready["currentMode"], &ready["recommendedMode"]),
        (&json!("Suggest"), &json!("FullAuto"))
    );
    assert_eq!(ready["approvalRate"], json!(0.95));
    assert_eq!(ready["confidenceScore"], json!(0.95));
    assert_eq!(
        ready["summaryText"],
        json!("Rule \"Restart checkout\" is eligible for promotion from Suggest to FullAuto: 95% human approval (19/20) and 100% verified-fixed (19/19) over the last 30\u{a0}days with 19 consecutive recent verified recoveries.")
    );
    // Only a person makes it.
    assert_eq!(autonomy.mode_of(rule).await?, "Suggest");
    assert_eq!(autonomy.tell_owners().await?, 0);
    assert!(autonomy.mail.taken().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_detector_people_keep_dismissing_is_held_to_a_higher_bar() -> TestResult {
    let autonomy = ou_testkit::or_skip!(Autonomy::new().await?);
    let project = autonomy.world.project_id;
    let now = Utc::now();
    let judge = |detector: &'static str, verdict: &'static str, count: i32| {
        let pool = autonomy.world.pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "AIInsight" (version, "projectId", "insightType", status, severity,
                       fingerprint, title, "detailMarkdown", "firstSeenAt", "lastSeenAt",
                       "humanVerdict", "humanVerdictAt")
                   SELECT 1, $1, $2, 'Open', 'Medium', $2 || $3 || n, 'Errors rose', '', $4, $4,
                          $3, $4
                   FROM generate_series(1, $5) n"#,
            )
            .bind(project)
            .bind(detector)
            .bind(verdict)
            .bind(now - Duration::days(1))
            .bind(count)
            .execute(&pool)
            .await
        }
    };
    judge("ErrorLogSpike", "Dismissed", 14).await?;
    judge("ErrorLogSpike", "Confirmed", 6).await?;
    judge("MetricDrift", "Dismissed", 20).await?;
    // Too few to say anything of.
    judge("NewException", "Dismissed", 4).await?;

    assert_eq!(autonomy.sweep(now).await?.tuned, 2);

    let key = |detector: &str| format!("ai-adaptive-detector-tuning-{project}:{detector}");
    let noisy = autonomy.kept(&key("ErrorLogSpike")).await?;
    assert_eq!(noisy["sensitivityMultiplier"], json!(2.25));
    assert_eq!(noisy["suppressed"], json!(false));
    assert_eq!(noisy["dismissRate"], json!(0.7));
    let silenced = autonomy.kept(&key("MetricDrift")).await?;
    assert_eq!(silenced["sensitivityMultiplier"], json!(3));
    assert_eq!(silenced["suppressed"], json!(true));
    let few = autonomy.kept(&key("NewException")).await?;
    assert_eq!(few["action"], json!("insufficient_data"));
    assert_eq!(few["sensitivityMultiplier"], json!(1));

    // Nobody judges them again for a month: the silenced one files again, at a lower bar.
    autonomy.sweep(now + Duration::days(30)).await?;
    let released = autonomy.kept(&key("MetricDrift")).await?;
    assert_eq!(released["suppressed"], json!(false));
    assert_eq!(released["sensitivityMultiplier"], json!(1.5));
    assert_eq!(released["action"], json!("release_suppression"));
    // And one nobody judges any more is remembered no more.
    assert!(autonomy.kept(&key("NewException")).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_sweep_that_runs_out_of_time_goes_on_from_where_it_stopped() -> TestResult {
    let autonomy = ou_testkit::or_skip!(Autonomy::new().await?);
    for (name, has_ai) in [("Cart", true), ("Blog", true), ("Off", false)] {
        sqlx::query(
            r#"INSERT INTO "Project" (version, name, slug, "enableAi") VALUES (1, $1, $2, $3)"#,
        )
        .bind(name)
        .bind(Uuid::new_v4().simple().to_string())
        .bind(has_ai)
        .execute(&autonomy.world.pool)
        .await?;
    }
    let now = Utc::now();
    let started = AtomicU64::new(0);
    let first_two = || started.fetch_add(1, Ordering::SeqCst) < 2;
    let cut_short = evaluate_all(&autonomy.services, now, &first_two).await?;
    assert_eq!((cut_short.projects, cut_short.is_cut_short), (2, true));
    let evaluated = |autonomy: &Autonomy| {
        let pool = autonomy.world.pool.clone();
        let cache = autonomy.cache.clone();
        async move {
            let projects: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "_id" FROM "Project""#)
                .fetch_all(&pool)
                .await?;
            let mut evaluated = 0;
            for project in projects {
                let key = format!("ai-adaptive-promotion-recs-{project}");
                evaluated += usize::from(cache.get(&key).await?.is_some());
            }
            TestResult::Ok(evaluated)
        }
    };
    assert_eq!(evaluated(&autonomy).await?, 2);

    // The next sweep starts with the one left, and comes round to the first.
    let next = autonomy.sweep(now).await?;
    assert_eq!((next.projects, next.is_cut_short), (2, false));
    assert_eq!(evaluated(&autonomy).await?, 3);
    // It did not stop: the one after starts from the beginning.
    assert_eq!(autonomy.sweep(now).await?.projects, 3);
    Ok(())
}
