//! Who reads what a company's AI tools brought in (`ou_db_pg::ai_tool_services`), on a PostgreSQL
//! with the server's schema: as long as the project keeps it, whatever became of the connection's
//! row and of the service's (#18638).

use std::collections::BTreeMap;

use ou_db_pg::ai_tool_services::{
    keep_readers_of_deleted_connections, list_ai_tool_service, list_services_in_traces,
    next_unread_project, restricted_ai_services, services_not_listed,
};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the upgrade runs on a server that has connections already.
const MIGRATION: &str = include_str!("../../migrations/1809357770000-ListTheServicesOfAiTools.sql");

struct Acme {
    pool: PgPool,
    project: Uuid,
}

impl Acme {
    async fn new(pool: &PgPool) -> Result<Self, sqlx::Error> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(project)
        .bind(format!("acme-{project}"))
        .execute(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            project,
        })
    }

    async fn service(&self, name: &str, description: &str) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "Service" ("version", "projectId", "name", "slug", "description")
               VALUES (1, $1, $2, $2, $3) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(name)
        .bind(description)
        .fetch_one(&self.pool)
        .await
    }

    /// A connection of `provider` that `readers` read, and the service it brings things in under.
    async fn connection(&self, provider: &str, readers: &str) -> Result<(Uuid, Uuid), sqlx::Error> {
        let name = format!("{provider} for {readers} {}", Uuid::new_v4().simple());
        let service = self.service(&name, &described(&name)).await?;
        let connection = sqlx::query_scalar(
            r#"INSERT INTO "LlmObservabilityConnection"
                   ("version", "projectId", "name", "provider", "secrets", "serviceId", "conversationReaders")
               VALUES (1, $1, $2, $3, '', $4, $5) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(name)
        .bind(provider)
        .bind(service)
        .bind(readers)
        .fetch_one(&self.pool)
        .await?;
        Ok((connection, service))
    }

    /// Runs `sql` for the row `id`.
    async fn run(&self, sql: &'static str, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(sql)
            .bind(id)
            .execute(&self.pool)
            .await
            .map(|_| ())
    }

    /// Deletes the connection's row, as the daily clean-up does once it was removed long enough ago.
    async fn clean_up(&self, connection: Uuid) -> Result<(), sqlx::Error> {
        keep_readers_of_deleted_connections(&self.pool, &[connection], true).await?;
        let delete = r#"DELETE FROM "LlmObservabilityConnection" WHERE "_id" = $1"#;
        self.run(delete, connection).await
    }

    async fn private(&self) -> Result<Vec<Uuid>, sqlx::Error> {
        restricted_ai_services(&self.pool, self.project).await
    }
}

/// The description a connection's service is made with.
fn described(name: &str) -> String {
    format!("What the AI connection \"{name}\" brings in.")
}

fn sorted<const N: usize>(mut services: [Uuid; N]) -> [Uuid; N] {
    services.sort();
    services
}

const REMOVE: &str =
    r#"UPDATE "LlmObservabilityConnection" SET "deletedAt" = now() WHERE "_id" = $1"#;
const DELETE_SERVICE: &str = r#"DELETE FROM "Service" WHERE "_id" = $1"#;

#[tokio::test]
async fn an_upgrade_lists_the_services_of_company_tools() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool).await?;
    let (live, of_live) = acme.connection("claude-enterprise", "admins").await?;
    let (removed, of_removed) = acme.connection("microsoft-365-copilot", "admins").await?;
    let (open, of_open) = acme.connection("claude-enterprise", "everyone").await?;
    let (_, of_account) = acme.connection("openai", "admins").await?;
    for connection in [removed, open] {
        acme.run(REMOVE, connection).await?;
    }
    // Two services whose connections' rows are gone, one of them deleted too, and an app's own.
    let left = acme.service("Claude", &described("Claude")).await?;
    let deleted = acme.service("Copilot", &described("Copilot")).await?;
    acme.run(
        r#"UPDATE "Service" SET "deletedAt" = now() WHERE "_id" = $1"#,
        deleted,
    )
    .await?;
    let shop = acme
        .service("shop", "The AI connection of the shop")
        .await?;

    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION).execute(&pool).await?;
        let listed: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "service_id", "connection_id" FROM "ou_ai_tool_services" WHERE "project_id" = $1"#,
        )
        .bind(acme.project)
        .fetch_all(&pool)
        .await?;
        let expected = BTreeMap::from([
            (of_live, Some(live)),
            (of_removed, Some(removed)),
            (of_open, Some(open)),
            (left, None),
            (deleted, None),
        ]);
        assert_eq!(listed.len(), expected.len());
        assert_eq!(BTreeMap::from_iter(listed), expected);
    }
    let private = acme.private().await?;
    assert_eq!(private, sorted([of_live, of_removed, left, deleted]));
    assert!(!private.contains(&of_account) && !private.contains(&shop));
    assert!(Acme::new(&pool).await?.private().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_traces_of_each_project_are_looked_through_until_they_were_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    assert_eq!(next_unread_project(&pool).await?, None);
    let (acme, other) = (Acme::new(&pool).await?, Acme::new(&pool).await?);
    let (_, listed) = acme.connection("claude-enterprise", "admins").await?;
    let (open, _) = acme.connection("claude-enterprise", "everyone").await?;
    let (of_other, _) = other.connection("claude-enterprise", "everyone").await?;
    sqlx::raw_sql(MIGRATION).execute(&pool).await?;

    // Each is tried once, and again after ten minutes, the one that waits longest first.
    let first = next_unread_project(&pool).await?.ok_or("no project")?;
    let second = next_unread_project(&pool).await?.ok_or("one project")?;
    assert_eq!(
        sorted([first, second]),
        sorted([acme.project, other.project])
    );
    assert_eq!(next_unread_project(&pool).await?, None);
    let wait = r#"UPDATE "ou_ai_tool_unread_projects" SET "tried_at" = "tried_at" - interval '10 minutes'
                  WHERE "project_id" = $1"#;
    acme.run(wait, second).await?;
    assert_eq!(next_unread_project(&pool).await?, Some(second));
    for project in [first, second] {
        acme.run(wait, project).await?;
    }
    assert_eq!(next_unread_project(&pool).await?, Some(first));

    // Four services that no row tells of. The connection that brought the second one in is there
    // still, the third one names a connection of another project, and the last one names none.
    let [gone, former, foreign, unnamed] = [1, 2, 3, 4].map(|_| Uuid::new_v4());
    let in_traces = [listed, gone, former, foreign, unnamed];
    let mut unlisted = services_not_listed(&pool, acme.project, &in_traces).await?;
    unlisted.sort();
    assert_eq!(unlisted, sorted([gone, former, foreign, unnamed]));
    let found = [
        (gone, Some(Uuid::new_v4())),
        (former, Some(open)),
        (foreign, Some(of_other)),
        (unnamed, None),
        (listed, Some(open)),
    ];
    for newly_listed in [4, 0] {
        let count = list_services_in_traces(&pool, acme.project, &found).await?;
        assert_eq!(count, newly_listed);
    }
    let private = sorted([listed, gone, foreign, unnamed]);
    assert_eq!(acme.private().await?, private);
    assert_eq!(list_services_in_traces(&pool, other.project, &[]).await?, 0);
    for project in [first, second] {
        acme.run(wait, project).await?;
    }
    assert_eq!(next_unread_project(&pool).await?, None);
    Ok(())
}

#[tokio::test]
async fn who_reads_a_company_tool_s_conversations_outlives_its_rows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool).await?;
    let (claude, of_claude) = acme.connection("claude-enterprise", "admins").await?;
    let (open, of_open) = acme.connection("microsoft-365-copilot", "everyone").await?;
    for (connection, service) in [(claude, of_claude), (open, of_open), (claude, of_claude)] {
        list_ai_tool_service(&pool, acme.project, connection, service).await?;
    }
    assert_eq!(acme.private().await?, [of_claude]);

    // The connection says who reads them for as long as it is there.
    acme.run(
        r#"UPDATE "LlmObservabilityConnection" SET "conversationReaders" = 'everyone' WHERE "_id" = $1"#,
        claude,
    )
    .await?;
    assert!(acme.private().await?.is_empty());
    acme.run(
        r#"UPDATE "LlmObservabilityConnection" SET "conversationReaders" = 'admins' WHERE "_id" = $1"#,
        claude,
    )
    .await?;

    // Its service is deleted, and it brings the next conversations in under another.
    acme.run(DELETE_SERVICE, of_claude).await?;
    assert_eq!(acme.private().await?, [of_claude]);
    let next = acme.service("Claude 2", &described("Claude")).await?;
    sqlx::query(r#"UPDATE "LlmObservabilityConnection" SET "serviceId" = $2 WHERE "_id" = $1"#)
        .bind(claude)
        .bind(next)
        .execute(&pool)
        .await?;
    list_ai_tool_service(&pool, acme.project, claude, next).await?;
    assert_eq!(acme.private().await?, sorted([of_claude, next]));

    // The connections are removed, and their rows are cleaned up.
    for connection in [claude, open] {
        keep_readers_of_deleted_connections(&pool, &[connection], false).await?;
        acme.run(REMOVE, connection).await?;
    }
    assert_eq!(acme.private().await?, sorted([of_claude, next]));
    for connection in [claude, open] {
        acme.clean_up(connection).await?;
    }
    assert_eq!(acme.private().await?, sorted([of_claude, next]));
    Ok(())
}

#[tokio::test]
async fn a_service_that_was_never_listed_is_when_its_connection_is_deleted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool).await?;
    // As another release's server leaves them.
    let (claude, of_claude) = acme.connection("claude-enterprise", "admins").await?;
    let (copilot, of_copilot) = acme.connection("microsoft-365-copilot", "admins").await?;
    let (open, of_open) = acme.connection("claude-enterprise", "everyone").await?;
    let (account, _) = acme.connection("anthropic", "admins").await?;
    let private = sorted([of_claude, of_copilot]);
    assert_eq!(acme.private().await?, private);

    // The service of one is cleaned up before the connection it was deleted with.
    let both = [claude, account];
    keep_readers_of_deleted_connections(&pool, &both, false).await?;
    acme.run(DELETE_SERVICE, of_claude).await?;
    for connection in [claude, copilot, open, account] {
        acme.clean_up(connection).await?;
    }
    assert_eq!(acme.private().await?, private);
    // What the traces name afterwards changes nothing of what everyone reads.
    let found = [(of_open, Some(open))];
    list_services_in_traces(&pool, acme.project, &found).await?;
    assert_eq!(acme.private().await?, private);

    // Its lines go with the project alone.
    let lines = || {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "ou_ai_tool_services" WHERE "project_id" = $1"#,
        )
        .bind(acme.project)
        .fetch_one(&pool)
    };
    assert_eq!(lines().await?, 3);
    acme.run(r#"DELETE FROM "Project" WHERE "_id" = $1"#, acme.project)
        .await?;
    assert_eq!(lines().await?, 0);
    Ok(())
}
