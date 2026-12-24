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
//! .checkQueryPermission` of a `LinkedTo`).

use ou_db_pg::testing::store_record;
use ou_db_pg::{
    DbError, InteractionProps, PermissionScope, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;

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
        let read = rows(&service, kind, (json!({}), Value::Object(select)), &blocked).await?;
        assert_eq!(read, json!([expected]), "{kind}");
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
        format!("INSERT INTO \"Runner\" (_id, version, \"projectId\", name, slug, key) VALUES {}, {}", runner(OWN_RUNNER, "ours", "key-of-ours"), runner(OTHER_RUNNER, "theirs", "key-of-theirs")),
        format!("INSERT INTO \"RunnerOwnerUser\" (_id, version, \"projectId\", \"runnerId\", \"userId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{OWN_RUNNER}', '{CALLER}')"),
        format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{STATE}', 1, '{PROJECT}', 'Identified', 'identified', '#ff0000', 1)"),
    ])
    .await?;
    let owned =
        |permission: &str| UserPermission::allow(permission).with_scope(PermissionScope::Owned);
    let admin = caller(vec![owned("RunbookAdmin"), owned("ProjectMember")]);
    assert_eq!(
        read(&service, "Runner", "name", &admin).await?,
        texts(&["ours", "theirs"]),
        "a runner is picked by its name"
    );
    assert_eq!(
        read(&service, "IncidentState", "name", &admin).await?,
        texts(&["Identified"]),
        "a state has no owners to be kept to"
    );
    // A runner's key is its owners' to read, however far the caller reads runners.
    for also in [owned("ProjectMember"), UserPermission::allow("Viewer")] {
        let admin = caller(vec![owned("RunbookAdmin"), also]);
        assert_eq!(
            read(&service, "Runner", "key", &admin).await?,
            texts(&["key-of-ours", "null"])
        );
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
