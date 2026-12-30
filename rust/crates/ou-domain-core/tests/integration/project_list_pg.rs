//! What a person picks a project from (`POST /api/project/list-user-projects`), and what somebody
//! picks a way to sign in from (`POST /api/project-sso/{project}/sso-list` and `oidc-list`), on
//! PostgreSQL, with who is who read by the server's `PgAuthResolver`.

use super::leaving_a_project_pg::{Person, Scene, Server, TestResult};
use axum::http::{Method, StatusCode};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

/// A project named `name` that was made `made` days ago, and is run by nobody yet.
async fn project(scene: &Scene, name: &str, made: i32) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "planName")
           VALUES ($1, 1, $2, $3, now() - make_interval(days => $4), 'Growth')"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("project-{}", id.simple()))
    .bind(made)
    .execute(&scene.pool)
    .await?;
    Ok(id)
}

/// Puts `person` into a new team of `project`, invited `days` days ago.
async fn join(
    scene: &Scene,
    person: &Person,
    project: Uuid,
    days: i32,
    has_accepted: bool,
) -> TestResult {
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Members', $3)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("team-{}", team.simple()))
    .execute(&scene.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "createdAt")
           VALUES ($1, 1, $2, $3, $4, $5, now() - make_interval(days => $6))"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(person.id)
    .bind(has_accepted)
    .bind(days)
    .execute(&scene.pool)
    .await?;
    Ok(())
}

/// The projects `person` is told of when they ask with `query`: their number, and each as told.
async fn projects_of(scene: &Scene, person: &Person, query: &str) -> TestResult<(i64, Vec<Value>)> {
    let uri = format!("/api/project/list-user-projects{query}");
    let asked = scene.ask_as_cookie_without_tenant(person, Method::POST, &uri, Some(json!({})));
    let (status, body) = asked.await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let count = body["count"].as_i64().ok_or("no count")?;
    let listed = body["data"].as_array().cloned().ok_or("no projects")?;
    Ok((count, listed))
}

fn names(projects: &[Value]) -> Vec<&str> {
    projects.iter().filter_map(|p| p["name"].as_str()).collect()
}

/// Somebody in more projects than a page of other lists holds finds every one of them, the one
/// they joined last first: the Dashboard opens the first when it knows of no last one.
#[tokio::test]
async fn a_person_finds_every_project_they_joined_the_newest_first() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool, Server::default()).await?;
    let (person, _) = scene.person(false, &[]).await?;
    let mut expected = Vec::new();
    for days in 1..=60 {
        let name = format!("Joined {days} days ago");
        // The oldest projects are the ones they joined last.
        let id = project(&scene, &name, 100 - days).await?;
        join(&scene, &person, id, days, true).await?;
        expected.push(name);
    }
    // In two of its teams, one of them since today: it is one project, and now the first.
    let twice = project(&scene, "In two teams", 200).await?;
    join(&scene, &person, twice, 90, true).await?;
    join(&scene, &person, twice, 0, true).await?;
    expected.insert(0, "In two teams".to_string());
    // Neither of these is theirs: one they have not joined yet, and one that is gone.
    let invited = project(&scene, "Invited", 1).await?;
    join(&scene, &person, invited, 0, false).await?;
    let gone = project(&scene, "Gone", 1).await?;
    join(&scene, &person, gone, 0, true).await?;
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(gone)
        .execute(&scene.pool)
        .await?;

    for query in ["", "?limit=50&skip=0", "?limit=5"] {
        let (count, listed) = projects_of(&scene, &person, query).await?;
        assert_eq!(count, 61, "{query}");
        assert_eq!(names(&listed), expected, "{query}");
    }
    let (count, listed) = projects_of(&scene, &person, "?skip=58").await?;
    assert_eq!((count, names(&listed).len()), (61, 3));
    assert_eq!(names(&listed), expected[58..]);
    Ok(())
}

/// A project that asks for a single sign-on this session has not gone through is told by its
/// name; the next one, beside it, whole.
#[tokio::test]
async fn a_project_behind_its_single_sign_on_tells_its_name_and_no_more() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool, Server::default()).await?;
    let (person, _) = scene.person(false, &[]).await?;
    let open = project(&scene, "Open", 9).await?;
    join(&scene, &person, open, 2, true).await?;
    let behind = project(&scene, "Behind its sign-on", 9).await?;
    join(&scene, &person, behind, 1, true).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "createdByUserId" = $2, "enableAi" = true,
               "requireSsoForLogin" = ("_id" = $1)
           WHERE "name" IN ('Open', 'Behind its sign-on')"#,
    )
    .bind(behind)
    .bind(person.id)
    .execute(&scene.pool)
    .await?;

    let (count, listed) = projects_of(&scene, &person, "?limit=50").await?;
    assert_eq!(count, 2);
    let told = json!({ "_id": behind, "name": "Behind its sign-on", "isBlocked": false });
    assert_eq!(listed[0], told);
    assert_eq!(listed[1]["_id"], json!(open));
    assert_eq!(listed[1]["enableAi"], json!(true));
    assert!(listed[1].get("createdByUserId").is_some(), "{}", listed[1]);
    Ok(())
}

/// On OneUptime Cloud, one of its admins finds the projects that let its support in before their
/// own; everybody else, and every admin of a server of their own, finds the projects they joined.
#[tokio::test]
async fn support_finds_the_projects_that_let_it_in_first() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for is_cloud in [true, false] {
        let own = move |state: &mut ou_domain_core::CoreDomainState| {
            state.config.billing_enabled = is_cloud;
        };
        let server = Server {
            own: Some(Box::new(own)),
            ..Server::default()
        };
        let scene = Scene::start_on(pool.clone(), server).await?;
        let (admin, _) = scene.person(true, &[]).await?;
        let (person, _) = scene.person(false, &[]).await?;
        for (name, made, lets_support_in, joined) in [
            ("Made long ago", 30, true, None),
            ("Made lately", 3, true, Some(20)),
            ("Joined lately", 40, false, Some(1)),
            ("Joined long ago", 2, false, Some(10)),
            ("Of somebody else", 1, false, None),
        ] {
            let id = project(&scene, name, made).await?;
            sqlx::query(
                r#"UPDATE "Project" SET "letCustomerSupportAccessProject" = $2 WHERE "_id" = $1"#,
            )
            .bind(id)
            .bind(lets_support_in)
            .execute(&scene.pool)
            .await?;
            if let Some(days) = joined {
                join(&scene, &admin, id, days, true).await?;
                join(&scene, &person, id, days, true).await?;
            }
        }
        let joined = ["Joined lately", "Joined long ago", "Made lately"];
        let (_, listed) = projects_of(&scene, &person, "").await?;
        assert_eq!(names(&listed), joined, "{is_cloud}");
        let (_, listed) = projects_of(&scene, &admin, "").await?;
        if is_cloud {
            let support = [
                "Made lately",
                "Made long ago",
                "Joined lately",
                "Joined long ago",
            ];
            assert_eq!(names(&listed), support);
        } else {
            assert_eq!(names(&listed), joined);
        }
        sqlx::query(r#"UPDATE "Project" SET "letCustomerSupportAccessProject" = false"#)
            .execute(&scene.pool)
            .await?;
    }
    Ok(())
}

/// Whoever signs in to a project reads its providers as the project's own page lists them: the
/// newest first.
#[tokio::test]
async fn a_projects_sign_in_providers_are_listed_newest_first() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_on(pool, Server::default()).await?;
    let (person, _) = scene.person(false, &[]).await?;
    for (name, days, is_enabled) in [
        ("The second", 5, true),
        ("The oldest", 9, true),
        ("The newest", 1, true),
        ("Turned off", 0, false),
    ] {
        for (table, columns, values) in [
            (
                "ProjectSSO",
                r#""signOnURL", "publicCertificate", "signatureMethod", "digestMethod""#,
                "'https://idp.example.test/sso', 'CERT', 'RSA-SHA256', 'SHA256'",
            ),
            (
                "ProjectOIDC",
                r#""discoveryURL", "clientId", "clientSecret", "scopes", "emailClaimName", "nameClaimName""#,
                "'https://idp.example.test/.well-known/openid-configuration', 'client', 'secret', 'openid', 'email', 'name'",
            ),
        ] {
            let sql = format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "description",
                       "isEnabled", "createdAt", "issuerURL", {columns})
                   VALUES ($1, 1, $2, $3, '', $4, now() - make_interval(days => $5),
                       'https://idp.example.test', {values})"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(Uuid::new_v4())
                .bind(scene.project)
                .bind(name)
                .bind(is_enabled)
                .bind(days)
                .execute(&scene.pool)
                .await?;
        }
    }
    for list in ["project-sso/{}/sso-list", "project-oidc/{}/oidc-list"] {
        let uri = format!("/api/{}", list.replace("{}", &scene.project.to_string()));
        let (status, body) = scene
            .ask(&person, Method::POST, &uri, Some(json!({})))
            .await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        let listed = body["data"].as_array().cloned().ok_or("no providers")?;
        assert_eq!(
            names(&listed),
            ["The newest", "The second", "The oldest"],
            "{uri}"
        );
    }
    Ok(())
}
