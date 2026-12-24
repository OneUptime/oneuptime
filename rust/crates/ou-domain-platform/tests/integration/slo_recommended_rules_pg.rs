//! "Add recommended rules" over PostgreSQL (#17471): the burn rate rules an SLO is missing are
//! added once, however many ask at the same moment, and one SLO never stops the next.

use crate::common::{member_with_grants, send_json, user_headers, HttpResponse, TestResult};
use crate::form_conversations_pg::{hold, until, SOMEBODY_WAITS};
use crate::slo_recommended_policy_pg::{names, Served};
use axum::http::{Method, StatusCode};
use ou_domain_platform::testing::ensure_project;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

const RULES: &str = "ServiceLevelObjectiveBurnRateRule";
const PREVIEW: &str = "/api/service-level-objective-burn-rate-rule/recommended-rules";
const ADD: &str = "/api/service-level-objective-burn-rate-rule/recommended-rules/add";
const BULK_ADD: &str = "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk/add";
/// The recommended rules of a window of 30 days.
const ALL: [&str; 3] = ["Fast burn", "Slow burn", "Slow leak"];

type Caller<'a> = &'a [(&'a str, &'a str)];

async fn ask(
    served: &Served,
    caller: Caller<'_>,
    path: &str,
    slo: Uuid,
) -> TestResult<HttpResponse> {
    let body = json!({ "serviceLevelObjectiveId": slo });
    send_json(&served.platform.router, Method::POST, path, caller, &body).await
}

/// What a bulk add answers for each of `slos`.
async fn add_to(served: &Served, caller: Caller<'_>, slos: &[Uuid]) -> TestResult<Vec<Value>> {
    let body = json!({ "serviceLevelObjectiveIds": slos });
    let router = &served.platform.router;
    let answer = send_json(router, Method::POST, BULK_ADD, caller, &body).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let results = answer.json()?["results"].as_array().cloned();
    Ok(results.ok_or("no results")?)
}

/// The rules one of the two routes says it added to `slo`.
async fn add(
    served: &Served,
    caller: Caller<'_>,
    path: &str,
    slo: Uuid,
) -> TestResult<Vec<String>> {
    let rules = if path == BULK_ADD {
        let results = add_to(served, caller, &[slo]).await?;
        let rules = results[0]["rules"].clone();
        let status = if rules == json!([]) {
            "NothingMissing"
        } else {
            "Added"
        };
        assert_eq!(results[0]["status"], status, "{}", results[0]);
        rules
    } else {
        let answer = ask(served, caller, path, slo).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
        answer.json()?["rules"].clone()
    };
    Ok(names(&rules).into_iter().map(str::to_string).collect())
}

/// The id, the name and the severity of each rule `slo` has, from the first added.
async fn rules_of(pool: &PgPool, slo: Uuid) -> TestResult<Vec<(String, String, Option<String>)>> {
    Ok(sqlx::query_as(
        r#"SELECT rule."_id"::text, rule."name"::text, severity."name"::text
           FROM "ServiceLevelObjectiveBurnRateRule" rule
           LEFT JOIN "AlertSeverity" severity ON severity."_id" = rule."alertSeverityId"
           WHERE rule."serviceLevelObjectiveId" = $1
           ORDER BY rule."createdAt""#,
    )
    .bind(slo)
    .fetch_all(pool)
    .await?)
}

async fn names_of(pool: &PgPool, slo: Uuid) -> TestResult<Vec<String>> {
    let rules = rules_of(pool, slo).await?;
    Ok(rules.into_iter().map(|(_, name, _)| name).collect())
}

/// Whether two requests wait to write to a table.
const TWO_WAIT: &str = r#"SELECT count(*) > 1
    FROM pg_locks
    WHERE NOT granted AND "relation" = to_regclass($1)
      AND "database" = (SELECT oid FROM pg_database WHERE datname = current_database())"#;

/// The second request comes when the first has found what is missing and has not written it yet: a
/// double click, or a second tab beside the bulk action of the list.
#[tokio::test]
async fn two_requests_at_once_add_each_rule_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let project = served.project_id.to_string();
    let user = Uuid::new_v4().to_string();
    let owner = user_headers(&user, &project);
    let table = format!(r#""{RULES}""#);

    for (first, second) in [(ADD, ADD), (ADD, BULK_ADD), (BULK_ADD, ADD)] {
        let slo = served.slo("Payments").await?;
        let held = hold(&pool, RULES).await?;
        let late = async {
            until(&pool, SOMEBODY_WAITS, &table).await?;
            let release = async {
                // Time for the second to find the same rules missing, were it not to wait.
                let both = until(&pool, TWO_WAIT, &table);
                let _ = tokio::time::timeout(Duration::from_secs(2), both).await;
                held.commit().await?;
                TestResult::Ok(())
            };
            let (told, released) = tokio::join!(add(&served, &owner, second, slo), release);
            released?;
            told
        };
        let (early, late) = tokio::join!(add(&served, &owner, first, slo), late);
        assert_eq!(early?, ALL, "{first}");
        assert_eq!(late?, [""; 0], "{second} while {first}");
        assert_eq!(names_of(&pool, slo).await?, ALL, "{first}, {second}");
    }
    assert_eq!(served.platform.audited(RULES).len(), 9);

    pool.close().await;
    Ok(())
}

/// The database refuses `rule` of `slo`, as one that ran out of room would.
async fn refuse_rule(pool: &PgPool, slo: Uuid, rule: &str) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"CREATE FUNCTION refuse_rule() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF NEW."serviceLevelObjectiveId" = '{slo}' AND NEW."name" = '{rule}'
               THEN RAISE EXCEPTION 'no space left on device pg_wal';
               END IF;
               RETURN NEW;
           END $$;
           CREATE TRIGGER refuse_rule BEFORE INSERT ON "{RULES}"
               FOR EACH ROW EXECUTE FUNCTION refuse_rule();"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn severity(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    order: i16,
    archived: bool,
) -> TestResult {
    sqlx::query(
        r##"INSERT INTO "AlertSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order", "isArchived",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, NOW(), NOW())"##,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(name)
    .bind(Uuid::new_v4().to_string())
    .bind(order)
    .bind(archived)
    .execute(pool)
    .await?;
    Ok(())
}

/// What a bulk add says of an SLO: its status, the rules it got, and why not all.
fn told(result: &Value) -> (&str, Vec<&str>, Option<&str>) {
    (
        result["status"].as_str().unwrap_or_default(),
        names(&result["rules"]),
        result["message"].as_str(),
    )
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
    for (name, order, archived) in [
        ("Retired", 1, true),
        ("Critical", 2, false),
        ("Low", 7, false),
    ] {
        severity(&pool, served.project_id, name, order, archived).await?;
    }

    let first = served.slo("First").await?;
    let failing = served.slo("Failing").await?;
    refuse_rule(&pool, failing, "Slow burn").await?;
    let foreign = served.slo_of(other_project, "Another project's").await?;
    let last = served.slo("Last").await?;

    let results = add_to(&served, &owner, &[first, failing, foreign, last]).await?;
    assert_eq!(
        results.iter().map(told).collect::<Vec<_>>(),
        [
            ("Added", ALL.to_vec(), None),
            ("Failed", vec!["Fast burn"], Some("The recommended rules could not all be added to this SLO. Adding them again adds only what is still missing.")),
            ("Refused", vec![], Some("Service Level Objective not found.")),
            ("Added", ALL.to_vec(), None),
        ]
    );
    let asked = [first, failing, foreign, last].map(|slo| json!(slo));
    let answered: Vec<Value> = results
        .iter()
        .map(|result| result["serviceLevelObjectiveId"].clone())
        .collect();
    assert_eq!(answered, asked);

    // Each rule is named as it is kept: a page at the most severe, a ticket at the least.
    for (slo, result) in [
        (first, &results[0]),
        (failing, &results[1]),
        (last, &results[3]),
    ] {
        let named: Vec<(String, String, Option<String>)> = result["rules"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|rule| {
                let text = |field: &str| rule[field].as_str().map(str::to_string);
                (
                    text("id").unwrap_or_default(),
                    text("name").unwrap_or_default(),
                    text("alertSeverityName"),
                )
            })
            .collect();
        let severities = ["Critical", "Critical", "Low"].map(|name| Some(name.to_string()));
        assert!(named
            .iter()
            .map(|rule| &rule.2)
            .eq(&severities[..named.len()]));
        assert_eq!(rules_of(&pool, slo).await?, named);
    }
    assert_eq!(names_of(&pool, foreign).await?, [""; 0]);

    // Asked for that SLO alone, the failure is the answer, without the words of the database.
    let failed = ask(&served, &owner, ADD, failing).await?;
    assert_eq!(failed.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!failed.text()?.contains("pg_wal"), "{}", failed.text()?);
    let missing = ask(&served, &owner, PREVIEW, failing).await?.json()?;
    assert_eq!(names(&missing["rules"]), ["Slow burn", "Slow leak"]);

    // Once there is room, only what is still missing is added.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"DROP TRIGGER refuse_rule ON "{RULES}""#
    )))
    .execute(&pool)
    .await?;
    let results = add_to(&served, &owner, &[first, failing]).await?;
    assert_eq!(
        results.iter().map(told).collect::<Vec<_>>(),
        [
            ("NothingMissing", vec![], None),
            ("Added", vec!["Slow burn", "Slow leak"], None),
        ]
    );
    assert_eq!(names_of(&pool, failing).await?, ALL);

    pool.close().await;
    Ok(())
}

/// Who may create rules of some SLOs only is refused by the create itself, with its reason.
#[tokio::test]
async fn an_slo_the_caller_may_not_add_to_is_refused() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let project = served.project_id.to_string();
    let slo = served.slo("Payments").await?;
    let user = Uuid::new_v4().to_string();
    let labels = [Uuid::new_v4().to_string()];
    let scoped = member_with_grants(
        &user,
        &project,
        &[
            ("ReadServiceLevelObjective", &[]),
            ("CreateServiceLevelObjectiveBurnRateRule", &labels),
        ],
    );

    let one = ask(&served, &scoped, ADD, slo).await?;
    assert_eq!(
        one.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        one.text()?
    );
    let why = one.json()?["error"].as_str().map(str::to_string);
    let unknown = Uuid::new_v4();
    let results = add_to(&served, &scoped, &[slo, unknown]).await?;
    assert_eq!(told(&results[0]), ("Refused", vec![], why.as_deref()));
    let not_found = Some("Service Level Objective not found.");
    assert_eq!(told(&results[1]), ("Refused", vec![], not_found));
    assert!(why.is_some_and(|why| !why.is_empty()));

    let owner = user_headers(&user, &project);
    for path in [PREVIEW, ADD] {
        let named = json!({ "serviceLevelObjectiveId": "payments" });
        let malformed =
            send_json(&served.platform.router, Method::POST, path, &owner, &named).await?;
        assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            malformed.json()?,
            json!({ "error": "serviceLevelObjectiveId must be the ID of a Service Level Objective." })
        );
    }
    assert_eq!(names_of(&pool, slo).await?, [""; 0]);

    pool.close().await;
    Ok(())
}
