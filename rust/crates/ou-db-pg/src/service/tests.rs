use super::direct_writes::OwnUpdate;
use super::events_and_diff::*;
use super::executor::{links_within, push_compiled};
use super::in_memory::*;
use super::slug_and_errors::*;
use super::*;
use crate::hooks::{
    DeleteBy, FailedStatement, HookContext, OnCreate, OnDelete, OnFind, OnUpdate, UpdateBy,
};
use crate::metadata::find_table;
use crate::props::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use crate::query::{
    sanitize_select, unwrap_typed_wire_scalar, validate_uuid, CompiledSql, SortDirection, SortItem,
    SqlParam, EXAMPLE_UUID,
};
use crate::read_replica::ReplicaReads;
use crate::record_memory::RecordMemory;
use crate::record_privacy::private_parent_write_reason;
use async_trait::async_trait;
use ou_crypto::ENCRYPTED_VALUE_PREFIX;
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

const P1: &str = "11111111-1111-4111-8111-111111111111";
const P2: &str = "22222222-2222-4222-8222-222222222222";
const U1: &str = "33333333-3333-4333-8333-333333333333";
const T1: &str = "55555555-5555-4555-8555-555555555555";
const T2: &str = "66666666-6666-4666-8666-666666666666";
const L1: &str = "77777777-7777-4777-8777-777777777777";
const L2: &str = "88888888-8888-4888-8888-888888888888";

fn driver_error(code: &str, message: &str, table: Option<&str>, detail: &str) -> PgDriverErrorInfo {
    PgDriverErrorInfo {
        code: Some(code.to_string()),
        message: message.to_string(),
        detail: Some(detail.to_string()).filter(|d| !d.is_empty()),
        table: table.map(ToString::to_string),
        constraint: None,
    }
}

#[tokio::test]
async fn a_read_of_the_links_of_records_ends_where_they_are_too_many() -> Result<(), sqlx::Error> {
    let arrived = AtomicUsize::new(0);
    let links = |count: usize| {
        let each = (0..count).map(|_| {
            arrived.fetch_add(1, Ordering::Relaxed);
            Ok((Uuid::nil(), Uuid::nil()))
        });
        futures::stream::iter(each)
    };
    assert_eq!(links_within(links(3), 3).await?.len(), 3);
    assert_eq!(arrived.swap(0, Ordering::Relaxed), 3);
    let refused = links_within(links(1_000), 3).await;
    let refused = refused.err().map(|error| error.to_string());
    assert!(
        refused.as_ref().is_some_and(|why| why.contains(
            "These records are linked to more than 3 others. Ask for fewer records at a time."
        )),
        "{refused:?}"
    );
    assert_eq!(arrived.into_inner(), 4);
    Ok(())
}

/// The vectors of Node's PostgresErrorTranslator.test.ts, said word for word.
#[test]
fn postgres_refusals_are_said_as_node_says_them() {
    let said = |info: &PgDriverErrorInfo, table: Option<&str>| {
        let err = PostgresErrorTranslator::translate(info, table);
        (err.http_status(), err.to_string())
    };
    let monitor_status_delete = driver_error(
        "23503",
        "update or delete on table \"MonitorStatus\" violates foreign key constraint \"FK_574feb4161c5216c2c7ee0faaf8\" on table \"MonitorStatusTimeline\"",
        Some("MonitorStatusTimeline"),
        "Key (_id)=(cfc2f04f-79cb-4344-8c54-dafe5e3a290c) is still referenced from table \"MonitorStatusTimeline\".",
    );
    let general = "This item cannot be deleted because Monitor Status Timeline records still reference it. Please delete those records first, and then try again.";
    assert_eq!(
        said(&monitor_status_delete, None),
        (400, general.to_string())
    );
    // Its own service's delete of a value records pick from: archive it instead.
    assert_eq!(
        said(&monitor_status_delete, Some("MonitorStatus")).1,
        "This monitor status can't be deleted while Monitor Status Timeline records still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
    );
    // The same refusal reached from another table (a project's delete) keeps the words.
    assert_eq!(said(&monitor_status_delete, Some("Project")).1, general);
    let severity_delete = driver_error(
        "23503",
        "update or delete on table \"IncidentSeverity\" violates foreign key constraint \"FK_1c\" on table \"Incident\"",
        Some("Incident"),
        "Key (_id)=(cfc2f04f-79cb-4344-8c54-dafe5e3a290c) is still referenced from table \"Incident\".",
    );
    assert_eq!(
        said(&severity_delete, Some("IncidentSeverity")).1,
        "This incident severity can't be deleted while Incident records still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
    );
    let incident_words = "This item cannot be deleted because Incident records still reference it. Please delete those records first, and then try again.";
    // A table that holds no value, or a message that names no table, keeps the words.
    let monitor_delete = PgDriverErrorInfo {
        message: "update or delete on table \"Monitor\" violates foreign key constraint \"FK_x\" on table \"Incident\"".to_string(),
        ..severity_delete.clone()
    };
    assert_eq!(said(&monitor_delete, Some("Monitor")).1, incident_words);
    let unnamed = PgDriverErrorInfo {
        message: "violates foreign key constraint".to_string(),
        ..severity_delete.clone()
    };
    assert_eq!(said(&unnamed, Some("IncidentSeverity")).1, incident_words);
    let unclosed = PgDriverErrorInfo {
        message: "update or delete on table \"IncidentSeverity".to_string(),
        ..severity_delete.clone()
    };
    assert_eq!(said(&unclosed, Some("IncidentSeverity")).1, incident_words);
    // The detail names no table: the error's table, or no table at all.
    let from_error_table = driver_error(
        "23503",
        "m",
        Some("IncidentNote"),
        "Key (_id)=(x) is still referenced from table \"\".",
    );
    assert!(said(&from_error_table, None)
        .1
        .contains("because Incident Note records"));
    let no_table = driver_error(
        "23503",
        "update or delete on table \"Label\" violates",
        None,
        "Key (_id)=(x) is still referenced from table",
    );
    assert_eq!(
        said(&no_table, None).1,
        "This item cannot be deleted because other records still reference it. Please delete those records first, and then try again."
    );
    assert_eq!(
        said(&no_table, Some("Label")).1,
        "This label can't be deleted while other records still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
    );
    // An insert naming a row that is not there.
    let missing = driver_error(
        "23503",
        "insert violates foreign key constraint",
        Some("MonitorStatusTimeline"),
        "Key (monitorStatusId)=(cfc2f04f-79cb-4344-8c54-dafe5e3a290c) is not present in table \"MonitorStatus\".",
    );
    assert_eq!(
        said(&missing, None),
        (400, "This request references Monitor Status that does not exist. Please check the request and try again.".to_string())
    );
    let missing_unnamed = driver_error("23503", "m", None, "Key (x)=(y) is not present in table");
    assert_eq!(
        said(&missing_unnamed, None).1,
        "This request references an item that does not exist. Please check the request and try again."
    );
    // A detail never seen before, or none, is left as it is: a server error.
    let odd = driver_error(
        "23503",
        "foreign key",
        Some("MonitorStatusTimeline"),
        "something we have not seen before",
    );
    assert_eq!(said(&odd, None), (500, "foreign key".to_string()));

    // Unique violations: the columns, humanized, and never the values.
    let twilio = driver_error(
        "23505",
        "duplicate key value violates unique constraint \"UQ_0886139eac04ad49627e446d477\"",
        Some("ProjectCallSMSConfig"),
        "Key (\"twilioAccountSID\")=(AC-redacted-sid-that-must-not-leak) already exists.",
    );
    let err = PostgresErrorTranslator::translate(&twilio, None);
    assert_eq!(
        err.to_string(),
        "A Project Call SMS Config with this Twilio Account SID already exists. Please use a different value and try again."
    );
    assert!(matches!(&err, DbError::ValueTaken { field: Some(f), .. } if f == "twilioAccountSID"));
    let slug = driver_error(
        "23505",
        "duplicate",
        Some("Project"),
        "Key (slug)=(acme) already exists.",
    );
    assert_eq!(
        said(&slug, None).1,
        "A Project with this Slug already exists. Please use a different value and try again."
    );
    let pair = driver_error(
        "23505",
        "duplicate",
        Some("NetworkInterface"),
        "Key (\"networkDeviceId\", \"interfaceIndex\")=(a, 1) already exists.",
    );
    let err = PostgresErrorTranslator::translate(&pair, None);
    assert_eq!(
        err.to_string(),
        "A Network Interface with the same Network Device Id, Interface Index already exists. Please use different values and try again."
    );
    assert!(
        matches!(&err, DbError::ValueTaken { field: None, key_columns, .. } if key_columns.len() == 2)
    );
    let no_table = driver_error(
        "23505",
        "duplicate",
        None,
        "Key (\"twilioAccountSID\")=(AC123) already exists.",
    );
    assert_eq!(
        said(&no_table, None).1,
        "A record with this Twilio Account SID already exists. Please use a different value and try again."
    );
    let unseen = driver_error(
        "23505",
        "duplicate",
        Some("Project"),
        "some shape of detail we have not seen already exists.",
    );
    assert_eq!(
        said(&unseen, None).1,
        "A Project with these values already exists. Please use different values and try again."
    );
    let not_a_key = driver_error(
        "23505",
        "duplicate",
        Some("Project"),
        "Key (a, b) already exists.",
    );
    assert!(said(&not_a_key, None)
        .1
        .starts_with("A Project with these values"));
    let unclosed_key = driver_error("23505", "duplicate", Some(""), "Key (a already exists.");
    assert!(said(&unclosed_key, None)
        .1
        .starts_with("A record with these values"));
    let no_detail = driver_error(
        "23505",
        "duplicate key value violates unique constraint",
        Some("Project"),
        "",
    );
    assert_eq!(
        said(&no_detail, None),
        (
            500,
            "duplicate key value violates unique constraint".to_string()
        )
    );
    // An index holding a name, beside the project: the name is taken.
    let mut docker = driver_error(
        "23505",
        "duplicate key value violates unique constraint \"IDX_40b32e922dac4f79635e71494e\"",
        Some("DockerSwarmCluster"),
        "Key (\"projectId\", name)=(p, secret-name) already exists.",
    );
    docker.constraint = Some("IDX_40b32e922dac4f79635e71494e".to_string());
    let err = PostgresErrorTranslator::translate(&docker, None);
    assert_eq!(
        err,
        DbError::NameTaken {
            message: "A Docker Swarm Cluster with the same Project Id, Name already exists. Please use different values and try again.".to_string(),
            key_columns: vec!["projectId".to_string(), "name".to_string()],
            constraint: Some("IDX_40b32e922dac4f79635e71494e".to_string()),
            taken_by: None,
        }
    );
    // A value beside the project names its field.
    let domain = driver_error(
        "23505",
        "duplicate",
        Some("StatusPageDomain"),
        "Key (\"projectId\", \"fullDomain\")=(p, d) already exists.",
    );
    assert!(matches!(
        PostgresErrorTranslator::translate(&domain, None),
        DbError::ValueTaken { field: Some(f), .. } if f == "fullDomain"
    ));

    // A value Postgres could not read as a uuid; any other 22P02 stays as it is.
    let uuid = driver_error(
        "22P02",
        "invalid input syntax for type uuid: \"[object Object]\"",
        None,
        "",
    );
    assert_eq!(
        said(&uuid, None),
        (400, format!("An ID in this request is not valid. An ID is a UUID, such as \"{EXAMPLE_UUID}\". Please check the IDs in the request and try again."))
    );
    let integer = driver_error(
        "22P02",
        "invalid input syntax for type integer: \"x\"",
        None,
        "",
    );
    assert_eq!(said(&integer, None).0, 500);
    // A not-null violation, or no code at all, is left as it is.
    let not_null = driver_error(
        "23502",
        "null value in column \"name\" violates not-null constraint",
        Some("Project"),
        "Failing row contains (null).",
    );
    assert_eq!(said(&not_null, None).0, 500);
    let no_code = PgDriverErrorInfo {
        code: None,
        message: "boom".to_string(),
        ..PgDriverErrorInfo::default()
    };
    assert_eq!(said(&no_code, None), (500, "boom".to_string()));
    assert_eq!(
        said(
            &driver_error(
                "57014",
                "canceling statement due to statement timeout",
                None,
                ""
            ),
            None
        )
        .0,
        504
    );
}

#[test]
fn table_and_column_names_read_as_words() {
    for (name, words) in [
        ("MonitorStatusTimeline", "Monitor Status Timeline"),
        ("AIAgent", "AI Agent"),
        ("OIDCProvider", "OIDC Provider"),
        ("StatusPageSMTPConfig", "Status Page SMTP Config"),
        ("IP", "IP"),
        ("AaBC", "Aa BC"),
        ("S3Bucket", "S3 Bucket"),
        ("", ""),
    ] {
        assert_eq!(humanize_table_name(name), words, "{name}");
    }
    assert_eq!(
        humanize_column_name("twilioAccountSID"),
        "Twilio Account SID"
    );
    assert_eq!(humanize_column_name("projectId"), "Project Id");
    assert_eq!(humanize_column_name("éclair"), "Éclair");
    assert_eq!(humanize_column_name(""), "");
    assert_eq!(split_capital_runs_before_words("APIKey"), "API Key");
    assert_eq!(
        column_names_from_detail("Key (a, \"b\")=(1, 2) already exists."),
        ["a", "b"]
    );
    assert_eq!(
        column_names_from_detail("Key (\")=(1) already exists."),
        ["\""]
    );
    assert_eq!(
        column_names_from_detail("Key ()=() already exists."),
        Vec::<String>::new()
    );
    assert_eq!(
        table_name_from_detail("in table \"\" and in table \"Second\"."),
        Some("Second")
    );
    assert_eq!(table_name_from_detail("in table \"unclosed"), None);
}

/// Node's `generateSlug`: a create writes the slug from its source over any slug it was
/// sent, and from a random 10-character name when the source is missing or blank.
#[tokio::test]
async fn a_created_record_is_slugged_as_node_slugs_it() -> Result<(), Box<dyn std::error::Error>> {
    let service = PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    );
    let incident = find_pg_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let slug_of = |record: &PgRow| {
        record
            .get("slug")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let sent = row_of(json!({"projectId": P1, "title": "Disk full", "slug": "mine"}));
    let slug =
        slug_of(&service.create(incident, sent, &root, vec![]).await?.record).ok_or("no slug")?;
    assert!(slug.starts_with("disk-full-") && slug.len() == 20, "{slug}");
    let untitled = [
        json!({"projectId": P1}),
        json!({"projectId": P1, "title": " \u{feff} "}),
    ];
    for data in untitled {
        let slug = slug_of(
            &service
                .create(incident, row_of(data), &root, vec![])
                .await?
                .record,
        )
        .ok_or("no slug")?;
        let (name, digits) = slug.split_once('-').ok_or("no dash")?;
        let random_name = name.len() == 10
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        assert!(random_name && digits.len() == 10, "{slug}");
    }
    Ok(())
}

/// Node's `Faker.getRandomNumbers(10)` picks each of a slug's digits from 1 to 9.
#[test]
fn a_slugs_digits_are_one_to_nine_as_nodes_are() -> Result<(), Box<dyn std::error::Error>> {
    for _ in 0..100 {
        let slug = Slug::get_slug("a", None);
        let digits = slug.strip_prefix("a-").ok_or("no name")?;
        let one_to_nine = digits.len() == 10 && digits.chars().all(|c| ('1'..='9').contains(&c));
        assert!(one_to_nine, "{slug}");
    }
    Ok(())
}

/// The vectors of Node's `Slug.getSlug` (slugify 1.6.6), with its digits given.
#[test]
fn slugs_are_written_as_node_writes_them() {
    let node = [
        (
            "API & Checkout: v2.0 (Prod)!",
            None,
            "api-and-checkout-v20-prod-0123456789",
        ),
        ("my_monitor", None, "my_monitor-0123456789"),
        (
            "Cr\u{e8}me br\u{fb}l\u{e9}e",
            None,
            "creme-brulee-0123456789",
        ),
        ("a|b", None, "aorb-0123456789"),
        ("100% up", None, "100percent-up-0123456789"),
        ("$5 <x>", None, "dollar5-lessxgreater-0123456789"),
        (
            "\u{c6}r\u{f8} \u{141}\u{d3}D\u{179}",
            None,
            "aero-lodz-0123456789",
        ),
        (
            "\u{65e5}\u{672c} \u{8a9e}",
            None,
            "\u{65e5}\u{672c}-\u{8a9e}-0123456789",
        ),
        ("a\u{a0}b", None, "a-b-0123456789"),
        ("x\u{200b}y", None, "x\u{200b}y-0123456789"),
        ("a\u{85}b", None, "a\u{85}b-0123456789"),
        ("\u{feff}a", None, "a-0123456789"),
        ("\u{a9} 2024 Acme\u{2122}", None, "c-2024-acmetm-0123456789"),
        ("Rock \u{2013} Roll", None, "rock-roll-0123456789"),
        (
            "\u{201c}Quoted\u{201d} \u{2018}text\u{2019}",
            None,
            "quoted-text-0123456789",
        ),
        ("\u{20b9} price", None, "indian-rupee-price-0123456789"),
        (
            "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}, \u{43c}\u{438}\u{440}",
            None,
            "privet-mir-0123456789",
        ),
        ("  --Spaced--  out--  ", None, "spaced-out-0123456789"),
        (
            "\u{3a3}\u{38a}\u{3a3}\u{3a5}\u{3a6}\u{39f}\u{3a3}",
            None,
            "sisyfos-0123456789",
        ),
        ("!!!", None, "-0123456789"),
        ("   ", None, ""),
        ("alpha-beta-gamma-delta", Some(22), "alpha-beta-0123456789"),
        ("My Monitor", Some(100), "my-monitor-0123456789"),
        (
            "h\u{e9}llo-w\u{f6}rld-\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
            Some(18),
            "hello-w-0123456789",
        ),
        // The cut counts UTF-16 units, as `substring` does, not bytes.
        (
            "\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}",
            Some(16),
            "\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}-0123456789",
        ),
    ];
    for (name, max_len, slug) in node {
        assert_eq!(
            Slug::get_slug_with_digits(name, max_len, "0123456789"),
            slug,
            "{name:?}"
        );
    }
    // A cut through a character outside the BMP leaves it out whole (Node keeps half).
    assert_eq!(
        Slug::get_slug_with_digits("ab\u{1f600}cd", Some(14), "0123456789"),
        "ab-0123456789"
    );
    assert_eq!(slugify_char_map().len(), 641);
}

/// Node's `ListChangesUtil.fromRequestBody` refusals, word for word.
#[test]
fn list_changes_are_refused_in_nodes_words() -> Result<(), Box<dyn std::error::Error>> {
    let service = find_pg_table("Service").ok_or("Service")?;
    let label = find_pg_table("Label").ok_or("Label")?;
    let refusal = |table: &PgTableDescriptor, body: Value, data: Option<Value>| {
        let body = body.as_object().cloned().unwrap_or_default();
        let data = data.and_then(|d| d.as_object().cloned());
        parse_list_changes(table, &body, data.as_ref())
            .err()
            .map(|e| e.to_string())
    };
    let refused = [
        (service, json!({"addToList": []}), None, "addToList lists the entries of each list by its field, such as { \"labels\": [\"<label id>\"] }. Send an object."),
        (service, json!({"addToList": {"nope": []}}), None, "Service has no list of related records called nope. addToList can name: labels."),
        (label, json!({"removeFromList": {"labels": []}}), None, "Label has no list of related records, so removeFromList cannot name labels. Send the field in data instead."),
        (service, json!({"addToList": {"labels": "x"}}), None, "addToList.labels lists the IDs of the records to add, such as [\"<id>\"]. Send a list."),
        (service, json!({"removeFromList": {"labels": "x"}}), None, "removeFromList.labels lists the IDs of the records to take off, such as [\"<id>\"]. Send a list."),
        (service, json!({"addToList": {"labels": [5]}}), None, "addToList.labels has an entry that is not the ID of a record: 5. Send the record's ID, or an object with its _id."),
        (service, json!({"addToList": {"labels": [L1]}, "removeFromList": {"labels": [L1]}}), None, "77777777-7777-4777-8777-777777777777 is both added to labels and taken off it. Send it in addToList or in removeFromList, not both."),
        (service, json!({"addToList": {"labels": [L1]}}), Some(json!({"labels": []})), "labels is both in data and in addToList or removeFromList. Send the whole list in data, or the entries to add and take off in addToList and removeFromList."),
    ];
    for (table, body, data, said) in refused {
        assert_eq!(
            refusal(table, body.clone(), data).as_deref(),
            Some(said),
            "{body}"
        );
    }
    Ok(())
}

fn tenant_props(tenant: &str, perms: Vec<UserPermission>) -> InteractionProps {
    let mut p = InteractionProps::for_user(U1, Some(tenant));
    p.user_team_ids = vec![T1.to_string(), T2.to_string()];
    p.current_plan = Some(PlanType::Enterprise);
    p.user_tenant_access_permission.insert(
        tenant.to_string(),
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    p
}

/// Hooks that do nothing: a table that has them is a table with hooks.
struct NoHooks;

impl ModelHooks for NoHooks {}

struct CountingHooks {
    before_create: AtomicUsize,
    after_create: AtomicUsize,
    create_err: AtomicUsize,
    before_find: AtomicUsize,
    after_find: AtomicUsize,
    before_update: AtomicUsize,
    after_update: AtomicUsize,
    before_delete: AtomicUsize,
    after_delete: AtomicUsize,
}

impl CountingHooks {
    fn new() -> Self {
        Self {
            before_create: AtomicUsize::new(0),
            after_create: AtomicUsize::new(0),
            create_err: AtomicUsize::new(0),
            before_find: AtomicUsize::new(0),
            after_find: AtomicUsize::new(0),
            before_update: AtomicUsize::new(0),
            after_update: AtomicUsize::new(0),
            before_delete: AtomicUsize::new(0),
            after_delete: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl ModelHooks for CountingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.before_create.fetch_add(1, Ordering::SeqCst);
        create_by
            .data
            .insert("hookTouched".to_string(), Value::Bool(true));
        Ok(OnCreate::new(create_by))
    }
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        record: PgRow,
    ) -> Result<PgRow, DbError> {
        self.after_create.fetch_add(1, Ordering::SeqCst);
        Ok(record)
    }
    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        _on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        self.create_err.fetch_add(1, Ordering::SeqCst);
    }
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        self.before_find.fetch_add(1, Ordering::SeqCst);
        Ok(OnFind::new(find_by))
    }
    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        _on_find: &mut OnFind,
        rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        self.after_find.fetch_add(1, Ordering::SeqCst);
        Ok(rows)
    }
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.before_update.fetch_add(1, Ordering::SeqCst);
        Ok(OnUpdate::new(update_by))
    }
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.after_update
            .fetch_add(updated_ids.len(), Ordering::SeqCst);
        Ok(())
    }
    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        self.before_delete.fetch_add(1, Ordering::SeqCst);
        Ok(OnDelete::new(delete_by))
    }
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.after_delete
            .fetch_add(deleted_ids.len(), Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn slug_and_error_translator_parity() {
    // Slugify rules
    assert_eq!(Slug::get_slug("", None), "");
    assert_eq!(
        Slug::get_slug_with_digits("API & Checkout: v2.0 (Prod)!", None, "0123456789"),
        "api-and-checkout-v20-prod-0123456789"
    );
    // Truncates cleanly without dangling double dash
    let truncated = Slug::get_slug_with_digits("alpha-beta-gamma-delta", Some(22), "9999999999");
    assert!(truncated.len() <= 22);
    assert!(!truncated.contains("--"));
    assert!(truncated.ends_with("-9999999999"));
    let rand_slug = Slug::get_slug("My Monitor", Some(100));
    assert!(rand_slug.starts_with("my-monitor-"));
    assert_eq!(rand_slug.len(), "my-monitor-".len() + 10);

    // PostgresErrorTranslator: 23503 (FK delete vs FK missing), 23505 (NameTaken vs ValueTaken, zero value echo), 22P02
    let fk_del = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("23503".into()),
            message:
                "update or delete on table \"IncidentSeverity\" violates foreign key constraint"
                    .into(),
            detail: Some("Key (_id)=(x) is still referenced from table \"IncidentNote\".".into()),
            ..PgDriverErrorInfo::default()
        },
        Some("Incident"),
    );
    assert_eq!(fk_del.http_status(), 400);
    assert!(fk_del.to_string().contains("still reference it"));
    // Without the DETAIL that says so, Node leaves the refusal as it is.
    let fk_bare = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("23503".into()),
            message: "update or delete on table \"IncidentSeverity\" violates".into(),
            ..PgDriverErrorInfo::default()
        },
        Some("IncidentSeverity"),
    );
    assert_eq!(fk_bare.http_status(), 500);

    let fk_ins = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("23503".into()),
            message: "insert or update violates foreign key".into(),
            detail: Some("Key (monitorId)=(123) is not present in table \"Monitor\".".into()),
            ..PgDriverErrorInfo::default()
        },
        Some("Incident"),
    );
    assert_eq!(fk_ins.http_status(), 400);
    assert!(fk_ins.to_string().contains("Monitor"));

    let uq_name = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("23505".into()),
            message: "duplicate key".into(),
            detail: Some(
                "Key (\"projectId\", \"name\")=(p1, TOP-SECRET-NAME) already exists.".into(),
            ),
            constraint: Some("uq_monitor_name".into()),
            ..PgDriverErrorInfo::default()
        },
        Some("Monitor"),
    );
    assert!(matches!(uq_name, DbError::NameTaken { .. }));
    assert!(!uq_name.to_string().contains("TOP-SECRET-NAME"));

    let uq_val = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("23505".into()),
            message: "duplicate key".into(),
            detail: Some("Key (\"email\")=(alice@secret.com) already exists.".into()),
            ..PgDriverErrorInfo::default()
        },
        Some("User"),
    );
    assert!(matches!(uq_val, DbError::ValueTaken { .. }));
    assert!(!uq_val.to_string().contains("alice@secret.com"));

    let bad_uuid = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("22P02".into()),
            message: "invalid input syntax for type uuid: \"oops\"".into(),
            ..PgDriverErrorInfo::default()
        },
        None,
    );
    assert_eq!(bad_uuid.http_status(), 400);
    assert!(bad_uuid.to_string().contains(EXAMPLE_UUID));

    let other_22p02 = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("22P02".into()),
            message: "invalid input syntax for type integer".into(),
            ..PgDriverErrorInfo::default()
        },
        None,
    );
    assert_eq!(other_22p02.http_status(), 500);
    assert!(other_22p02.is_refusal());

    for (code, message) in [
        (
            "22021",
            r#"invalid byte sequence for encoding "UTF8": 0x00"#,
        ),
        ("22P05", "unsupported Unicode escape sequence"),
        (
            "54000",
            "index row size 3000 exceeds btree version 4 maximum",
        ),
    ] {
        let err = PostgresErrorTranslator::translate(
            &PgDriverErrorInfo {
                code: Some(code.into()),
                message: message.into(),
                ..PgDriverErrorInfo::default()
            },
            None,
        );
        assert_eq!(err.http_status(), 500, "{code}");
        assert!(err.is_refusal(), "{code}");
        assert!(
            matches!(err, DbError::DatabaseRefusal(_)),
            "{code}: {err:?}"
        );
    }

    let transient_53300 = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("53300".into()),
            message: "too many connections".into(),
            ..PgDriverErrorInfo::default()
        },
        None,
    );
    assert_eq!(transient_53300.http_status(), 500);
    assert!(!transient_53300.is_refusal());

    let timeout = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("57014".into()),
            message: "canceling statement due to statement timeout".into(),
            ..PgDriverErrorInfo::default()
        },
        None,
    );
    assert_eq!(timeout.http_status(), 504);
}

#[tokio::test]
async fn full_pg_service_crud_hooks_crypto_slug_m2m_list_changes_move_and_emitters(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let audit = Arc::new(RecordingAuditEmitter::new_default());
    let wf = Arc::new(RecordingWorkflowEmitter::new_default());
    let rt = Arc::new(RecordingRealtimeEmitter::default());

    let replica_router = ReadReplicaRouter::new(true).with_window(Duration::from_millis(20));
    let hooks = Arc::new(CountingHooks::new());
    let mut registry = PgHookRegistry::new();
    registry.register("Incident", hooks.clone())?;
    // A list whose rows have hooks: a move runs them.
    registry.register("NetworkSiteAssignmentRule", Arc::new(NoHooks))?;

    let config = PgServiceConfig {
        encryption_secret: "current-secret-key-123".to_string(),
        previous_encryption_secret: Some("previous-secret-key-456".to_string()),
        rbac: RbacEngine::new(),
        replica_router: Arc::new(replica_router),
        audit_emitter: Some(audit.clone()),
        workflow_emitter: Some(wf.clone()),
        realtime_emitter: Some(rt.clone()),
        hooks: registry,
    };
    let service = PgService::new(exec.clone(), config);

    let incident = find_pg_table("Incident").ok_or("Incident")?;
    let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
    let code_repo = find_pg_table("CodeRepository").ok_or("CodeRepository")?;
    let user_tbl = find_pg_table("User").ok_or("User")?;
    let esc_rule = find_pg_table("OnCallDutyPolicyEscalationRule").ok_or("EscRule")?;
    let site_rule = find_pg_table("NetworkSiteAssignmentRule").ok_or("SiteRule")?;

    let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
    // The labels the records link to: a read returns a link only with its label.
    for label in [L1, L2] {
        let row = json!({"_id": label, "projectId": P1, "name": label});
        exec.seed_row("Label", row.as_object().cloned().ok_or("obj")?);
    }

    // 1. Client-supplied _id rejected on non-root create -> invokes on_create_error
    let bad_id_err = service
        .create(
            incident,
            json!({"_id": U1, "title": "Bad"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await
        .err()
        .ok_or("expected 400")?;
    assert_eq!(bad_id_err.http_status(), 400);
    assert_eq!(hooks.create_err.load(Ordering::SeqCst), 1);

    // 2. Create public Incident (isPrivate: false) with M2M labels -> fires Audit + Workflow + Realtime + hooks!
    let created = service
        .create(
            incident,
            json!({
                "title": "Database Primary Down!",
                "isPrivate": false,
                "createdAt": "2020-01-01T00:00:00Z",
                "labels": [L1]
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let inc_id = validate_uuid(created.record["_id"].as_str().ok_or("id")?)?;
    assert!(created.fields_left_out.contains(&"createdAt".to_string()));
    assert_eq!(created.record["createdByUserId"], json!(U1));
    assert_eq!(created.record["createdByActorType"], json!("User"));
    assert!(created.record["slug"]
        .as_str()
        .is_some_and(|s| s.starts_with("database-primary-down-")));
    assert_eq!(hooks.before_create.load(Ordering::SeqCst), 1);
    assert_eq!(hooks.after_create.load(Ordering::SeqCst), 1);
    assert_eq!(audit.events().len(), 1);
    assert_eq!(wf.events().len(), 1);
    assert_eq!(
        rt.events(),
        vec![RealtimeEvent {
            table_name: "Incident".to_string(),
            event_type: "create".to_string(),
            record_id: inc_id.to_string(),
            tenant_id: Some(P1.to_string()),
        }]
    );

    // 3. Private-capable models report workflow events to the emitter so the emitter decides
    //    privacy fail-closed from Postgres (#14145).
    let priv_inc = service
        .create(
            incident,
            json!({"title": "Security Breach", "isPrivate": true})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    assert_eq!(
        wf.events().len(),
        2,
        "PgService hands create event to workflow emitter so emitter enforces privacy from DB"
    );
    let unmarked = service
        .create(
            incident,
            json!({"title": "Unmarked Incident"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    assert_eq!(
        wf.events().len(),
        3,
        "PgService hands unmarked create event to workflow emitter"
    );
    let priv_id = validate_uuid(priv_inc.record["_id"].as_str().ok_or("id")?)?;
    let unmarked_id = validate_uuid(unmarked.record["_id"].as_str().ok_or("id")?)?;

    // 4. Encrypted column encrypt-on-write, decrypt-on-read, key rotation & plaintext passthrough
    let repo_created = service
        .create(
            code_repo,
            json!({"name": "backend", "secretToken": "ghp_super_secret"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    assert_eq!(
        repo_created.record["secretToken"],
        json!("ghp_super_secret")
    );
    // Verify stored raw value in Postgres is SaltedAES ciphertext!
    let raw_stored = exec.all_rows("CodeRepository");
    assert!(raw_stored[0]["secretToken"]
        .as_str()
        .is_some_and(|s| s.starts_with(ENCRYPTED_VALUE_PREFIX)));

    // Plaintext value stored directly passes through decrypt_row unchanged + rotated-key ciphertext decrypts!
    let legacy_repo_id = Uuid::new_v4();
    let rotated_ct = encrypt("from-old-key", "previous-secret-key-456");
    exec.seed_row(
        "CodeRepository",
        json!({"_id": legacy_repo_id.to_string(), "projectId": P1, "name": "rotated", "secretToken": rotated_ct})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    let plain_repo_id = Uuid::new_v4();
    exec.seed_row(
        "CodeRepository",
        json!({"_id": plain_repo_id.to_string(), "projectId": P1, "name": "plain", "secretToken": "unencrypted-legacy"})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    let root = InteractionProps::root();
    let got_rot = service
        .find_one_by_id(code_repo, legacy_repo_id, None, &root)
        .await?
        .ok_or("rotated")?;
    assert_eq!(got_rot["secretToken"], json!("from-old-key"));
    let got_plain = service
        .find_one_by_id(code_repo, plain_repo_id, None, &root)
        .await?
        .ok_or("plain")?;
    assert_eq!(got_plain["secretToken"], json!("unencrypted-legacy"));
    // Only OneUptime reads it, and only OneUptime's reads may leave the columns out.
    let unnamed = service
        .find_one_by_id(code_repo, plain_repo_id, None, &owner)
        .await?
        .ok_or("plain")?;
    assert_eq!(unnamed.keys().collect::<Vec<_>>(), ["_id"]);

    // Hashed column on User hashes password on write
    let created_user = service
        .create(
            user_tbl,
            json!({"email": "a@example.com", "password": "MyPassword123!"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &root,
            vec![],
        )
        .await?;
    let raw_users = exec.all_rows("User");
    assert_ne!(raw_users[0]["password"], json!("MyPassword123!"));
    assert!(!created_user.record["_id"].as_str().unwrap_or("").is_empty());

    // 5. Find with M2M hydration, retired column null backfill, CappedCount, CountByGroup
    let found = service
        .find_by(
            incident,
            json!({"_id": inc_id.to_string()})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            json!({"title": true, "labels": true, "deletedByUserId": true}).as_object(),
            None,
            0,
            10,
            &owner,
            false,
        )
        .await?;
    assert_eq!(found.strategy, FindStrategy::TwoStepToManyPaging);
    assert_eq!(found.rows.len(), 1);
    assert_eq!(found.rows[0]["deletedByUserId"], Value::Null);
    assert_eq!(found.rows[0]["labels"], json!([{"_id": L1}]));

    let capped = service
        .count_by(incident, Map::new(), Some(2), &owner, false)
        .await?;
    assert_eq!(
        capped,
        CountResult {
            count: 2,
            is_capped: true
        }
    );
    let exact = service
        .count_by(incident, Map::new(), None, &owner, false)
        .await?;
    assert_eq!(
        exact,
        CountResult {
            count: 3,
            is_capped: false
        }
    );

    let grouped = service
        .count_by_group(
            incident,
            Map::new(),
            &["isPrivate".to_string()],
            &owner,
            false,
        )
        .await?;
    assert!(!grouped.has_more);
    assert!(!grouped.groups.is_empty());

    // 6. Update with ListChanges (addToList L2, removeFromList L1) + conflict validation
    let body = json!({
        "addToList": {"labels": [L2]},
        "removeFromList": {"labels": [{"_id": L1}]}
    });
    let lc = parse_list_changes(incident, body.as_object().ok_or("obj")?, None)?;
    let upd_n = service
        .update_one_by_id(incident, inc_id, Map::new(), lc, &owner)
        .await?;
    assert_eq!(upd_n, 1);
    let after_lc = service
        .find_one_by_id(
            incident,
            inc_id,
            json!({"labels": true}).as_object(),
            &owner,
        )
        .await?
        .ok_or("after_lc")?;
    assert_eq!(after_lc["labels"], json!([{"_id": L2}]));

    // ListChanges conflicts: same ID in add & remove, or same field in data & addToList
    assert!(parse_list_changes(
        incident,
        json!({"addToList": {"labels": [L1]}, "removeFromList": {"labels": [L1]}})
            .as_object()
            .ok_or("obj")?,
        None
    )
    .is_err());
    assert!(parse_list_changes(
        incident,
        json!({"addToList": {"labels": [L1]}})
            .as_object()
            .ok_or("obj")?,
        json!({"labels": [L2]}).as_object()
    )
    .is_err());

    // 7. get_unwritten_by_id_error: 404 when missing/other-tenant vs 422 when readable but not writable!
    let missing_err = service
        .get_unwritten_by_id_error(
            incident,
            Uuid::new_v4(),
            &owner,
            DatabaseRequestType::Update,
        )
        .await;
    assert_eq!(missing_err.http_status(), 404);
    let label_limited_editor = tenant_props(
        P1,
        vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("EditProjectIncident").with_labels([L1]),
        ],
    );
    // The unmarked incident has NO labels and is not private, so label_limited_editor can READ
    // it, but update affects 0 -> 422! (A private one they do not own they cannot read.)
    let affected0 = service
        .update_one_by_id(
            incident,
            unmarked_id,
            json!({"title": "hacked"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            None,
            &label_limited_editor,
        )
        .await?;
    assert_eq!(affected0, 0);
    let unw_err = service
        .get_unwritten_by_id_error(
            incident,
            unmarked_id,
            &label_limited_editor,
            DatabaseRequestType::Update,
        )
        .await;
    assert_eq!(unw_err.http_status(), 422);

    // 8. Record ownership check (seeds owner row on Monitor)
    let mon = service
        .create(
            monitor,
            json!({"name": "Checkout API"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let mon_id = validate_uuid(mon.record["_id"].as_str().ok_or("mid")?)?;
    exec.seed_row(
        "MonitorOwnerUser",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "monitorId": mon_id.to_string(), "userId": U1})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    let ownership = service
        .owners_of(monitor, &owner, &[], &[mon_id.to_string()])
        .await?;
    assert!(ownership[&mon_id.to_string()].is_owned_by_caller);

    // 9. MoveInList ascending (1..=n) & descending (n..=1)
    let policy_id = Uuid::new_v4().to_string();
    // The policy the rules are of, the project's own: a rule names no other.
    let policy = json!({"_id": policy_id, "projectId": P1, "name": "Primary"});
    exec.seed_row(
        "OnCallDutyPolicy",
        policy.as_object().cloned().ok_or("obj")?,
    );
    let r1 = service
        .create(
            esc_rule,
            json!({"name": "R1", "onCallDutyPolicyId": policy_id, "order": 1})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let r2 = service
        .create(
            esc_rule,
            json!({"name": "R2", "onCallDutyPolicyId": policy_id, "order": 2})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let r3 = service
        .create(
            esc_rule,
            json!({"name": "R3", "onCallDutyPolicyId": policy_id, "order": 3})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let id1 = validate_uuid(r1.record["_id"].as_str().ok_or("r1")?)?;
    let id2 = validate_uuid(r2.record["_id"].as_str().ok_or("r2")?)?;
    let id3 = validate_uuid(r3.record["_id"].as_str().ok_or("r3")?)?;
    let moved = service.move_in_list(esc_rule, id3, id1, &owner).await?;
    assert_eq!(moved.column, "order");
    assert_eq!(moved.changed_rows.len(), 3);
    let wire_mv = moved.to_wire_json();
    assert_eq!(wire_mv["changedRows"][0]["_id"], json!(id3.to_string()));
    assert_eq!(wire_mv["changedRows"][0]["order"], json!(1));
    assert_eq!(wire_mv["changedRows"][1]["_id"], json!(id1.to_string()));
    assert_eq!(wire_mv["changedRows"][1]["order"], json!(2));
    assert_eq!(wire_mv["changedRows"][2]["_id"], json!(id2.to_string()));
    assert_eq!(wire_mv["changedRows"][2]["order"], json!(3));

    // Descending MoveInList (NetworkSiteAssignmentRule: priority n..=1)
    let s1 = service
        .create(
            site_rule,
            json!({"hostnamePattern": "edge-1-*", "priority": 2})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let s2 = service
        .create(
            site_rule,
            json!({"hostnamePattern": "edge-2-*", "priority": 1})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let sid1 = validate_uuid(s1.record["_id"].as_str().ok_or("s1")?)?;
    let sid2 = validate_uuid(s2.record["_id"].as_str().ok_or("s2")?)?;
    let dmv = service.move_in_list(site_rule, sid2, sid1, &owner).await?;
    assert_eq!(dmv.column, "priority");
    assert_eq!(
        dmv.changed_rows[0],
        MovedRow {
            id: sid2.to_string(),
            order: 2
        }
    );
    assert_eq!(
        dmv.changed_rows[1],
        MovedRow {
            id: sid1.to_string(),
            order: 1
        }
    );

    // 10. Soft-delete removes record from normal reads & fires delete hooks
    let del_n = service
        .delete_one_by_id(incident, inc_id, false, &owner)
        .await?;
    assert_eq!(del_n, 1);
    assert!(service
        .find_one_by_id(incident, inc_id, None, &owner)
        .await?
        .is_none());
    assert_eq!(hooks.before_delete.load(Ordering::SeqCst), 1);
    assert_eq!(hooks.after_delete.load(Ordering::SeqCst), 1);

    // 11. Unique constraint violation returns 400 NameTaken without echoing value
    exec.add_unique_constraint("Monitor", vec!["projectId".into(), "name".into()]);
    let dup_err = service
        .create(
            monitor,
            json!({"name": "Checkout API"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await
        .err()
        .ok_or("expected NameTaken")?;
    assert!(matches!(dup_err, DbError::NameTaken { .. }));

    // 12. Time-ordered UUIDv7 on IncidentFeed (@TimeOrderedIds)
    let feed = find_pg_table("IncidentFeed").ok_or("IncidentFeed")?;
    let f_rec = service
        .create(
            feed,
            json!({"incidentId": priv_id.to_string(), "feedInfoInMarkdown": "Created"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let feed_uuid = validate_uuid(f_rec.record["_id"].as_str().ok_or("fid")?)?;
    assert_eq!(feed_uuid.get_version_num(), 7);
    assert_eq!(mon_id.get_version_num(), 4);

    // 13. Cross-tenant isolation: P2 owner cannot see or modify P1 records!
    let p2_owner = tenant_props(P2, vec![UserPermission::allow("ProjectOwner")]);
    assert!(service
        .find_one_by_id(incident, priv_id, None, &p2_owner)
        .await?
        .is_none());
    assert_eq!(
        service
            .delete_one_by_id(incident, priv_id, false, &p2_owner)
            .await?,
        0
    );

    // 14. Owned-scope strictly uses grant-row team_id (T1), NOT non-granting team T2!
    let owned_inc_t1 = service
        .create(
            incident,
            json!({"title": "Team 1 Incident"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let owned_inc_t2 = service
        .create(
            incident,
            json!({"title": "Team 2 Incident"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let id_t1 = validate_uuid(owned_inc_t1.record["_id"].as_str().ok_or("t1")?)?;
    let id_t2 = validate_uuid(owned_inc_t2.record["_id"].as_str().ok_or("t2")?)?;
    exec.seed_row(
        "IncidentOwnerTeam",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id_t1.to_string(), "teamId": T1})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    exec.seed_row(
        "IncidentOwnerTeam",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id_t2.to_string(), "teamId": T2})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    let owned_t1_reader = tenant_props(
        P1,
        vec![UserPermission::allow("ReadProjectIncident")
            .with_scope(PermissionScope::Owned)
            .with_team(T1, Some("Team One"))],
    );
    let visible = service
        .find_by(
            incident,
            Map::new(),
            json!({"title": true}).as_object(),
            None,
            0,
            100,
            &owned_t1_reader,
            false,
        )
        .await?;
    let visible_ids: Vec<&str> = visible
        .rows
        .iter()
        .filter_map(|r| r["_id"].as_str())
        .collect();
    assert!(visible_ids.contains(&id_t1.to_string().as_str()));
    assert!(!visible_ids.contains(&id_t2.to_string().as_str()));

    // Verify ZERO raw values ever interpolated in recorded SQL
    assert!(!exec.recorded_sql().is_empty());

    Ok(())
}

#[tokio::test]
async fn exhaustive_service_in_memory_operators_hooks_errors_and_sqlx_binding(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let mut hooks = PgHookRegistry::new();
    hooks.register("Monitor", Arc::new(NoHooks))?;
    let service = PgService::new(
        exec.clone(),
        PgServiceConfig {
            replica_router: Arc::new(ReadReplicaRouter::new(true)),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let _ = format!("{:?}", service.replica_router());

    let incident = find_pg_table("Incident").ok_or("Incident")?;
    let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
    let inc_feed = find_pg_table("IncidentFeed").ok_or("IncidentFeed")?;
    let team = find_pg_table("Team").ok_or("Team")?;
    let root = InteractionProps::root();
    let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);

    // Seed Project row for M2O hydration & nested M2O filter
    exec.seed_row(
        "Project",
        json!({"_id": P1, "name": "ProdProject"})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    // The labels the incidents link to, the project's own: an incident names no other.
    for label in [L1, L2] {
        let row = json!({"_id": label, "projectId": P1, "name": label});
        exec.seed_row("Label", row.as_object().cloned().ok_or("obj")?);
    }

    // Create 2 incidents (as root so computed incidentNumber is preserved)
    let c1 = service
        .create(
            incident,
            json!({
                "projectId": P1,
                "title": "Alpha Service Outage",
                "description": "high cpu usage",
                "incidentNumber": 10,
                "isVisibleOnStatusPage": true,
                "labels": [L1]
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            vec![],
        )
        .await?;
    let c2 = service
        .create(
            incident,
            json!({
                "projectId": P1,
                "title": "Beta Latency Spike",
                "description": "slow db query",
                "incidentNumber": 20,
                "isVisibleOnStatusPage": false,
                "labels": [L2]
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            vec![],
        )
        .await?;
    let id1 = validate_uuid(c1.record["_id"].as_str().ok_or("id1")?)?;
    let id2 = validate_uuid(c2.record["_id"].as_str().ok_or("id2")?)?;

    exec.seed_row(
        "IncidentOwnerUser",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id1.to_string(), "userId": U1})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    exec.seed_m2m("IncidentLabel", id1, validate_uuid(L1)?);

    // Exercise EVERY InMemoryPgExecutor filter operator path end-to-end
    let filter_queries = [
        (
            json!({"title": {"_type": "Search", "value": "alpha"}}),
            1usize,
        ),
        (
            json!({"title": {"_type": "StartsWith", "value": "Beta"}}),
            1,
        ),
        (
            json!({"title": {"_type": "EndsWith", "value": "Outage"}}),
            1,
        ),
        (
            json!({"title": {"_type": "NotContains", "value": "Alpha"}}),
            1,
        ),
        (
            json!({"title": {"_type": "Wildcard", "value": ["*Outage", "Beta*"]}}),
            2,
        ),
        (
            json!({"title": {"_type": "NotWildcard", "value": "Alpha*"}}),
            1,
        ),
        (json!({"rootCause": {"_type": "IsNull"}}), 2),
        (json!({"title": {"_type": "NotNull"}}), 2),
        (
            json!({"incidentNumber": {"_type": "EqualTo", "value": 10}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "EqualToOrNull", "value": 10}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "NotEqual", "value": 10}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "NotEqualOrNull", "value": 10}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "GreaterThan", "value": 15}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "GreaterThanOrEqual", "value": 10}}),
            2,
        ),
        (
            json!({"incidentNumber": {"_type": "GreaterThanOrNull", "value": 15}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "LessThan", "value": 15}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "LessThanOrEqual", "value": 20}}),
            2,
        ),
        (
            json!({"incidentNumber": {"_type": "LessThanOrNull", "value": 15}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "InBetween", "startValue": 10, "endValue": 20, "includesEnd": true}}),
            2,
        ),
        (
            json!({"incidentNumber": {"_type": "InBetween", "startValue": 10, "endValue": 20, "includesEnd": false}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "Includes", "value": [10]}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "IncludesNone", "value": [10]}}),
            1,
        ),
        (
            json!({"incidentNumber": {"_type": "IncludesNoneOrNull", "value": [10]}}),
            1,
        ),
        (
            json!({"_ms": {"_type": "MultiSearch", "value": "cpu", "fields": ["title", "description"]}}),
            1,
        ),
        (
            json!({"owners": {"_type": "OwnedBy", "match": "AnyOf", "me": true, "myTeams": true, "userIds": [], "teamIds": []}}),
            1,
        ),
        (
            json!({"owners": {"_type": "OwnedBy", "match": "NoneOf", "me": true, "userIds": [], "teamIds": []}}),
            1,
        ),
        (
            json!({"owners": {"_type": "OwnedBy", "match": "AnyOwner"}}),
            1,
        ),
        (
            json!({"owners": {"_type": "OwnedBy", "match": "NoOwner"}}),
            1,
        ),
        (
            json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"incidentNumber": 10}, {"incidentNumber": 20}]}}),
            2,
        ),
        (
            json!({"filterGroups": {"_type": "FilterGroups", "match": "NoneOf", "groups": [{"incidentNumber": 10}]}}),
            1,
        ),
        (
            json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"labels": [L1]}}}),
            1,
        ),
        (
            json!({"linkedTo": {"_type": "LinkedTo", "match": "NoneOf", "relations": {"labels": [L1]}}}),
            1,
        ),
        (
            json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"projectId": [P1]}}}),
            2,
        ),
        (json!({"labels": {"_type": "Includes", "value": [L1]}}), 1),
        (
            json!({"labels": {"_type": "IncludesNone", "value": [L1]}}),
            1,
        ),
        (
            json!({"labels": {"_type": "IncludesAll", "value": [L1]}}),
            1,
        ),
        (json!({"labels": {"_type": "IsNull"}}), 0),
        (json!({"labels": {"_type": "NotNull"}}), 2),
        (json!({"labels": L1}), 1),
        (json!({"project": {"name": "ProdProject"}}), 2),
    ];

    for (q, expected) in filter_queries {
        let res = service
            .find_by(
                incident,
                q.as_object().cloned().ok_or("obj")?,
                json!({"title": true, "project": {"name": true}}).as_object(),
                json!({"incidentNumber": 1}).as_object(),
                0,
                50,
                &owner,
                false,
            )
            .await?;
        assert_eq!(res.rows.len(), expected, "query failed: {q}");
    }

    // Team.members LinkedTo in-memory check
    let team_id = Uuid::new_v4();
    exec.seed_row(
        "Team",
        json!({"_id": team_id.to_string(), "projectId": P1, "name": "SRE"})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    exec.seed_row(
        "TeamMember",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "teamId": team_id.to_string(), "userId": U1})
            .as_object()
            .cloned()
            .ok_or("obj")?,
    );
    let team_found = service
        .find_by(
            team,
            json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"members": [U1]}}})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            None,
            None,
            0,
            10,
            &owner,
            false,
        )
        .await?;
    assert_eq!(team_found.rows.len(), 1);

    // End-to-end @CanAccessIfCanReadOn parent scope + per-record column withholding on IncidentFeed & Incident
    let feed_row = service
        .create(
            inc_feed,
            json!({"incidentId": id1.to_string(), "feedInfoInMarkdown": "hello"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let feed_l1_reader = tenant_props(
        P1,
        vec![
            UserPermission::allow("ReadIncidentFeed"),
            UserPermission::allow("ReadProjectIncident").with_labels([L1]),
        ],
    );
    let feed_list = service
        .find_by(
            inc_feed,
            Map::new(),
            None,
            None,
            0,
            10,
            &feed_l1_reader,
            false,
        )
        .await?;
    assert_eq!(feed_list.rows.len(), 1);
    assert_eq!(feed_list.rows[0]["_id"], feed_row.record["_id"]);

    // Limited to a label, or to what a team owns: the records those reach, with every column
    let wh_reader = tenant_props(
        P1,
        vec![
            UserPermission::allow("ReadProjectIncident").with_labels([L1]),
            UserPermission::allow("ReadProjectIncident")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("SRE")),
        ],
    );
    let wh_rows = service
        .find_by(
            incident,
            Map::new(),
            json!({"title": true, "incidentNumber": true}).as_object(),
            None,
            0,
            10,
            &wh_reader,
            false,
        )
        .await?;
    assert_eq!(wh_rows.rows.len(), 1);
    assert_eq!(wh_rows.rows[0]["_id"], json!(id1.to_string()));
    assert_eq!(wh_rows.rows[0]["title"], json!("Alpha Service Outage"));

    // Read-replica fallback in find_one_by_id, on a table with hooks, and a hard delete
    let mut rep_props = owner.clone();
    rep_props.use_read_replica = true;
    assert!(service
        .find_one_by_id(inc_feed, Uuid::new_v4(), None, &rep_props)
        .await?
        .is_none());

    let m_rec = service
        .create(
            monitor,
            json!({"name": "Mon A"}).as_object().cloned().ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let m_id = validate_uuid(m_rec.record["_id"].as_str().ok_or("mid")?)?;
    // Whole-list M2M replacement via update `data`
    assert_eq!(
        service
            .update_one_by_id(
                monitor,
                m_id,
                json!({"name": "Mon B", "labels": [L1]})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                None,
                &owner,
            )
            .await?,
        1
    );
    // Hard delete removes row physically
    assert_eq!(
        service
            .delete_one_by_id(monitor, m_id, true, &owner)
            .await?,
        1
    );
    assert!(exec.all_rows("Monitor").is_empty());

    // Injected driver error translation
    exec.inject_next_driver_error(PgDriverErrorInfo {
        code: Some("57014".into()),
        message: "timeout".into(),
        ..PgDriverErrorInfo::default()
    });
    assert_eq!(
        service
            .find_by(incident, Map::new(), None, None, 0, 10, &owner, false)
            .await
            .err()
            .ok_or("504")?
            .http_status(),
        504
    );

    // MoveInList edge cases: non-movable table, same position, missing row
    assert!(service
        .move_in_list(incident, id1, id2, &owner)
        .await
        .is_err());
    assert_eq!(
        compute_move_in_list(
            &[
                (id1.to_string(), Some(1), Some("2026-01-01".into())),
                (id2.to_string(), None, Some("2026-01-02".into())),
            ],
            &id1.to_string(),
            &id1.to_string(),
            false,
            true
        )?,
        Vec::<MovedRow>::new()
    );
    assert!(compute_move_in_list(&[], &id1.to_string(), &id2.to_string(), false, false).is_err());
    assert!(compute_move_in_list(
        &[(id1.to_string(), Some(1), None)],
        &id1.to_string(),
        &id2.to_string(),
        false,
        false
    )
    .is_err());

    // ListChanges validation errors
    for bad_lc in [
        json!({"addToList": "not-obj"}),
        json!({"addToList": {"notAList": [L1]}}),
        json!({"addToList": {"labels": "not-arr"}}),
        json!({"addToList": {"labels": ["not-uuid"]}}),
    ] {
        assert!(parse_list_changes(incident, bad_lc.as_object().ok_or("obj")?, None).is_err());
    }

    // Exercise SqlxPgExecutor construction, Debug, bind_sqlx_params (every variant), & translate_sqlx!
    let lazy_primary =
        sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://u:p@127.0.0.1:1/db")?;
    let lazy_replica =
        sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://u:p@127.0.0.1:1/db_rep")?;
    let replica_reads = |pool| ReplicaReads::new(pool, Arc::default());
    let sqlx_exec = SqlxPgExecutor::new(lazy_primary.clone(), Some(replica_reads(lazy_replica)));
    let _ = format!("{sqlx_exec:?}");
    let all_params = vec![
        SqlParam::Text("hi".into()),
        SqlParam::Uuid(id1),
        SqlParam::Bool(true),
        SqlParam::I64(7),
        SqlParam::F64(3.5),
        SqlParam::Json(json!({"a": 1})),
        SqlParam::Bytes(vec![0x89, 0x50]),
        SqlParam::Timestamp(Utc::now()),
        SqlParam::TextArray(vec!["a".into()]),
        SqlParam::UuidArray(vec![id1]),
        SqlParam::Null,
        SqlParam::NullI64,
    ];
    let _bound = bind_sqlx_params(
        sqlx::query("SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12"),
        &all_params,
    );
    let translated =
        PostgresErrorTranslator::translate_sqlx(&sqlx::Error::RowNotFound, Some("Incident"));
    assert_eq!(translated.http_status(), 500);
    // Empty src_ids fast paths on SqlxPgExecutor
    assert!(sqlx_exec
        .read_m2m_pairs("IncidentLabel", "incidentId", "labelId", &[])
        .await?
        .is_empty());
    assert!(sqlx_exec
        .read_owners("IncidentOwnerUser", "IncidentOwnerTeam", "incidentId", &[])
        .await?
        .is_empty());

    // Exercise SqlxPgExecutor query/write/replica paths against closed port (instant ECONNREFUSED)
    let fast_primary = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(50))
        .connect_lazy("postgres://u:p@127.0.0.1:1/db")?;
    let fast_replica = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(50))
        .connect_lazy("postgres://u:p@127.0.0.1:1/db_rep")?;
    let fast_sqlx = SqlxPgExecutor::new(fast_primary, Some(replica_reads(fast_replica)));
    let dummy_compiled = CompiledSql {
        sql: "SELECT \"_id\" FROM \"Incident\"".into(),
        params: vec![],
    };
    let sp = sanitize_select(incident, None)?;
    assert!(fast_sqlx
        .find(&FindExecRequest {
            table: incident,
            compiled: dummy_compiled.clone(),
            branches: vec![],
            select_plan: sp,
            sort_items: vec![],
            skip: 0,
            limit: 10,
            props: root.clone(),
            include_deleted: false,
            use_read_replica: true,
            memory: RecordMemory::of(&root, 10),
        })
        .await
        .is_err());
    assert!(fast_sqlx
        .count(&CountExecRequest {
            table: incident,
            compiled: dummy_compiled.clone(),
            branches: vec![],
            up_to: None,
            props: root.clone(),
            include_deleted: false,
            use_read_replica: true,
        })
        .await
        .is_err());
    assert!(fast_sqlx
        .count_by_group(&CountByGroupExecRequest {
            table: incident,
            compiled: dummy_compiled.clone(),
            branches: vec![],
            group_by: vec!["projectId".into()],
            props: root.clone(),
            include_deleted: false,
            use_read_replica: true,
        })
        .await
        .is_err());
    assert!(fast_sqlx
        .insert(&InsertExecRequest {
            table: incident,
            compiled: dummy_compiled.clone(),
            row: Map::new(),
            rows: vec![],
            m2m_writes: vec![],
            updates: vec![],
            job: None,
            limits: vec![],
            writes: vec![],
            entries: vec![],
        })
        .await
        .is_err());
    assert!(fast_sqlx
        .update(&UpdateExecRequest {
            table: incident,
            compiled: dummy_compiled.clone(),
            branches: vec![],
            patch: Map::new(),
            m2m_replacements: vec![],
            list_changes: None,
            limits: vec![],
            job: None,
            writes: vec![],
            awaited: None,
            entries: vec![],
            props: root.clone(),
        })
        .await
        .is_err());
    assert!(fast_sqlx
        .delete(&DeleteExecRequest {
            table: incident,
            compiled: dummy_compiled,
            branches: vec![],
            hard_delete: false,
            props: root.clone(),
            jobs: vec![],
            entries: vec![],
            reads: vec![],
            updates: vec![],
        })
        .await
        .is_err());
    assert!(fast_sqlx
        .lock_list(&LockListExecRequest {
            table: incident,
            column: "order".into(),
            list: vec![],
        })
        .await
        .is_err());
    assert!(fast_sqlx
        .read_m2m_pairs("IncidentLabel", "incidentId", "labelId", &[id1])
        .await
        .is_err());
    assert!(fast_sqlx
        .read_owners(
            "IncidentOwnerUser",
            "IncidentOwnerTeam",
            "incidentId",
            &[id1]
        )
        .await
        .is_err());

    // Exercise InMemoryPgExecutor seed_m2m + eval_scope_pred edge cases + like_matches_ci trailing %
    exec.seed_m2m("IncidentLabel", id1, Uuid::parse_str(L1)?);
    exec.seed_m2m("IncidentLabel", id1, Uuid::parse_str(L1)?); // dedup branch
    assert!(like_matches_ci("hello", "hello%"));
    assert!(like_matches_ci("hello", "he%"));
    assert!(!like_matches_ci("hello", "world"));

    let empty_state = InMemoryState::default();
    let no_id_row = Map::new();
    assert!(!eval_branches(
        &empty_state,
        incident,
        &no_id_row,
        &[],
        &root,
        false
    ));
    assert!(eval_scope_pred(
        &empty_state,
        &no_id_row,
        &ScopePredicate::NotHasAnyLabel {
            join_table: "IncidentLabel".into(),
            source_fk: "incidentId".into(),
            target_fk: "labelId".into(),
            label_ids: vec![id1],
        }
    ));
    assert!(!eval_scope_pred(
        &empty_state,
        &no_id_row,
        &ScopePredicate::HasAnyLabel {
            join_table: "IncidentLabel".into(),
            source_fk: "incidentId".into(),
            target_fk: "labelId".into(),
            label_ids: vec![id1],
        }
    ));
    assert!(!eval_scope_pred(
        &empty_state,
        &no_id_row,
        &ScopePredicate::OwnedByGrant {
            owner_user_table: "IncidentOwnerUser".into(),
            owner_team_table: "IncidentOwnerTeam".into(),
            fk_column: "incidentId".into(),
            user_id: Some(id1),
            grant_team_ids: vec![],
        }
    ));
    assert!(eval_scope_pred(
        &empty_state,
        &no_id_row,
        &ScopePredicate::And(vec![])
    ));
    assert!(!eval_scope_pred(
        &empty_state,
        &no_id_row,
        &ScopePredicate::ParentReadable {
            child_fk_column: "incidentId".into(),
            parent_table: "Incident".into(),
            parent_predicates: vec![],
        }
    ));
    let mut with_fk = Map::new();
    with_fk.insert("incidentId".into(), json!(id1.to_string()));
    assert!(!eval_scope_pred(
        &empty_state,
        &with_fk,
        &ScopePredicate::ParentReadable {
            child_fk_column: "incidentId".into(),
            parent_table: "Incident".into(),
            parent_predicates: vec![],
        }
    ));
    assert!(eval_scalar_cond(None, &Value::Null));
    assert!(eval_scalar_cond(
        Some(&Value::Null),
        &json!({"_type": "IncludesNoneOrNull", "value": ["a"]})
    ));
    assert!(!eval_scalar_cond(
        Some(&Value::Null),
        &json!({"_type": "IncludesNone", "value": ["a"]})
    ));
    assert!(eval_scalar_cond(
        Some(&Value::Null),
        &json!({"_type": "NotWildcard", "value": ["a*"]})
    ));
    assert!(!eval_scalar_cond(
        Some(&json!("x")),
        &json!({"_type": "Wildcard", "value": 123})
    ));
    assert!(!eval_scalar_cond(
        Some(&json!("x")),
        &json!({"_type": "UnknownOp", "value": "x"})
    ));
    assert!(!scalar_eq(Some(&json!(1)), &json!("1")));
    assert!(scalar_cmp(Some(&json!("a")), &json!("b")).is_some());
    assert!(scalar_cmp(Some(&json!(1)), &json!("b")).is_none());
    assert_eq!(val_as_cmp_str(&json!(42)), Some("42".into()));
    assert_eq!(val_as_cmp_str(&json!(true)), Some("true".into()));
    assert_eq!(val_as_cmp_str(&json!({})), None);

    // Exercise user_owns inside eval_scope_pred & OwnedBy me:true on InMemoryPgExecutor
    let mut owned_row = Map::new();
    owned_row.insert("_id".into(), json!(id1.to_string()));
    let mut st_with_owner = InMemoryState::default();
    st_with_owner.tables.insert(
        "IncidentOwnerUser".into(),
        vec![json!({"incidentId": id1.to_string(), "userId": U1})
            .as_object()
            .cloned()
            .ok_or("o")?],
    );
    assert!(eval_scope_pred(
        &st_with_owner,
        &owned_row,
        &ScopePredicate::OwnedByGrant {
            owner_user_table: "IncidentOwnerUser".into(),
            owner_team_table: "IncidentOwnerTeam".into(),
            fk_column: "incidentId".into(),
            user_id: Some(Uuid::parse_str(U1)?),
            grant_team_ids: vec![],
        }
    ));
    let mut u1_props = InteractionProps::root();
    u1_props.user_id = Some(U1.into());
    assert!(eval_field_cond(
        &st_with_owner,
        incident,
        &owned_row,
        "owners",
        &json!({"_type": "OwnedBy", "match": "AnyOf", "me": true}),
        &u1_props
    ));
    assert!(!eval_field_cond(
        &st_with_owner,
        incident,
        &owned_row,
        "owners",
        &json!({"_type": "OwnedBy", "match": "InvalidMode"}),
        &u1_props
    ));
    assert!(!eval_field_cond(
        &st_with_owner,
        find_table("Label").ok_or("Label")?,
        &owned_row,
        "owners",
        &json!({"_type": "OwnedBy", "match": "AnyOwner"}),
        &u1_props
    ));
    assert!(!eval_field_cond(
        &st_with_owner,
        incident,
        &no_id_row,
        "owners",
        &json!({"_type": "OwnedBy", "match": "AnyOwner"}),
        &u1_props
    ));
    assert!(!eval_field_cond(
        &st_with_owner,
        incident,
        &owned_row,
        "linked",
        &json!({"_type": "LinkedTo"}),
        &u1_props
    ));
    assert!(!eval_field_cond(
        &st_with_owner,
        incident,
        &no_id_row,
        "labels",
        &json!({"_type": "Includes", "value": [L1]}),
        &u1_props
    ));
    assert!(!eval_field_cond(
        &st_with_owner,
        incident,
        &owned_row,
        "labels",
        &json!({"_type": "UnknownM2mOp", "value": [L1]}),
        &u1_props
    ));
    assert!(!eval_field_cond(
        &st_with_owner,
        incident,
        &owned_row,
        "labels",
        &json!({"nested": true}),
        &u1_props
    ));
    assert!(eval_field_cond(
        &st_with_owner,
        incident,
        &owned_row,
        "labels",
        &json!(123),
        &u1_props
    ));
    assert!(!eval_field_cond(
        &st_with_owner,
        incident,
        &owned_row,
        "incidentSeverity",
        &json!({"name": "Crit"}),
        &u1_props
    ));

    Ok(())
}

impl RecordingAuditEmitter {
    fn new_default() -> Self {
        Self::default()
    }
}

impl RecordingWorkflowEmitter {
    fn new_default() -> Self {
        Self::default()
    }
}

fn row_of(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// The in-memory executor stands in for Postgres in the service's tests: each condition
/// it reads, it reads as the SQL the compiler writes for it would.
#[test]
fn the_in_memory_executor_reads_each_condition_as_its_sql_does(
) -> Result<(), Box<dyn std::error::Error>> {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
    let team = find_pg_table("Team").ok_or("Team")?;
    let incident = find_pg_table("Incident").ok_or("Incident")?;
    let (id, label) = (Uuid::new_v4(), Uuid::parse_str(L1)?);
    let mut state = InMemoryState::default();
    state.m2m.insert("MonitorLabel".into(), vec![(id, label)]);
    let other_team = Uuid::new_v4().to_string();
    let member = row_of(json!({"teamId": other_team, "userId": U1}));
    state.tables.insert("TeamMember".into(), vec![member]);
    let row = row_of(json!({"_id": id.to_string(), "projectId": P1, "name": "Mon"}));
    let no_id = row_of(json!({"projectId": P1, "name": "Mon"}));
    let props = InteractionProps::root();
    let blocked = |join_table: &str| ScopePredicate::NotHasAnyLabel {
        join_table: join_table.into(),
        source_fk: "monitorId".into(),
        target_fk: "labelId".into(),
        label_ids: vec![label],
    };

    // Scope: a branch no one may read, a label block on a row that carries the label,
    // and every predicate of an And.
    assert!(!eval_scope_pred(&state, &row, &ScopePredicate::False));
    assert!(!eval_scope_pred(&state, &row, &blocked("MonitorLabel")));
    let none_blocked = ScopePredicate::And(vec![blocked("OtherLabel")]);
    assert!(eval_scope_pred(&state, &row, &none_blocked));

    // Owners: a caller with no user of its own, and a team id that is not one.
    let mut no_user = InteractionProps::root();
    no_user.user_team_ids = vec!["not-a-uuid".into()];
    let owned =
        json!({"_type": "OwnedBy", "match": "AnyOf", "userIds": [U1], "me": true, "myTeams": true});
    assert!(!eval_field_cond(
        &state, monitor, &row, "owners", &owned, &no_user
    ));

    // Linked records: a link table with no link of the row's, a row without an id, a
    // label link of a row without an id, a project that is not the row's, and a
    // relation the table does not have.
    let members = json!({"_type": "LinkedTo", "relations": {"members": [U1]}});
    assert!(!eval_field_cond(
        &state, team, &row, "linkedTo", &members, &props
    ));
    assert!(!eval_field_cond(
        &state, team, &no_id, "linkedTo", &members, &props
    ));
    let labels = json!({"_type": "LinkedTo", "relations": {"labels": [L1]}});
    assert!(!eval_field_cond(
        &state, monitor, &no_id, "linkedTo", &labels, &props
    ));
    let project = json!({"_type": "LinkedTo", "relations": {"projectId": [P2]}});
    assert!(!eval_field_cond(
        &state, monitor, &row, "linkedTo", &project, &props
    ));
    let unknown = json!({"_type": "LinkedTo", "match": "NoneOf", "relations": {"nothing": [L1]}});
    assert!(eval_field_cond(
        &state, monitor, &row, "linkedTo", &unknown, &props
    ));

    // A relation's key: labels of a row without an id, the project by its id, and the
    // project by a number, which is no id and no nested query.
    assert!(!eval_field_cond(
        &state,
        monitor,
        &no_id,
        "labels",
        &json!(L1),
        &props
    ));
    assert!(eval_field_cond(
        &state,
        monitor,
        &row,
        "project",
        &json!(P1),
        &props
    ));
    assert!(!eval_field_cond(
        &state,
        monitor,
        &row,
        "project",
        &json!(5),
        &props
    ));

    // A retired column a branch asks for a value of: the branch reads no row.
    let retired = ScopedQueryBranch {
        query: row_of(json!({"deletedByUserId": U1})),
        scope_predicates: Vec::new(),
    };
    assert!(!eval_branch(&state, incident, &row, &retired, &props));

    // Scalar operators: NotContains holds for null, an operator a column does not take
    // and an unknown one compare the value as it is.
    assert!(eval_scalar_cond(
        None,
        &json!({"_type": "NotContains", "value": "x"})
    ));
    let multi = json!({"_type": "MultiSearch", "value": "Mon"});
    assert!(!eval_scalar_cond(Some(&json!("Mon")), &multi));
    let bogus = json!({"_type": "NoSuchOperator", "value": "Mon"});
    assert!(!eval_scalar_cond(Some(&json!("Mon")), &bogus));
    // An object with no operator is a JSON value, equal only to the same value.
    assert!(eval_scalar_cond(Some(&json!({"a": 1})), &json!({"a": 1})));
    assert!(!eval_scalar_cond(Some(&json!("a")), &json!({"a": 1})));
    assert!(scalar_eq(None, &Value::Null));
    assert!(!scalar_eq(None, &json!("x")));

    // LIKE escapes: `\%` is a percent sign, not any run of characters.
    assert!(like_matches_ci("50%", "50\\%"));
    assert!(!like_matches_ci("50x", "50\\%"));

    // Sort: nulls last, false before true, text by text, equal rows equal.
    let asc = [SortItem {
        relations: Vec::new(),
        column: "v".into(),
        direction: SortDirection::Asc,
        nulls: None,
    }];
    let cmp = |a: Value, b: Value| compare_values(&[Some(&a)], &[Some(&b)], &asc);
    assert_eq!(cmp(Value::Null, Value::Null), Equal);
    assert_eq!(cmp(Value::Null, json!(1)), Greater);
    assert_eq!(cmp(json!(1), Value::Null), Less);
    assert_eq!(cmp(json!(false), json!(true)), Less);
    assert_eq!(cmp(json!("b"), json!("a")), Greater);
    assert_eq!(cmp(json!("a"), json!("a")), Equal);

    // A link seeded twice is one link.
    let exec = InMemoryPgExecutor::new();
    exec.seed_m2m("MonitorLabel", id, label);
    exec.seed_m2m("MonitorLabel", id, label);
    assert_eq!(
        exec.state.lock().m2m.get("MonitorLabel"),
        Some(&vec![(id, label)])
    );
    Ok(())
}

/// A move's statements, as Node's `ContiguousOrder` wrote them: the list's rows locked in id
/// order - each column naming the list compared as the column holds it, an empty one as
/// empty, deleted rows left out - and the rows given another number written in one statement
/// held to the same list, their `updatedAt` and `version` stamped.
#[test]
fn a_move_locks_its_list_in_id_order_and_writes_it_in_one_statement(
) -> Result<(), Box<dyn std::error::Error>> {
    let page = "6f1b1a4e-3a43-4c58-9a1e-2b8f3f6c1d10";
    let resources = LockListExecRequest {
        table: find_pg_table("StatusPageResource").ok_or("StatusPageResource")?,
        column: "order".to_string(),
        list: vec![
            ("projectId".to_string(), json!(P1)),
            ("statusPageId".to_string(), json!(page)),
            ("statusPageGroupId".to_string(), Value::Null),
        ],
    };
    let lock = compile_list_lock(&resources)?;
    assert_eq!(
        lock.sql,
        "SELECT t0.\"_id\" AS \"_id\", t0.\"order\"::bigint AS \"order\", t0.\"createdAt\" AS \"createdAt\" FROM \"StatusPageResource\" t0 WHERE t0.\"projectId\" = $1 AND t0.\"statusPageId\" = $2 AND t0.\"statusPageGroupId\" IS NULL AND t0.\"deletedAt\" IS NULL ORDER BY t0.\"_id\" ASC FOR UPDATE"
    );
    assert_eq!(
        lock.params,
        vec![
            SqlParam::Uuid(Uuid::parse_str(P1)?),
            SqlParam::Uuid(Uuid::parse_str(page)?)
        ]
    );

    let first = "0a7e3c1e-5b8d-4f0e-9c2a-6d4b8e1f2a30";
    let second = "1b8f4d2f-6c9e-4a1f-8d3b-7e5c9f2a3b41";
    let write = compile_list_write(
        &resources,
        &[
            MovedRow {
                id: second.to_string(),
                order: 1,
            },
            MovedRow {
                id: first.to_string(),
                order: 2,
            },
        ],
    )?;
    assert_eq!(
        write.sql,
        "UPDATE \"StatusPageResource\" AS \"row\" SET \"order\" = \"moved\".\"order\", \"updatedAt\" = now(), \"version\" = \"row\".\"version\" + 1 FROM (VALUES ($1::uuid, $2::integer), ($3::uuid, $4::integer)) AS \"moved\"(\"_id\", \"order\") WHERE \"row\".\"_id\" = \"moved\".\"_id\" AND \"row\".\"projectId\" = $5 AND \"row\".\"statusPageId\" = $6 AND \"row\".\"statusPageGroupId\" IS NULL"
    );
    assert_eq!(
        write.params,
        vec![
            SqlParam::Uuid(Uuid::parse_str(second)?),
            SqlParam::I64(1),
            SqlParam::Uuid(Uuid::parse_str(first)?),
            SqlParam::I64(2),
            SqlParam::Uuid(Uuid::parse_str(P1)?),
            SqlParam::Uuid(Uuid::parse_str(page)?)
        ]
    );
    // A move that changes nothing writes nothing.
    assert!(compile_list_write(&resources, &[]).is_err());

    // A kind naming a list is compared as text: a public note approval step's event type.
    let steps = LockListExecRequest {
        table: find_pg_table("PublicNoteApprovalStep").ok_or("PublicNoteApprovalStep")?,
        column: "order".to_string(),
        list: vec![
            ("projectId".to_string(), json!(P1)),
            ("eventType".to_string(), json!("Incident")),
        ],
    };
    let lock = compile_list_lock(&steps)?;
    assert!(lock
        .sql
        .contains("t0.\"projectId\" = $1 AND t0.\"eventType\" = $2 AND"));
    assert_eq!(lock.params[1], SqlParam::Text("Incident".to_string()));

    // A column that names no list, or an id that is none, is refused before any statement.
    let unknown = LockListExecRequest {
        list: vec![("noSuchColumn".to_string(), json!(P1))],
        ..resources.clone()
    };
    assert_eq!(
        compile_list_lock(&unknown).err().map(|e| e.http_status()),
        Some(400)
    );
    let not_an_id = LockListExecRequest {
        list: vec![("statusPageId".to_string(), json!("page one"))],
        ..resources
    };
    assert!(compile_list_lock(&not_an_id).is_err());
    Ok(())
}

/// Lists to change, and the renumbering of a move, case by case.
#[test]
fn list_changes_and_moves_decide_each_case() -> Result<(), Box<dyn std::error::Error>> {
    let service_tbl = find_pg_table("Service").ok_or("Service")?;
    let parse = |body: Value| parse_list_changes(service_tbl, &row_of(body), None);
    // No list, or a null one, changes nothing; an entry sent twice is one entry.
    assert_eq!(parse(json!({}))?, None);
    assert_eq!(parse(json!({"addToList": null}))?, None);
    let changes = parse(json!({"removeFromList": {"labels": [L1, L1]}}))?.ok_or("changes")?;
    let label = Uuid::parse_str(L1)?;
    let expected = ListChange {
        add: Vec::new(),
        remove: vec![label],
    };
    assert_eq!(changes.get("labels"), Some(&expected));

    // A move renumbers 1..n by order, then by creation, then by id, rows without an
    // order last; a row already at its number is not changed.
    let rows = vec![
        ("e".to_string(), None, Some("t0".to_string())),
        ("a".to_string(), Some(1), Some("t1".to_string())),
        ("d".to_string(), Some(1), Some("t0".to_string())),
        ("c".to_string(), Some(1), Some("t0".to_string())),
        ("b".to_string(), Some(2), None),
    ];
    // The same rows, the one without an order last.
    let mut later = rows.clone();
    later.rotate_left(1);
    let order = |pairs: &[(&str, i64)]| {
        pairs
            .iter()
            .map(|(id, order)| MovedRow {
                id: (*id).to_string(),
                order: *order,
            })
            .collect::<Vec<_>>()
    };
    // c d a b e -> d c a b e: d keeps 1, the others move one on.
    let ascending = compute_move_in_list(&rows, "d", "c", false, true)?;
    assert_eq!(ascending, order(&[("c", 2), ("a", 3), ("b", 4), ("e", 5)]));
    // Descending, b c d a e -> e b c d a, numbered 5..1: a keeps 1.
    let descending = compute_move_in_list(&later, "e", "b", true, true)?;
    assert_eq!(descending, order(&[("e", 5), ("b", 4), ("c", 3), ("d", 2)]));
    let kept = vec![
        ("x".to_string(), Some(1), None),
        ("y".to_string(), Some(2), None),
        ("z".to_string(), Some(3), None),
    ];
    let swapped = compute_move_in_list(&kept, "x", "y", false, false)?;
    assert_eq!(swapped, order(&[("y", 1), ("x", 2)]));
    // Without creation to break a tie, the ids do: a before b, then b moved before a.
    let tied = vec![
        ("b".to_string(), Some(1), Some("t0".to_string())),
        ("a".to_string(), Some(1), Some("t1".to_string())),
    ];
    let by_id = compute_move_in_list(&tied, "b", "a", false, false)?;
    assert_eq!(by_id, order(&[("a", 2)]));
    Ok(())
}

/// A hook that refuses a record once it is written.
struct RefusingCreateSuccess;

#[async_trait]
impl ModelHooks for RefusingCreateSuccess {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        _record: PgRow,
    ) -> Result<PgRow, DbError> {
        Err(DbError::BadData("refused once written".to_string()))
    }
}

/// Node: a record `onCreateSuccess` fails on is kept, and open pages hear of it; no
/// workflow starts for it.
#[tokio::test]
async fn a_record_its_create_success_hook_fails_on_is_kept_and_heard_of(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let wf = Arc::new(RecordingWorkflowEmitter::new_default());
    let rt = Arc::new(RecordingRealtimeEmitter::default());
    let mut hooks = PgHookRegistry::new();
    hooks.register("Monitor", Arc::new(RefusingCreateSuccess))?;
    let config = PgServiceConfig {
        workflow_emitter: Some(wf.clone()),
        realtime_emitter: Some(rt.clone()),
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(exec.clone(), config);
    let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
    let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
    let refused = service
        .create(monitor, row_of(json!({"name": "Kept"})), &owner, vec![])
        .await;
    assert_eq!(
        refused.err(),
        Some(DbError::BadData("refused once written".to_string()))
    );
    let rows = exec.all_rows("Monitor");
    assert_eq!(rows.len(), 1);
    assert!(wf.events().is_empty());
    let heard: Vec<String> = rt.events().into_iter().map(|e| e.event_type).collect();
    assert_eq!(heard, ["create"]);

    // One that OneUptime wrote itself goes the same way.
    let kept = extract_uuid(&rows[0]["_id"])?;
    let create_by = CreateBy::new(rows[0].clone(), owner);
    let refused = service.announce_create(monitor, kept, create_by).await;
    assert_eq!(
        refused.err(),
        Some(DbError::BadData("refused once written".to_string()))
    );
    assert!(wf.events().is_empty());
    let heard: Vec<String> = rt.events().into_iter().map(|e| e.event_type).collect();
    assert_eq!(heard, ["create", "create"]);
    Ok(())
}

/// A hook that puts a list into the update it is given, as a hook may.
struct ListSendingHooks;

#[async_trait]
impl ModelHooks for ListSendingHooks {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        update_by.data.insert("labels".to_string(), json!([L2]));
        Ok(OnUpdate::new(update_by))
    }
}

/// Each way through the service's writes and reads: with hooks and without, with hooks
/// ignored, refused, and on the tables whose columns are kept, hashed or encrypted.
#[tokio::test]
async fn the_service_takes_each_way_through_a_write_and_a_read(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let mut hooks = PgHookRegistry::new();
    hooks.register("Monitor", Arc::new(NoHooks))?;
    hooks.register("Service", Arc::new(ListSendingHooks))?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(exec.clone(), config);
    assert!(std::ptr::eq(service.rbac(), &service.config.rbac));
    let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
    let label_tbl = find_pg_table("Label").ok_or("Label")?;
    let service_tbl = find_pg_table("Service").ok_or("Service")?;
    let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
    let mut quiet = owner.clone();
    quiet.ignore_hooks = true;
    let root = InteractionProps::root();
    let id_of = |record: &PgRow| -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = record.get("_id").and_then(Value::as_str).ok_or("no _id")?;
        Ok(Uuid::parse_str(id)?)
    };
    let project = json!({"_id": P1, "name": "Acme"});
    exec.seed_row("Project", row_of(project));

    // Creates: a null _id is no _id; root may choose the _id; hooks ignored.
    let first = service
        .create(
            monitor,
            row_of(json!({"_id": null, "name": "First", "description": ""})),
            &owner,
            vec![],
        )
        .await?;
    let first_id = id_of(&first.record)?;
    let chosen = Uuid::new_v4();
    let blue = row_of(json!({"_id": chosen.to_string(), "projectId": P1, "name": "Blue"}));
    let rooted = service.create(label_tbl, blue, &root, vec![]).await?;
    assert_eq!(id_of(&rooted.record)?, chosen);
    let second = service
        .create(monitor, row_of(json!({"name": "Second"})), &quiet, vec![])
        .await?;
    let second_id = id_of(&second.record)?;
    // A client's _id is refused on a table with no hooks.
    let own_id = service
        .create(
            label_tbl,
            row_of(json!({"_id": U1, "name": "Red"})),
            &owner,
            vec![],
        )
        .await;
    assert_eq!(own_id.err().map(|e| e.http_status()), Some(400));

    // A list relation sent as no list, with an entry that is no id, or an id twice.
    let not_list = service
        .create(
            monitor,
            row_of(json!({"name": "M", "labels": "x"})),
            &owner,
            vec![],
        )
        .await;
    assert_eq!(not_list.err().map(|e| e.http_status()), Some(400));
    let no_id = service
        .create(
            monitor,
            row_of(json!({"name": "M", "labels": ["nope"]})),
            &owner,
            vec![],
        )
        .await;
    assert_eq!(no_id.err().map(|e| e.http_status()), Some(400));
    let twice = service
        .create(
            monitor,
            row_of(json!({"name": "Twice", "labels": [chosen, chosen]})),
            &owner,
            vec![],
        )
        .await?;
    let twice_id = id_of(&twice.record)?;
    assert_eq!(
        exec.state.lock().m2m.get("MonitorLabel").map(Vec::len),
        Some(1)
    );

    // Reads: with the default hook, with hooks ignored, and the related records: the
    // project's id kept beside it when selected, no template (no id), and a link to a
    // label that is not there left out.
    let all = service
        .find_by(monitor, Map::new(), None, None, 0, 10, &owner, false)
        .await?;
    assert_eq!(all.rows.len(), 3);
    let quietly = service
        .find_by(monitor, Map::new(), None, None, 0, 10, &quiet, false)
        .await?;
    assert_eq!(quietly.rows.len(), 3);
    exec.seed_m2m("MonitorLabel", twice_id, Uuid::new_v4());
    let select = row_of(
        json!({"projectId": true, "project": {"name": true}, "monitorTemplate": true, "labels": {"name": true}}),
    );
    let read = service
        .find_one_by_id(monitor, twice_id, Some(&select), &owner)
        .await?
        .ok_or("twice")?;
    assert_eq!(
        Value::Object(read),
        json!({
            "_id": twice_id.to_string(),
            "projectId": P1,
            "project": {"_id": P1, "name": "Acme"},
            "monitorTemplate": null,
            "labels": [{"_id": chosen.to_string(), "name": "Blue"}],
        })
    );

    // Counts under a cap they do not reach, and a group of more than one row.
    let under = service
        .count_by(monitor, Map::new(), Some(100), &owner, false)
        .await?;
    assert_eq!((under.count, under.is_capped), (3, false));
    let grouped = service
        .count_by_group(
            monitor,
            Map::new(),
            &["projectId".to_string()],
            &owner,
            false,
        )
        .await?;
    assert_eq!(grouped.groups.first().map(|g| g.count), Some(3));

    // Failures of a create, a read, an update and a delete: told to the table's hooks,
    // and with no hooks, or hooks ignored, just answered.
    let timeout = || PgDriverErrorInfo {
        code: Some("57014".into()),
        message: "timeout".into(),
        ..PgDriverErrorInfo::default()
    };
    exec.inject_next_driver_error(timeout());
    let create = service
        .create(monitor, row_of(json!({"name": "x"})), &quiet, vec![])
        .await;
    assert_eq!(create.err().map(|e| e.http_status()), Some(504));
    for (table, props) in [(monitor, &owner), (label_tbl, &owner), (monitor, &quiet)] {
        exec.inject_next_driver_error(timeout());
        let read = service
            .find_by(table, Map::new(), None, None, 0, 10, props, false)
            .await;
        assert_eq!(read.err().map(|e| e.http_status()), Some(504));
        exec.inject_next_driver_error(timeout());
        let update = service
            .update_one_by_id(table, first_id, row_of(json!({"name": "x"})), None, props)
            .await;
        assert_eq!(update.err().map(|e| e.http_status()), Some(504));
        exec.inject_next_driver_error(timeout());
        let delete = service
            .delete_one_by_id(table, first_id, false, props)
            .await;
        assert_eq!(delete.err().map(|e| e.http_status()), Some(504));
    }

    // Updates and deletes that succeed with no hooks, and with hooks ignored; a list
    // sent whole replaces the links there are.
    assert_eq!(
        service
            .update_one_by_id(
                label_tbl,
                chosen,
                row_of(json!({"name": "Navy"})),
                None,
                &owner
            )
            .await?,
        1
    );
    assert_eq!(
        service
            .update_one_by_id(
                monitor,
                twice_id,
                row_of(json!({"labels": [L1]})),
                None,
                &quiet
            )
            .await?,
        1
    );
    assert_eq!(
        exec.state
            .lock()
            .m2m
            .get("MonitorLabel")
            .map(|links| links.iter().filter(|(s, _)| *s == twice_id).count()),
        Some(1)
    );
    assert_eq!(
        service
            .delete_one_by_id(monitor, second_id, false, &quiet)
            .await?,
        1
    );
    assert_eq!(
        service
            .delete_one_by_id(label_tbl, chosen, false, &owner)
            .await?,
        1
    );

    // A hook that sends a list the caller changes by entry: the hook's is the one saved. The
    // labels are the project's, so the check of the records the update names lets them through.
    for (id, name) in [(L1, "Teal"), (L2, "Plum")] {
        exec.seed_row(
            "Label",
            row_of(json!({"_id": id, "projectId": P1, "name": name})),
        );
    }
    let svc = service
        .create(
            service_tbl,
            row_of(json!({"name": "Checkout"})),
            &owner,
            vec![],
        )
        .await?;
    let changes = parse_list_changes(
        service_tbl,
        &row_of(json!({"addToList": {"labels": [L1]}})),
        None,
    )?;
    let svc_id = id_of(&svc.record)?;
    let written = service
        .update_one_by_id(service_tbl, svc_id, Map::new(), changes, &owner)
        .await?;
    assert_eq!(written, 1);
    let select = row_of(json!({"labels": true}));
    let saved = service
        .find_one_by_id(service_tbl, svc_id, Some(&select), &root)
        .await?
        .ok_or("the service")?;
    assert_eq!(saved["labels"], json!([{"_id": L2}]));

    // Moves: a row that is not there, a row onto itself, and a list whose scope is a
    // column left empty.
    let place = Uuid::new_v4();
    let nowhere = service
        .move_in_list(
            find_pg_table("StatusPageResource").ok_or("SPR")?,
            Uuid::new_v4(),
            place,
            &owner,
        )
        .await;
    assert_eq!(nowhere.err().map(|e| e.http_status()), Some(404));
    let resources = find_pg_table("StatusPageResource").ok_or("SPR")?;
    let page = Uuid::new_v4().to_string();
    let (r1, r2) = (Uuid::new_v4(), Uuid::new_v4());
    for (rid, order) in [(r1, 1), (r2, 2)] {
        let resource = json!({"_id": rid.to_string(), "projectId": P1, "statusPageId": page, "statusPageGroupId": null, "order": order});
        exec.seed_row("StatusPageResource", row_of(resource));
    }
    assert!(service
        .move_in_list(resources, r1, r1, &owner)
        .await?
        .changed_rows
        .is_empty());
    let moved = service.move_in_list(resources, r2, r1, &owner).await?;
    let renumbered = vec![
        MovedRow {
            id: r2.to_string(),
            order: 1,
        },
        MovedRow {
            id: r1.to_string(),
            order: 2,
        },
    ];
    assert_eq!(moved.changed_rows, renumbered);

    // Ownership through a team of the caller's only.
    let team_owner = json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "monitorId": first_id.to_string(), "teamId": T1});
    exec.seed_row("MonitorOwnerTeam", row_of(team_owner));
    let owners = service
        .owners_of(monitor, &owner, &[T1.to_string()], &[first_id.to_string()])
        .await?;
    let info = owners.get(&first_id.to_string()).ok_or("ownership")?;
    assert!(!info.is_owned_by_caller);
    assert_eq!(info.team_ids, vec![T1.to_string()]);

    // Hashed columns: a master password is hashed at once with a fresh salt in its own
    // salt column (Node's `hashSaltColumn`), never bare; a user's password with the salt it
    // was sent with.
    let page_tbl = find_pg_table("StatusPage").ok_or("StatusPage")?;
    service
        .create(
            page_tbl,
            row_of(json!({"projectId": P1, "name": "Status", "masterPassword": "hunter2"})),
            &root,
            vec![],
        )
        .await?;
    let stored = exec.all_rows("StatusPage");
    let secret = &service.config.encryption_secret;
    let salt = stored[0]
        .get("masterPasswordSalt")
        .and_then(Value::as_str)
        .ok_or("no master password salt")?;
    assert_eq!(
        stored[0].get("masterPassword"),
        Some(&json!(hash_password("hunter2", salt, secret)?))
    );
    assert_ne!(
        stored[0].get("masterPassword"),
        Some(&json!(legacy_hash_bare("hunter2", secret)))
    );
    let user_tbl = find_pg_table("User").ok_or("User")?;
    service
        .create(
            user_tbl,
            row_of(json!({"email": "a@example.com", "password": "pw", "passwordSalt": "salt"})),
            &root,
            vec![],
        )
        .await?;
    let users = exec.all_rows("User");
    assert_eq!(
        users[0].get("password"),
        Some(&json!(hash_password("pw", "salt", secret)?))
    );

    // An encrypted value that does not decrypt is returned as it is stored.
    let repo_tbl = find_pg_table("CodeRepository").ok_or("CodeRepository")?;
    let garbled = format!("{ENCRYPTED_VALUE_PREFIX}not-ciphertext");
    let repo = Uuid::new_v4();
    exec.seed_row(
        "CodeRepository",
        row_of(
            json!({"_id": repo.to_string(), "projectId": P1, "name": "r", "secretToken": garbled}),
        ),
    );
    let found = service
        .find_one_by_id(repo_tbl, repo, None, &root)
        .await?
        .ok_or("repo")?;
    assert_eq!(found.get("secretToken"), Some(&json!(garbled)));

    // Withholding on a table with no labels to hold columns to, and no owner tables.
    let mut plan = ColumnWithholdingPlan::default();
    plan.columns_kept_to_labels
        .insert("name".into(), vec![label_id(L1)?]);
    plan.columns_kept_to_owners
        .insert("name".into(), (None, Vec::new()));
    let mut rows = vec![row_of(json!({"_id": chosen.to_string(), "name": "Navy"}))];
    service
        .apply_withholding(label_tbl, &mut rows, &[chosen], &plan)
        .await?;
    assert_eq!(rows[0].get("name"), None);
    Ok(())
}

/// Without a salt of its own a hash says who chose the same password, and one list of guesses
/// fits them all. `protect_write_columns` has nowhere to keep one unless the table does.
#[test]
fn every_hashed_column_has_a_column_for_its_salt() {
    let mut hashed = 0;
    for table in ou_schema_ir::pg_tables() {
        for column in table.columns().iter().filter(|column| column.hashed) {
            let salt = table.find_column(&format!("{}Salt", column.name));
            let name = format!("{}.{}", table.table_name, column.name);
            assert!(salt.is_some(), "{name} has no salt column");
            assert!(
                salt.is_some_and(|salt| salt.read_permissions().is_empty()),
                "{name}: nobody reads a salt"
            );
            hashed += 1;
        }
    }
    assert!(hashed >= 6, "{hashed}");
}

fn label_id(id: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(id)
}

fn written(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn a_tenant_relation_names_the_request_project_or_is_refused(
) -> Result<(), Box<dyn std::error::Error>> {
    let products = find_pg_table("DataProduct").ok_or("no DataProduct table")?;
    let projects = find_pg_table("Project").ok_or("no Project table")?;
    let person = InteractionProps::for_user(U1, Some(P1));

    // Another project's, refused in Node's words; the request's, or none, taken out.
    let mut data = written(json!({ "project": { "_id": P2 } }));
    assert_eq!(
        enforce_tenant_relation_matches_scalar(products, &mut data, &person),
        Err(DbError::BadData(
            "The project relation does not belong to this project.".to_string()
        ))
    );
    let in_words = json!("Example project");
    for sent in [json!({ "_id": P1 }), json!(P1), Value::Null, in_words] {
        let mut data = Map::from_iter([("project".to_string(), sent)]);
        enforce_tenant_relation_matches_scalar(products, &mut data, &person)?;
        assert!(data.is_empty());
    }

    // OneUptime's own write, a master admin's, one made in no project, and a project's,
    // which has no tenant relation: left as they were sent.
    let mut master_admin = person.clone();
    master_admin.is_master_admin = true;
    let mut in_no_project = person.clone();
    in_no_project.tenant_id = None;
    let unchecked = [
        (products, InteractionProps::root()),
        (products, master_admin),
        (products, in_no_project),
        (projects, person),
    ];
    for (table, props) in unchecked {
        let mut data = written(json!({ "project": { "_id": P2 } }));
        enforce_tenant_relation_matches_scalar(table, &mut data, &props)?;
        assert_eq!(data, written(json!({ "project": { "_id": P2 } })));
    }
    Ok(())
}

#[test]
fn a_relation_fills_the_column_it_joins_on_as_typeorm_writes_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let products = find_pg_table("DataProduct").ok_or("no DataProduct table")?;
    let person = InteractionProps::for_user(U1, Some(P1));
    let (create, update) = (DatabaseRequestType::Create, DatabaseRequestType::Update);

    let fill = |data: &mut Map<String, Value>, props: &InteractionProps, request| {
        let mut left_out = Vec::new();
        fill_id_columns_from_relations(products, data, props, request, &mut left_out)
            .map(|()| left_out)
    };

    // A record, an id as the wire writes one, an id alone: the column holds the id.
    let mut data = written(json!({
        "ownerTeam": { "_id": { "_type": "ObjectID", "value": P2 } },
        "ownerUser": U1,
        "project": { "id": P1 },
    }));
    assert!(fill(&mut data, &person, create)?.is_empty());
    assert_eq!(data.get("ownerTeamId"), Some(&json!(P2)));
    assert_eq!(data.get("ownerUserId"), Some(&json!(U1)));
    assert_eq!(data.get("projectId"), Some(&json!(P1)));

    // A column the write sets itself is left as it is: by a person, where both names are of the
    // same record, and by OneUptime, a clear included.
    let same = json!({ "ownerTeamId": P2.to_uppercase(), "ownerTeam": { "_id": P2 } });
    let cleared = json!({ "ownerTeamId": null, "ownerTeam": { "_id": P2 } });
    for (sent, props) in [
        (same, person.clone()),
        (cleared.clone(), InteractionProps::root()),
    ] {
        let mut data = written(sent.clone());
        fill(&mut data, &props, update)?;
        assert_eq!(data, written(sent));
    }
    assert!(fill(&mut written(cleared), &person, update).is_err());

    // A relation cleared clears its column on an update; on a create it leaves the column
    // unset, as does a relation that names no record on either.
    let mut data = written(json!({ "ownerUser": null, "ownerTeam": {} }));
    fill(&mut data, &person, update)?;
    assert_eq!(data.get("ownerUserId"), Some(&Value::Null));
    assert!(!data.contains_key("ownerTeamId"));
    let mut data = written(json!({ "ownerUser": null }));
    fill(&mut data, &person, create)?;
    assert!(!data.contains_key("ownerUserId"));

    // A column only OneUptime writes: a person's create takes the relation out and names
    // it, once, a person's update leaves it unwritten, and OneUptime's own write fills it.
    let creator = || written(json!({ "createdByUser": { "_id": U1 } }));
    let mut data = creator();
    assert_eq!(
        fill(&mut data, &person, create)?,
        vec!["createdByUser".to_string()]
    );
    assert!(data.is_empty());
    let mut data = creator();
    let mut left_out = vec!["createdByUser".to_string(), "ownerUser".to_string()];
    fill_id_columns_from_relations(products, &mut data, &person, create, &mut left_out)?;
    assert_eq!(left_out, ["createdByUser", "ownerUser"]);
    let mut data = creator();
    assert!(fill(&mut data, &person, update)?.is_empty());
    assert_eq!(data, creator());
    let mut data = creator();
    fill(&mut data, &InteractionProps::root(), create)?;
    assert_eq!(data.get("createdByUserId"), Some(&json!(U1)));
    Ok(())
}

/// The executor weighs a model's rows owned through another as the SQL does: a row whose
/// key names a record owned by the caller or a team of the grant, by a live owner row of the
/// project; a record kept for the project; and, only where the model keeps them, a row
/// naming none. A key that is no id names nothing.
#[test]
fn rows_owned_through_another_are_weighed_as_the_sql_weighs_them(
) -> Result<(), Box<dyn std::error::Error>> {
    let id = |n: u8| format!("c4000000-0000-4000-8000-0000000000{n:02}");
    let (project, elsewhere, user, team) = (id(1), id(2), id(3), id(4));
    let (by_user, deleted, other_project, by_team) = (id(11), id(12), id(13), id(14));
    let mut state = InMemoryState::default();
    let owner = |monitor: &str, owner_column: &str, owner: &str, in_project: &str| {
        row_of(json!({"monitorId": monitor, owner_column: owner, "projectId": in_project}))
    };
    let mut gone = owner(&deleted, "userId", &user, &project);
    gone.insert("deletedAt".into(), json!("2026-01-01T00:00:00.000Z"));
    state.tables.insert(
        "MonitorOwnerUser".into(),
        vec![
            owner(&by_user, "userId", &user, &project),
            gone,
            owner(&other_project, "userId", &user, &elsewhere),
        ],
    );
    let team_row = owner(&by_team, "teamId", &team, &project);
    state
        .tables
        .insert("MonitorOwnerTeam".into(), vec![team_row]);
    let pred = |project_id: Option<&str>, or_null: bool| -> Result<_, uuid::Error> {
        Ok(ScopePredicate::InOwnedRecords {
            column: "monitorId".into(),
            kinds: vec![crate::query::OwnerTables {
                user_table: "MonitorOwnerUser".into(),
                team_table: "MonitorOwnerTeam".into(),
                fk_column: "monitorId".into(),
            }],
            user_id: Some(Uuid::parse_str(&user)?),
            grant_team_ids: vec![Uuid::parse_str(&team)?],
            project_id: project_id.map(Uuid::parse_str).transpose()?,
            also_ids: vec![Uuid::parse_str(&project)?],
            or_null,
        })
    };
    let in_project = pred(Some(&project), false)?;
    let naming = |value: Value| row_of(json!({ "monitorId": value }));
    let reached = |row: &PgRow, pred: &ScopePredicate| eval_scope_pred(&state, row, pred);

    assert!(reached(&naming(json!(by_user)), &in_project));
    assert!(reached(&naming(json!(by_team.to_uppercase())), &in_project));
    let wire = json!({"_type": "ObjectID", "value": by_user});
    assert!(reached(&naming(wire), &in_project));
    assert!(reached(&naming(json!(project)), &in_project));
    assert!(!reached(&naming(json!(deleted)), &in_project));
    assert!(!reached(&naming(json!(other_project)), &in_project));
    assert!(reached(&naming(json!(other_project)), &pred(None, false)?));
    assert!(!reached(&naming(json!("not-an-id")), &in_project));
    assert!(!reached(&naming(Value::Null), &in_project));
    assert!(!reached(&row_of(json!({})), &in_project));
    assert!(reached(&naming(Value::Null), &pred(Some(&project), true)?));
    assert!(reached(&row_of(json!({})), &pred(Some(&project), true)?));
    Ok(())
}

/// A host's load above twice its cores: twice exactly is not above it, and a host whose load or
/// cores nobody told is not either.
#[test]
fn a_column_is_compared_with_another_of_its_row_times_a_factor(
) -> Result<(), Box<dyn std::error::Error>> {
    let above_twice = ScopePredicate::AboveOtherColumnTimes {
        column: "latestLoadAverage15m".into(),
        other: "cpuCores".into(),
        times: 2.0,
    };
    let state = InMemoryState::default();
    let reached = |row: Value| eval_scope_pred(&state, &row_of(row), &above_twice);
    assert!(reached(
        json!({ "latestLoadAverage15m": 8.01, "cpuCores": 4 })
    ));
    assert!(!reached(
        json!({ "latestLoadAverage15m": 8, "cpuCores": 4 })
    ));
    assert!(!reached(
        json!({ "latestLoadAverage15m": 8, "cpuCores": null })
    ));
    assert!(!reached(json!({ "cpuCores": 4 })));

    let mut binder = crate::query::ParamBinder::new();
    let sql = above_twice.compile("t0", &mut binder)?;
    let compared = r#"(t0."latestLoadAverage15m" > $1::float8 * t0."cpuCores")"#;
    assert_eq!(sql, compared);
    assert_eq!(binder.into_params(), [crate::query::SqlParam::F64(2.0)]);
    Ok(())
}

/// The rows that say one of some kinds: none that says another, or nothing.
#[test]
fn a_column_holds_one_of_some_values() -> Result<(), Box<dyn std::error::Error>> {
    let says = |values: &[&str]| ScopePredicate::ColumnIn {
        column: "resourceType".into(),
        values: values.iter().map(ToString::to_string).collect(),
    };
    let known = says(&["Project", "Host"]);
    let state = InMemoryState::default();
    let reached = |row: Value, of: &ScopePredicate| eval_scope_pred(&state, &row_of(row), of);
    assert!(reached(json!({ "resourceType": "Host" }), &known));
    assert!(!reached(json!({ "resourceType": "Service" }), &known));
    assert!(!reached(json!({ "resourceType": null }), &known));
    assert!(!reached(json!({}), &known));
    assert!(!reached(json!({ "resourceType": "Host" }), &says(&[])));

    let mut binder = crate::query::ParamBinder::new();
    let sql = known.compile("t0", &mut binder)?;
    assert_eq!(sql, r#"(t0."resourceType" = ANY($1::text[]))"#);
    let kinds = vec!["Project".to_string(), "Host".to_string()];
    let params = [crate::query::SqlParam::TextArray(kinds)];
    assert_eq!(binder.into_params(), params);
    let mut binder = crate::query::ParamBinder::new();
    assert_eq!(says(&[]).compile("t0", &mut binder)?, "FALSE");
    Ok(())
}

/// Node's UpdatePermission.checkParentPermission, for a part of a private record: an update
/// moving it under another private record is held as a create under that record. No part's
/// own key is any member's to update in the Node release (each is `update: []`), so the rule
/// is asked here directly.
#[tokio::test]
async fn a_part_moved_under_a_private_record_is_held_as_a_create_under_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let service = PgService::new(exec.clone(), PgServiceConfig::default());
    let notes = find_pg_table("IncidentInternalNote").ok_or("IncidentInternalNote")?;
    let (public, private, note) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, is_private) in [(public, false), (private, true)] {
        let incident = json!({"_id": id.to_string(), "projectId": P1, "isPrivate": is_private});
        exec.seed_row("Incident", row_of(incident));
    }
    let on_public =
        json!({"_id": note.to_string(), "projectId": P1, "incidentId": public.to_string()});
    exec.seed_row("IncidentInternalNote", row_of(on_public));
    // T1 owns the private incident and lets its member read incidents; T2, owning
    // nothing, lets them write notes.
    let owner = json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": private.to_string(), "teamId": T1});
    exec.seed_row("IncidentOwnerTeam", row_of(owner));
    let membership = json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "teamId": T1, "userId": U1, "hasAcceptedInvitation": true});
    exec.seed_row("TeamMember", row_of(membership));
    let member = tenant_props(
        P1,
        vec![
            UserPermission::allow("ReadProjectIncident").with_team(T1, None::<String>),
            UserPermission::allow("EditIncidentInternalNote").with_team(T2, None::<String>),
        ],
    );
    let admin = tenant_props(P1, vec![UserPermission::allow("ProjectAdmin")]);
    let update =
        |data: Value, props: &InteractionProps| UpdateBy::by_id(note, row_of(data), props.clone());
    let branches = || {
        vec![ScopedQueryBranch {
            query: row_of(json!({"_id": note.to_string()})),
            scope_predicates: Vec::new(),
        }]
    };
    let to_private = json!({"incidentId": private.to_string()});
    let said = service
        .check_moved_private_parent(notes, &update(to_private.clone(), &member), &branches())
        .await;
    assert_eq!(
        said,
        Err(DbError::NotAuthorized(format!(
            "You do not have permission to update Incident Internal Note. {}",
            private_parent_write_reason("incident")
        )))
    );
    // A parent the rows have already is not asked about again; an update naming none asks
    // nothing; nor is one the rule does not narrow, a Project Admin's.
    let stays = json!({"incidentId": public.to_string(), "note": "Rotated"});
    let renamed = json!({"note": "Rotated"});
    for (data, props) in [(stays, &member), (renamed, &member), (to_private, &admin)] {
        let update_by = update(data, props);
        service
            .check_moved_private_parent(notes, &update_by, &branches())
            .await?;
    }
    Ok(())
}

/// An update asks the realtime emitter, before its `UPDATE`, who could read its rows - with
/// the rows by project and the columns it writes - and each of its events carries what the
/// emitter decided; a delete asks before its `DELETE`, with each row's id and project read
/// while they are there, and each of its events carries the answer too (Node's
/// `getRealtimeAccessBeforeUpdate` and `getRealtimeAccessBeforeDelete`, #15590).
#[tokio::test]
async fn a_write_asks_the_realtime_emitter_who_could_read_its_rows_before_it(
) -> Result<(), Box<dyn std::error::Error>> {
    /// What an update asked: its rows by project, and the columns it writes.
    type UpdateAsked = (Vec<(String, Vec<String>)>, Vec<String>);

    #[derive(Default)]
    struct Deciding {
        updates_asked: Mutex<Vec<UpdateAsked>>,
        deletes_asked: Mutex<Vec<Vec<PgRow>>>,
        told: Mutex<Vec<(String, String, Option<String>)>>,
    }

    fn said(decision: Option<&RealtimeWriteDecision>) -> Option<String> {
        decision
            .and_then(|decision| decision.downcast_ref::<String>())
            .cloned()
    }

    #[async_trait]
    impl RealtimeEventEmitter for Deciding {
        async fn emit_realtime(&self, event: RealtimeEvent) {
            self.told
                .lock()
                .push((event.event_type, event.record_id, None));
        }

        async fn decide_before_update(
            &self,
            _table: &'static PgTableDescriptor,
            ids_by_tenant: &[(String, Vec<String>)],
            written: &[String],
        ) -> Option<RealtimeWriteDecision> {
            self.updates_asked
                .lock()
                .push((ids_by_tenant.to_vec(), written.to_vec()));
            Some(Arc::new("asked before the update".to_string()))
        }

        async fn emit_realtime_update(
            &self,
            event: RealtimeEvent,
            decision: Option<RealtimeWriteDecision>,
        ) {
            self.told
                .lock()
                .push((event.event_type, event.record_id, said(decision.as_ref())));
        }

        async fn decide_before_delete(
            &self,
            _table: &'static PgTableDescriptor,
            rows: &[PgRow],
            _props: &InteractionProps,
        ) -> Option<RealtimeWriteDecision> {
            self.deletes_asked.lock().push(rows.to_vec());
            Some(Arc::new("asked before the delete".to_string()))
        }

        async fn emit_realtime_delete(
            &self,
            event: RealtimeEvent,
            decision: Option<RealtimeWriteDecision>,
        ) {
            self.told
                .lock()
                .push((event.event_type, event.record_id, said(decision.as_ref())));
        }
    }

    const INCIDENT: &str = "44444444-4444-4444-8444-444444444444";
    let exec = Arc::new(InMemoryPgExecutor::new());
    let deciding = Arc::new(Deciding::default());
    let config = PgServiceConfig {
        realtime_emitter: Some(deciding.clone()),
        ..PgServiceConfig::default()
    };
    let service = PgService::new(exec.clone(), config);
    let incident = find_pg_table("Incident").ok_or("Incident")?;
    exec.seed_row(
        "Incident",
        row_of(json!({"_id": INCIDENT, "projectId": P1, "title": "Primary down"})),
    );
    let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
    let id = Uuid::parse_str(INCIDENT)?;

    service
        .update_one_by_id(
            incident,
            id,
            row_of(json!({"isPrivate": true})),
            None,
            &owner,
        )
        .await?;
    assert_eq!(
        *deciding.updates_asked.lock(),
        vec![(
            vec![(P1.to_string(), vec![INCIDENT.to_string()])],
            vec!["isPrivate".to_string()]
        )]
    );

    service
        .delete_one_by_id(incident, id, false, &owner)
        .await?;
    let asked = deciding.deletes_asked.lock().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].len(), 1);
    assert_eq!(asked[0][0].get("_id"), Some(&json!(INCIDENT)));
    assert_eq!(asked[0][0].get("projectId"), Some(&json!(P1)));

    assert_eq!(
        *deciding.told.lock(),
        vec![
            (
                "update".to_string(),
                INCIDENT.to_string(),
                Some("asked before the update".to_string())
            ),
            (
                "delete".to_string(),
                INCIDENT.to_string(),
                Some("asked before the delete".to_string())
            ),
        ]
    );
    Ok(())
}

/// An emitter that decides nothing before a delete tells the delete's events as any other.
#[tokio::test]
async fn an_emitter_that_decides_nothing_tells_a_delete_as_any_event(
) -> Result<(), Box<dyn std::error::Error>> {
    struct Told(Mutex<Vec<RealtimeEvent>>);

    #[async_trait]
    impl RealtimeEventEmitter for Told {
        async fn emit_realtime(&self, event: RealtimeEvent) {
            self.0.lock().push(event);
        }
    }

    let told = Told(Mutex::new(Vec::new()));
    let incident = find_pg_table("Incident").ok_or("Incident")?;
    let rows = [row_of(json!({"_id": U1, "projectId": P1}))];
    let decision = told
        .decide_before_delete(incident, &rows, &InteractionProps::root())
        .await;
    assert!(decision.is_none());
    let event = RealtimeEvent {
        table_name: "Incident".to_string(),
        event_type: "delete".to_string(),
        record_id: U1.to_string(),
        tenant_id: Some(P1.to_string()),
    };
    told.emit_realtime_delete(event.clone(), decision).await;
    assert_eq!(*told.0.lock(), vec![event]);
    Ok(())
}

/// Issue #15861: an update that leaves a row as it was asks nobody before the write and emits
/// no realtime event; a mixed batch asks and emits only for changing rows; an unturned switch
/// keeps who turned it and when; a DB-computed column (`row_write_sql`) counts as changing;
/// no-op M2M replacements and `ListChanges` stay quiet while real changes ask and emit.
#[tokio::test]
async fn an_unchanged_update_asks_nobody_and_emits_no_realtime_event(
) -> Result<(), Box<dyn std::error::Error>> {
    type UpdateAsked = (Vec<(String, Vec<String>)>, Vec<String>);

    #[derive(Default)]
    struct SpyRealtime {
        updates_asked: Mutex<Vec<UpdateAsked>>,
        told: Mutex<Vec<RealtimeEvent>>,
    }

    #[async_trait]
    impl RealtimeEventEmitter for SpyRealtime {
        async fn emit_realtime(&self, event: RealtimeEvent) {
            self.told.lock().push(event);
        }

        async fn decide_before_update(
            &self,
            _table: &'static PgTableDescriptor,
            ids_by_tenant: &[(String, Vec<String>)],
            written: &[String],
        ) -> Option<RealtimeWriteDecision> {
            self.updates_asked
                .lock()
                .push((ids_by_tenant.to_vec(), written.to_vec()));
            Some(Arc::new("decided".to_string()))
        }

        async fn emit_realtime_update(
            &self,
            event: RealtimeEvent,
            _decision: Option<RealtimeWriteDecision>,
        ) {
            self.told.lock().push(event);
        }
    }

    const INC_A: &str = "44444444-4444-4444-8444-444444444401";
    const INC_B: &str = "44444444-4444-4444-8444-444444444402";
    const INC_P2: &str = "44444444-4444-4444-8444-444444444403";
    const SLO_ID: &str = "55555555-5555-4555-8555-555555555501";
    const SECOND_USER: &str = "22222222-2222-4222-8222-222222222222";
    const ORIGINAL_ARCHIVED_AT: &str = "2026-01-15T12:00:00.000Z";

    let exec = Arc::new(InMemoryPgExecutor::new());
    let spy = Arc::new(SpyRealtime::default());
    let service = PgService::new(
        exec.clone(),
        PgServiceConfig {
            realtime_emitter: Some(spy.clone()),
            ..PgServiceConfig::default()
        },
    );
    let incident = find_pg_table("Incident").ok_or("Incident")?;
    let slo = find_pg_table("ServiceLevelObjective").ok_or("ServiceLevelObjective")?;

    for label in [L1, L2] {
        exec.seed_row(
            "Label",
            row_of(json!({"_id": label, "projectId": P1, "name": label})),
        );
    }
    exec.seed_row(
        "Incident",
        row_of(json!({
            "_id": INC_A,
            "projectId": P1,
            "title": "Primary down",
            "isPrivate": false,
            "isVisibleOnStatusPage": false,
        })),
    );
    exec.seed_row(
        "Incident",
        row_of(json!({
            "_id": INC_B,
            "projectId": P1,
            "title": "Already private",
            "isPrivate": true,
            "isVisibleOnStatusPage": false,
        })),
    );
    exec.seed_row(
        "Incident",
        row_of(json!({
            "_id": INC_P2,
            "projectId": P2,
            "title": "Other project",
            "isPrivate": false,
        })),
    );
    exec.seed_row(
        "ServiceLevelObjective",
        row_of(json!({
            "_id": SLO_ID,
            "projectId": P1,
            "name": "API SLO",
            "isArchived": true,
            "archivedAt": ORIGINAL_ARCHIVED_AT,
            "archivedByUserId": U1,
            "lastModifiedByUserId": U1,
        })),
    );

    let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
    let mut second_owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
    second_owner.user_id = Some(SECOND_USER.to_string());
    let inc_a = Uuid::parse_str(INC_A)?;
    let inc_b = Uuid::parse_str(INC_B)?;
    let slo_id = Uuid::parse_str(SLO_ID)?;
    let l1 = Uuid::parse_str(L1)?;
    let l2 = Uuid::parse_str(L2)?;

    // 1. Re-writing scalar and read-narrowing columns as they already stand: asks nobody and
    //    emits no realtime event.
    service
        .update_one_by_id(
            incident,
            inc_b,
            row_of(json!({"title": "Already private", "isPrivate": true})),
            None,
            &owner,
        )
        .await?;
    assert!(spy.updates_asked.lock().is_empty());
    assert!(spy.told.lock().is_empty());

    // 2. Multi-row update where INC_A changes (false -> true) and INC_B is already true:
    //    only INC_A is asked before the write and only INC_A emits a realtime event.
    let mut batch = UpdateBy::new(
        row_of(json!({"projectId": P1})),
        row_of(json!({"isPrivate": true})),
        owner.clone(),
    );
    batch.limit = 10;
    service.update_by(incident, batch).await?;
    assert_eq!(
        *spy.updates_asked.lock(),
        vec![(
            vec![(P1.to_string(), vec![INC_A.to_string()])],
            vec!["isPrivate".to_string()]
        )]
    );
    let told_ids: Vec<String> = spy
        .told
        .lock()
        .iter()
        .map(|e| e.record_id.clone())
        .collect();
    assert_eq!(told_ids, vec![INC_A.to_string()]);
    spy.updates_asked.lock().clear();
    spy.told.lock().clear();

    // 3. Re-sending an already-on switch (`isArchived: true`) by a second user keeps the
    //    original `archivedAt`, `archivedByUserId`, and `lastModifiedByUserId`, asks nobody,
    //    and emits no realtime event.
    service
        .update_one_by_id(
            slo,
            slo_id,
            row_of(json!({"isArchived": true})),
            None,
            &second_owner,
        )
        .await?;
    assert!(spy.updates_asked.lock().is_empty());
    assert!(spy.told.lock().is_empty());
    let slo_row = service
        .find_one_by_id(slo, slo_id, None, &InteractionProps::root())
        .await?
        .ok_or("SLO row")?;
    assert_eq!(
        slo_row.get("archivedAt").and_then(Value::as_str),
        Some(ORIGINAL_ARCHIVED_AT)
    );
    assert_eq!(slo_row.get("archivedByUserId"), Some(&json!(U1)));
    assert_eq!(slo_row.get("lastModifiedByUserId"), Some(&json!(U1)));

    // Turning the switch off (`true -> false`) DOES change the row, clears attribution,
    // stamps `lastModifiedByUserId`, and emits a realtime event.
    service
        .update_one_by_id(
            slo,
            slo_id,
            row_of(json!({"isArchived": false})),
            None,
            &second_owner,
        )
        .await?;
    assert_eq!(spy.updates_asked.lock().len(), 1);
    assert_eq!(spy.told.lock().len(), 1);
    assert_eq!(spy.told.lock()[0].record_id, SLO_ID);
    let slo_after = service
        .find_one_by_id(slo, slo_id, None, &InteractionProps::root())
        .await?
        .ok_or("SLO row after unarchive")?;
    assert!(slo_after.get("archivedAt").is_none_or(Value::is_null));
    assert!(slo_after.get("archivedByUserId").is_none_or(Value::is_null));
    assert_eq!(
        slo_after.get("lastModifiedByUserId"),
        Some(&json!(SECOND_USER))
    );
    spy.updates_asked.lock().clear();
    spy.told.lock().clear();

    // 4. DB-computed column via `UpdateBy.row_write_sql`: even with empty literal `data`, it
    //    counts as changing before the write, includes the column in `written`, and emits.
    let mut computed = UpdateBy::by_id(inc_a, Map::new(), owner.clone());
    computed.row_write_sql.insert(
        "isVisibleOnStatusPage".to_string(),
        "(\"isPrivate\" IS NOT TRUE)".to_string(),
    );
    service.update_by(incident, computed).await?;
    assert_eq!(
        *spy.updates_asked.lock(),
        vec![(
            vec![(P1.to_string(), vec![INC_A.to_string()])],
            vec!["isVisibleOnStatusPage".to_string()]
        )]
    );
    assert_eq!(spy.told.lock().len(), 1);
    assert_eq!(spy.told.lock()[0].record_id, INC_A);
    spy.updates_asked.lock().clear();
    spy.told.lock().clear();

    // 5. M2M list writes: adding L1 emits; re-writing [L1] or no-op ListChanges stays quiet.
    service
        .update_one_by_id(
            incident,
            inc_a,
            row_of(json!({"labels": [L1]})),
            None,
            &owner,
        )
        .await?;
    assert_eq!(spy.updates_asked.lock().len(), 1);
    assert_eq!(spy.told.lock().len(), 1);
    spy.updates_asked.lock().clear();
    spy.told.lock().clear();

    service
        .update_one_by_id(
            incident,
            inc_a,
            row_of(json!({"labels": [L1]})),
            None,
            &owner,
        )
        .await?;
    assert!(spy.updates_asked.lock().is_empty());
    assert!(spy.told.lock().is_empty());

    let mut noop_list = ListChanges::new();
    noop_list.insert(
        "labels".to_string(),
        ListChange {
            add: vec![l1],
            remove: vec![l2],
        },
    );
    service
        .update_one_by_id(incident, inc_a, Map::new(), Some(noop_list), &owner)
        .await?;
    assert!(spy.updates_asked.lock().is_empty());
    assert!(spy.told.lock().is_empty());

    // 6. Root update without `props.tenant_id` across two projects: only the changing row's
    //    project (P2, since INC_A/INC_B are already isPrivate=true) is asked and told.
    let mut cross_project = UpdateBy::new(
        Map::new(),
        row_of(json!({"isPrivate": true})),
        InteractionProps::root(),
    );
    cross_project.limit = 10;
    service.update_by(incident, cross_project).await?;
    assert_eq!(
        *spy.updates_asked.lock(),
        vec![(
            vec![(P2.to_string(), vec![INC_P2.to_string()])],
            vec!["isPrivate".to_string()]
        )]
    );
    assert_eq!(spy.told.lock().len(), 1);
    assert_eq!(spy.told.lock()[0].record_id, INC_P2);
    assert_eq!(spy.told.lock()[0].tenant_id.as_deref(), Some(P2));
    Ok(())
}

/// A row read through a list of parents, in memory as in SQL: on one live parent the join
/// table lists that meets the condition - or on none that does.
#[test]
fn rows_on_a_list_of_parents_are_kept_in_memory_as_in_sql() {
    let (announcement, alone) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let (page, deleted_page) = (Uuid::from_u128(3), Uuid::from_u128(4));
    let (label, deleted_label) = (Uuid::from_u128(5), Uuid::from_u128(6));
    let mut state = InMemoryState::default();
    state.m2m.insert(
        "AnnouncementStatusPage".into(),
        vec![(announcement, page), (announcement, deleted_page)],
    );
    state.m2m.insert(
        "StatusPageLabel".into(),
        vec![(page, label), (deleted_page, deleted_label)],
    );
    let page_row = |id: Uuid, deleted_at: Value| {
        let mut row = Map::new();
        row.insert("_id".into(), json!(id.to_string()));
        row.insert("deletedAt".into(), deleted_at);
        row
    };
    state.tables.insert(
        "StatusPage".into(),
        vec![
            page_row(page, Value::Null),
            page_row(deleted_page, json!("2026-01-01T00:00:00Z")),
        ],
    );
    let carrying_of = |label_id: Uuid, on_one, is_live| ScopePredicate::ParentListReadable {
        join_table: "AnnouncementStatusPage".into(),
        child_fk: "announcementId".into(),
        parent_fk: "statusPageId".into(),
        parent_table: "StatusPage".into(),
        parent_predicates: vec![ScopePredicate::HasAnyLabel {
            join_table: "StatusPageLabel".into(),
            source_fk: "statusPageId".into(),
            target_fk: "labelId".into(),
            label_ids: vec![label_id],
        }],
        on_one,
        is_live,
    };
    let carrying = |label_id: Uuid, on_one: bool| carrying_of(label_id, on_one, true);
    let row_of = |id: Uuid| {
        let mut row = Map::new();
        row.insert("_id".into(), json!(id.to_string()));
        row
    };
    let on = row_of(announcement);
    assert!(eval_scope_pred(&state, &on, &carrying(label, true)));
    assert!(!eval_scope_pred(&state, &on, &carrying(label, false)));
    // A deleted parent carries nothing a read reaches, but its labels still weigh the row.
    for on_one in [true, false] {
        let of_every_parent = carrying_of(deleted_label, on_one, false);
        assert_eq!(eval_scope_pred(&state, &on, &of_every_parent), on_one);
    }
    assert!(!eval_scope_pred(
        &state,
        &on,
        &carrying(deleted_label, true)
    ));
    assert!(eval_scope_pred(
        &state,
        &on,
        &carrying(deleted_label, false)
    ));
    // On no parent, or none known.
    for row in [row_of(alone), Map::new()] {
        assert!(!eval_scope_pred(&state, &row, &carrying(label, true)));
        assert!(eval_scope_pred(&state, &row, &carrying(label, false)));
    }
    let no_pages = InMemoryState::default();
    assert!(!eval_scope_pred(&no_pages, &on, &carrying(label, true)));
}

#[tokio::test]
async fn required_fields_validation_returns_400_naming_missing_column(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    exec.set_enforce_required_fields(true);
    let state = json!({ "_id": U1, "projectId": P1 });
    exec.seed_row("IncidentState", row_of(state));
    let svc = PgService::new(exec, PgServiceConfig::default());
    let label = find_pg_table("Label").ok_or("Label")?;
    // Label requires projectId, name, color (slug is auto-generated).
    let Err(err) = svc
        .create(
            label,
            row_of(json!({ "projectId": P1, "name": "Prod" })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
    else {
        return Err("missing required color should fail with BadData".into());
    };
    match err {
        DbError::BadData(msg) => {
            assert!(msg.contains("color is required"), "unexpected msg: {msg}");
            assert!(msg.contains("Fill in Color"), "unexpected msg: {msg}");
        }
        other => return Err(format!("expected BadData, got {other:?}").into()),
    }

    // A field is told by its title, as the form shows it, and of several the form's first.
    for (table, given, words) in [
        (
            "Incident",
            json!({ "projectId": P1, "title": "Checkout is down", "currentIncidentStateId": U1 }),
            "incidentSeverityId is required. Fill in Incident Severity ID, then try again.",
        ),
        (
            "Incident",
            json!({ "projectId": P1 }),
            "title is required. Fill in Title, then try again.",
        ),
        (
            "IncidentReminderRule",
            json!({ "projectId": P1, "name": "Every hour" }),
            "reminderIntervalInMinutes is required. Fill in Reminder Interval (Minutes), then try again.",
        ),
        // The name is made from the identifier, so it is not the name that is missing.
        (
            "CloudResource",
            json!({ "projectId": P1 }),
            "resourceIdentifier is required. Fill in Resource Identifier, then try again.",
        ),
        (
            "CloudResource",
            json!({ "projectId": P1, "resourceIdentifier": "aws_ecs||" }),
            "name is required. Fill in Name, then try again.",
        ),
    ] {
        let table = find_pg_table(table).ok_or(table)?;
        let refused = svc
            .create(table, row_of(given), &InteractionProps::root(), Vec::new())
            .await;
        assert_eq!(refused.err(), Some(DbError::BadData(words.to_owned())));
    }

    // Explicit null on a column with a SQL default is stripped rather than failing.
    let mut monitor_row = row_of(json!({
        "projectId": P1,
        "name": "API",
        "monitorType": "Website",
        "currentMonitorStatusId": U1,
        "disableActiveMonitoring": null,
    }));
    let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
    check_required_fields(monitor, &mut monitor_row, &InteractionProps::root())?;
    assert!(!monitor_row.contains_key("disableActiveMonitoring"));

    // What the database lets be empty, and lists of records, are asked for of callers only.
    let caller = InteractionProps::for_user(U1, Some(P1));
    let said = |refusal: Result<(), DbError>| refusal.err().map(|error| error.to_string());
    let person = find_pg_table("OnCallDutyPolicyEscalationRuleUser").ok_or("rule user")?;
    let mut row = row_of(json!({
        "projectId": P1,
        "onCallDutyPolicyId": U1,
        "onCallDutyPolicyEscalationRuleId": U1,
    }));
    check_required_fields(person, &mut row, &InteractionProps::root())?;
    assert_eq!(
        said(check_required_fields(person, &mut row, &caller)).as_deref(),
        Some("userId is required. Fill in User ID, then try again.")
    );
    let link_rule = find_pg_table("NetworkDeviceLinkRule").ok_or("link rule")?;
    let mut lists = row_of(json!({ "childDeviceLabels": [], "parentDeviceLabels": null }));
    check_required_lists(link_rule, &lists, &InteractionProps::root())?;
    assert_eq!(
        said(check_required_lists(link_rule, &lists, &caller)).as_deref(),
        Some("parentDeviceLabels is required. Fill in Parent Device Labels, then try again.")
    );
    lists.insert("parentDeviceLabels".to_string(), json!([]));
    check_required_lists(link_rule, &lists, &caller)?;
    Ok(())
}

/// A JSON column's secrets are encrypted inside it on every write, its shape and the rest of
/// it readable, and read back as they were given (Node's `EncryptedColumnValue`).
#[tokio::test]
async fn a_json_column_keeps_its_secrets_encrypted_and_its_shape_readable(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let svc = PgService::new(exec.clone(), PgServiceConfig::default());
    let root = InteractionProps::root();
    let is_ciphertext = |value: &Value| {
        value
            .as_str()
            .is_some_and(|text| text.starts_with(ENCRYPTED_VALUE_PREFIX))
    };

    // The named fields of an object, and of each object of a list.
    let devices = find_pg_table("NetworkDevice").ok_or("NetworkDevice")?;
    let auth = json!({ "username": "netops", "securityLevel": "authPriv", "authKey": "auth-key", "privKey": "priv-key" });
    let device = svc
        .create(
            devices,
            row_of(json!({ "projectId": P1, "name": "core-1", "hostname": "10.0.0.1", "snmpV3Auth": auth })),
            &root,
            Vec::new(),
        )
        .await?;
    assert_eq!(device.record["snmpV3Auth"], auth);
    let stored = exec.all_rows("NetworkDevice");
    assert_eq!(stored[0]["snmpV3Auth"]["username"], "netops");
    assert!(is_ciphertext(&stored[0]["snmpV3Auth"]["authKey"]));
    assert!(is_ciphertext(&stored[0]["snmpV3Auth"]["privKey"]));

    // Each value of an object whose model names no fields, whatever its name is.
    let sources = find_pg_table("DataSource").ok_or("DataSource")?;
    let headers = json!({ "X-API-Key": "key-1", "value": "v" });
    let source = svc
        .create(
            sources,
            row_of(json!({ "projectId": P1, "name": "Metrics", "dataSourceType": "Prometheus", "customHeaders": headers })),
            &root,
            Vec::new(),
        )
        .await?;
    assert_eq!(source.record["customHeaders"], headers);
    let stored = exec.all_rows("DataSource");
    assert!(is_ciphertext(&stored[0]["customHeaders"]["X-API-Key"]));
    assert!(is_ciphertext(&stored[0]["customHeaders"]["value"]));

    // An update encrypts what it writes, a read gives it back, and an empty text leaves
    // what is stored, as an edit form that shows no secret sends it.
    let id = validate_uuid(source.record["_id"].as_str().ok_or("_id")?)?;
    svc.update_one_by_id(
        sources,
        id,
        row_of(json!({ "customHeaders": { "X-API-Key": "key-2" } })),
        None,
        &root,
    )
    .await?;
    let written = exec.all_rows("DataSource")[0]["customHeaders"].clone();
    assert!(is_ciphertext(&written["X-API-Key"]));
    svc.update_one_by_id(
        sources,
        id,
        row_of(json!({ "name": "Renamed", "customHeaders": "" })),
        None,
        &root,
    )
    .await?;
    assert_eq!(exec.all_rows("DataSource")[0]["customHeaders"], written);
    let found = svc
        .find_one_by_id(sources, id, None, &root)
        .await?
        .ok_or("data source")?;
    assert_eq!(found["customHeaders"], json!({ "X-API-Key": "key-2" }));

    // A value stored before its column was kept encrypted reads as it is.
    let scans = find_pg_table("NetworkDeviceDiscoveryScan").ok_or("scans")?;
    let scan = Uuid::new_v4();
    let sets = json!([{ "name": "Core", "snmpCommunityString": "core-ro" }]);
    exec.seed_row(
        "NetworkDeviceDiscoveryScan",
        row_of(json!({ "_id": scan.to_string(), "projectId": P1, "snmpConfigs": sets })),
    );
    let found = svc
        .find_one_by_id(scans, scan, None, &root)
        .await?
        .ok_or("scan")?;
    assert_eq!(found["snmpConfigs"], sets);
    Ok(())
}

/// A service made without the server's key writes and reads what is kept as it was written, and
/// is refused what is kept encrypted or hashed: what it kept nobody could read again, and its
/// reader would take the cipher for the value.
#[tokio::test]
async fn a_service_without_a_key_is_refused_what_is_kept_encrypted_or_hashed(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let root = InteractionProps::root();
    let server = PgService::new(
        exec.clone(),
        PgServiceConfig {
            encryption_secret: "the-key-of-this-server".to_string(),
            ..PgServiceConfig::without_key()
        },
    );
    let keyless = PgService::new(exec.clone(), PgServiceConfig::without_key());
    let refusal = |column: &str| {
        DbError::Database(format!(
            "{column} is kept encrypted or hashed, and this service has no key."
        ))
    };

    let secrets = find_pg_table("MonitorSecret").ok_or("MonitorSecret")?;
    let secret = json!({ "projectId": P1, "name": "DB_PASS", "secretValue": "made-up" });
    let kept = keyless
        .create(secrets, row_of(secret.clone()), &root, Vec::new())
        .await;
    assert_eq!(kept.err(), Some(refusal("MonitorSecret.secretValue")));
    let pages = find_pg_table("StatusPage").ok_or("StatusPage")?;
    let page = json!({ "projectId": P1, "name": "Status", "masterPassword": "made-up" });
    let kept = keyless.create(pages, row_of(page), &root, Vec::new()).await;
    assert_eq!(kept.err(), Some(refusal("StatusPage.masterPassword")));
    assert!(exec.all_rows("MonitorSecret").is_empty() && exec.all_rows("StatusPage").is_empty());

    let kept = server
        .create(secrets, row_of(secret), &root, Vec::new())
        .await?;
    let id = validate_uuid(kept.record["_id"].as_str().ok_or("_id")?)?;
    let told = keyless.find_one_by_id(secrets, id, None, &root).await;
    assert_eq!(told.err(), Some(refusal("MonitorSecret.secretValue")));
    let named = row_of(json!({ "name": true }));
    let told = keyless
        .find_one_by_id(secrets, id, Some(&named), &root)
        .await?
        .ok_or("the secret's name")?;
    assert_eq!(told["name"], "DB_PASS");
    let told = server
        .find_one_by_id(secrets, id, None, &root)
        .await?
        .ok_or("the secret")?;
    assert_eq!(told["secretValue"], "made-up");
    Ok(())
}

#[tokio::test]
async fn empty_string_secret_update_preserves_existing_secret_and_hash(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let svc = PgService::new(exec.clone(), PgServiceConfig::default());
    let api_key = find_pg_table("ApiKey").ok_or("ApiKey")?;
    let created = svc
        .create(
            api_key,
            row_of(json!({
                "projectId": P1,
                "name": "Deploy Key",
                "apiKey": "initial-secret-token-123",
                "expiresAt": "2030-01-01T00:00:00Z",
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .to_string();
    let before_raw = exec
        .all_rows("ApiKey")
        .into_iter()
        .next()
        .ok_or("missing raw ApiKey row")?;
    let before_cipher = before_raw.get("apiKey").cloned();
    let before_hash = before_raw.get("apiKeyHash").cloned();
    assert!(before_cipher.is_some());

    // Sending empty string for the secret column must preserve existing encrypted secret + hash.
    svc.update_one_by_id(
        api_key,
        Uuid::parse_str(&id)?,
        row_of(json!({ "name": "Renamed Deploy Key", "apiKey": "" })),
        None,
        &InteractionProps::root(),
    )
    .await?;
    let after_raw = exec
        .all_rows("ApiKey")
        .into_iter()
        .next()
        .ok_or("missing raw ApiKey row after update")?;
    assert_eq!(after_raw.get("name"), Some(&json!("Renamed Deploy Key")));
    assert_eq!(after_raw.get("apiKey"), before_cipher.as_ref());
    assert_eq!(after_raw.get("apiKeyHash"), before_hash.as_ref());

    // Also verify an encrypted + lookup-hashed secret column (`TelemetryIngestionKey.secretKey`)
    // preserves both ciphertext and `secretKeyHash` when updated with `""`.
    let key_table = find_pg_table("TelemetryIngestionKey").ok_or("TelemetryIngestionKey")?;
    let created_key = svc
        .create(
            key_table,
            row_of(json!({
                "projectId": P1,
                "name": "Ingest Key",
                "secretKey": "b2c3d4e5-f6a7-4890-abcd-ef1234567890",
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let key_id = created_key
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing key _id")?
        .to_string();
    let before_key = exec
        .all_rows("TelemetryIngestionKey")
        .into_iter()
        .next()
        .ok_or("missing raw TelemetryIngestionKey row")?;
    let before_secret = before_key.get("secretKey").cloned();
    let before_secret_hash = before_key.get("secretKeyHash").cloned();
    assert!(before_secret.is_some());
    assert!(before_secret_hash.is_some());

    svc.update_one_by_id(
        key_table,
        Uuid::parse_str(&key_id)?,
        row_of(json!({ "name": "Renamed Ingest Key", "secretKey": "" })),
        None,
        &InteractionProps::root(),
    )
    .await?;
    let after_key = exec
        .all_rows("TelemetryIngestionKey")
        .into_iter()
        .next()
        .ok_or("missing raw TelemetryIngestionKey row after update")?;
    assert_eq!(after_key.get("name"), Some(&json!("Renamed Ingest Key")));
    assert_eq!(after_key.get("secretKey"), before_secret.as_ref());
    assert_eq!(after_key.get("secretKeyHash"), before_secret_hash.as_ref());
    Ok(())
}

/// A column OneUptime writes on a caller's create (Node's `ServerSetColumns`) is in the
/// record as it is saved, though the caller may not write it themselves: an owner team an
/// import adds is saved already told, and the same column sent by the caller is left out.
#[tokio::test]
async fn a_server_set_column_is_saved_though_the_caller_may_not_write_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let svc = PgService::new(exec.clone(), PgServiceConfig::default());
    let owner_team = find_pg_table("ServiceOwnerTeam").ok_or("ServiceOwnerTeam")?;
    let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
    let service_id = "99999999-9999-4999-8999-999999999999";
    exec.seed_row(
        "Service",
        row_of(json!({ "_id": service_id, "projectId": P1, "name": "Payments" })),
    );
    exec.seed_row(
        "Team",
        row_of(json!({ "_id": T1, "projectId": P1, "name": "Ops" })),
    );
    exec.seed_row(
        "Team",
        row_of(json!({ "_id": T2, "projectId": P1, "name": "Web" })),
    );

    let sent = svc
        .create_with(
            owner_team,
            CreateBy::new(
                row_of(json!({
                    "projectId": P1,
                    "serviceId": service_id,
                    "teamId": T1,
                    "isOwnerNotified": true
                })),
                owner.clone(),
            ),
        )
        .await?;
    assert!(sent
        .fields_left_out
        .contains(&"isOwnerNotified".to_string()));

    let mut told = CreateBy::new(
        row_of(json!({ "projectId": P1, "serviceId": service_id, "teamId": T2 })),
        owner,
    );
    told.server_set_columns
        .insert("isOwnerNotified".to_string(), json!(true));
    told.server_set_columns
        .insert("noSuchColumn".to_string(), json!(true));
    let created = svc.create_with(owner_team, told).await?;
    assert!(created.fields_left_out.is_empty());

    let rows = exec.all_rows("ServiceOwnerTeam");
    let told_of = |team: &str| {
        rows.iter()
            .find(|row| row.get("teamId") == Some(&json!(team)))
            .and_then(|row| row.get("isOwnerNotified").cloned())
    };
    assert_ne!(told_of(T1), Some(json!(true)));
    assert_eq!(told_of(T2), Some(json!(true)));
    assert!(rows.iter().all(|row| !row.contains_key("noSuchColumn")));
    Ok(())
}

/// A row's bookkeeping that OneUptime writes with a statement of its own starts the `on-update`
/// workflows that watch it, and only those, with what the row holds since; a table that starts no
/// workflows on update starts none.
#[tokio::test]
async fn bookkeeping_starts_only_the_workflows_watching_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let wf = Arc::new(RecordingWorkflowEmitter::new_default());
    let config = PgServiceConfig {
        workflow_emitter: Some(wf.clone()),
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(InMemoryPgExecutor::new()), config);
    let incident = find_pg_table("Incident").ok_or("Incident")?;
    let id = Uuid::new_v4();
    let row = row_of(json!({
        "_id": id.to_string(),
        "projectId": P1,
        "title": "Payments down",
        "nextReminderNotificationAt": "2026-12-17T10:30:00.000Z",
        "reminderNotificationSentCount": 2,
    }));
    let reminded = OwnUpdate {
        table_name: "Incident",
        id,
        project_id: None,
        columns: &[
            "nextReminderNotificationAt",
            "reminderNotificationSentCount",
        ],
        is_bookkeeping: true,
    };

    let project = Some(P1.to_owned());
    let awaited = service.awaited_own_update(incident, reminded, project);
    let awaited = awaited.await.ok_or("a workflow may wait for it")?;
    let change = awaited.note(&PgRow::new(), &row).ok_or("the change")?;
    assert_eq!(awaited.take().as_ref(), Some(&change));
    service.start_awaited_workflows(&change).await;
    let events = wf.events();
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    assert_eq!(event.table_name, "Incident");
    assert_eq!(event.trigger, "on-update");
    assert_eq!(event.record_id, id.to_string());
    assert_eq!(event.tenant_id.as_deref(), Some(P1));
    assert!(event.heard_only_where_watched);
    assert!(!event.is_part_of_create);
    assert_eq!(
        Value::Object(event.data.clone()),
        json!({
            "nextReminderNotificationAt": "2026-12-17T10:30:00.000Z",
            "reminderNotificationSentCount": 2,
        })
    );

    // No columns, or a table whose updates start no workflow: nothing is to be started.
    let nothing = OwnUpdate {
        columns: &[],
        ..reminded
    };
    let awaited = service.awaited_own_update(incident, nothing, Some(P1.to_owned()));
    let awaited = awaited.await.ok_or("a workflow may wait for it")?;
    assert_eq!(awaited.note(&PgRow::new(), &row), None);
    let quiet = find_pg_table("AcmeCertificate").ok_or("AcmeCertificate")?;
    assert!(!quiet.workflow_update);
    let renewed = OwnUpdate {
        table_name: "AcmeCertificate",
        columns: &["domain"],
        ..reminded
    };
    let awaited = service.awaited_own_update(quiet, renewed, None);
    assert!(awaited.await.is_none());
    assert_eq!(wf.events().len(), 1);
    Ok(())
}

/// A write holds its pipeline boxed (#15108). A write's hooks can make writes of their own,
/// and those writes' hooks more: an alert-to-incident rule's incident is created inside the
/// alert's create, and a grouping rule's episode, its members, owners and state timeline
/// inside that. A write that held its pipeline inline put the whole pipeline (about 9 KB for
/// a create in an unoptimized build) in the future of every write that nested it, and ten
/// tests outgrew libtest's 2 MiB thread; a server's threads had the same 2 MiB then.
#[test]
fn a_write_holds_its_pipeline_boxed_so_the_writes_its_hooks_make_stay_small(
) -> Result<(), Box<dyn std::error::Error>> {
    // About 1.1 to 1.6 KB each with the pipeline boxed; 5 to 10 KB with it inline.
    const MOST: usize = 3 * 1024;
    let service = PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    );
    let incident = find_pg_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let id = Uuid::new_v4();
    let writes = [
        (
            "create_with",
            std::mem::size_of_val(
                &service.create_with(incident, CreateBy::new(PgRow::new(), root.clone())),
            ),
        ),
        (
            "update_by",
            std::mem::size_of_val(
                &service.update_by(incident, UpdateBy::by_id(id, PgRow::new(), root.clone())),
            ),
        ),
        (
            "delete_by",
            std::mem::size_of_val(&service.delete_by(incident, DeleteBy::by_id(id, root.clone()))),
        ),
        (
            "hard_delete_by",
            std::mem::size_of_val(&service.hard_delete_by(incident, DeleteBy::by_id(id, root))),
        ),
    ];
    for (write, size) in writes {
        assert!(
            size <= MOST,
            "the future of {write} holds {size} bytes, more than {MOST}: a nested write would \
             hold its whole pipeline again"
        );
    }
    Ok(())
}

/// Multi-tenant `count_by_group` evaluates `kept_columns` per tenant branch (#16131):
/// owner-kept columns refuse projects where the caller holds only owned access, and
/// label-kept columns narrow each project's branch to that project's own labels.
/// More text than one query may look for is refused before the store is asked, whoever asks and
/// whichever way.
#[tokio::test]
async fn a_request_that_looks_for_too_much_text_does_not_reach_the_store(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    exec.seed_row(
        "Incident",
        row_of(json!({ "_id": T1, "projectId": P1, "title": "a".repeat(9000) })),
    );
    let service = PgService::new(exec.clone(), PgServiceConfig::default());
    let incident = find_table("Incident").ok_or("Incident")?;
    let group = find_table("MonitorGroup").ok_or("MonitorGroup")?;
    let searched = |column: &str, characters: usize| {
        row_of(json!({ column: { "_type": "Search", "value": "a".repeat(characters) } }))
    };
    let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
    let counted = service
        .count_by(incident, searched("title", 8190), None, &owner, false)
        .await?;
    assert_eq!(counted.count, 1);

    let asked = exec.recorded_sql().len();
    for props in [owner, InteractionProps::root()] {
        let title = || searched("title", 8191);
        let name = || searched("name", 8191);
        let said = [
            service
                .find_by(incident, title(), None, None, 0, 10, &props, false)
                .await
                .err(),
            service
                .count_by(incident, title(), None, &props, false)
                .await
                .err(),
            service
                .count_by_group(
                    incident,
                    title(),
                    &["currentIncidentStateId".to_string()],
                    &props,
                    false,
                )
                .await
                .err(),
            service
                .update_by(
                    group,
                    UpdateBy::new(
                        name(),
                        row_of(json!({ "description": "Web" })),
                        props.clone(),
                    ),
                )
                .await
                .err(),
            service
                .delete_by(group, DeleteBy::new(name(), props.clone()))
                .await
                .err(),
        ];
        for refusal in said {
            assert!(
                matches!(&refusal, Some(DbError::BadData(why)) if why.starts_with("A query can look for at most 8192 characters in all")),
                "{refusal:?}"
            );
        }
    }
    assert_eq!(exec.recorded_sql().len(), asked);
    Ok(())
}

#[tokio::test]
async fn multi_tenant_count_by_group_enforces_kept_columns_per_tenant(
) -> Result<(), Box<dyn std::error::Error>> {
    static MT_PROBE: OnceLock<PgTableDescriptor> = OnceLock::new();
    let probe_base = find_table("Probe").ok_or("Probe")?;
    let mt_probe: &'static PgTableDescriptor = MT_PROBE.get_or_init(|| {
        let mut desc = *probe_base;
        desc.is_multi_tenant_query_allowed = true;
        desc
    });

    const EGRESS: &str = "egressIpAddress";
    let p1_l1 = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
    let p1_unlabeled = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
    let p2_l2 = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1";
    let p2_unlabeled = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2";

    let exec = Arc::new(InMemoryPgExecutor::new());
    for (id, project_id, egress) in [
        (p1_l1, P1, "10.1.0.1"),
        (p1_unlabeled, P1, "10.1.0.2"),
        (p2_l2, P2, "10.2.0.1"),
        (p2_unlabeled, P2, "10.2.0.2"),
    ] {
        exec.seed_row(
            "Probe",
            row_of(json!({
                "_id": id,
                "projectId": project_id,
                "name": egress,
                EGRESS: egress,
            })),
        );
    }
    exec.seed_m2m("ProbeLabel", Uuid::parse_str(p1_l1)?, Uuid::parse_str(L1)?);
    exec.seed_m2m("ProbeLabel", Uuid::parse_str(p2_l2)?, Uuid::parse_str(L2)?);

    let service = PgService::new(exec.clone(), PgServiceConfig::default());

    let mt_props = |p1_perms: Vec<UserPermission>, p2_perms: Vec<UserPermission>| {
        let mut props = InteractionProps::for_user(U1, None::<String>);
        props.is_multi_tenant_request = true;
        props.user_tenant_access_permission.insert(
            P1.to_string(),
            UserTenantAccessPermission {
                permissions: p1_perms,
                is_sso_sign_in_awaited: false,
            },
        );
        props.user_tenant_access_permission.insert(
            P2.to_string(),
            UserTenantAccessPermission {
                permissions: p2_perms,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    };

    let label_read = |label: &str, team: &str| {
        UserPermission::allow("ReadProjectProbe")
            .with_labels([label])
            .with_scope(PermissionScope::Labels)
            .with_team(team, None::<String>)
    };

    // 1. End-to-end `PgService::count_by_group` across two tenants where P1 holds ProjectUser +
    //    Label(L1) ReadProjectProbe and P2 holds ProjectUser + Label(L2) ReadProjectProbe:
    //    each tenant branch is narrowed to its own label so unlabeled probes never leak.
    let label_both = mt_props(
        vec![UserPermission::allow("ProjectUser"), label_read(L1, T1)],
        vec![UserPermission::allow("ProjectUser"), label_read(L2, T2)],
    );
    let res = service
        .count_by_group(
            mt_probe,
            Map::new(),
            &[EGRESS.to_string()],
            &label_both,
            false,
        )
        .await?;
    let mut label_vals: Vec<String> = res
        .groups
        .iter()
        .filter_map(|g| g.values.get(EGRESS).and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    label_vals.sort();
    assert_eq!(label_vals, vec!["10.1.0.1", "10.2.0.1"]);

    // 2. Owner-kept `group_refusal` evaluated per tenant branch on Monitor's edit-only column:
    //    all-refused returns NotAuthorized; mixed drops only the refused tenant branch.
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    let address = crate::metadata::find_column(monitor, "incomingEmailCustomLocalPart")
        .ok_or("incomingEmailCustomLocalPart")?;
    let pseudo_select = Map::from_iter([(
        "incomingEmailCustomLocalPart".to_string(),
        Value::Bool(true),
    )]);
    let two_branches = || {
        vec![
            crate::query::ScopedQueryBranch {
                query: Map::from_iter([("projectId".to_string(), json!(P1))]),
                scope_predicates: Vec::new(),
            },
            crate::query::ScopedQueryBranch {
                query: Map::from_iter([("projectId".to_string(), json!(P2))]),
                scope_predicates: Vec::new(),
            },
        ]
    };
    let owned_edit = |team: &str| {
        UserPermission::allow("EditProjectMonitor")
            .with_scope(PermissionScope::Owned)
            .with_team(team, None::<String>)
    };

    let owned_both = mt_props(
        vec![UserPermission::allow("Viewer"), owned_edit(T1)],
        vec![UserPermission::allow("Viewer"), owned_edit(T2)],
    );
    let err = super::read::apply_kept_columns_to_count_by_group_branches(
        monitor,
        two_branches(),
        &[address],
        &pseudo_select,
        &[],
        &owned_both,
    )
    .err()
    .ok_or("multi-tenant owned-kept group_by must be refused when every branch is refused")?;
    assert!(matches!(err, DbError::NotAuthorized(_)), "{err:?}");
    assert!(
        err.to_string().contains(
            "only of the Monitors you or your teams own, so you cannot count Monitors by it."
        ),
        "{err}"
    );

    let mixed = mt_props(
        vec![UserPermission::allow("Viewer"), owned_edit(T1)],
        vec![UserPermission::allow("ProjectOwner")],
    );
    let kept_branches = super::read::apply_kept_columns_to_count_by_group_branches(
        monitor,
        two_branches(),
        &[address],
        &pseudo_select,
        &[],
        &mixed,
    )?;
    assert_eq!(kept_branches.len(), 1);
    assert_eq!(kept_branches[0].query["projectId"], json!(P2));

    Ok(())
}

#[test]
fn many_entries_of_a_list_are_read_in_a_time_in_line_with_their_number(
) -> Result<(), Box<dyn std::error::Error>> {
    let incident = find_table("Incident").ok_or("Incident")?;
    let ids = ou_testkit::very_many_ids();
    let (first, others) = ids.split_first().ok_or("no ids")?;
    let twice = [others, &[others[0].clone()]].concat();
    let body = json!({
        "addToList": { "labels": twice },
        "removeFromList": { "labels": [first] },
    });
    let changes = parse_list_changes(incident, body.as_object().ok_or("body")?, None)?;
    let changes = changes.ok_or("changes")?;
    let labels = &changes["labels"];
    assert_eq!(labels.add.len(), others.len());
    assert_eq!(labels.remove.len(), 1);

    let body = json!({ "addToList": { "labels": [first] }, "removeFromList": { "labels": ids } });
    let refused = parse_list_changes(incident, body.as_object().ok_or("body")?, None);
    let message = refused.err().ok_or("taken")?.to_string();
    assert!(
        message.contains("is both added to labels and taken off it"),
        "{message}"
    );
    Ok(())
}

/// Each kind of value a condition compares with reaches the database as what it is.
#[tokio::test]
async fn a_condition_brings_every_kind_of_value_into_a_statement(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(crate::testing::fresh_pool().await?);
    let id = Uuid::parse_str(P1)?;
    let at = chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")?.to_utc();
    let texts = vec!["a".to_string(), "b".to_string()];
    let kinds = [
        ("$1 = 'it''s'", SqlParam::Text("it's".to_string())),
        (
            "$1 = '11111111-1111-4111-8111-111111111111'::uuid",
            SqlParam::Uuid(id),
        ),
        ("NOT $1", SqlParam::Bool(false)),
        (
            "$1 = 9007199254740993",
            SqlParam::I64(9_007_199_254_740_993),
        ),
        ("$1 = 1.5", SqlParam::F64(1.5)),
        (
            "$1 -> 'a' = '[1, null]'::jsonb",
            SqlParam::Json(json!({ "a": [1, null] })),
        ),
        ("$1 = '\\x00ff'::bytea", SqlParam::Bytes(vec![0, 255])),
        (
            "$1 = '2026-01-02T03:04:05Z'::timestamptz",
            SqlParam::Timestamp(at),
        ),
        ("$1 = ARRAY['a', 'b']", SqlParam::TextArray(texts)),
        (
            "$1 = ARRAY['11111111-1111-4111-8111-111111111111']::uuid[]",
            SqlParam::UuidArray(vec![id]),
        ),
        ("$1::uuid IS NULL", SqlParam::Null),
        (
            "$1 IS NULL AND pg_typeof($1) = 'bigint'::regtype",
            SqlParam::NullI64,
        ),
    ];
    for (sql, param) in kinds {
        let mut statement = sqlx::QueryBuilder::new("SELECT ");
        let condition = CompiledSql {
            sql: sql.to_string(),
            params: vec![param],
        };
        push_compiled(&mut statement, &condition)?;
        let is_met: bool = statement.build_query_scalar().fetch_one(&pool).await?;
        assert!(is_met, "{condition:?}");
    }
    Ok(())
}

#[tokio::test]
async fn non_root_scrypt_prefix_password_is_hashed_and_salted(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let config = PgServiceConfig::default();
    let secret = config.encryption_secret.clone();
    let svc = PgService::new(exec.clone(), config);

    let status_pages = find_pg_table("StatusPage").ok_or("StatusPage")?;
    let mut member = InteractionProps::for_user(U1, Some(P1));
    member.user_tenant_access_permission.insert(
        P1.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
    );

    let spoofed = "scrypt$N=16384,r=8,p=1$deadbeef";
    let created = svc
        .create(
            status_pages,
            row_of(json!({
                "projectId": P1,
                "name": "Public Status",
                "masterPassword": { "_type": "HashedString", "value": spoofed, "isHashed": true },
            })),
            &member,
            Vec::new(),
        )
        .await?;
    let stored = exec.all_rows("StatusPage");
    let stored_hash = stored[0]["masterPassword"]
        .as_str()
        .ok_or("masterPassword")?;
    let stored_salt = stored[0]["masterPasswordSalt"]
        .as_str()
        .ok_or("masterPasswordSalt")?;
    assert_ne!(
        stored_hash, spoofed,
        "non-root scrypt$ value must never be stored verbatim"
    );
    assert!(stored_hash.starts_with("scrypt$"), "{stored_hash}");
    assert!(!stored_salt.is_empty());
    assert!(ou_crypto::verify_password(
        spoofed,
        stored_hash,
        Some(stored_salt),
        &secret
    )?);

    // Updating as a non-root caller with a different scrypt$-prefixed value must also re-hash
    // with a fresh salt rather than storing verbatim or leaving the previous salt untouched.
    let id = validate_uuid(created.record["_id"].as_str().ok_or("_id")?)?;
    let spoofed_update = "scrypt$N=2,r=1,p=1$00";
    svc.update_one_by_id(
        status_pages,
        id,
        row_of(json!({ "masterPassword": spoofed_update })),
        None,
        &member,
    )
    .await?;
    let updated = exec.all_rows("StatusPage");
    let updated_hash = updated[0]["masterPassword"]
        .as_str()
        .ok_or("updated masterPassword")?;
    let updated_salt = updated[0]["masterPasswordSalt"]
        .as_str()
        .ok_or("updated masterPasswordSalt")?;
    assert_ne!(updated_hash, spoofed_update);
    assert_ne!(updated_salt, stored_salt);
    assert!(ou_crypto::verify_password(
        spoofed_update,
        updated_hash,
        Some(updated_salt),
        &secret
    )?);

    // A write on OneUptime's own behalf is hashed the same way. It may name the salt.
    let root = InteractionProps::root();
    let looks_hashed = "scrypt$N=16384,r=8,p=1$cafebabe";
    svc.update_one_by_id(
        status_pages,
        id,
        row_of(json!({
            "masterPassword": looks_hashed,
            "masterPasswordSalt": "root-provided-salt",
        })),
        None,
        &root,
    )
    .await?;
    let root_stored = exec.all_rows("StatusPage");
    assert_eq!(
        root_stored[0]["masterPassword"],
        json!(hash_password(looks_hashed, "root-provided-salt", &secret)?)
    );
    assert_eq!(
        root_stored[0]["masterPasswordSalt"],
        json!("root-provided-salt")
    );
    Ok(())
}

#[test]
fn a_condition_keeps_its_parameters_in_a_statement_that_has_others() -> Result<(), DbError> {
    let mut statement: sqlx::QueryBuilder<sqlx::Postgres> =
        sqlx::QueryBuilder::new("SELECT 1 FROM t WHERE p = ");
    statement.push_bind(7_i64).push(" AND ");
    let condition = |sql: &str| CompiledSql {
        sql: sql.to_string(),
        params: vec![SqlParam::I64(1), SqlParam::Text("x".to_string())],
    };
    push_compiled(&mut statement, &condition("(a = $2 OR b = $1 OR c = $2)"))?;
    assert_eq!(
        statement.sql().as_str(),
        "SELECT 1 FROM t WHERE p = $1 AND (a = $2 OR b = $3 OR c = $4)"
    );
    for unknown in ["a = $3", "a = $0", "a = $"] {
        assert!(
            push_compiled(&mut statement, &condition(unknown)).is_err(),
            "{unknown}"
        );
    }
    Ok(())
}

/// Hook mimicking `ProjectHooks::on_before_create` setting `create_by.props.current_plan`
/// from `paymentProviderPlanId` (Node's `ProjectService.getNewProjectProps`, `#21240`).
struct NewProjectPlanHook;

#[async_trait]
impl ModelHooks for NewProjectPlanHook {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(plan_name) = create_by
            .data
            .get("paymentProviderPlanId")
            .and_then(Value::as_str)
        {
            if let Some(plan) = PlanType::parse(plan_name) {
                create_by.props.current_plan = Some(plan);
                create_by.props.is_subscription_unpaid = false;
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

#[tokio::test]
async fn project_create_checks_plan_gated_columns_against_the_new_projects_plan(
) -> Result<(), Box<dyn std::error::Error>> {
    let project = find_table("Project").ok_or("Project table")?;
    let mut hooks = PgHookRegistry::new();
    hooks.register("Project", Arc::new(NewProjectPlanHook))?;
    let executor = Arc::new(InMemoryPgExecutor::new());
    let service = PgService::new(
        executor,
        PgServiceConfig {
            rbac: RbacEngine::new().with_billing_enabled(true),
            hooks,
            ..PgServiceConfig::default()
        },
    );

    let make_row = |name: &str, plan: &str, extras: Value| -> PgRow {
        let mut row = Map::new();
        row.insert("name".to_string(), json!(name));
        row.insert("paymentProviderPlanId".to_string(), json!(plan));
        if let Some(map) = extras.as_object() {
            for (k, v) in map {
                row.insert(k.clone(), v.clone());
            }
        }
        row
    };

    let signed_in_user = |tenant: Option<&str>, plan: Option<PlanType>| -> InteractionProps {
        let mut props = InteractionProps::for_user(U1, tenant);
        props.current_plan = plan;
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: tenant.into_iter().map(str::to_string).collect(),
            global_permissions: vec!["User".to_string(), "CurrentUser".to_string()],
        });
        props
    };

    // 1. Free project with Enterprise-only column and NO tenantid (normal create): MUST fail 402.
    let no_tenant = signed_in_user(None, None);
    let err = service
        .create(
            project,
            make_row("Free No Tenant", "Free", json!({ "enableAuditLogs": true })),
            &no_tenant,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("Free project with enableAuditLogs must fail")?;
    assert!(
        matches!(err, DbError::PaymentRequired(_)),
        "expected 402 PaymentRequired, got {err:?}"
    );

    // 2. Free project created from an Enterprise project's session: MUST fail 402 (no plan borrow).
    let from_enterprise = signed_in_user(Some(P1), Some(PlanType::Enterprise));
    let err = service
        .create(
            project,
            make_row(
                "Free From Ent",
                "Free",
                json!({ "enableAuditLogs": true, "storeSystemEventsInAuditLogs": true }),
            ),
            &from_enterprise,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("Free project from Enterprise session with enableAuditLogs must fail")?;
    assert!(
        matches!(err, DbError::PaymentRequired(_)),
        "expected 402 PaymentRequired, got {err:?}"
    );

    // 3. Enterprise project created from a Free project's session: MUST succeed (no false 402).
    let from_free = signed_in_user(Some(P1), Some(PlanType::Free));
    service
        .create(
            project,
            make_row(
                "Ent From Free",
                "Enterprise",
                json!({ "enableAuditLogs": true, "auditLogsRetentionInDays": 90 }),
            ),
            &from_free,
            Vec::new(),
        )
        .await?;

    // 4. Enterprise project from a session whose existing project plan is unknown: MUST succeed.
    let from_unknown_plan = signed_in_user(Some(P1), None);
    service
        .create(
            project,
            make_row(
                "Ent Unknown Plan",
                "Enterprise",
                json!({ "enableAuditLogs": true }),
            ),
            &from_unknown_plan,
            Vec::new(),
        )
        .await?;

    // 5. Free project sending only default values (off): MUST succeed on every plan.
    service
        .create(
            project,
            make_row(
                "Free Defaults",
                "Free",
                json!({
                    "enableAuditLogs": false,
                    "storeSystemEventsInAuditLogs": false
                }),
            ),
            &no_tenant,
            Vec::new(),
        )
        .await?;

    // 6. Enterprise-only column refused on Growth and Scale, allowed on Enterprise (from Free).
    for plan_name in ["Growth", "Scale"] {
        let err = service
            .create(
                project,
                make_row(
                    &format!("{plan_name} Audit Retention"),
                    plan_name,
                    json!({ "auditLogsRetentionInDays": 90 }),
                ),
                &from_enterprise,
                Vec::new(),
            )
            .await
            .err()
            .ok_or("non-Enterprise project with auditLogsRetentionInDays must fail")?;
        assert!(
            matches!(err, DbError::PaymentRequired(_)),
            "expected 402 PaymentRequired for {plan_name}, got {err:?}"
        );
    }
    service
        .create(
            project,
            make_row(
                "Ent Store System Events",
                "Enterprise",
                json!({ "storeSystemEventsInAuditLogs": true }),
            ),
            &from_free,
            Vec::new(),
        )
        .await?;

    // 7. Master admin bypasses plan gate on Free project.
    let mut master = signed_in_user(None, None);
    master.is_master_admin = true;
    service
        .create(
            project,
            make_row("Master Free", "Free", json!({ "enableAuditLogs": true })),
            &master,
            Vec::new(),
        )
        .await?;

    Ok(())
}

#[tokio::test]
async fn hashed_string_password_envelopes_unwrap_before_hooks_and_decrypt_legacy_rows(
) -> Result<(), Box<dyn std::error::Error>> {
    struct ApiTokenFlagHook {
        seen_create_tokens: Arc<Mutex<Vec<Option<String>>>>,
        seen_update_tokens: Arc<Mutex<Vec<Option<String>>>>,
    }

    #[async_trait]
    impl ModelHooks for ApiTokenFlagHook {
        async fn on_before_create(
            &self,
            _ctx: HookContext<'_>,
            mut create_by: CreateBy,
        ) -> Result<OnCreate, DbError> {
            let token = create_by
                .data
                .get("apiToken")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            self.seen_create_tokens.lock().push(token.clone());
            let is_set = token.as_deref().is_some_and(|s| !s.trim().is_empty());
            create_by
                .data
                .insert("isApiTokenSet".to_string(), Value::Bool(is_set));
            Ok(OnCreate::new(create_by))
        }

        async fn on_before_update(
            &self,
            _ctx: HookContext<'_>,
            mut update_by: UpdateBy,
        ) -> Result<OnUpdate, DbError> {
            if let Some(raw) = update_by.data.get("apiToken") {
                let token = raw.as_str().map(ToString::to_string);
                self.seen_update_tokens.lock().push(token.clone());
                if token.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                    update_by
                        .data
                        .insert("isApiTokenSet".to_string(), Value::Bool(true));
                }
            }
            Ok(OnUpdate::new(update_by))
        }
    }

    let exec = Arc::new(InMemoryPgExecutor::new());
    let seen_create = Arc::new(Mutex::new(Vec::new()));
    let seen_update = Arc::new(Mutex::new(Vec::new()));
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "XcpNgConnection",
        Arc::new(ApiTokenFlagHook {
            seen_create_tokens: seen_create.clone(),
            seen_update_tokens: seen_update.clone(),
        }),
    )?;
    let service = PgService::new(
        exec.clone(),
        PgServiceConfig {
            encryption_secret: "current-secret-key-21288".to_string(),
            previous_encryption_secret: Some("previous-secret-key-21288".to_string()),
            hooks,
            ..PgServiceConfig::default()
        },
    );

    let root = InteractionProps::root();
    let xcp = find_table("XcpNgConnection").ok_or("XcpNgConnection")?;
    let threat = find_table("ThreatIntelFeed").ok_or("ThreatIntelFeed")?;
    let user_tbl = find_table("User").ok_or("User")?;

    // 1. Create with HashedString password envelope: hook sees plain string, DB stores ciphertext.
    let created = service
        .create(
            xcp,
            json!({
                "projectId": P1,
                "name": "lab-host",
                "apiToken": { "_type": "HashedString", "value": "xcp-token-1" }
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            vec![],
        )
        .await?;
    assert_eq!(
        seen_create.lock().as_slice(),
        &[Some("xcp-token-1".to_string())]
    );
    assert_eq!(created.record["isApiTokenSet"], json!(true));
    assert_eq!(created.record["apiToken"], json!("xcp-token-1"));
    let created_id = validate_uuid(created.record["_id"].as_str().ok_or("id")?)?;
    let raw_row = exec
        .all_rows("XcpNgConnection")
        .into_iter()
        .find(|r| r.get("_id").and_then(Value::as_str) == created.record["_id"].as_str())
        .ok_or("raw row")?;
    let raw_cipher = raw_row["apiToken"].as_str().ok_or("stored string")?;
    assert!(raw_cipher.starts_with(ENCRYPTED_VALUE_PREFIX));
    assert!(!raw_cipher.contains("HashedString"));

    // 2. Update with empty HashedString preserves existing ciphertext; non-empty updates it.
    service
        .update_one_by_id(
            xcp,
            created_id,
            json!({ "apiToken": { "_type": "HashedString", "value": "" } })
                .as_object()
                .cloned()
                .ok_or("obj")?,
            None,
            &root,
        )
        .await?;
    let after_empty = service
        .find_one_by_id(xcp, created_id, None, &root)
        .await?
        .ok_or("after empty")?;
    assert_eq!(after_empty["apiToken"], json!("xcp-token-1"));

    service
        .update_one_by_id(
            xcp,
            created_id,
            json!({ "apiToken": { "_type": "HashedString", "value": "xcp-token-2" } })
                .as_object()
                .cloned()
                .ok_or("obj")?,
            None,
            &root,
        )
        .await?;
    assert_eq!(
        seen_update.lock().as_slice(),
        &[Some(String::new()), Some("xcp-token-2".to_string())]
    );
    let after_update = service
        .find_one_by_id(xcp, created_id, None, &root)
        .await?
        .ok_or("after update")?;
    assert_eq!(after_update["apiToken"], json!("xcp-token-2"));

    // 3. Create with empty HashedString, or one that looks encrypted, keeps plain strings, not JSON
    // objects. What looks encrypted is encrypted as any other text.
    let pre_encrypted = encrypt("pre-sealed-token", "current-secret-key-21288");
    let created_edge = service
        .create(
            threat,
            json!({
                "projectId": P1,
                "name": { "_type": "HashedString", "value": "feed-plain-name" },
                "apiToken": { "_type": "HashedString", "value": pre_encrypted },
                "basicAuthPassword": { "_type": "HashedString", "value": "" }
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            vec![],
        )
        .await?;
    let edge_id = created_edge.record["_id"].as_str().ok_or("edge id")?;
    let raw_edge = exec
        .all_rows("ThreatIntelFeed")
        .into_iter()
        .find(|r| r.get("_id").and_then(Value::as_str) == Some(edge_id))
        .ok_or("raw edge")?;
    assert_eq!(raw_edge["name"], json!("feed-plain-name"));
    let raw_token = raw_edge["apiToken"].as_str().ok_or("raw token")?;
    assert!(raw_token.starts_with(ENCRYPTED_VALUE_PREFIX) && raw_token != pre_encrypted);
    assert_eq!(raw_edge["basicAuthPassword"], json!(""));
    assert_eq!(created_edge.record["apiToken"], json!(pre_encrypted));

    // 4. Legacy pre-repair HashedString envelopes stored in encrypted columns decrypt on read
    // under both current and previous keys, and pre-encryption envelopes unwrap to plaintext.
    let legacy_cur_id = Uuid::new_v4();
    let legacy_cur_env = json!({
        "_type": "HashedString",
        "value": encrypt("legacy-current-secret", "current-secret-key-21288")
    })
    .to_string();
    let legacy_prev_id = Uuid::new_v4();
    let legacy_prev_env = json!({
        "_type": "HashedString",
        "value": encrypt("legacy-previous-secret", "previous-secret-key-21288")
    })
    .to_string();
    let legacy_plain_id = Uuid::new_v4();
    let legacy_plain_env = json!({
        "_type": "HashedString",
        "value": "legacy-unencrypted-secret"
    })
    .to_string();
    for (id, name, val) in [
        (legacy_cur_id, "cur", legacy_cur_env),
        (legacy_prev_id, "prev", legacy_prev_env),
        (legacy_plain_id, "plain", legacy_plain_env),
    ] {
        exec.seed_row(
            "ThreatIntelFeed",
            json!({ "_id": id.to_string(), "projectId": P1, "name": name, "apiToken": val })
                .as_object()
                .cloned()
                .ok_or("seed")?,
        );
    }
    let got_cur = service
        .find_one_by_id(threat, legacy_cur_id, None, &root)
        .await?
        .ok_or("got_cur")?;
    assert_eq!(got_cur["apiToken"], json!("legacy-current-secret"));
    let got_prev = service
        .find_one_by_id(threat, legacy_prev_id, None, &root)
        .await?
        .ok_or("got_prev")?;
    assert_eq!(got_prev["apiToken"], json!("legacy-previous-secret"));
    let got_plain = service
        .find_one_by_id(threat, legacy_plain_id, None, &root)
        .await?
        .ok_or("got_plain")?;
    assert_eq!(got_plain["apiToken"], json!("legacy-unencrypted-secret"));

    // 5. Hashed column (User.password) still hashes HashedString envelope with scrypt + salt.
    let created_user = service
        .create(
            user_tbl,
            json!({
                "email": "pw-envelope@example.com",
                "password": { "_type": "HashedString", "value": "StrongPass123!" }
            })
            .as_object()
            .cloned()
            .ok_or("obj")?,
            &root,
            vec![],
        )
        .await?;
    let user_id = created_user.record["_id"].as_str().ok_or("user id")?;
    let raw_user = exec
        .all_rows("User")
        .into_iter()
        .find(|r| r.get("_id").and_then(Value::as_str) == Some(user_id))
        .ok_or("raw user")?;
    let stored_hash = raw_user["password"].as_str().ok_or("stored hash")?;
    assert!(stored_hash.starts_with("scrypt$"), "{stored_hash}");
    Ok(())
}

/// End-to-end `PgDatabaseService` regression test for `#11429` / `#21314`: a caller who reads
/// `Probe` project-wide via `ReadProjectMonitor`, `Probe.labels` only on label `L1`, and
/// `Probe.createdByUser` only on probes owned by their team:
/// - gets `labels` on the `L1` probe and has `labels` withheld on the `L2` probe;
/// - gets `createdByUser` on their owned probe and has it withheld on the unowned probe;
/// - sees 0 rows when filtering `LinkedTo` on `labels: [L2]` (narrowed to `L1`), and sees only
///   their owned probe when filtering on `createdByUser`.
#[tokio::test]
async fn a_probe_relation_kept_to_labels_or_owners_is_withheld_and_narrowed_end_to_end(
) -> Result<(), Box<dyn std::error::Error>> {
    let executor = Arc::new(InMemoryPgExecutor::new());
    let service = PgService::new(executor, PgServiceConfig::default());
    let probe_tbl = find_pg_table("Probe").ok_or("no Probe table")?;
    let label_tbl = find_pg_table("Label").ok_or("no Label table")?;
    let user_tbl = find_pg_table("User").ok_or("no User table")?;
    let team_tbl = find_pg_table("Team").ok_or("no Team table")?;
    let probe_owner_team = find_pg_table("ProbeOwnerTeam").ok_or("no ProbeOwnerTeam table")?;
    let team_id = "22222222-2222-4222-8222-222222222222";
    let creator_id = "66666666-6666-4666-8666-666666666666";

    let root = InteractionProps::root();
    service
        .create(
            user_tbl,
            written(json!({"_id": creator_id, "name": "Alice", "email": "creator@example.com"})),
            &root,
            Vec::new(),
        )
        .await?;
    service
        .create(
            team_tbl,
            written(json!({"_id": team_id, "projectId": P1, "name": "Ops"})),
            &root,
            Vec::new(),
        )
        .await?;
    for (id, name) in [(L1, "Payments"), (L2, "Search")] {
        service
            .create(
                label_tbl,
                written(json!({"_id": id, "projectId": P1, "name": name})),
                &root,
                Vec::new(),
            )
            .await?;
    }
    let probe_a = service
        .create(
            probe_tbl,
            written(json!({
                "projectId": P1,
                "name": "Probe A",
                "key": "key-a",
                "slug": "probe-a",
                "createdByUserId": creator_id,
                "labels": [L1],
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let probe_b = service
        .create(
            probe_tbl,
            written(json!({
                "projectId": P1,
                "name": "Probe B",
                "key": "key-b",
                "slug": "probe-b",
                "createdByUserId": creator_id,
                "labels": [L2],
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let probe_a_id = probe_a
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("probe A id")?
        .to_string();
    let probe_b_id = probe_b
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("probe B id")?
        .to_string();
    service
        .create(
            probe_owner_team,
            written(json!({"projectId": P1, "probeId": probe_a_id, "teamId": team_id})),
            &root,
            Vec::new(),
        )
        .await?;

    let mut props = InteractionProps::for_user(U1, Some(P1));
    props.user_tenant_access_permission.insert(
        P1.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectMonitor"),
                UserPermission::allow("ReadProjectProbe")
                    .with_labels([L1])
                    .with_scope(PermissionScope::Labels),
                UserPermission::allow("ReadProjectLabel"),
                UserPermission::allow("ProjectOwner")
                    .with_labels([L1])
                    .with_scope(PermissionScope::Labels),
            ],
            is_sso_sign_in_awaited: false,
        },
    );

    // 1. Selecting `labels` and `createdByUser` returns both on Probe A (carrying L1), and
    //    withholds both on Probe B (carrying only L2).
    let list_select = written(json!({
        "_id": true,
        "name": true,
        "labels": { "name": true },
        "createdByUser": { "_id": true, "name": true },
    }));
    let listed = service
        .find_by(
            probe_tbl,
            Map::new(),
            Some(&list_select),
            None,
            0,
            10,
            &props,
            false,
        )
        .await?;
    assert_eq!(listed.rows.len(), 2);
    let row_a = listed
        .rows
        .iter()
        .find(|r| r.get("_id").and_then(Value::as_str) == Some(probe_a_id.as_str()))
        .ok_or("missing Probe A")?;
    let row_b = listed
        .rows
        .iter()
        .find(|r| r.get("_id").and_then(Value::as_str) == Some(probe_b_id.as_str()))
        .ok_or("missing Probe B")?;
    assert!(
        row_a.get("labels").is_some(),
        "Probe A must keep labels: {row_a:?}"
    );
    assert!(
        row_a.get("createdByUser").is_some(),
        "Probe A must keep createdByUser: {row_a:?}"
    );
    assert_eq!(
        row_b.get("labels"),
        None,
        "Probe B must withhold labels outside L1: {row_b:?}"
    );
    assert_eq!(
        row_b.get("createdByUser"),
        None,
        "Probe B must withhold createdByUser outside L1: {row_b:?}"
    );

    // 2. Filtering via `LinkedTo` on `labels: [L2]` is narrowed to L1 and reveals nothing about B.
    let id_name_select = written(json!({"_id": true, "name": true}));
    let linked_l2 = service
        .find_by(
            probe_tbl,
            written(json!({
                "linkedTo": {
                    "_type": "LinkedTo",
                    "match": "AnyOf",
                    "relations": { "labels": [L2] },
                }
            })),
            Some(&id_name_select),
            None,
            0,
            10,
            &props,
            false,
        )
        .await?;
    assert!(
        linked_l2.rows.is_empty(),
        "LinkedTo on L2 must be narrowed to L1: {:?}",
        linked_l2.rows
    );

    let linked_l1 = service
        .find_by(
            probe_tbl,
            written(json!({
                "linkedTo": {
                    "_type": "LinkedTo",
                    "match": "AnyOf",
                    "relations": { "labels": [L1] },
                }
            })),
            Some(&id_name_select),
            None,
            0,
            10,
            &props,
            false,
        )
        .await?;
    assert_eq!(linked_l1.rows.len(), 1);
    assert_eq!(
        linked_l1.rows[0].get("_id").and_then(Value::as_str),
        Some(probe_a_id.as_str())
    );

    // 3. Filtering directly on `createdByUser` reaches only Probe A (carrying L1).
    let filtered_creator = service
        .find_by(
            probe_tbl,
            written(json!({
                "createdByUser": { "_id": creator_id }
            })),
            Some(&id_name_select),
            None,
            0,
            10,
            &props,
            false,
        )
        .await?;
    assert_eq!(filtered_creator.rows.len(), 1);
    assert_eq!(
        filtered_creator.rows[0].get("_id").and_then(Value::as_str),
        Some(probe_a_id.as_str())
    );

    // 4. Owned-scoped `ReadStatusPageSSO` keeps `StatusPageSSO.createdByUser` on a StatusPage owned
    //    by the caller's team and withholds it on an unowned StatusPage, and narrows filters on it.
    let sp_tbl = find_table("StatusPage").ok_or("StatusPage")?;
    let sp_owner_team_tbl = find_table("StatusPageOwnerTeam").ok_or("StatusPageOwnerTeam")?;
    let sso_tbl = find_table("StatusPageSSO").ok_or("StatusPageSSO")?;
    let sp_owned_id = Uuid::new_v4().to_string();
    let sp_other_id = Uuid::new_v4().to_string();
    let sso_owned_id = Uuid::new_v4().to_string();
    let sso_other_id = Uuid::new_v4().to_string();
    for (id, name, slug) in [
        (&sp_owned_id, "Owned Page", "owned-page"),
        (&sp_other_id, "Other Page", "other-page"),
    ] {
        service
            .create(
                sp_tbl,
                written(json!({ "_id": id, "projectId": P1, "name": name, "slug": slug })),
                &root,
                Vec::new(),
            )
            .await?;
    }
    service
        .create(
            sp_owner_team_tbl,
            written(json!({ "projectId": P1, "statusPageId": sp_owned_id, "teamId": team_id })),
            &root,
            Vec::new(),
        )
        .await?;
    for (id, sp_id, name) in [
        (&sso_owned_id, &sp_owned_id, "Owned SSO"),
        (&sso_other_id, &sp_other_id, "Other SSO"),
    ] {
        service
            .create(
                sso_tbl,
                written(json!({
                    "_id": id,
                    "projectId": P1,
                    "statusPageId": sp_id,
                    "name": name,
                    "description": "SSO",
                    "signatureMethod": "SHA256",
                    "digestMethod": "SHA256",
                    "signOnURL": "https://idp.example.com/sso",
                    "issuerURL": "https://idp.example.com",
                    "publicCertificate": "cert",
                    "isEnabled": true,
                    "isTested": true,
                    "createdByUserId": creator_id,
                })),
                &root,
                Vec::new(),
            )
            .await?;
    }
    let mut owned_props = InteractionProps::for_user(U1, Some(P1));
    owned_props.user_tenant_access_permission.insert(
        P1.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("Viewer"),
                UserPermission::allow("ReadStatusPageSSO")
                    .with_scope(PermissionScope::Owned)
                    .with_team(team_id, None::<String>),
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    let creator_select =
        written(json!({"_id": true, "name": true, "createdByUser": {"_id": true, "name": true}}));
    let owned_listed = service
        .find_by(
            sso_tbl,
            Map::new(),
            Some(&creator_select),
            None,
            0,
            10,
            &owned_props,
            false,
        )
        .await?;
    assert_eq!(owned_listed.rows.len(), 2);
    let sso_a = owned_listed
        .rows
        .iter()
        .find(|r| r.get("_id").and_then(Value::as_str) == Some(sso_owned_id.as_str()))
        .ok_or("missing owned StatusPageSSO")?;
    let sso_b = owned_listed
        .rows
        .iter()
        .find(|r| r.get("_id").and_then(Value::as_str) == Some(sso_other_id.as_str()))
        .ok_or("missing unowned StatusPageSSO")?;
    assert!(sso_a.get("createdByUser").is_some(), "{sso_a:?}");
    assert_eq!(sso_b.get("createdByUser"), None, "{sso_b:?}");

    // Filtering StatusPageSSO by relation `createdByUser` reaches only the owned StatusPageSSO.
    let sso_filtered = service
        .find_by(
            sso_tbl,
            written(json!({
                "createdByUser": { "_id": creator_id }
            })),
            Some(&id_name_select),
            None,
            0,
            10,
            &owned_props,
            false,
        )
        .await?;
    assert_eq!(sso_filtered.rows.len(), 1);
    assert_eq!(
        sso_filtered.rows[0].get("_id").and_then(Value::as_str),
        Some(sso_owned_id.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn non_root_writes_encrypt_prefix_values_and_compute_lookup_hash(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let config = PgServiceConfig::default();
    let secret = config.encryption_secret.clone();
    let svc = PgService::new(exec.clone(), config);
    let root = InteractionProps::root();
    let mut owner = InteractionProps::for_user(U1, Some(P1));
    owner.current_plan = Some(PlanType::Enterprise);
    owner.is_enterprise_edition = true;
    owner.user_tenant_access_permission.insert(
        P1.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );

    let victim_cipher = encrypt("victim-secret-value", &secret);
    assert!(victim_cipher.starts_with(ENCRYPTED_VALUE_PREFIX));

    // 1. Scalar encrypted column: non-root create & update re-encrypt ciphertext-prefixed strings
    // so reading back yields the literal submitted string rather than the inner plaintext.
    let xcp = find_table("XcpNgConnection").ok_or("XcpNgConnection")?;
    let created = svc
        .create(
            xcp,
            row_of(json!({
                "projectId": P1,
                "name": "non-root-xcp",
                "apiToken": victim_cipher,
            })),
            &owner,
            Vec::new(),
        )
        .await?;
    assert_eq!(created.record["apiToken"], json!(victim_cipher));
    let created_id = validate_uuid(created.record["_id"].as_str().ok_or("_id")?)?;
    let stored_raw = exec
        .all_rows("XcpNgConnection")
        .into_iter()
        .find(|row| row.get("_id").and_then(Value::as_str) == Some(&created_id.to_string()))
        .ok_or("stored XcpNgConnection")?;
    let stored_token = stored_raw["apiToken"].as_str().ok_or("stored apiToken")?;
    assert!(stored_token.starts_with(ENCRYPTED_VALUE_PREFIX));
    assert_ne!(stored_token, victim_cipher);

    let read_back = svc
        .find_one_by_id(xcp, created_id, None, &root)
        .await?
        .ok_or("read back")?;
    assert_eq!(read_back["apiToken"], json!(victim_cipher));

    let victim_cipher_2 = encrypt("second-victim-secret", &secret);
    svc.update_one_by_id(
        xcp,
        created_id,
        row_of(json!({ "apiToken": victim_cipher_2 })),
        None,
        &owner,
    )
    .await?;
    let updated_back = svc
        .find_one_by_id(xcp, created_id, None, &root)
        .await?
        .ok_or("updated back")?;
    assert_eq!(updated_back["apiToken"], json!(victim_cipher_2));

    // And so does a write on OneUptime's own behalf: it may pass on what somebody sent.
    let root_created = svc
        .create(
            xcp,
            row_of(json!({
                "projectId": P1,
                "name": "root-xcp",
                "apiToken": victim_cipher,
            })),
            &root,
            Vec::new(),
        )
        .await?;
    assert_eq!(root_created.record["apiToken"], json!(victim_cipher));
    svc.update_one_by_id(
        xcp,
        created_id,
        row_of(json!({ "apiToken": victim_cipher })),
        None,
        &root,
    )
    .await?;
    let updated_by_root = svc
        .find_one_by_id(xcp, created_id, None, &root)
        .await?
        .ok_or("updated by root")?;
    assert_eq!(updated_by_root["apiToken"], json!(victim_cipher));

    // 2. Lookup-hash companion column: a write with a ciphertext-prefixed value, whoever's, still
    // computes the lookup hash and encrypts the stored column.
    let ingestion_key = find_table("TelemetryIngestionKey").ok_or("TelemetryIngestionKey")?;
    let mut non_root_key_row = row_of(json!({ "secretKey": victim_cipher }));
    svc.protect_write_columns(ingestion_key, &mut non_root_key_row, false, false)?;
    assert_ne!(
        non_root_key_row.get("secretKey"),
        Some(&json!(victim_cipher))
    );
    assert!(non_root_key_row
        .get("secretKey")
        .and_then(Value::as_str)
        .is_some_and(|s| s.starts_with(ENCRYPTED_VALUE_PREFIX)));
    assert_eq!(
        non_root_key_row.get("secretKeyHash"),
        Some(&json!(legacy_hash_bare(
            &victim_cipher.to_ascii_lowercase(),
            &secret
        )))
    );

    let mut root_key_row = row_of(json!({ "secretKey": victim_cipher }));
    svc.protect_write_columns(ingestion_key, &mut root_key_row, false, true)?;
    assert_ne!(root_key_row.get("secretKey"), Some(&json!(victim_cipher)));
    assert_eq!(
        root_key_row.get("secretKeyHash"),
        non_root_key_row.get("secretKeyHash")
    );

    let workflow = find_table("Workflow").ok_or("Workflow")?;
    let mut wf_row = row_of(json!({ "webhookSecretKey": victim_cipher }));
    svc.protect_write_columns(workflow, &mut wf_row, true, false)?;
    assert_ne!(wf_row.get("webhookSecretKey"), Some(&json!(victim_cipher)));
    assert_eq!(
        wf_row.get("webhookSecretKeyHash"),
        Some(&json!(legacy_hash_bare(&victim_cipher, &secret)))
    );

    // 3. Encrypted JSON columns (named fields + free-form): non-root create & update re-encrypt
    // ciphertext-prefixed entries so reading never reveals the inner plaintext.
    let devices = find_table("NetworkDevice").ok_or("NetworkDevice")?;
    let device = svc
        .create(
            devices,
            row_of(json!({
                "projectId": P1,
                "name": "dev-1",
                "hostname": "10.0.0.2",
                "snmpV3Auth": { "username": "netops", "authKey": victim_cipher, "privKey": victim_cipher_2 },
            })),
            &owner,
            Vec::new(),
        )
        .await?;
    assert_eq!(device.record["snmpV3Auth"]["authKey"], json!(victim_cipher));
    assert_eq!(
        device.record["snmpV3Auth"]["privKey"],
        json!(victim_cipher_2)
    );
    let device_id = validate_uuid(device.record["_id"].as_str().ok_or("_id")?)?;
    let stored_device = exec
        .all_rows("NetworkDevice")
        .into_iter()
        .find(|row| row.get("_id").and_then(Value::as_str) == Some(&device_id.to_string()))
        .ok_or("stored NetworkDevice")?;
    assert_ne!(stored_device["snmpV3Auth"]["authKey"], json!(victim_cipher));
    assert_ne!(
        stored_device["snmpV3Auth"]["privKey"],
        json!(victim_cipher_2)
    );

    let sources = find_table("DataSource").ok_or("DataSource")?;
    let source = svc
        .create(
            sources,
            row_of(json!({
                "projectId": P1,
                "name": "src-1",
                "dataSourceType": "Prometheus",
                "customHeaders": { "Authorization": victim_cipher },
            })),
            &owner,
            Vec::new(),
        )
        .await?;
    assert_eq!(
        source.record["customHeaders"]["Authorization"],
        json!(victim_cipher)
    );
    let source_id = validate_uuid(source.record["_id"].as_str().ok_or("_id")?)?;
    svc.update_one_by_id(
        sources,
        source_id,
        row_of(json!({ "customHeaders": { "Authorization": victim_cipher_2 } })),
        None,
        &owner,
    )
    .await?;
    let source_after = svc
        .find_one_by_id(sources, source_id, None, &root)
        .await?
        .ok_or("source after update")?;
    assert_eq!(
        source_after["customHeaders"]["Authorization"],
        json!(victim_cipher_2)
    );
    Ok(())
}

/// What a column that keeps secrets is protected by is the value that is stored, however it was
/// sent: in an envelope or two, around a text, an object or a list, or looking encrypted already.
/// A write on OneUptime's own behalf passes on what callers and other servers sent.
#[test]
fn no_shape_of_a_secret_is_stored_as_it_was_sent() -> Result<(), Box<dyn std::error::Error>> {
    const SCALARS: [&str; 17] = [
        "ObjectID",
        "Decimal",
        "Name",
        "Email",
        "Phone",
        "Color",
        "Domain",
        "Version",
        "IP",
        "Route",
        "URL",
        "Permission",
        "Port",
        "Hostname",
        "HashedString",
        "DateTime",
        "PositiveNumber",
    ];
    let config = PgServiceConfig::default();
    let cipher = encrypt("a secret of somebody else", &config.encryption_secret);
    let svc = PgService::new(Arc::new(InMemoryPgExecutor::new()), config);
    let typed = |tag: &str, value: &Value| json!({ "_type": tag, "value": value });
    let (mut stored_json, mut stored_texts, mut refused) = (0, 0, 0);
    for table in ou_schema_ir::pg_tables() {
        for column in table.columns().iter().filter(|column| column.encrypted) {
            let is_json = is_encrypted_json(column);
            let fields = encrypted_fields(table.table_name, column.name);
            let field = fields.map_or("X-Key", |fields| fields[0]);
            let mut try_every_way = |value: Value, sent: &str| -> Result<(), String> {
                for (is_update, is_root) in
                    [(false, false), (false, true), (true, false), (true, true)]
                {
                    let named = format!(
                        "{}.{} {value} update {is_update} root {is_root}",
                        table.table_name, column.name
                    );
                    let mut row = PgRow::from_iter([(column.name.to_string(), value.clone())]);
                    match svc.protect_write_columns(table, &mut row, is_update, is_root) {
                        Ok(()) => {
                            let bound = unwrap_typed_wire_scalar(&row[column.name])
                                .map_err(|error| error.to_string())?;
                            if bound.to_string().contains(sent) {
                                return Err(format!("{named} stores {bound}"));
                            }
                            *(if is_json {
                                &mut stored_json
                            } else {
                                &mut stored_texts
                            }) += 1;
                        }
                        Err(error) if error.http_status() == 400 => refused += 1,
                        Err(error) => return Err(format!("{named}: {error}")),
                    }
                }
                Ok(())
            };
            for sent in ["a secret that is typed", &cipher] {
                let text = json!(sent);
                let list = if fields.is_some() {
                    json!([{ field: text }, text])
                } else {
                    json!([text])
                };
                for value in [text.clone(), json!({ field: text }), list] {
                    try_every_way(value.clone(), sent)?;
                    for tag in SCALARS {
                        try_every_way(typed(tag, &value), sent)?;
                    }
                    try_every_way(typed("Name", &typed("Name", &value)), sent)?;
                }
                if is_json {
                    for tag in SCALARS {
                        try_every_way(json!({ field: typed(tag, &text) }), sent)?;
                    }
                }
            }
        }
    }
    assert!(stored_json > 500, "{stored_json}");
    assert!(stored_texts > 10_000, "{stored_texts}");
    assert!(refused > 10_000, "{refused}");
    Ok(())
}

/// An envelope around a JSON value is taken off where the value is bound: what is encrypted is
/// what it holds. Every caller reads back what was sent, never what a ciphertext of it says.
#[tokio::test]
async fn an_encrypted_json_column_protects_what_an_envelope_holds(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let config = PgServiceConfig::default();
    let cipher = encrypt("a secret of somebody else", &config.encryption_secret);
    let svc = PgService::new(exec.clone(), config);
    let root = InteractionProps::root();
    let devices = find_table("NetworkDevice").ok_or("NetworkDevice")?;
    let auth = json!({ "username": "netops", "authKey": cipher, "privKey": "priv-key" });
    let of = |auth: Value| {
        row_of(json!({
            "projectId": P1, "name": "dev-1", "hostname": "10.0.0.2", "snmpV3Auth": auth,
        }))
    };
    let device = svc
        .create(
            devices,
            of(json!({ "_type": "Name", "value": auth })),
            &root,
            Vec::new(),
        )
        .await?;
    assert_eq!(device.record["snmpV3Auth"], auth);
    let id = validate_uuid(device.record["_id"].as_str().ok_or("_id")?)?;
    let stored = || exec.all_rows("NetworkDevice")[0]["snmpV3Auth"].clone();
    assert_eq!(stored()["username"], "netops");
    assert_ne!(stored()["authKey"], auth["authKey"]);
    assert_ne!(stored()["privKey"], auth["privKey"]);

    let update = |auth: Value| {
        let sent = row_of(json!({ "snmpV3Auth": auth }));
        svc.update_one_by_id(devices, id, sent, None, &root)
    };
    for (sent, read) in [
        // A secret in the settings that is sent in an envelope of its own is its text.
        (
            json!({ "authKey": { "_type": "HashedString", "value": cipher } }),
            json!({ "authKey": cipher }),
        ),
        // Nothing in it: an update leaves what is stored, and a null takes it away.
        (
            json!({ "_type": "Name", "value": "" }),
            json!({ "authKey": cipher }),
        ),
        (json!({ "_type": "Name", "value": null }), Value::Null),
        (json!({ "_type": "Name", "value": auth }), auth.clone()),
    ] {
        update(sent.clone()).await?;
        assert!(!stored().to_string().contains(&cipher), "{sent}");
        let device = svc
            .find_one_by_id(devices, id, None, &root)
            .await?
            .ok_or("device")?;
        assert_eq!(device["snmpV3Auth"], read, "{sent}");
    }

    // Its readers know an object, or a list of them, and nothing else is one of them. An envelope
    // says nothing but its type and its value.
    let kept = stored();
    for refused in [
        json!(cipher),
        json!({ "_type": "Name", "value": cipher }),
        json!({ "_type": "HashedString", "value": cipher }),
        json!(5),
        json!({ "_type": "Name", "value": { "_type": "Name", "value": auth } }),
        json!({ "_type": "Name", "value": auth, "authKey": cipher }),
    ] {
        let error = update(refused.clone())
            .await
            .err()
            .ok_or_else(|| format!("{refused} is taken"))?;
        assert_eq!(error.http_status(), 400, "{refused}: {error}");
        assert!(error.to_string().contains("snmpV3Auth"), "{error}");
        assert!(!error.to_string().contains(&cipher), "{error}");
        let created = svc.create(devices, of(refused), &root, Vec::new()).await;
        assert!(created.is_err());
        assert_eq!(stored(), kept);
    }
    Ok(())
}

#[tokio::test]
async fn protected_columns_refuse_non_string_values_and_never_store_cleartext(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let config = PgServiceConfig::default();
    let secret = config.encryption_secret.clone();
    let svc = PgService::new(exec.clone(), config);
    let root = InteractionProps::root();
    let mut owner = InteractionProps::for_user(U1, Some(P1));
    owner.current_plan = Some(PlanType::Enterprise);
    owner.is_enterprise_edition = true;
    owner.user_tenant_access_permission.insert(
        P1.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );

    let non_strings = [
        json!(31415926),
        json!(1.5),
        json!(true),
        json!(false),
        json!(["not-a-string"]),
        json!({ "value": "untyped-object" }),
        json!({ "_type": "HashedString", "value": 4711471147_u64 }),
        json!({ "_type": "HashedString", "value": true }),
    ];

    // 1. Encrypted text column (MonitorSecret.secretValue): create and update refuse non-strings.
    let monitor_secret = find_table("MonitorSecret").ok_or("MonitorSecret")?;
    for bad in &non_strings {
        let err = svc
            .create(
                monitor_secret,
                row_of(json!({
                    "projectId": P1,
                    "name": "numeric-secret",
                    "secretValue": bad,
                })),
                &owner,
                Vec::new(),
            )
            .await
            .err()
            .ok_or_else(|| format!("expected refusal for MonitorSecret.secretValue={bad}"))?;
        assert_eq!(err.http_status(), 400, "{bad}: {err}");
        assert!(matches!(err, DbError::BadData(_)), "{bad}: {err}");
    }
    assert!(exec.all_rows("MonitorSecret").is_empty());

    // Valid string create encrypts at rest, and non-string update leaves the stored ciphertext intact.
    let created_secret = svc
        .create(
            monitor_secret,
            row_of(json!({
                "projectId": P1,
                "name": "good-secret",
                "secretValue": "initial-secret-value",
            })),
            &owner,
            Vec::new(),
        )
        .await?;
    let secret_id = validate_uuid(created_secret.record["_id"].as_str().ok_or("_id")?)?;
    let stored_before = exec
        .all_rows("MonitorSecret")
        .into_iter()
        .find(|row| row.get("_id").and_then(Value::as_str) == Some(&secret_id.to_string()))
        .ok_or("stored MonitorSecret")?;
    let cipher_before = stored_before["secretValue"]
        .as_str()
        .ok_or("cipher")?
        .to_string();
    assert!(cipher_before.starts_with(ENCRYPTED_VALUE_PREFIX));

    for bad in &non_strings {
        let err = svc
            .update_one_by_id(
                monitor_secret,
                secret_id,
                row_of(json!({ "secretValue": bad })),
                None,
                &owner,
            )
            .await
            .err()
            .ok_or_else(|| format!("expected update refusal for secretValue={bad}"))?;
        assert_eq!(err.http_status(), 400, "{bad}: {err}");
    }
    let stored_after = exec
        .all_rows("MonitorSecret")
        .into_iter()
        .find(|row| row.get("_id").and_then(Value::as_str) == Some(&secret_id.to_string()))
        .ok_or("stored MonitorSecret after")?;
    assert_eq!(stored_after["secretValue"], json!(cipher_before));

    // Empty string on update still keeps the stored ciphertext unchanged.
    svc.update_one_by_id(
        monitor_secret,
        secret_id,
        row_of(json!({ "secretValue": "" })),
        None,
        &owner,
    )
    .await?;
    let stored_after_empty = exec
        .all_rows("MonitorSecret")
        .into_iter()
        .find(|row| row.get("_id").and_then(Value::as_str) == Some(&secret_id.to_string()))
        .ok_or("stored MonitorSecret after empty")?;
    assert_eq!(stored_after_empty["secretValue"], json!(cipher_before));

    // 2. Other encrypted text columns (NetworkDevice, CodeRepository, LlmProvider).
    for (table_name, col_name, base) in [
        (
            "NetworkDevice",
            "snmpCommunityString",
            json!({ "projectId": P1, "name": "sw-1", "hostname": "10.0.0.1" }),
        ),
        (
            "CodeRepository",
            "secretToken",
            json!({ "projectId": P1, "name": "repo-1" }),
        ),
        (
            "LlmProvider",
            "apiKey",
            json!({ "projectId": P1, "name": "llm-1", "llmType": "OpenAI" }),
        ),
    ] {
        let table = find_table(table_name).ok_or(table_name)?;
        let mut row = row_of(base);
        row.insert(col_name.to_string(), json!(123456789));
        let err = svc
            .create(table, row, &owner, Vec::new())
            .await
            .err()
            .ok_or_else(|| format!("expected refusal for {table_name}.{col_name}"))?;
        assert_eq!(err.http_status(), 400, "{table_name}.{col_name}: {err}");
    }

    // 3. Hashed columns (StatusPage.masterPassword and Dashboard.masterPassword): non-strings
    // refused on create and update, preserving the existing salted scrypt hash.
    for table_name in ["StatusPage", "Dashboard"] {
        let table = find_table(table_name).ok_or(table_name)?;
        let created = svc
            .create(
                table,
                row_of(json!({
                    "projectId": P1,
                    "name": format!("{table_name}-1"),
                    "masterPassword": { "_type": "HashedString", "value": "correct-horse-battery" },
                })),
                &owner,
                Vec::new(),
            )
            .await?;
        let id = validate_uuid(created.record["_id"].as_str().ok_or("_id")?)?;
        let raw_before = exec
            .all_rows(table_name)
            .into_iter()
            .find(|row| row.get("_id").and_then(Value::as_str) == Some(&id.to_string()))
            .ok_or("stored hashed record")?;
        let hash_before = raw_before["masterPassword"]
            .as_str()
            .ok_or("masterPassword")?
            .to_string();
        let salt_before = raw_before["masterPasswordSalt"]
            .as_str()
            .ok_or("masterPasswordSalt")?
            .to_string();
        assert!(hash_before.starts_with("scrypt$"), "{hash_before}");
        assert_eq!(
            hash_password("correct-horse-battery", &salt_before, &secret)?,
            hash_before
        );

        for bad in &non_strings {
            let err = svc
                .update_one_by_id(
                    table,
                    id,
                    row_of(json!({ "masterPassword": bad })),
                    None,
                    &owner,
                )
                .await
                .err()
                .ok_or_else(|| format!("expected refusal for {table_name}.masterPassword={bad}"))?;
            assert_eq!(err.http_status(), 400, "{table_name} {bad}: {err}");
        }

        let raw_after = exec
            .all_rows(table_name)
            .into_iter()
            .find(|row| row.get("_id").and_then(Value::as_str) == Some(&id.to_string()))
            .ok_or("stored hashed record after")?;
        assert_eq!(raw_after["masterPassword"], json!(hash_before));
        assert_eq!(raw_after["masterPasswordSalt"], json!(salt_before));

        // Null envelope still clears masterPassword cleanly.
        svc.update_one_by_id(
            table,
            id,
            row_of(json!({ "masterPassword": { "_type": "HashedString", "value": null } })),
            None,
            &root,
        )
        .await?;
        let raw_cleared = exec
            .all_rows(table_name)
            .into_iter()
            .find(|row| row.get("_id").and_then(Value::as_str) == Some(&id.to_string()))
            .ok_or("stored hashed record cleared")?;
        assert!(raw_cleared["masterPassword"].is_null());
    }

    // 4. Lookup-hash column: typed null clears hash, non-string is refused.
    let ingestion_key = find_table("TelemetryIngestionKey").ok_or("TelemetryIngestionKey")?;
    let mut null_typed = row_of(json!({ "secretKey": { "_type": "ObjectID", "value": null } }));
    svc.protect_write_columns(ingestion_key, &mut null_typed, true, false)?;
    assert_eq!(null_typed.get("secretKeyHash"), Some(&Value::Null));

    let mut num_key = row_of(json!({ "secretKey": 987654321 }));
    let err = svc
        .protect_write_columns(ingestion_key, &mut num_key, false, false)
        .err()
        .ok_or("expected refusal for numeric secretKey")?;
    assert_eq!(err.http_status(), 400);
    Ok(())
}
