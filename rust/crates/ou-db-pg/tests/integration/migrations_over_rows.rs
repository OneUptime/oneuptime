//! Every migration of this release runs on a database that holds rows (#13041). One that fails on
//! what a row holds, or on what it lacks, would else be found by the operator whose update stops.
//!
//! When a migration runs, each table has three rows: one with a value in every column, the same
//! again under another id, and one with only what the table asks for. That goes for the tables
//! and columns of the migrations before it too, which an operator may have used for months.

use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{run_schema_migrations, rust_schema_migrations, SqlMigration};
use ou_schema_ir::find_pg_table;
use ou_testkit::quote_pg_ident;
use ou_wire::SERDE_JSON_KEY;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A table with its columns: the name and type of each, and whether a row has to give it a value.
type Table = (String, sqlx::types::Json<Vec<(String, String, bool)>>);

/// The tables that the transaction `$1` or a later one made, or gave another column.
const CHANGED_TABLES: &str = r#"
    SELECT t.relname::text, json_agg(json_build_array(
             c.attname, c.atttypid::regtype, c.attnotnull AND NOT c.atthasdef) ORDER BY c.attnum)
    FROM pg_class t JOIN pg_attribute c ON c.attrelid = t.oid
    WHERE t.relkind = 'r' AND t.relnamespace = 'public'::regnamespace
      -- What the runner keeps for itself.
      AND t.relname NOT IN ('migrations', 'ou_schema_migrations')
      AND t.oid IN (SELECT attrelid FROM pg_attribute WHERE xmin::text::bigint >= $1)
      AND c.attnum > 0 AND NOT c.attisdropped AND c.attidentity = '' AND c.attgenerated = ''
    GROUP BY t.relname
    ORDER BY t.relname"#;

/// A value for a column that the schema does not describe.
fn value_of(kind: &str, id: Uuid) -> Value {
    match kind {
        "uuid" => json!(id),
        "boolean" => json!(true),
        "bytea" => json!("\\x68656c6c6f"),
        "smallint" | "integer" | "bigint" | "numeric" | "double precision" => json!(7),
        "json" | "jsonb" => json!({ "key": "value" }),
        "date" | "timestamp with time zone" => json!("2026-12-17T10:11:12.345Z"),
        _ => match kind.strip_suffix("[]") {
            Some(kind) => json!([value_of(kind, id)]),
            None => json!(id.to_string()[..6]),
        },
    }
}

/// The rows that `table` gets the `round`th time.
fn rows_of((table, columns): &Table, round: u128) -> Vec<Map<String, Value>> {
    // Texts are the first letters of the id.
    let id = |row: u128| Uuid::from_u128((round * 3 + row) << 104);
    let row_with = |id: Uuid, is_held: fn(bool) -> bool| -> Map<String, Value> {
        let described = find_pg_table(table)
            .map(|table| any_record(table, id, id, |_| true))
            .unwrap_or_default();
        let columns = columns.iter().filter(|(name, _, is_asked_for)| {
            name == "_id" || name != "deletedAt" && is_held(*is_asked_for)
        });
        let value = |(name, kind, _): &(String, String, bool)| {
            let value = described.get(name).cloned();
            (name.clone(), value.unwrap_or_else(|| value_of(kind, id)))
        };
        columns.map(value).collect()
    };
    let full = row_with(id(1), |_| true);
    let mut twin = full.clone();
    if let Some(of_twin) = twin.get_mut("_id") {
        *of_twin = json!(id(2));
    }
    vec![full, twin, row_with(id(3), |is_asked_for| is_asked_for)]
}

/// Gives rows to the tables that `since` or a later transaction made or gave another column, and
/// says how many those are. A row that the table has already, by one of its unique indexes, is
/// left out.
async fn fill(pool: &PgPool, since: i64, round: u128) -> TestResult<usize> {
    let tables: Vec<Table> = sqlx::query_as(CHANGED_TABLES)
        .bind(since)
        .fetch_all(pool)
        .await?;
    // A row names records of tables that come after its own.
    let mut sql = "BEGIN; SET LOCAL session_replication_role = replica;\n".to_string();
    for table in &tables {
        let name = quote_pg_ident(&table.0);
        for row in rows_of(table, round) {
            let columns: Vec<String> = row.keys().map(|column| quote_pg_ident(column)).collect();
            let (columns, row) = (columns.join(", "), Value::Object(row).to_string());
            sql.push_str(&format!(
                "INSERT INTO {name} ({columns}) SELECT {columns} \
                 FROM jsonb_populate_record(NULL::{name}, '{}') ON CONFLICT DO NOTHING;\n",
                row.replace('\'', "''")
            ));
        }
    }
    sql.push_str("COMMIT");
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(pool).await?;
    Ok(tables.len())
}

/// Runs `migrations` one after the other. Before each, the tables that were made or changed since
/// the transaction `since` get rows. Says how many tables that were.
async fn run_over_rows(
    pool: &PgPool,
    migrations: &[SqlMigration],
    mut since: i64,
) -> TestResult<usize> {
    let mut filled = 0;
    for (round, migration) in (0..).zip(migrations) {
        filled += fill(pool, since, round).await?;
        since = this_transaction(pool).await?;
        run_schema_migrations(pool, std::slice::from_ref(migration)).await?;
    }
    filled += fill(pool, since, migrations.len() as u128).await?;
    Ok(filled)
}

async fn this_transaction(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_current_xact_id()::text::bigint")
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn every_migration_runs_on_a_database_with_rows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_baseline_pool().await?);
    // An earlier release of this server made them as it started.
    sqlx::raw_sql(AssertSqlSafe(ou_jobs::schema_sql()))
        .execute(&pool)
        .await?;
    let migrations = rust_schema_migrations();
    let stops = |error| {
        format!(
            "{error}\nThe update of an operator who has such a row would stop here. Give the row \
             what it lacks first, or leave out the rows that the statement cannot take."
        )
    };
    let filled = run_over_rows(&pool, &migrations, 0).await.map_err(stops)?;
    assert!(filled > 1_200, "only {filled} tables got rows");

    // A run that was cut short, or a database that has the change from the Node release.
    sqlx::query("DELETE FROM public.ou_schema_migrations")
        .execute(&pool)
        .await?;
    let again = run_schema_migrations(&pool, &migrations).await;
    let again = again.map_err(|error| format!("a second time: {error}"))?;
    assert_eq!(again.applied.len(), migrations.len());
    Ok(())
}

#[tokio::test]
async fn a_migration_that_a_row_does_not_fit_is_named() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_baseline_pool().await?);
    let made = r#"DROP TABLE IF EXISTS public."Note"; CREATE TABLE public."Note" (
        "_id" uuid PRIMARY KEY, "title" text NOT NULL, "about" text, "steps" jsonb)"#;
    let fits = "";
    let cases = [
        (
            r#"ALTER TABLE public."Note" ADD COLUMN "order" integer"#,
            fits,
        ),
        (
            r#"ALTER TABLE public."Note" ADD COLUMN "order" integer NOT NULL DEFAULT 1"#,
            fits,
        ),
        (
            r#"ALTER TABLE public."Note" ADD COLUMN "order" integer NOT NULL"#,
            r#"column "order" of relation "Note" contains null values"#,
        ),
        (
            r#"ALTER TABLE public."Note" ADD CONSTRAINT "said" CHECK ("about" <> '') NOT VALID;
               ALTER TABLE public."Note" VALIDATE CONSTRAINT "said""#,
            fits,
        ),
        (
            r#"ALTER TABLE public."Note" ADD CONSTRAINT "said" CHECK ("about" IS NOT NULL) NOT VALID;
               ALTER TABLE public."Note" VALIDATE CONSTRAINT "said""#,
            r#"check constraint "said" of relation "Note" is violated by some row"#,
        ),
        (
            r#"CREATE UNIQUE INDEX CONCURRENTLY "one" ON public."Note" ("_id", "title")"#,
            fits,
        ),
        (
            r#"CREATE UNIQUE INDEX CONCURRENTLY "one" ON public."Note" ("title")"#,
            r#"could not create unique index "one""#,
        ),
        (
            r#"ALTER TABLE public."Note" ALTER COLUMN "about" TYPE uuid USING "about"::uuid"#,
            "invalid input syntax for type uuid",
        ),
        (
            r#"UPDATE public."Note" SET "about" = jsonb_array_length("steps")::text"#,
            "cannot get array length of a non-array",
        ),
    ];
    for (n, (sql, why)) in (1_i64..).zip(cases) {
        let migration = |timestamp: i64, name: &str, sql: &str| SqlMigration {
            timestamp,
            name: format!("{name}{n}"),
            sql: sql.to_string(),
            non_transactional: sql.contains("CONCURRENTLY"),
        };
        let migrations = [migration(1, "Make", made), migration(2, "Change", sql)];
        // The tables of the baseline need no rows here.
        let since = this_transaction(&pool).await?;
        let said = match run_over_rows(&pool, &migrations, since).await {
            Ok(_) => String::new(),
            Err(error) => error.to_string(),
        };
        assert_eq!(said.is_empty(), why.is_empty(), "{sql}: {said}");
        if !why.is_empty() {
            assert!(said.contains(&format!("'Change{n}' failed")), "{said}");
            assert!(said.contains(why), "{said}");
        }
    }
    Ok(())
}

/// The `EmptyVerifiedAuthenticatorSetupUrls` migration clears `twoFactorOtpUrl` on rows that
/// were already verified while leaving unverified rows' setup URIs untouched.
#[tokio::test]
async fn empty_verified_authenticator_setup_urls_migration_clears_only_verified_rows() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let user_id = Uuid::new_v4();
    let verified_id = Uuid::new_v4();
    let unverified_id = Uuid::new_v4();
    let pending_url =
        "otpauth://totp/OneUptime:pending%40example.com?secret=JBSWY3DPEHPK3PXQ&issuer=OneUptime";
    sqlx::query(
        r#"INSERT INTO public."User" ("_id", "version", "email", "slug")
           VALUES ($1, 1, 'migr@example.com', 'migr-user')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public."UserTotpAuth"
             ("_id", "version", "userId", "name", "twoFactorSecret", "twoFactorOtpUrl", "isVerified")
           VALUES
             ($1, 1, $3, 'Verified App', 'JBSWY3DPEHPK3PXP', 'otpauth://totp/OneUptime:migr?secret=JBSWY3DPEHPK3PXP', true),
             ($2, 1, $3, 'Pending App', 'JBSWY3DPEHPK3PXQ', $4, false)"#,
    )
    .bind(verified_id)
    .bind(unverified_id)
    .bind(user_id)
    .bind(pending_url)
    .execute(&pool)
    .await?;

    let migration = rust_schema_migrations()
        .into_iter()
        .find(|m| m.name == "EmptyVerifiedAuthenticatorSetupUrls")
        .ok_or("EmptyVerifiedAuthenticatorSetupUrls migration missing")?;
    sqlx::raw_sql(AssertSqlSafe(migration.sql))
        .execute(&pool)
        .await?;

    let verified_url: String = sqlx::query_scalar(
        r#"SELECT "twoFactorOtpUrl" FROM public."UserTotpAuth" WHERE "_id" = $1"#,
    )
    .bind(verified_id)
    .fetch_one(&pool)
    .await?;
    let still_pending_url: String = sqlx::query_scalar(
        r#"SELECT "twoFactorOtpUrl" FROM public."UserTotpAuth" WHERE "_id" = $1"#,
    )
    .bind(unverified_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(verified_url, "");
    assert_eq!(still_pending_url, pending_url);
    Ok(())
}

/// What serves every project belongs to none. A row that is marked as such and has a project is
/// that project's own: it loses the mark and stays with its project, whose monitors, devices and
/// sites keep it, while those of another project lose it.
#[tokio::test]
async fn what_has_a_project_is_no_longer_marked_as_global() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::raw_sql(
        r#"INSERT INTO public."Project" ("_id", "version", "name", "slug")
           SELECT md5(name)::uuid, 1, name, name FROM unnest(ARRAY['bank', 'shop']) AS name;

           INSERT INTO public."Probe" ("_id", "version", "projectId", "isGlobalProbe", "name", "slug",
                                       "key", "probeVersion")
           SELECT md5(name)::uuid, 1, md5(project)::uuid, is_marked, name, name, name, '1.0.0'
           FROM (VALUES ('global', NULL, true), ('marked', 'shop', true), ('own', 'shop', false))
             AS probe (name, project, is_marked);
           INSERT INTO public."Runner" ("version", "projectId", "isGlobalRunner", "name", "slug", "key")
           SELECT 1, "projectId", "isGlobalProbe", "name", "slug", "key" FROM public."Probe";
           INSERT INTO public."AIAgent" ("version", "projectId", "isGlobalAIAgent", "name", "slug", "key",
                                         "aiAgentVersion")
           SELECT 1, "projectId", "isGlobalProbe", "name", "slug", "key", '1.0.0' FROM public."Probe";
           INSERT INTO public."LlmProvider" ("version", "projectId", "isGlobalLlm", "name", "slug",
                                             "llmType")
           SELECT 1, "projectId", "isGlobalProbe", "name", "slug", 'OpenAI' FROM public."Probe";

           INSERT INTO public."MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                                               "priority")
           SELECT "_id", 1, "_id", 'Up', "slug", '#00ff00', 1 FROM public."Project";
           INSERT INTO public."Monitor" ("_id", "version", "projectId", "currentMonitorStatusId", "name",
                                         "slug", "monitorType")
           SELECT "_id", 1, "_id", "_id", 'Website', "slug", 'Website' FROM public."Project";

           -- Each project uses the probes that it could choose while the mark was all that counted.
           CREATE TEMPORARY VIEW chosen AS
           SELECT project."_id" AS project, probe."_id" AS probe,
                  project."name" || '-' || probe."name" AS name
           FROM public."Project" project JOIN public."Probe" probe
             ON probe."isGlobalProbe" OR probe."projectId" = project."_id";
           INSERT INTO public."MonitorProbe" ("version", "projectId", "monitorId", "probeId")
           SELECT 1, project, project, probe FROM chosen;
           INSERT INTO public."NetworkDevice" ("version", "projectId", "probeId", "name", "slug", "hostname")
           SELECT 1, project, probe, name, name, name FROM chosen;
           INSERT INTO public."NetworkSite" ("version", "projectId", "probeId", "name", "slug")
           SELECT 1, project, probe, name, name FROM chosen;
           DROP VIEW chosen;"#,
    )
    .execute(&pool)
    .await?;

    let migration = rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "GlobalRecordsHaveNoProject")
        .ok_or("no such migration")?;
    sqlx::raw_sql(AssertSqlSafe(migration.sql))
        .execute(&pool)
        .await?;

    let names = |sql: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(AssertSqlSafe(sql))
                .fetch_all(&pool)
                .await
        }
    };
    for (table, mark) in [
        ("Probe", "isGlobalProbe"),
        ("Runner", "isGlobalRunner"),
        ("AIAgent", "isGlobalAIAgent"),
        ("LlmProvider", "isGlobalLlm"),
    ] {
        let global = format!(r#"SELECT "name" FROM public."{table}" WHERE "{mark}""#);
        assert_eq!(names(global).await?, ["global"], "{table}");
        let of_the_shop = format!(
            r#"SELECT "name" FROM public."{table}" WHERE "projectId" = md5('shop')::uuid ORDER BY 1"#
        );
        assert_eq!(names(of_the_shop).await?, ["marked", "own"], "{table}");
    }
    let of_the_shop = ["shop: global", "shop: marked", "shop: own"];
    for (table, of_the_bank) in [
        ("MonitorProbe", vec!["bank: global"]),
        ("NetworkDevice", vec!["bank: global", "bank: none"]),
        ("NetworkSite", vec!["bank: global", "bank: none"]),
    ] {
        let used = format!(
            r#"SELECT project."name" || ': ' || coalesce(probe."name", 'none')
               FROM public."{table}" used
               JOIN public."Project" project ON project."_id" = used."projectId"
               LEFT JOIN public."Probe" probe ON probe."_id" = used."probeId"
               ORDER BY 1"#
        );
        let expected = [of_the_bank, of_the_shop.to_vec()].concat();
        assert_eq!(names(used).await?, expected, "{table}");
    }
    Ok(())
}

/// Everyone who was subscribed before the report was one more thing to choose goes on getting it,
/// whatever they picked and whoever added them, as does everyone the release before this one adds
/// while the two run side by side: it names neither column (#12474). Run again, the migration
/// changes nothing that was chosen since.
#[tokio::test]
async fn everyone_subscribed_before_goes_on_getting_the_reports() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, page) = (Uuid::from_u128(1), Uuid::from_u128(2));
    // The database as the release before left it, but for its rows.
    sqlx::raw_sql(
        r#"ALTER TABLE public."StatusPage" DROP COLUMN "sendReportsToNewSubscribers";
           ALTER TABLE public."StatusPageSubscriber" DROP COLUMN "isSubscribedToReports";"#,
    )
    .execute(&pool)
    .await?;
    // A subscriber as that release writes one: its columns, and none of this one's.
    let subscribe = |id: u128, picks: Value, by_team: bool| {
        sqlx::query(
            r#"INSERT INTO public."StatusPageSubscriber" (
                   "_id", "version", "projectId", "statusPageId", "subscriberEmail",
                   "isSubscribedToAllEventTypes", "statusPageEventTypes", "isAddedByTeam"
               ) VALUES ($1, 1, $2, $3, $1::text || '@example.com', $4::jsonb = 'null', $4, $5)"#,
        )
        .bind(Uuid::from_u128(id))
        .bind(project)
        .bind(page)
        .bind(picks)
        .bind(by_team)
        .execute(&pool)
    };
    sqlx::query(
        r#"INSERT INTO public."Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Shop', 'shop')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public."StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Status', 'status')"#,
    )
    .bind(page)
    .bind(project)
    .execute(&pool)
    .await?;
    subscribe(10, Value::Null, false).await?;
    subscribe(11, json!(["Incident"]), false).await?;
    subscribe(12, json!([]), true).await?;

    let migration = rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "LetSubscribersChooseReports")
        .ok_or("no such migration")?;
    let run = || sqlx::raw_sql(AssertSqlSafe(migration.sql.clone())).execute(&pool);
    run().await?;
    // One the release before adds after the migration ran.
    subscribe(13, json!(["Announcement"]), false).await?;

    let gets_them = || {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT "isSubscribedToReports" FROM public."StatusPageSubscriber" ORDER BY "_id""#,
        )
        .fetch_all(&pool)
    };
    assert_eq!(gets_them().await?, [true; 4]);
    let new_ones: bool =
        sqlx::query_scalar(r#"SELECT "sendReportsToNewSubscribers" FROM public."StatusPage""#)
            .fetch_one(&pool)
            .await?;
    assert!(new_ones);

    // Someone stopped them; the migration runs again.
    sqlx::query(
        r#"UPDATE public."StatusPageSubscriber" SET "isSubscribedToReports" = false
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::from_u128(11))
    .execute(&pool)
    .await?;
    run().await?;
    assert_eq!(gets_them().await?, [true, false, true, true]);
    Ok(())
}

/// JSON with the key that serde_json keeps for itself is read again after an update, wherever in it
/// the key stands. A text that says the same stays as it is, and so does every other row.
#[tokio::test]
async fn json_with_the_key_that_serde_json_keeps_is_read_after_an_update() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let said = format!(r#""{SERDE_JSON_KEY}": 1"#);
    let graph = |key: &str| {
        let beside = json!({ key: 2, "a name that is longer than the key, which is": "first" });
        json!({ "nodes": [{ key: "{}" }, beside], "note": said })
    };
    let (with_it, without) = (Uuid::from_u128(2), Uuid::from_u128(3));
    sqlx::raw_sql(
        r#"INSERT INTO public."Project" ("_id", "version", "name", "slug")
           VALUES (lpad('1', 32, '0')::uuid, 1, 'Shop', 'shop')"#,
    )
    .execute(&pool)
    .await?;
    for (id, graph) in [(with_it, graph(SERDE_JSON_KEY)), (without, graph("key"))] {
        sqlx::query(
            r#"INSERT INTO public."Workflow" ("_id", "version", "projectId", "name", "slug", "graph")
               VALUES ($1, 1, lpad('1', 32, '0')::uuid, 'Tills', $1::text, $2)"#,
        )
        .bind(id)
        .bind(graph)
        .execute(&pool)
        .await?;
    }
    // The graph, and the change of the row that wrote it last.
    let kept = |id: Uuid| {
        let sql = r#"SELECT "graph", xmin::text FROM public."Workflow" WHERE "_id" = $1"#;
        sqlx::query_as::<_, (Value, String)>(sql)
            .bind(id)
            .fetch_one(&pool)
    };
    assert!(kept(with_it).await.is_err());
    let before = kept(without).await?;

    let migration = rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "RenameReservedJsonKey")
        .ok_or("no such migration")?;
    sqlx::raw_sql(AssertSqlSafe(migration.sql))
        .execute(&pool)
        .await?;
    let renamed = SERDE_JSON_KEY.trim_start_matches('$');
    assert_eq!(kept(with_it).await?.0, graph(renamed));
    assert_eq!(kept(without).await?, before);
    Ok(())
}

/// What is measured stays measured around the clock until somebody sets service hours, and a holiday
/// calendar that is deleted takes only itself from them (#1599). Run again, the migration changes
/// nothing that was set since.
#[tokio::test]
async fn service_hours_start_empty_and_outlive_their_holiday_calendar() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // The database as the release before left it.
    for table in ["ServiceLevelObjective", "StatusPage"] {
        sqlx::raw_sql(AssertSqlSafe(format!(
            r#"ALTER TABLE public."{table}" DROP COLUMN "serviceHours",
                 DROP COLUMN "serviceHoursTimezone", DROP COLUMN "serviceHoursHolidayCalendarId""#
        )))
        .execute(&pool)
        .await?;
    }
    sqlx::raw_sql(
        r#"INSERT INTO public."Project" ("_id", "version", "name", "slug")
           VALUES (lpad('1', 32, '0')::uuid, 1, 'Shop', 'shop');
           INSERT INTO public."HolidayCalendar" ("_id", "version", "projectId", "name")
           VALUES (lpad('2', 32, '0')::uuid, 1, lpad('1', 32, '0')::uuid, 'Holidays');
           INSERT INTO public."ServiceLevelObjective" ("version", "projectId", "name", "slug", "targetPercentage")
           VALUES (1, lpad('1', 32, '0')::uuid, 'Tills', 'tills', 99.9);
           INSERT INTO public."StatusPage" ("version", "projectId", "name", "slug")
           VALUES (1, lpad('1', 32, '0')::uuid, 'Status', 'status');"#,
    )
    .execute(&pool)
    .await?;

    let migration = rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "KeepServiceHours")
        .ok_or("no such migration")?;
    let run = || sqlx::raw_sql(AssertSqlSafe(migration.sql.clone())).execute(&pool);
    let kept = || {
        sqlx::query_as::<_, (Option<Value>, Option<String>, Option<Uuid>)>(
            r#"SELECT "serviceHours", "serviceHoursTimezone", "serviceHoursHolidayCalendarId"
               FROM public."ServiceLevelObjective"
               UNION ALL
               SELECT "serviceHours", "serviceHoursTimezone", "serviceHoursHolidayCalendarId"
               FROM public."StatusPage""#,
        )
        .fetch_all(&pool)
    };
    run().await?;
    assert_eq!(kept().await?, [(None, None, None), (None, None, None)]);

    let (hours, zone) = (json!({ "restrictionType": "Daily" }), "Europe/London");
    for table in ["ServiceLevelObjective", "StatusPage"] {
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE public."{table}" SET "serviceHours" = $1, "serviceHoursTimezone" = $2,
                 "serviceHoursHolidayCalendarId" = $3"#
        )))
        .bind(&hours)
        .bind(zone)
        .bind(Uuid::from_u128(2))
        .execute(&pool)
        .await?;
    }
    run().await?;
    let set = (
        Some(hours),
        Some(zone.to_string()),
        Some(Uuid::from_u128(2)),
    );
    assert_eq!(kept().await?, [set.clone(), set.clone()]);

    sqlx::query(r#"DELETE FROM public."HolidayCalendar""#)
        .execute(&pool)
        .await?;
    let without_calendar = (set.0, set.1, None);
    assert_eq!(kept().await?, [without_calendar.clone(), without_calendar]);
    Ok(())
}

/// A monitor kept the cookies of the last request to its address, in the copy its project reads and
/// in the one that the heartbeat check judges again. They go, and nothing else of a request does.
#[tokio::test]
async fn no_monitor_keeps_the_cookies_of_a_request_it_received_before() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let request = |headers: Value| {
        json!({ "requestHeaders": headers, "requestBody": { "cookie": "a recipe" },
            "incomingRequestReceivedAt": "2026-12-30T10:00:00.000Z" })
    };
    let (with_cookies, without) = (
        request(json!({ "cookie": "user-token=a; theme=dark", "host": "shop.example.com" })),
        request(json!({ "host": "shop.example.com" })),
    );
    let of_old = request(json!("none"));
    let kept = [
        [Some(&with_cookies), Some(&with_cookies)],
        [Some(&with_cookies), Some(&Value::Null)],
        [None, Some(&with_cookies)],
        [Some(&without), Some(&of_old)],
        [None, None],
    ];
    for (id, [for_readers, as_received]) in (1..).zip(kept) {
        let id = Uuid::from_u128(id << 104);
        // PostgreSQL asks for a monitor's project and status again when one transaction changes
        // the monitor twice, as the migration does.
        for kind in ["Project", "MonitorStatus", "Monitor"] {
            let table = find_pg_table(kind).ok_or(kind)?;
            let record = any_record(table, id, id, |column| !column.nullable);
            store_record(&pool, kind, &record).await?;
        }
        sqlx::query(
            r#"UPDATE public."Monitor" SET "incomingMonitorRequest" = $2,
                 "incomingMonitorRequestAsReceived" = $3 WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(for_readers)
        .bind(as_received)
        .execute(&pool)
        .await?;
    }

    let migration = rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "ForgetCookiesOfReceivedRequests")
        .ok_or("no such migration")?;
    for time in ["once", "again"] {
        sqlx::raw_sql(AssertSqlSafe(migration.sql.clone()))
            .execute(&pool)
            .await?;
        let left: Vec<(Option<Value>, Option<Value>)> = sqlx::query_as(
            r#"SELECT "incomingMonitorRequest", "incomingMonitorRequestAsReceived"
               FROM public."Monitor" ORDER BY "_id""#,
        )
        .fetch_all(&pool)
        .await?;
        let without = Some(without.clone());
        assert_eq!(
            left,
            [
                (without.clone(), without.clone()),
                (without.clone(), Some(Value::Null)),
                (None, without.clone()),
                (without, Some(of_old.clone())),
                (None, None),
            ],
            "{time}"
        );
    }
    Ok(())
}

/// What a privacy rule hid before this release kept "Visible on Status Page" on. The migration
/// switches it off, as making a record private does, and leaves what is public as it is: also one
/// that somebody shows again before the migration runs once more.
#[tokio::test]
async fn what_a_privacy_rule_hid_before_has_no_mark_for_the_status_pages() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let migration = rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "HideWhatPrivacyRulesMadePrivate")
        .ok_or("no such migration")?;
    for table in ["Incident", "IncidentEpisode"] {
        let described = find_pg_table(table).ok_or("no such table")?;
        for (id, is_private, is_shown) in [
            (1, json!(true), true),
            (2, json!(true), false),
            (3, json!(false), true),
            (4, Value::Null, true),
            (5, json!(false), false),
        ] {
            let id = Uuid::from_u128(id << 104);
            let mut row = any_record(described, id, id, |column| !column.nullable);
            row.insert("isPrivate".to_string(), is_private);
            row.insert("isVisibleOnStatusPage".to_string(), json!(is_shown));
            store_record(&pool, table, &row).await?;
        }
        let run = || sqlx::raw_sql(AssertSqlSafe(migration.sql.clone())).execute(&pool);
        let shown = || {
            sqlx::query_scalar::<_, bool>(AssertSqlSafe(format!(
                r#"SELECT "isVisibleOnStatusPage" FROM public."{table}" ORDER BY "_id""#
            )))
            .fetch_all(&pool)
        };
        run().await?;
        assert_eq!(shown().await?, [false, false, true, true, false], "{table}");

        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE public."{table}" SET "isPrivate" = FALSE, "isVisibleOnStatusPage" = TRUE
               WHERE "_id" = $1"#
        )))
        .bind(Uuid::from_u128(1 << 104))
        .execute(&pool)
        .await?;
        run().await?;
        assert_eq!(shown().await?, [true, false, true, true, false], "{table}");
    }
    Ok(())
}

/// A permission of a team, an API key or a custom role whose labels are all deleted goes, as it does
/// with the label since, instead of reaching the whole project; and so does one that nobody is given
/// any more. One that keeps a label, and one that never had any, stay, as does one for what its holder
/// owns, which labels do not limit. A custom role's permission has the scope Labels only with a label:
/// with none left, it goes as well.
#[tokio::test]
async fn a_permission_goes_when_its_labels_are_gone_or_nobody_is_given_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let id = Uuid::from_u128;
    let [project, holder, live, gone, long_gone] = [id(1), id(2), id(3), id(4), id(5)];
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"INSERT INTO public."Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Shop', 'shop');
           INSERT INTO public."Label" ("_id", "version", "projectId", "name", "slug", "color", "deletedAt")
           VALUES ('{live}', 1, '{project}', 'Tills', 'tills', '#000000', NULL),
                  ('{gone}', 1, '{project}', 'Fax', 'fax', '#000000', now()),
                  ('{long_gone}', 1, '{project}', 'Telex', 'telex', '#000000', '2026-01-01T00:00:00Z');
           INSERT INTO public."Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{holder}', 1, '{project}', 'Shop floor', 'shop-floor');
           INSERT INTO public."ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey")
           VALUES ('{holder}', 1, '{project}', 'Tills', 'tills', now(), 'hashed');
           INSERT INTO public."CustomRole" ("_id", "version", "projectId", "name", "slug", "permissionCount")
           VALUES ('{holder}', 1, '{project}', 'Cashier', 'cashier', 7);"#
    )))
    .execute(&pool)
    .await?;
    let tables = [
        ("TeamPermission", "teamId", "teamPermissionId"),
        ("ApiKeyPermission", "apiKeyId", "apiKeyPermissionId"),
        (
            "CustomRolePermission",
            "customRoleId",
            "customRolePermissionId",
        ),
    ];
    let permissions: [(&str, &[Uuid]); 7] = [
        ("ReadAlert", &[gone]),
        ("EditAlert", &[gone, long_gone]),
        ("ReadMonitor", &[gone, live]),
        ("EditMonitor", &[live]),
        ("ReadIncident", &[]),
        ("CustomerSupport", &[]),
        ("ReadServiceTelemetryService", &[live]),
    ];
    for (table, holder_column, label_column) in tables {
        for (permission, labels) in permissions {
            let row: Uuid = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"INSERT INTO public."{table}" ("version", "projectId", "{holder_column}", "permission")
                   VALUES (1, $1, $2, $3) RETURNING "_id""#
            )))
            .bind(project)
            .bind(holder)
            .bind(permission)
            .fetch_one(&pool)
            .await?;
            sqlx::query(AssertSqlSafe(format!(
                r#"INSERT INTO public."{table}Label" ("{label_column}", "labelId")
                   SELECT $1, unnest($2::uuid[])"#
            )))
            .bind(row)
            .bind(labels)
            .execute(&pool)
            .await?;
        }
    }
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"UPDATE public."TeamPermission" SET "isBlockPermission" = "permission" = 'EditAlert';
           INSERT INTO public."TeamPermission" ("version", "projectId", "teamId", "permission", "scope")
           VALUES (1, '{project}', '{holder}', 'ReadHost', 'Labels'),
                  (1, '{project}', '{holder}', 'DeleteHost', 'Owned');
           INSERT INTO public."TeamPermissionLabel" ("teamPermissionId", "labelId")
           SELECT "_id", '{gone}' FROM public."TeamPermission" WHERE "scope" = 'Owned';
           INSERT INTO public."CustomRolePermission" ("version", "projectId", "customRoleId", "permission", "scope")
           VALUES (1, '{project}', '{holder}', 'ReadHost', 'Labels'),
                  (1, '{project}', '{holder}', 'DeleteHost', 'Owned');
           INSERT INTO public."CustomRolePermissionLabel" ("customRolePermissionId", "labelId")
           SELECT "_id", '{gone}' FROM public."CustomRolePermission" WHERE "scope" = 'Owned';"#
    )))
    .execute(&pool)
    .await?;

    let migration = rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "RemovePermissionsOfDeletedLabels")
        .ok_or("no such migration")?;
    for time in ["once", "again"] {
        sqlx::raw_sql(AssertSqlSafe(migration.sql.clone()))
            .execute(&pool)
            .await?;
        for (table, _, label_column) in tables {
            let left: Vec<(String, i64)> = sqlx::query_as(AssertSqlSafe(format!(
                r#"SELECT p."permission", (SELECT COUNT(*) FROM public."{table}Label" l
                                           WHERE l."{label_column}" = p."_id")
                   FROM public."{table}" p ORDER BY 1"#
            )))
            .fetch_all(&pool)
            .await?;
            let left: Vec<(&str, i64)> = left.iter().map(|(name, n)| (name.as_str(), *n)).collect();
            let mut stay = vec![("EditMonitor", 1), ("ReadIncident", 0), ("ReadMonitor", 2)];
            if table == "TeamPermission" {
                stay.insert(1, ("ReadHost", 0));
            }
            if table != "ApiKeyPermission" {
                stay.insert(0, ("DeleteHost", 1));
            }
            assert_eq!(left, stay, "{table}, {time}");
        }
        let counted: i32 =
            sqlx::query_scalar(r#"SELECT "permissionCount" FROM public."CustomRole""#)
                .fetch_one(&pool)
                .await?;
        assert_eq!(counted, 4, "{time}");
    }
    Ok(())
}
