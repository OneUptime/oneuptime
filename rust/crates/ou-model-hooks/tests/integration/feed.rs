//! The feed writer and the names a feed item says (`ou_model_hooks::feed`), run over a real
//! PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): what is written, and how a person and a team are named, as
//! Node's `create<Record>FeedItem` and `FeedPersonName` do.

use chrono::{DateTime, Utc};
use ou_db_pg::testing::Outage;
use ou_db_pg::{DbError, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::feed::{
    create_feed_item, create_feed_item_once, names_in_lines, team_name, try_create_feed_item,
    user_markdown, user_text, FeedItem, FeedTable, RecordLink, RecordPage, BLUE_500,
    FEED_INVITEE_UNNAMED, FEED_NOBODY_NAMED, NO_PROJECT_TO_LINK, RED_500,
};
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// The project's Docker host.
const HOST: &str = "22222222-2222-4222-8222-222222222222";
/// A member with a name.
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
/// A member with no name.
const BO: &str = "a0000000-0000-4000-8000-000000000002";
/// A member with neither a name nor an address.
const CY: &str = "a0000000-0000-4000-8000-000000000003";
/// Someone invited, more than once, by a name.
const DEE: &str = "a0000000-0000-4000-8000-000000000004";
/// Someone invited with no name.
const EVE: &str = "a0000000-0000-4000-8000-000000000005";
/// Someone invited by a name, who has accepted another invitation since.
const FAY: &str = "a0000000-0000-4000-8000-000000000006";
/// Nobody.
const NOBODY: &str = "a0000000-0000-4000-8000-0000000000ff";
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
const UNNAMED_TEAM: &str = "44444444-4444-4444-8444-444444444444";

const DOCKER_HOST_FEED: FeedTable = FeedTable {
    table: "DockerHostFeed",
    record_column: "dockerHostId",
    event_type_column: "dockerHostFeedEventType",
};

/// A database copied from Node's baseline, holding the project, its Docker host, its teams,
/// its members and the people it has invited.
async fn database() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"DockerHost\" (_id, version, \"projectId\", name, slug, \"hostIdentifier\") VALUES ('{HOST}', 1, '{PROJECT}', 'web-1', 'web-1', 'web-1')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{UNNAMED_TEAM}', 1, '{PROJECT}', '', 'unnamed')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{ADA}', 1, 'Ada Lovelace', 'ada@example.com', 'ada')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{BO}', 1, 'bo.smith@example.com', 'bo')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{CY}', 1, '', 'cy')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{DEE}', 1, 'dee@example.com', 'dee')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{EVE}', 1, 'eve@example.com', 'eve')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{FAY}', 1, 'Fay', 'fay@example.com', 'fay')"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }
    // (person, accepted, name typed with the invitation, days ago)
    let memberships: [(&str, bool, Option<&str>, i32); 9] = [
        (ADA, true, None, 9),
        (BO, true, None, 9),
        (CY, true, None, 9),
        (DEE, false, Some("Old name"), 5),
        (DEE, false, Some("  Dee  "), 3),
        (DEE, false, Some("   "), 1),
        (EVE, false, None, 2),
        (FAY, false, Some("Invited Fay"), 4),
        (FAY, true, None, 2),
    ];
    for (user, accepted, invitee_name, days_ago) in memberships {
        sqlx::query(
            r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "createdAt") VALUES (1, $1::uuid, $2::uuid, $3::uuid, $4, $5, now() - make_interval(days => $6))"#,
        )
        .bind(PROJECT)
        .bind(TEAM)
        .bind(user)
        .bind(accepted)
        .bind(invitee_name)
        .bind(days_ago)
        .execute(&pool)
        .await?;
    }
    Ok(Some((database, pool)))
}

/// A `PgService` on `pool` running this crate's hooks.
fn service(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// An item about the Docker host, saying `text`.
fn item(text: &str) -> FeedItem {
    FeedItem {
        record_id: HOST.to_string(),
        project_id: PROJECT.to_string(),
        event_type: "OwnerUserAdded".to_string(),
        feed_info_in_markdown: text.to_string(),
        ..FeedItem::default()
    }
}

/// How many feed items the Docker host has.
async fn feed_items(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT count(*) FROM "DockerHostFeed""#)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn a_feed_item_is_written_as_oneuptime_with_node_s_defaults() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let mut sparse = item("Added **Ada** as an owner.");
    sparse.display_color = Some(String::new());
    sparse.user_id = Some(String::new());
    sparse.more_information_in_markdown = Some(String::new());
    let written = create_feed_item(&service, DOCKER_HOST_FEED, sparse).await;
    let id = written
        .as_ref()
        .and_then(|row| row.get("_id"))
        .and_then(|id| id.as_str())
        .ok_or("no feed item")?;
    let (color, host, text, event, project, user, more, recent): (
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
    ) = sqlx::query_as(
        r#"SELECT "displayColor", "dockerHostId"::text, "feedInfoInMarkdown", "dockerHostFeedEventType", "projectId"::text, "userId"::text, "moreInformationInMarkdown", "postedAt" > now() - interval '1 minute' FROM "DockerHostFeed" WHERE _id = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(color, BLUE_500);
    assert_eq!(host, HOST);
    assert_eq!(text, "Added **Ada** as an owner.");
    assert_eq!(event, "OwnerUserAdded");
    assert_eq!(project, PROJECT);
    assert_eq!(user, None);
    assert_eq!(more, None);
    assert!(recent);
    Ok(())
}

#[tokio::test]
async fn a_feed_item_keeps_what_its_writer_names() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let mut full = item("Removed **Ada** as an owner.");
    full.display_color = Some(RED_500.to_string());
    full.user_id = Some(ADA.to_string());
    full.more_information_in_markdown = Some("By the owner rule.".to_string());
    full.posted_at = Some("2026-01-02T03:04:05Z".to_string());
    let mut extra = Map::new();
    extra.insert("createdByUserId".to_string(), json!(BO));
    full.extra = extra;
    create_feed_item(&service, DOCKER_HOST_FEED, full)
        .await
        .ok_or("no feed item")?;
    let (color, user, more, posted, created_by): (String, String, String, bool, String) =
        sqlx::query_as(
            r#"SELECT "displayColor", "userId"::text, "moreInformationInMarkdown", "postedAt" = '2026-01-02T03:04:05Z'::timestamptz, "createdByUserId"::text FROM "DockerHostFeed""#,
        )
        .fetch_one(&pool)
        .await?;
    assert_eq!(color, RED_500);
    assert_eq!(user, ADA);
    assert_eq!(more, "By the owner rule.");
    assert!(posted);
    assert_eq!(created_by, BO);
    Ok(())
}

#[tokio::test]
async fn a_feed_item_node_would_refuse_or_fail_to_write_is_not_written() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let mut no_record = item("Added.");
    no_record.record_id = String::new();
    let mut no_text = item("");
    no_text.event_type = "OwnerUserAdded".to_string();
    let mut no_event = item("Added.");
    no_event.event_type = String::new();
    let mut no_project = item("Added.");
    no_project.project_id = String::new();
    let mut missing_host = item("Added.");
    missing_host.record_id = NOBODY.to_string();
    let refused = [
        (no_record, Some("A feed item needs its dockerHostId.")),
        (no_text, Some("A feed item needs its feedInfoInMarkdown.")),
        (
            no_event,
            Some("A feed item needs its dockerHostFeedEventType."),
        ),
        (no_project, Some("A feed item needs its projectId.")),
        (missing_host, None),
    ];
    for (lacking, refusal) in refused {
        let tried = try_create_feed_item(&service, DOCKER_HOST_FEED, lacking.clone()).await;
        match refusal {
            Some(refusal) => assert_eq!(tried, Err(DbError::BadData(refusal.to_string()))),
            None => assert!(tried.is_err()),
        }
        assert_eq!(
            create_feed_item(&service, DOCKER_HOST_FEED, lacking).await,
            None
        );
    }
    let no_table = FeedTable {
        table: "NoSuchFeed",
        ..DOCKER_HOST_FEED
    };
    assert_eq!(
        try_create_feed_item(&service, no_table, item("Added.")).await,
        Err(DbError::Database(
            "No table is named NoSuchFeed.".to_string()
        ))
    );
    assert_eq!(
        create_feed_item(&service, no_table, item("Added.")).await,
        None
    );
    assert_eq!(feed_items(&pool).await?, 0);
    let written = try_create_feed_item(&service, DOCKER_HOST_FEED, item("Added.")).await?;
    assert_eq!(written.get("feedInfoInMarkdown"), Some(&json!("Added.")));
    assert_eq!(feed_items(&pool).await?, 1);
    Ok(())
}

/// #19147: an item that the database did not take is written once it does, once and with the time
/// of the first try. One that was refused is not tried again.
#[tokio::test]
async fn an_item_the_database_did_not_take_is_written_later() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let mut refused = item("Refused.");
    refused.record_id = NOBODY.to_string();
    let written = create_feed_item(&service, DOCKER_HOST_FEED, refused).await;
    assert_eq!(written, None);
    // Another try would find its host.
    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1::uuid, 1, $2::uuid, 'web-2', 'web-2', 'web-2')"#,
    )
    .bind(NOBODY)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let outage = Outage::of_writes(&pool, &["DockerHostFeed"]).await?;
    let written = create_feed_item(&service, DOCKER_HOST_FEED, item("Added.")).await;
    assert_eq!(written, None);
    let said_once = || create_feed_item_once(&service, DOCKER_HOST_FEED, item("Said once."));
    said_once().await;
    let tried_by = Utc::now();
    outage.end(&pool).await?;
    for _ in 0..200 {
        if feed_items(&pool).await? > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    said_once().await;
    let found: Vec<(String, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "postedAt" FROM "DockerHostFeed"
           ORDER BY "feedInfoInMarkdown""#,
    )
    .fetch_all(&pool)
    .await?;
    let texts: Vec<&str> = found.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(texts, ["Added.", "Said once."]);
    let mut times = found.iter().map(|(_, at)| at);
    assert!(
        times.all(|at| *at < tried_by),
        "{found:?}, before {tried_by}"
    );
    Ok(())
}

#[tokio::test]
async fn a_record_is_linked_to_by_its_name_and_page() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let docker_hosts = RecordPage {
        table: "DockerHost",
        label: "Docker Host",
        route: "docker",
    };
    let dashboard = DashboardUrl::default();
    assert_eq!(
        docker_hosts
            .markdown_link(&service, &dashboard, PROJECT, HOST)
            .await?
            .as_str(),
        format!("[Docker Host web-1](http://localhost/dashboard/{PROJECT}/docker/{HOST})")
    );
    assert_eq!(
        docker_hosts
            .markdown_link(&service, &dashboard, PROJECT, NOBODY)
            .await?
            .as_str(),
        format!("[Docker Host ](http://localhost/dashboard/{PROJECT}/docker/{NOBODY})")
    );
    let named_by: &dyn RecordLink = &docker_hosts;
    assert_eq!(
        named_by
            .markdown_link(&service, &dashboard, PROJECT, HOST)
            .await?
            .as_str(),
        format!("[Docker Host web-1](http://localhost/dashboard/{PROJECT}/docker/{HOST})")
    );
    Ok(())
}

#[tokio::test]
async fn a_team_is_named_by_its_name() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    assert_eq!(team_name(&service, TEAM).await?, Some("SRE".to_string()));
    assert_eq!(team_name(&service, UNNAMED_TEAM).await?, None);
    assert_eq!(team_name(&service, NOBODY).await?, None);
    Ok(())
}

/// How the project's feed names `user` in Markdown.
async fn named(service: &PgService, user: &str) -> Result<String, DbError> {
    let dashboard = DashboardUrl::default();
    Ok(user_markdown(service, &dashboard, user, Some(PROJECT))
        .await?
        .into_string())
}

/// How the project's feed names `user` in text.
async fn text(service: &PgService, user: &str) -> Result<String, DbError> {
    user_text(service, user, Some(PROJECT)).await
}

#[tokio::test]
async fn a_person_is_named_as_node_s_feed_names_them() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let page = |user: &str| format!("http://localhost/dashboard/{PROJECT}/users/{user}");
    assert_eq!(
        named(&service, ADA).await?,
        format!("[Ada Lovelace]({})", page(ADA))
    );
    assert_eq!(
        named(&service, BO).await?,
        format!("[bo.smith]({})", page(BO))
    );
    assert_eq!(named(&service, CY).await?, format!("[User]({})", page(CY)));
    assert_eq!(named(&service, DEE).await?, "Dee");
    assert_eq!(named(&service, &DEE.to_uppercase()).await?, "Dee");
    // Not an id as Node reads one, so not somebody it looks for among those invited.
    let unhyphenated = DEE.replace('-', "");
    assert_eq!(
        named(&service, &unhyphenated).await?,
        format!("[dee]({})", page(&unhyphenated))
    );
    assert_eq!(named(&service, EVE).await?, FEED_INVITEE_UNNAMED);
    assert_eq!(named(&service, FAY).await?, format!("[Fay]({})", page(FAY)));
    assert_eq!(named(&service, NOBODY).await?, "");
    assert_eq!(named(&service, "").await?, "");
    let elsewhere = DashboardUrl::new(true, "oneuptime.example.com");
    assert_eq!(
        user_markdown(&service, &elsewhere, ADA, Some("not-a-project"))
            .await?
            .as_str(),
        format!(
            "[Ada Lovelace](https://oneuptime.example.com/dashboard/not-a-project/users/{ADA})"
        )
    );
    let dashboard = DashboardUrl::default();
    assert_eq!(
        user_markdown(&service, &dashboard, ADA, None).await.err(),
        Some(DbError::Database(NO_PROJECT_TO_LINK.to_string()))
    );
    Ok(())
}

#[tokio::test]
async fn a_person_is_named_in_text_as_node_s_feed_names_them() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    assert_eq!(text(&service, ADA).await?, "Ada Lovelace");
    assert_eq!(text(&service, BO).await?, "bo.smith");
    assert_eq!(text(&service, CY).await?, FEED_NOBODY_NAMED);
    assert_eq!(text(&service, DEE).await?, "Dee");
    assert_eq!(text(&service, EVE).await?, FEED_INVITEE_UNNAMED);
    assert_eq!(text(&service, NOBODY).await?, "");
    assert_eq!(text(&service, "").await?, "");
    assert_eq!(user_text(&service, DEE, None).await?, "dee");
    Ok(())
}

/// Several people read at once are named as each of them is alone.
#[tokio::test]
async fn people_read_together_are_named_as_each_of_them_is() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let people = [ADA, BO, CY, DEE, EVE, FAY, NOBODY];
    let ids = people
        .iter()
        .map(|id| id.parse())
        .collect::<Result<Vec<Uuid>, _>>()?;
    for project in [PROJECT, HOST] {
        let names = names_in_lines(&pool, project.parse()?, &ids).await?;
        for (person, id) in people.into_iter().zip(&ids) {
            let alone = user_text(&service, person, Some(project)).await?;
            let named = names.get(id).map(String::as_str);
            assert_eq!(named.unwrap_or_default(), alone, "{person} in {project}");
        }
        assert_eq!(names.len(), 6, "{names:?}");
    }
    assert!(names_in_lines(&pool, PROJECT.parse()?, &[])
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn somebody_whose_standing_cannot_be_read_is_somebody() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    sqlx::query(r#"DROP TABLE "TeamMember" CASCADE"#)
        .execute(&pool)
        .await?;
    assert_eq!(named(&service, ADA).await?, FEED_NOBODY_NAMED);
    assert_eq!(text(&service, ADA).await?, FEED_NOBODY_NAMED);
    Ok(())
}
