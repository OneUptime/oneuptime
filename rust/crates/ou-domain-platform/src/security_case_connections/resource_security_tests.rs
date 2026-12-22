use super::*;
use chrono::Duration;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseInsertSettings};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission};
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn make_service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

fn member_with_perms(project_id: Uuid, perms: Vec<UserPermission>) -> InteractionProps {
    let project_str = project_id.to_string();
    let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project_str));
    props.user_tenant_access_permission.insert(
        project_str,
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn insert_ch_row(ch: &ClickHouseClient, table_name: &str, row: &Value) -> TestResult {
    let body = format!("{row}\n");
    let settings = ClickHouseInsertSettings::default().synchronous();
    ch.insert_json_each_row_bytes_with_settings(table_name, body.as_bytes(), &settings)
        .await?;
    Ok(())
}

#[test]
fn object_of_handles_object_non_object_and_missing() {
    let mut row = PgRow::new();
    row.insert("obj".to_string(), json!({ "a": 1 }));
    row.insert("str".to_string(), json!("not-an-object"));
    assert_eq!(object_of(&row, "obj").get("a"), Some(&json!(1)));
    assert!(object_of(&row, "str").is_empty());
    assert!(object_of(&row, "missing").is_empty());
}

#[tokio::test]
async fn keep_own_addresses_multi_attr_events_risk_and_error_paths() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let service = make_service(&pool);
    let root = InteractionProps::root();
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'ResSec Test', $2, 1, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("rs-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Seed 2 CloudResources: cr_a has sole IP 198.51.100.201 and shared IP 198.51.100.202;
    //    cr_b also has 198.51.100.202 (tests keep_own_addresses CloudResources sole vs shared + private pass-through)
    let cr_a = Uuid::new_v4();
    let cr_b = Uuid::new_v4();
    let azure_id = "/subscriptions/sub-1/resourceGroups/ProdRG/providers/Microsoft.Web/sites/api";
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier", "providerResourceId", "cloudEndpoints", "version", "createdAt", "updatedAt")
           VALUES
           ($1, $3, 'az-api', $4, 'az-api', $6, $7, 1, NOW(), NOW()),
           ($2, $3, 'az-peer', $5, 'az-peer', 'arn:aws:ec2:us-east-1:123:instance/i-2', $8, 1, NOW(), NOW())"#,
    )
    .bind(cr_a)
    .bind(cr_b)
    .bind(project_id)
    .bind(format!("cra-{}", cr_a.simple()))
    .bind(format!("crb-{}", cr_b.simple()))
    .bind(azure_id)
    .bind(json!(["198.51.100.201", "198.51.100.202", "10.0.1.5"]))
    .bind(json!(["198.51.100.202"]))
    .execute(&pool)
    .await?;

    let kept_cloud = keep_own_addresses(
        &pool,
        &service,
        project_id,
        cr_a,
        vec![
            "198.51.100.201".to_string(),
            "198.51.100.202".to_string(),
            "10.0.1.5".to_string(),
            "203.0.113.250".to_string(), // no holder rows at all -> Ok(true)
        ],
        ResourceAddressOwnership::CloudResources,
    )
    .await;
    assert!(kept_cloud.contains(&"198.51.100.201".to_string()));
    assert!(!kept_cloud.contains(&"198.51.100.202".to_string()));
    assert!(kept_cloud.contains(&"10.0.1.5".to_string()));
    assert!(kept_cloud.contains(&"203.0.113.250".to_string()));

    // 2. Seed Host + NetworkDevice sharing 203.0.113.99, plus sole 203.0.113.98 on Host
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'solo-host', $3, 'solo-host.internal', '203.0.113.98, 203.0.113.99', 1, NOW(), NOW())"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(format!("h-{}", host_id.simple()))
    .execute(&pool)
    .await?;

    let nd_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'gw-1', $3, '203.0.113.99', 1, NOW(), NOW())"#,
    )
    .bind(nd_id)
    .bind(project_id)
    .bind(format!("nd-{}", nd_id.simple()))
    .execute(&pool)
    .await?;

    let kept_host = keep_own_addresses(
        &pool,
        &service,
        project_id,
        host_id,
        vec!["203.0.113.98".to_string(), "203.0.113.99".to_string()],
        ResourceAddressOwnership::HostsAndDevices,
    )
    .await;
    assert_eq!(kept_host, vec!["203.0.113.98".to_string()]);

    // 3. Seed SecurityEntityRisk with positive score AND zero score + open SecurityCase
    sqlx::query(
        r#"INSERT INTO "SecurityEntityRisk" ("_id", "version", "projectId", "entityType", "entityValue",
               "entityKey", "riskScore", "contributorCount", "contributions", "riskHistory",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES
           ($1, 1, $3, 'Host', 'solo-host.internal', 'solo-host.internal', 85, 2, '[]'::jsonb, '[]'::jsonb, 'System', NOW(), NOW()),
           ($2, 1, $3, '', 'zero-host.internal', 'zero-host.internal', 0, 0, '[]'::jsonb, '[]'::jsonb, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let risk = read_risk(
        &service,
        project_id,
        &["solo-host.internal".to_string()],
        &root,
    )
    .await;
    assert_eq!(risk.as_ref().map(|r| r.score), Some(85));
    assert_eq!(risk.as_ref().map(|r| r.entity_type.as_str()), Some("Host"));
    // Zero risk returns None
    assert!(read_risk(
        &service,
        project_id,
        &["zero-host.internal".to_string()],
        &root
    )
    .await
    .is_none());
    // Empty values returns None
    assert!(read_risk(&service, project_id, &[], &root).await.is_none());

    // 4. Seed ClickHouse SecurityEventItemV1 matching Azure cloud resource ID (triggers multi-value `attribute` filter in count_events_naming!)
    insert_ch_row(
        &ch,
        "SecurityEventItemV1",
        &json!({
            "projectId": project_id.to_string(),
            "eventUid": Uuid::new_v4().to_string(),
            "time": format_clickhouse_datetime64(now - Duration::minutes(10)),
            "timeUnixNano": (now - Duration::minutes(10)).timestamp_nanos_opt().unwrap_or(0),
            "createdAt": format_clickhouse_datetime(now),
            "classUid": 2004,
            "categoryUid": 2,
            "activityId": 1,
            "severityId": 4,
            "message": "Azure web site finding",
            "observables": ["198.51.100.201"],
            "attributes": {
                "oneuptime.log.cloud.resource.id": azure_id.to_lowercase()
            }
        }),
    )
    .await?;

    let summary = count_events_naming(
        &ch,
        project_id,
        &[],
        None,
        Some((
            "oneuptime.log.cloud.resource.id",
            &[azure_id.to_string(), azure_id.to_lowercase()],
        )),
        now - Duration::hours(1),
        now + Duration::minutes(5),
        &TelemetryServiceFilter::default(),
    )
    .await?;
    assert_eq!(summary.event_count, 1);
    assert_eq!(summary.finding_count, 1);
    assert_eq!(summary.max_severity_id, 4);

    // Full read_resource_security on CloudResource (exercises Azure multi-value attribute + keep_own_addresses)
    let res_sec = read_resource_security(
        &pool,
        &service,
        Some(&ch),
        project_id,
        SecurityConnectionKind::CloudResource,
        cr_a,
        &root,
        now,
    )
    .await?;
    assert!(res_sec.is_some());

    // Full read_resource_security on Host (exercises read_risk positive score + open_cases empty statuses)
    let host_sec = read_resource_security(
        &pool,
        &service,
        Some(&ch),
        project_id,
        SecurityConnectionKind::Host,
        host_id,
        &root,
        now,
    )
    .await?;
    let host_sec = host_sec.ok_or("expected host resource security")?;
    assert_eq!(host_sec.risk.as_ref().map(|r| r.score), Some(85));

    // Full read_resource_security with clickhouse = None -> DbError::ServiceUnavailable
    assert!(matches!(
        read_resource_security(
            &pool,
            &service,
            None,
            project_id,
            SecurityConnectionKind::Host,
            host_id,
            &root,
            now,
        )
        .await,
        Err(DbError::ServiceUnavailable(_))
    ));

    // Unauthorized caller on read_resource_security_scope is refused with NotAuthorized
    let nobody = member_with_perms(project_id, Vec::new());
    assert!(matches!(
        read_resource_security_scope(
            &pool,
            &service,
            project_id,
            SecurityConnectionKind::Host,
            host_id,
            &nobody,
        )
        .await,
        Err(DbError::NotAuthorized(_))
    ));

    // 5. Error paths via closed pool: keep_own_addresses (CloudResources + HostsAndDevices), read_open_cases, read_risk
    let st_open = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "isClosedStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Open', $3, '#ef4444', TRUE, FALSE, 1, NOW(), NOW())"#,
    )
    .bind(st_open)
    .bind(project_id)
    .bind(format!("open-{}", st_open.simple()))
    .execute(&pool)
    .await?;

    let (_pg2, dead_pool) = ou_testkit::or_skip!(fresh_pool().await?);
    dead_pool.close().await;
    let dead_service = make_service(&dead_pool);

    assert!(keep_own_addresses(
        &dead_pool,
        &dead_service,
        project_id,
        cr_a,
        vec!["198.51.100.201".to_string()],
        ResourceAddressOwnership::CloudResources,
    )
    .await
    .is_empty());
    assert!(keep_own_addresses(
        &dead_pool,
        &dead_service,
        project_id,
        host_id,
        vec!["203.0.113.98".to_string()],
        ResourceAddressOwnership::HostsAndDevices,
    )
    .await
    .is_empty());
    assert!(read_open_cases(
        &pool,
        &dead_service,
        project_id,
        &["solo-host.internal".to_string()],
        &root
    )
    .await
    .is_none());
    assert!(read_open_cases(
        &dead_pool,
        &dead_service,
        project_id,
        &["solo-host.internal".to_string()],
        &root
    )
    .await
    .is_none());
    assert!(read_risk(
        &dead_service,
        project_id,
        &["solo-host.internal".to_string()],
        &root
    )
    .await
    .is_none());

    Ok(())
}
