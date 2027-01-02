//! The owners of records that share a key, as releases before this one let them, hear of it once.

use super::*;
use crate::owed_notices::{register_notice, ProjectOwnersEmail};
use crate::testing::{run_owed_notices, seed_project};
use ou_notifications::test_mail::TestMail;
use ou_testkit::CapturedLog;

const SECRET: &str = "the server's secret";

const SERVER: &str = "https://oneuptime.example.com";

const WHAT_IT_IS: &str = "Earlier releases of OneUptime allowed that. What is sent with such a key goes to one of them only. Nobody's key was changed, but from now on OneUptime does not let a record take a key that another one has.";

/// The project `name`, which `owner` owns.
async fn project_of(
    pool: &sqlx::PgPool,
    name: &str,
    owner: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let (id, _) = seed_project(pool, &[owner]).await?;
    sqlx::query(r#"UPDATE "Project" SET "name" = $2 WHERE "_id" = $1"#)
        .bind(id)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(id)
}

/// A record of `table` made `days` ago, with `more` and its `key` as an older release kept it.
async fn record_with(
    pool: &sqlx::PgPool,
    project: Uuid,
    (table, column, key): (&str, &str, &str),
    (name, days): (&str, i64),
    more: Value,
) -> Result<String, sqlx::Error> {
    let project = project.to_string();
    let mut row = json!({
        "name": name,
        "createdAt": Utc::now() - ChronoDuration::days(days),
    });
    row[column] = json!(encrypt(key, SECRET));
    row[format!("{column}Hash")] = json!(legacy_hash_bare(key, SECRET));
    if table == "Monitor" {
        let status = json!({ "name": "Operational", "color": "#00ff00", "priority": 1 });
        row["currentMonitorStatusId"] =
            json!(seed_row(pool, &project, "MonitorStatus", status).await?);
        row["monitorType"] = json!("Incoming Request");
    }
    for (column, value) in more.as_object().into_iter().flatten() {
        row[column] = value.clone();
    }
    seed_row(pool, &project, table, row).await
}

/// What the owners of `project` are owed.
async fn owed(pool: &sqlx::PgPool, project: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "payload" #>> '{data,html}' FROM "ou_jobs"
           WHERE "payload" #>> '{data,projectId}' = $1 ORDER BY "id""#,
    )
    .bind(project.to_string())
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn owners_hear_once_of_the_keys_that_their_records_share() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = project_of(&pool, "Shop", "ada").await?;
    let store = project_of(&pool, "Store", "bob").await?;
    let quiet = project_of(&pool, "Quiet", "eve").await?;
    let env = EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", SECRET),
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]);
    let mail = TestMail::default();
    let deps = test_deps(&pool).with_env(env);
    let deps = deps.clone().with_mail_service(mail.service(deps.service));
    let mut registry = DomainExecutorRegistry::ported_only();
    register_notice::<ProjectOwnersEmail>(&mut registry, &deps);

    // One key in two monitors of a project, and one in a workflow of two projects each.
    let backup = Uuid::new_v4().to_string();
    let request = ("Monitor", "incomingRequestSecretKey", backup.as_str());
    let hook = ("Workflow", "webhookSecretKey", "deploy-hook");
    let archived = json!({ "isArchived": true });
    let weekly = record_with(&pool, shop, request, ("Weekly", 2), archived).await?;
    let nightly = record_with(&pool, shop, request, ("Nightly", 1), json!({})).await?;
    let deploy = record_with(&pool, shop, hook, ("Deploy", 2), json!({})).await?;
    let ship = record_with(&pool, store, hook, ("Ship", 1), json!({})).await?;
    // A monitor that no request comes to has the key for nothing. A key of its own is no matter.
    let website = json!({ "monitorType": "Website" });
    record_with(&pool, quiet, request, ("Website", 0), website).await?;
    let own = ("Workflow", "webhookSecretKey", "my-own-hook");
    record_with(&pool, quiet, own, ("Own", 0), json!({})).await?;

    let log = CapturedLog::default();
    {
        let _listening = log.listen();
        let in_time = JobDeadline::none();
        // Two servers at once, and a run after them.
        let run = || protect_presented_keys_at_rest(&deps, &in_time);
        let (one, other) = tokio::join!(run(), run());
        one?;
        other?;
        run().await?;
    }
    for (table, records, gets) in [
        ("Monitor", [&nightly, &weekly], (&nightly, shop)),
        ("Workflow", [&ship, &deploy], (&ship, store)),
    ] {
        let lines = log.lines();
        let told = lines.iter().find(|line| {
            line.contains("the same key") && line.contains(&format!("table=\"{table}\""))
        });
        let told = told.ok_or_else(|| format!("nothing on {table} in {lines:?}"))?;
        assert!(records.iter().all(|id| told.contains(*id)), "{told}");
        let (id, project) = gets;
        let gets = format!("gets_what_is_sent=\"{id} of project {project}\"");
        assert!(told.contains(&gets), "{told}");
    }

    let shops = format!(
        "Some monitors, workflows or telemetry ingestion keys in your project \"Shop\" have the same key as another one. {WHAT_IT_IS}

Incoming Request Secret Key:
- Monitor \"Nightly\" gets what is sent with this key: {SERVER}/dashboard/{shop}/monitors/{nightly}/settings
- Monitor \"Weekly\" (archived) gets nothing that is sent with this key: {SERVER}/dashboard/{shop}/monitors/{weekly}/settings
What to do: delete those that you do not use, or reset their key. If you use more than one of them, reset the key of each that gets nothing, and give its senders the new one.

Webhook Secret Key:
- Workflow \"Deploy\" gets nothing that is sent with this key: {SERVER}/dashboard/{shop}/workflows/{deploy}/builder
Another project has this key too, and gets what is sent with it: also what your senders send.
What to do: reset the key of each record named here, and give its senders the new one."
    );
    assert_eq!(owed(&pool, shop).await?, [shops]);
    let stores = format!(
        "Some monitors, workflows or telemetry ingestion keys in your project \"Store\" have the same key as another one. {WHAT_IT_IS}

Webhook Secret Key:
- Workflow \"Ship\" gets what is sent with this key: {SERVER}/dashboard/{store}/workflows/{ship}/builder
Another project has this key too. Whoever knows it from there can send to you as well.
What to do: reset the key of each record named here, and give its senders the new one."
    );
    assert_eq!(owed(&pool, store).await?, [stores]);
    assert!(owed(&pool, quiet).await?.is_empty());

    assert!(run_owed_notices(&registry, &pool).await?.is_empty());
    let mut taken = mail.taken();
    taken.sort();
    let email = |owner: &str, project: &str| {
        (
            format!("{owner}@example.com"),
            format!("Some keys in {project} are used by more than one record"),
        )
    };
    assert_eq!(taken, [email("ada", "Shop"), email("bob", "Store")]);

    // The job comes to them once more a day later, and then to one that a server of the release
    // before gave away in the meantime.
    let bell = Uuid::new_v4().to_string();
    let bell = ("Monitor", "incomingRequestSecretKey", bell.as_str());
    record_with(&pool, quiet, bell, ("Front door", 0), json!({})).await?;
    record_with(&pool, quiet, bell, ("Back door", 0), json!({})).await?;
    sqlx::query(r#"UPDATE "DataMigrations" SET "executedAt" = now() - interval '25 hours'"#)
        .execute(&pool)
        .await?;
    protect_presented_keys_at_rest(&deps, &JobDeadline::none()).await?;
    assert!(run_owed_notices(&registry, &pool).await?.is_empty());
    assert_eq!(mail.taken()[2..], [email("eve", "Quiet")]);
    Ok(())
}
