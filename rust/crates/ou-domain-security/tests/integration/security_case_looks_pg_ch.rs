//! OneUptime AI works a security case look by look, the playbook engine taking each step, until the
//! case is closed or people have it (Node's `SecurityCaseResponseLook`,
//! `SecurityCaseResponseEndToEnd` and `SecurityCaseResponseAfterClose` tests), over PostgreSQL and
//! ClickHouse with a language model that answers from a script.

use chrono::{DateTime, Duration, Utc};
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::testing::{fresh_pool, RecordedChannels};
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_domain_platform::security_case_ai_response::{
    nudge_ai_look_now, start_due_looks, start_for_person, ResponseStartResult, StartLookRequest,
};
use ou_domain_platform::security_case_ingest::SecurityDetectionSignal;
use ou_domain_platform::security_case_step_checks::SecurityCaseStepCheckRunner;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_playbook_decision::{decide_step, StepDecision};
use ou_domain_platform::security_signals::entities::SecurityEntity;
use ou_domain_platform::security_signals::matched_events::MatchedEvents;
use ou_domain_platform::testing::security_case_ai_project::{AiProject, Answer, TestResult};
use ou_domain_security::playbook::engine::execute_run;
use ou_domain_security::playbook::run_hooks::EngineOneStepRunStarter;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// A run of a triage.
const TRIAGE: &str = "Investigation";
/// A run of a look at a case OneUptime AI works.
const LOOK: &str = "SecurityCaseResponse";
/// The address the cases are about.
const ADDRESS: &str = "203.0.113.9";
/// What the checks of a case's steps read in ClickHouse.
const TABLES: &[&str] = &[
    "SecurityEventItemV1",
    "ThreatIntelIndicatorItemV1",
    "SpanItemV3",
    "LogItemV3",
];
/// What the project may let OneUptime AI do.
const MODES: [&str; 6] = [
    "securityCaseAiCaseMode",
    "securityCaseAiEdgeMode",
    "securityCaseAiAccountsMode",
    "securityCaseAiHostsMode",
    "securityCaseAiCodeMode",
    "securityCaseAiCloseMode",
];

/// A project whose cases OneUptime AI works, and which blocks addresses through a blocklist feed.
struct Shop {
    ai: AiProject,
    /// Who answers what OneUptime AI asks.
    ana: Uuid,
}

impl Shop {
    async fn over(pool: &PgPool, clickhouse: ClickHouseClient) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        ou_domain_incidents::hooks::register_model_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
        )?;
        register_model_hooks(
            &mut hooks,
            &SecurityDataHookDeps::new(Some(pool.clone()), None),
        )?;
        ou_domain_security::register_model_hooks(
            &mut hooks,
            Some(pool.clone()),
            Arc::new(RecordedChannels::default()),
        )?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "looks-test-secret".to_string(),
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        let starter = Arc::new(EngineOneStepRunStarter::new(Arc::clone(&service)));
        let mut ai = AiProject::over(pool, service, starter).await?;
        ai.services.deps = ai
            .services
            .deps
            .clone()
            .with_clickhouse(clickhouse)
            .with_env(EnvSource::from_pairs([("HOST", "oneuptime.example.com")]));
        let ana = Uuid::new_v4();
        let sql = format!(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "createdAt", "updatedAt")
               VALUES ('{ana}', 1, 'Ana', 'ana@example.com', 'ana', NOW(), NOW());
               INSERT INTO "SecurityBlocklistFeed" ("_id", "version", "projectId", "name", "servedValues", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), 1, '{}', 'Firewall', '[]'::jsonb, NOW(), NOW());"#,
            ai.id
        );
        let shop = Self { ai, ana };
        shop.run_sql(sql).await?;
        Ok(shop)
    }

    async fn run_sql(&self, sql: String) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.ai.pool)
            .await?;
        Ok(())
    }

    /// The project lets OneUptime AI do everything `mode` says: `OnItsOwn`, `Ask` or `Off`. Its
    /// Scanners policy has finished its trial.
    async fn lets_it(&self, mode: &str) -> TestResult {
        for column in MODES {
            self.ai.set(column, &format!("'{mode}'")).await?;
        }
        self.run_sql(format!(
            r#"INSERT INTO "SecurityAutomaticResponsePolicy" ("_id", "version", "projectId", "name",
                   "kind", "mode", "trialFinishedAt", "createdAt", "updatedAt")
               SELECT gen_random_uuid(), 1, '{project}', 'Block Scanners', 'Scanners', 'On', NOW(), NOW(), NOW()
               WHERE NOT EXISTS (SELECT 1 FROM "SecurityAutomaticResponsePolicy" WHERE "projectId" = '{project}');"#,
            project = self.ai.id
        ))
        .await
    }

    /// A case about `address`, opened by a rule of the project's and read by the triage with
    /// `verdict`.
    async fn triaged_case(&self, address: &str, verdict: &str) -> TestResult<Uuid> {
        let rule = Uuid::new_v4();
        self.run_sql(format!(
            r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "createdAt", "updatedAt")
               VALUES ('{rule}', 1, '{}', 'Web attack', '', true, NOW(), NOW());"#,
            self.ai.id
        ))
        .await?;
        let case = self
            .ai
            .detect(SecurityDetectionSignal {
                title: "Web attack".to_string(),
                severity: "Medium".to_string(),
                fingerprint: format!("{rule}:{address}"),
                group_value: Some(address.to_string()),
                entities: vec![SecurityEntity::new("IP Address", address)],
                rule_name: Some("Web attack".to_string()),
                detection_rule_id: Some(rule),
                matched_events: Some(turned_away(address)),
                ..self.ai.signal()
            })
            .await?;
        let report = format!(
            "**Summary**\nRequests from {address}.\n\nVerdict: {verdict}\nPriority: none\nPlaybook: none"
        );
        self.ai.triage(case, [Answer::Writes(report)]).await?;
        Ok(case)
    }

    /// Everything the playbook engine has queued runs, as its worker runs it.
    async fn run_engine(&self) -> TestResult {
        loop {
            let queued: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "SecurityPlaybookRun"
                   WHERE "projectId" = $1 AND "status" = 'Queued' ORDER BY "createdAt""#,
            )
            .bind(self.ai.id)
            .fetch_all(&self.ai.pool)
            .await?;
            if queued.is_empty() {
                return Ok(());
            }
            for run in queued {
                execute_run(&self.ai.services.deps, run).await?;
            }
        }
    }

    /// `time` passes: everything about the case is that much older.
    async fn pass(&self, case: Uuid, time: Duration) -> TestResult {
        for (table, key, columns) in [
            (
                "SecurityCase",
                "_id",
                &[
                    "createdAt",
                    "firstDetectedAt",
                    "lastDetectedAt",
                    "aiTookCaseAt",
                    "aiNextLookAt",
                ][..],
            ),
            (
                "SecurityCaseAiAction",
                "securityCaseId",
                &["createdAt", "updatedAt", "askedAt", "doneAt"][..],
            ),
            (
                "SecurityCaseStepCheck",
                "securityCaseId",
                &["checkedAt", "stateSince"][..],
            ),
            (
                "SecurityPlaybookRun",
                "securityCaseId",
                &["createdAt", "completedAt"][..],
            ),
            ("AIRun", "triggeredBySecurityCaseId", &["createdAt"][..]),
        ] {
            let older: Vec<String> = columns
                .iter()
                .map(|column| format!(r#""{column}" = "{column}" - make_interval(secs => $2)"#))
                .collect();
            let sql = format!(
                r#"UPDATE "{table}" SET {} WHERE "{key}" = $1"#,
                older.join(", ")
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(case)
                .bind(f64::from(i32::try_from(time.num_seconds())?))
                .execute(&self.ai.pool)
                .await?;
        }
        Ok(())
    }

    /// Starts the looks that are due now, as the server does every minute.
    async fn start_due_looks(&self) -> TestResult<u64> {
        let deps = &self.ai.services.deps;
        let model = self.ai.model.as_ref();
        Ok(start_due_looks(
            &self.ai.pool,
            &deps.service,
            &deps.env,
            Some(model),
            "OneUptime AI",
            Utc::now(),
        )
        .await?)
    }

    /// When OneUptime AI looks at the case next, if it does.
    async fn next_look_at(&self, case: Uuid) -> TestResult<Option<DateTime<Utc>>> {
        Ok(
            sqlx::query_scalar(r#"SELECT "aiNextLookAt" FROM "SecurityCase" WHERE "_id" = $1"#)
                .bind(case)
                .fetch_one(&self.ai.pool)
                .await?,
        )
    }

    /// Time passes until OneUptime AI's next look at the case is due, it looks, and the engine
    /// takes the steps it started. How long that was, or `None` when it looks no more.
    async fn look(&self, case: Uuid) -> TestResult<Option<Duration>> {
        let Some(due) = self.next_look_at(case).await? else {
            return Ok(None);
        };
        let wait = (due - Utc::now()).max(Duration::zero());
        self.pass(case, wait + Duration::seconds(1)).await?;
        self.start_due_looks().await?;
        self.ai.work(case, LOOK).await?;
        self.run_engine().await?;
        Ok(Some(wait))
    }

    /// OneUptime checks the case's steps, as it does every minute, and what it would find of those
    /// whose key begins with one of `verified` is that they hold.
    async fn check(&self, case: Uuid, verified: &[&str]) -> TestResult {
        let deps = &self.ai.services.deps;
        let now = Utc::now();
        SecurityCaseStepCheckRunner::from_executor_deps(deps)
            .check_case_now(self.ai.id, case, now)
            .await?;
        for step in verified {
            self.finds(case, step, "Verified").await?;
        }
        Ok(())
    }

    /// OneUptime finds the steps whose key begins with `step` to be `state`.
    async fn finds(&self, case: Uuid, step: &str, state: &str) -> TestResult {
        let found = sqlx::query(
            r#"UPDATE "SecurityCaseStepCheck" SET "state" = $3, "checkedAt" = NOW()
               WHERE "securityCaseId" = $1 AND starts_with("stepKey", $2)"#,
        )
        .bind(case)
        .bind(step)
        .bind(state)
        .execute(&self.ai.pool)
        .await?;
        if found.rows_affected() == 0 {
            let steps: Vec<String> = sqlx::query_scalar(
                r#"SELECT "stepKey" || ' ' || "state" FROM "SecurityCaseStepCheck"
                   WHERE "securityCaseId" = $1 ORDER BY "stepKey""#,
            )
            .bind(case)
            .fetch_all(&self.ai.pool)
            .await?;
            return Err(format!("no check of {step}, only of {steps:?}").into());
        }
        nudge_ai_look_now(&self.ai.pool, self.ai.id, case, Utc::now()).await;
        Ok(())
    }

    /// Ana, who may change playbook runs, answers what the engine asks about the case.
    async fn answer(&self, case: Uuid, approved: bool) -> TestResult {
        let run: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "SecurityPlaybookRun"
               WHERE "securityCaseId" = $1 AND "status" = 'Waiting for Approval'"#,
        )
        .bind(case)
        .fetch_one(&self.ai.pool)
        .await?;
        let project = self.ai.id.to_string();
        let mut ana = InteractionProps::for_user(self.ana.to_string(), Some(project.clone()));
        let access = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("SecurityMember")],
            is_sso_sign_in_awaited: false,
        };
        ana.user_tenant_access_permission.insert(project, access);
        let decision = StepDecision {
            project_id: self.ai.id,
            run_id: run,
            user_id: self.ana,
            approved,
            comment: "",
            targets: None,
            expected: None,
            from: None,
            audit: Some((self.ai.services.deps.service.as_ref(), &ana)),
        };
        decide_step(&self.ai.pool, None, &decision)
            .await
            .map_err(|error| error.to_string())?;
        self.run_engine().await
    }

    /// What OneUptime AI's log of the case says, oldest first: each row its kind, how it stands
    /// and why.
    async fn log(&self, case: Uuid) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT concat_ws(' ', "kind", "status", "reason") FROM "SecurityCaseAiAction"
               WHERE "securityCaseId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(case)
        .fetch_all(&self.ai.pool)
        .await?)
    }

    /// Where OneUptime AI stands on the case, with why it handed it over.
    async fn stands(&self, case: Uuid) -> TestResult<String> {
        let case = self.ai.case(case).await?;
        let words = ["aiResponseState", "aiHandOffReason"];
        let words: Vec<&str> = words
            .iter()
            .filter_map(|word| case.get(word).and_then(Value::as_str))
            .collect();
        Ok(words.join(" "))
    }

    /// Nothing looks at the case any more, however much time passes.
    async fn assert_no_look_follows(&self, case: Uuid, what: &str) -> TestResult {
        assert_eq!(self.next_look_at(case).await?, None, "{what}");
        let looks = self.ai.runs(case, LOOK).await?.len();
        self.pass(case, Duration::days(2)).await?;
        self.start_due_looks().await?;
        assert_eq!(self.ai.runs(case, LOOK).await?.len(), looks, "{what}");
        Ok(())
    }
}

/// What a detection keeps of five requests from `address`, all of them turned away.
fn turned_away(address: &str) -> MatchedEvents {
    let event = [
        ("eventUid", json!("request-1")),
        ("time", json!(Utc::now())),
        ("principalIp", json!(address)),
        ("requestOutcome", json!("Rejected")),
    ];
    MatchedEvents {
        events: vec![event
            .into_iter()
            .map(|(column, value)| (column.to_string(), value))
            .collect()],
        outcomes: BTreeMap::from([("Rejected".to_string(), 5)]),
    }
}

/// The lines of the case's timeline that OneUptime AI wrote as it worked it, oldest first.
async fn said(shop: &Shop, case: Uuid) -> TestResult<Vec<String>> {
    let lines = shop.ai.timeline(case, "AiResponse").await?;
    Ok(lines.into_iter().map(|(line, _)| line).collect())
}

#[tokio::test]
async fn a_case_read_as_malicious_is_worked_look_by_look_until_it_is_closed() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(TABLES).await?);
    let shop = Shop::over(&pool, clickhouse).await?;
    shop.lets_it("OnItsOwn").await?;
    let case = shop.triaged_case(ADDRESS, "malicious").await?;
    assert_eq!(shop.stands(case).await?, "Working");

    // The first look takes the case and blocks the address.
    shop.look(case).await?;
    assert_eq!(
        shop.log(case).await?,
        ["TakeCase Done OnItsOwn", "BlockAddress Doing OnItsOwn"]
    );
    assert_ne!(shop.ai.case(case).await?["aiTookCaseAt"], Value::Null);
    let block: (String, String) = sqlx::query_as(
        r#"SELECT "value", "state" FROM "SecurityBlock" WHERE "securityCaseId" = $1"#,
    )
    .bind(case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(block, (ADDRESS.to_string(), "Active".to_string()));

    // The block holds, and every request was turned away: nothing is left to contain or to fix.
    shop.check(case, &["confirm:requests", "contain:block-ip"])
        .await?;
    shop.look(case).await?;
    shop.look(case).await?;
    assert_eq!(
        shop.log(case).await?,
        [
            "TakeCase Done OnItsOwn",
            "BlockAddress Done OnItsOwn",
            // No false positive.
            "MarkStepDone Done OnItsOwn",
            "MarkContained Done OnItsOwn",
            // Nothing in the app to fix.
            "MarkStepDone Done OnItsOwn",
        ]
    );

    // It waits until the detection has been quiet for a day, then closes the case.
    let wait = shop.look(case).await?;
    assert!(
        wait.is_some_and(|wait| wait > Duration::hours(20)),
        "{wait:?}"
    );
    let closed = shop.ai.case(case).await?;
    assert_ne!(
        closed["closedAt"],
        Value::Null,
        "{:?}",
        shop.log(case).await?
    );
    assert_eq!(closed["verdict"], "True Positive");
    let note = closed["closingNote"].as_str().unwrap_or_default();
    assert!(note.contains(ADDRESS), "{note}");

    // The last look finds it closed, and none follows.
    shop.look(case).await?;
    assert_eq!(shop.stands(case).await?, "Finished");
    shop.assert_no_look_follows(case, "a closed case").await?;
    let said = said(&shop, case).await?;
    for line in [
        "🤖 **OneUptime AI took this case.** It works the case within what your project lets it do on its own, and asks a person for the rest.",
        "📋 **OneUptime AI's closing report.** What happened, the impact, what was done, what was fixed and what to watch.",
    ] {
        assert_eq!(
            said.iter().filter(|said| *said == line).count(),
            1,
            "{line} in {said:#?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_step_the_project_wants_to_be_asked_for_waits_for_a_persons_answer() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let shop = Shop::over(&pool, clickhouse).await?;
    let runs_of_the_engine = async |case: Uuid| -> TestResult<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "SecurityPlaybookRun" WHERE "securityCaseId" = $1"#,
        )
        .bind(case)
        .fetch_one(&pool)
        .await?)
    };

    let case = shop.triaged_case(ADDRESS, "malicious").await?;
    shop.look(case).await?;
    let asked = ["TakeCase Done OnItsOwn", "BlockAddress Asked SettingAsks"];
    assert_eq!(shop.log(case).await?, asked);
    assert_eq!(shop.stands(case).await?, "WaitingForPeople");
    // It asks once, however often it looks.
    shop.look(case).await?;
    shop.look(case).await?;
    assert_eq!(shop.log(case).await?, asked);
    assert_eq!(runs_of_the_engine(case).await?, 1);

    // Ana approves it: the engine blocks the address, and OneUptime AI goes on at once.
    shop.answer(case, true).await?;
    let wait = shop.look(case).await?;
    assert_eq!(wait.map(|wait| wait.num_seconds()), Some(0));
    assert_eq!(
        shop.log(case).await?.get(1).map(String::as_str),
        Some("BlockAddress Done Approved")
    );
    let decided: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "decidedByUserId" FROM "SecurityCaseAiAction"
           WHERE "securityCaseId" = $1 AND "kind" = 'BlockAddress'"#,
    )
    .bind(case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(decided, Some(shop.ana));

    // She turns the next one down: the case is hers, and it asks for nothing more.
    let refused = shop.triaged_case("198.51.100.7", "malicious").await?;
    shop.look(refused).await?;
    shop.answer(refused, false).await?;
    shop.look(refused).await?;
    assert_eq!(shop.stands(refused).await?, "HandedToPeople Declined");
    assert_eq!(
        shop.log(refused).await?,
        [
            "TakeCase Done OnItsOwn",
            "BlockAddress Declined DeclinedByPerson",
            "HandToPeople Done HandedOff",
        ]
    );
    assert_eq!(runs_of_the_engine(refused).await?, 1);
    shop.assert_no_look_follows(refused, "a step turned down")
        .await
}

#[tokio::test]
async fn a_case_nobody_touches_is_looked_at_a_few_times_and_then_goes_to_people() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let shop = Shop::over(&pool, clickhouse).await?;
    let ask = shop.triaged_case(ADDRESS, "malicious").await?;
    // One OneUptime AI may do nothing for, and one whose steps nothing ever checks.
    shop.lets_it("Off").await?;
    let off = shop.triaged_case("198.51.100.7", "malicious").await?;

    // Every ten minutes while a check may still come, which is two hours.
    for (case, most, days) in [(ask, 45, 8), (off, 14, 2)] {
        let mut waited = Duration::zero();
        let mut looks = 0;
        while let Some(wait) = shop.look(case).await? {
            waited += wait;
            looks += 1;
            assert!(
                looks <= most,
                "{looks} looks in {waited}: {:?}",
                shop.log(case).await?
            );
        }
        assert!(waited <= Duration::days(days), "{waited}");
        assert_eq!(shop.stands(case).await?, "HandedToPeople OnlyPeopleCanDo");
        assert_eq!(shop.ai.runs(case, LOOK).await?.len(), looks);
        shop.assert_no_look_follows(case, "a case nobody touched")
            .await?;
    }
    // No look asks a model: each case was read once, by its triage.
    assert_eq!(shop.ai.model.asked().len(), 2);
    Ok(())
}

#[tokio::test]
async fn whatever_ends_its_work_hands_the_case_to_people_with_the_reason() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let shop = Shop::over(&pool, clickhouse).await?;
    shop.lets_it("OnItsOwn").await?;
    let project = shop.ai.id;

    // What stands on the case, or in the project, when it looks.
    let of_case =
        |set: &str| format!(r#"UPDATE "SecurityCase" SET {set} WHERE "_id" = '{{case}}';"#);
    let of_project =
        |set: &str| format!(r#"UPDATE "Project" SET {set} WHERE "_id" = '{project}';"#);
    for (number, (reason, before, after)) in [
        ("AiOff", of_project(r#""enableAi" = false"#), of_project(r#""enableAi" = true"#)),
        (
            "SteeringText",
            of_case(r#""aiTriagePromptInjectionSuspected" = true"#),
            String::new(),
        ),
        (
            "HighestPriority",
            of_case(&format!(
                r#""securityCasePriorityId" = (SELECT "_id" FROM "SecurityCasePriority" WHERE "projectId" = '{project}' AND "isCriticalPriority")"#
            )),
            String::new(),
        ),
        (
            "NotLikelyMalicious",
            of_case(r#""aiVerdict" = 'Inconclusive'"#),
            String::new(),
        ),
        (
            "ProtectedTarget",
            format!(
                r#"INSERT INTO "SecurityProtectedEntity" ("_id", "version", "projectId", "entityType", "value", "createdAt", "updatedAt")
                   VALUES (gen_random_uuid(), 1, '{project}', 'IP Address', '{{address}}', NOW(), NOW());"#
            ),
            String::new(),
        ),
        (
            "BreakerTripped",
            format!(
                r#"INSERT INTO "SecurityCaseAiAction" ("_id", "version", "projectId", "securityCaseId", "kind", "status", "reason", "createdAt", "updatedAt")
                   SELECT gen_random_uuid(), 1, '{project}', "_id", 'TakeCase', 'Done', 'OnItsOwn', NOW(), NOW()
                   FROM "SecurityCase", generate_series(1, 10) WHERE "_id" = '{{other}}';"#
            ),
            format!(r#"DELETE FROM "SecurityCaseAiAction" WHERE "projectId" = '{project}';"#),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let address = format!("198.51.100.{}", number + 10);
        let other = shop.triaged_case(&format!("192.0.2.{}", number + 10), "benign").await?;
        let case = shop.triaged_case(&address, "malicious").await?;
        let fill = |sql: String| {
            sql.replace("{case}", &case.to_string())
                .replace("{address}", &address)
                .replace("{other}", &other.to_string())
        };
        shop.run_sql(fill(before)).await?;
        shop.look(case).await?;
        let stands = shop.stands(case).await?;
        assert_eq!(
            stands,
            format!("HandedToPeople {reason}"),
            "{:?}",
            shop.log(case).await?
        );
        let blocks: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "SecurityBlock" WHERE "securityCaseId" = $1"#,
        )
        .bind(case)
        .fetch_one(&pool)
        .await?;
        assert_eq!(blocks, 0, "{reason}");
        shop.run_sql(fill(after)).await?;
        shop.assert_no_look_follows(case, reason).await?;
    }

    // What the language model's side says.
    for (blocker, reason) in [
        ("provider_missing", "NoLlmProvider"),
        ("insufficient_ai_balance", "OutOfCredits"),
        ("project_daily_limit_reached", "OutOfCredits"),
    ] {
        let case = shop
            .triaged_case(&format!("192.0.2.{}", 100 + blocker.len()), "malicious")
            .await?;
        shop.ai.model.is_blocked_by(Some(blocker));
        shop.look(case).await?;
        shop.ai.model.is_blocked_by(None);
        assert_eq!(shop.stands(case).await?, format!("HandedToPeople {reason}"));
        shop.assert_no_look_follows(case, blocker).await?;
    }

    // What came of its own steps.
    for (address, looks, change, reason) in [
        (
            "198.51.100.61",
            1,
            r#"UPDATE "SecurityPlaybookRun" SET "status" = 'Failed', "errorMessage" = 'The feed is gone.' WHERE "securityCaseId" = '{case}';"#,
            "StepFailed",
        ),
        // A person takes back a block that was made.
        (
            "198.51.100.62",
            2,
            r#"UPDATE "SecurityPlaybookRun" SET "stepResults" = jsonb_set("stepResults"::jsonb, '{0,targets,0,state}', '"Undone"') WHERE "securityCaseId" = '{case}';"#,
            "Declined",
        ),
    ] {
        let case = shop.triaged_case(address, "malicious").await?;
        for _ in 0..looks {
            shop.look(case).await?;
        }
        shop.run_sql(change.replace("{case}", &case.to_string()))
            .await?;
        shop.look(case).await?;
        assert_eq!(
            shop.stands(case).await?,
            format!("HandedToPeople {reason}"),
            "{:?}",
            shop.log(case).await?
        );
        shop.assert_no_look_follows(case, reason).await?;
    }
    let case = shop.triaged_case("198.51.100.63", "malicious").await?;
    shop.look(case).await?;
    shop.check(case, &[]).await?;
    shop.finds(case, "contain:block-ip", "Regressed").await?;
    shop.look(case).await?;
    assert_eq!(shop.stands(case).await?, "HandedToPeople DidNotHold");
    shop.assert_no_look_follows(case, "a block that did not hold")
        .await
}

#[tokio::test]
async fn a_look_that_fails_is_tried_again_and_people_get_the_case_when_it_fails_for_good(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let shop = Shop::over(&pool, clickhouse).await?;
    let case = shop.triaged_case(ADDRESS, "malicious").await?;
    let detections = |from: &str, to: &str| {
        format!(r#"ALTER TABLE "SecurityDetection" RENAME COLUMN "{from}" TO "{to}";"#)
    };
    // The case's detections cannot be read.
    shop.run_sql(detections("ruleName", "gone")).await?;
    for status in ["Queued", "Error"] {
        shop.ai.work(case, LOOK).await?;
        let looks = shop.ai.runs(case, LOOK).await?;
        assert_eq!(looks.len(), 1, "the look is tried again, not another one");
        assert_eq!(looks[0]["status"], status, "{looks:?}");
        assert_eq!(shop.stands(case).await?, "Working");
        assert!(shop.log(case).await?.is_empty());
    }

    // It is not looked at once more: people have it.
    shop.pass(case, Duration::days(1)).await?;
    shop.start_due_looks().await?;
    assert_eq!(shop.stands(case).await?, "HandedToPeople CannotTell");
    shop.assert_no_look_follows(case, "a look that failed for good")
        .await?;

    // Once they can be read again, the next case is worked.
    shop.run_sql(detections("gone", "ruleName")).await?;
    let next = shop.triaged_case("198.51.100.7", "malicious").await?;
    shop.look(next).await?;
    assert_eq!(shop.stands(next).await?, "WaitingForPeople");
    Ok(())
}

#[tokio::test]
async fn a_server_that_switched_security_events_off_leaves_its_cases_to_people() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let mut shop = Shop::over(&pool, clickhouse).await?;
    let case = shop.triaged_case(ADDRESS, "malicious").await?;
    let deps = shop.ai.services.deps.clone();
    shop.ai.services.deps = deps.with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("SERVER_PRODUCTS", "monitors"),
    ]));
    shop.ai.work(case, LOOK).await?;
    assert_eq!(shop.stands(case).await?, "HandedToPeople ProductOff");
    assert_eq!(shop.log(case).await?, ["HandToPeople Done HandedOff"]);
    shop.assert_no_look_follows(case, "Security Events is off")
        .await
}

#[tokio::test]
async fn a_case_that_stood_at_working_before_the_update_is_taken_up() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let shop = Shop::over(&pool, clickhouse).await?;
    // It was looked at every five minutes for a day, or for a week, and nothing was done.
    let asked = "BlockAddress Asked SettingAsks";
    let left = "StepForPeople Left NeedsJudgement";
    for (address, days, log) in [
        (ADDRESS, 1, &[asked][..]),
        // No check came in all that time: people have what one would have said.
        ("198.51.100.7", 8, &[left, left, asked, left, left]),
    ] {
        let case = shop.triaged_case(address, "malicious").await?;
        shop.run_sql(format!(
            r#"UPDATE "AIRun" SET "status" = 'Completed', "completedAt" = NOW() - INTERVAL '{days} days', "createdAt" = NOW() - INTERVAL '{days} days'
               WHERE "triggeredBySecurityCaseId" = '{case}' AND "runType" = '{LOOK}';
               UPDATE "SecurityCase" SET "aiNextLookAt" = NOW() - INTERVAL '1 minute', "aiTookCaseAt" = NOW() - INTERVAL '{days} days' WHERE "_id" = '{case}';"#
        ))
        .await?;
        shop.look(case).await?;
        assert_eq!(shop.log(case).await?, log, "after {days} days");
        assert_eq!(shop.stands(case).await?, "WaitingForPeople");
    }
    Ok(())
}

#[tokio::test]
async fn after_it_closes_a_case_that_was_no_threat_the_blocks_are_lifted_and_an_exception_is_offered(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let shop = Shop::over(&pool, clickhouse).await?;
    shop.lets_it("OnItsOwn").await?;
    let case = shop.triaged_case(ADDRESS, "benign").await?;
    shop.run_sql(format!(
        r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value", "action", "state", "source", "reach", "securityCaseId", "expiresAt", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, '{}', 'IpAddress', '{ADDRESS}', 'Block', 'Active', 'Manual', 'Edge', '{case}', NOW() + INTERVAL '1 day', NOW(), NOW());"#,
        shop.ai.id
    ))
    .await?;
    assert_eq!(shop.stands(case).await?, "");
    let deps = &shop.ai.services.deps;
    let started = start_for_person(&StartLookRequest {
        pool: &pool,
        service: &deps.service,
        env: &deps.env,
        project_llm: Some(shop.ai.model.as_ref()),
        project_id: shop.ai.id,
        case_id: case,
        ai_name: "OneUptime AI",
        now: Utc::now(),
    })
    .await;
    assert!(
        matches!(started, ResponseStartResult::Started { .. }),
        "{started:?}"
    );

    shop.look(case).await?;
    let closed = shop.ai.case(case).await?;
    assert_ne!(
        closed["closedAt"],
        Value::Null,
        "{:?}",
        shop.log(case).await?
    );
    assert_eq!(closed["verdict"], "Benign Positive");
    let state: String =
        sqlx::query_scalar(r#"SELECT "state" FROM "SecurityBlock" WHERE "securityCaseId" = $1"#)
            .bind(case)
            .fetch_one(&pool)
            .await?;
    assert_eq!(state, "Lifted");
    shop.look(case).await?;
    assert_eq!(
        shop.log(case).await?,
        [
            "CloseCase Done OnItsOwn",
            "LiftBlock Done OnItsOwn",
            "OfferRuleException Asked AlwaysAsks",
        ]
    );
    assert_eq!(shop.stands(case).await?, "Finished");
    shop.assert_no_look_follows(case, "a closed case").await?;
    assert_eq!(shop.ai.runs(case, TRIAGE).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_existing_unfinished_ai_run_with_different_target_case_or_padding_is_reused(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let shop = Shop::over(&pool, clickhouse).await?;

    let address = "2a03:2880:f11c:8083::1";
    let case = shop.triaged_case(address, "malicious").await?;
    let existing_run_id = Uuid::new_v4();
    let steps = json!([{
        "id": "s1",
        "action": "Block Address",
        "requiresApproval": true,
        "config": { "blockAction": "Block", "duration": "OneDay" }
    }]);
    let step_results = json!([{
        "stepId": "s1",
        "status": "Waiting for Approval",
        "targets": [{
            "type": "IP Address",
            "value": " 2A03:2880:F11C:8083:0:0:0:1 ",
            "reason": "On the Case",
            "state": "Proposed"
        }]
    }]);
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "version", "projectId", "securityCaseId", "playbookName",
               "trigger", "status", "steps", "stepResults", "currentStepIndex",
               "threatIntelMatched", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, 'Block the address',
               'OneUptime AI', 'Waiting for Approval', $4, $5, 0,
               FALSE, NOW(), NOW()
           )"#,
    )
    .bind(existing_run_id)
    .bind(shop.ai.id)
    .bind(case)
    .bind(&steps)
    .bind(&step_results)
    .execute(&pool)
    .await?;

    shop.look(case).await?;
    assert_eq!(
        shop.log(case).await?,
        ["TakeCase Done OnItsOwn", "BlockAddress Asked SettingAsks"]
    );
    assert_eq!(shop.stands(case).await?, "WaitingForPeople");

    let linked_run_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "securityPlaybookRunId" FROM "SecurityCaseAiAction"
           WHERE "securityCaseId" = $1 AND "kind" = 'BlockAddress'"#,
    )
    .bind(case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(linked_run_id, Some(existing_run_id));

    let run_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityPlaybookRun" WHERE "securityCaseId" = $1"#,
    )
    .bind(case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_count, 1);
    Ok(())
}
