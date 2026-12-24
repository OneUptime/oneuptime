//! #17443: "Who gets paged first?" of a new on-call policy, over the API
//! (`/api/on-call-duty-policy`). One who could not be paged, or whom the policy's creator may not
//! add to an escalation rule, refuses the whole create, and nothing of it is saved; everybody else
//! is paged by its first level.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::{
    PermissionScope, PgHookRegistry, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const ELSEWHERE: &str = "11111111-1111-4111-8111-111111111112";
/// Members of the project, and one of the other project only.
const ADA: &str = "22222222-2222-4222-8222-222222222221";
const BO: &str = "22222222-2222-4222-8222-222222222222";
const STRANGER: &str = "22222222-2222-4222-8222-222222222223";
/// A team of each project.
const PAYMENTS: &str = "33333333-3333-4333-8333-333333333331";
const THEIR_TEAM: &str = "33333333-3333-4333-8333-333333333332";
/// Schedules of the project, one of them labelled Payroll, and one of the other project.
const PRIMARY: &str = "44444444-4444-4444-8444-444444444441";
const PAYROLL: &str = "44444444-4444-4444-8444-444444444442";
const THEIR_SCHEDULE: &str = "44444444-4444-4444-8444-444444444443";
const PAYROLL_LABEL: &str = "55555555-5555-4555-8555-555555555551";

const CREATE_POLICIES: &str = "CreateProjectOnCallDutyPolicy";
const READ_POLICIES: &str = "ReadProjectOnCallDutyPolicy";
const ADD_LEVELS: &str = "CreateProjectOnCallDutyPolicyEscalationRule";
const ADD_SCHEDULES: &str = "CreateProjectOnCallDutyPolicyEscalationRuleSchedule";
const ADD_TEAMS: &str = "CreateProjectOnCallDutyPolicyEscalationRuleTeam";
const ADD_PEOPLE: &str = "CreateProjectOnCallDutyPolicyEscalationRuleUser";

const SCHEDULE_REFUSED: &str =
    "Some of the on-call schedules picked to be paged first are not in this project.";

/// A level: its name, its place, the minutes until the next one, who made it, and whom it pages -
/// schedules, teams, then people, each in the order of their ids.
type Level = (String, i32, i32, Option<Uuid>, Vec<Uuid>);

struct Server {
    _db: TestPgDatabase,
    pool: PgPool,
    auth: Arc<InMemoryAuthResolver>,
    app: Router,
}

/// Somebody signed in.
struct Person {
    id: Uuid,
    token: String,
}

fn id(text: &str) -> TestResult<Uuid> {
    Ok(Uuid::parse_str(text)?)
}

/// What a refusal says.
fn said(answer: &Value) -> &str {
    answer["error"].as_str().unwrap_or_default()
}

fn allow(permissions: &[&str]) -> Vec<UserPermission> {
    permissions
        .iter()
        .map(|permission| UserPermission::allow(*permission))
        .collect()
}

impl Server {
    async fn start() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version") VALUES
                 ('{ADA}', 'Ada', 'ada@example.com', 'ada', 1),
                 ('{BO}', 'Bo', 'bo@example.com', 'bo', 1),
                 ('{STRANGER}', 'Cy', 'cy@example.com', 'cy', 1);
               INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES
                 ('{PROJECT}', 'Acme', 'acme', 1),
                 ('{ELSEWHERE}', 'Globex', 'globex', 1);
               INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES
                 ('{PAYMENTS}', '{PROJECT}', 'Payments', 'payments', 1),
                 ('{THEIR_TEAM}', '{ELSEWHERE}', 'Theirs', 'theirs', 1);
               INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version") VALUES
                 ('{PROJECT}', '{PAYMENTS}', '{ADA}', TRUE, 1),
                 ('{PROJECT}', '{PAYMENTS}', '{BO}', TRUE, 1),
                 ('{ELSEWHERE}', '{THEIR_TEAM}', '{STRANGER}', TRUE, 1);
               INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "version") VALUES
                 ('{PRIMARY}', '{PROJECT}', 'Primary', 'primary', 1),
                 ('{PAYROLL}', '{PROJECT}', 'Payroll', 'payroll', 1),
                 ('{THEIR_SCHEDULE}', '{ELSEWHERE}', 'Theirs', 'theirs', 1);
               INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version") VALUES
                 ('{PAYROLL_LABEL}', '{PROJECT}', 'Payroll', 'payroll', '#ff0000', 1);
               INSERT INTO "OnCallDutyPolicyScheduleLabel" ("onCallDutyPolicyScheduleId", "labelId") VALUES
                 ('{PAYROLL}', '{PAYROLL_LABEL}');"#
        )))
        .execute(&pool)
        .await?;
        let auth = Arc::new(InMemoryAuthResolver::new("first-responders-test"));
        auth.add_project(ProjectAuthState {
            project_id: PROJECT.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let mut hooks = PgHookRegistry::new();
        let base = ModelHookDeps::new().with_postgres(pool.clone());
        register_base_model_hooks(&mut hooks, &base)?;
        let incidents = IncidentsHookDeps::default().with_postgres(pool.clone());
        register_model_hooks(&mut hooks, &incidents)?;
        let app = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: auth.clone(),
            service_config: PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        Ok(Some(Self {
            _db: db,
            pool,
            auth,
            app,
        }))
    }

    /// A member of the project who holds `permissions` in it.
    async fn person(&self, permissions: Vec<UserPermission>) -> TestResult<Person> {
        let id = Uuid::new_v4();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version")
               VALUES ('{id}', 'Someone', '{id}@example.com', '{id}', 1);
               INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ('{PROJECT}', '{PAYMENTS}', '{id}', TRUE, 1);"#
        )))
        .execute(&self.pool)
        .await?;
        let user = id.to_string();
        self.auth.set_user_global_permissions(
            user.as_str(),
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        self.auth.set_user_tenant_permissions(
            user.as_str(),
            PROJECT,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: user,
            session_id: Some(format!("session-{id}")),
            is_master_admin: false,
            exp: None,
        })?;
        Ok(Person { id, token })
    }

    /// Asks as `person` for a policy that pages `first` first, with `labels`.
    async fn new_policy(
        &self,
        person: &Person,
        labels: &[&str],
        first: &Value,
    ) -> TestResult<(StatusCode, Value)> {
        let name = format!("Policy {}", Uuid::new_v4());
        let data = json!({ "projectId": PROJECT, "name": name, "labels": labels });
        let body = json!({ "data": data, "miscDataProps": first });
        let request = Request::post("/api/on-call-duty-policy")
            .header("authorization", format!("Bearer {}", person.token))
            .header("tenantid", PROJECT)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, answer))
    }

    /// The levels of the policy that `new_policy` answered with.
    async fn levels(&self, (status, policy): (StatusCode, Value)) -> TestResult<Vec<Level>> {
        assert_eq!(status, StatusCode::OK, "{policy}");
        Ok(sqlx::query_as(
            r#"SELECT level."name", level."order", level."escalateAfterInMinutes", level."createdByUserId",
                 ARRAY(SELECT "onCallDutyPolicyScheduleId" FROM "OnCallDutyPolicyEscalationRuleSchedule"
                       WHERE "onCallDutyPolicyEscalationRuleId" = level."_id" ORDER BY 1)
                 || ARRAY(SELECT "teamId" FROM "OnCallDutyPolicyEscalationRuleTeam"
                          WHERE "onCallDutyPolicyEscalationRuleId" = level."_id" ORDER BY 1)
                 || ARRAY(SELECT "userId" FROM "OnCallDutyPolicyEscalationRuleUser"
                          WHERE "onCallDutyPolicyEscalationRuleId" = level."_id" ORDER BY 1)
               FROM "OnCallDutyPolicyEscalationRule" AS level WHERE level."onCallDutyPolicyId" = $1"#,
        )
        .bind(id(policy["_id"].as_str().ok_or("no id")?)?)
        .fetch_all(&self.pool)
        .await?)
    }

    /// How many policies there are, and how many levels.
    async fn saved(&self) -> TestResult<(i64, i64)> {
        Ok(sqlx::query_as(
            r#"SELECT (SELECT COUNT(*) FROM "OnCallDutyPolicy"),
                      (SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRule")"#,
        )
        .fetch_one(&self.pool)
        .await?)
    }
}

/// The first level `person` made, which pages `first`.
fn level_of(person: &Person, first: &[&str]) -> TestResult<Vec<Level>> {
    let paged = first
        .iter()
        .map(|responder| id(responder))
        .collect::<Result<_, _>>()?;
    Ok(vec![("Level 1".to_string(), 1, 30, Some(person.id), paged)])
}

/// A team, a schedule or a person of another project, or an id that names nothing, alone and as
/// the last of several picks.
#[tokio::test]
async fn a_policy_is_refused_when_one_it_pages_first_is_not_in_the_project() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let owner = server.person(allow(&["ProjectOwner"])).await?;
    let nobody = Uuid::new_v4().to_string();
    for (kind, ours, theirs, refusal) in [
        ("onCallSchedules", PRIMARY, THEIR_SCHEDULE, SCHEDULE_REFUSED),
        (
            "teams",
            PAYMENTS,
            THEIR_TEAM,
            "Some of the teams picked to be paged first are not in this project.",
        ),
        (
            "users",
            ADA,
            STRANGER,
            "Some of the people picked to be paged first are not members of this project.",
        ),
    ] {
        for wrong in [theirs, nobody.as_str()] {
            let mut several =
                json!({ "onCallSchedules": [PRIMARY], "teams": [PAYMENTS], "users": [ADA, BO] });
            several[kind] = json!([ours, wrong]);
            for first in [json!({ kind: [wrong] }), several] {
                let (status, answer) = server.new_policy(&owner, &[], &first).await?;
                assert_eq!(
                    (status, said(&answer)),
                    (StatusCode::BAD_REQUEST, refusal),
                    "{first}"
                );
            }
        }
    }
    assert_eq!(server.saved().await?, (0, 0));

    let first = json!({ "onCallSchedules": [PRIMARY, PAYROLL], "teams": [PAYMENTS],
        "users": [ADA, BO, ADA] });
    let made = server.new_policy(&owner, &[], &first).await?;
    assert_eq!(
        server.levels(made).await?,
        level_of(&owner, &[PRIMARY, PAYROLL, PAYMENTS, ADA, BO])?
    );
    // Nobody picked: no level, as ever.
    let made = server
        .new_policy(&owner, &[], &json!({ "users": [] }))
        .await?;
    assert_eq!(server.levels(made).await?, Vec::new());
    Ok(())
}

/// Whoever picks somebody to page first adds them to an escalation rule: it takes the permission
/// that adding them by hand takes, for the kinds picked.
#[tokio::test]
async fn paging_somebody_first_takes_the_permission_to_add_them_to_a_level() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let kinds = [
        ("onCallSchedules", PRIMARY, ADD_SCHEDULES, "schedules"),
        ("teams", PAYMENTS, ADD_TEAMS, "teams"),
        ("users", ADA, ADD_PEOPLE, "users"),
    ];
    for (missing, picked, withheld, nouns) in kinds {
        let mut permissions = vec![CREATE_POLICIES, READ_POLICIES, ADD_LEVELS];
        permissions.extend(
            kinds
                .map(|kind| kind.2)
                .iter()
                .filter(|add| **add != withheld),
        );
        let person = server.person(allow(&permissions)).await?;
        let before = server.saved().await?;
        let (status, answer) = server
            .new_policy(&person, &[], &json!({ missing: [picked] }))
            .await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        let refusal = format!("You do not have permission to create escalation rule {nouns}.");
        assert!(said(&answer).starts_with(&refusal), "{answer}");
        assert_eq!(server.saved().await?, before);
        for (kind, other, ..) in kinds.iter().filter(|kind| kind.0 != missing) {
            let made = server
                .new_policy(&person, &[], &json!({ *kind: [other] }))
                .await?;
            assert_eq!(server.levels(made).await?, level_of(&person, &[*other])?);
        }
    }
    Ok(())
}

/// A person's blocks with labels, and their permissions limited to labels, decide as they do when
/// the schedule is added by hand: by the labels of the policy and of the schedule.
#[tokio::test]
async fn labels_decide_which_schedules_somebody_may_page_first() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let adding = [CREATE_POLICIES, READ_POLICIES, ADD_LEVELS];
    let primary = json!({ "onCallSchedules": [PRIMARY] });
    let payroll = json!({ "onCallSchedules": [PRIMARY, PAYROLL] });

    let mut blocked = allow(&adding);
    blocked.extend(allow(&[ADD_SCHEDULES]));
    blocked.push(UserPermission::block(ADD_SCHEDULES).with_labels([PAYROLL_LABEL]));
    let blocked = server.person(blocked).await?;
    let (status, answer) = server.new_policy(&blocked, &[], &payroll).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    let refusal = said(&answer);
    assert!(
        refusal
            .starts_with("You are not authorized to create this Escalation Rule Schedule because")
            && refusal.ends_with("for the label \"Payroll\"."),
        "{answer}"
    );
    assert_eq!(server.saved().await?, (0, 0));
    let made = server.new_policy(&blocked, &[], &primary).await?;
    assert_eq!(server.levels(made).await?, level_of(&blocked, &[PRIMARY])?);

    // Limited to Payroll: the policy or the schedule has to have it.
    let mut limited = allow(&adding);
    limited.push(
        UserPermission::allow(ADD_SCHEDULES)
            .with_labels([PAYROLL_LABEL])
            .with_scope(PermissionScope::Labels),
    );
    let limited = server.person(limited).await?;
    for first in [&primary, &payroll] {
        let (status, answer) = server.new_policy(&limited, &[], first).await?;
        assert_eq!(
            (status, said(&answer)),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                "Your access lets you create Escalation Rule Schedules only for records with one of these labels: Payroll."
            )
        );
    }
    assert_eq!(server.saved().await?, (1, 1));
    let made = server
        .new_policy(&limited, &[PAYROLL_LABEL], &primary)
        .await?;
    assert_eq!(server.levels(made).await?, level_of(&limited, &[PRIMARY])?);
    let made = server
        .new_policy(&limited, &[], &json!({ "onCallSchedules": [PAYROLL] }))
        .await?;
    assert_eq!(server.levels(made).await?, level_of(&limited, &[PAYROLL])?);

    // One they may not see is none of the project's to them, rather than left out of the level.
    let mut unseeing = allow(&adding);
    unseeing.extend(allow(&[
        ADD_SCHEDULES,
        "ReadProjectOnCallDutyPolicySchedule",
    ]));
    unseeing.push(
        UserPermission::block("ReadProjectOnCallDutyPolicySchedule").with_labels([PAYROLL_LABEL]),
    );
    let unseeing = server.person(unseeing).await?;
    let before = server.saved().await?;
    let (status, answer) = server.new_policy(&unseeing, &[], &payroll).await?;
    assert_eq!(
        (status, said(&answer)),
        (StatusCode::BAD_REQUEST, SCHEDULE_REFUSED)
    );
    assert_eq!(server.saved().await?, before);
    Ok(())
}

/// A level is read through its policy: whoever sees few policies, or adds levels to few, gets the
/// first level of the one they make all the same.
#[tokio::test]
async fn whoever_reaches_few_policies_gets_the_first_level_of_a_new_one() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let first = json!({ "users": [ADA] });
    let owned =
        |permission: &str| UserPermission::allow(permission).with_scope(PermissionScope::Owned);
    let labelled = UserPermission::allow(READ_POLICIES)
        .with_labels([PAYROLL_LABEL])
        .with_scope(PermissionScope::Labels);
    for permissions in [
        // Reads the policies they own only.
        [
            allow(&[CREATE_POLICIES, ADD_LEVELS, ADD_PEOPLE]),
            vec![owned(READ_POLICIES)],
        ]
        .concat(),
        // Adds to those they own only.
        [
            allow(&[CREATE_POLICIES, READ_POLICIES]),
            vec![owned(ADD_LEVELS), owned(ADD_PEOPLE)],
        ]
        .concat(),
        // Reads the policies with a label the new one does not have.
        [
            allow(&[CREATE_POLICIES, ADD_LEVELS, ADD_PEOPLE]),
            vec![labelled],
        ]
        .concat(),
    ] {
        let person = server.person(permissions.clone()).await?;
        let made = server.new_policy(&person, &[], &first).await?;
        assert_eq!(
            server.levels(made).await?,
            level_of(&person, &[ADA])?,
            "{permissions:?}"
        );
    }
    Ok(())
}
