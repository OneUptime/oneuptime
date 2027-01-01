//! What somebody's profile says of who manages their sign-in (`GET /user/sign-in-management`,
//! #17148): nothing where none of their projects manages it, the providers' names and the
//! projects that leave it to them where some do, and the server's own providers where it
//! requires single sign-on of everybody.

use super::leaving_a_project_pg::{Person, Scene, Server, TestResult};
use axum::http::{Method, StatusCode};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

async fn sign_in_management_of(scene: &Scene, person: &Person) -> TestResult<Value> {
    let uri = "/api/user/sign-in-management";
    let (status, answer) = scene.ask(person, Method::GET, uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(answer)
}

fn answer(is_managed: bool, providers: &[&str], other_projects: &[&str]) -> Value {
    json!({
        "isManagedBySso": is_managed,
        "ssoProviderNames": providers,
        "localSignInProjectNames": other_projects,
    })
}

/// A provider of `project`, or the server's own.
async fn add_provider(
    scene: &Scene,
    project: Option<Uuid>,
    name: &str,
    is_on: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let (table, owner, owner_id) = match project {
        Some(project) => ("ProjectSSO", r#""projectId", "#, format!("'{project}', ")),
        None => ("GlobalSSO", "", String::new()),
    };
    let insert = format!(
        r#"INSERT INTO "{table}" ({owner}"_id", "version", "name", "description", "isEnabled",
               "signOnURL", "issuerURL", "publicCertificate", "signatureMethod", "digestMethod")
           VALUES ({owner_id}$1, 1, $2, 'For our staff', $3, 'https://idp.example.com/sso',
               'https://idp.example.com', 'CERT', 'RSA-SHA256', 'SHA256')"#
    );
    sqlx::query(sqlx::AssertSqlSafe(insert))
        .bind(id)
        .bind(name)
        .bind(is_on)
        .execute(&scene.pool)
        .await?;
    Ok(id)
}

async fn run(scene: &Scene, statement: &'static str, id: Uuid) -> TestResult {
    sqlx::query(statement).bind(id).execute(&scene.pool).await?;
    Ok(())
}

/// Another project, which does not manage anybody's sign-in, `person` invited to it.
async fn invite_to_another_project(scene: &Scene, person: &Person, name: &str) -> TestResult<Uuid> {
    let (project, team) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"WITH "project" AS (
               INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $1::text)
           ), "team" AS (
               INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($3, 1, $1, 'Members', $3::text)
           )
           INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation")
           VALUES (gen_random_uuid(), 1, $1, $3, $4, false)"#,
    )
    .bind(project)
    .bind(name)
    .bind(team)
    .bind(person.id)
    .execute(&scene.pool)
    .await?;
    Ok(project)
}

#[tokio::test]
async fn a_profile_says_who_manages_the_sign_in_and_nothing_where_nobody_does() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool, Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (alice, _) = scene.person(false, &[members]).await?;
    let (master_admin, _) = scene.person(true, &[members]).await?;
    let okta = add_provider(&scene, Some(scene.project), "Okta", true).await?;
    add_provider(&scene, Some(scene.project), "Old ADFS", false).await?;
    add_provider(&scene, None, "Company Login", true).await?;

    // Nobody manages anybody's sign-in: there is nothing to say of single sign-on.
    let nothing = answer(false, &[], &[]);
    assert_eq!(sign_in_management_of(&scene, &alice).await?, nothing);

    // Her one project manages it, through its own providers and the server's.
    run(
        &scene,
        r#"UPDATE "Project" SET "requireSsoForLogin" = true, "manageSignInWithSso" = true
           WHERE "_id" = $1"#,
        scene.project,
    )
    .await?;
    let by_project = answer(true, &["Okta", "Company Login"], &[]);
    assert_eq!(sign_in_management_of(&scene, &alice).await?, by_project);
    assert_eq!(sign_in_management_of(&scene, &master_admin).await?, nothing);

    // Another project keeps her own sign-in hers as soon as she is invited to it.
    invite_to_another_project(&scene, &alice, "Side project").await?;
    let in_part = answer(false, &["Okta", "Company Login"], &["Side project"]);
    assert_eq!(sign_in_management_of(&scene, &alice).await?, in_part);

    // The project lets its people in through one provider only: that one is named.
    run(
        &scene,
        r#"UPDATE "Project" SET "requireSsoWithSsoProviderId" = $1
           WHERE "manageSignInWithSso" = true"#,
        okta,
    )
    .await?;
    let through_okta = answer(false, &["Okta"], &["Side project"]);
    assert_eq!(sign_in_management_of(&scene, &alice).await?, through_okta);

    // The server requires single sign-on of everybody: its own providers sign her in.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true"#)
        .execute(&scene.pool)
        .await?;
    let by_server = answer(true, &["Company Login"], &[]);
    assert_eq!(sign_in_management_of(&scene, &alice).await?, by_server);
    assert_eq!(sign_in_management_of(&scene, &master_admin).await?, nothing);
    Ok(())
}

/// A blocked project's own providers sign nobody in, so it manages nobody's sign-in and is named on
/// no profile. Another one that does goes on doing so.
#[tokio::test]
async fn a_blocked_project_manages_nobodys_sign_in() -> TestResult {
    const MANAGE: &str = r#"UPDATE "Project" SET "requireSsoForLogin" = true,
        "manageSignInWithSso" = true WHERE "_id" = $1"#;
    const BLOCK: &str = r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#;
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool, Server::default()).await?;
    let members = scene.team("ProjectMember").await?;
    let (alice, _) = scene.person(false, &[members]).await?;
    let on_her_profile = async || -> TestResult<Value> {
        let uri = "/api/user/sign-in-management";
        let asked = scene.ask_as_cookie_without_tenant(&alice, Method::GET, uri, None);
        let (status, answer) = asked.await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    };
    add_provider(&scene, Some(scene.project), "Okta", true).await?;
    run(&scene, MANAGE, scene.project).await?;
    assert_eq!(on_her_profile().await?, answer(true, &["Okta"], &[]));

    run(&scene, BLOCK, scene.project).await?;
    assert_eq!(on_her_profile().await?, answer(false, &[], &[]));

    let other = invite_to_another_project(&scene, &alice, "Side project").await?;
    add_provider(&scene, Some(other), "Entra", true).await?;
    run(&scene, MANAGE, other).await?;
    assert_eq!(on_her_profile().await?, answer(true, &["Entra"], &[]));

    // One that leaves its people their own sign-in does so while it is blocked too.
    let open = invite_to_another_project(&scene, &alice, "Open project").await?;
    run(&scene, BLOCK, open).await?;
    let in_part = answer(false, &["Entra"], &["Open project"]);
    assert_eq!(on_her_profile().await?, in_part);
    Ok(())
}
