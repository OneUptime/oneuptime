//! `EnterpriseLicense`'s hooks (`ou_ee::license_hooks`), run by a
//! `PgService` over a database copied from Node's baseline, as the server
//! runs them, and the lines they tell, in the words of Node's
//! `EnterpriseLicenseService` and `EnterpriseLicenseAudit`.

use std::sync::Arc;

use ou_app::enterprise::EnterpriseModule;
use ou_db_pg::{
    DbError, HookRegistryError, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_ee::license_hooks::{
    audited_columns_written, build_license_deleted_audit_line, build_license_issued_audit_line,
    build_license_updated_audit_line, describe_actor_for_audit, describe_license_for_audit,
    format_audited_value, generate_enterprise_license_key, mask_license_key,
    normalize_other_contact_emails, parse_license_contacts, register_model_hooks,
    EnterpriseLicenseHooks, MarketingEventSink, PgMarketingEventSink,
    ENTERPRISE_LICENSE_AUDITED_COLUMNS, ENTERPRISE_LICENSE_KEY_RANDOM_BYTES,
    ENTERPRISE_LICENSE_TABLE, OTHER_CONTACTS_REFUSED,
};
use ou_ee::server::OneUptimeEnterprise;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A master admin's id.
const ADMIN: &str = "44444444-4444-4444-8444-444444444444";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A master admin, writing as OneUptime does for them.
fn admin() -> InteractionProps {
    InteractionProps {
        is_master_admin: true,
        user_id: Some(ADMIN.to_string()),
        ..InteractionProps::root()
    }
}

#[test]
fn keys_are_masked_and_made_as_nodes_are() {
    // Eight characters or fewer show nothing; longer, the first and last four.
    assert_eq!(mask_license_key(""), "••••••••");
    assert_eq!(mask_license_key("abcd1234"), "••••••••");
    assert_eq!(mask_license_key("abcd12345"), "abcd••••2345");
    assert_eq!(
        mask_license_key("1b4e28ba-2fa1-11d2-883f-0016d3cca427"),
        "1b4e••••a427"
    );
    // Counted in UTF-16 units, as JavaScript counts them.
    assert_eq!(mask_license_key("🔑🔑🔑🔑🔑"), "🔑🔑••••🔑🔑");

    // 32 random bytes, as 64 lower-case hex characters, never the same twice.
    let key = generate_enterprise_license_key();
    assert_eq!(key.len(), 2 * ENTERPRISE_LICENSE_KEY_RANDOM_BYTES);
    assert_eq!(key.len(), 64);
    assert!(key
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
    assert_ne!(key, generate_enterprise_license_key());
}

#[test]
fn other_contacts_are_kept_as_nodes_keeps_them() {
    // Each address once, lower-case, in the order written, whatever separates them.
    assert_eq!(
        parse_license_contacts(
            " Ada@Example.com,bo@example.com;\tADA@example.com\n cy@example.com "
        ),
        (
            vec![
                "ada@example.com".to_string(),
                "bo@example.com".to_string(),
                "cy@example.com".to_string()
            ],
            Vec::new()
        )
    );
    assert_eq!(
        normalize_other_contact_emails(Some(&json!("Ada@Example.com bo@example.com"))),
        Ok(Some("ada@example.com, bo@example.com".to_string()))
    );
    // Nothing, and a list of nothing, is none.
    for nothing in [
        None,
        Some(json!(null)),
        Some(json!("")),
        Some(json!(" ,; ")),
    ] {
        assert_eq!(normalize_other_contact_emails(nothing.as_ref()), Ok(None));
    }
    // What is no address is refused as written; so is what is no text.
    assert_eq!(
        normalize_other_contact_emails(Some(&json!("Not-An-Address, ada@example.com, bo@"))),
        Err(DbError::BadData(format!(
            "{OTHER_CONTACTS_REFUSED} These are not email addresses: Not-An-Address, bo@."
        )))
    );
    assert_eq!(
        normalize_other_contact_emails(Some(&json!(["ada@example.com"]))),
        Err(DbError::BadData(
            "Other contacts must be email addresses, separated by commas.".to_string()
        ))
    );
    // Ten is the most a license keeps.
    let ten: Vec<String> = (0..10).map(|n| format!("c{n}@example.com")).collect();
    assert_eq!(
        normalize_other_contact_emails(Some(&json!(ten.join(",")))),
        Ok(Some(ten.join(", ")))
    );
    let eleven = format!("{},c10@example.com", ten.join(","));
    assert_eq!(
        normalize_other_contact_emails(Some(&json!(eleven))),
        Err(DbError::BadData(
            "A license can have up to 10 other contacts.".to_string()
        ))
    );
}

#[test]
fn values_and_actors_are_told_as_nodes_tells_them() {
    let format = |column: &str, value: Value| format_audited_value(column, Some(&value));
    // Nothing is none.
    assert_eq!(format_audited_value("companyName", None), "none");
    assert_eq!(format("companyName", json!(null)), "none");
    assert_eq!(format("companyName", json!("")), "none");
    // A key is masked once trimmed.
    assert_eq!(
        format("licenseKey", json!("  abcd12345678  ")),
        "abcd••••5678"
    );
    // An expiry is the day it falls on, in UTC; what is no date, as written.
    assert_eq!(
        format("expiresAt", json!("2027-01-15T23:30:00-05:00")),
        "2027-01-16"
    );
    assert_eq!(
        format("expiresAt", json!("2027-01-15T10:00:00.123456+00:00")),
        "2027-01-15"
    );
    assert_eq!(
        format("expiresAt", json!(" 2027-01-15T10:00 ")),
        "2027-01-15"
    );
    assert_eq!(
        format("expiresAt", json!("2027-01-15T10:00:00")),
        "2027-01-15"
    );
    assert_eq!(format("expiresAt", json!("2027-01-15")), "2027-01-15");
    assert_eq!(
        format(
            "expiresAt",
            json!({"_type": "DateTime", "value": "2027-02-01T00:00:00.000Z"})
        ),
        "2027-02-01"
    );
    assert_eq!(format("expiresAt", json!("next spring")), "next spring");
    // What writes as no text is none, even as an expiry.
    assert_eq!(format("expiresAt", json!([])), "none");
    // Anything else, as JavaScript's String() writes it.
    assert_eq!(format("isEvaluationLicense", json!(true)), "true");
    assert_eq!(format("userLimit", json!(1000)), "1000");
    assert_eq!(format("userLimit", json!(-3)), "-3");
    assert_eq!(format("annualContractValue", json!(12.5)), "12.5");
    assert_eq!(format("annualContractValue", json!(10.0)), "10");
    assert_eq!(format("companyName", json!([1, null, "a"])), "1,,a");
    assert_eq!(
        format("companyName", json!({"name": "Acme"})),
        "[object Object]"
    );
    assert_eq!(
        format(
            "email",
            json!({"_type": "Email", "value": "ada@example.com"})
        ),
        "ada@example.com"
    );

    assert_eq!(
        describe_actor_for_audit(&admin()),
        format!("master admin {ADMIN}")
    );
    let nameless = InteractionProps {
        is_master_admin: true,
        ..InteractionProps::root()
    };
    assert_eq!(describe_actor_for_audit(&nameless), "master admin unknown");
    let user = InteractionProps {
        user_id: Some(ADMIN.to_string()),
        ..InteractionProps::root()
    };
    assert_eq!(describe_actor_for_audit(&user), format!("user {ADMIN}"));
    assert_eq!(
        describe_actor_for_audit(&InteractionProps::root()),
        "OneUptime"
    );

    // A license is named by its id, its company and its masked key.
    let license = object(json!({
        "_id": "a1000000-0000-4000-8000-000000000001",
        "companyName": "  Acme  ",
        "licenseKey": "abcd12345678",
    }));
    assert_eq!(
        describe_license_for_audit(&license),
        "a1000000-0000-4000-8000-000000000001 (Acme, key abcd••••5678)"
    );
    let bare = object(json!({"companyName": "   ", "licenseKey": ""}));
    assert_eq!(
        describe_license_for_audit(&bare),
        "unknown id (no company name, key no key)"
    );
    let spaces = object(json!({"licenseKey": "   "}));
    assert_eq!(
        describe_license_for_audit(&spaces),
        "unknown id (no company name, key ••••••••)"
    );
}

/// A license as a delete or an update reads it before it is made.
fn before() -> PgRow {
    object(json!({
        "_id": "a1000000-0000-4000-8000-000000000001",
        "companyName": "Acme",
        "email": "ada@example.com",
        "licenseKey": "abcd12345678",
        "expiresAt": "2027-01-15T10:00:00+00:00",
        "annualContractValue": null,
        "isEvaluationLicense": true,
        "canBeWhiteLabelled": false,
        "userLimit": 10,
        "otherContactEmails": "bo@example.com",
    }))
}

#[test]
fn lines_say_what_was_issued_changed_and_deleted_as_nodes_do() {
    let license = before();
    assert_eq!(
        build_license_issued_audit_line(&license, &admin()),
        format!(
            "Enterprise license a1000000-0000-4000-8000-000000000001 (Acme, key abcd••••5678), expiring 2027-01-15, issued by master admin {ADMIN}."
        )
    );
    assert_eq!(
        build_license_deleted_audit_line(&license, &InteractionProps::root()),
        "Enterprise license a1000000-0000-4000-8000-000000000001 (Acme, key abcd••••5678), expiring 2027-01-15, deleted by OneUptime."
    );

    // Every audited column, in the model's order, whatever order it was written in.
    let written = object(json!({
        "otherContactEmails": "cy@example.com",
        "currentUserCount": 7,
        "userLimit": 20,
        "canBeWhiteLabelled": false,
        "isEvaluationLicense": false,
        "annualContractValue": 5000,
        "expiresAt": "2027-01-15T22:00:00.000Z",
        "licenseKey": " wxyz98765432 ",
        "email": "bo@example.com",
        "companyName": "Acme Corp",
    }));
    assert_eq!(
        audited_columns_written(&written),
        [
            "companyName",
            "email",
            "licenseKey",
            "expiresAt",
            "annualContractValue",
            "isEvaluationLicense",
            "canBeWhiteLabelled",
            "userLimit",
            "otherContactEmails"
        ]
    );
    assert_eq!(
        audited_columns_written(&written),
        ENTERPRISE_LICENSE_AUDITED_COLUMNS
    );
    // What is the same (the same day, the same text) is left out; the
    // addresses only said to have changed.
    assert_eq!(
        build_license_updated_audit_line(&license, &written, &admin()),
        Some(format!(
            "Enterprise license a1000000-0000-4000-8000-000000000001 (Acme, key abcd••••5678) changed by master admin {ADMIN}: companyName Acme -> Acme Corp; email changed; licenseKey abcd••••5678 -> wxyz••••5432; annualContractValue none -> 5000; isEvaluationLicense true -> false; userLimit 10 -> 20; otherContactEmails changed."
        ))
    );
    let expiry = object(json!({"expiresAt": "2027-03-01", "userLimit": null}));
    assert_eq!(
        build_license_updated_audit_line(&license, &expiry, &InteractionProps::root()),
        Some(
            "Enterprise license a1000000-0000-4000-8000-000000000001 (Acme, key abcd••••5678) changed by OneUptime: expiresAt 2027-01-15 -> 2027-03-01; userLimit 10 -> none."
                .to_string()
        )
    );
    // An expiry written as nothing is none.
    let cleared = object(json!({"expiresAt": null}));
    assert_eq!(
        build_license_updated_audit_line(&license, &cleared, &InteractionProps::root()),
        Some(
            "Enterprise license a1000000-0000-4000-8000-000000000001 (Acme, key abcd••••5678) changed by OneUptime: expiresAt 2027-01-15 -> none."
                .to_string()
        )
    );
    // Writing what is there already tells nothing.
    let same = object(json!({"companyName": " Acme ", "userLimit": "10", "currentUserCount": 3}));
    assert_eq!(
        build_license_updated_audit_line(&license, &same, &admin()),
        None
    );
    assert!(audited_columns_written(&object(json!({"currentUserCount": 3}))).is_empty());
}

#[test]
fn the_enterprise_module_registers_the_hooks_once() -> TestResult {
    let mut registry = PgHookRegistry::new();
    OneUptimeEnterprise::default().register_model_hooks(&mut registry)?;
    assert_eq!(
        registry.table_names(),
        [
            "BillingInvoice",
            "BillingPaymentMethod",
            ENTERPRISE_LICENSE_TABLE,
            "GlobalConfig",
            "Monitor",
            "Project",
            "ProjectSCIM",
            "StatusPage",
            "StatusPageSCIM",
            "StatusPageSubscriber",
            "TeamMember",
            "TelemetryIngestionKey",
        ]
    );
    assert!(matches!(
        register_model_hooks(&mut registry),
        Err(HookRegistryError::AlreadyRegistered("EnterpriseLicense"))
    ));
    Ok(())
}

/// The audit lines the hooks tell.
type Lines = Arc<Mutex<Vec<String>>>;

/// A `PgService` on `pool` that runs `hooks`.
fn service_with(pool: &PgPool, hooks: PgHookRegistry) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )
}

/// A `PgService` on `pool` that runs the hooks, and the lines they tell.
fn service(pool: &PgPool) -> TestResult<(PgService, Lines)> {
    let (license_hooks, lines) = EnterpriseLicenseHooks::kept();
    let mut hooks = PgHookRegistry::new();
    hooks.register(ENTERPRISE_LICENSE_TABLE, Arc::new(license_hooks))?;
    Ok((service_with(pool, hooks), lines))
}

/// The stored license `id`.
async fn stored(service: &PgService, id: Uuid) -> TestResult<PgRow> {
    let select = object(json!({
        "_id": true,
        "companyName": true,
        "licenseKey": true,
        "otherContactEmails": true,
        "isLicenseEmailPending": true,
        "customerNotifiedExpiresAt": true,
        "currentUserCount": true,
    }));
    let table = ou_db_pg::find_table(ENTERPRISE_LICENSE_TABLE).ok_or("no such table")?;
    let row = service
        .find_one_by_id(table, id, Some(&select), &InteractionProps::root())
        .await?;
    Ok(row.ok_or("the license is not stored")?)
}

fn id_of(row: &PgRow) -> TestResult<Uuid> {
    Ok(Uuid::parse_str(
        row.get("_id").and_then(Value::as_str).ok_or("no id")?,
    )?)
}

#[tokio::test]
async fn a_license_is_created_as_nodes_service_creates_it() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (service, lines) = service(&pool)?;
    let table = ou_db_pg::find_table(ENTERPRISE_LICENSE_TABLE).ok_or("no such table")?;

    // No key: one from the server's random source. Its contacts kept as one
    // list, an email owed, and no expiry told yet.
    let made = service
        .create(
            table,
            object(json!({
                "companyName": "Acme",
                "expiresAt": "2027-01-15T10:00:00.000Z",
                "otherContactEmails": "Bo@Example.com; cy@example.com, bo@example.com",
                "customerNotifiedExpiresAt": "2026-12-01T00:00:00.000Z",
            })),
            &admin(),
            Vec::new(),
        )
        .await?;
    let row = stored(&service, id_of(&made.record)?).await?;
    let key = row["licenseKey"].as_str().ok_or("no key")?;
    assert_eq!(key.len(), 64);
    assert!(key.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(
        row["otherContactEmails"],
        json!("bo@example.com, cy@example.com")
    );
    assert_eq!(row["isLicenseEmailPending"], json!(true));
    assert_eq!(row["customerNotifiedExpiresAt"], json!(null));
    assert_eq!(
        lines.lock().as_slice(),
        [format!(
            "Enterprise license {} (Acme, key {}), expiring 2027-01-15, issued by master admin {ADMIN}.",
            id_of(&row)?,
            mask_license_key(key)
        )]
    );

    // A key typed in is kept, trimmed; an email nobody wants is not owed;
    // no contacts are none.
    let typed = service
        .create(
            table,
            object(json!({
                "companyName": "Bo's",
                "expiresAt": "2027-02-01T00:00:00.000Z",
                "licenseKey": "  typed-key-0001  ",
                "otherContactEmails": " ",
                "isLicenseEmailPending": false,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let row = stored(&service, id_of(&typed.record)?).await?;
    assert_eq!(row["licenseKey"], json!("typed-key-0001"));
    assert_eq!(row["otherContactEmails"], json!(null));
    assert_eq!(row["isLicenseEmailPending"], json!(false));
    assert_eq!(
        lines.lock().last().cloned(),
        Some(format!(
            "Enterprise license {} (Bo's, key type••••0001), expiring 2027-02-01, issued by OneUptime.",
            id_of(&row)?
        ))
    );

    // Contacts that are no addresses refuse the create.
    let refused = service
        .create(
            table,
            object(json!({
                "companyName": "Cy",
                "expiresAt": "2027-02-01T00:00:00.000Z",
                "otherContactEmails": "cy at example",
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await;
    assert!(matches!(
        refused,
        Err(DbError::BadData(message)) if message == format!("{OTHER_CONTACTS_REFUSED} These are not email addresses: cy, at, example.")
    ));
    assert_eq!(lines.lock().len(), 2);

    // The hooks the Enterprise module registers, which only log their
    // lines, do the same on a server.
    let mut registered = PgHookRegistry::new();
    OneUptimeEnterprise::default().register_model_hooks(&mut registered)?;
    let served = service_with(&pool, registered);
    let issued = served
        .create(
            table,
            object(json!({"companyName": "Served", "expiresAt": "2027-03-01T00:00:00.000Z"})),
            &admin(),
            Vec::new(),
        )
        .await?;
    let row = stored(&served, id_of(&issued.record)?).await?;
    assert_eq!(row["licenseKey"].as_str().map(str::len), Some(64));
    assert_eq!(row["isLicenseEmailPending"], json!(true));
    Ok(())
}

#[tokio::test]
async fn a_license_is_changed_and_deleted_as_nodes_service_does_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (service, lines) = service(&pool)?;
    let table = ou_db_pg::find_table(ENTERPRISE_LICENSE_TABLE).ok_or("no such table")?;
    let made = service
        .create(
            table,
            object(json!({
                "companyName": "Acme",
                "expiresAt": "2027-01-15T10:00:00.000Z",
                "licenseKey": "abcd12345678",
                "userLimit": 10,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let id = id_of(&made.record)?;
    lines.lock().clear();

    // Its terms: what each was, and is, told.
    let changed = service
        .update_one_by_id(
            table,
            id,
            object(json!({
                "companyName": "Acme Corp",
                "userLimit": 25,
                "otherContactEmails": "Cy@Example.com",
            })),
            None,
            &admin(),
        )
        .await?;
    assert_eq!(changed, 1);
    let row = stored(&service, id).await?;
    assert_eq!(row["otherContactEmails"], json!("cy@example.com"));
    assert_eq!(
        lines.lock().as_slice(),
        [format!(
            "Enterprise license {id} (Acme, key abcd••••5678) changed by master admin {ADMIN}: companyName Acme -> Acme Corp; userLimit 10 -> 25; otherContactEmails changed."
        )]
    );

    // Clearing the contacts writes none; the license server's bookkeeping
    // tells nothing.
    service
        .update_one_by_id(
            table,
            id,
            object(json!({"otherContactEmails": ""})),
            None,
            &InteractionProps::root(),
        )
        .await?;
    assert_eq!(
        stored(&service, id).await?["otherContactEmails"],
        json!(null)
    );
    service
        .update_one_by_id(
            table,
            id,
            object(json!({"currentUserCount": 4})),
            None,
            &InteractionProps::root(),
        )
        .await?;
    assert_eq!(stored(&service, id).await?["currentUserCount"], json!(4));
    assert_eq!(lines.lock().len(), 2);
    assert_eq!(
        lines.lock().last().cloned(),
        Some(format!(
            "Enterprise license {id} (Acme Corp, key abcd••••5678) changed by OneUptime: otherContactEmails changed."
        ))
    );
    // Contacts that are no addresses refuse the update.
    let refused = service
        .update_one_by_id(
            table,
            id,
            object(json!({"otherContactEmails": 7})),
            None,
            &InteractionProps::root(),
        )
        .await;
    assert_eq!(
        refused,
        Err(DbError::BadData(OTHER_CONTACTS_REFUSED.to_string()))
    );

    // Gone: named once it is.
    let deleted = service.delete_one_by_id(table, id, false, &admin()).await?;
    assert_eq!(deleted, 1);
    assert_eq!(
        lines.lock().last().cloned(),
        Some(format!(
            "Enterprise license {id} (Acme Corp, key abcd••••5678), expiring 2027-01-15, deleted by master admin {ADMIN}."
        ))
    );
    // A delete or an update of no license tells nothing.
    let told = lines.lock().len();
    service
        .delete_one_by_id(table, Uuid::new_v4(), false, &admin())
        .await?;
    service
        .update_one_by_id(
            table,
            Uuid::new_v4(),
            object(json!({"companyName": "Nobody"})),
            None,
            &admin(),
        )
        .await?;
    assert_eq!(lines.lock().len(), told);

    // Exercise PgMarketingEventSink both on a live pool and on a closed pool.
    let sink = PgMarketingEventSink::new(pool.clone());
    sink.enqueue_event(
        "enterprise_license_issued:test-live",
        json!({ "eventType": "enterprise_license_issued" }),
    )
    .await;
    pool.close().await;
    sink.enqueue_event(
        "enterprise_license_issued:test-closed",
        json!({ "eventType": "enterprise_license_issued" }),
    )
    .await;
    Ok(())
}
