//! A rule teams own is changed only with the permissions of the teams that own it (Node's
//! `TeamOwnedRulePermission` and `RuleOwningTeams`), asked as the Dashboard asks: through the
//! API over this crate's hooks, by people signed in from rows written as Node writes them. Each
//! scene shows the refusal, with the row it left as it was, and the request of somebody who may.

use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_db_pg::{PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::team_owned_rules::{TEAM_OWNED_RULE_KINDS, TEAM_OWNED_WRITE_REASON};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("team-", "owned-", "rules-", "secret");
const RULES: &str = "/api/incident-owner-rule";
const OWNING_TEAMS: &str = "/api/incident-owner-rule-owning-team";

/// What lets a team run the incident owner rules and say who owns them.
const RUNS_OWNER_RULES: [&str; 7] = [
    "ReadIncidentOwnerRule",
    "CreateIncidentOwnerRule",
    "EditIncidentOwnerRule",
    "DeleteIncidentOwnerRule",
    "ReadIncidentOwnerRuleOwningTeam",
    "CreateIncidentOwnerRuleOwningTeam",
    "DeleteIncidentOwnerRuleOwningTeam",
];

struct World {
    pool: PgPool,
    router: Router,
    project: Uuid,
}

/// Somebody signed in, and the one team they are in.
struct Member {
    team: Uuid,
    token: String,
}

impl World {
    async fn run(&self, sql: &str, ids: &[Uuid], text: &str) -> TestResult {
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
        for id in ids {
            query = query.bind(*id);
        }
        query.bind(text.to_string()).execute(&self.pool).await?;
        Ok(())
    }

    /// Somebody in a team of their own that is given `permissions` over the whole project.
    async fn member(&self, permissions: &[&str]) -> TestResult<Member> {
        let (team, user, session) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let project = self.project;
        self.run(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $3)"#,
            &[team, project],
            &team.to_string(),
        )
        .await?;
        self.run(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin") VALUES ($1, 1, 'Someone', $2, $2, false)"#,
            &[user],
            &format!("{user}@example.com"),
        )
        .await?;
        self.run(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, $5 = 'joined')"#,
            &[Uuid::new_v4(), project, team, user],
            "joined",
        )
        .await?;
        for permission in permissions {
            self.run(
                r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope") VALUES ($1, 1, $2, $3, $4, false, 'All')"#,
                &[Uuid::new_v4(), project, team],
                permission,
            )
            .await?;
        }
        self.run(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked") VALUES ($1, 1, $2, $3, now() + interval '1 day', false)"#,
            &[session, user],
            &session.to_string(),
        )
        .await?;
        let token = sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: user.to_string(),
                email: format!("{user}@example.com"),
                name: "Someone".to_string(),
                timezone: None,
                is_master_admin: false,
                is_global_login: true,
                session_id: session.to_string(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            chrono::Utc::now().timestamp() - 1,
            900,
        );
        Ok(Member { team, token })
    }

    async fn ask(
        &self,
        who: &Member,
        method: Method,
        uri: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {}", who.token))
            .header("tenantid", self.project.to_string())
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = tokio::time::timeout(
            Duration::from_secs(60),
            self.router.clone().oneshot(request),
        )
        .await??;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// A rule named `name`, written as OneUptime writes it, that `owners` own.
    async fn rule(&self, name: &str, owners: &[Uuid]) -> TestResult<Uuid> {
        let rule = Uuid::new_v4();
        self.run(
            r#"INSERT INTO "IncidentOwnerRule" ("_id", "version", "projectId", "name") VALUES ($1, 1, $2, $3)"#,
            &[rule, self.project],
            name,
        )
        .await?;
        for owner in owners {
            self.run(
                r#"INSERT INTO "IncidentOwnerRuleOwningTeam" ("_id", "version", "projectId", "incidentOwnerRuleId", "teamId") SELECT $1, 1, $2, $3, $4 WHERE $5 <> ''"#,
                &[Uuid::new_v4(), self.project, rule, *owner],
                name,
            )
            .await?;
        }
        Ok(rule)
    }

    /// The rule's name, while it is there.
    async fn name_of(&self, rule: Uuid) -> TestResult<Option<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "name" FROM "IncidentOwnerRule" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(rule)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn owners_of(&self, rule: Uuid) -> TestResult<BTreeSet<Uuid>> {
        let owners: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "teamId" FROM "IncidentOwnerRuleOwningTeam" WHERE "incidentOwnerRuleId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(rule)
        .fetch_all(&self.pool)
        .await?;
        Ok(owners.into_iter().collect())
    }
}

fn message(body: &Value) -> &str {
    body["error"]
        .as_str()
        .or_else(|| body["message"].as_str())
        .unwrap_or_default()
}

fn rename(name: &str) -> Value {
    json!({ "data": { "name": name } })
}

/// Why who owns a rule is not changed.
fn owning_teams_refusal(op: &str) -> String {
    format!("You do not have permission to {op} Teams own the incident owner rule it belongs to, so its owning teams are changed only with the permissions of the teams that own that incident owner rule, and none of them lets you do this. Ask a member of a team that owns it, or a Project Admin.")
}

async fn an_owned_rule_is_changed_and_deleted_only_through_its_owners(world: &World) -> TestResult {
    let owner = world.member(&RUNS_OWNER_RULES).await?;
    let other = world.member(&RUNS_OWNER_RULES).await?;
    let admin = world.member(&["ProjectAdmin"]).await?;
    let owned = world.rule("Page oversight", &[owner.team]).await?;
    let uri = format!("{RULES}/{owned}");
    for (method, op) in [(Method::PUT, "update"), (Method::DELETE, "delete")] {
        let (status, body) = world
            .ask(&other, method, &uri, rename("Not theirs"))
            .await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            message(&body),
            format!("You do not have permission to {op} this incident owner rule. {TEAM_OWNED_WRITE_REASON}")
        );
        assert_eq!(
            world.name_of(owned).await?.as_deref(),
            Some("Page oversight")
        );
    }
    // Reading it is not narrowed, and a rule no team owns is everyone's who may change rules.
    let (status, body) = world
        .ask(
            &other,
            Method::POST,
            &format!("{uri}/get-item"),
            json!({ "select": { "name": true } }),
        )
        .await?;
    assert_eq!(
        (status, &body["name"]),
        (StatusCode::OK, &json!("Page oversight")),
        "{body}"
    );
    let free = world.rule("Anyone's", &[]).await?;
    let free_uri = format!("{RULES}/{free}");
    let (status, body) = world
        .ask(&other, Method::PUT, &free_uri, rename("Still anyone's"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        world.name_of(free).await?.as_deref(),
        Some("Still anyone's")
    );

    for (who, name) in [(&admin, "By an admin"), (&owner, "By its owner")] {
        let (status, body) = world.ask(who, Method::PUT, &uri, rename(name)).await?;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert_eq!(world.name_of(owned).await?.as_deref(), Some(name));
    }
    let (status, body) = world.ask(&owner, Method::DELETE, &uri, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(world.name_of(owned).await?, None);
    Ok(())
}

async fn who_owns_a_rule_is_changed_only_through_its_owners(world: &World) -> TestResult {
    let owner = world.member(&RUNS_OWNER_RULES).await?;
    let other = world.member(&RUNS_OWNER_RULES).await?;
    let rule = world.rule("Owned", &[owner.team]).await?;
    let add = |team: Uuid| json!({ "data": { "incidentOwnerRuleId": rule, "teamId": team, "projectId": world.project } });
    let (status, body) = world
        .ask(&other, Method::POST, OWNING_TEAMS, add(other.team))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        message(&body),
        owning_teams_refusal("create Incident Owner Rule Owning Team.")
    );
    let owning_row: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentOwnerRuleOwningTeam" WHERE "incidentOwnerRuleId" = $1"#,
    )
    .bind(rule)
    .fetch_one(&world.pool)
    .await?;
    let row_uri = format!("{OWNING_TEAMS}/{owning_row}");
    let (status, body) = world
        .ask(&other, Method::DELETE, &row_uri, json!({}))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        message(&body),
        owning_teams_refusal("delete this incident owner rule owning team.")
    );
    assert_eq!(world.owners_of(rule).await?, BTreeSet::from([owner.team]));

    // Its owner hands it on, and then no longer changes it.
    let (status, body) = world
        .ask(&owner, Method::POST, OWNING_TEAMS, add(other.team))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = world
        .ask(&owner, Method::DELETE, &row_uri, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(world.owners_of(rule).await?, BTreeSet::from([other.team]));
    let (status, _) = world
        .ask(
            &owner,
            Method::PUT,
            &format!("{RULES}/{rule}"),
            rename("No longer"),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

async fn the_teams_picked_on_a_rules_form_own_it(world: &World) -> TestResult {
    let member = world.member(&RUNS_OWNER_RULES).await?;
    let (first, second) = (
        world.member(&RUNS_OWNER_RULES).await?.team,
        world.member(&[]).await?.team,
    );
    let count = || async {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT count(*) FROM "IncidentOwnerRule" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(world.project)
        .fetch_one(&world.pool)
        .await
    };
    let form = |name: &str, teams: Value| {
        json!({
            "data": { "name": name, "projectId": world.project },
            "miscDataProps": { "owningTeams": teams },
        })
    };

    // A pick the person may not make saves nothing.
    let before = count().await?;
    let no_owning_teams = world
        .member(&["ReadIncidentOwnerRule", "CreateIncidentOwnerRule"])
        .await?;
    for (who, teams) in [
        (&no_owning_teams, json!([first])),
        (&member, json!([first, second])),
    ] {
        let (status, body) = world
            .ask(who, Method::POST, RULES, form("Refused", teams))
            .await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let (status, body) = world
        .ask(&member, Method::POST, RULES, form("Refused", json!(["us"])))
        .await?;
    assert_eq!(
        (status, message(&body)),
        (
            StatusCode::BAD_REQUEST,
            "Owning teams must be a list of team IDs."
        )
    );
    assert_eq!(count().await?, before);

    // With a team of the person's own among them, all of them own it from the start.
    let (status, body) = world
        .ask(
            &member,
            Method::POST,
            RULES,
            form("Ours", json!([first, member.team, second])),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rule: Uuid = body["_id"].as_str().ok_or("no rule id")?.parse()?;
    assert_eq!(
        world.owners_of(rule).await?,
        BTreeSet::from([first, member.team, second])
    );

    // A save without the list leaves who owns it alone; with it, they are the list.
    let uri = format!("{RULES}/{rule}");
    let (status, body) = world
        .ask(&member, Method::PUT, &uri, rename("Renamed"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(world.owners_of(rule).await?.len(), 3);
    let (status, body) = world
        .ask(
            &member,
            Method::PUT,
            &uri,
            form("Handed on", json!([first])),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(world.owners_of(rule).await?, BTreeSet::from([first]));
    assert_eq!(world.name_of(rule).await?.as_deref(), Some("Handed on"));
    Ok(())
}

#[tokio::test]
async fn a_rule_teams_own_is_changed_only_with_the_permissions_of_those_teams() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new().with_postgres(pool.clone()),
    )?;
    for kind in &TEAM_OWNED_RULE_KINDS {
        assert!(hooks.get(kind.table).is_some() && hooks.get(kind.owning_team_table).is_some());
    }
    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        },
        SECRET.to_string(),
    );
    let router = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::new(resolver),
        service_config: PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let project = Uuid::new_v4();
    let world = World {
        pool,
        router,
        project,
    };
    world
        .run(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $2)"#,
            &[project],
            &project.to_string(),
        )
        .await?;
    an_owned_rule_is_changed_and_deleted_only_through_its_owners(&world).await?;
    who_owns_a_rule_is_changed_only_through_its_owners(&world).await?;
    the_teams_picked_on_a_rules_form_own_it(&world).await
}
