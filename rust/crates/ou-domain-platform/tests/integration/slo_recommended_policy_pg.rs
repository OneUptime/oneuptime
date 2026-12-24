//! "Use the recommended policy" over PostgreSQL: the tiers an SLO is missing are created as the
//! caller through the database's service, once, and all of them or none.

use crate::common::{
    api_key_headers, mcp_member_headers, member_headers, member_with_blocked_headers,
    member_with_grants, send_json, user_headers, HttpResponse, TestResult,
};
use crate::hooked_platform::HookedPlatform;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use futures::future::join_all;
use ou_domain_platform::testing::ensure_project;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const TIERS: &str = "ServiceLevelObjectiveErrorBudgetPolicyTier";
const ADD: &str = "/api/service-level-objective-error-budget-policy-tier/recommended-policy/add";
const BULK_ADD: &str =
    "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add";

/// The platform, and a project of its own.
pub(crate) struct Served {
    pub(crate) platform: HookedPlatform,
    pub(crate) project_id: Uuid,
}

impl Served {
    pub(crate) async fn over(pool: &PgPool) -> TestResult<Self> {
        let project_id = Uuid::new_v4();
        ensure_project(pool, project_id).await?;
        Ok(Self {
            platform: HookedPlatform::over(pool)?,
            project_id,
        })
    }

    /// An SLO of `project_id` that is not due to be evaluated for two hours.
    pub(crate) async fn slo_of(&self, project_id: Uuid, name: &str) -> TestResult<Uuid> {
        let slo_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" (
                   "_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage",
                   "currentSliPercentage", "errorBudgetRemainingPercentage",
                   "errorBudgetRemainingSeconds", "currentBurnRate", "sloStatus", "windowType",
                   "windowDays", "multiMonitorMode", "atRiskThresholdPercentage",
                   "deploymentsAllowed", "nextEvaluationAt", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, $4, 'Monitor Uptime', 99.9, 99.95, 85.0, 2200, 0.4, 'Healthy',
                   'Rolling', 30, 'Any Monitor Down', 20, TRUE, $5, NOW(), NOW()
               )"#,
        )
        .bind(slo_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("slo-{}", slo_id.simple()))
        .bind(Utc::now() + Duration::hours(2))
        .execute(&self.platform.pool)
        .await?;
        Ok(slo_id)
    }

    pub(crate) async fn slo(&self, name: &str) -> TestResult<Uuid> {
        self.slo_of(self.project_id, name).await
    }

    /// A tier the team made by hand.
    async fn own_tier(&self, slo_id: Uuid, name: &str, threshold: i32) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier" (
                   "_id", "version", "projectId", "serviceLevelObjectiveId", "name",
                   "thresholdPercentage", "whatWeDo", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, 'Our own agreement.', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project_id)
        .bind(slo_id)
        .bind(name)
        .bind(threshold)
        .execute(&self.platform.pool)
        .await?;
        Ok(())
    }

    /// The database refuses the last tier of `slo_id`, as one that ran out of room would.
    async fn refuse_last_tier_of(&self, slo_id: Uuid) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"CREATE OR REPLACE FUNCTION refuse_last_tier() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                   IF NEW."serviceLevelObjectiveId" = '{slo_id}' AND NEW."thresholdPercentage" = 0
                   THEN RAISE EXCEPTION 'no space left on device pg_wal';
                   END IF;
                   RETURN NEW;
               END $$;
               CREATE OR REPLACE TRIGGER refuse_last_tier
                   BEFORE INSERT ON "ServiceLevelObjectiveErrorBudgetPolicyTier"
                   FOR EACH ROW EXECUTE FUNCTION refuse_last_tier();"#
        )))
        .execute(&self.platform.pool)
        .await?;
        Ok(())
    }

    /// Each tier's name and threshold, from the highest.
    async fn tiers_of(&self, slo_id: Uuid) -> TestResult<Vec<(String, f64)>> {
        Ok(sqlx::query_as(
            r#"SELECT "name"::text, "thresholdPercentage"::float8
               FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
               WHERE "serviceLevelObjectiveId" = $1
               ORDER BY "thresholdPercentage" DESC"#,
        )
        .bind(slo_id)
        .fetch_all(&self.platform.pool)
        .await?)
    }

    async fn next_evaluation_of(&self, slo_id: Uuid) -> TestResult<DateTime<Utc>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "nextEvaluationAt" FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
        )
        .bind(slo_id)
        .fetch_one(&self.platform.pool)
        .await?)
    }

    async fn add(&self, caller: &[(&str, &str)], slo_id: Uuid) -> TestResult<HttpResponse> {
        let body = json!({ "serviceLevelObjectiveId": slo_id });
        send_json(&self.platform.router, Method::POST, ADD, caller, &body).await
    }

    async fn add_to(&self, caller: &[(&str, &str)], slo_ids: &[Uuid]) -> TestResult<Vec<Value>> {
        let body = json!({ "serviceLevelObjectiveIds": slo_ids });
        let answer =
            send_json(&self.platform.router, Method::POST, BULK_ADD, caller, &body).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
        Ok(answer.json()?["results"]
            .as_array()
            .ok_or("no results")?
            .clone())
    }

    /// What the audit log was told of tiers: each entry's operation, and who did it.
    fn audited(&self) -> Vec<(String, String, Option<String>)> {
        self.platform
            .audited(TIERS)
            .into_iter()
            .map(|event| (event.operation, event.actor_type, event.user_id))
            .collect()
    }

    /// What the workflows were told of tiers.
    fn triggered(&self) -> Vec<(String, String)> {
        self.platform
            .triggered(TIERS)
            .into_iter()
            .map(|event| (event.trigger, event.record_id))
            .collect()
    }
}

fn whole_policy() -> Vec<(String, f64)> {
    vec![
        ("Caution".to_string(), 50.0),
        ("Reliability first".to_string(), 25.0),
        ("Budget exhausted".to_string(), 0.0),
    ]
}

/// The names of the tiers, or the rules, an answer lists.
pub(crate) fn names(listed: &Value) -> Vec<&str> {
    listed
        .as_array()
        .map(|listed| listed.iter().filter_map(|row| row["name"].as_str()))
        .map(Iterator::collect)
        .unwrap_or_default()
}

#[tokio::test]
async fn each_recommended_tier_is_created_as_one_added_by_hand_is() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let project = served.project_id.to_string();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Sam', 'sam@example.test', 'sam', NOW(), NOW())"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    let user = user_id.to_string();
    let owner = user_headers(&user, &project);

    let slo = served.slo("Payments").await?;
    let answer = served.add(&owner, slo).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let answer = answer.json()?;
    let tiers = answer["tiers"].as_array().ok_or("no tiers")?;
    let told: Vec<(&str, f64, &str, bool)> = tiers
        .iter()
        .map(|tier| {
            (
                tier["name"].as_str().unwrap_or_default(),
                tier["thresholdPercentage"].as_f64().unwrap_or(-1.0),
                tier["whatWeDo"].as_str().unwrap_or_default(),
                tier["freezesDeployments"] == true,
            )
        })
        .collect();
    // SLO_RECOMMENDED_POLICY_TIERS.
    assert_eq!(
        told,
        [
            ("Caution", 50.0, "Half of the error budget is spent. Review risky changes before they ship, and find out what has been spending the budget.", false),
            ("Reliability first", 25.0, "Reliability comes first. Only reliability improvements and critical fixes ship until the budget recovers.", false),
            ("Budget exhausted", 0.0, "The error budget is spent. Freeze non-critical releases: only fixes for this SLO's reliability and security fixes ship until the budget is back.", true),
        ]
    );

    // The rows say who created them, and raise nothing until someone switches that on.
    type Row = (
        Uuid,
        String,
        f64,
        String,
        bool,
        bool,
        bool,
        bool,
        Option<Uuid>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        r#"SELECT "_id", "name"::text, "thresholdPercentage"::float8, "whatWeDo"::text,
                  "freezesDeployments", "isEnabled", "shouldCreateAlert", "shouldCreateIncident",
                  "createdByUserId", "createdByActorType"::text
           FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
           WHERE "serviceLevelObjectiveId" = $1 AND "projectId" = $2
           ORDER BY "thresholdPercentage" DESC"#,
    )
    .bind(slo)
    .bind(served.project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows.len(), 3);
    for (row, (tier, told)) in rows.iter().zip(tiers.iter().zip(&told)) {
        assert_eq!(tier["id"], row.0.to_string());
        assert_eq!((row.1.as_str(), row.2, row.3.as_str(), row.4), *told);
        assert_eq!((row.5, row.6, row.7), (true, false, false));
        assert_eq!((row.8, row.9.as_deref()), (Some(user_id), Some("User")));
    }

    // The audit log and the workflows hear of each, and the SLO is evaluated again at once.
    assert_eq!(
        served.audited(),
        vec![("create".to_string(), "User".to_string(), Some(user.clone())); 3]
    );
    let created: Vec<(String, String)> = rows
        .iter()
        .map(|row| ("on-create".to_string(), row.0.to_string()))
        .collect();
    assert_eq!(served.triggered(), created);
    assert!(served.next_evaluation_of(slo).await? <= Utc::now());

    // Asked again, however the SLO is written, there is nothing left to add.
    let named =
        json!({ "serviceLevelObjectiveId": format!(" {} ", slo.to_string().to_uppercase()) });
    let again = send_json(&served.platform.router, Method::POST, ADD, &owner, &named).await?;
    assert_eq!(again.json()?, json!({ "tiers": [] }));
    let results = served.add_to(&owner, &[slo]).await?;
    assert_eq!(
        results,
        [json!({
            "serviceLevelObjectiveId": slo,
            "status": "NothingMissing",
            "tiers": [],
            "message": null,
        })]
    );
    assert_eq!(served.tiers_of(slo).await?, whole_policy());
    assert_eq!(served.audited().len(), 3);

    // An API key's tiers are the key's.
    let by_key = served.slo("Checkout").await?;
    let results = served.add_to(&api_key_headers(&project), &[by_key]).await?;
    assert_eq!(results[0]["status"], "Added");
    assert_eq!(results[0]["message"], Value::Null);
    let actors: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT DISTINCT "createdByActorType"::text
           FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
           WHERE "serviceLevelObjectiveId" = $1 AND "createdByUserId" IS NULL"#,
    )
    .bind(by_key)
    .fetch_all(&pool)
    .await?;
    assert_eq!(actors, [Some("APIKey".to_string())]);
    assert_eq!(served.tiers_of(by_key).await?, whole_policy());

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn asking_twice_at_once_adds_each_tier_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let project = served.project_id.to_string();
    let user = Uuid::new_v4().to_string();
    let owner = user_headers(&user, &project);
    let slo = served.slo("Payments").await?;

    let answers = join_all((0..6).map(|_| served.add(&owner, slo))).await;
    let mut added = Vec::new();
    for answer in answers {
        let answer = answer?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
        added.push(names(&answer.json()?["tiers"]).len());
    }
    added.sort_unstable();
    assert_eq!(added, [0, 0, 0, 0, 0, 3]);
    assert_eq!(served.tiers_of(slo).await?, whole_policy());
    assert_eq!(served.audited().len(), 3);
    assert_eq!(served.triggered().len(), 3);

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn a_policy_is_added_whole_or_not_at_all() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let project = served.project_id.to_string();
    let user = Uuid::new_v4().to_string();
    // Whoever may add tiers need not be allowed to delete them.
    let adder = member_headers(
        &user,
        &project,
        "ReadServiceLevelObjective, CreateServiceLevelObjectiveErrorBudgetPolicyTier",
    );
    let slo = served.slo("Payments").await?;
    served.refuse_last_tier_of(slo).await?;

    let failed = served.add(&adder, slo).await?;
    assert_eq!(failed.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!failed.text()?.contains("pg_wal"), "{}", failed.text()?);
    assert_eq!(served.tiers_of(slo).await?, []);
    // The two it created are deleted by OneUptime, in the open.
    let operations: Vec<(String, String)> = served
        .audited()
        .into_iter()
        .map(|(operation, actor, _)| (operation, actor))
        .collect();
    assert_eq!(
        operations,
        [
            ("create", "User"),
            ("create", "User"),
            ("delete", "System"),
            ("delete", "System")
        ]
        .map(|(operation, actor)| (operation.to_string(), actor.to_string()))
    );

    // Its lock is given back, and asked again it adds the whole policy.
    sqlx::raw_sql(
        r#"DROP TRIGGER refuse_last_tier ON "ServiceLevelObjectiveErrorBudgetPolicyTier""#,
    )
    .execute(&pool)
    .await?;
    let added = served.add(&adder, slo).await?;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text()?);
    assert_eq!(served.tiers_of(slo).await?, whole_policy());

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn one_slo_never_stops_the_next() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let other_project = Uuid::new_v4();
    ensure_project(&pool, other_project).await?;
    let project = served.project_id.to_string();
    let user = Uuid::new_v4().to_string();
    let owner = user_headers(&user, &project);

    let first = served.slo("First").await?;
    let own = served.slo("Own policy").await?;
    served.own_tier(own, "Page the team", 30).await?;
    let foreign = served.slo_of(other_project, "Another project's").await?;
    let failing = served.slo("Failing").await?;
    served.refuse_last_tier_of(failing).await?;
    let partial = served.slo("Partial").await?;
    // The team's own Caution, moved: not a reason to add a second one.
    served.own_tier(partial, " caution ", 60).await?;

    let results = served
        .add_to(&owner, &[first, own, foreign, failing, partial])
        .await?;
    let told: Vec<(&str, Vec<&str>, Option<&str>)> = results
        .iter()
        .map(|result| {
            (
                result["status"].as_str().unwrap_or_default(),
                names(&result["tiers"]),
                result["message"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            ("Added", vec!["Caution", "Reliability first", "Budget exhausted"], None),
            ("OwnPolicy", vec![], None),
            ("Refused", vec![], Some("Service Level Objective not found.")),
            ("Failed", vec![], Some("The recommended policy could not be added to this SLO, so nothing was added. Adding it again adds what is missing.")),
            ("Added", vec!["Reliability first", "Budget exhausted"], None),
        ]
    );
    let ids: Vec<&Value> = results
        .iter()
        .map(|result| &result["serviceLevelObjectiveId"])
        .collect();
    assert_eq!(
        ids,
        [first, own, foreign, failing, partial]
            .map(|id| json!(id))
            .iter()
            .collect::<Vec<_>>()
    );

    assert_eq!(served.tiers_of(first).await?, whole_policy());
    assert_eq!(
        served.tiers_of(own).await?,
        [("Page the team".to_string(), 30.0)]
    );
    assert_eq!(served.tiers_of(foreign).await?, []);
    assert_eq!(served.tiers_of(failing).await?, []);
    assert_eq!(served.tiers_of(partial).await?.len(), 3);

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn who_may_not_create_tiers_adds_none() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let project = served.project_id.to_string();
    let slo = served.slo("Payments").await?;
    let refusal = "Using the recommended error budget policy takes a role that can create SLO error budget policy tiers.";

    let (viewer, blocked, delegate) = (
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
    );
    for (caller, sentence) in [
        (member_headers(&viewer, &project, "Viewer"), Some(refusal)),
        (
            member_with_blocked_headers(
                &blocked,
                &project,
                "ProjectOwner",
                "CreateServiceLevelObjectiveErrorBudgetPolicyTier",
            ),
            Some(refusal),
        ),
        (
            mcp_member_headers(&delegate, &project, "ProjectOwner", false),
            None,
        ),
    ] {
        let one = served.add(&caller, slo).await?;
        assert_eq!(one.status, StatusCode::UNPROCESSABLE_ENTITY);
        if let Some(sentence) = sentence {
            assert_eq!(one.json()?["message"], sentence);
        }
        let body = json!({ "serviceLevelObjectiveIds": [slo] });
        let many = send_json(
            &served.platform.router,
            Method::POST,
            BULK_ADD,
            &caller,
            &body,
        )
        .await?;
        assert_eq!(many.status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    // Who may create tiers of some SLOs only: each create asks again, for this SLO.
    let scoped = Uuid::new_v4().to_string();
    let labels = [Uuid::new_v4().to_string()];
    let scoped = member_with_grants(
        &scoped,
        &project,
        &[
            ("ReadServiceLevelObjective", &[]),
            ("CreateServiceLevelObjectiveErrorBudgetPolicyTier", &labels),
        ],
    );
    let one = served.add(&scoped, slo).await?;
    assert_eq!(
        one.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        one.text()?
    );
    let refused = served.add_to(&scoped, &[slo]).await?;
    assert_eq!(refused[0]["status"], "Refused");
    assert_eq!(refused[0]["message"], one.json()?["error"]);

    // Who may create tiers and read no SLO is told so, and an SLO of another project is not
    // found, whoever asks.
    let blind = Uuid::new_v4().to_string();
    let blind = member_headers(
        &blind,
        &project,
        "CreateServiceLevelObjectiveErrorBudgetPolicyTier",
    );
    let one = served.add(&blind, slo).await?;
    assert_eq!(one.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        served.add_to(&blind, &[slo]).await?[0]["message"],
        one.json()?["error"]
    );
    let other_project = Uuid::new_v4();
    ensure_project(&pool, other_project).await?;
    let other = other_project.to_string();
    let outsider = served.add(&api_key_headers(&other), slo).await?;
    assert_eq!(outsider.status, StatusCode::NOT_FOUND);
    assert_eq!(
        outsider.json()?,
        json!({ "error": "Service Level Objective not found." })
    );

    // Something that is no id at all.
    let user = Uuid::new_v4().to_string();
    let owner = user_headers(&user, &project);
    for named in [json!({}), json!({ "serviceLevelObjectiveId": "payments" })] {
        let malformed =
            send_json(&served.platform.router, Method::POST, ADD, &owner, &named).await?;
        assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            malformed.json()?,
            json!({ "error": "serviceLevelObjectiveId must be the ID of a Service Level Objective." })
        );
    }

    assert_eq!(served.tiers_of(slo).await?, []);
    assert_eq!(served.audited(), []);

    pool.close().await;
    Ok(())
}
