//! Who let OneUptime AI contain on its own (#10352), as the Dashboard, the API and Terraform set
//! it on a project: setting Block addresses, Contain accounts or Contain hosts to On its own keeps
//! who did it and when, setting it back takes that away, and it takes the authority of a Security
//! Admin.

use crate::api::{message_of, ok, Api, Res};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::hooks::register_model_hooks;
use ou_domain_core::project_defaults::keep_who_lets_security_case_ai_contain;
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Res<()>;

const PATH: &str = "project";
const EDGE: &str = "securityCaseAiEdgeMode";
const ACCOUNTS: &str = "securityCaseAiAccountsMode";
const HOSTS: &str = "securityCaseAiHostsMode";
const STAMPS: &str = "securityCaseAiOnItsOwnStamps";
const REFUSED: &str = "Letting OneUptime AI block addresses, suspend users or isolate hosts without asking takes a Security Admin, a Project Admin or a Project Owner.";

async fn started() -> Res<Option<Api>> {
    Api::start(register_model_hooks).await
}

/// The id of the person of this name.
async fn id_of_person(api: &Api, name: &str) -> Res<String> {
    let id: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "User" WHERE "name" = $1"#)
        .bind(name)
        .fetch_one(&api.pool)
        .await?;
    Ok(id.to_string())
}

/// Puts the project where it already was: Block addresses in this mode, with these stamps.
async fn stored(api: &Api, edge_mode: &str, stamps: Option<Value>) -> TestResult {
    sqlx::query(
        r#"UPDATE "Project" SET "securityCaseAiEdgeMode" = $2, "securityCaseAiOnItsOwnStamps" = $3 WHERE "_id" = $1"#,
    )
    .bind(api.project)
    .bind(edge_mode)
    .bind(stamps)
    .execute(&api.pool)
    .await?;
    Ok(())
}

/// The owner changes the project, as the Dashboard sends it.
async fn save(api: &Api, columns: Value) -> Res<Value> {
    let id = api.project.to_string();
    Ok(ok(api.update(PATH, &id, columns).await?))
}

/// Who the project says let OneUptime AI contain on its own, and when, as its settings read it.
async fn stamps(api: &Api) -> Res<Value> {
    let uri = format!("/api/{PATH}/{}/get-item", api.project);
    let select = json!({ "select": { STAMPS: true, EDGE: true } });
    let project = ok(api.ask(Method::POST, &uri, Some(select)).await?);
    Ok(project[STAMPS].clone())
}

/// Whether a stamp says it was given by `by` between `since` and now.
fn is_given_by(stamp: &Value, by: Option<&str>, since: DateTime<Utc>) -> bool {
    let Some(at) = stamp["at"].as_str() else {
        return false;
    };
    let Ok(when) = DateTime::parse_from_rfc3339(at) else {
        return false;
    };
    let when = when.with_timezone(&Utc);
    let earliest = since - chrono::Duration::milliseconds(1);
    stamp.get("byUserId").and_then(Value::as_str) == by
        && at == when.to_rfc3339_opts(SecondsFormat::Millis, true)
        && (earliest..=Utc::now()).contains(&when)
}

#[tokio::test]
async fn on_its_own_keeps_who_set_it_and_when_until_it_is_set_back() -> TestResult {
    let api = or_skip!(started().await?);
    let owner = id_of_person(&api, "Owner").await?;
    let since = Utc::now();

    for (column, kind) in [(EDGE, "Edge"), (ACCOUNTS, "Accounts"), (HOSTS, "Hosts")] {
        save(&api, json!({ column: "OnItsOwn" })).await?;
        let kept = stamps(&api).await?;
        assert!(is_given_by(&kept[kind], Some(&owner), since), "{kept}");
    }

    // Each is kept beside the others, and goes alone.
    let all = stamps(&api).await?;
    assert_eq!(all.as_object().map(Map::len), Some(3), "{all}");
    save(&api, json!({ EDGE: "Ask" })).await?;
    let two = json!({ "Accounts": all["Accounts"], "Hosts": all["Hosts"] });
    assert_eq!(stamps(&api).await?, two);
    save(&api, json!({ ACCOUNTS: "Off", HOSTS: "Ask" })).await?;
    assert_eq!(stamps(&api).await?, json!({}));

    // What contains nothing needs nobody's name.
    let others = json!({
        "securityCaseAiCaseMode": "OnItsOwn",
        "securityCaseAiCloseMode": "OnItsOwn",
    });
    save(&api, others).await?;
    assert_eq!(stamps(&api).await?, json!({}));
    Ok(())
}

/// Terraform sends every value on each apply, whoever's key it runs with.
#[tokio::test]
async fn on_its_own_sent_again_keeps_the_confirmation_or_is_one() -> TestResult {
    let api = or_skip!(started().await?);
    let owner = id_of_person(&api, "Owner").await?;
    let project = api.project.to_string();
    let confirmed = json!({
        "Edge": { "byUserId": Uuid::new_v4(), "at": "2026-11-20T10:00:00.000Z" },
    });

    stored(&api, "OnItsOwn", Some(confirmed.clone())).await?;
    save(&api, json!({ EDGE: "OnItsOwn", "name": "Acme Inc" })).await?;
    assert_eq!(stamps(&api).await?, confirmed);

    // The button Confirm of a row that says that nobody has confirmed it.
    for nobody in [None, Some(json!({})), Some(json!({ "Edge": { "at": "" } }))] {
        stored(&api, "OnItsOwn", nobody).await?;
        let since = Utc::now();
        save(&api, json!({ EDGE: "OnItsOwn" })).await?;
        let kept = stamps(&api).await?;
        assert!(is_given_by(&kept["Edge"], Some(&owner), since), "{kept}");
    }

    // One that is left from before the row was set back counts for nothing.
    stored(&api, "Ask", Some(confirmed.clone())).await?;
    let since = Utc::now();
    let key = api.api_key(&["ProjectAdmin"]);
    let on = json!({ EDGE: "OnItsOwn" });
    ok(api.update_with_api_key(key, PATH, &project, on).await?);
    let kept = stamps(&api).await?;
    assert!(is_given_by(&kept["Edge"], None, since), "{kept}");

    let admin = id_of_person(&api, "Admin").await?;
    let since = Utc::now();
    let on = json!({ HOSTS: "OnItsOwn" });
    ok(api.update_as_master_admin(PATH, &project, on).await?);
    let kept = stamps(&api).await?;
    assert!(is_given_by(&kept["Hosts"], Some(&admin), since), "{kept}");
    Ok(())
}

/// Only an owner or an admin may change these settings at all, and whoever may takes the authority
/// of a Security Admin besides.
#[tokio::test]
async fn only_the_authority_of_a_security_admin_lets_it_contain() -> TestResult {
    let api = or_skip!(started().await?);
    let project = api.project.to_string();
    let not_the_project = "You do not have permission to update projects";
    let not_the_setting = "User is not allowed to update on securityCaseAiEdgeMode column of Project. You need one of these permissions: Project Owner, Project Admin.";
    for (permissions, refused, why) in [
        (
            &["ProjectMember"][..],
            StatusCode::UNPROCESSABLE_ENTITY,
            not_the_project,
        ),
        (
            &["ReadProject", "EditProject"][..],
            StatusCode::BAD_REQUEST,
            not_the_setting,
        ),
    ] {
        let key = api.api_key(permissions);
        let on = json!({ EDGE: "OnItsOwn" });
        let (status, body) = api.update_with_api_key(key, PATH, &project, on).await?;
        assert_eq!(status, refused, "{body}");
        assert!(message_of(&body).starts_with(why), "{body}");
    }
    let saved = api.saved("Project", &project).await?;
    assert_eq!(
        (&saved[EDGE], &saved[STAMPS]),
        (&json!("Ask"), &Value::Null)
    );

    // The rule itself, for a caller who gets this far.
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(api.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let table = find_table("Project").ok_or("no Project table")?;
    let asks = async |mode: &str, props: InteractionProps| {
        let of_project = Map::from_iter([("_id".to_string(), json!(project))]);
        let columns = Map::from_iter([(ACCOUNTS.to_string(), json!(mode))]);
        let mut update = UpdateBy::new(of_project, columns, props);
        keep_who_lets_security_case_ai_contain(&service, table, &mut update)
            .await
            .map(|()| update.server_set_columns)
    };
    let someone = Uuid::new_v4().to_string();
    let holding = |permission: &str| {
        let mut props = InteractionProps::for_user(someone.as_str(), Some(project.as_str()));
        props.user_tenant_access_permission.insert(
            project.clone(),
            UserTenantAccessPermission {
                permissions: Vec::from(["ReadProject", permission].map(UserPermission::allow)),
                is_sso_sign_in_awaited: false,
            },
        );
        props
    };

    let refused = asks("OnItsOwn", holding("EditProject")).await;
    assert_eq!(refused, Err(DbError::NotAuthorized(REFUSED.to_string())));
    assert_eq!(asks("Ask", holding("EditProject")).await, Ok(Map::new()));
    let since = Utc::now();
    for authority in ["SecurityAdmin", "ProjectAdmin", "ProjectOwner"] {
        let kept = asks("OnItsOwn", holding(authority)).await?;
        let stamp = &kept[STAMPS]["Accounts"];
        assert!(is_given_by(stamp, Some(&someone), since), "{kept:?}");
    }
    let kept = asks("OnItsOwn", InteractionProps::root()).await?;
    assert!(
        is_given_by(&kept[STAMPS]["Accounts"], None, since),
        "{kept:?}"
    );
    Ok(())
}

#[tokio::test]
async fn one_update_lets_it_contain_in_one_project_only() -> TestResult {
    let api = or_skip!(started().await?);
    sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Bolt', 'bolt', 1)"#)
        .bind(Uuid::new_v4())
        .execute(&api.pool)
        .await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(api.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let table = find_table("Project").ok_or("no Project table")?;
    let columns = Map::from_iter([(EDGE.to_string(), json!("OnItsOwn"))]);
    let mut update = UpdateBy::new(Map::new(), columns, InteractionProps::root());
    assert_eq!(
        keep_who_lets_security_case_ai_contain(&service, table, &mut update).await,
        Err(DbError::BadData(
            "Change what OneUptime AI may do on security cases one project at a time.".to_string()
        ))
    );
    Ok(())
}
