//! What a detection, a new case and a triage are to start is kept with them, and is started once:
//! also when the database does not answer for a moment, or the server restarts right then (#18790,
//! #18794). On PostgreSQL, with a language model that answers from a script.

use crate::common::stored_jobs::StoredJobs;
use crate::security_case_triage_pg::{
    ai_project, malicious, note_step, ADDRESS, LOOK, MALICIOUS_TRIGGER, TRIAGE,
};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow};
use ou_domain_platform::security_case_ai_runs::run_security_case;
use ou_domain_platform::security_case_ingest::{record_detections, SecurityDetectionSignal};
use ou_domain_platform::testing::follow_ups::{take_follow_up, try_follow_up};
use ou_domain_platform::testing::refused_writes::{refuse_inserts, PASSES, REFUSED};
use ou_domain_platform::testing::security_case_ai_project::{
    AiProject, Answer, ScriptedModel, TestResult,
};
use ou_workers::catalog::JobExecutionResult;
use ou_workers::cron::HandlerError;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What starts a playbook on a case that opens, and on one that a detection joins.
const OPENED: &str = "Case Opened";
const JOINED: &str = "Detection Added";

const DECIDE_JOB: &str = "SecurityAutomaticResponse:Decide";
const PLAYBOOKS_JOB: &str = "SecurityCases:StartPlaybooks";
const TRIAGE_JOB: &str = "SecurityCases:TriageNewCase";

/// What the rule `rule` finds about `address`, now.
fn found(shop: &AiProject, rule: &str, address: &str) -> SecurityDetectionSignal {
    SecurityDetectionSignal {
        title: rule.to_string(),
        severity: "High".to_string(),
        fingerprint: format!("{rule}:{address}"),
        group_value: Some(address.to_string()),
        mitre_techniques: vec!["T1110.001".to_string()],
        ..shop.signal()
    }
}

/// The project's cases, in the order they were opened.
async fn cases(shop: &AiProject) -> TestResult<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCase" WHERE "projectId" = $1 ORDER BY "caseNumber""#,
    )
    .bind(shop.id)
    .fetch_all(&shop.pool)
    .await?)
}

/// What a worker may start now: the names of the jobs, in the order they were written.
async fn waiting(pool: &PgPool) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "payload"->>'jobName' FROM "ou_jobs"
           WHERE "payload"->>'jobName' = ANY($1) AND "status" = 'queued'
             AND "available_at" <= NOW()
           GROUP BY 1 ORDER BY MIN("id")"#,
    )
    .bind(vec![DECIDE_JOB, PLAYBOOKS_JOB, TRIAGE_JOB])
    .fetch_all(pool)
    .await?)
}

/// Empties the queue.
async fn forget_jobs(pool: &PgPool) -> TestResult {
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(pool)
        .await?;
    Ok(())
}

/// Does the job that `payload` asks for: which try it is, and of how many.
async fn try_it(
    shop: &AiProject,
    payload: &Value,
    attempt_of: (i32, i32),
) -> Result<JobExecutionResult, HandlerError> {
    let model = Arc::<ScriptedModel>::clone(&shop.model);
    try_follow_up(&shop.services.deps, Some(model), payload, attempt_of).await
}

/// The next server takes up what waits. It does each twice, as one whose end could not be written
/// down is done.
async fn next_server(shop: &AiProject) -> TestResult {
    while let Some(payload) = take_follow_up(&shop.pool).await? {
        for attempt in [1, 2] {
            try_it(shop, &payload, (attempt, 10)).await?;
        }
    }
    Ok(())
}

/// Gives the table `from` the name `to`: what reads it fails until it has its own again.
async fn rename(pool: &PgPool, from: &str, to: &str) -> TestResult {
    let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// Tries the job that `payload` asks for while the database has no `table`: it fails.
async fn assert_waits_for(
    shop: &AiProject,
    payload: &Value,
    table: &str,
    attempt_of: (i32, i32),
) -> TestResult {
    rename(&shop.pool, table, "Away").await?;
    let tried = try_it(shop, payload, attempt_of).await;
    rename(&shop.pool, "Away", table).await?;
    assert!(
        matches!(tried, Err(HandlerError::Failed(_))),
        "{table}: {tried:?}"
    );
    Ok(())
}

/// The lines of the case's timeline of `event_type`.
async fn lines(shop: &AiProject, case: Uuid, event_type: &str) -> TestResult<Vec<String>> {
    let lines = shop.timeline(case, event_type).await?;
    Ok(lines.into_iter().map(|(line, _)| line).collect())
}

/// A policy in its trial run that acts on password guessing.
async fn add_policy(shop: &AiProject) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "SecurityAutomaticResponsePolicy" ("_id", "version", "projectId", "kind",
               "name", "mode", "blockAction", "duration", "matchConditions", "createdAt",
               "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, 'PasswordGuessing', 'Password Guessing', 'TrialRun',
               'Block', 'OneHour', $2, NOW(), NOW())"#,
    )
    .bind(shop.id)
    .bind(json!({ "mitreTechniques": ["T1110"] }))
    .execute(&shop.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn what_a_detection_starts_is_written_with_it_and_the_next_server_starts_it_once(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    let deps = &shop.services.deps;
    shop.add_playbook("Sign them out", OPENED, note_step())
        .await?;
    shop.add_playbook("Look again", JOINED, note_step()).await?;
    add_policy(&shop).await?;

    // Where its detection or what it starts cannot be written, the case is not opened either.
    let first = found(&shop, "Failed sign-ins", ADDRESS);
    for (table, about) in [("SecurityDetection", ""), ("ou_jobs", TRIAGE_JOB)] {
        refuse_inserts(&pool, table, about, 1, PASSES).await?;
        record_detections(deps, vec![first.clone()]).await;
        assert!(cases(&shop).await?.is_empty(), "{table}");
        assert!(waiting(&pool).await?.is_empty(), "{table}");
    }

    // The next run finds it again. The server stops as soon as the case is written.
    record_detections(deps, vec![first.clone()]).await;
    let opened = cases(&shop).await?;
    assert_eq!(opened.len(), 1);
    let case = opened[0];
    assert_eq!(
        waiting(&pool).await?,
        [DECIDE_JOB, PLAYBOOKS_JOB, TRIAGE_JOB]
    );
    assert!(shop.started_playbooks(case, OPENED).await?.is_empty());
    assert!(shop.runs(case, TRIAGE).await?.is_empty());

    next_server(&shop).await?;
    assert_eq!(
        shop.started_playbooks(case, OPENED).await?,
        ["Sign them out"]
    );
    assert_eq!(shop.runs(case, TRIAGE).await?.len(), 1);

    // One that joins the case starts what waits for it, and nothing that the case started.
    forget_jobs(&pool).await?;
    let joins = found(&shop, "Sign-in from two countries", ADDRESS);
    record_detections(deps, vec![joins]).await;
    assert_eq!(waiting(&pool).await?, [DECIDE_JOB, PLAYBOOKS_JOB]);
    next_server(&shop).await?;
    assert_eq!(shop.started_playbooks(case, JOINED).await?, ["Look again"]);
    // One that is on its case already is decided about once more.
    forget_jobs(&pool).await?;
    record_detections(deps, vec![first]).await;
    assert_eq!(waiting(&pool).await?, [DECIDE_JOB]);
    assert_eq!(cases(&shop).await?, opened);
    assert_eq!(
        shop.started_playbooks(case, OPENED).await?,
        ["Sign them out"]
    );
    assert_eq!(shop.runs(case, TRIAGE).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_new_case_s_playbooks_and_triage_start_though_the_database_fails_at_first() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    shop.add_playbook("Sign them out", OPENED, note_step())
        .await?;
    let signal = found(&shop, "Failed sign-ins", ADDRESS);
    record_detections(&shop.services.deps, vec![signal]).await;
    let case = cases(&shop).await?[0];
    let playbooks = take_follow_up(&pool).await?.ok_or("no playbooks wait")?;
    let triage = take_follow_up(&pool).await?.ok_or("no triage waits")?;

    // The playbooks, the case, its priorities, or what says whether it may be triaged.
    for (payload, table) in [
        (&playbooks, "SecurityPlaybook"),
        (&playbooks, "SecurityCase"),
        (&playbooks, "SecurityCasePriority"),
        (&triage, "SecurityCase"),
        (&triage, "Project"),
        (&triage, "AIRun"),
    ] {
        assert_waits_for(&shop, payload, table, (1, 10)).await?;
    }
    // The run itself.
    for (payload, table) in [(&playbooks, "SecurityPlaybookRun"), (&triage, "AIRun")] {
        refuse_inserts(&pool, table, "", 1, PASSES).await?;
        let tried = try_it(&shop, payload, (2, 10)).await;
        assert!(
            matches!(tried, Err(HandlerError::Failed(_))),
            "{table}: {tried:?}"
        );
    }
    assert!(shop.started_playbooks(case, OPENED).await?.is_empty());
    assert!(shop.runs(case, TRIAGE).await?.is_empty());
    // Another try follows: there is nothing to say yet.
    assert!(lines(&shop, case, "PlaybookRun").await?.is_empty());
    assert!(lines(&shop, case, "AiTriage").await?.is_empty());

    for attempt in [3, 4] {
        try_it(&shop, &playbooks, (attempt, 10)).await?;
        try_it(&shop, &triage, (attempt, 10)).await?;
    }
    assert_eq!(
        shop.started_playbooks(case, OPENED).await?,
        ["Sign them out"]
    );
    assert_eq!(shop.runs(case, TRIAGE).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn what_could_not_be_started_stands_on_the_case_with_what_a_person_can_do() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    shop.add_playbook("Sign them out", OPENED, note_step())
        .await?;
    let signal = found(&shop, "Failed sign-ins", ADDRESS);
    record_detections(&shop.services.deps, vec![signal]).await;
    let case = cases(&shop).await?[0];
    let playbooks = take_follow_up(&pool).await?.ok_or("no playbooks wait")?;
    let triage = take_follow_up(&pool).await?.ok_or("no triage waits")?;
    let last = (10, 10);

    assert_waits_for(&shop, &playbooks, "SecurityPlaybook", last).await?;
    refuse_inserts(&pool, "SecurityPlaybookRun", "", 1, PASSES).await?;
    let tried = try_it(&shop, &playbooks, last).await;
    assert!(matches!(tried, Err(HandlerError::Failed(_))), "{tried:?}");
    assert_eq!(
        lines(&shop, case, "PlaybookRun").await?,
        [
            "⚠️ Could not start the **Case Opened** playbooks of this case. See which of them it needs, and start each with **Run Playbook**.",
            "⚠️ Could not start playbook **Sign them out** when the case opened. Start it with **Run Playbook**.",
        ]
    );
    assert_waits_for(&shop, &triage, "AIRun", last).await?;
    assert_eq!(
        lines(&shop, case, "AiTriage").await?,
        ["⚠️ **OneUptime AI** could not triage this case when it opened. Start it with **Triage with AI**."]
    );

    // A playbook that cannot run on the case as it is, is not tried again: the case says why.
    let elsewhere = found(&shop, "Failed sign-ins", "198.51.100.7");
    record_detections(&shop.services.deps, vec![elsewhere]).await;
    let refused = cases(&shop).await?[1];
    let playbooks = take_follow_up(&pool).await?.ok_or("no playbooks wait")?;
    refuse_inserts(&pool, "SecurityPlaybookRun", "", 1, REFUSED).await?;
    try_it(&shop, &playbooks, (1, 10)).await?;
    let said = lines(&shop, refused, "PlaybookRun").await?;
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with("⚠️ Could not start playbook **Sign them out** when the case opened. ")
            && !said[0].contains("Run Playbook"),
        "{said:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_playbooks_of_a_new_case_do_not_wait_for_the_cases_that_open_after_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    shop.add_playbook("Sign them out", OPENED, note_step())
        .await?;
    // The second case's detection takes as long to write as the test holds the lock.
    sqlx::raw_sql(
        r#"CREATE FUNCTION "wait_for_the_test"() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
             IF NEW."groupValue" = '198.51.100.7' THEN PERFORM pg_advisory_xact_lock(18794); END IF;
             RETURN NEW;
           END $$;
           CREATE TRIGGER "wait_for_the_test" BEFORE INSERT ON "SecurityDetection"
           FOR EACH ROW EXECUTE FUNCTION "wait_for_the_test"()"#,
    )
    .execute(&pool)
    .await?;
    let mut lock = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(18794)")
        .execute(&mut *lock)
        .await?;

    let signals = [ADDRESS, "198.51.100.7"].map(|address| found(&shop, "Failed sign-ins", address));
    let records = record_detections(&shop.services.deps, Vec::from(signals));
    let starts = async {
        while !waiting(&pool).await?.contains(&PLAYBOOKS_JOB.to_string()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        next_server(&shop).await?;
        let opened = cases(&shop).await?;
        lock.rollback().await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(opened)
    };
    let (recorded, opened) = tokio::join!(records, starts);
    let opened = opened?;
    assert_eq!(opened.len(), 1, "the second case is written later");
    assert_eq!(recorded.cases_opened, 2);
    assert_eq!(
        shop.started_playbooks(opened[0], OPENED).await?,
        ["Sign them out"]
    );
    Ok(())
}

#[tokio::test]
async fn what_follows_from_a_triage_is_written_with_it_and_happens_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    shop.add_playbook("Contain the host", MALICIOUS_TRIGGER, note_step())
        .await?;
    let case = shop.open_case("Failed sign-ins", "High", ADDRESS).await?;
    shop.model.answers([Answer::Writes(malicious(None))]);
    let run = shop.claim(case, TRIAGE).await?;
    run_security_case(&shop.services, run).await;
    // The server stops as soon as the triage is written.
    assert_eq!(shop.case(case).await?["aiVerdict"], "Likely Malicious");
    assert!(shop.runs(case, LOOK).await?.is_empty());
    let follows = take_follow_up(&pool).await?.ok_or("nothing follows")?;

    // OneUptime AI cannot take the case up yet: the playbooks do not wait for it.
    assert_waits_for(&shop, &follows, "AIRun", (1, 10)).await?;
    assert_eq!(
        shop.started_playbooks(case, MALICIOUS_TRIGGER).await?,
        ["Contain the host"]
    );
    assert!(shop.runs(case, LOOK).await?.is_empty());
    for attempt in [2, 3] {
        try_it(&shop, &follows, (attempt, 10)).await?;
    }
    assert_eq!(
        shop.started_playbooks(case, MALICIOUS_TRIGGER).await?,
        ["Contain the host"]
    );
    assert_eq!(shop.runs(case, LOOK).await?.len(), 1);
    assert_eq!(shop.case(case).await?["aiResponseState"], "Working");
    Ok(())
}

#[tokio::test]
async fn a_case_that_could_not_be_taken_up_after_its_triage_says_so() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    let case = shop.open_case("Failed sign-ins", "High", ADDRESS).await?;
    shop.model.answers([Answer::Writes(malicious(None))]);
    let run = shop.claim(case, TRIAGE).await?;
    run_security_case(&shop.services, run).await;
    let follows = take_follow_up(&pool).await?.ok_or("nothing follows")?;
    assert_waits_for(&shop, &follows, "AIRun", (9, 10)).await?;
    assert!(lines(&shop, case, "AiResponse").await?.is_empty());
    assert_waits_for(&shop, &follows, "AIRun", (10, 10)).await?;
    assert_eq!(
        lines(&shop, case, "AiResponse").await?,
        ["⚠️ **OneUptime AI** could not take up this case after its triage. Look at it yourself, or start it with **Respond with AI**."]
    );
    Ok(())
}

/// A person opens a case through its hooks.
async fn open_by_hand(shop: &AiProject, title: &str) -> TestResult<Result<Uuid, DbError>> {
    let record: PgRow = [
        ("projectId", json!(shop.id)),
        ("title", json!(title)),
        ("source", json!("Manual")),
    ]
    .map(|(column, value)| (column.to_string(), value))
    .into_iter()
    .collect();
    let table = find_table("SecurityCase").ok_or("no SecurityCase")?;
    let service = &shop.services.deps.service;
    let created = service
        .create(table, record, &InteractionProps::root(), Vec::new())
        .await;
    Ok(match created {
        Ok(created) => {
            let id = created.record.get("_id").and_then(Value::as_str);
            Ok(id.ok_or("the case has no id")?.parse()?)
        }
        Err(error) => Err(error),
    })
}

#[tokio::test]
async fn a_case_opened_by_hand_is_written_with_the_playbooks_that_wait_for_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let shop = ai_project(&pool).await?;
    let worker = StoredJobs::new(&shop.services.deps).await?;
    open_by_hand(&shop, "Lost laptop").await??;
    assert!(waiting(&pool).await?.is_empty(), "no playbook waits for it");

    shop.add_playbook("Lock the laptop", OPENED, note_step())
        .await?;
    refuse_inserts(&pool, "ou_jobs", PLAYBOOKS_JOB, 1, PASSES).await?;
    assert!(open_by_hand(&shop, "Stolen laptop").await?.is_err());
    assert_eq!(cases(&shop).await?.len(), 1);

    let case = open_by_hand(&shop, "Stolen laptop").await??;
    assert_eq!(waiting(&pool).await?, [PLAYBOOKS_JOB]);
    assert!(shop.started_playbooks(case, OPENED).await?.is_empty());
    // The server's worker tries again until the database takes the run.
    refuse_inserts(&pool, "SecurityPlaybookRun", "", 2, PASSES).await?;
    let tries = worker.run(PLAYBOOKS_JOB).await?;
    assert_eq!(tries.len(), 3, "{tries:?}");
    assert_eq!(tries[2], Ok(format!("Case {case}: started 1")));
    assert_eq!(
        shop.started_playbooks(case, OPENED).await?,
        ["Lock the laptop"]
    );
    Ok(())
}
