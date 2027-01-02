use crate::common;
use crate::common::parse_caller_headers;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use base64::Engine;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_analytics_api::scope::{
    authorize_and_scope_query, check_create_row_scope, extract_api_key_from_headers,
    extract_requested_ids, granting_table_permissions, owned_through_for_table,
    required_table_permissions, table_wildcard, CallerContext, OperationKind, ScopeError,
    SnappedWindowBucket, SnappedWindowCache, TelemetryReadScope, TelemetryServiceFilter,
    MIN_AGGREGATE_CACHE_TTL_SECS, NO_RESOURCE_ID, OWNED_THROUGH_REGISTRY,
};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::Statement;
use ou_schema_ir::{ch_tables, find_ch_table};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

fn make_headers(pairs: &[(&str, &str)]) -> Result<HeaderMap, Box<dyn std::error::Error>> {
    let mut map = HeaderMap::new();
    for &(k, v) in pairs {
        let name: axum::http::HeaderName = k.parse()?;
        map.insert(name, HeaderValue::from_str(v)?);
    }
    Ok(map)
}

/// A project API key as Node writes one: a UUID.
const KEY: &str = "5f1c9a7e-3b2d-4c8e-9a1f-0e2d3c4b5a69";

fn key_from_authorization(value: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
    Ok(extract_api_key_from_headers(&make_headers(&[(
        "authorization",
        value,
    )])?))
}

fn basic(engine: &impl Engine, user_and_password: &str) -> String {
    format!("Basic {}", engine.encode(user_and_password))
}

#[test]
fn an_authorization_header_yields_an_api_key_only_as_node_reads_one(
) -> Result<(), Box<dyn std::error::Error>> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    let key = Some(KEY.to_string());

    // A bearer token is a key when it is a UUID, the scheme in any case and
    // the words split by any run of whitespace.
    assert_eq!(key_from_authorization(&format!("Bearer {KEY}"))?, key);
    assert_eq!(key_from_authorization(&format!("BEARER {KEY}"))?, key);
    assert_eq!(key_from_authorization(&format!(" bearer\t {KEY} "))?, key);
    let upper = KEY.to_ascii_uppercase();
    assert_eq!(
        key_from_authorization(&format!("Bearer {upper}"))?,
        Some(upper)
    );
    // A signed-in session's token, or anything else that is no UUID, is no key.
    for value in [
        "Bearer tok-abc",
        "Bearer 5f1c9a7e-3b2d-4c8e-9a1f-0e2d3c4b5a6",
        "Bearer 5f1c9a7e-3b2d-4c8e-9a1f-0e2d3c4b5a6z",
        "Bearer 5f1c9a7e33b2d-4c8e-9a1f-0e2d3c4b5a69",
        "Bearer",
        "   ",
        "Token 5f1c9a7e-3b2d-4c8e-9a1f-0e2d3c4b5a69",
    ] {
        assert_eq!(key_from_authorization(value)?, None, "{value}");
    }
    assert_eq!(
        key_from_authorization(&format!("Bearer {KEY} {KEY}"))?,
        None
    );

    // Basic auth: the password when it is a key, else the user name.
    assert_eq!(
        key_from_authorization(&basic(&STANDARD, &format!("grafana:{KEY}")))?,
        key
    );
    assert_eq!(
        key_from_authorization(&basic(&STANDARD, &format!("{KEY}:")))?,
        key
    );
    assert_eq!(key_from_authorization(&basic(&STANDARD, KEY))?, key);
    assert_eq!(
        key_from_authorization(&basic(&STANDARD, &format!("{KEY}:not-a-key")))?,
        key
    );
    assert_eq!(
        key_from_authorization(&basic(&STANDARD, "user:basic-pw"))?,
        None
    );
    assert_eq!(key_from_authorization("basic")?, None);

    // The base64 is read as Node's Buffer reads it: the URL-safe alphabet and
    // missing padding are taken ("~~~???" spells `-` and `_` there) ...
    let url_safe = basic(&URL_SAFE_NO_PAD, &format!("~~~???:{KEY}"));
    assert!(url_safe.contains('-') && url_safe.contains('_'));
    assert_eq!(key_from_authorization(&url_safe)?, key);
    // ... decoding stops at the first `=` ...
    let padded = basic(&STANDARD, &format!("user:{KEY}"));
    assert!(padded.ends_with('='));
    assert_eq!(key_from_authorization(&format!("{padded}QUJD"))?, key);
    // ... characters outside the alphabet are skipped ...
    let encoded = STANDARD.encode(format!("user:{KEY}"));
    let (head, tail) = encoded.split_at(8);
    assert_eq!(
        key_from_authorization(&format!("Basic {head}*.{tail}"))?,
        key
    );
    // ... and a last lone symbol, less than a byte, is dropped.
    let whole_groups = basic(&STANDARD_NO_PAD, &format!("ab:{KEY}"));
    assert_eq!(key_from_authorization(&format!("{whole_groups}Q"))?, key);

    // An ApiKey header already sent is kept; a blank one is not sent at all.
    let both = make_headers(&[
        ("apikey", "secret-key-1"),
        ("authorization", &format!("Bearer {KEY}")),
    ])?;
    assert_eq!(
        extract_api_key_from_headers(&both).as_deref(),
        Some("secret-key-1")
    );
    let blank = make_headers(&[("apikey", " "), ("authorization", &format!("Bearer {KEY}"))])?;
    assert_eq!(extract_api_key_from_headers(&blank), key);

    // A caller whose only credential is a session token holds no key.
    let session = parse_caller_headers(&make_headers(&[(
        "authorization",
        "Bearer eyJhbGciOi.x.y",
    )])?)?;
    assert_eq!(session.api_key, None);
    assert!(session.is_anonymous());
    Ok(())
}

#[test]
fn header_parsing_auth_modes_and_conflict_checks() -> Result<(), Box<dyn std::error::Error>> {
    // Direct apikey header
    let h1 = make_headers(&[
        ("tenantid", "11111111-1111-1111-1111-111111111111"),
        ("apikey", "secret-key-1"),
        ("x-ou-permissions", "ProjectMember, ReadLog"),
        ("x-ou-blocked-permissions", "DeleteLog"),
        ("x-ou-readable-ids", "svc-1, svc-2"),
        ("x-ou-writable-ids", "svc-1"),
        ("x-ou-blocked-ids", "svc-bad"),
        ("x-ou-llm-restricted-ids", "svc-llm"),
        ("x-ou-denied-columns", "body"),
        ("x-ou-projects", "p1,p2"),
    ])?;
    assert_eq!(
        extract_api_key_from_headers(&h1).as_deref(),
        Some("secret-key-1")
    );
    let ctx1 = parse_caller_headers(&h1)?;
    assert_eq!(
        ctx1.tenant_id.as_deref(),
        Some("11111111-1111-1111-1111-111111111111")
    );
    assert!(!ctx1.is_anonymous());
    assert!(!ctx1.may_read_llm_restricted());
    assert!(ctx1.can_write);
    assert_eq!(
        ctx1.readable_resource_ids,
        Some(vec!["svc-1".into(), "svc-2".into()])
    );
    assert_eq!(ctx1.writable_resource_ids, Some(vec!["svc-1".into()]));
    assert_eq!(ctx1.blocked_resource_ids, vec!["svc-bad".to_string()]);
    assert_eq!(ctx1.llm_restricted_service_ids, vec!["svc-llm".to_string()]);
    assert!(ctx1.denied_columns.contains("body"));

    // Empty headers -> anonymous
    let anon = parse_caller_headers(&HeaderMap::new())?;
    assert!(anon.is_anonymous());

    // Conflict: tenantid + is-multi-tenant-query -> 400 BadData
    let h_conflict = make_headers(&[
        ("tenantid", "11111111-1111-1111-1111-111111111111"),
        ("is-multi-tenant-query", "true"),
    ])?;
    assert!(matches!(
        parse_caller_headers(&h_conflict),
        Err(ScopeError::BadData(_))
    ));

    // Read-only & master admin / root helpers
    let h_ro = make_headers(&[
        ("projectid", "p-1"),
        ("x-ou-is-master-admin", "1"),
        ("x-ou-read-only", "true"),
    ])?;
    let ctx_ro = parse_caller_headers(&h_ro)?;
    assert!(!ctx_ro.can_write);
    assert!(ctx_ro.may_read_llm_restricted());

    let root = CallerContext::root("t-1");
    assert!(root.may_read_llm_restricted());
    assert!(!root.is_anonymous());
    let owner = CallerContext::project_owner("t-1", "u-1");
    assert!(owner.may_read_llm_restricted());

    // OperationKind & ScopeError codes
    assert!(!OperationKind::Read.is_write());
    assert!(OperationKind::Create.is_write());
    assert!(OperationKind::Update.is_write());
    assert!(OperationKind::Delete.is_write());
    assert_eq!(OperationKind::Read.as_str(), "read");
    assert_eq!(OperationKind::Create.as_str(), "create");
    assert_eq!(OperationKind::Update.as_str(), "update");
    assert_eq!(OperationKind::Delete.as_str(), "delete");
    assert_eq!(
        ScopeError::BadData("x".into()).exception_code(),
        ExceptionCode::BadDataException
    );
    assert_eq!(
        ScopeError::NotAuthenticated("x".into()).exception_code(),
        ExceptionCode::NotAuthenticatedException
    );
    assert_eq!(
        ScopeError::NotAuthorized("x".into()).exception_code(),
        ExceptionCode::NotAuthorizedException
    );

    Ok(())
}

/// A project may have thousands of services, and a request has room to name a hundred thousand: each
/// is looked up among those its caller may read, which are not gathered again for it.
#[test]
fn the_services_a_request_names_are_looked_up_in_a_moment() {
    let services = |name: &str| -> Vec<String> {
        let numbers = 0..10_000;
        numbers.map(|number| format!("{name}-{number}")).collect()
    };
    let (own, blocked, unknown) = (services("SVC"), services("secret"), services("other"));
    let named = [&own[..], &blocked, &unknown, &own, &blocked].concat();
    let in_lower_case =
        |ids: &[String]| -> Vec<String> { ids.iter().map(|id| id.to_lowercase()).collect() };
    let started = std::time::Instant::now();
    let limited = TelemetryReadScope {
        readable_ids: Some([&blocked[..], &own].concat()),
        blocked_ids: blocked.clone(),
    };
    assert_eq!(limited.filter_readable_ids(&named), in_lower_case(&own));
    let wide = TelemetryReadScope {
        readable_ids: None,
        blocked_ids: blocked,
    };
    let but_blocked = in_lower_case(&[&own[..], &unknown].concat());
    assert_eq!(wide.filter_readable_ids(&named), but_blocked);
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
}

/// Each column that a query compares is looked at once, however many it names. One that the table
/// does not have is refused once the query is written.
#[test]
fn the_many_columns_of_a_query_are_checked_in_a_moment() -> Result<(), Box<dyn std::error::Error>> {
    let table = find_ch_table("LogItemV3").ok_or("no table of logs")?;
    let columns = (0..80_000).map(|number| (format!("column{number:05}"), json!("x")));
    let mut query: Map<String, Value> = columns.collect();
    let caller = CallerContext::project_owner("t-1", "u-1");
    let started = std::time::Instant::now();
    authorize_and_scope_query(&caller, table, OperationKind::Read, &mut query, &[])?;
    let took = started.elapsed();
    assert_eq!(query["projectId"], json!("t-1"));
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
    Ok(())
}

#[test]
fn owned_through_registry_rbac_scope_intersection_and_llm_privacy(
) -> Result<(), Box<dyn std::error::Error>> {
    // All 17 owned-through entries present & resolvable
    assert!(OWNED_THROUGH_REGISTRY.len() >= 17);
    for spec in OWNED_THROUGH_REGISTRY {
        let found = owned_through_for_table(spec.table_name).ok_or("spec lookup failed")?;
        assert_eq!(found.fk_column, spec.fk_column);
        // An ID is asked for before any other column is (see `StatementGenerator`'s
        // `to_where_statement`), so a caller's filters are worked out on rows they may read.
        let table = find_ch_table(spec.table_name).ok_or("no such table")?;
        let owner = table.find_column(spec.fk_column).ok_or("no such column")?;
        assert_eq!(owner.column_type, "Object ID", "{}", spec.table_name);
    }
    assert!(owned_through_for_table("AuditLogV2").is_none());

    // TelemetryReadScope algebra: unrestricted, readable, blocked, intersect, apply_to_query, append_to_statement
    let s_all = TelemetryReadScope::unrestricted();
    assert!(s_all.is_project_wide());
    assert!(s_all.is_readable("svc-1"));

    let s_sub = TelemetryReadScope {
        readable_ids: Some(vec!["SVC-1".into(), "svc-2".into(), "svc-3".into()]),
        blocked_ids: vec!["svc-3".into()],
    };
    assert!(!s_sub.is_project_wide());
    assert!(s_sub.is_readable("svc-1"));
    assert!(!s_sub.is_readable("svc-3"));
    assert!(!s_sub.is_readable("svc-4"));
    assert_eq!(
        s_sub.filter_readable_ids(&["svc-1".into(), "svc-3".into(), "svc-9".into()]),
        vec!["svc-1".to_string()]
    );

    let s_other = TelemetryReadScope {
        readable_ids: Some(vec!["svc-2".into(), "svc-9".into()]),
        blocked_ids: vec!["svc-x".into()],
    };
    let inter = s_sub.intersect(&s_other);
    assert_eq!(inter.normalized_readable_ids(), Some(vec!["svc-2".into()]));
    assert!(inter
        .normalized_blocked_ids()
        .contains(&"svc-3".to_string()));
    assert!(inter
        .normalized_blocked_ids()
        .contains(&"svc-x".to_string()));

    let inter_left = s_all.intersect(&s_other);
    assert_eq!(
        inter_left.normalized_readable_ids(),
        Some(vec!["svc-2".into(), "svc-9".into()])
    );
    let inter_right = s_other.intersect(&s_all);
    assert_eq!(
        inter_right.normalized_readable_ids(),
        Some(vec!["svc-2".into(), "svc-9".into()])
    );

    let with_llm = s_sub.with_blocked_services(&["svc-1".into()]);
    assert!(!with_llm.is_readable("svc-1"));

    // Empty readable_ids -> NO_RESOURCE_ID sentinel!
    let s_empty = TelemetryReadScope {
        readable_ids: Some(vec![]),
        blocked_ids: vec![],
    };
    let mut q_empty = Map::new();
    s_empty.apply_to_query(&mut q_empty, "primaryEntityId")?;
    assert_eq!(
        q_empty["primaryEntityId"],
        json!({"_type": "Includes", "value": [NO_RESOURCE_ID]})
    );

    // apply_to_query merging with existing scalar, Includes, ObjectID, and blocked_ids
    let mut q1 = Map::new();
    q1.insert("primaryEntityId".into(), json!("svc-1"));
    s_sub.apply_to_query(&mut q1, "primaryEntityId")?;
    assert_eq!(
        q1["primaryEntityId"],
        json!({"_type": "Includes", "value": ["svc-1"]})
    );

    let mut q2 = Map::new();
    q2.insert(
        "primaryEntityId".into(),
        json!({"_type": "Includes", "value": [{"_type": "ObjectID", "value": "svc-1"}, "svc-99"]}),
    );
    s_sub.apply_to_query(&mut q2, "primaryEntityId")?;
    assert_eq!(
        q2["primaryEntityId"],
        json!({"_type": "Includes", "value": ["svc-1"]})
    );

    let mut q3 = Map::new();
    q3.insert("primaryEntityId".into(), json!("svc-99"));
    s_sub.apply_to_query(&mut q3, "primaryEntityId")?;
    assert_eq!(
        q3["primaryEntityId"],
        json!({"_type": "Includes", "value": [NO_RESOURCE_ID]})
    );

    // Beside other conditions on the same column it comes first.
    let begins = json!({"_type": "StartsWith", "value": "svc"});
    let is_there = json!({"_type": "NotNull"});
    for (asked, narrowed) in [
        (begins.clone(), json!([begins])),
        (json!([begins, is_there]), json!([begins, is_there])),
    ] {
        let mut query = Map::from_iter([("primaryEntityId".to_string(), asked)]);
        s_sub.apply_to_query(&mut query, "primaryEntityId")?;
        let mut conditions = vec![json!({"_type": "Includes", "value": ["svc-1", "svc-2"]})];
        conditions.extend(narrowed.as_array().ok_or("no list")?.iter().cloned());
        assert_eq!(query["primaryEntityId"], Value::Array(conditions));
    }

    // Blocked-only scope
    let s_blocked = TelemetryReadScope {
        readable_ids: None,
        blocked_ids: vec!["svc-bad".into()],
    };
    let mut q_b = Map::new();
    s_blocked.apply_to_query(&mut q_b, "primaryEntityId")?;
    assert_eq!(
        q_b["primaryEntityId"],
        json!({"_type": "IncludesNone", "value": ["svc-bad"]})
    );

    // TelemetryServiceFilter SQL generation
    let f1 = s_sub.to_service_filter(Some(&["svc-1".into(), "svc-99".into()]), None);
    let mut stmt1 = Statement::from_sql("WHERE TRUE");
    f1.append_to_statement(&mut stmt1, "primaryEntityId");
    assert!(stmt1.sql.contains("IN"));

    let f_empty = s_empty.to_service_filter(None, None);
    let mut stmt2 = Statement::from_sql("WHERE TRUE");
    f_empty.append_to_statement(&mut stmt2, "primaryEntityId");
    assert!(stmt2.sql.contains("IN") || stmt2.sql.contains("AND 0"));

    let f_block = s_blocked.to_service_filter(Some(&["svc-bad".into()]), None);
    let mut stmt3 = Statement::from_sql("WHERE TRUE");
    f_block.append_to_statement(&mut stmt3, "primaryEntityId");
    assert!(stmt3.sql.contains("IN") || stmt3.sql.contains("AND 0"));

    let f_block_ok = s_blocked.to_service_filter(None, Some(&["svc-extra".into()]));
    let mut stmt4 = Statement::from_sql("WHERE TRUE");
    f_block_ok.append_to_statement(&mut stmt4, "primaryEntityId");
    assert!(stmt4.sql.contains("NOT IN"));

    // authorize_and_scope_query checks:
    let span_table = find_ch_table("SpanItemV3").ok_or("SpanItemV3 missing")?;
    let log_table = find_ch_table("LogItemV3").ok_or("LogItemV3 missing")?;
    assert!(!required_table_permissions(log_table, OperationKind::Read).is_empty());

    // Anonymous -> 401, in `ModelPermission.checkIfUserIsLoggedIn`'s words,
    // naming what was asked and of which table. (An anonymous request's
    // credential is no read-only one.)
    let mut dummy = Map::new();
    let anonymous = CallerContext {
        can_write: true,
        ..CallerContext::default()
    };
    for (op, verb) in [
        (OperationKind::Read, "read"),
        (OperationKind::Create, "create"),
        (OperationKind::Update, "update"),
        (OperationKind::Delete, "delete"),
    ] {
        let refusal = authorize_and_scope_query(&anonymous, log_table, op, &mut dummy, &[]);
        assert_eq!(
            refusal.err().map(|err| err.to_string()),
            Some(format!(
                "Authenticated user or a valid API key is needed to {verb} record of Log."
            ))
        );
    }

    // Multi-tenant write -> 400
    let mut mt_caller = CallerContext::root("t-1");
    mt_caller.tenant_id = None;
    mt_caller.is_multi_tenant_query = true;
    assert!(matches!(
        authorize_and_scope_query(
            &mt_caller,
            log_table,
            OperationKind::Create,
            &mut dummy,
            &[]
        ),
        Err(ScopeError::BadData(_))
    ));
    // Multi-tenant read with allowed_project_ids (non-root caller)
    mt_caller.is_root = false;
    mt_caller.user_id = Some("u-mt".into());
    mt_caller.permissions.insert("ProjectOwner".into());
    mt_caller.allowed_project_ids = vec!["p-a".into(), "p-b".into()];
    let mut mt_q = Map::new();
    authorize_and_scope_query(&mt_caller, log_table, OperationKind::Read, &mut mt_q, &[])?;
    assert_eq!(
        mt_q["projectId"],
        json!({"_type": "Includes", "value": ["p-a", "p-b"]})
    );

    // Read-only write -> 422
    let mut ro = CallerContext::project_owner("t-1", "u-1");
    ro.can_write = false;
    assert!(matches!(
        authorize_and_scope_query(&ro, log_table, OperationKind::Update, &mut dummy, &[]),
        Err(ScopeError::NotAuthorized(_))
    ));

    // Missing permission & blocked permission & denied column -> 422
    let mut member = CallerContext {
        tenant_id: Some("t-1".into()),
        user_id: Some("u-2".into()),
        can_write: true,
        permissions: BTreeSet::from(["UnrelatedPerm".into()]),
        ..CallerContext::default()
    };
    assert!(matches!(
        authorize_and_scope_query(&member, log_table, OperationKind::Read, &mut dummy, &[]),
        Err(ScopeError::NotAuthorized(_))
    ));

    member.permissions.insert("ProjectMember".into());
    member.denied_columns.insert("body".into());
    assert!(matches!(
        authorize_and_scope_query(
            &member,
            log_table,
            OperationKind::Read,
            &mut dummy,
            &["body".into()]
        ),
        Err(ScopeError::NotAuthorized(_))
    ));

    // LlmConversationPrivacy on SpanItemV3: blocks restricted services for ProjectMember, allows ProjectOwner
    member.denied_columns.clear();
    member.llm_restricted_service_ids = vec!["svc-secret-llm".into()];
    let mut span_q_member = Map::new();
    let scope_member = authorize_and_scope_query(
        &member,
        span_table,
        OperationKind::Read,
        &mut span_q_member,
        &[],
    )?;
    assert!(!scope_member.is_readable("svc-secret-llm"));

    let mut owner_llm = CallerContext::project_owner("t-1", "u-1");
    owner_llm.llm_restricted_service_ids = vec!["svc-secret-llm".into()];
    let mut span_q_owner = Map::new();
    let scope_owner = authorize_and_scope_query(
        &owner_llm,
        span_table,
        OperationKind::Read,
        &mut span_q_owner,
        &[],
    )?;
    assert!(scope_owner.is_readable("svc-secret-llm"));

    // check_create_row_scope
    let mut writable_member = member.clone();
    writable_member.writable_resource_ids = Some(vec!["svc-ok".into()]);
    let mut row_ok = Map::new();
    row_ok.insert("primaryEntityId".into(), json!("svc-ok"));
    check_create_row_scope(&writable_member, log_table, &row_ok)?;

    let mut row_denied = Map::new();
    row_denied.insert("primaryEntityId".into(), json!("svc-nope"));
    assert!(matches!(
        check_create_row_scope(&writable_member, log_table, &row_denied),
        Err(ScopeError::NotAuthorized(_))
    ));

    Ok(())
}

#[test]
fn a_create_outside_the_scope_is_refused_with_nodes_messages(
) -> Result<(), Box<dyn std::error::Error>> {
    let log_table = find_ch_table("LogItemV3").ok_or("LogItemV3")?;
    let cost_table = find_ch_table("CloudCostV1").ok_or("CloudCostV1")?;
    let writer = CallerContext {
        readable_resource_ids: Some(vec!["svc-ok".into(), "acct-ok".into()]),
        writable_resource_ids: Some(vec!["svc-ok".into(), "acct-ok".into()]),
        ..CallerContext::project_owner("t-1", "u-1")
    };
    let row = |column: &str, id: &str| {
        let mut row = Map::new();
        row.insert(column.to_string(), json!(id));
        row
    };
    let refusal = |result: Result<(), ScopeError>| match result {
        Err(ScopeError::NotAuthorized(message)) => Ok(message),
        other => Err(format!("expected a refusal, got {other:?}")),
    };

    check_create_row_scope(&writer, log_table, &row("primaryEntityId", "svc-ok"))?;
    assert_eq!(
        refusal(check_create_row_scope(&writer, log_table, &row("primaryEntityId", " svc-nope ")))?,
        "Your access lets you create Logs only for the resources whose Logs you may both create and read, and not for Service ID \"svc-nope\"."
    );
    assert_eq!(
        refusal(check_create_row_scope(&writer, cost_table, &row("cloudAccountId", "acct-nope")))?,
        "Your access lets you create Cloud Costs only for the resources whose Cloud Costs you may both create and read, and not for Cloud Account ID \"acct-nope\"."
    );
    // A row naming no resource belongs to the whole project.
    assert_eq!(
        refusal(check_create_row_scope(&writer, log_table, &row("primaryEntityId", "  ")))?,
        "Your access lets you create Logs only for the resources whose Logs you may both create and read, and not for one that names no Service ID: that belongs to the whole project."
    );
    // Every spec names its column by the Node model's title.
    for spec in OWNED_THROUGH_REGISTRY {
        assert!(spec.fk_title.ends_with(" ID"), "{}", spec.table_name);
    }
    Ok(())
}

#[tokio::test]
async fn snapped_window_cache_buckets_canonicalization_and_hit_miss(
) -> Result<(), Box<dyn std::error::Error>> {
    let base = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 12, 37)
        .single()
        .ok_or("base")?;

    // All 4 window tiers + missing bounds fallback
    let b_short = SnappedWindowBucket::for_window(Some(base), Some(base + Duration::minutes(30)));
    assert_eq!(b_short.bucket_ms, 15_000);
    assert_eq!(b_short.ttl_secs, 15);
    assert!(b_short.effective_ttl().as_secs() >= MIN_AGGREGATE_CACHE_TTL_SECS);

    let b_med = SnappedWindowBucket::for_window(Some(base), Some(base + Duration::hours(12)));
    assert_eq!(b_med.bucket_ms, 60_000);
    assert_eq!(b_med.ttl_secs, 30);

    let b_long = SnappedWindowBucket::for_window(Some(base), Some(base + Duration::days(3)));
    assert_eq!(b_long.bucket_ms, 120_000);

    let b_wide = SnappedWindowBucket::for_window(Some(base), Some(base + Duration::days(14)));
    assert_eq!(b_wide.bucket_ms, 300_000);

    let b_none = SnappedWindowBucket::for_window(None, None);
    assert_eq!(b_none.bucket_ms, 15_000);

    // Snapping aligns timestamps to bucket boundaries
    let t1 = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 12, 31)
        .single()
        .ok_or("t1")?;
    let t2 = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 12, 44)
        .single()
        .ok_or("t2")?;
    assert_eq!(b_short.snap_datetime_iso(t1), b_short.snap_datetime_iso(t2));
    assert_eq!(b_short.snap_ms(17_000), 15_000);

    // Canonicalization produces identical keys regardless of key order & within-bucket jitter
    let payload_a = json!({
        "b": 2,
        "a": [1, {"_type": "DateTime", "value": "2026-05-01T10:12:31Z"}],
        "ts": {"value": "2026-05-01T10:12:31Z", "_type": "DateTime"}
    });
    let payload_b = json!({
        "ts": {"_type": "DateTime", "value": "2026-05-01T10:12:44Z"},
        "a": [1, {"_type": "DateTime", "value": "2026-05-01T10:12:44Z"}],
        "b": 2
    });
    let k_a = SnappedWindowCache::build_key("MetricItemV3", "t-1", &payload_a, b_short);
    let k_b = SnappedWindowCache::build_key("MetricItemV3", "t-1", &payload_b, b_short);
    assert_eq!(k_a, k_b);
    assert!(k_a.starts_with("MetricItemV3:t-1:"));
    assert_eq!(
        SnappedWindowCache::canonicalize_value(&payload_b, b_short),
        json!({"a": [1, "2026-05-01T10:12:30+00:00"], "b": 2, "ts": "2026-05-01T10:12:30+00:00"})
    );

    // Only DateTime values are snapped, as Node snaps only Dates: a string that
    // reads as a time is a value the query compares, kept whole.
    let body_a = json!({"body": "2026-05-01T10:12:31Z"});
    let body_b = json!({"body": "2026-05-01T10:12:44Z"});
    assert_ne!(
        SnappedWindowCache::build_key("LogItemV3", "t-1", &body_a, b_short),
        SnappedWindowCache::build_key("LogItemV3", "t-1", &body_b, b_short)
    );
    assert_eq!(
        SnappedWindowCache::canonicalize_value(&body_a, b_short),
        body_a
    );
    // A DateTime holding no time is kept as the object it is, keys sorted.
    let not_a_time = json!({"value": "soon", "_type": "DateTime"});
    assert_eq!(
        SnappedWindowCache::canonicalize_value(&not_a_time, b_short),
        json!({"_type": "DateTime", "value": "soon"})
    );

    // Cache get/set hit/miss backed by ou-cache
    let cache = SnappedWindowCache::default();
    assert!(cache.get_json(&k_a).await.is_none());
    let val = json!({"data": [{"value": 42}], "truncated": false});
    cache.set_json(&k_a, &val, b_short).await;
    let hit = cache.get_json(&k_a).await.ok_or("expected cache hit")?;
    assert_eq!(hit, val);

    Ok(())
}

#[test]
fn lib_error_conversions_and_scope_edge_cases() -> Result<(), Box<dyn std::error::Error>> {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use ou_analytics_api::{AnalyticsApiError, AnalyticsApiState};
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};

    // AnalyticsApiState::with_cache & all AnalyticsApiError variants / From impls
    let client = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:8123"))?;
    let st = AnalyticsApiState::new(client, std::sync::Arc::new(common::HeaderCallers))
        .with_cache(SnappedWindowCache::default());
    assert_eq!(st.default_retention_days, 15);
    let printed = format!("{st:?}");
    assert!(printed.starts_with("AnalyticsApiState {"), "{printed}");
    assert!(!printed.contains("callers"), "{printed}");

    // A route's own refusals answer in "message" (`Response.sendErrorResponse`);
    // a failure in "error", as `next(err)` reaches Node's error handler.
    let errs = [
        (
            AnalyticsApiError::from(ScopeError::BadData("b".into())),
            StatusCode::BAD_REQUEST,
            "message",
        ),
        (
            AnalyticsApiError::from(ScopeError::NotAuthenticated("a".into())),
            StatusCode::UNAUTHORIZED,
            "message",
        ),
        (
            AnalyticsApiError::from(ScopeError::NotAuthorized("z".into())),
            StatusCode::UNPROCESSABLE_ENTITY,
            "message",
        ),
        (
            AnalyticsApiError::from(ClickHouseError::Timeout("t".into())),
            StatusCode::GATEWAY_TIMEOUT,
            "error",
        ),
        (
            AnalyticsApiError::from(ClickHouseError::BadQuery("q".into())),
            StatusCode::BAD_REQUEST,
            "message",
        ),
        (
            AnalyticsApiError::from(ClickHouseError::Http("h".into())),
            StatusCode::INTERNAL_SERVER_ERROR,
            "error",
        ),
        (
            AnalyticsApiError::NotFound("nf".into()),
            StatusCode::NOT_FOUND,
            "message",
        ),
    ];
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    for (err, expected_status, field) in errs {
        let resp = err.into_response();
        assert_eq!(resp.status(), expected_status);
        let bytes = runtime.block_on(http_body_util::BodyExt::collect(resp.into_body()))?;
        let body: serde_json::Value = serde_json::from_slice(&bytes.to_bytes())?;
        let other = if field == "error" { "message" } else { "error" };
        assert!(
            body.get(field).is_some() && body.get(other).is_none(),
            "{expected_status}: {body}"
        );
    }

    // apply_to_query with EqualTo, NotEqual, IncludesNone, EqualToOrNull, bare array
    let scope = TelemetryReadScope {
        readable_ids: Some(vec!["svc-1".into(), "svc-2".into()]),
        blocked_ids: vec!["svc-bad".into()],
    };
    for existing in [
        json!({"_type": "EqualTo", "value": "svc-1"}),
        json!({"_type": "EqualTo", "value": "svc-99"}),
        json!({"_type": "EqualTo", "value": {"_type": "ObjectID", "value": "svc-2"}}),
        json!({"_type": "NotEqual", "value": "svc-1"}),
        json!({"_type": "IncludesNone", "value": ["svc-1"]}),
        json!({"_type": "EqualToOrNull", "value": "svc-1"}),
        json!(["svc-1", "svc-99"]),
    ] {
        let mut q = Map::new();
        q.insert("primaryEntityId".into(), existing);
        scope.apply_to_query(&mut q, "primaryEntityId")?;
        assert!(q.contains_key("primaryEntityId"));
    }

    // Blocked-only scope with existing EqualTo / Includes / NotEqual
    let blocked_scope = TelemetryReadScope {
        readable_ids: None,
        blocked_ids: vec!["svc-bad".into()],
    };
    for existing in [
        json!("svc-bad"),
        json!("svc-ok"),
        json!({"_type": "Includes", "value": ["svc-bad", "svc-ok"]}),
        json!({"_type": "Includes", "value": ["svc-bad"]}),
        json!({"_type": "EqualToOrNull", "value": "svc-ok"}),
    ] {
        let mut q = Map::new();
        q.insert("primaryEntityId".into(), existing);
        blocked_scope.apply_to_query(&mut q, "primaryEntityId")?;
    }

    // authorize_and_scope_query edge branches:
    // - missing tenantid (not multi-tenant) -> 400
    // - multi-tenant with empty allowed_project_ids -> 422
    // - blocked permission -> 422
    // - ProjectAdmin may read LLM restricted
    let log_table = find_ch_table("LogItemV3").ok_or("LogItemV3")?;
    let audit_table = find_ch_table("AuditLogV2").ok_or("AuditLogV2")?;

    let mut no_tenant = CallerContext {
        user_id: Some("u-1".into()),
        can_write: true,
        permissions: BTreeSet::from(["ProjectOwner".into()]),
        ..CallerContext::default()
    };
    let mut dummy = Map::new();
    assert!(matches!(
        authorize_and_scope_query(&no_tenant, log_table, OperationKind::Read, &mut dummy, &[]),
        Err(ScopeError::BadData(_))
    ));

    no_tenant.is_multi_tenant_query = true;
    let mut mt_empty_q = Map::new();
    authorize_and_scope_query(
        &no_tenant,
        log_table,
        OperationKind::Read,
        &mut mt_empty_q,
        &[],
    )?;
    assert_eq!(
        mt_empty_q["projectId"],
        json!({"_type": "Includes", "value": [NO_RESOURCE_ID]})
    );

    let blocked_perm_caller = CallerContext {
        tenant_id: Some("t-1".into()),
        user_id: Some("u-1".into()),
        can_write: true,
        permissions: BTreeSet::from(["ProjectOwner".into(), "ReadLog".into()]),
        blocked_permissions: BTreeSet::from(["ReadLog".into(), "ProjectOwner".into()]),
        ..CallerContext::default()
    };
    assert!(matches!(
        authorize_and_scope_query(
            &blocked_perm_caller,
            log_table,
            OperationKind::Read,
            &mut dummy,
            &[]
        ),
        Err(ScopeError::NotAuthorized(_))
    ));

    // check_create_row_scope on blocked_resource_ids, non-owned-through table, and missing FK
    let mut blk_writer = CallerContext::project_owner("t-1", "u-1");
    blk_writer.blocked_resource_ids = vec!["svc-blocked".into()];
    let mut row_blk = Map::new();
    row_blk.insert("primaryEntityId".into(), json!("svc-blocked"));
    assert!(matches!(
        check_create_row_scope(&blk_writer, log_table, &row_blk),
        Err(ScopeError::NotAuthorized(_))
    ));
    check_create_row_scope(&blk_writer, audit_table, &Map::new())?;
    check_create_row_scope(&blk_writer, log_table, &Map::new())?;

    // Required permissions for Create/Update/Delete
    assert!(!required_table_permissions(log_table, OperationKind::Create).is_empty());
    assert!(!required_table_permissions(log_table, OperationKind::Update).is_empty());
    assert!(!required_table_permissions(log_table, OperationKind::Delete).is_empty());

    // Malformed Basic auth header -> None
    let h_bad_basic = make_headers(&[("authorization", "Basic !!!not-base64!!!")])?;
    assert!(extract_api_key_from_headers(&h_bad_basic).is_none());
    let h_bearer_empty = make_headers(&[("authorization", "Bearer   ")])?;
    assert!(extract_api_key_from_headers(&h_bearer_empty).is_none());
    let h_basic_no_colon = make_headers(&[(
        "authorization",
        &format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("nocolon")
        ),
    )])?;
    assert!(extract_api_key_from_headers(&h_basic_no_colon).is_none());

    // apply_to_query with array of operators, ObjectID scalar, empty Includes, and invalid number filter -> BadData
    let mut q_arr_ops = Map::new();
    q_arr_ops.insert(
        "primaryEntityId".into(),
        json!([
            {"_type": "NotEqual", "value": "svc-x"},
            {"_type": "NotNull"}
        ]),
    );
    scope.apply_to_query(&mut q_arr_ops, "primaryEntityId")?;
    assert!(q_arr_ops["primaryEntityId"].is_array());

    let mut q_oid = Map::new();
    q_oid.insert(
        "primaryEntityId".into(),
        json!({"_type": "ObjectID", "value": "svc-1"}),
    );
    scope.apply_to_query(&mut q_oid, "primaryEntityId")?;

    let mut q_empty_inc = Map::new();
    q_empty_inc.insert(
        "primaryEntityId".into(),
        json!({"_type": "Includes", "value": []}),
    );
    scope.apply_to_query(&mut q_empty_inc, "primaryEntityId")?;

    let mut q_bad_type = Map::new();
    q_bad_type.insert("primaryEntityId".into(), json!(12345));
    assert!(matches!(
        scope.apply_to_query(&mut q_bad_type, "primaryEntityId"),
        Err(ScopeError::BadData(_))
    ));

    // check_create_row_scope with ObjectID FK value & ProjectAdmin LLM privacy
    let mut row_oid = Map::new();
    row_oid.insert(
        "primaryEntityId".into(),
        json!({"_type": "ObjectID", "value": "svc-blocked"}),
    );
    assert!(matches!(
        check_create_row_scope(&blk_writer, log_table, &row_oid),
        Err(ScopeError::NotAuthorized(_))
    ));

    let mut admin = CallerContext {
        tenant_id: Some("t-1".into()),
        user_id: Some("u-admin".into()),
        permissions: BTreeSet::from(["ProjectAdmin".into()]),
        llm_restricted_service_ids: vec!["svc-llm".into()],
        ..CallerContext::default()
    };
    assert!(admin.may_read_llm_restricted());
    admin.permissions.clear();
    admin.permissions.insert("ProjectMember".into());
    let mut span_q = Map::new();
    let span_table = find_ch_table("SpanItemV3").ok_or("SpanItemV3")?;
    let s_llm =
        authorize_and_scope_query(&admin, span_table, OperationKind::Read, &mut span_q, &[])?;
    assert!(!s_llm.is_readable("svc-llm"));

    Ok(())
}

#[test]
fn every_analytics_table_is_scoped_to_the_callers_project_root_included(
) -> Result<(), Box<dyn std::error::Error>> {
    // The tenant column of every ClickHouse model is projectId.
    for table in ch_tables() {
        let tenant: Vec<&str> = table
            .columns()
            .iter()
            .filter(|c| c.is_tenant_id)
            .map(|c| c.key)
            .collect();
        assert_eq!(tenant, ["projectId"], "{}", table.table_name);
    }
    let log_table = find_ch_table("LogItemV3").ok_or("LogItemV3")?;

    // Root reads every resource, of the project it names.
    let mut query = Map::new();
    let scope = authorize_and_scope_query(
        &CallerContext::root("t-1"),
        log_table,
        OperationKind::Read,
        &mut query,
        &[],
    )?;
    assert_eq!(scope, TelemetryReadScope::unrestricted());
    assert_eq!(json!(query), json!({"projectId": "t-1"}));

    // A master admin naming no project reads across projects.
    let master_admin = CallerContext {
        is_master_admin: true,
        ..CallerContext::default()
    };
    let mut query = Map::new();
    authorize_and_scope_query(
        &master_admin,
        log_table,
        OperationKind::Read,
        &mut query,
        &[],
    )?;
    assert!(query.is_empty());

    // Root creates rows of any resource, whatever scope it carries.
    let root = CallerContext {
        readable_resource_ids: Some(vec![]),
        writable_resource_ids: Some(vec![]),
        ..CallerContext::root("t-1")
    };
    let mut row = Map::new();
    row.insert("primaryEntityId".into(), json!("svc-anything"));
    check_create_row_scope(&root, log_table, &row)?;

    // Each operation's grants: the Log model's own lists in Node, and the
    // operational wildcard of each.
    let log = |extra: &[&str]| {
        let mut perms: Vec<String> = ["ProjectOwner", "ProjectAdmin"]
            .iter()
            .chain(extra)
            .map(ToString::to_string)
            .collect();
        perms.dedup();
        perms
    };
    for (op, list, wildcard) in [
        (
            OperationKind::Read,
            log(&[
                "ProjectMember",
                "Viewer",
                "TelemetryAdmin",
                "TelemetryMember",
                "TelemetryViewer",
                "ReadTelemetryServiceLog",
            ]),
            "ReadAllOperationalResources",
        ),
        (
            OperationKind::Create,
            log(&[
                "ProjectMember",
                "TelemetryAdmin",
                "TelemetryMember",
                "CreateTelemetryServiceLog",
            ]),
            "CreateAllOperationalResources",
        ),
        (
            OperationKind::Update,
            log(&[
                "ProjectMember",
                "TelemetryAdmin",
                "TelemetryMember",
                "EditTelemetryServiceLog",
            ]),
            "EditAllOperationalResources",
        ),
        (
            OperationKind::Delete,
            log(&[
                "ProjectMember",
                "TelemetryAdmin",
                "TelemetryMember",
                "DeleteTelemetryServiceLog",
            ]),
            "DeleteAllOperationalResources",
        ),
    ] {
        let sorted = |mut perms: Vec<String>| {
            perms.sort();
            perms
        };
        let list = sorted(list);
        assert_eq!(sorted(required_table_permissions(log_table, op)), list);
        assert_eq!(table_wildcard(log_table, op), Some(wildcard));
        // The wildcard grants unless a block with no labels takes it away.
        let granting = granting_table_permissions(log_table, op, &BTreeSet::new());
        assert_eq!(granting.last().map(String::as_str), Some(wildcard));
        let blocked = BTreeSet::from([wildcard.to_string()]);
        assert_eq!(
            sorted(granting_table_permissions(log_table, op, &blocked)),
            list
        );
    }
    // A table nobody may write grants no wildcard, and one that is not
    // operational has none.
    let cloud_cost = find_ch_table("CloudCostV1").ok_or("cloud cost")?;
    assert!(required_table_permissions(cloud_cost, OperationKind::Create).is_empty());
    assert!(
        granting_table_permissions(cloud_cost, OperationKind::Create, &BTreeSet::new()).is_empty()
    );
    assert_eq!(table_wildcard(cloud_cost, OperationKind::Read), None);
    Ok(())
}

#[test]
fn blank_ids_name_no_resource_and_empty_lists_filter_nothing(
) -> Result<(), Box<dyn std::error::Error>> {
    // A blank restricted service blocks nothing.
    let blocked = TelemetryReadScope::unrestricted()
        .with_blocked_services(&["".to_string(), " SVC-A ".to_string()]);
    assert_eq!(blocked.blocked_ids, ["svc-a"]);

    // A blank id the caller leaves out leaves nothing out (toServiceFilter).
    let filter = blocked.to_service_filter(None, Some(&["  ".to_string(), "SVC-B".to_string()]));
    assert_eq!(
        filter,
        TelemetryServiceFilter {
            service_ids: None,
            excluded_service_ids: Some(vec!["svc-a".into(), "svc-b".into()]),
        }
    );

    // An empty list adds nothing to the SQL (appendServiceFilter).
    let empty = TelemetryServiceFilter {
        service_ids: Some(vec![]),
        excluded_service_ids: Some(vec![]),
    };
    let mut stmt = Statement::from_sql("WHERE TRUE");
    empty.append_to_statement(&mut stmt, "primaryEntityId");
    assert_eq!(stmt.sql, "WHERE TRUE");

    // The resources a filter names outright (getRequestedIds).
    let oid = |id: &str| json!({"_type": "ObjectID", "value": id});
    assert_eq!(
        extract_requested_ids(&json!("svc-1")),
        Some(vec!["svc-1".into()])
    );
    assert_eq!(
        extract_requested_ids(&oid("svc-1")),
        Some(vec!["svc-1".into()])
    );
    assert_eq!(
        extract_requested_ids(&json!({"_type": "Includes", "value": ["svc-1", oid("svc-2")]})),
        Some(vec!["svc-1".into(), "svc-2".into()])
    );
    assert_eq!(
        extract_requested_ids(&json!(["svc-1", "svc-2"])),
        Some(vec!["svc-1".into(), "svc-2".into()])
    );
    for names_none in [
        json!({"_type": "Includes", "value": []}),
        json!({"_type": "Includes", "value": [5]}),
        json!({"_type": "Includes"}),
        json!({"_type": "ObjectID"}),
        json!({"_type": "IncludesNone", "value": ["svc-1"]}),
        json!([]),
        json!(["svc-1", 5]),
        json!(5),
    ] {
        assert_eq!(extract_requested_ids(&names_none), None, "{names_none}");
    }
    Ok(())
}

#[test]
fn snapping_keeps_what_it_cannot_snap() -> Result<(), Box<dyn std::error::Error>> {
    // No bucket: the time is kept (snapTimestampMs).
    let no_bucket = SnappedWindowBucket {
        bucket_ms: 0,
        ttl_secs: 15,
    };
    assert_eq!(no_bucket.snap_ms(17_001), 17_001);
    assert_eq!(no_bucket.snap_ms(-5), -5);

    // A time that would snap to before the earliest time there is stays as it is.
    let earliest = DateTime::<Utc>::MIN_UTC;
    let wide = SnappedWindowBucket {
        bucket_ms: earliest.timestamp_millis().abs() + 1,
        ttl_secs: 60,
    };
    assert_eq!(wide.snap_datetime_iso(earliest), earliest.to_rfc3339());

    assert_eq!(
        format!("{:?}", SnappedWindowCache::default()),
        "SnappedWindowCache"
    );
    Ok(())
}

/// The chart of a metric is read from its rollup by whoever is kept from a service too: it adds up
/// the other services, whatever else is asked of them.
#[tokio::test]
async fn a_metric_chart_adds_up_the_services_that_its_reader_may_see(
) -> Result<(), Box<dyn std::error::Error>> {
    let tables = ["MetricItemV3", "MetricItemAggMV1m", "MetricItemAggMV1m_mv"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    // 1 of the first service, 10 of the second and 100 of the third.
    clickhouse
        .execute(&format!(
            "INSERT INTO MetricItemV3 (_id, createdAt, projectId, primaryEntityId, \
             retentionDate, time, timeUnixNano, attributes, name, metricPointType, value) \
             SELECT toString(number), now(), '{}', ['web', 'api', 'payroll'][number + 1], \
             toDateTime('2099-01-01 00:00:00'), toDateTime64('2026-05-14 10:20:00', 9, 'UTC') \
             AS at, toUnixTimestamp64Nano(at), map('pod', 'a'), 'orders', 'Gauge', \
             pow(10, number) FROM numbers(3)",
            common::TEST_TENANT_ID
        ))
        .await?;
    // They are in the rollup alone.
    clickhouse
        .execute("TRUNCATE TABLE MetricItemV3Local")
        .await?;
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(common::HeaderCallers),
    )));

    for (kept_from, services, sum) in [
        ("", json!(null), Some(111.0)),
        ("payroll", json!(null), Some(11.0)),
        ("payroll, web", json!(null), Some(10.0)),
        (
            "payroll",
            json!({ "_type": "NotEqual", "value": "web" }),
            Some(10.0),
        ),
        (
            "payroll",
            json!({ "_type": "Includes", "value": ["web", "payroll"] }),
            Some(1.0),
        ),
        ("payroll", json!("payroll"), None),
    ] {
        // Whole minutes, and a window whose ends are read from the points.
        for (start, end, includes_end) in [
            ("2026-05-14T10:00:00Z", "2026-05-14T11:00:00Z", true),
            ("2026-05-14T10:00:15Z", "2026-05-14T11:00:35Z", false),
        ] {
            let asked = json!({ "aggregateBy": {
                "aggregationType": "Sum",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "aggregationInterval": "Total",
                "startTimestamp": start,
                "endTimestamp": end,
                "query": {
                    "name": "orders",
                    "primaryEntityId": services,
                    "time": {
                        "_type": "InBetween",
                        "startValue": start,
                        "endValue": end,
                        "includesEnd": includes_end,
                    },
                },
                "limit": 10,
            }});
            let mut headers = common::owner_headers().to_vec();
            headers.push(("x-ou-blocked-ids", kept_from));
            let (status, answer) = common::send_json(
                &router,
                Method::POST,
                "/metrics/aggregate",
                &headers,
                Some(asked),
            )
            .await?;
            let read = format!("kept from {kept_from:?}, asked {services} from {start}: {answer}");
            assert_eq!(status, StatusCode::OK, "{read}");
            let answer: Value = serde_json::from_str(&answer)?;
            assert_eq!(answer["data"][0]["value"].as_f64(), sum, "{read}");
        }
    }
    Ok(())
}
