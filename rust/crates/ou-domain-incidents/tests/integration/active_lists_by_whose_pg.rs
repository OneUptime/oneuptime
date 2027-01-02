//! The lists the notification bell opens, by whom their records wait for (`waitingFor`, #16262):
//! `POST /<record>/active/get-list` and `/<record>/active/count` over a real PostgreSQL
//! (`OU_TEST_PG_URL`), for incidents, alerts and the episodes of both.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::rbac::SUBSCRIPTION_UNPAID_MESSAGE;
use ou_db_pg::{
    PermissionScope, PgService, PgServiceConfig, PlanType, RbacEngine, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, SystemClock, UndeliveredNotificationDispatcher,
};
use ou_wire::{HEADER_API_KEY, HEADER_MULTI_TENANT};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A kind of record with such a list.
#[derive(Clone, Copy)]
struct Kind {
    path: &'static str,
    table: &'static str,
    /// The column of its owners' tables that names it.
    key: &'static str,
    /// `Incident` or `Alert`: whose states and severities it has.
    base: &'static str,
    /// An episode has no severity of its own to be made with.
    is_episode: bool,
}

const KINDS: [Kind; 4] = [
    Kind {
        path: "/incident",
        table: "Incident",
        key: "incidentId",
        base: "Incident",
        is_episode: false,
    },
    Kind {
        path: "/alert",
        table: "Alert",
        key: "alertId",
        base: "Alert",
        is_episode: false,
    },
    Kind {
        path: "/incident-episode",
        table: "IncidentEpisode",
        key: "incidentEpisodeId",
        base: "Incident",
        is_episode: true,
    },
    Kind {
        path: "/alert-episode",
        table: "AlertEpisode",
        key: "alertEpisodeId",
        base: "Alert",
        is_episode: true,
    },
];

/// Who looks after a record.
#[derive(Clone, Copy)]
enum By {
    User(Uuid),
    Team(Uuid),
    Policy(Uuid),
    Nobody,
}

async fn insert(pool: &PgPool, table: &str, values: &[(&str, String)]) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let columns: Vec<String> = values
        .iter()
        .map(|(name, _)| format!("\"{name}\""))
        .collect();
    let given: Vec<String> = values
        .iter()
        .map(|(_, value)| format!("'{}'", value.replace('\'', "''")))
        .collect();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "version", {}) VALUES ($1, 1, {})"#,
        columns.join(", "),
        given.join(", "),
    )))
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A project, with a team of the reader's and one of somebody else's.
struct Project {
    id: Uuid,
    their_team: Uuid,
    another_team: Uuid,
    /// The policy they are on duty for now, and one that pages somebody else.
    on_duty: Uuid,
    off_duty: Uuid,
    pool: PgPool,
}

impl Project {
    async fn new(pool: &PgPool, name: &str, them: Uuid, somebody: Uuid) -> TestResult<Self> {
        let slug = || Uuid::new_v4().to_string();
        let id = insert(
            pool,
            "Project",
            &[("name", name.to_string()), ("slug", slug())],
        )
        .await?;
        let of_project = |name: &str| {
            vec![
                ("projectId", id.to_string()),
                ("name", name.to_string()),
                ("slug", slug()),
            ]
        };
        let mut teams = Vec::new();
        let mut policies = Vec::new();
        for (name, person) in [("Checkout", them), ("Search", somebody)] {
            let team = insert(pool, "Team", &of_project(name)).await?;
            insert(
                pool,
                "TeamMember",
                &[
                    ("projectId", id.to_string()),
                    ("teamId", team.to_string()),
                    ("userId", person.to_string()),
                    ("hasAcceptedInvitation", true.to_string()),
                ],
            )
            .await?;
            teams.push(team);
            let policy = insert(pool, "OnCallDutyPolicy", &of_project(name)).await?;
            let of_policy = |mut values: Vec<(&'static str, String)>| {
                values.push(("projectId", id.to_string()));
                values.push(("onCallDutyPolicyId", policy.to_string()));
                values
            };
            let level = insert(
                pool,
                "OnCallDutyPolicyEscalationRule",
                &of_policy(vec![
                    ("name", "First line".to_string()),
                    ("order", 1.to_string()),
                    ("escalateAfterInMinutes", 10.to_string()),
                ]),
            )
            .await?;
            insert(
                pool,
                "OnCallDutyPolicyEscalationRuleUser",
                &of_policy(vec![
                    ("onCallDutyPolicyEscalationRuleId", level.to_string()),
                    ("userId", person.to_string()),
                ]),
            )
            .await?;
            policies.push(policy);
        }
        for base in ["Incident", "Alert"] {
            for (order, name, flag) in [
                (1, "Created", "isCreatedState"),
                (2, "Acknowledged", "isAcknowledgedState"),
                (3, "Resolved", "isResolvedState"),
            ] {
                let mut state = of_project(name);
                if base == "Alert" {
                    state.truncate(2);
                }
                state.extend([
                    ("color", "#ef4444".to_string()),
                    ("order", order.to_string()),
                    (flag, true.to_string()),
                ]);
                insert(pool, &format!("{base}State"), &state).await?;
            }
            let mut severity = of_project("Critical");
            severity.extend([("color", "#dc2626".to_string()), ("order", 1.to_string())]);
            insert(pool, &format!("{base}Severity"), &severity).await?;
        }
        Ok(Self {
            id,
            their_team: teams[0],
            another_team: teams[1],
            on_duty: policies[0],
            off_duty: policies[1],
            pool: pool.clone(),
        })
    }

    async fn entry(&self, list: &str, name: &str) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{list}" WHERE "projectId" = $1 AND "name" = $2"#
        )))
        .bind(self.id)
        .bind(name)
        .fetch_one(&self.pool)
        .await?)
    }

    /// A record of `kind` in the state called `state`, looked after `by` somebody.
    async fn record(
        &self,
        kind: Kind,
        title: &str,
        state: &str,
        is_private: bool,
        by: By,
    ) -> TestResult<Uuid> {
        let base = kind.base;
        let state = self.entry(&format!("{base}State"), state).await?;
        let state_id = format!("current{base}StateId");
        let severity_id = format!("{}SeverityId", base.to_lowercase());
        let mut values = vec![
            ("projectId", self.id.to_string()),
            ("title", title.to_string()),
            ("isPrivate", is_private.to_string()),
            (state_id.as_str(), state.to_string()),
        ];
        if !kind.is_episode {
            let severity = self.entry(&format!("{base}Severity"), "Critical").await?;
            values.push((severity_id.as_str(), severity.to_string()));
        }
        if kind.table == "Incident" {
            values.push(("slug", Uuid::new_v4().to_string()));
            values.push(("declaredAt", "2026-12-01T10:00:00Z".to_string()));
        }
        let record = insert(&self.pool, kind.table, &values).await?;
        let owner = |column, id: Uuid| {
            [
                ("projectId", self.id.to_string()),
                (kind.key, record.to_string()),
                (column, id.to_string()),
            ]
        };
        match by {
            By::User(user) => {
                let table = format!("{}OwnerUser", kind.table);
                insert(&self.pool, &table, &owner("userId", user)).await?;
            }
            By::Team(team) => {
                let table = format!("{}OwnerTeam", kind.table);
                insert(&self.pool, &table, &owner("teamId", team)).await?;
            }
            By::Policy(policy) => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{}OnCallDutyPolicy" ("{}", "onCallDutyPolicyId")
                       VALUES ($1, $2)"#,
                    kind.table, kind.key
                )))
                .bind(record)
                .bind(policy)
                .execute(&self.pool)
                .await?;
            }
            By::Nobody => {}
        }
        Ok(record)
    }
}

/// What `project` is on, and whether it is paid for.
fn pays(project: &Project, plan: Option<PlanType>, is_unpaid: bool) -> ProjectAuthState {
    ProjectAuthState {
        project_id: project.id.to_string(),
        is_blocked: false,
        current_plan: plan,
        is_subscription_unpaid: is_unpaid,
        requires_sso: false,
    }
}

/// The header lines a request is sent with.
type Headers = Vec<(&'static str, String)>;

struct World {
    acme: Project,
    beta: Project,
    router: Router,
    resolver: Arc<InMemoryAuthResolver>,
    /// Signed in, reading every project of theirs at once.
    them: Headers,
    /// The same, signed in as somebody who looks after nothing here.
    newcomer: Headers,
    /// One of Acme's API keys, which may read everything.
    api_key: Headers,
}

impl World {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let mut people = Vec::new();
        for name in ["ana", "ben", "cy"] {
            people.push(
                insert(
                    pool,
                    "User",
                    &[
                        ("email", format!("{name}@example.test")),
                        ("slug", Uuid::new_v4().to_string()),
                    ],
                )
                .await?,
            );
        }
        let (them, somebody, newcomer) = (people[0], people[1], people[2]);
        let acme = Project::new(pool, "Acme", them, somebody).await?;
        let beta = Project::new(pool, "Beta", them, somebody).await?;

        let resolver = Arc::new(InMemoryAuthResolver::default());
        let access = || UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        };
        for project in [&acme, &beta] {
            resolver.add_project(pays(project, Some(PlanType::Enterprise), false));
        }
        let mut signed_in = Vec::new();
        for (person, teams) in [
            (them, vec![acme.their_team, beta.their_team]),
            (newcomer, Vec::new()),
        ] {
            resolver.set_user_global_permissions(
                person.to_string(),
                UserGlobalAccessPermission {
                    project_ids: vec![acme.id.to_string(), beta.id.to_string()],
                    global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
                },
            );
            for project in [&acme, &beta] {
                resolver.set_user_tenant_permissions(
                    person.to_string(),
                    project.id.to_string(),
                    access(),
                    teams.iter().map(Uuid::to_string).collect(),
                );
            }
            let jwt = resolver.sign_user_jwt(&UserSessionClaims {
                user_id: person.to_string(),
                session_id: None,
                is_master_admin: false,
                exp: None,
            })?;
            signed_in.push(vec![
                ("authorization", format!("Bearer {jwt}")),
                (HEADER_MULTI_TENANT, "true".to_string()),
            ]);
        }
        let key = Uuid::new_v4();
        resolver.add_project_api_key(
            key,
            acme.id.to_string(),
            key.to_string(),
            "Deploy bot",
            access(),
            false,
        );
        let newcomer = signed_in.pop().ok_or("nobody signed in")?;
        let them = signed_in.pop().ok_or("nobody signed in")?;

        let state = IncidentsDomainState::new(
            resolver.clone(),
            Arc::new(PgIncidentsStore::new(pool.clone())),
            Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None)),
            Arc::new(ReferenceAiDraftProvider),
            Arc::new(ReferenceTranscriptProvider::default()),
            Arc::new(UndeliveredNotificationDispatcher),
            "test-secret",
            Arc::new(SystemClock),
            IncidentsSharedParts::in_process(),
        );
        // The app's own service, on a server that bills its projects.
        state.set_record_service(Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                rbac: RbacEngine::new().with_billing_enabled(true),
                ..PgServiceConfig::default()
            },
        )));
        Ok(Self {
            acme,
            beta,
            router: build_router(state),
            resolver,
            them,
            newcomer,
            api_key: vec![(HEADER_API_KEY, key.to_string())],
        })
    }

    async fn post(
        &self,
        uri: &str,
        headers: &Headers,
        payload: &Value,
    ) -> TestResult<(StatusCode, Value)> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let response = self
            .router
            .clone()
            .oneshot(request.body(Body::from(serde_json::to_vec(payload)?))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    /// The titles a list of `kind` narrowed by `query` answers, which its own count and the
    /// count route agree with.
    async fn titles(&self, kind: Kind, headers: &Headers, query: Value) -> TestResult<Vec<String>> {
        let payload = json!({
            "query": query,
            "select": { "title": true },
            "sort": { "title": "ASC" }
        });
        let uri = format!("{}/active/get-list?limit=50", kind.path);
        let (status, list) = self.post(&uri, headers, &payload).await?;
        assert_eq!(status, StatusCode::OK, "{uri} {query}: {list}");
        let titles: Vec<String> = list["data"]
            .as_array()
            .ok_or("a list has rows")?
            .iter()
            .filter_map(|row| row["title"].as_str().map(str::to_string))
            .collect();
        assert_eq!(list["count"], titles.len(), "{uri} {query}");
        let uri = format!("{}/active/count", kind.path);
        let (status, counted) = self.post(&uri, headers, &json!({ "query": query })).await?;
        assert_eq!(status, StatusCode::OK, "{uri} {query}: {counted}");
        assert_eq!(counted["count"], titles.len(), "{uri} {query}");
        Ok(titles)
    }

    /// Records of `kind` looked after in every way, open and not, in both projects.
    async fn records(&self, kind: Kind, them: Uuid, somebody: Uuid) -> TestResult {
        let (acme, beta) = (&self.acme, &self.beta);
        for (project, title, state, is_private, by) in [
            (acme, "a mine", "Created", false, By::User(them)),
            (
                acme,
                "b my team's",
                "Created",
                false,
                By::Team(acme.their_team),
            ),
            (
                acme,
                "c paging me",
                "Created",
                false,
                By::Policy(acme.on_duty),
            ),
            (acme, "d nobody's", "Created", false, By::Nobody),
            (acme, "e mine, private", "Created", true, By::User(them)),
            (beta, "f mine", "Created", false, By::Team(beta.their_team)),
            (beta, "g nobody's", "Created", false, By::Nobody),
            (acme, "h theirs", "Created", false, By::User(somebody)),
            (
                acme,
                "i another team's",
                "Created",
                false,
                By::Team(acme.another_team),
            ),
            (
                acme,
                "j paging them",
                "Created",
                false,
                By::Policy(acme.off_duty),
            ),
            (beta, "k theirs", "Created", false, By::User(somebody)),
            // Nobody but its owners sees a private record: it waits for nobody else.
            (
                acme,
                "l theirs, private",
                "Created",
                true,
                By::User(somebody),
            ),
            (
                acme,
                "m mine, acknowledged",
                "Acknowledged",
                false,
                By::User(them),
            ),
            (
                acme,
                "n theirs, acknowledged",
                "Acknowledged",
                false,
                By::User(somebody),
            ),
            (acme, "o mine, resolved", "Resolved", false, By::User(them)),
        ] {
            project.record(kind, title, state, is_private, by).await?;
        }
        Ok(())
    }
}

/// The first letters of titles, which are in the order they are listed.
fn letters(titles: &[String]) -> String {
    titles
        .iter()
        .filter_map(|title| title.chars().next())
        .collect()
}

async fn user(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    Ok(
        sqlx::query_scalar(r#"SELECT "_id" FROM "User" WHERE "email" = $1"#)
            .bind(format!("{name}@example.test"))
            .fetch_one(pool)
            .await?,
    )
}

/// A line of the bell opens the list of what it counted: what nobody has acknowledged and waits
/// for the reader - theirs, their team's, what pages them, and what is nobody's - or for others
/// alone, in every project of theirs, and never a private record they may not see.
#[tokio::test]
async fn the_lists_the_bell_opens_hold_what_waits_for_the_reader_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let (them, somebody) = (user(&pool, "ana").await?, user(&pool, "ben").await?);
    for kind in KINDS {
        world.records(kind, them, somebody).await?;
        let path = kind.path;
        let read = async |headers: &Headers, query: Value| -> TestResult<String> {
            Ok(letters(&world.titles(kind, headers, query).await?))
        };

        assert_eq!(
            read(&world.them, json!({})).await?,
            "abcdefghijkmn",
            "{path}"
        );
        let not_acknowledged = format!("current{}State", kind.base);
        assert_eq!(
            read(
                &world.them,
                json!({ not_acknowledged: { "isCreatedState": true } })
            )
            .await?,
            "abcdefghijk",
            "{path}"
        );
        // The two part what is not acknowledged between them.
        assert_eq!(
            read(&world.them, json!({ "waitingFor": "me" })).await?,
            "abcdefg",
            "{path}"
        );
        assert_eq!(
            read(&world.them, json!({ "waitingFor": "others" })).await?,
            "hijk",
            "{path}"
        );

        // One project of the several: the page's Project filter, and the project a request names.
        let beta = json!({ "waitingFor": "me", "projectId": world.beta.id });
        assert_eq!(read(&world.them, beta).await?, "fg", "{path}");
        let mut in_acme = world.them.clone();
        in_acme.truncate(1);
        in_acme.push((HEADER_PROJECT_ID, world.acme.id.to_string()));
        assert_eq!(
            read(&in_acme, json!({ "waitingFor": "me" })).await?,
            "abcde",
            "{path}"
        );
        assert_eq!(
            read(&in_acme, json!({ "waitingFor": "others" })).await?,
            "hij",
            "{path}"
        );

        // What somebody acknowledged waits for nobody, whichever state is asked for.
        let state_id = format!("current{}StateId", kind.base);
        let acknowledged = world
            .acme
            .entry(&format!("{}State", kind.base), "Acknowledged")
            .await?;
        assert_eq!(
            read(
                &world.them,
                json!({ "waitingFor": "me", state_id: acknowledged })
            )
            .await?,
            "",
            "{path}"
        );

        // Somebody who looks after nothing is asked for what is nobody's.
        assert_eq!(
            read(&world.newcomer, json!({ "waitingFor": "me" })).await?,
            "dg",
            "{path}"
        );
        assert_eq!(
            read(&world.newcomer, json!({ "waitingFor": "others" })).await?,
            "abcfhijk",
            "{path}"
        );
    }
    Ok(())
}

/// A project nobody pays for any more, or whose plan cannot be told, is in none of the lists and
/// counts across a reader's projects, as it is refused where a request names it. With no other
/// project to read, the answer says why.
#[tokio::test]
async fn a_project_that_is_not_paid_for_is_in_no_list_across_projects_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let (them, somebody) = (user(&pool, "ana").await?, user(&pool, "ben").await?);
    let (acme, beta) = (&world.acme, &world.beta);
    for kind in KINDS {
        world.records(kind, them, somebody).await?;
        for (plan, is_unpaid, seen) in [
            (Some(PlanType::Free), false, "abcdefghijkmn"),
            (Some(PlanType::Scale), true, "abcdehijmn"),
            (None, false, "abcdehijmn"),
        ] {
            world.resolver.add_project(pays(beta, plan, is_unpaid));
            let titles = world.titles(kind, &world.them, json!({})).await?;
            assert_eq!(letters(&titles), seen, "{} {plan:?}", kind.path);
        }

        for project in [acme, beta] {
            let unpaid = pays(project, Some(PlanType::Scale), true);
            world.resolver.add_project(unpaid);
        }
        let mut in_beta = world.them.clone();
        in_beta.truncate(1);
        in_beta.push((HEADER_PROJECT_ID, beta.id.to_string()));
        for route in ["get-list", "count"] {
            let uri = format!("{}/active/{route}", kind.path);
            for (headers, refused) in [
                // Across projects, as a reader of none: the last project's reason is why.
                (&world.them, StatusCode::UNPROCESSABLE_ENTITY),
                (&in_beta, StatusCode::PAYMENT_REQUIRED),
            ] {
                let (status, answer) = world.post(&uri, headers, &json!({})).await?;
                assert_eq!(status, refused, "{uri}: {answer}");
                let said = answer.to_string();
                assert!(said.contains(SUBSCRIPTION_UNPAID_MESSAGE), "{uri}: {said}");
            }
        }
        let paid = pays(acme, Some(PlanType::Enterprise), false);
        world.resolver.add_project(paid);
    }
    Ok(())
}

/// `waitingFor` is about a person, and knows two answers.
#[tokio::test]
async fn whom_a_list_waits_for_is_refused_when_it_cannot_be_told_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    for kind in KINDS {
        for route in ["get-list", "count"] {
            let uri = format!("{}/active/{route}", kind.path);
            for wrong in [json!("them"), json!(true), json!(["me"]), json!("")] {
                let payload = json!({ "query": { "waitingFor": wrong } });
                let (status, answer) = world.post(&uri, &world.them, &payload).await?;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} {wrong}: {answer}");
                let said = answer.to_string();
                assert!(
                    said.contains("Send one of the two"),
                    "{uri} {wrong}: {said}"
                );
            }
            // A key reads the list, and is nobody anything waits for.
            let (status, answer) = world.post(&uri, &world.api_key, &json!({})).await?;
            assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
            let payload = json!({ "query": { "waitingFor": "me" } });
            let (status, answer) = world.post(&uri, &world.api_key, &payload).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {answer}");
            let said = answer.to_string();
            assert!(said.contains("signed-in person"), "{uri}: {said}");
        }
    }
    Ok(())
}

/// A role that reaches some records alone lists and counts those alone, in one project and across
/// a reader's projects: one limited to a label, one limited to the records its holder owns, and
/// one a block for a label takes some away from.
#[tokio::test]
async fn a_role_that_reaches_some_records_lists_and_counts_those_alone_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let reader = user(&pool, "cy").await?;
    let label = insert(
        &pool,
        "Label",
        &[
            ("projectId", world.acme.id.to_string()),
            ("name", "Payments".to_string()),
            ("slug", "payments".to_string()),
            ("color", "#111111".to_string()),
        ],
    )
    .await?;
    let mut in_acme = world.newcomer.clone();
    in_acme.truncate(1);
    in_acme.push((HEADER_PROJECT_ID, world.acme.id.to_string()));
    for kind in KINDS {
        let acme = &world.acme;
        let labelled = acme
            .record(kind, "a labelled", "Created", false, By::Nobody)
            .await?;
        for (title, by) in [("b theirs", By::User(reader)), ("c nobody's", By::Nobody)] {
            acme.record(kind, title, "Created", false, by).await?;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{}Label" ("{}", "labelId") VALUES ($1, $2)"#,
            kind.table, kind.key
        )))
        .bind(labelled)
        .bind(label)
        .execute(&pool)
        .await?;
        let member = || UserPermission::allow("ProjectMember");
        let block = UserPermission::block(format!("{}Member", kind.base));
        for (permissions, seen) in [
            (vec![member()], "abc"),
            (vec![member().with_labels([label.to_string()])], "a"),
            (vec![member().with_scope(PermissionScope::Owned)], "b"),
            (vec![member(), block.with_labels([label.to_string()])], "bc"),
        ] {
            world.resolver.set_user_tenant_permissions(
                reader.to_string(),
                acme.id.to_string(),
                UserTenantAccessPermission {
                    permissions,
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
            for headers in [&world.newcomer, &in_acme] {
                let titles = world.titles(kind, headers, json!({})).await?;
                assert_eq!(letters(&titles), seen, "{}", kind.path);
            }
        }
    }
    Ok(())
}
