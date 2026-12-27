//! Probe collection, check, content-scan, and network-device claims set aside stepped-over
//! unclaimable due rows on Postgres without waking intentionally halted rows or blocking on
//! locked rows (issues #7918, #7919).

use crate::probe_work_claims_on_postgres::{
    insert_probe, insert_project, post_json, setup_pg, TestResult,
};
use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

async fn read_due(
    pool: &PgPool,
    table: &str,
    column: &str,
    id: Uuid,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let sql = format!(r#"SELECT "{column}" FROM "{table}" WHERE "_id" = $1"#);
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(pool)
        .await
}

fn assert_set_aside(
    due: Option<DateTime<Utc>>,
    before: DateTime<Utc>,
    after: DateTime<Utc>,
    label: &str,
) -> TestResult {
    let pushed = due.ok_or_else(|| format!("{label}: expected set-aside due time, got NULL"))?;
    let low = before + Duration::minutes(15) - Duration::seconds(2);
    let high = after + Duration::minutes(20) + Duration::seconds(2);
    assert!(
        pushed >= low && pushed <= high,
        "{label}: expected due in [{low}, {high}], got {pushed}"
    );
    Ok(())
}

#[tokio::test]
async fn vcenter_and_openstack_claims_set_aside_unclaimable_rows_without_waking_halted_or_locked(
) -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("set-aside-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let old_due = Utc::now() - Duration::minutes(30);

    // 1. VMwareVCenter: 5 claimable due (at_once=4 so 5th stays due), 1 unclaimable due (Agent),
    //    1 locked unclaimable due, and 1 halted AuthFailed (nextCollectionAt = NULL).
    let mut claimable_vcs = Vec::new();
    for minutes_ago in (1..=5).rev() {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "VMwareVCenter"
                 ("_id", "version", "projectId", "name", "slug", "collectionProbeId",
                  "collectionMethod", "vcenterUrl", "vcenterUsername", "nextCollectionAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'Probe', 'https://vc.internal', 'admin', $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("vc-{minutes_ago}"))
        .bind(format!("vc-{}", id.simple()))
        .bind(probe_id)
        .bind(Utc::now() - Duration::minutes(minutes_ago + 10))
        .execute(&pool)
        .await?;
        claimable_vcs.push(id);
    }
    let unclaimable_vc = Uuid::new_v4();
    let locked_vc = Uuid::new_v4();
    for id in [unclaimable_vc, locked_vc] {
        sqlx::query(
            r#"INSERT INTO "VMwareVCenter"
                 ("_id", "version", "projectId", "name", "slug", "collectionProbeId",
                  "collectionMethod", "vcenterUrl", "vcenterUsername", "nextCollectionAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'Agent', 'https://vc.internal', 'admin', $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("vc-agent-{}", id.simple()))
        .bind(format!("vc-{}", id.simple()))
        .bind(probe_id)
        .bind(old_due)
        .execute(&pool)
        .await?;
    }
    let halted_vc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "VMwareVCenter"
             ("_id", "version", "projectId", "name", "slug", "collectionProbeId",
              "collectionMethod", "collectionStatus", "vcenterUrl", "vcenterUsername",
              "nextCollectionAt")
           VALUES ($1, 1, $2, 'vc-halted', $3, $4, 'Probe', 'AuthFailed',
                   'https://vc.internal', 'admin', NULL)"#,
    )
    .bind(halted_vc)
    .bind(project_id)
    .bind(format!("vc-{}", halted_vc.simple()))
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let mut lock_tx = pool.begin().await?;
    sqlx::query(r#"SELECT "_id" FROM "VMwareVCenter" WHERE "_id" = $1 FOR NO KEY UPDATE"#)
        .bind(locked_vc)
        .fetch_one(&mut *lock_tx)
        .await?;

    let before = Utc::now();
    let (status, work) = post_json(
        &router,
        "/probe/vmware/work",
        json!({ "probeId": probe_id, "probeKey": probe_key }),
    )
    .await?;
    let after = Utc::now();
    lock_tx.rollback().await?;
    assert_eq!(status, StatusCode::OK, "{work}");
    assert_eq!(work["collections"].as_array().map(Vec::len), Some(4));

    assert_set_aside(
        read_due(&pool, "VMwareVCenter", "nextCollectionAt", unclaimable_vc).await?,
        before,
        after,
        "VMwareVCenter unclaimable",
    )?;
    let fifth_due = read_due(&pool, "VMwareVCenter", "nextCollectionAt", claimable_vcs[4])
        .await?
        .ok_or("5th claimable vcenter missing due time")?;
    assert!(
        fifth_due <= after,
        "claimable vcenter behind limit was set aside: {fifth_due}"
    );
    let locked_due = read_due(&pool, "VMwareVCenter", "nextCollectionAt", locked_vc)
        .await?
        .ok_or("locked vcenter missing due time")?;
    assert!(
        (locked_due - old_due).abs() <= Duration::seconds(1),
        "locked vcenter should not have moved: {locked_due}"
    );
    assert_eq!(
        read_due(&pool, "VMwareVCenter", "nextCollectionAt", halted_vc).await?,
        None,
        "halted AuthFailed vcenter must remain NULL"
    );

    // 2. OpenStackCloud: Agent-collected due row is set aside; halted AuthFailed stays NULL.
    let unclaimable_cloud = Uuid::new_v4();
    let halted_cloud = Uuid::new_v4();
    let active_cloud_own = Uuid::new_v4();
    let active_cloud_inherited = Uuid::new_v4();
    let active_cloud_unscheduled = Uuid::new_v4();
    let future_collection = Utc::now() + Duration::hours(1);
    for (id, method, status_col, due) in [
        (unclaimable_cloud, "Agent", None, Some(old_due)),
        (halted_cloud, "Probe", Some("AuthFailed"), None),
        (active_cloud_own, "Probe", None, Some(future_collection)),
        (
            active_cloud_inherited,
            "Probe",
            None,
            Some(future_collection),
        ),
        (
            active_cloud_unscheduled,
            "Probe",
            None,
            Some(future_collection),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud"
                 ("_id", "version", "projectId", "name", "slug", "collectionProbeId",
                  "collectionMethod", "collectionStatus", "authUrl", "nextCollectionAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'https://keystone.internal:5000', $8)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("cloud-{}", id.simple()))
        .bind(format!("os-{}", id.simple()))
        .bind(probe_id)
        .bind(method)
        .bind(status_col)
        .bind(due)
        .execute(&pool)
        .await?;
    }
    let before = Utc::now();
    let (status, work) = post_json(
        &router,
        "/probe/openstack/work",
        json!({ "probeId": probe_id, "probeKey": probe_key }),
    )
    .await?;
    let after = Utc::now();
    assert_eq!(status, StatusCode::OK, "{work}");
    assert_eq!(work["collections"], json!([]));
    assert_set_aside(
        read_due(
            &pool,
            "OpenStackCloud",
            "nextCollectionAt",
            unclaimable_cloud,
        )
        .await?,
        before,
        after,
        "OpenStackCloud unclaimable",
    )?;
    assert_eq!(
        read_due(&pool, "OpenStackCloud", "nextCollectionAt", halted_cloud).await?,
        None,
        "halted OpenStackCloud must remain NULL"
    );

    // 3. OpenStackCloudCheck: both own-probeId and cloud-inherited (probeId IS NULL) disabled
    //    due checks are set aside, and a NULL-due check is made due.
    let own_disabled = Uuid::new_v4();
    let inherited_disabled = Uuid::new_v4();
    let unscheduled_check = Uuid::new_v4();
    for (id, cloud_id, check_probe, due) in [
        (
            own_disabled,
            active_cloud_own,
            Some(probe_id),
            Some(old_due),
        ),
        (
            inherited_disabled,
            active_cloud_inherited,
            None,
            Some(old_due),
        ),
        (
            unscheduled_check,
            active_cloud_unscheduled,
            Some(probe_id),
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "OpenStackCloudCheck"
                 ("_id", "version", "projectId", "openStackCloudId", "probeId",
                  "isApiCheckEnabled", "nextApiCheckAt",
                  "isLifecycleCheckEnabled", "nextLifecycleCheckAt")
               VALUES ($1, 1, $2, $3, $4, false, $5, false, now() + interval '1 hour')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(cloud_id)
        .bind(check_probe)
        .bind(due)
        .execute(&pool)
        .await?;
    }
    let before = Utc::now();
    let (status, work) = post_json(
        &router,
        "/probe/openstack/checks/work",
        json!({ "probeId": probe_id, "probeKey": probe_key }),
    )
    .await?;
    let after = Utc::now();
    assert_eq!(status, StatusCode::OK, "{work}");
    assert_eq!(work["apiChecks"], json!([]));
    assert_set_aside(
        read_due(&pool, "OpenStackCloudCheck", "nextApiCheckAt", own_disabled).await?,
        before,
        after,
        "OpenStackCloudCheck own probe",
    )?;
    assert_set_aside(
        read_due(
            &pool,
            "OpenStackCloudCheck",
            "nextApiCheckAt",
            inherited_disabled,
        )
        .await?,
        before,
        after,
        "OpenStackCloudCheck inherited cloud probe",
    )?;
    let made_due = read_due(
        &pool,
        "OpenStackCloudCheck",
        "nextApiCheckAt",
        unscheduled_check,
    )
    .await?
    .ok_or("unscheduled OpenStackCloudCheck was not made due")?;
    assert!(
        made_due >= before - Duration::seconds(2) && made_due <= after + Duration::seconds(2),
        "expected unscheduled check stamped near now, got {made_due}"
    );
    Ok(())
}

#[tokio::test]
async fn content_scan_and_network_device_claims_set_aside_unclaimable_due_rows() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("set-aside-ds-nd-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let old_due = Utc::now() - Duration::minutes(30);

    // 1. DataStore content scan: disabled due store is set aside; unscheduled store is made due.
    let disabled_store = Uuid::new_v4();
    let unscheduled_store = Uuid::new_v4();
    for (id, due) in [(disabled_store, Some(old_due)), (unscheduled_store, None)] {
        sqlx::query(
            r#"INSERT INTO "DataStore"
                 ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                  "scanProbeId", "isContentScanEnabled", "probeConnectionVariable",
                  "nextContentScanAt")
               VALUES ($1, 1, $2, 'orders', $3, 'PostgreSQL', 'self-managed',
                       $4, false, 'ORDERS_DB', $5)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("manual:{}", id.simple()))
        .bind(probe_id)
        .bind(due)
        .execute(&pool)
        .await?;
    }
    let before = Utc::now();
    let (status, work) = post_json(
        &router,
        "/probe/data-security/work",
        json!({
            "probeId": probe_id,
            "probeKey": probe_key,
            "probeCapabilities": ["dataSecurityScan"],
        }),
    )
    .await?;
    let after = Utc::now();
    assert_eq!(status, StatusCode::OK, "{work}");
    assert_eq!(work["stores"], json!([]));
    assert_set_aside(
        read_due(&pool, "DataStore", "nextContentScanAt", disabled_store).await?,
        before,
        after,
        "DataStore content scan",
    )?;
    let made_due = read_due(&pool, "DataStore", "nextContentScanAt", unscheduled_store)
        .await?
        .ok_or("unscheduled content-scan DataStore was not made due")?;
    assert!(
        made_due >= before - Duration::seconds(2) && made_due <= after + Duration::seconds(2),
        "expected unscheduled store stamped near now, got {made_due}"
    );

    // 2. NetworkDevice: with limit=1, 1 claimable is taken, 2nd claimable stays due, disabled due
    //    device is set aside, and a future-scheduled disabled device is untouched.
    let first_claimable = Uuid::new_v4();
    let second_claimable = Uuid::new_v4();
    let disabled_dev = Uuid::new_v4();
    let future_dev = Uuid::new_v4();
    let future_poll = Utc::now() + Duration::hours(2);
    for (id, enabled, due) in [
        (first_claimable, true, Utc::now() - Duration::minutes(20)),
        (second_claimable, true, Utc::now() - Duration::minutes(10)),
        (disabled_dev, false, old_due),
        (future_dev, false, future_poll),
    ] {
        sqlx::query(
            r#"INSERT INTO "NetworkDevice"
                 ("_id", "version", "projectId", "probeId", "name", "slug", "hostname",
                  "isPollingEnabled", "pollingIntervalInMinutes", "nextPollAt")
               VALUES ($1, 1, $2, $3, $4, $5, '10.0.0.1', $6, 5, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(probe_id)
        .bind(format!("sw-{}", id.simple()))
        .bind(format!("nd-{}", id.simple()))
        .bind(enabled)
        .bind(due)
        .execute(&pool)
        .await?;
    }
    let before = Utc::now();
    let (status, work) = post_json(
        &router,
        "/probe/network-device/list",
        json!({
            "probeId": probe_id,
            "probeKey": probe_key,
            "limit": 1,
            "probeCapabilities": ["networkDevicePing"],
        }),
    )
    .await?;
    let after = Utc::now();
    assert_eq!(status, StatusCode::OK, "{work}");
    assert_eq!(work["devices"].as_array().map(Vec::len), Some(1));
    assert_set_aside(
        read_due(&pool, "NetworkDevice", "nextPollAt", disabled_dev).await?,
        before,
        after,
        "NetworkDevice disabled",
    )?;
    let second_due = read_due(&pool, "NetworkDevice", "nextPollAt", second_claimable)
        .await?
        .ok_or("2nd claimable device missing due time")?;
    assert!(
        second_due <= after,
        "claimable device behind limit was set aside: {second_due}"
    );
    let future_due = read_due(&pool, "NetworkDevice", "nextPollAt", future_dev)
        .await?
        .ok_or("future NetworkDevice missing due time")?;
    assert!(
        (future_due - future_poll).abs() <= Duration::seconds(1),
        "future-scheduled NetworkDevice should not have moved: {future_due}"
    );
    Ok(())
}
