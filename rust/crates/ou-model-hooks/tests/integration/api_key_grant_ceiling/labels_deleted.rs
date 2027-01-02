//! Labels that are deleted while something else happens to a permission limited to them. Without a
//! label it would be for the whole project, so it goes with the last one, whoever takes the others
//! off it and however close together.

use super::{allow, ask, assert_refused, person, person_in_team, scene, shared, signed_in};
use super::{Answer, TestResult, World};
use http::{Method, StatusCode};
use ou_db_pg::weighed_permissions::CHANGED_MEANWHILE_MESSAGE;
use ou_model_hooks::custom_role_sync::sync_custom_role;
use ou_testkit::{until_a_statement_waits, until_statements_wait};
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool, Postgres, Transaction};
use std::future::Future;
use uuid::Uuid;

/// A permission of every kind, each limited to the two labels of a scene.
struct LimitedToBoth {
    project: Uuid,
    /// A label of the two, and the other one.
    labels: [Uuid; 2],
    team: Uuid,
    of_team: Uuid,
    of_key: Uuid,
    /// A custom role that the team has, with a copy of its permission.
    role: Uuid,
    of_role: Uuid,
}

async fn limited_to_both(world: &World) -> TestResult<LimitedToBoth> {
    let (_, team) = person_in_team(world, &[]).await?;
    let new = Uuid::new_v4;
    let (of_team, of_key, role, of_role, given) = (new(), new(), new(), new(), new());
    let (project, l1, l2) = (&world.project, &world.l1, &world.l2);
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
           VALUES ('{of_team}', 1, '{project}', '{team}', 'ReadProjectIncident', false, 'Labels');
           INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
           VALUES ('{of_team}', '{l1}'), ('{of_team}', '{l2}');
           INSERT INTO "ApiKeyPermission" ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
           VALUES ('{of_key}', 1, '{project}', '{key}', 'ReadProjectIncident', false);
           INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
           VALUES ('{of_key}', '{l1}'), ('{of_key}', '{l2}');
           INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{role}', 1, '{project}', 'Reporters', '{role}');
           INSERT INTO "CustomRolePermission" ("_id", "version", "projectId", "customRoleId", "permission", "scope")
           VALUES ('{of_role}', 1, '{project}', '{role}', 'ReadAlert', 'Labels');
           INSERT INTO "CustomRolePermissionLabel" ("customRolePermissionId", "labelId")
           VALUES ('{of_role}', '{l1}'), ('{of_role}', '{l2}');
           INSERT INTO "TeamCustomRole" ("_id", "version", "projectId", "teamId", "customRoleId")
           VALUES ('{given}', 1, '{project}', '{team}', '{role}');"#,
        key = world.key,
    )))
    .execute(&world.pool)
    .await?;
    let (project, labels) = (project.parse()?, [l1.parse()?, l2.parse()?]);
    sync_custom_role(&world.pool, project, role).await?;
    assert_eq!(held(world).await?, limited_to(&labels));
    Ok(LimitedToBoth {
        project,
        labels,
        team: team.parse()?,
        of_team,
        of_key,
        role,
        of_role,
    })
}

/// A permission: whose it is, which one, and the labels it is limited to.
type Held = (String, String, Vec<Uuid>);

/// What is left in the project of `world` of the permissions of [`limited_to_both`].
async fn held(world: &World) -> TestResult<Vec<Held>> {
    let kinds = [
        (
            "key",
            "ApiKeyPermission",
            "ApiKeyPermissionLabel",
            "apiKeyPermissionId",
        ),
        (
            "role",
            "CustomRolePermission",
            "CustomRolePermissionLabel",
            "customRolePermissionId",
        ),
        (
            "team",
            "TeamPermission",
            "TeamPermissionLabel",
            "teamPermissionId",
        ),
    ];
    let of_each = kinds.map(|(whose, table, links, column)| {
        format!(
            r#"SELECT '{whose}', p."permission"::text,
                   ARRAY(SELECT l."labelId" FROM "{links}" l WHERE l."{column}" = p."_id" ORDER BY 1)
               FROM "{table}" p
               WHERE p."projectId" = $1::uuid AND p."deletedAt" IS NULL AND p."permission" LIKE 'Read%'"#
        )
    });
    let sql = format!("{} ORDER BY 1, 2", of_each.join(" UNION ALL "));
    Ok(sqlx::query_as(AssertSqlSafe(sql))
        .bind(&world.project)
        .fetch_all(&world.pool)
        .await?)
}

/// What [`held`] answers where each permission is limited to `labels`.
fn limited_to(labels: &[Uuid]) -> Vec<Held> {
    let mut labels = labels.to_vec();
    labels.sort_unstable();
    [
        ("key", "ReadProjectIncident"),
        ("role", "ReadAlert"),
        ("team", "ReadAlert"),
        ("team", "ReadProjectIncident"),
    ]
    .map(|(whose, permission)| (whose.to_string(), permission.to_string(), labels.clone()))
    .to_vec()
}

async fn delete(world: &World, owner: &str, label: Uuid) -> TestResult<Answer> {
    let (name, value) = signed_in(owner);
    let uri = format!("/api/label/{label}");
    ask(world, Method::DELETE, &uri, (name, &value), json!({})).await
}

/// Does `second` once a statement waits for what `held` holds, and lets go of that as soon as
/// `second` is through, or waits as well.
async fn beside_one_that_waits<T>(
    pool: &PgPool,
    held: Transaction<'_, Postgres>,
    second: impl Future<Output = TestResult<T>>,
) -> TestResult<T> {
    until_a_statement_waits(pool).await?;
    tokio::pin!(second);
    let done = tokio::select! {
        done = &mut second => Some(done?),
        waits = until_statements_wait(pool, 2) => {
            waits?;
            None
        }
    };
    held.rollback().await?;
    match done {
        Some(done) => Ok(done),
        None => second.await,
    }
}

/// Each delete finds the other label still there as it looks. The one that is through last takes
/// the permissions along.
#[tokio::test]
async fn two_labels_deleted_at_the_same_moment_take_what_is_limited_to_them_along() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    let world = &scene(&shared).await?;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let LimitedToBoth { labels, role, .. } = limited_to_both(world).await?;

    // Neither takes its label off a permission, nor is through, before both have begun.
    let mut naming = world.pool.begin().await?;
    for links in [
        "CustomRolePermissionLabel",
        "TeamPermissionLabel",
        "ApiKeyPermissionLabel",
    ] {
        let sql = format!(r#"SELECT 1 FROM "{links}" WHERE "labelId" = ANY($1) FOR UPDATE"#);
        sqlx::query(AssertSqlSafe(sql))
            .bind(labels.to_vec())
            .execute(&mut *naming)
            .await?;
    }
    let second = delete(world, &owner, labels[1]);
    let (first, second) = tokio::join!(
        delete(world, &owner, labels[0]),
        beside_one_that_waits(&world.pool, naming, second)
    );
    for deleted in [first?, second?] {
        assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    }

    let left = held(world).await?;
    assert!(left.is_empty(), "{left:?}");
    let of_the_role: i32 =
        sqlx::query_scalar(r#"SELECT "permissionCount" FROM "CustomRole" WHERE "_id" = $1"#)
            .bind(role)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(of_the_role, 0);
    Ok(())
}

/// Somebody takes one label off a permission while the other one is being deleted. Whoever is
/// second sees what the first one left: a change is refused, and a delete takes the permission.
#[tokio::test]
async fn a_label_taken_off_while_the_other_one_is_deleted_leaves_no_permission_without_any(
) -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    let world = &scene(&shared).await?;
    let pool = &world.pool;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let LimitedToBoth { labels, of_key, .. } = limited_to_both(world).await?;

    // The delete has looked, and is about to take its label off the key's permission.
    let mut naming = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "ApiKeyPermissionLabel" WHERE "labelId" = $1 FOR UPDATE"#)
        .bind(labels[0])
        .execute(&mut *naming)
        .await?;
    let (name, value) = signed_in(&owner);
    let uri = format!("/api/api-key-permission/{of_key}");
    let other_off = json!({ "removeFromList": { "labels": [labels[1]] } });
    let change = ask(world, Method::PUT, &uri, (name, &value), other_off);
    let (deleted, changed) = tokio::join!(
        delete(world, &owner, labels[0]),
        beside_one_that_waits(pool, naming, change)
    );
    let (deleted, changed) = (deleted?, changed?);
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(held(world).await?, limited_to(&labels[1..]));
    assert_refused(&changed, StatusCode::BAD_REQUEST, CHANGED_MEANWHILE_MESSAGE);

    // The other way round: the change has the permission, and writes its labels anew.
    let world = &scene(&shared).await?;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let LimitedToBoth {
        labels, of_team, ..
    } = limited_to_both(world).await?;
    let mut changing = pool.begin().await?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"UPDATE "TeamPermission" SET "updatedAt" = now() WHERE "_id" = '{of_team}';
           DELETE FROM "TeamPermissionLabel" WHERE "teamPermissionId" = '{of_team}';"#
    )))
    .execute(&mut *changing)
    .await?;
    let change = async {
        until_a_statement_waits(pool).await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(of_team)
        .bind(labels[0])
        .execute(&mut *changing)
        .await?;
        changing.commit().await?;
        TestResult::Ok(())
    };
    let (deleted, changed) = tokio::join!(delete(world, &owner, labels[0]), change);
    changed?;
    let deleted = deleted?;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    let mut left = limited_to(&labels[1..]);
    left.retain(|(whose, permission, _)| whose != "team" || permission != "ReadProjectIncident");
    assert_eq!(held(world).await?, left);
    Ok(())
}

/// A custom role is given to a team, or its changed permission copied to one, while a label of it
/// is being deleted. Both go through, and the copy is limited as the role's permission is.
#[tokio::test]
async fn a_role_is_copied_while_a_label_of_its_permission_is_deleted() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    for is_given in [true, false] {
        let world = &scene(&shared).await?;
        let pool = &world.pool;
        let owner = person(world, &[allow("ProjectOwner")]).await?;
        let limited = limited_to_both(world).await?;
        let (labels, role, of_role) = (limited.labels, limited.role, limited.of_role);
        let before = if is_given {
            // No team has the role yet.
            format!(
                r#"DELETE FROM "TeamPermission" WHERE "customRoleId" = '{role}';
                   DELETE FROM "TeamCustomRole" WHERE "customRoleId" = '{role}';"#
            )
        } else {
            // The label was taken off the role's permission, and is not yet off the copy.
            format!(
                r#"DELETE FROM "CustomRolePermissionLabel"
                   WHERE "customRolePermissionId" = '{of_role}' AND "labelId" = '{}';"#,
                labels[0]
            )
        };
        sqlx::raw_sql(AssertSqlSafe(before)).execute(pool).await?;

        // The delete has the permissions, and waits for somebody else who names the label.
        let mut naming = pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "Label" WHERE "_id" = $1 FOR KEY SHARE"#)
            .bind(labels[0])
            .execute(&mut *naming)
            .await?;
        let (name, value) = signed_in(&owner);
        let copied = async {
            if is_given {
                let to_team = json!({ "teamId": limited.team, "customRoleId": role });
                let (uri, body) = ("/api/team-custom-role", json!({ "data": to_team }));
                let given = ask(world, Method::POST, uri, (name, &value), body).await?;
                assert_eq!(given.status, StatusCode::OK, "{}", given.body);
            } else {
                sync_custom_role(pool, limited.project, role).await?;
            }
            TestResult::Ok(())
        };
        let (deleted, copied) = tokio::join!(
            delete(world, &owner, labels[0]),
            beside_one_that_waits(pool, naming, copied)
        );
        copied?;
        let deleted = deleted?;
        assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
        assert_eq!(
            held(world).await?,
            limited_to(&labels[1..]),
            "given: {is_given}"
        );
    }
    Ok(())
}
