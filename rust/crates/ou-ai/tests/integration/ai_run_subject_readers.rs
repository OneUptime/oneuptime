//! Who reads OneUptime AI's runs for an AI insight and for an exception, their steps and their
//! pull requests (#18914), over a real PostgreSQL and through `PgService` with the AI models'
//! hooks, as the API reads them: whoever may read that insight or exception, by the owners and
//! labels of what it is about.

use std::collections::BTreeSet;
use std::sync::Arc;

use ou_ai::hooks::register_model_hooks;
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::{
    find_table, InteractionProps, PermissionScope, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "7b140000-0000-4000-8000-000000000001";
const READER: &str = "7b140000-0000-4000-8000-0000000000a1";
const LABEL: &str = "7b140000-0000-4000-8000-0000000000b1";
/// The services the runs are about: with the label, owned by the reader, and with neither.
const SERVICES: [(&str, u32); 3] = [("labelled", 0xc1), ("owned", 0xc2), ("open", 0xc3)];

fn id(number: u32) -> String {
    format!("7b140000-0000-4000-8000-{number:012x}")
}

async fn run(pool: &PgPool, sql: String) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

/// For each service an exception and an insight, and for each of those a fix the reader asked
/// for, with a step and a pull request. All three carry the fix's number.
async fn seed(pool: &PgPool) -> TestResult<Vec<(String, String)>> {
    run(
        pool,
        format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version")
               VALUES ('{READER}', 'Rae', 'rae@example.com', 'rae-run-reader', 1);
               INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ('{PROJECT}', 'Shop', 'shop-run-reader', 1);
               INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
               VALUES ('{LABEL}', '{PROJECT}', 'Payments', 'payments', '#000000', 1);"#
        ),
    )
    .await?;
    let mut fixes = Vec::new();
    for (name, number) in SERVICES {
        let [service, exception, insight] = [0, 0x100, 0x200].map(|kind| id(number + kind));
        run(
            pool,
            format!(
                r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version")
                   VALUES ('{service}', '{PROJECT}', '{name}', '{name}', 1);
                   INSERT INTO "TelemetryException" ("_id", "projectId", "primaryEntityId", "fingerprint", "version")
                   VALUES ('{exception}', '{PROJECT}', '{service}', '{name}', 1);
                   INSERT INTO "AIInsight" ("_id", "projectId", "insightType", "status", "severity",
                       "fingerprint", "title", "detailMarkdown", "resourceType", "resourceId",
                       "firstSeenAt", "lastSeenAt", "version")
                   VALUES ('{insight}', '{PROJECT}', 'TraceSlowOperation', 'ActionRequired', 'High',
                       '{name}', 'It is slow', 'Slow', 'Service', '{service}', now(), now(), 1);"#
            ),
        )
        .await?;
        for (column, about, kind) in [
            ("triggeredByTelemetryExceptionId", exception, 0x300),
            ("triggeredByAiInsightId", insight, 0x400),
        ] {
            let fix = id(number + kind);
            run(
                pool,
                format!(
                    r#"INSERT INTO "AIRun" ("_id", "projectId", "runType", "codeFixTaskType", "status", "userId", "{column}", "version")
                       VALUES ('{fix}', '{PROJECT}', 'CodeFix', 'FixException', 'Completed', '{READER}', '{about}', 1);
                       INSERT INTO "AIRunEvent" ("_id", "projectId", "aiRunId", "userId", "sequence", "eventType", "version")
                       VALUES ('{fix}', '{PROJECT}', '{fix}', '{READER}', 0, 'RunStarted', 1);
                       INSERT INTO "AIAgentTaskPullRequest" ("_id", "projectId", "aiRunId", "title", "pullRequestState", "version")
                       VALUES ('{fix}', '{PROJECT}', '{fix}', 'Guard the cart', 'open', 1);"#
                ),
            )
            .await?;
            fixes.push((name.to_string(), fix));
        }
    }
    run(
        pool,
        format!(
            r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ('{}', '{LABEL}');
               INSERT INTO "ServiceOwnerUser" ("_id", "projectId", "serviceId", "userId", "version")
               VALUES (gen_random_uuid(), '{PROJECT}', '{}', '{READER}', 1);"#,
            id(SERVICES[0].1),
            id(SERVICES[1].1),
        ),
    )
    .await?;
    Ok(fixes)
}

fn reader(permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps {
        user_id: Some(READER.to_string()),
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions,
        },
    );
    props
}

/// The rows of `table` that `props` lists. Opening each of `all` and counting them tells the
/// same.
async fn read(
    service: &PgService,
    table: &str,
    props: &InteractionProps,
    all: &[(String, String)],
) -> TestResult<BTreeSet<String>> {
    let descriptor = find_table(table).ok_or("no table")?;
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let found = service
        .find_by(
            descriptor,
            Map::new(),
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?;
    let listed: BTreeSet<String> = found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let mut opened = BTreeSet::new();
    for (_, fix) in all {
        let record = Uuid::parse_str(fix)?;
        let one = service.find_one_by_id(descriptor, record, Some(&select), props);
        opened.extend(one.await?.map(|_| fix.clone()));
    }
    assert_eq!(opened, listed, "{table}");
    let counted = service.count_by(descriptor, Map::new(), None, props, false);
    let counted = usize::try_from(counted.await?.count)?;
    assert_eq!(counted, listed.len(), "{table}");
    Ok(listed)
}

#[tokio::test]
async fn a_run_its_steps_and_its_pull_requests_are_read_where_what_it_is_for_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fixes = seed(&pool).await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &ServerProductsSource::default())?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let of = |names: &[&str]| -> BTreeSet<String> {
        fixes
            .iter()
            .filter(|(name, _)| names.contains(&name.as_str()))
            .map(|(_, fix)| fix.clone())
            .collect()
    };
    let member = || UserPermission::allow("ProjectMember");
    let blocked = UserPermission::block("ProjectMember").with_labels([LABEL]);
    let owner = member().with_scope(PermissionScope::Owned);
    let tables = ["AIRun", "AIRunEvent", "AIAgentTaskPullRequest"];
    for (permissions, names) in [
        (vec![member()], &["labelled", "owned", "open"][..]),
        (vec![member().with_labels([LABEL])], &["labelled"]),
        (vec![member(), blocked], &["owned", "open"]),
        (vec![owner], &["owned"]),
    ] {
        let props = reader(permissions);
        for table in tables {
            let readable = read(&service, table, &props, &fixes).await?;
            assert_eq!(readable, of(names), "{table}, {names:?}");
        }
    }
    // A Viewer has no page of AI insights, and in a project that sets nothing apart from them
    // reads every fix.
    let viewer = reader(vec![UserPermission::allow("Viewer")]);
    for table in ["AIRun", "AIAgentTaskPullRequest"] {
        let readable = read(&service, table, &viewer, &fixes).await?;
        assert_eq!(readable, of(&["labelled", "owned", "open"]), "{table}");
    }

    // Once the exceptions and the insights are deleted, those who see every record read them.
    for table in ["TelemetryException", "AIInsight"] {
        run(&pool, format!(r#"DELETE FROM "{table}""#)).await?;
    }
    let admin = reader(vec![UserPermission::allow("ProjectAdmin")]);
    for table in tables {
        let readable = read(&service, table, &reader(vec![member()]), &fixes).await?;
        assert_eq!(readable, of(&[]), "{table}");
        let readable = read(&service, table, &admin, &fixes).await?;
        assert_eq!(readable, of(&["labelled", "owned", "open"]), "{table}");
    }
    Ok(())
}
