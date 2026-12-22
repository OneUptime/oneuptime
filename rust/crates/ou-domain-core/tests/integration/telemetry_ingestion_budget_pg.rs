//! A project's ingestion budgets today are read through
//! `/api/telemetry-ingestion-budget/*` (#14411), as Node's
//! `TelemetryIngestionBudgetAPI` read them, on a live PostgreSQL and Valkey:
//! each signal's budget and rate and where it was set - the instance, the
//! project's admin, the project's own share, a key, a team or a label - with
//! what the day's counters in Valkey say of them, and what the telemetry
//! queue refused in the past day. A counter that cannot be read is null,
//! never 0.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Duration, SecondsFormat, Timelike, Utc};
use fred::interfaces::{KeysInterface, LuaInterface};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState};
use ou_telemetry::{budget_day_key, compute_budget_day, BudgetDay};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GB: i64 = 1024 * 1024 * 1024;
const MB: i64 = 1024 * 1024;
const TIMEZONE: &str = "Asia/Kolkata";
const HSET_LUA: &str = "return redis.call('HSET', KEYS[1], unpack(ARGV))";

async fn get(
    app: &axum::Router,
    uri: &str,
    jwt: Option<&str>,
    project_id: Option<Uuid>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder().uri(uri);
    if let Some(project_id) = project_id {
        request = request.header(HEADER_PROJECT_ID, project_id.to_string());
    }
    if let Some(jwt) = jwt {
        request = request.header("cookie", format!("user-token={jwt}"));
    }
    let response = app.clone().oneshot(request.body(Body::empty())?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, json))
}

fn iso(instant: DateTime<Utc>) -> String {
    instant.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What a day's counters held, as the status tells them.
#[derive(Clone, Copy, Default)]
struct Counted {
    used: i64,
    dropped: i64,
    dropped_requests: i64,
    throttled: i64,
    warned: Option<DateTime<Utc>>,
    exhausted: Option<DateTime<Utc>>,
}

/// One scope's figures for a signal, as the status should answer them.
#[derive(Clone, Default)]
struct Figures {
    signal: &'static str,
    daily: (Option<i64>, Option<&'static str>),
    rate: (Option<i64>, Option<&'static str>),
    // None: the counters were not read.
    counted: Option<Counted>,
    percent: Value,
    state: &'static str,
    // Some: the project's own figures, with the admins' cap.
    admin: Option<Option<i64>>,
}

impl Figures {
    fn json(&self) -> Value {
        let counted = self.counted;
        let mut figures = json!({
            "dailyBudgetBytes": self.daily.0,
            "dailyBudgetSource": self.daily.1,
            "rateLimitBytesPerSecond": self.rate.0,
            "rateLimitSource": self.rate.1,
            "usedBytes": counted.map(|counted| counted.used),
            "droppedBytes": counted.map(|counted| counted.dropped),
            "droppedRequests": counted.map(|counted| counted.dropped_requests),
            "throttledRequests": counted.map(|counted| counted.throttled),
            "percentUsed": self.percent,
            "state": self.state,
            "warningCrossedAt": counted.and_then(|counted| counted.warned).map(iso),
            "exhaustedAt": counted.and_then(|counted| counted.exhausted).map(iso),
        });
        if !self.signal.is_empty() {
            figures["signal"] = json!(self.signal);
        }
        if let Some(admin) = self.admin {
            figures["adminDailyBudgetBytes"] = json!(admin);
        }
        figures
    }
}

/// What the status is checked against.
struct Fixture {
    project: Uuid,
    now: DateTime<Utc>,
    day: BudgetDay,
    reset_time: String,
    warned: DateTime<Utc>,
    exhausted: DateTime<Utc>,
    // The keys with budgets: beta, then Alpha.
    keys: [Uuid; 2],
    // The team with a budget, then the label.
    owners: [Uuid; 2],
}

/// Sets a day hash's fields, as the ingest gate's script leaves them.
async fn hset(
    valkey: &ValkeyCacheBackend,
    key: &str,
    fields: &[(&str, String)],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = Vec::new();
    for (field, value) in fields {
        arguments.push((*field).to_string());
        arguments.push(value.clone());
    }
    let _: i64 = valkey
        .client()
        .eval(HSET_LUA, vec![key.to_string()], arguments)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_projects_budgets_today_are_read_with_their_sources_counters_and_queue_refusals(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey_url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => return Ok(()),
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);

    // The budget day resets half a day from now, so it does not turn over
    // while the test runs.
    let now = DateTime::<Utc>::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("now")?;
    let kolkata: ou_tz::Tz = TIMEZONE.parse()?;
    let reset_time = format!("{:02}:30", (now.with_timezone(&kolkata).hour() + 12) % 24);
    let day = compute_budget_day(now, Some(&reset_time), Some(TIMEZONE));

    let (project, other) = (Uuid::new_v4(), Uuid::new_v4());
    for id in [project, other] {
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Budgets', $2, 1)"#)
            .bind(id)
            .bind(format!("project-{id}"))
            .execute(&pool)
            .await?;
    }
    // The instance's defaults: logs 10 GB a day at 5 MB/s, traces 8 GB,
    // metrics 0 (no budget), and 20 GB across every signal.
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
             "logsDailyIngestionBudgetInGB", "logsIngestionRateLimitInMBPerSecond",
             "tracesDailyIngestionBudgetInGB", "metricsDailyIngestionBudgetInGB",
             "totalDailyIngestionBudgetInGB", "telemetryIngestionBudgetWarningPercent",
             "telemetryIngestionBudgetResetTime", "telemetryIngestionBudgetResetTimezone")
           VALUES ('00000000-0000-0000-0000-000000000000', now(), now(), 1,
             10, 5, 8, 0, 20, 75, $1, $2)"#,
    )
    .bind(&reset_time)
    .bind(TIMEZONE)
    .execute(&pool)
    .await?;
    // The project's admin caps its logs at 4 GB and lifts profiles' budget;
    // its own admins take a 3 GB share of traces.
    sqlx::query(
        r#"UPDATE "Project" SET "logsDailyIngestionBudgetInGB" = 4,
             "profilesDailyIngestionBudgetInGB" = 0,
             "projectTracesDailyIngestionBudgetInGB" = 3
           WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;

    let (beta, alpha, gamma, gone, elsewhere) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    for (id, owner, name, column, value, deleted) in [
        // 1 GB of logs a day, and 10 MB/s - held to the project's 5 MB/s.
        (
            beta,
            project,
            "beta",
            Some("logsDailyIngestionBudgetInGB"),
            1,
            false,
        ),
        (
            alpha,
            project,
            "Alpha",
            Some("metricsDailyIngestionBudgetInGB"),
            2,
            false,
        ),
        // No budget of its own, deleted, or another project's: not shown.
        (gamma, project, "gamma", None, 0, false),
        (
            gone,
            project,
            "gone",
            Some("logsDailyIngestionBudgetInGB"),
            1,
            true,
        ),
        (
            elsewhere,
            other,
            "elsewhere",
            Some("logsDailyIngestionBudgetInGB"),
            1,
            false,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKey" ("_id", "projectId", "name", "secretKey", "version", "deletedAt")
               VALUES ($1, $2, $3, $4, 1, CASE WHEN $5 THEN now() ELSE NULL END)"#,
        )
        .bind(id)
        .bind(owner)
        .bind(name)
        .bind(format!("secret-{id}"))
        .bind(deleted)
        .execute(&pool)
        .await?;
        if let Some(column) = column {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "TelemetryIngestionKey" SET "{column}" = $2 WHERE "_id" = $1"#
            )))
            .bind(id)
            .bind(value)
            .execute(&pool)
            .await?;
        }
    }
    sqlx::query(
        r#"UPDATE "TelemetryIngestionKey" SET "logsIngestionRateLimitInMBPerSecond" = 10 WHERE "_id" = $1"#,
    )
    .bind(beta)
    .execute(&pool)
    .await?;

    let (team, label, quiet_team) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, name) in [(team, "Payments"), (quiet_team, "Quiet")] {
        sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#)
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(format!("team-{id}"))
            .execute(&pool)
            .await?;
    }
    sqlx::query(
        r##"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version") VALUES ($1, $2, 'prod', $3, '#ff0000', 1)"##,
    )
    .bind(label)
    .bind(project)
    .bind(format!("label-{label}"))
    .execute(&pool)
    .await?;
    // The label's 5 GB of traces is held to the project's 3 GB share; a
    // team with no budget set is not shown.
    for (team_id, label_id, logs, traces) in [
        (Some(team), None, Some(2), None),
        (None, Some(label), None, Some(5)),
        (Some(quiet_team), None, None, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionTeamLabelBudget" ("_id", "projectId", "teamId", "labelId",
                 "logsDailyIngestionBudgetInGB", "tracesDailyIngestionBudgetInGB", "version")
               VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team_id)
        .bind(label_id)
        .bind(logs)
        .bind(traces)
        .execute(&pool)
        .await?;
    }

    // What the telemetry queue refused: two keys' logs in one stretch, the
    // traces once, and what is too old or not the queue's.
    // A key keeps one row per reason and surface.
    for (key, reason, surface, count, first_minutes, last_minutes) in [
        (gamma, "queue-backlogged", "otel-logs", 3, 40, 30),
        (beta, "queue-backlogged", "otel-logs", 4, 20, 10),
        (alpha, "queue-full", "otel-traces", 0, 180, 120),
        (alpha, "queue-backlogged", "otel-logs", 9, 3000, 2900),
        (gamma, "key-disabled", "otel-logs", 9, 40, 5),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKeyRefusal" ("_id", "projectId", "telemetryIngestionKeyId", "reason",
                 "surface", "refusedCount", "firstRefusedAt", "lastRefusedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(key)
        .bind(reason)
        .bind(surface)
        .bind(count)
        .bind(now - Duration::minutes(first_minutes))
        .bind(now - Duration::minutes(last_minutes))
        .execute(&pool)
        .await?;
    }

    // Today's counters, as the ingest gate keeps them.
    let warned = day.starts_at + Duration::hours(1);
    let exhausted = day.starts_at + Duration::hours(2);
    let project_key = |slug: &str| budget_day_key(&day.id, "project", &project.to_string(), slug);
    let counters: Vec<(String, Vec<(&str, String)>)> = vec![
        (
            project_key("logs"),
            vec![
                ("used", (7 * GB / 2).to_string()),
                ("warnedAt", warned.timestamp_millis().to_string()),
                ("createdAt", now.timestamp_millis().to_string()),
            ],
        ),
        (
            project_key("traces"),
            vec![
                ("used", (3 * GB).to_string()),
                ("dropped", "100".to_string()),
                ("droppedRequests", "2".to_string()),
                ("warnedAt", warned.timestamp_millis().to_string()),
                ("exhaustedAt", exhausted.timestamp_millis().to_string()),
            ],
        ),
        (project_key("metrics"), vec![("used", "1000".to_string())]),
        (project_key("total"), vec![("used", (5 * GB).to_string())]),
        (
            budget_day_key(&day.id, "ingestion-key", &beta.to_string(), "logs"),
            vec![
                ("used", (GB / 2).to_string()),
                ("throttledRequests", "7".to_string()),
            ],
        ),
        // Team and label day counters are kept by telemetry ingest (#16557).
        (
            budget_day_key(&day.id, "team", &team.to_string(), "logs"),
            vec![("used", GB.to_string())],
        ),
    ];
    for (key, fields) in &counters {
        hset(&valkey, key, fields).await?;
    }

    let fixture = Fixture {
        project,
        now,
        day,
        reset_time,
        warned,
        exhausted,
        keys: [beta, alpha],
        owners: [team, label],
    };
    let outcome = check_status(&pool, &valkey, &fixture).await;
    for (key, _) in &counters {
        let _: Result<i64, _> = valkey.client().del(key.as_str()).await;
    }
    outcome
}

async fn check_status(
    pool: &sqlx::PgPool,
    valkey: &Arc<ValkeyCacheBackend>,
    fixture: &Fixture,
) -> TestResult {
    let Fixture {
        project,
        now,
        day,
        reset_time,
        warned,
        exhausted,
        keys: [beta, alpha],
        owners: [team, label],
    } = fixture;
    let (project, now, warned, exhausted) = (*project, *now, *warned, *exhausted);
    let resolver = Arc::new(InMemoryAuthResolver::new(
        "telemetry-ingestion-budget-pg-secret",
    ));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let marked = Uuid::new_v4().to_string();
    let people = [
        ("owner", vec![UserPermission::allow("ProjectOwner")]),
        ("telemetry", vec![UserPermission::allow("TelemetryViewer")]),
        (
            "labelled",
            vec![UserPermission::allow("Viewer").with_labels([marked.clone()])],
        ),
    ];
    let mut jwts = std::collections::HashMap::new();
    for (who, permissions) in people {
        let id = Uuid::new_v4().to_string();
        resolver.set_user_global_permissions(
            id.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            id.clone(),
            project.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions,
            },
            Vec::new(),
        );
        jwts.insert(
            who,
            resolver.sign_user_jwt(&UserSessionClaims {
                user_id: id,
                is_master_admin: false,
                session_id: None,
                exp: None,
            })?,
        );
    }
    for (who, is_master_admin) in [("outsider", false), ("admin", true)] {
        jwts.insert(
            who,
            resolver.sign_user_jwt(&UserSessionClaims {
                user_id: Uuid::new_v4().to_string(),
                is_master_admin,
                session_id: None,
                exp: None,
            })?,
        );
    }
    let jwt = |who: &str| jwts.get(who).cloned().unwrap_or_default();
    let state = || {
        CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            resolver.clone(),
            Arc::new(PgCoreStore::new(pool.clone())),
        )
    };
    let app = build_router(Arc::new(state().with_atomic_cache(Arc::clone(valkey))));
    let project_uri = "/api/telemetry-ingestion-budget/project";

    let zero = Counted::default();
    let no_budget = |signal: &'static str, counted: Option<Counted>| Figures {
        signal,
        counted,
        state: "no-budget",
        ..Figures::default()
    };
    let project_figures = vec![
        Figures {
            signal: "Logs",
            daily: (Some(4 * GB), Some("project")),
            rate: (Some(5 * MB), Some("instance")),
            counted: Some(Counted {
                used: 7 * GB / 2,
                warned: Some(warned),
                ..zero
            }),
            percent: json!(87.5),
            state: "warning",
            admin: Some(Some(4 * GB)),
        },
        Figures {
            signal: "Traces",
            daily: (Some(3 * GB), Some("project-share")),
            counted: Some(Counted {
                used: 3 * GB,
                dropped: 100,
                dropped_requests: 2,
                warned: Some(warned),
                exhausted: Some(exhausted),
                ..zero
            }),
            percent: json!(100),
            state: "exhausted",
            admin: Some(Some(8 * GB)),
            ..Figures::default()
        },
        Figures {
            admin: Some(None),
            ..no_budget("Metrics", Some(Counted { used: 1000, ..zero }))
        },
        // Lifted by the project's admin: no budget, set by the project.
        Figures {
            daily: (None, Some("project")),
            admin: Some(None),
            ..no_budget("Profiles", Some(zero))
        },
        Figures {
            admin: Some(None),
            ..no_budget("Security Events", Some(zero))
        },
    ];
    let key_figures = |name: &str| -> Vec<Figures> {
        let mut figures: Vec<Figures> =
            ["Logs", "Traces", "Metrics", "Profiles", "Security Events"]
                .into_iter()
                .map(|signal| no_budget(signal, Some(zero)))
                .collect();
        if name == "beta" {
            figures[0] = Figures {
                signal: "Logs",
                daily: (Some(GB), Some("ingestion-key")),
                // Held to the project's rate.
                rate: (Some(5 * MB), Some("instance")),
                counted: Some(Counted {
                    used: GB / 2,
                    throttled: 7,
                    ..zero
                }),
                percent: json!(50),
                state: "ok",
                admin: None,
            };
        } else {
            figures[2] = Figures {
                signal: "Metrics",
                daily: (Some(2 * GB), Some("ingestion-key")),
                counted: Some(zero),
                percent: json!(0),
                state: "ok",
                ..Figures::default()
            };
        }
        figures
    };
    // Team and label day counters are read from Valkey (#16557).
    let owner_figures = |logs: Option<(i64, &'static str, i64, Value)>,
                         traces: Option<(i64, &'static str, i64, Value)>| {
        let budgeted =
            |signal: &'static str, budget: Option<(i64, &'static str, i64, Value)>| match budget {
                Some((bytes, source, used, percent)) => Figures {
                    signal,
                    daily: (Some(bytes), Some(source)),
                    counted: Some(Counted { used, ..zero }),
                    percent,
                    state: "ok",
                    ..Figures::default()
                },
                None => no_budget(signal, Some(zero)),
            };
        vec![
            budgeted("Logs", logs),
            budgeted("Traces", traces),
            no_budget("Metrics", Some(zero)),
            no_budget("Profiles", Some(zero)),
        ]
    };
    let signals = |figures: Vec<Figures>| -> Value {
        Value::Array(figures.iter().map(Figures::json).collect())
    };
    let expected = json!({
        "dayStartsAt": iso(day.starts_at),
        "resetsAt": iso(day.resets_at),
        "resetTime": reset_time,
        "timezone": TIMEZONE,
        "warningPercent": 75,
        "countersAvailable": true,
        "projectTotal": Figures {
            daily: (Some(20 * GB), Some("instance")),
            counted: Some(Counted { used: 5 * GB, ..zero }),
            percent: json!(25),
            state: "ok",
            ..Figures::default()
        }
        .json(),
        "project": { "scope": "project", "signals": signals(project_figures) },
        "ingestionKeys": [
            {
                "scope": "ingestion-key",
                "ingestionKeyId": alpha.to_string(),
                "ingestionKeyName": "Alpha",
                "signals": signals(key_figures("Alpha")),
            },
            {
                "scope": "ingestion-key",
                "ingestionKeyId": beta.to_string(),
                "ingestionKeyName": "beta",
                "signals": signals(key_figures("beta")),
            },
        ],
        "teamsAndLabels": [
            {
                "scope": "team",
                "teamId": team.to_string(),
                "teamName": "Payments",
                "signals": signals(owner_figures(Some((2 * GB, "team", GB, json!(50))), None)),
            },
            {
                "scope": "label",
                "labelId": label.to_string(),
                "labelName": "prod",
                "labelColor": "#ff0000",
                "signals": signals(owner_figures(None, Some((3 * GB, "project-share", 0, json!(0))))),
            },
        ],
        "queueRefusals": [
            {
                "signal": "Logs",
                "kind": "queue-backlogged",
                "refusedRequests": 7,
                "firstRefusedAt": iso(now - Duration::minutes(40)),
                "lastRefusedAt": iso(now - Duration::minutes(10)),
            },
            {
                "signal": "Traces",
                "kind": "queue-full",
                "refusedRequests": 1,
                "firstRefusedAt": iso(now - Duration::minutes(180)),
                "lastRefusedAt": iso(now - Duration::minutes(120)),
            },
        ],
    });

    // The owner, a Telemetry role and the instance admin read it all.
    for who in ["owner", "telemetry", "admin"] {
        let (status, body) = get(&app, project_uri, Some(&jwt(who)), Some(project)).await?;
        assert_eq!(status, StatusCode::OK, "{who}: {body}");
        assert_eq!(body, expected, "{who}");
    }
    let admin_uri = format!("/api/telemetry-ingestion-budget/admin/projects/{project}");
    let (status, body) = get(&app, &admin_uri, Some(&jwt("admin")), None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, expected);

    // Without Valkey, no counter is read: none is told as 0.
    let without_valkey = build_router(Arc::new(state()));
    let (status, body) = get(
        &without_valkey,
        project_uri,
        Some(&jwt("owner")),
        Some(project),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["countersAvailable"], json!(false));
    assert_eq!(
        body["project"]["signals"][0],
        Figures {
            signal: "Logs",
            daily: (Some(4 * GB), Some("project")),
            rate: (Some(5 * MB), Some("instance")),
            state: "unknown",
            admin: Some(Some(4 * GB)),
            ..Figures::default()
        }
        .json()
    );
    assert_eq!(body["project"]["signals"][2]["state"], json!("no-budget"));
    assert_eq!(body["projectTotal"]["usedBytes"], Value::Null);
    assert_eq!(body["projectTotal"]["state"], json!("unknown"));
    assert_eq!(body["queueRefusals"], expected["queueRefusals"]);

    // Who may not read it.
    let (status, body) = get(&app, project_uri, Some(&jwt("labelled")), Some(project)).await?;
    assert_eq!(status.as_u16(), 422, "{body}");
    assert_eq!(
        body["message"],
        json!("You need a role that reads this project's telemetry across the whole project (Project Owner, Project Admin, Project Member, Viewer or a Telemetry role), or a billing role, to see its ingestion budgets.")
    );
    let (status, body) = get(&app, project_uri, Some(&jwt("outsider")), Some(project)).await?;
    assert_eq!(status.as_u16(), 422, "{body}");
    assert_eq!(
        body["message"],
        json!("You are not authorized to access this project's data.")
    );
    let (status, _) = get(&app, project_uri, None, Some(project)).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = get(&app, &admin_uri, Some(&jwt("owner")), None).await?;
    assert_eq!(status.as_u16(), 422, "{body}");
    let (status, body) = get(
        &app,
        "/api/telemetry-ingestion-budget/admin/projects/not-a-project",
        Some(&jwt("admin")),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("projectId must be a project's ID."));
    let (status, body) = get(
        &app,
        &format!(
            "/api/telemetry-ingestion-budget/admin/projects/{}",
            Uuid::new_v4()
        ),
        Some(&jwt("admin")),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["message"], json!("Project not found."));
    Ok(())
}
