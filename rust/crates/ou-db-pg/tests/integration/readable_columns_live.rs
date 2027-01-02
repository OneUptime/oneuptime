//! What a caller whose permissions are limited to labels, or to what they own, reads of the records
//! they reach, against a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): the whole record wherever the
//! permission that reads it reads its columns too, as Node's `AccessControlPermission
//! .getColumnsKeptToLabels` and `OwnedScopePermission.getColumnsKeptToOwners` have it - a state
//! carries no labels to weigh, and a runner is picked by whoever owns another. And of the
//! exceptions and the metric catalogue, what the resources the permission reaches reported, as
//! Node's `TelemetryExceptionService.addExceptionScope` and `MetricTypeService.addCatalogueScope`
//! keep them. And how a person is reached, which only they read (`OwnerOnlyColumnPermission`), and
//! the records that link to some others, found by who reads the link (`QueryPermission
//! .checkQueryPermission` of a `LinkedTo`). A filter through a relation finds only what the related
//! records' own list shows its reader, and an order through more than one is for who reads them
//! all.

use ou_db_pg::testing::store_record;
use ou_db_pg::{
    DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnUpdate, PermissionScope,
    PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "b5000000-0000-4000-8000-000000000001";
const CALLER: &str = "a5000000-0000-4000-8000-000000000001";
const PAYMENTS: &str = "c5000000-0000-4000-8000-000000000001";
const SECRET: &str = "c5000000-0000-4000-8000-000000000002";

const INCIDENT_OF_PAYMENTS: &str = "d5000000-0000-4000-8000-000000000001";
const INCIDENT_OF_SECRET: &str = "d5000000-0000-4000-8000-000000000002";
const STATE: &str = "d5000000-0000-4000-8000-000000000003";
const SEVERITY: &str = "d5000000-0000-4000-8000-000000000004";

const OWN_RUNNER: &str = "d5000000-0000-4000-8000-000000000005";
const OTHER_RUNNER: &str = "d5000000-0000-4000-8000-000000000006";
const RUNNER_OF_PAYMENTS: &str = "d5000000-0000-4000-8000-000000000007";

// What sent the exceptions.
const SERVICE_OF_PAYMENTS: &str = "e5000000-0000-4000-8000-000000000001";
const SERVICE_OF_SECRET: &str = "e5000000-0000-4000-8000-000000000002";
const HOST_OF_PAYMENTS: &str = "e5000000-0000-4000-8000-000000000003";
const SERVICE_UNLABELLED: &str = "e5000000-0000-4000-8000-000000000004";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

async fn run(pool: &PgPool, statements: Vec<String>) -> Result<(), sqlx::Error> {
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A database with the project, its two labels and its caller, and the service over it.
async fn project(pool: &PgPool) -> Result<PgService, sqlx::Error> {
    run(pool, vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{CALLER}', 1, 'caller@example.com', 'caller')"),
        format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{PAYMENTS}', 1, '{PROJECT}', 'Payments', 'payments', '#0000ff'), ('{SECRET}', 1, '{PROJECT}', 'Secret', 'secret', '#ff0000')"),
    ])
    .await?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

/// A caller of the project holding `permissions`.
fn caller(permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(CALLER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.is_enterprise_edition = true;
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// `column` of each of `name`'s records `props` reads, `null` where it is left out of one.
async fn read(
    service: &PgService,
    name: &str,
    column: &str,
    props: &InteractionProps,
) -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let select = object(json!({ column: true }));
    let found = service
        .find_by(
            table(name)?,
            Map::new(),
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .map(|row| match row.get(column) {
            Some(Value::String(text)) => text.clone(),
            _ => "null".to_string(),
        })
        .collect())
}

/// The records of `name` a read by `query` answers `props`, with what `select` names of them.
async fn rows(
    service: &PgService,
    name: &str,
    (query, select): (Value, Value),
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let table = find_pg_table(name).ok_or(DbError::BadData(format!("no table {name}")))?;
    let select = object(select);
    let found = service
        .find_by(
            table,
            object(query),
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?;
    Ok(found.rows.into_iter().map(Value::Object).collect())
}

fn texts(of: &[&str]) -> BTreeSet<String> {
    of.iter().map(|text| text.to_string()).collect()
}

#[tokio::test]
async fn a_permission_limited_to_labels_reads_the_columns_of_what_carries_none() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    let incident = |id: &str| {
        format!("('{id}', 1, '{PROJECT}', 'Checkout is down', '{id}', '{STATE}', '{SEVERITY}')")
    };
    run(&pool, vec![
        format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{STATE}', 1, '{PROJECT}', 'Identified', 'identified', '#ff0000', 1)"),
        format!("INSERT INTO \"IncidentSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Critical', 'critical', '#ff0000', 1)"),
        format!("INSERT INTO \"Incident\" (_id, version, \"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\") VALUES {}, {}", incident(INCIDENT_OF_PAYMENTS), incident(INCIDENT_OF_SECRET)),
        format!("INSERT INTO \"IncidentLabel\" (\"incidentId\", \"labelId\") VALUES ('{INCIDENT_OF_PAYMENTS}', '{PAYMENTS}'), ('{INCIDENT_OF_SECRET}', '{SECRET}')"),
        format!("INSERT INTO \"IncidentInternalNote\" (_id, version, \"projectId\", \"incidentId\", note) VALUES (gen_random_uuid(), 1, '{PROJECT}', '{INCIDENT_OF_PAYMENTS}', 'Rolled back the payments deploy'), (gen_random_uuid(), 1, '{PROJECT}', '{INCIDENT_OF_SECRET}', 'Rotated the key')"),
    ])
    .await?;
    let member = caller(vec![
        UserPermission::allow("ProjectMember").with_labels([PAYMENTS])
    ]);
    for (name, column, seen) in [
        ("IncidentState", "name", "Identified"),
        ("IncidentSeverity", "name", "Critical"),
        // Read by the incident it is on, whose label it is.
        (
            "IncidentInternalNote",
            "note",
            "Rolled back the payments deploy",
        ),
        ("Incident", "title", "Checkout is down"),
    ] {
        assert_eq!(
            read(&service, name, column, &member).await?,
            texts(&[seen]),
            "{name}.{column}"
        );
    }
    Ok(())
}

/// A project's own settings and its sign-on providers carry no labels: somebody whose role is
/// limited to one reads what the role reads, however little `Project User`, which every member
/// holds, reads of them (#17053).
#[tokio::test]
async fn a_role_limited_to_a_label_reads_the_settings_of_the_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    run(&pool, vec![
        format!("UPDATE \"Project\" SET \"aiContext\" = 'We sell shoes', \"defaultTelemetryRetentionInDays\" = 30 WHERE _id = '{PROJECT}'"),
        format!("INSERT INTO \"ProjectSSO\" (_id, version, \"projectId\", name, description, \"signOnURL\", \"issuerURL\", \"publicCertificate\", \"signatureMethod\", \"digestMethod\", \"isTested\") VALUES (gen_random_uuid(), 1, '{PROJECT}', 'Okta', 'Staff', 'https://okta.example.com/sso', 'https://okta.example.com', 'certificate', 'RSA-SHA256', 'SHA256', true)"),
    ])
    .await?;
    let member = caller(vec![
        UserPermission::allow("ProjectUser"),
        UserPermission::allow("ProjectMember").with_labels([PAYMENTS]),
    ]);
    let read = |name, select| rows(&service, name, (json!({}), select), &member);
    let settings = json!({
        "aiContext": true, "defaultTelemetryRetentionInDays": true,
        "defaultMetricCardinalityBudget": true
    });
    assert_eq!(
        read("Project", settings).await?,
        json!([{
            "_id": PROJECT, "aiContext": "We sell shoes",
            "defaultTelemetryRetentionInDays": 30, "defaultMetricCardinalityBudget": 10000
        }])
    );
    let providers = read(
        "ProjectSSO",
        json!({ "name": true, "isTested": true, "signOutOfIdentityProvider": true }),
    )
    .await?;
    assert_eq!(providers[0]["isTested"], json!(true));
    assert_eq!(providers[0]["signOutOfIdentityProvider"], json!(false));
    Ok(())
}

/// A block limited to a label takes the records it names away from the reads its permission grants,
/// and no column from the others: who may not edit the monitors carrying the label still reads the
/// address and the keys to send them data with (#17053).
#[tokio::test]
async fn a_block_of_editing_on_a_label_leaves_the_keys_to_be_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    let (keys, workflow_keys) = (
        json!({
            "incomingEmailCustomLocalPart": "checkout", "incomingEmailSecretKey": STATE,
            "incomingRequestSecretKey": SEVERITY, "serverMonitorSecretKey": OWN_RUNNER
        }),
        json!({ "webhookSecretKey": "key-of-checkout", "incomingEmailSecretKey": STATE }),
    );
    let mut monitor = object(keys.clone());
    monitor.extend(object(json!({
        "_id": INCIDENT_OF_PAYMENTS, "version": 1, "projectId": PROJECT, "name": "Checkout",
        "slug": "checkout", "monitorType": "Manual", "currentMonitorStatusId": STATE
    })));
    let mut workflow = object(workflow_keys.clone());
    workflow.extend(object(json!({
        "_id": INCIDENT_OF_SECRET, "version": 1, "projectId": PROJECT, "name": "Tell the shop",
        "slug": "tell-the-shop"
    })));
    store_record(&pool, "Monitor", &monitor).await?;
    store_record(&pool, "Workflow", &workflow).await?;
    run(&pool, vec![
        format!("INSERT INTO \"MonitorLabel\" (\"monitorId\", \"labelId\") VALUES ('{INCIDENT_OF_PAYMENTS}', '{PAYMENTS}')"),
        format!("INSERT INTO \"WorkflowLabel\" (\"workflowId\", \"labelId\") VALUES ('{INCIDENT_OF_SECRET}', '{PAYMENTS}')"),
    ])
    .await?;
    for (kind, role, block, id, keys) in [
        (
            "Monitor",
            "ProjectMember",
            "EditProjectMonitor",
            INCIDENT_OF_PAYMENTS,
            keys,
        ),
        (
            "Workflow",
            "ProjectAdmin",
            "EditWorkflow",
            INCIDENT_OF_SECRET,
            workflow_keys,
        ),
    ] {
        let blocked = caller(vec![
            UserPermission::allow("ProjectUser"),
            UserPermission::allow(role),
            UserPermission::block(block).with_labels([PAYMENTS]),
        ]);
        let mut select = object(keys.clone());
        select.values_mut().for_each(|key| *key = json!(true));
        let mut expected = object(keys);
        expected.insert("_id".to_string(), json!(id));
        let names: Vec<String> = select.keys().cloned().collect();
        let read = rows(&service, kind, (json!({}), Value::Object(select)), &blocked).await?;
        assert_eq!(read, json!([expected]), "{kind}");

        // A credential that may only read is not given one, though its person may set them all:
        // each starts something.
        let mut reading = caller(vec![UserPermission::allow("ProjectOwner")]);
        reading.is_read_only_credential = true;
        for name in names {
            let select = json!({ name.as_str(): true });
            let read = rows(&service, kind, (json!({}), select), &reading).await;
            if name.ends_with("SecretKey") {
                let why = format!("A credential that may only read does not get \"{name}\" of");
                assert!(
                    matches!(&read, Err(DbError::NotAuthorized(said)) if said.starts_with(&why)),
                    "{kind}.{name}: {read:?}"
                );
            } else {
                assert_eq!(read?[0][&name], expected[&name]);
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_permission_scoped_to_owned_reads_every_runner_and_the_keys_of_its_own() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    let runner = |id: &str, name: &str, key: &str| {
        format!("('{id}', 1, '{PROJECT}', '{name}', '{name}', '{key}')")
    };
    run(&pool, vec![
        format!("INSERT INTO \"Runner\" (_id, version, \"projectId\", name, slug, key) VALUES {}, {}, {}", runner(OWN_RUNNER, "ours", "key-of-ours"), runner(OTHER_RUNNER, "theirs", "key-of-theirs"), runner(RUNNER_OF_PAYMENTS, "tills", "key-of-tills")),
        format!("INSERT INTO \"RunnerLabel\" (\"runnerId\", \"labelId\") VALUES ('{RUNNER_OF_PAYMENTS}', '{PAYMENTS}')"),
        format!("INSERT INTO \"RunnerOwnerUser\" (_id, version, \"projectId\", \"runnerId\", \"userId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{OWN_RUNNER}', '{CALLER}')"),
        format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{STATE}', 1, '{PROJECT}', 'Identified', 'identified', '#ff0000', 1)"),
    ])
    .await?;
    let owned =
        |permission: &str| UserPermission::allow(permission).with_scope(PermissionScope::Owned);
    let admin = caller(vec![owned("RunbookAdmin"), owned("ProjectMember")]);
    assert_eq!(
        read(&service, "Runner", "name", &admin).await?,
        texts(&["ours", "theirs", "tills"]),
        "a runner is picked by its name"
    );
    assert_eq!(
        read(&service, "IncidentState", "name", &admin).await?,
        texts(&["Identified"]),
        "a state has no owners to be kept to"
    );
    // A runner's key is its owners' to read, however far the caller reads runners.
    for also in [owned("ProjectMember"), UserPermission::allow("Viewer")] {
        let admin = caller(vec![owned("RunbookAdmin"), also.clone()]);
        assert_eq!(
            read(&service, "Runner", "key", &admin).await?,
            texts(&["key-of-ours", "null"])
        );
        // Another team gives it on a label: on those runners as well, and still on no other.
        let on_payments = UserPermission::allow("RunbookAdmin").with_labels([PAYMENTS]);
        let admin = caller(vec![owned("RunbookAdmin"), on_payments, also]);
        assert_eq!(
            read(&service, "Runner", "key", &admin).await?,
            texts(&["key-of-ours", "key-of-tills", "null"])
        );
    }
    Ok(())
}

/// A source map carries no labels of its own, but those of its service, and has the service's
/// owners. Its contents are read by fewer than the map is: by a permission limited to a label, or
/// to what its holder owns, on the maps of those services alone - shown, found, counted and
/// grouped there, and no list is put in their order.
#[tokio::test]
async fn a_column_of_what_carries_no_labels_is_read_by_the_labels_of_what_it_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    let named = |id: &str, name: &str| format!("('{id}', 1, '{PROJECT}', '{name}', '{name}')");
    let map = |of: &str, hash: &str| {
        format!("(gen_random_uuid(), 1, '{PROJECT}', '{of}', '1.0', 'app.js', '{hash}')")
    };
    run(&pool, vec![
        format!("INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug) VALUES {}, {}, {}", named(SERVICE_OF_PAYMENTS, "checkout"), named(SERVICE_OF_SECRET, "vault"), named(SERVICE_UNLABELLED, "search")),
        format!("INSERT INTO \"ServiceLabel\" (\"serviceId\", \"labelId\") VALUES ('{SERVICE_OF_PAYMENTS}', '{PAYMENTS}'), ('{SERVICE_OF_SECRET}', '{SECRET}')"),
        format!("INSERT INTO \"ServiceOwnerUser\" (_id, version, \"projectId\", \"serviceId\", \"userId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{SERVICE_UNLABELLED}', '{CALLER}')"),
        format!("INSERT INTO \"TelemetrySourceMap\" (_id, version, \"projectId\", \"serviceId\", \"serviceVersion\", \"bundlePath\", \"contentHash\") VALUES {}, {}, {}", map(SERVICE_OF_PAYMENTS, "hash-of-checkout"), map(SERVICE_OF_SECRET, "hash-of-vault"), map(SERVICE_UNLABELLED, "hash-of-search")),
    ])
    .await?;
    let everyone = || UserPermission::allow("Viewer");
    let admin = || UserPermission::allow("ServiceAdmin");
    let of_payments = || admin().with_labels([PAYMENTS]);
    let owned = || admin().with_scope(PermissionScope::Owned);
    let (checkout, search, vault) = ("hash-of-checkout", "hash-of-search", "hash-of-vault");
    let maps = table("TelemetrySourceMap")?;
    for (permissions, reads) in [
        (vec![everyone(), of_payments()], vec![checkout]),
        (
            vec![everyone(), of_payments(), owned()],
            vec![checkout, search],
        ),
        (vec![everyone(), owned()], vec![search]),
        // The maps of that label alone, and every map: nothing is left out of one they read.
        (vec![of_payments()], vec![checkout]),
        (vec![everyone(), admin()], vec![checkout, search, vault]),
    ] {
        let props = caller(permissions.clone());
        let is_kept = permissions.len() > 1 && reads.len() < 3;
        let mut shown = texts(&reads);
        if is_kept {
            shown.insert("null".to_string());
        }
        let hashes = read(&service, "TelemetrySourceMap", "contentHash", &props).await?;
        assert_eq!(hashes, shown, "{permissions:?}");

        let by_hash = || object(json!({ "contentHash": { "_type": "Search", "value": "hash" } }));
        let found = rows(
            &service,
            "TelemetrySourceMap",
            (Value::Object(by_hash()), json!({ "contentHash": true })),
            &props,
        )
        .await?;
        let found: BTreeSet<&str> = found
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|map| map["contentHash"].as_str())
            .collect();
        assert_eq!(found, reads.iter().copied().collect(), "{permissions:?}");
        let counted = service
            .count_by(maps, by_hash(), None, &props, false)
            .await?;
        assert_eq!(counted.count, reads.len() as u64, "{permissions:?}");

        if permissions.contains(&of_payments()) || !is_kept {
            let by_hash = ["contentHash".to_string()];
            let groups = service
                .count_by_group(maps, Map::new(), &by_hash, &props, false)
                .await?;
            let groups: BTreeSet<&str> = groups
                .groups
                .iter()
                .filter_map(|group| group.values["contentHash"].as_str())
                .collect();
            assert_eq!(groups, reads.iter().copied().collect(), "{permissions:?}");
        }

        let in_its_order = service
            .find_by(
                maps,
                Map::new(),
                Some(&object(json!({ "bundlePath": true }))),
                Some(&object(json!({ "contentHash": "ASC" }))),
                0,
                100,
                &props,
                false,
            )
            .await;
        assert_eq!(in_its_order.is_err(), is_kept, "{permissions:?}");
    }
    Ok(())
}

#[tokio::test]
async fn an_exception_is_reached_by_the_labels_of_what_sent_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    let sent_by = |resource: &str, message: &str| {
        format!("(gen_random_uuid(), 1, '{PROJECT}', '{resource}', '{message}', '{message}')")
    };
    let named = |id: &str, name: &str| format!("('{id}', 1, '{PROJECT}', '{name}', '{name}')");
    run(&pool, vec![
        format!("INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug) VALUES {}, {}, {}", named(SERVICE_OF_PAYMENTS, "checkout"), named(SERVICE_OF_SECRET, "vault"), named(SERVICE_UNLABELLED, "search")),
        format!("INSERT INTO \"Host\" (_id, version, \"projectId\", name, slug, \"hostIdentifier\") VALUES ('{HOST_OF_PAYMENTS}', 1, '{PROJECT}', 'till-1', 'till-1', 'till-1')"),
        format!("INSERT INTO \"ServiceLabel\" (\"serviceId\", \"labelId\") VALUES ('{SERVICE_OF_PAYMENTS}', '{PAYMENTS}'), ('{SERVICE_OF_SECRET}', '{SECRET}')"),
        format!("INSERT INTO \"HostLabel\" (\"hostId\", \"labelId\") VALUES ('{HOST_OF_PAYMENTS}', '{PAYMENTS}')"),
        format!("INSERT INTO \"TelemetryException\" (_id, version, \"projectId\", \"primaryEntityId\", message, fingerprint) VALUES {}, {}, {}, {}, {}",
            sent_by(SERVICE_OF_PAYMENTS, "Card declined"),
            sent_by(HOST_OF_PAYMENTS, "Till is offline"),
            sent_by(SERVICE_OF_SECRET, "Seal broken"),
            sent_by(SERVICE_UNLABELLED, "Index missing"),
            sent_by(PROJECT, "Sent by nobody")),
    ])
    .await?;
    let payments = || UserPermission::allow("TelemetryMember").with_labels([PAYMENTS]);
    let of_payments = texts(&["Card declined", "Till is offline"]);
    let member = caller(vec![payments()]);
    assert_eq!(
        read(&service, "TelemetryException", "message", &member).await?,
        of_payments
    );
    let counted = service
        .count_by(
            table("TelemetryException")?,
            Map::new(),
            None,
            &member,
            false,
        )
        .await?;
    assert_eq!(counted.count, 2, "a count is of what the list reads");

    // A block with labels leaves the rest.
    let kept_out = caller(vec![
        UserPermission::allow("Viewer"),
        UserPermission::block("ReadTelemetryException").with_labels([SECRET]),
    ]);
    assert_eq!(
        read(&service, "TelemetryException", "message", &kept_out).await?,
        texts(&[
            "Card declined",
            "Till is offline",
            "Index missing",
            "Sent by nobody"
        ])
    );

    // A change reaches what its own permission reaches, of what is read.
    let editor = caller(vec![
        UserPermission::allow("Viewer"),
        UserPermission::allow("EditTelemetryException").with_labels([PAYMENTS]),
    ]);
    let resolve = UpdateBy::new(Map::new(), object(json!({ "isResolved": true })), editor);
    service
        .update_by(table("TelemetryException")?, resolve)
        .await?;
    let resolved: Vec<String> = sqlx::query_scalar(
        r#"SELECT message FROM "TelemetryException" WHERE "isResolved" ORDER BY message"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(resolved, ["Card declined", "Till is offline"]);

    // Two services are deleted, and their exceptions are kept. The block keeps what it kept. What
    // the grant reached ends with the service.
    for gone in [SERVICE_OF_SECRET, SERVICE_OF_PAYMENTS] {
        let as_oneuptime = InteractionProps::root();
        let deleted = service
            .delete_one_by_id(table("Service")?, gone.parse()?, false, &as_oneuptime)
            .await?;
        assert_eq!(deleted, 1);
    }
    let everything = [
        "Card declined",
        "Till is offline",
        "Seal broken",
        "Index missing",
        "Sent by nobody",
    ];
    let viewer = caller(vec![UserPermission::allow("Viewer")]);
    for (reader, reads) in [
        (
            &kept_out,
            texts(&everything[..2])
                .union(&texts(&everything[3..]))
                .cloned()
                .collect(),
        ),
        (&member, texts(&["Till is offline"])),
        (&viewer, texts(&everything)),
    ] {
        assert_eq!(
            read(&service, "TelemetryException", "message", reader).await?,
            reads
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_metric_catalogue_follows_the_services_that_report_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    let named = |id: &str, name: &str| format!("('{id}', 1, '{PROJECT}', '{name}', '{name}')");
    const LATENCY: &str = "f5000000-0000-4000-8000-000000000001";
    const SEALS: &str = "f5000000-0000-4000-8000-000000000002";
    const CPU: &str = "f5000000-0000-4000-8000-000000000003";
    let metric = |id: &str, name: &str| format!("('{id}', 1, '{PROJECT}', '{name}')");
    run(&pool, vec![
        format!("INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug) VALUES {}, {}", named(SERVICE_OF_PAYMENTS, "checkout"), named(SERVICE_OF_SECRET, "vault")),
        format!("INSERT INTO \"ServiceLabel\" (\"serviceId\", \"labelId\") VALUES ('{SERVICE_OF_PAYMENTS}', '{PAYMENTS}'), ('{SERVICE_OF_SECRET}', '{SECRET}')"),
        format!("INSERT INTO \"ServiceOwnerUser\" (_id, version, \"projectId\", \"serviceId\", \"userId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{SERVICE_OF_SECRET}', '{CALLER}')"),
        format!("INSERT INTO \"MetricType\" (_id, version, \"projectId\", name) VALUES {}, {}, {}", metric(LATENCY, "checkout.latency"), metric(SEALS, "vault.seals"), metric(CPU, "system.cpu")),
        format!("INSERT INTO \"MetricTypeService\" (\"metricTypeId\", \"serviceId\") VALUES ('{LATENCY}', '{SERVICE_OF_PAYMENTS}'), ('{SEALS}', '{SERVICE_OF_SECRET}')"),
    ])
    .await?;
    let every = texts(&["checkout.latency", "vault.seals", "system.cpu"]);
    let payments = || UserPermission::allow("TelemetryMember").with_labels([PAYMENTS]);
    let labelled = caller(vec![payments()]);
    assert_eq!(
        read(&service, "MetricType", "name", &labelled).await?,
        texts(&["checkout.latency", "system.cpu"]),
        "what its services report, and what no service does"
    );
    let owner = caller(vec![
        UserPermission::allow("TelemetryMember").with_scope(PermissionScope::Owned)
    ]);
    assert_eq!(
        read(&service, "MetricType", "name", &owner).await?,
        texts(&["vault.seals", "system.cpu"])
    );
    let kept_out = caller(vec![
        UserPermission::allow("Viewer"),
        UserPermission::block("ReadTelemetryServiceMetrics").with_labels([SECRET]),
    ]);
    assert_eq!(
        read(&service, "MetricType", "name", &kept_out).await?,
        every,
        "a grant over the project reads every one"
    );

    // A host the same label reaches may report any of them.
    run(&pool, vec![
        format!("INSERT INTO \"Host\" (_id, version, \"projectId\", name, slug, \"hostIdentifier\") VALUES ('{HOST_OF_PAYMENTS}', 1, '{PROJECT}', 'till-1', 'till-1', 'till-1')"),
        format!("INSERT INTO \"HostLabel\" (\"hostId\", \"labelId\") VALUES ('{HOST_OF_PAYMENTS}', '{PAYMENTS}')"),
    ])
    .await?;
    assert_eq!(
        read(&service, "MetricType", "name", &labelled).await?,
        every
    );
    Ok(())
}

#[tokio::test]
async fn a_person_reads_their_own_number_and_nobody_elses() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    const COLLEAGUE: &str = "a5000000-0000-4000-8000-000000000002";
    const NUMBER: &str = "a6000000-0000-4000-8000-000000000001";
    const COLLEAGUES_NUMBER: &str = "a6000000-0000-4000-8000-000000000002";
    const RULE: &str = "a7000000-0000-4000-8000-000000000001";
    const COLLEAGUES_RULE: &str = "a7000000-0000-4000-8000-000000000002";
    let number = |id: &str, user: &str, phone: &str| {
        format!("('{id}', 1, '{PROJECT}', '{user}', '{phone}', '123456', true)")
    };
    let rule = |id: &str, user: &str, number: &str| {
        format!("('{id}', 1, '{PROJECT}', '{user}', 'On call', '{number}')")
    };
    run(&pool, vec![
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{COLLEAGUE}', 1, 'colleague@example.com', 'colleague')"),
        format!("INSERT INTO \"UserSMS\" (_id, version, \"projectId\", \"userId\", phone, \"verificationCode\", \"isVerified\") VALUES {}, {}", number(NUMBER, CALLER, "+15550001111"), number(COLLEAGUES_NUMBER, COLLEAGUE, "+15550002222")),
        format!("INSERT INTO \"UserNotificationRule\" (_id, version, \"projectId\", \"userId\", \"ruleType\", \"userSmsId\") VALUES {}, {}", rule(RULE, CALLER, NUMBER), rule(COLLEAGUES_RULE, COLLEAGUE, COLLEAGUES_NUMBER)),
    ])
    .await?;
    let refused = |sentence: &str| Err(DbError::NotAuthorized(sentence.to_string()));
    for role in ["ProjectMember", "ProjectOwner"] {
        let caller = caller(vec![UserPermission::allow(role)]);
        // Whose the row is stands in no answer that was not asked for it.
        let numbers = |query| {
            rows(
                &service,
                "UserSMS",
                (query, json!({ "phone": true })),
                &caller,
            )
        };
        let own = json!([{ "_id": NUMBER, "phone": "+15550001111" }]);
        assert_eq!(numbers(json!({})).await?, own, "{role}");
        assert_eq!(numbers(json!({ "userId": CALLER })).await?, own, "{role}");
        assert_eq!(
            numbers(json!({ "phone": "+15550001111" })).await?,
            own,
            "{role}"
        );
        assert_eq!(
            numbers(json!({ "phone": "+15550002222" })).await?,
            json!([])
        );
        assert_eq!(
            numbers(json!({ "userId": COLLEAGUE })).await,
            refused("You do not have permission to access another user's Phone Number for SMS Notifications.")
        );
    }

    // Whoever runs the project reads everybody's rules, and their own number through their own.
    let owner = caller(vec![UserPermission::allow("ProjectOwner")]);
    let rules = |query, select| rows(&service, "UserNotificationRule", (query, select), &owner);
    let through = json!({ "userSms": { "phone": true } });
    let every = rules(json!({}), json!({ "ruleType": true })).await?;
    assert_eq!(every.as_array().map(Vec::len), Some(2));
    assert_eq!(
        rules(json!({ "userId": CALLER }), through.clone()).await?,
        json!([{ "_id": RULE, "userSms": { "_id": NUMBER, "phone": "+15550001111" } }])
    );
    for whose in [json!({}), json!({ "userId": COLLEAGUE })] {
        assert_eq!(
            rules(whose, through.clone()).await,
            refused("You do not have permissions to read phone of Phone Number for SMS Notifications through userSms on Notification Rule. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records.")
        );
    }
    assert_eq!(
        rules(
            json!({ "userSms": { "phone": { "_type": "Search", "value": "+1555" } } }),
            json!({ "_id": true })
        )
        .await,
        refused("You do not have permissions to query on phone of Phone Number for SMS Notifications through userSms on Notification Rule. This column belongs to the user it was created for, so it can only be queried by a request restricted to your own records.")
    );
    Ok(())
}

#[tokio::test]
async fn records_are_found_by_what_they_link_to_by_who_reads_the_link() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    const OF_PAYMENTS: &str = "d6000000-0000-4000-8000-000000000001";
    const OF_SECRET: &str = "d6000000-0000-4000-8000-000000000002";
    const OF_NOTHING: &str = "d6000000-0000-4000-8000-000000000003";
    let page = |id: &str, name: &str| format!("('{id}', 1, '{PROJECT}', '{name}', '{name}')");
    run(&pool, vec![
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES {}, {}, {}", page(OF_PAYMENTS, "Payments"), page(OF_SECRET, "Secret"), page(OF_NOTHING, "Unlabelled")),
        format!("INSERT INTO \"StatusPageLabel\" (\"statusPageId\", \"labelId\") VALUES ('{OF_PAYMENTS}', '{PAYMENTS}'), ('{OF_SECRET}', '{SECRET}')"),
    ])
    .await?;
    let linked = |how: &str, relation: &str, ids: &[&str]| json!({ "linkedTo": { "_type": "LinkedTo", "match": how, "relations": { relation: ids } } });
    // Who reads the status pages reads the labels on them, and no label by itself.
    let viewer = caller(vec![UserPermission::allow("StatusPageViewer")]);
    assert!(rows(
        &service,
        "Label",
        (json!({}), json!({ "name": true })),
        &viewer
    )
    .await
    .is_err());
    for (how, labels, found) in [
        ("AnyOf", &[PAYMENTS][..], &["Payments"][..]),
        ("AnyOf", &[PAYMENTS, SECRET], &["Payments", "Secret"]),
        ("NoneOf", &[PAYMENTS], &["Secret", "Unlabelled"]),
    ] {
        let query = linked(how, "labels", labels);
        let answer = rows(
            &service,
            "StatusPage",
            (query, json!({ "name": true })),
            &viewer,
        )
        .await?;
        let names: BTreeSet<String> = answer
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|page| page.get("name")?.as_str().map(str::to_string))
            .collect();
        assert_eq!(names, texts(found), "{how} {labels:?}");
    }
    // What is no list of linked records, and no id of one, links the record to nothing.
    let owner = caller(vec![UserPermission::allow("ProjectOwner")]);
    for (name, relation, plural) in [
        ("StatusPage", "name", "Status Pages"),
        ("StatusPage", "logoFile", "Status Pages"),
        ("Alert", "monitor", "Alerts"),
    ] {
        let query = linked("AnyOf", relation, &[PAYMENTS]);
        assert_eq!(
            rows(&service, name, (query, json!({ "_id": true })), &owner).await,
            Err(DbError::BadData(format!("\"{relation}\" is not a relation \"linkedTo\" can filter {plural} by: a list of linked records (such as \"monitors\") or the ID of one (such as \"monitorId\").")))
        );
    }
    Ok(())
}

/// A filter through a relation says what the related record holds, so it finds only what the
/// related records' own list shows the reader: an escalation rule by its on-call policy, an
/// announcement by one of its status pages.
#[tokio::test]
async fn a_filter_through_a_relation_finds_what_the_related_list_shows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    let id = |number: usize| format!("d7000000-0000-4000-8000-{number:012}");
    let named = |number: usize, name: &str| {
        format!("('{}', 1, '{PROJECT}', '{name}', '{name}')", id(number))
    };
    let rule = |number: usize, policy: usize, name: &str| {
        format!(
            "('{}', 1, '{PROJECT}', '{}', '{name}', 'Call the night shift', 1)",
            id(number),
            id(policy)
        )
    };
    let announcement = |number: usize, title: &str| {
        format!(
            "('{}', 1, '{PROJECT}', '{title}', 'From 22:00', now())",
            id(number)
        )
    };
    let email = |about: &str, column: &str, number: usize| {
        format!("INSERT INTO \"EmailLog\" (_id, version, \"projectId\", subject, status, \"{column}\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{about}', 'Success', '{}')", id(number))
    };
    run(&pool, vec![
        format!("INSERT INTO \"OnCallDutyPolicy\" (_id, version, \"projectId\", name, slug) VALUES {}, {}", named(1, "Payments"), named(2, "Secret")),
        format!("INSERT INTO \"OnCallDutyPolicyLabel\" (\"onCallDutyPolicyId\", \"labelId\") VALUES ('{}', '{PAYMENTS}'), ('{}', '{SECRET}')", id(1), id(2)),
        format!("INSERT INTO \"OnCallDutyPolicyEscalationRule\" (_id, version, \"projectId\", \"onCallDutyPolicyId\", name, description, \"order\") VALUES {}, {}", rule(11, 1, "Payments rule"), rule(12, 2, "Secret rule")),
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES {}, {}", named(21, "Payments"), named(22, "Secret")),
        format!("INSERT INTO \"StatusPageLabel\" (\"statusPageId\", \"labelId\") VALUES ('{}', '{PAYMENTS}'), ('{}', '{SECRET}')", id(21), id(22)),
        format!("INSERT INTO \"StatusPageAnnouncement\" (_id, version, \"projectId\", title, description, \"showAnnouncementAt\") VALUES {}, {}, {}, {}", announcement(31, "On Payments"), announcement(32, "On Secret"), announcement(33, "On both"), announcement(34, "On none")),
        format!("INSERT INTO \"AnnouncementStatusPage\" (\"announcementId\", \"statusPageId\") VALUES ('{on_payments}', '{payments}'), ('{on_secret}', '{secret}'), ('{on_both}', '{payments}'), ('{on_both}', '{secret}')", on_payments = id(31), on_secret = id(32), on_both = id(33), payments = id(21), secret = id(22)),
        email("Payments rule", "onCallDutyPolicyEscalationRuleId", 11),
        email("Secret rule", "onCallDutyPolicyEscalationRuleId", 12),
        email("On Payments", "statusPageAnnouncementId", 31),
        email("On Secret", "statusPageAnnouncementId", 32),
        email("On both", "statusPageAnnouncementId", 33),
        email("On none", "statusPageAnnouncementId", 34),
    ])
    .await?;

    let allow = UserPermission::allow;
    let (rules, policies) = (
        "ReadProjectOnCallDutyPolicyEscalationRule",
        "ReadProjectOnCallDutyPolicy",
    );
    let (announcements, pages) = ("ReadStatusPageAnnouncement", "ReadProjectStatusPage");
    let by_rule = (
        "OnCallDutyPolicyEscalationRule",
        "name",
        json!({ "onCallDutyPolicyEscalationRule": { "description": "Call the night shift" } }),
    );
    let by_announcement = (
        "StatusPageAnnouncement",
        "title",
        json!({ "statusPageAnnouncement": { "description": "From 22:00" } }),
    );
    for ((related, name, query), permissions, found) in [
        (
            &by_rule,
            vec![allow(rules), allow(policies)],
            &["Payments rule", "Secret rule"][..],
        ),
        (
            &by_rule,
            vec![allow(rules), allow(policies).with_labels([PAYMENTS])],
            &["Payments rule"],
        ),
        (
            &by_rule,
            vec![
                allow(rules),
                allow(policies),
                UserPermission::block(policies).with_labels([SECRET]),
            ],
            &["Payments rule"],
        ),
        (
            &by_rule,
            vec![allow("OnCallViewer").with_labels([PAYMENTS])],
            &["Payments rule"],
        ),
        (
            &by_announcement,
            vec![allow(announcements), allow(pages)],
            &["On Payments", "On Secret", "On both", "On none"],
        ),
        (
            &by_announcement,
            vec![allow(announcements), allow(pages).with_labels([PAYMENTS])],
            &["On Payments", "On both"],
        ),
        (
            &by_announcement,
            vec![
                allow(announcements),
                allow(pages),
                UserPermission::block(pages).with_labels([SECRET]),
            ],
            &["On Payments", "On none"],
        ),
        (
            &by_announcement,
            vec![allow("StatusPageViewer").with_labels([PAYMENTS])],
            &["On Payments", "On both"],
        ),
    ] {
        let reader = caller([vec![allow("ReadEmailLog")], permissions.clone()].concat());
        let list = read(&service, related, name, &reader).await?;
        assert_eq!(list, texts(found), "the list: {permissions:?}");
        let select = json!({ "subject": true });
        let emails = rows(&service, "EmailLog", (query.clone(), select), &reader).await?;
        let subjects: BTreeSet<String> = emails
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|email| email.get("subject")?.as_str().map(str::to_string))
            .collect();
        assert_eq!(subjects, list, "the filter: {permissions:?}");
    }

    // Who may not list the related records at all finds nothing by them.
    let select = || json!({ "subject": true });
    let reader = caller(vec![allow("ReadEmailLog"), allow(rules)]);
    let refused = rows(&service, "EmailLog", (by_rule.2.clone(), select()), &reader).await;
    assert_eq!(refused, Err(DbError::NotAuthorized("You do not have permissions to query on - description of Escalation Rule through onCallDutyPolicyEscalationRule. An Escalation Rule is read through its On-Call Policy, and you need one of these permissions to read On-Call Policies: Project Owner, Project Admin, Project Member, Viewer, On-Call Admin, On-Call Member, On-Call Viewer, Read On-Call Policy.".to_string())));
    let reader = caller(vec![allow("ReadEmailLog"), allow(announcements)]);
    let found = rows(
        &service,
        "EmailLog",
        (by_announcement.2.clone(), select()),
        &reader,
    )
    .await;
    assert_eq!(found, Ok(json!([])));
    Ok(())
}

/// Where a record falls in an order says what the order is by. Through one relation the related
/// records its reader may not see count as if they held nothing; through more than one, nothing
/// can hold the order to those they see, so it is refused to who does not see them all.
#[tokio::test]
async fn an_order_through_two_relations_is_for_who_reads_every_record() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    let id = |number: usize| format!("d8000000-0000-4000-8000-{number:012}");
    let row = |number: usize, values: &str| format!("('{}', 1, '{PROJECT}', {values})", id(number));
    run(&pool, vec![
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES {}", row(1, "'Up', 'up', '#00ff00', 1")),
        format!("INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, description, \"monitorType\", \"currentMonitorStatusId\") VALUES {}, {}", row(11, &format!("'api', 'api', 'Second', 'Manual', '{}'", id(1))), row(12, &format!("'web', 'web', 'First', 'Manual', '{}'", id(1)))),
        format!("INSERT INTO \"MonitorLabel\" (\"monitorId\", \"labelId\") VALUES ('{}', '{PAYMENTS}'), ('{}', '{SECRET}')", id(11), id(12)),
        format!("INSERT INTO \"AlertState\" (_id, version, \"projectId\", name, color, \"order\") VALUES {}", row(2, "'Triggered', '#ff0000', 1")),
        format!("INSERT INTO \"AlertSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES {}", row(3, "'High', 'high', '#ff0000', 1")),
        format!("INSERT INTO \"AlertEpisode\" (_id, version, \"projectId\", title, \"currentAlertStateId\", \"isPrivate\") VALUES {}, {}", row(21, &format!("'Another outage', '{}', true", id(2))), row(22, &format!("'Known outage', '{}', false", id(2)))),
        format!("INSERT INTO \"Alert\" (_id, version, \"projectId\", title, \"monitorId\", \"alertEpisodeId\", \"currentAlertStateId\", \"alertSeverityId\") VALUES {}, {}", row(31, &format!("'api', '{}', '{}', '{}', '{}'", id(11), id(21), id(2), id(3))), row(32, &format!("'web', '{}', '{}', '{}', '{}'", id(12), id(22), id(2), id(3)))),
        format!("INSERT INTO \"AlertStateTimeline\" (_id, version, \"projectId\", \"alertId\", \"alertStateId\", \"rootCause\") VALUES {}, {}", row(41, &format!("'{}', '{}', 'api'", id(31), id(2))), row(42, &format!("'{}', '{}', 'web'", id(32), id(2)))),
    ])
    .await?;

    let allow = UserPermission::allow;
    let monitors = "ReadProjectMonitor";
    let alerts_and = |more: Vec<UserPermission>| [vec![allow("AlertMember")], more].concat();
    let of_payments = || alerts_and(vec![allow(monitors).with_labels([PAYMENTS])]);
    let but_secret = || {
        alerts_and(vec![
            allow(monitors),
            UserPermission::block(monitors).with_labels([SECRET]),
        ])
    };
    let owned = || alerts_and(vec![allow(monitors).with_scope(PermissionScope::Owned)]);
    let member = || vec![allow("ProjectMember")];
    let admin = || vec![allow("ProjectAdmin")];

    // By a monitor's description, and by an alert episode's title: a private one is seen by its
    // owners and the project's owners and admins.
    let description = || json!({ "monitor": { "description": "ASC" } });
    let title = || json!({ "alertEpisode": { "title": "ASC" } });
    let state = || json!({ "alertEpisode": { "currentAlertState": { "name": "ASC" } } });
    let through_the_alert = |order: Value| json!({ "alert": order });
    let some_monitors = "You do not have permissions to sort on - description of Monitor through alert.monitor. Your access lets you read it only on some Monitors, and an order through more than one relation cannot be held to them.";
    let private = |what: &str| {
        format!("You do not have permissions to sort on - {what}. An alert episode can be private, and only its owners, Project Owners and Project Admins may read a private one. Only Project Owners and Project Admins sort a list by its fields through more than one relation.")
    };
    let private_title = private("title of Alert Episode through alert.alertEpisode");
    let private_state = private("currentAlertState of Alert Episode through alertEpisode");
    let (alerts, changes) = (("Alert", "title"), ("AlertStateTimeline", "rootCause"));
    for ((name, column), order, permissions, expected) in [
        (alerts, description(), member(), Ok(["web", "api"])),
        (alerts, description(), of_payments(), Ok(["api", "web"])),
        (alerts, title(), admin(), Ok(["api", "web"])),
        (alerts, title(), member(), Ok(["web", "api"])),
        (alerts, state(), member(), Err(private_state.as_str())),
        (
            changes,
            through_the_alert(description()),
            member(),
            Ok(["web", "api"]),
        ),
        (
            changes,
            through_the_alert(description()),
            of_payments(),
            Err(some_monitors),
        ),
        (
            changes,
            through_the_alert(description()),
            but_secret(),
            Err(some_monitors),
        ),
        (
            changes,
            through_the_alert(description()),
            owned(),
            Err(some_monitors),
        ),
        // A name is what everybody reads of a related record.
        (
            changes,
            through_the_alert(json!({ "monitor": { "name": "DESC" } })),
            of_payments(),
            Ok(["web", "api"]),
        ),
        (
            changes,
            through_the_alert(title()),
            admin(),
            Ok(["api", "web"]),
        ),
        (
            changes,
            through_the_alert(title()),
            member(),
            Err(private_title.as_str()),
        ),
    ] {
        let select = object(json!({ column: true }));
        let found = service
            .find_by(
                table(name)?,
                Map::new(),
                Some(&select),
                Some(&object(order.clone())),
                0,
                100,
                &caller(permissions.clone()),
                false,
            )
            .await
            .map(|found| {
                let texts = found.rows.iter().map(|row| row.get(column).cloned());
                texts.collect::<Option<Value>>()
            });
        let expected = expected
            .map(|order| Some(json!(order)))
            .map_err(|words| DbError::NotAuthorized(words.to_string()));
        assert_eq!(found, expected, "{name} by {order} for {permissions:?}");
    }
    Ok(())
}

/// A record of the project may name one of no project: an AI provider, a probe or an AI agent the
/// installation shares with every project, whose labels are all a project is shown of it. A filter
/// and an order through the relation say what they compare, so they tell nothing else of it
/// either, while they compare every column of the project's own records.
#[tokio::test]
async fn a_relation_tells_only_the_labels_of_a_record_outside_the_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    const ELSEWHERE: &str = "b5000000-0000-4000-8000-000000000002";
    let id = |number: usize| format!("d9000000-0000-4000-8000-{number:012}");
    let (ours, theirs, shared) = (
        format!("'{PROJECT}'"),
        format!("'{ELSEWHERE}'"),
        "NULL".to_string(),
    );
    let person = |number: usize, name: &str| {
        format!(
            "('{}', 1, '{name}@example.com', '{name}', '{name}')",
            id(number)
        )
    };
    let provider = |number: usize, project: &str, name: &str, host: &str, maker: usize| {
        format!(
            "('{}', 1, {project}, '{name}', '{name}', 'OpenAI', 'https://{host}.example.com', '{{\"region\": \"{host}\"}}', '{}', {project} IS NULL)",
            id(number),
            id(maker)
        )
    };
    let log = |number: usize, provider: usize, text: &str| {
        format!(
            "('{}', 1, '{PROJECT}', '{}', '{text}', 'Success')",
            id(number),
            id(provider)
        )
    };
    let probe = |number: usize, project: &str, name: &str, place: &str| {
        format!("('{}', 1, {project}, '{name}', '{name}', 'key-{number}', '19.1.0', '{place}', '{{\"engineId\": \"{name}\"}}', {project} IS NULL)", id(number))
    };
    let device = |number: usize, probe: usize, name: &str| {
        format!(
            "('{}', 1, '{PROJECT}', '{name}', '{name}', '{name}', '{}')",
            id(number),
            id(probe)
        )
    };
    let agent = |number: usize, project: &str, name: &str| {
        format!("('{}', 1, {project}, '{name}', '{name}', 'key-{number}', '19.1.0', 'Fixes code', {project} IS NULL)", id(number))
    };
    let pull_request = |number: usize, agent: usize, title: &str| {
        format!(
            "('{}', 1, '{PROJECT}', '{title}', '{}')",
            id(number),
            id(agent)
        )
    };
    let incident = |number: usize, project: &str, probe: usize, title: &str| {
        format!(
            "('{}', 1, {project}, '{title}', '{title}', '{STATE}', '{SEVERITY}', '{}')",
            id(number),
            id(probe)
        )
    };
    run(&pool, vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{ELSEWHERE}', 1, 'Umbrella', 'umbrella')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug, name) VALUES {}, {}, {}, {}", person(1, "mia"), person(2, "nora"), person(3, "zoe"), person(4, "ada")),
        format!("INSERT INTO \"LlmProvider\" (_id, version, \"projectId\", name, slug, \"llmType\", \"baseUrl\", \"additionalParams\", \"createdByUserId\", \"isGlobalLlm\") VALUES {}, {}, {}, {}", provider(11, &ours, "Ours 1", "m", 1), provider(12, &ours, "Ours 2", "n", 2), provider(13, &shared, "Shared 1", "z", 3), provider(14, &shared, "Shared 2", "a", 4)),
        format!("INSERT INTO \"LlmLog\" (_id, version, \"projectId\", \"llmProviderId\", \"statusMessage\", status) VALUES {}, {}, {}, {}", log(21, 11, "by ours 1"), log(22, 12, "by ours 2"), log(23, 13, "by shared 1"), log(24, 14, "by shared 2")),
        format!("INSERT INTO \"Probe\" (_id, version, \"projectId\", name, slug, key, \"probeVersion\", description, \"snmpTrapReceiver\", \"isGlobalProbe\") VALUES {}, {}, {}", probe(31, &ours, "Ours", "Basement"), probe(32, &shared, "Shared", "Frankfurt"), probe(33, &theirs, "Theirs", "Attic")),
        format!("INSERT INTO \"NetworkDevice\" (_id, version, \"projectId\", name, slug, hostname, \"probeId\") VALUES {}, {}", device(41, 31, "on ours"), device(42, 32, "on shared")),
        format!("INSERT INTO \"AIAgent\" (_id, version, \"projectId\", name, slug, key, \"aiAgentVersion\", description, \"isGlobalAIAgent\") VALUES {}, {}", agent(51, &ours, "Ours"), agent(52, &shared, "Shared")),
        format!("INSERT INTO \"AIAgentTaskPullRequest\" (_id, version, \"projectId\", title, \"aiAgentId\") VALUES {}, {}", pull_request(61, 51, "by ours"), pull_request(62, 52, "by shared")),
        format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{STATE}', 1, '{PROJECT}', 'Identified', 'identified', '#ff0000', 1)"),
        format!("INSERT INTO \"IncidentSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Critical', 'critical', '#ff0000', 1)"),
        format!("INSERT INTO \"Incident\" (_id, version, \"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\", \"createdByProbeId\") VALUES {}, {}, {}, {}", incident(71, &ours, 31, "ours by ours"), incident(72, &ours, 32, "ours by shared"), incident(73, &theirs, 33, "theirs by theirs"), incident(74, &theirs, 32, "theirs by shared")),
    ])
    .await?;

    let allow = |role| vec![UserPermission::allow(role)];
    let (viewer, owner) = (caller(allow("Viewer")), caller(allow("ProjectOwner")));
    // Somebody who reads both projects, asking for what is in any of them.
    let mut of_both = viewer.clone();
    of_both.tenant_id = None;
    of_both.is_multi_tenant_request = true;
    of_both.user_tenant_access_permission.insert(
        ELSEWHERE.to_string(),
        UserTenantAccessPermission {
            permissions: allow("Viewer"),
            is_sso_sign_in_awaited: false,
        },
    );
    let (logs, devices) = (("LlmLog", "statusMessage"), ("NetworkDevice", "name"));
    let pull_requests = ("AIAgentTaskPullRequest", "title");
    let incidents = ("Incident", "title");
    let listed = async |(name, column): (&str, &str),
                        query: &Value,
                        sort: &Value,
                        props: &InteractionProps|
           -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let select = object(json!({ column: true }));
        let found = service
            .find_by(
                table(name)?,
                object(query.clone()),
                Some(&select),
                Some(&object(sort.clone())),
                0,
                100,
                props,
                false,
            )
            .await?;
        let texts = found
            .rows
            .iter()
            .filter_map(|row| row.get(column)?.as_str());
        Ok(texts.map(str::to_string).collect())
    };

    let text = |value: &str| json!({ "_type": "Search", "value": value });
    let of_our_providers = &["by ours 1", "by ours 2"][..];
    let of_shared_providers = &["by shared 1", "by shared 2"][..];
    for (reader, kind, filter, found) in [
        (
            &viewer,
            logs,
            json!({ "llmProvider": { "baseUrl": text("example.com") } }),
            of_our_providers,
        ),
        (
            &viewer,
            logs,
            json!({ "llmProvider": { "baseUrl": { "_type": "NotNull" } } }),
            of_our_providers,
        ),
        (
            &owner,
            logs,
            json!({ "llmProvider": { "additionalParams": text("region") } }),
            of_our_providers,
        ),
        (
            &owner,
            logs,
            json!({ "llmProvider": { "createdByUserId": { "_type": "NotNull" } } }),
            of_our_providers,
        ),
        (
            &owner,
            logs,
            json!({ "llmProvider": { "createdByUser": { "name": { "_type": "NotNull" } } } }),
            of_our_providers,
        ),
        (
            &viewer,
            devices,
            json!({ "probe": { "description": { "_type": "NotNull" } } }),
            &["on ours"],
        ),
        (
            &viewer,
            pull_requests,
            json!({ "aiAgent": { "description": text("code") } }),
            &["by ours"],
        ),
        (
            &of_both,
            incidents,
            json!({ "createdByProbe": { "description": { "_type": "NotNull" } } }),
            &["ours by ours", "theirs by theirs"],
        ),
        // By what every reader of the relation reads, and by which record it is.
        (
            &viewer,
            logs,
            json!({ "llmProvider": { "name": text("shared") } }),
            of_shared_providers,
        ),
        (
            &viewer,
            logs,
            json!({ "llmProvider": { "isGlobalLlm": true } }),
            of_shared_providers,
        ),
        (
            &viewer,
            logs,
            json!({ "llmProvider": { "_id": id(13) } }),
            &["by shared 1"],
        ),
        (
            &viewer,
            logs,
            json!({ "llmProvider": id(13) }),
            &["by shared 1"],
        ),
        (
            &of_both,
            incidents,
            json!({ "createdByProbe": { "isGlobalProbe": true } }),
            &["ours by shared", "theirs by shared"],
        ),
        // What a global probe says of itself to every project whose devices it polls.
        (
            &viewer,
            devices,
            json!({ "probe": { "snmpTrapReceiver": { "_type": "NotNull" } } }),
            &["on ours", "on shared"],
        ),
    ] {
        let found_by = listed(kind, &filter, &json!({ "_id": "ASC" }), reader).await?;
        assert_eq!(found_by, found, "{filter}");
    }

    // Shared records stand where those that hold nothing do, each before the next by its ID.
    for (reader, kind, sort, order) in [
        (
            &viewer,
            logs,
            json!({ "llmProvider": { "baseUrl": "ASC" } }),
            &["by ours 1", "by ours 2", "by shared 1", "by shared 2"][..],
        ),
        (
            &viewer,
            logs,
            json!({ "llmProvider": { "baseUrl": "DESC" } }),
            &["by shared 1", "by shared 2", "by ours 2", "by ours 1"],
        ),
        (
            &owner,
            logs,
            json!({ "llmProvider": { "createdByUser": { "name": "ASC" } } }),
            &["by ours 1", "by ours 2", "by shared 1", "by shared 2"],
        ),
        (
            &viewer,
            logs,
            json!({ "llmProvider": { "name": "DESC" } }),
            &["by shared 2", "by shared 1", "by ours 2", "by ours 1"],
        ),
        (
            &of_both,
            incidents,
            json!({ "createdByProbe": { "description": "ASC" } }),
            &[
                "theirs by theirs",
                "ours by ours",
                "ours by shared",
                "theirs by shared",
            ],
        ),
    ] {
        let order_by = listed(kind, &json!({}), &sort, reader).await?;
        assert_eq!(order_by, order, "{sort}");
    }

    // And a read through the relation shows what it always showed of a shared one.
    let select = json!({ "probe": { "snmpTrapReceiver": true } });
    let by_shared = json!({ "probe": { "isGlobalProbe": true } });
    assert_eq!(
        rows(&service, "NetworkDevice", (by_shared, select), &viewer).await?,
        json!([{
            "_id": id(42),
            "probe": { "_id": id(32), "snmpTrapReceiver": { "engineId": "Shared" } }
        }])
    );
    Ok(())
}

/// Filtering a delete by a column the caller reads only on labelled records must narrow the delete
/// to records carrying those labels, even when the caller holds project-wide Delete permission.
#[tokio::test]
async fn delete_filtered_by_label_restricted_column_only_deletes_matching_label_rows() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;

    let labelled = object(json!({
        "_id": INCIDENT_OF_PAYMENTS,
        "version": 1,
        "projectId": PROJECT,
        "name": "Payments Monitor",
        "slug": "payments-monitor",
        "monitorType": "Manual",
        "currentMonitorStatusId": STATE,
        "incomingEmailCustomLocalPart": "secret-payments",
    }));
    let unlabelled = object(json!({
        "_id": INCIDENT_OF_SECRET,
        "version": 1,
        "projectId": PROJECT,
        "name": "Other Monitor",
        "slug": "other-monitor",
        "monitorType": "Manual",
        "currentMonitorStatusId": STATE,
        "incomingEmailCustomLocalPart": "secret-other",
    }));
    store_record(&pool, "Monitor", &labelled).await?;
    store_record(&pool, "Monitor", &unlabelled).await?;
    run(
        &pool,
        vec![format!(
            "INSERT INTO \"MonitorLabel\" (\"monitorId\", \"labelId\") VALUES ('{INCIDENT_OF_PAYMENTS}', '{PAYMENTS}')"
        )],
    )
    .await?;

    let writer = caller(vec![
        UserPermission::allow("Viewer"),
        UserPermission::allow("DeleteProjectMonitor"),
        UserPermission::allow("EditProjectMonitor").with_labels([PAYMENTS]),
    ]);
    let monitor_table = table("Monitor")?;

    // Filtering by the unlabelled monitor's restricted column value must not match or delete it.
    let missed = service
        .delete_by(
            monitor_table,
            DeleteBy::new(
                object(json!({ "incomingEmailCustomLocalPart": "secret-other" })),
                writer.clone(),
            ),
        )
        .await?;
    assert_eq!(missed, 0);

    // Prefix filter matching both rows must only delete the labelled row the caller may read
    // `incomingEmailCustomLocalPart` on.
    let matched = service
        .delete_by(
            monitor_table,
            DeleteBy::new(
                object(json!({
                    "incomingEmailCustomLocalPart": { "_type": "Search", "value": "secret-" }
                })),
                writer,
            ),
        )
        .await?;
    assert_eq!(matched, 1);

    let remaining = rows(
        &service,
        "Monitor",
        (json!({}), json!({ "_id": true })),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(remaining, json!([{ "_id": INCIDENT_OF_SECRET }]));
    Ok(())
}

/// Filtering an update or delete on a column kept to owners must narrow the write to records
/// owned by the caller or their grant's teams, even when the caller holds project-wide Delete
/// or Update on the table.
#[tokio::test]
async fn owned_scoped_column_filter_narrows_update_and_delete_to_owned_records() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;

    let owned_monitor = object(json!({
        "_id": INCIDENT_OF_PAYMENTS,
        "version": 1,
        "projectId": PROJECT,
        "name": "Owned Monitor",
        "slug": "owned-monitor",
        "monitorType": "Manual",
        "currentMonitorStatusId": STATE,
        "incomingEmailCustomLocalPart": "secret-owned",
    }));
    let unowned_monitor = object(json!({
        "_id": INCIDENT_OF_SECRET,
        "version": 1,
        "projectId": PROJECT,
        "name": "Unowned Monitor",
        "slug": "unowned-monitor",
        "monitorType": "Manual",
        "currentMonitorStatusId": STATE,
        "incomingEmailCustomLocalPart": "secret-unowned",
    }));
    store_record(&pool, "Monitor", &owned_monitor).await?;
    store_record(&pool, "Monitor", &unowned_monitor).await?;
    run(
        &pool,
        vec![format!(
            "INSERT INTO \"MonitorOwnerUser\" (_id, version, \"projectId\", \"userId\", \"monitorId\") VALUES ('{}', 1, '{PROJECT}', '{CALLER}', '{INCIDENT_OF_PAYMENTS}')",
            Uuid::new_v4()
        )],
    )
    .await?;

    let writer = caller(vec![
        UserPermission::allow("Viewer"),
        UserPermission::allow("DeleteProjectMonitor"),
        UserPermission::allow("EditProjectMonitor").with_scope(PermissionScope::Owned),
    ]);
    let monitor_table = table("Monitor")?;

    // Filtering an update by the unowned monitor's owner-kept column value must match 0 rows.
    let missed_update = service
        .update_by(
            monitor_table,
            UpdateBy::new(
                object(json!({ "incomingEmailCustomLocalPart": "secret-unowned" })),
                object(json!({ "name": "Changed" })),
                writer.clone(),
            ),
        )
        .await?;
    assert_eq!(missed_update, 0);

    // Filtering a delete by the unowned monitor's owner-kept column value must match 0 rows.
    let missed_delete = service
        .delete_by(
            monitor_table,
            DeleteBy::new(
                object(json!({ "incomingEmailCustomLocalPart": "secret-unowned" })),
                writer.clone(),
            ),
        )
        .await?;
    assert_eq!(missed_delete, 0);

    // Prefix filter matching both rows must only delete the owned monitor.
    let matched_delete = service
        .delete_by(
            monitor_table,
            DeleteBy::new(
                object(json!({
                    "incomingEmailCustomLocalPart": { "_type": "Search", "value": "secret-" }
                })),
                writer,
            ),
        )
        .await?;
    assert_eq!(matched_delete, 1);

    let remaining = rows(
        &service,
        "Monitor",
        (json!({}), json!({ "_id": true, "name": true })),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(
        remaining,
        json!([{ "_id": INCIDENT_OF_SECRET, "name": "Unowned Monitor" }])
    );
    Ok(())
}

/// A hook that gives a runner a new key with every new description.
struct NewKeyWithDescription;

#[async_trait::async_trait]
impl ModelHooks for NewKeyWithDescription {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(description) = update_by.data.get("description").cloned() {
            update_by.data.insert("key".to_string(), description);
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// A column is written where a permission to write it reaches, however many of the table's records
/// its caller may change: who edits every runner, and is a Runbook Admin of some, sets the key of
/// those and the name of each. What a hook writes beside it is held to no grant of theirs.
#[tokio::test]
async fn a_column_is_written_only_where_a_permission_to_write_it_reaches() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;
    let mut hooks = PgHookRegistry::new();
    hooks.register("Runner", Arc::new(NewKeyWithDescription))?;
    let hooked = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let (owned, labelled) = (Uuid::parse_str(OWN_RUNNER)?, Uuid::parse_str(OTHER_RUNNER)?);
    run(&pool, vec![
        format!("INSERT INTO \"Runner\" (_id, version, \"projectId\", name, slug, key) VALUES ('{owned}', 1, '{PROJECT}', 'Owned', 'owned', 'key-of-owned'), ('{labelled}', 1, '{PROJECT}', 'Labelled', 'labelled', 'key-of-labelled')"),
        format!("INSERT INTO \"RunnerOwnerUser\" (_id, version, \"projectId\", \"runnerId\", \"userId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{owned}', '{CALLER}')"),
        format!("INSERT INTO \"RunnerLabel\" (\"runnerId\", \"labelId\") VALUES ('{labelled}', '{PAYMENTS}')"),
        format!("INSERT INTO \"CodeRepository\" (_id, version, \"projectId\", name, slug, \"repositoryHostedAt\", \"organizationName\", \"repositoryName\") VALUES ('{SERVICE_OF_PAYMENTS}', 1, '{PROJECT}', 'Payments', 'payments', 'GitHub', 'acme', 'payments'), ('{SERVICE_OF_SECRET}', 1, '{PROJECT}', 'Search', 'search', 'GitHub', 'acme', 'search')"),
        format!("INSERT INTO \"CodeRepositoryLabel\" (\"codeRepositoryId\", \"labelId\") VALUES ('{SERVICE_OF_PAYMENTS}', '{PAYMENTS}')"),
    ])
    .await?;

    let admin = || UserPermission::allow("RunbookAdmin");
    let editor = |also: Vec<UserPermission>| {
        let everywhere = ["Viewer", "EditRunner", "ProjectMember"].map(UserPermission::allow);
        caller(everywhere.into_iter().chain(also).collect())
    };
    let of_what_they_own = editor(vec![admin().with_scope(PermissionScope::Owned)]);
    let of_payments = editor(vec![admin().with_labels([PAYMENTS])]);
    let of_either = editor(vec![
        admin().with_scope(PermissionScope::Owned),
        admin().with_labels([PAYMENTS]),
    ]);
    let (writes, refuses) = (true, false);
    let refusal = DbError::NotAuthorized(
        "Your access lets you change the Agent Key of some Runners, but not of this one. You need one of these permissions for this Runner: Project Owner, Project Admin, Runbook Admin."
            .to_string(),
    );
    let runners = table("Runner")?;
    let key_of = async |id: Uuid| -> Result<String, sqlx::Error> {
        sqlx::query_scalar("SELECT key FROM \"Runner\" WHERE _id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
    };
    // Nobody is told that they guessed the key of a runner whose key they do not read.
    let guess = object(json!({ "name": "Mine", "key": "key-of-owned" }));
    let guess = UpdateBy::by_id(owned, guess, of_payments.clone());
    assert_eq!(
        service.update_by(runners, guess).await,
        Err(refusal.clone())
    );
    let mut keys = 0;
    for (who, props, writes_owned, writes_labelled) in [
        ("of what they own", &of_what_they_own, writes, refuses),
        ("of a label", &of_payments, refuses, writes),
        ("of either", &of_either, writes, writes),
        ("of every runner", &editor(vec![admin()]), writes, writes),
    ] {
        for (runner, is_written) in [(owned, writes_owned), (labelled, writes_labelled)] {
            for service in [&service, &hooked] {
                let before = key_of(runner).await?;
                let update = |data: Value| {
                    let by_id = UpdateBy::by_id(runner, object(data), props.clone());
                    service.update_by(runners, by_id)
                };
                keys += 1;
                let (name, key) = (format!("{runner} {keys}"), format!("my-own-key-{keys}"));
                // A form that does not show the key may send it blank: it stays as it is.
                for data in [json!({ "name": name }), json!({ "name": name, "key": "" })] {
                    assert_eq!(update(data).await, Ok(1), "{who}: {runner}");
                }
                assert_eq!(key_of(runner).await?, before, "{who}: {runner}");
                // With the key, the rest of the same change is refused too.
                let changed = update(json!({ "name": "Mine", "key": key })).await;
                let expected = if is_written {
                    Ok(1)
                } else {
                    Err(refusal.clone())
                };
                assert_eq!(changed, expected, "{who}: {runner}");
                let is_changed = key_of(runner).await? != before;
                assert_eq!(is_changed, is_written, "{who}: {runner}");
                update(json!({ "name": name })).await?;
            }
            // The hook writes it, for somebody who may write the key of some runner.
            let before = key_of(runner).await?;
            let described = object(json!({ "description": format!("{who}: {runner}") }));
            let by_id = UpdateBy::by_id(runner, described, props.clone());
            assert_eq!(hooked.update_by(runners, by_id).await, Ok(1), "{who}");
            assert_ne!(key_of(runner).await?, before, "{who}: {runner}");
        }
    }
    // An update of more than one runner writes those the permission reaches.
    let (of_owned, of_labelled) = (key_of(owned).await?, key_of(labelled).await?);
    let every = UpdateBy::new(
        object(json!({ "isGlobalRunner": false })),
        object(json!({ "key": "one-more-key-of-my-own" })),
        of_payments.clone(),
    );
    assert_eq!(service.update_by(runners, every).await, Ok(1));
    assert_eq!(key_of(owned).await?, of_owned);
    assert_ne!(key_of(labelled).await?, of_labelled);
    // And an update of one that is not there is told of nothing.
    let missing = object(json!({ "key": "a-key-of-none" }));
    let missing = UpdateBy::by_id(Uuid::new_v4(), missing, of_payments);
    assert_eq!(service.update_by(runners, missing).await, Ok(0));

    // The commands OneUptime AI runs in a repository are written as a runbook's steps are.
    let repositories = table("CodeRepository")?;
    for (who, also, writes_payments, writes_search) in [
        (
            "of a label",
            vec![admin().with_labels([PAYMENTS])],
            writes,
            refuses,
        ),
        (
            "blocked on a label",
            vec![
                admin(),
                UserPermission::block("EditRunbook").with_labels([PAYMENTS]),
            ],
            refuses,
            writes,
        ),
    ] {
        let props = editor(also);
        for (id, is_written) in [
            (SERVICE_OF_PAYMENTS, writes_payments),
            (SERVICE_OF_SECRET, writes_search),
        ] {
            let id = Uuid::parse_str(id)?;
            let data = object(json!({ "buildCommand": format!("make for {who}") }));
            let changed = service.update_by(repositories, UpdateBy::by_id(id, data, props.clone()));
            let changed = changed.await;
            assert_eq!(changed.is_ok(), is_written, "{who}: {changed:?}");
            // A form sends the command it shows, and saves the rest where that is as it was.
            let command: Option<String> = sqlx::query_scalar(
                "SELECT \"buildCommand\" FROM \"CodeRepository\" WHERE _id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await?;
            for data in [
                json!({ "description": who }),
                json!({ "description": who, "buildCommand": command }),
                json!({ "buildCommand": command }),
            ] {
                let saved = UpdateBy::by_id(id, object(data), props.clone());
                assert_eq!(service.update_by(repositories, saved).await, Ok(1), "{who}");
            }
            if is_written {
                continue;
            }
            // A script or a Terraform file spells out what a repository has none of. A blank, or a
            // switch that is off, is no change there: it is one where there is something.
            let send = |field: &str, value: Value| {
                let data = object(json!({ "description": who, field: value }));
                service.update_by(repositories, UpdateBy::by_id(id, data, props.clone()))
            };
            for (field, blank) in [
                ("testCommand", json!("")),
                ("testCommand", json!("  ")),
                ("isGlobalRunnerPicked", json!(false)),
                ("runnerId", json!("")),
            ] {
                assert_eq!(send(field, blank).await, Ok(1), "{who}: {field}");
            }
            let taken_away = send("buildCommand", json!("")).await;
            assert_eq!(taken_away.is_ok(), command.is_none(), "{who}");
            assert!(send("isGlobalRunnerPicked", json!(true)).await.is_err());
            let stored: (Option<String>, Option<String>, Option<bool>, Option<Uuid>) =
                sqlx::query_as(
                    "SELECT \"buildCommand\", \"testCommand\", \"isGlobalRunnerPicked\", \"runnerId\" FROM \"CodeRepository\" WHERE _id = $1",
                )
                .bind(id)
                .fetch_one(&pool)
                .await?;
            assert_eq!(stored, (command, None, None, None), "{who}");
        }
    }
    Ok(())
}

/// Filtering through two relations (e.g. `dataStore.cloudAccount` or `monitors.labels`) must
/// enforce the same per-record reach on the intermediate related record as filtering directly on
/// its foreign-key column, for label-limited callers, label-blocked callers, and Owned grants.
#[tokio::test]
async fn two_relation_filter_matches_foreign_key_filter_under_labels_blocks_and_owned() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project(&pool).await?;

    let acct_pay = Uuid::new_v4().to_string();
    let acct_sec = Uuid::new_v4().to_string();
    let ds_pay = Uuid::new_v4().to_string();
    let ds_sec = Uuid::new_v4().to_string();
    let da_pay = Uuid::new_v4().to_string();
    let da_sec = Uuid::new_v4().to_string();
    let mon_owned = Uuid::new_v4().to_string();
    let mon_other = Uuid::new_v4().to_string();
    let mon_status = Uuid::new_v4().to_string();

    run(
        &pool,
        vec![
            format!(
                r#"INSERT INTO "CloudAccount" (_id, version, "projectId", name, provider, "accountId") VALUES
                   ('{acct_pay}', 1, '{PROJECT}', 'Payments AWS', 'AWS', '111111111111'),
                   ('{acct_sec}', 1, '{PROJECT}', 'Secret AWS', 'AWS', '222222222222')"#
            ),
            format!(
                r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind, "cloudAccountId") VALUES
                   ('{ds_pay}', 1, '{PROJECT}', 'Payments DB', 'pg-pay', 'PostgreSQL', '{acct_pay}'),
                   ('{ds_sec}', 1, '{PROJECT}', 'Secret DB', 'pg-sec', 'PostgreSQL', '{acct_sec}')"#
            ),
            format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES
                   ('{ds_pay}', '{PAYMENTS}'),
                   ('{ds_sec}', '{SECRET}')"#
            ),
            format!(
                r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey", name, "assetKind") VALUES
                   ('{da_pay}', 1, '{PROJECT}', '{ds_pay}', 'public.invoices', 'invoices', 'Table'),
                   ('{da_sec}', 1, '{PROJECT}', '{ds_sec}', 'public.payroll', 'payroll', 'Table')"#
            ),
            format!(
                r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority) VALUES
                   ('{mon_status}', 1, '{PROJECT}', 'Operational', 'operational', '#00ff00', 1)"#
            ),
            format!(
                r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, description, "monitorType", "currentMonitorStatusId") VALUES
                   ('{mon_owned}', 1, '{PROJECT}', 'Owned Monitor', 'owned-mon', 'Owned description', 'Manual', '{mon_status}'),
                   ('{mon_other}', 1, '{PROJECT}', 'Other Monitor', 'other-mon', 'Other description', 'Manual', '{mon_status}')"#
            ),
            format!(
                r#"INSERT INTO "MonitorOwnerUser" (_id, version, "projectId", "userId", "monitorId") VALUES
                   ('{}', 1, '{PROJECT}', '{CALLER}', '{mon_owned}')"#,
                Uuid::new_v4()
            ),
            format!(
                r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES
                   ('{mon_owned}', '{PAYMENTS}'),
                   ('{mon_other}', '{SECRET}')"#
            ),
            format!(
                r#"INSERT INTO "IncidentState" (_id, version, "projectId", name, slug, color, "order") VALUES
                   ('{STATE}', 1, '{PROJECT}', 'Identified', 'identified', '#ff0000', 1)"#
            ),
            format!(
                r#"INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order") VALUES
                   ('{SEVERITY}', 1, '{PROJECT}', 'Critical', 'critical', '#ff0000', 1)"#
            ),
            format!(
                r#"INSERT INTO "Incident" (_id, version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId") VALUES
                   ('{INCIDENT_OF_PAYMENTS}', 1, '{PROJECT}', 'Payments Incident', 'inc-pay', '{STATE}', '{SEVERITY}'),
                   ('{INCIDENT_OF_SECRET}', 1, '{PROJECT}', 'Secret Incident', 'inc-sec', '{STATE}', '{SEVERITY}')"#
            ),
            format!(
                r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES
                   ('{INCIDENT_OF_PAYMENTS}', '{mon_owned}'),
                   ('{INCIDENT_OF_SECRET}', '{mon_other}')"#
            ),
        ],
    )
    .await?;

    // 1. Label-limited caller: ReadDataAsset (all), ReadDataStore (PAYMENTS only), ReadCloudResource (all).
    let label_limited = caller(vec![
        UserPermission::allow("ReadDataAsset"),
        UserPermission::allow("ReadDataStore").with_labels([PAYMENTS]),
        UserPermission::allow("ReadCloudResource"),
    ]);
    let by_fk = rows(
        &service,
        "DataAsset",
        (
            json!({ "dataStore": { "cloudAccountId": { "_type": "NotNull" } } }),
            json!({ "_id": true }),
        ),
        &label_limited,
    )
    .await?;
    let by_two_rel_id = rows(
        &service,
        "DataAsset",
        (
            json!({ "dataStore": { "cloudAccount": { "_id": { "_type": "NotNull" } } } }),
            json!({ "_id": true }),
        ),
        &label_limited,
    )
    .await?;
    let by_two_rel_name = rows(
        &service,
        "DataAsset",
        (
            json!({ "dataStore": { "cloudAccount": { "name": { "_type": "NotNull" } } } }),
            json!({ "_id": true }),
        ),
        &label_limited,
    )
    .await?;
    let probe_secret = rows(
        &service,
        "DataAsset",
        (
            json!({ "dataStore": { "cloudAccount": { "name": { "_type": "Search", "value": "Secret" } } } }),
            json!({ "_id": true }),
        ),
        &label_limited,
    )
    .await?;
    assert_eq!(by_fk, json!([{ "_id": da_pay }]));
    assert_eq!(by_two_rel_id, by_fk);
    assert_eq!(by_two_rel_name, by_fk);
    assert_eq!(probe_secret, json!([]));

    // 2. Label-blocked caller: ReadDataAsset (all), ReadDataStore (all) + block on SECRET.
    let label_blocked = caller(vec![
        UserPermission::allow("ReadDataAsset"),
        UserPermission::allow("ReadDataStore"),
        UserPermission::block("ReadDataStore").with_labels([SECRET]),
        UserPermission::allow("ReadCloudResource"),
    ]);
    let blocked_fk = rows(
        &service,
        "DataAsset",
        (
            json!({ "dataStore": { "cloudAccountId": { "_type": "NotNull" } } }),
            json!({ "_id": true }),
        ),
        &label_blocked,
    )
    .await?;
    let blocked_two_rel = rows(
        &service,
        "DataAsset",
        (
            json!({ "dataStore": { "cloudAccount": { "_id": { "_type": "NotNull" } } } }),
            json!({ "_id": true }),
        ),
        &label_blocked,
    )
    .await?;
    let blocked_secret_probe = rows(
        &service,
        "DataAsset",
        (
            json!({ "dataStore": { "cloudAccount": { "name": "Secret AWS" } } }),
            json!({ "_id": true }),
        ),
        &label_blocked,
    )
    .await?;
    assert_eq!(blocked_fk, json!([{ "_id": da_pay }]));
    assert_eq!(blocked_two_rel, blocked_fk);
    assert_eq!(blocked_secret_probe, json!([]));

    // 3. Owned-scoped caller on to-many -> to-one and to-many -> to-many relations:
    //    ReadProjectIncident (all), ReadProjectMonitor (Owned only), ReadProjectLabel / MonitorStatus.
    let owned_caller = caller(vec![
        UserPermission::allow("ReadProjectIncident"),
        UserPermission::allow("ReadProjectMonitor").with_scope(PermissionScope::Owned),
        UserPermission::allow("ReadProjectMonitorStatus"),
        UserPermission::allow("ReadProjectLabel"),
    ]);
    let owned_fk = rows(
        &service,
        "Incident",
        (
            json!({ "monitors": { "description": { "_type": "NotNull" } } }),
            json!({ "_id": true }),
        ),
        &owned_caller,
    )
    .await?;
    let owned_m2m_m2o = rows(
        &service,
        "Incident",
        (
            json!({ "monitors": { "currentMonitorStatus": { "name": { "_type": "NotNull" } } } }),
            json!({ "_id": true }),
        ),
        &owned_caller,
    )
    .await?;
    let owned_m2m_m2m = rows(
        &service,
        "Incident",
        (
            json!({ "monitors": { "labels": { "_id": { "_type": "NotNull" } } } }),
            json!({ "_id": true }),
        ),
        &owned_caller,
    )
    .await?;
    let owned_probe_unowned_label = rows(
        &service,
        "Incident",
        (
            json!({ "monitors": { "labels": { "_id": SECRET } } }),
            json!({ "_id": true }),
        ),
        &owned_caller,
    )
    .await?;
    assert_eq!(owned_fk, json!([{ "_id": INCIDENT_OF_PAYMENTS }]));
    assert_eq!(owned_m2m_m2o, owned_fk);
    assert_eq!(owned_m2m_m2m, owned_fk);
    assert_eq!(owned_probe_unowned_label, json!([]));

    Ok(())
}
