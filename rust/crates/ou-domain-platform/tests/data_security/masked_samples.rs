//! The masked samples of a project's findings: once **Keep Masked Samples** is off none is left,
//! whatever found them and whichever scan runs at that moment (#20586).

use crate::cloud_responses::MockObjReader;
use crate::found_lately::{stores, CUSTOMERS};
use crate::support::{Harness, TestResult};
use chrono::Utc;
use ou_db_pg::{find_table, InteractionProps};
use ou_domain_platform::data_security::content_scan::findings::{record_content_scan, ScanOf};
use ou_domain_platform::data_security::content_scan::object_store::sample_object_store;
use ou_domain_platform::data_security::content_scan::setup::{scan_setup, ScanSetup};
use ou_domain_platform::data_security::jobs::EMPTY_MASKED_SAMPLES_JOB;
use serde_json::{json, Value};
use uuid::Uuid;

/// What a scan that starts now is told to look for, and to keep.
async fn setup(h: &Harness) -> TestResult<ScanSetup> {
    let secret = h.deps.service.encryption_secret();
    Ok(scan_setup(&h.pool, h.project, secret, Utc::now()).await?)
}

/// The end of a scan of `store` that started with `setup`: it found emails and cards.
async fn scanned(h: &Harness, store: Uuid, setup: &ScanSetup) -> TestResult {
    let bucket = MockObjReader::with_file("people.csv", CUSTOMERS);
    let result = sample_object_store(&bucket, &[], None, setup).await;
    let now = Utc::now();
    let scan = ScanOf {
        project_id: h.project,
        data_store_id: store,
        started_at: now,
        probe_id: None,
    };
    let written = record_content_scan(&h.deps.service, &h.pool, scan, setup, &result, now).await?;
    assert_eq!(written, 2);
    Ok(())
}

/// Saves the project's settings with `data`, as somebody does who may.
async fn save(h: &Harness, data: Value) -> TestResult {
    let settings = find_table("DataSecuritySetting").ok_or("no such table")?;
    let mut data = data.as_object().cloned().unwrap_or_default();
    let (service, root) = (&h.deps.service, InteractionProps::root());
    let id: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "DataSecuritySetting" WHERE "projectId" = $1"#)
            .bind(h.project)
            .fetch_optional(&h.pool)
            .await?;
    match id {
        Some(id) => {
            service
                .update_one_by_id(settings, id, data, None, &root)
                .await?;
        }
        None => {
            data.insert("projectId".to_string(), json!(h.project));
            service.create(settings, data, &root, Vec::new()).await?;
        }
    }
    Ok(())
}

/// How many of the project's findings have samples, and how many have none.
async fn with_and_without(h: &Harness) -> TestResult<(i64, i64)> {
    Ok(sqlx::query_as(
        r#"SELECT count(*) FILTER (WHERE jsonb_array_length("maskedSamples") > 0),
                  count(*) FILTER (WHERE "maskedSamples" = '[]' AND "matchCount" > 0)
           FROM "DataStoreFinding" WHERE "projectId" = $1"#,
    )
    .bind(h.project)
    .fetch_one(&h.pool)
    .await?)
}

/// The findings of all projects but for their samples.
const THE_REST: &str = r#"SELECT to_jsonb(finding) - 'maskedSamples' AS "finding"
                          FROM "DataStoreFinding" AS finding ORDER BY "_id""#;

#[tokio::test]
async fn turned_off_every_finding_of_the_project_is_emptied_of_them() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let [shop, old] = stores(&h).await?;
    let on = setup(&h).await?;
    for store in [shop, old] {
        scanned(&h, store, &on).await?;
    }
    // Nothing scans one of the stores any more, somebody deleted a finding, and there is another
    // project.
    let (other, elsewhere) = (Uuid::new_v4(), Uuid::new_v4());
    for statement in [
        format!(r#"UPDATE "DataStore" SET "isArchived" = true WHERE "_id" = '{old}'"#),
        format!(
            r#"UPDATE "DataStoreFinding" SET "deletedAt" = now()
               WHERE "dataStoreId" = '{old}' AND "dataTypeId" = 'email-address'"#
        ),
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ('{other}', 1, 'Other', 'other')"#
        ),
        format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
               VALUES ('{elsewhere}', 1, '{other}', 'other', 'other', 'PostgreSQL')"#
        ),
        format!(
            r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                                               "dataTypeId", "location", "maskedSamples")
               VALUES (1, '{other}', '{elsewhere}', 'email', 'email-address', 'email', '["a***"]')"#
        ),
    ] {
        h.run(&[&statement]).await?;
    }
    assert_eq!(with_and_without(&h).await?, (4, 0));
    let the_rest = h.read(THE_REST).await?;

    // The job is tried until it is done.
    save(&h, json!({ "keepMaskedSamples": false })).await?;
    let jobs = r#"SELECT "max_attempts", "payload"->'data' AS "data" FROM "ou_jobs"
                  WHERE "payload"->>'jobName' = 'DataSecurity:EmptyMaskedSamples'"#;
    assert_eq!(
        h.read(jobs).await?,
        [json!({ "max_attempts": i32::MAX, "data": { "projectId": h.project } })]
    );
    assert_eq!(h.run_waiting(EMPTY_MASKED_SAMPLES_JOB).await?, 1);
    assert_eq!(with_and_without(&h).await?, (0, 4));
    assert_eq!(h.read(THE_REST).await?, the_rest);
    let others =
        r#"SELECT "maskedSamples" FROM "DataStoreFinding" WHERE "projectId" <> '{project}'"#;
    assert_eq!(
        h.read(others).await?,
        [json!({ "maskedSamples": ["a***"] })]
    );

    // From the next scan of its store on, a finding has samples again once they are kept again.
    scanned(&h, shop, &setup(&h).await?).await?;
    assert_eq!(with_and_without(&h).await?, (0, 4));
    save(&h, json!({ "keepMaskedSamples": true })).await?;
    assert_eq!(with_and_without(&h).await?, (0, 4));
    scanned(&h, shop, &setup(&h).await?).await?;
    assert_eq!(with_and_without(&h).await?, (2, 2));
    Ok(())
}

#[tokio::test]
async fn a_scan_that_started_before_they_were_turned_off_keeps_none() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let [known, new] = stores(&h).await?;
    let on = setup(&h).await?;
    scanned(&h, known, &on).await?;
    save(&h, json!({ "keepMaskedSamples": false })).await?;
    assert_eq!(h.run_waiting(EMPTY_MASKED_SAMPLES_JOB).await?, 1);
    for store in [known, new] {
        scanned(&h, store, &on).await?;
    }
    assert_eq!(with_and_without(&h).await?, (0, 4));
    Ok(())
}

#[tokio::test]
async fn only_a_save_that_turns_them_off_has_the_findings_emptied() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    save(&h, json!({})).await?;
    for (settings, empties) in [
        (json!({ "keepMaskedSamples": true }), 0),
        (json!({ "maxObjectsPerScan": 100 }), 0),
        (json!({ "keepMaskedSamples": false }), 1),
        (json!({ "maxObjectsPerScan": 200 }), 0),
    ] {
        // Saved into the settings the project has, and as its first.
        save(&h, settings.clone()).await?;
        let of_update = h.run_waiting(EMPTY_MASKED_SAMPLES_JOB).await?;
        assert_eq!(of_update, empties, "{settings}");
        h.run(&[r#"DELETE FROM "DataSecuritySetting""#]).await?;
        save(&h, settings.clone()).await?;
        let of_create = h.run_waiting(EMPTY_MASKED_SAMPLES_JOB).await?;
        assert_eq!(of_create, empties, "{settings}");
    }
    Ok(())
}

#[tokio::test]
async fn what_the_releases_before_left_behind_is_emptied_with_the_update() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let [first, _] = stores(&h).await?;
    scanned(&h, first, &setup(&h).await?).await?;
    let migration = include_str!(
        "../../../ou-db-pg/migrations/1809358580000-EmptyWhatProjectsKeepNoLonger.sql"
    );
    let (asset, check) = (Uuid::new_v4(), Uuid::new_v4());
    for statement in [
        format!(
            r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name")
               VALUES ('{asset}', 1, '{{project}}', '{first}', 'public.orders', 'orders')"#
        ),
        format!(
            r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataAssetId", "name",
                                        "checkType", "failingRowsSample")
               VALUES ('{check}', 1, '{{project}}', '{asset}', 'Ids', 'Not Null', '[{{"id": null}}]')"#
        ),
    ] {
        h.run(&[&statement]).await?;
    }
    let failing_rows = r#"SELECT "failingRowsSample" FROM "DataCheck""#;
    let kept = [json!({ "failingRowsSample": [{ "id": null }] })];

    // A project that keeps both, and one that keeps neither.
    for (switch, found, rows) in [
        ("true", (2, 0), kept),
        ("false", (0, 2), [json!({ "failingRowsSample": null })]),
    ] {
        for (settings, column) in [
            ("DataSecuritySetting", "keepMaskedSamples"),
            ("DataObservabilitySetting", "keepFailingRows"),
        ] {
            let statement = format!(
                r#"INSERT INTO "{settings}" ("version", "projectId", "{column}")
                   VALUES (1, '{{project}}', {switch})
                   ON CONFLICT ("projectId") DO UPDATE SET "{column}" = EXCLUDED."{column}""#
            );
            h.run(&[&statement]).await?;
        }
        sqlx::raw_sql(migration).execute(&h.pool).await?;
        assert_eq!(with_and_without(&h).await?, found, "{switch}");
        assert_eq!(h.read(failing_rows).await?, rows, "{switch}");
    }
    Ok(())
}
