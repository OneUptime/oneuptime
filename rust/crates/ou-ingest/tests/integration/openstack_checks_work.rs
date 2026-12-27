//! The checks of an OpenStack cloud that are handed to a probe: which credential goes with one,
//! and where to (#17990).

use axum::http::StatusCode;
use axum::Router;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use uuid::Uuid;

use crate::probe_work_claims_on_postgres::{
    insert_probe, insert_project, post_json, setup_pg, test_secret, TestResult,
};

const KEYSTONE: &str = "https://keystone.example.com:5000";
const MOVED: &str = "Enter the credential again: a saved credential is only sent to the Keystone it was entered for.";
const OTHER_PROBE: &str = "Enter the credential again: a saved credential is only sent through the probe it was entered for.";
const GONE: &str = "Give these checks a credential: the one this cloud is collected with is gone, or goes through another probe.";
const NO_ADDRESS: &str = "Give these checks Keystone's address and a credential: this cloud no longer has a probe that collects it.";

type Fallible<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// A cloud that a probe collects, with its checks, and another probe of the project.
struct Site {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    router: Router,
    probe: Uuid,
    other_probe: Uuid,
    cloud: Uuid,
    check: Uuid,
}

impl Site {
    /// The cloud, and both checks with a credential of their own that was entered for it. `None`
    /// to skip.
    async fn new() -> Fallible<Option<Self>> {
        let Some((database, pool, _, _, router)) = setup_pg().await? else {
            return Ok(None);
        };
        let project = insert_project(&pool).await?;
        let probe = insert_probe(&pool, Some(project), "key-of-the-first", false).await?;
        let other_probe = insert_probe(&pool, Some(project), "key-of-the-other", false).await?;
        let (cloud, check) = (Uuid::new_v4(), Uuid::new_v4());
        let site = Self {
            _database: database,
            pool,
            router,
            probe,
            other_probe,
            cloud,
            check,
        };
        let of_the_project = json!({ "version": 1, "projectId": project });
        let columns = json!({
            "_id": cloud, "name": "Berlin", "slug": cloud, "collectionMethod": "Probe",
            "collectionProbeId": probe, "authUrl": KEYSTONE, "endpointInterface": "internal",
            "collectionRegions": ["RegionOne"], "credentialKind": "applicationCredential",
            "applicationCredentialId": "the-clouds", "isCredentialSet": true,
            "credentialSecret": ou_crypto::encrypt("the-clouds-secret", &test_secret()),
        });
        insert_record(&site.pool, "OpenStackCloud", &of_the_project, columns).await?;
        let columns = json!({
            "_id": check, "openStackCloudId": cloud, "isApiCheckEnabled": true,
            "isLifecycleCheckEnabled": true, "lifecycleProjectName": "canary",
            "credentialKind": "password", "keystoneUsername": "checks",
            "credentialProjectName": "canary", "isCredentialSet": true,
            "credentialSecret": ou_crypto::encrypt("the-checks-secret", &test_secret()),
            "credentialBinding": {
                "endpointKey": "keystone.example.com:5000", "probeId": probe,
                "trustedCertificateFingerprints": [],
            },
        });
        insert_record(&site.pool, "OpenStackCloudCheck", &of_the_project, columns).await?;
        Ok(Some(site))
    }

    /// Changes columns of a record as they are saved, and makes both checks due.
    async fn set(&self, table: &str, id: Uuid, columns: Value) -> TestResult {
        let names = names_of(&columns);
        let sql = format!(
            r#"UPDATE "{table}" SET ({names}) = (
                 SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $2))
               WHERE "_id" = $1"#
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).bind(columns);
        query.execute(&self.pool).await?;
        self.make_due().await
    }

    async fn make_due(&self) -> TestResult {
        sqlx::query(
            r#"UPDATE "OpenStackCloudCheck"
               SET "nextApiCheckAt" = NULL, "nextLifecycleCheckAt" = NULL, "checkError" = NULL"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// What the probe is handed: its API checks, and its lifecycle checks.
    async fn asked_by(&self, probe: Uuid) -> Fallible<(Vec<Value>, Vec<Value>)> {
        let key = if probe == self.probe {
            "key-of-the-first"
        } else {
            "key-of-the-other"
        };
        let body = json!({ "probeId": probe, "probeKey": key });
        let (status, mut work) =
            post_json(&self.router, "/probe/openstack/checks/work", body).await?;
        assert_eq!(status, StatusCode::OK, "{work}");
        let mut jobs = |kind: &str| match work[kind].take() {
            Value::Array(jobs) => jobs,
            other => vec![other],
        };
        Ok((jobs("apiChecks"), jobs("lifecycleChecks")))
    }

    /// What the check's page says of it.
    async fn error(&self) -> Fallible<Option<String>> {
        let sql = r#"SELECT "checkError" FROM "OpenStackCloudCheck" WHERE "_id" = $1"#;
        let error = sqlx::query_scalar(sql).bind(self.check);
        Ok(error.fetch_one(&self.pool).await?)
    }
}

/// Saves a record of `table` with `columns`, and with those that it shares with others.
pub(super) async fn insert_record(
    pool: &PgPool,
    table: &str,
    shared: &Value,
    mut columns: Value,
) -> TestResult {
    if let (Some(columns), Some(shared)) = (columns.as_object_mut(), shared.as_object()) {
        columns.extend(shared.clone());
    }
    let names = names_of(&columns);
    let sql = format!(
        r#"INSERT INTO "{table}" ({names})
           SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    );
    let query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(columns);
    query.execute(pool).await?;
    Ok(())
}

fn names_of(columns: &Value) -> String {
    let names = columns.as_object().into_iter().flat_map(Map::keys);
    let names: Vec<String> = names.map(|name| format!(r#""{name}""#)).collect();
    names.join(", ")
}

/// The one job in `jobs`, as where it connects and with what.
fn connection(jobs: &[Value]) -> Value {
    let job = match jobs {
        [job] => job,
        _ => return json!(jobs),
    };
    json!([
        job["authUrl"],
        job["endpointInterface"],
        job["regions"],
        job["trustedCertificateFingerprints"],
        job["credential"],
    ])
}

/// A check's own credential is sent only to the Keystone, through the probe and to the
/// certificates that it was entered for. When the cloud's connection changes, the check waits for
/// its credential, and its page says so.
#[tokio::test]
async fn a_checks_own_credential_goes_only_where_it_was_entered_for() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let own = json!({
        "kind": "password", "username": "checks", "password": "the-checks-secret",
        "userDomainName": "Default", "projectName": "canary", "projectDomainName": "Default",
    });
    let expected = json!([KEYSTONE, "internal", ["RegionOne"], [], own]);
    let (api, lifecycle) = site.asked_by(site.probe).await?;
    assert_eq!(connection(&api), expected);
    assert_eq!(connection(&lifecycle), expected);
    assert_eq!(site.error().await?, None);

    let certificate = ["AB"; 32].join(":");
    for (change, before, asked_by, reason) in [
        (
            json!({ "authUrl": "https://elsewhere.example.com" }),
            json!({ "authUrl": KEYSTONE }),
            site.probe,
            MOVED,
        ),
        (
            json!({ "collectionProbeId": site.other_probe }),
            json!({ "collectionProbeId": site.probe }),
            site.other_probe,
            OTHER_PROBE,
        ),
        (
            json!({ "trustedCertificateFingerprints": [certificate] }),
            json!({ "trustedCertificateFingerprints": [] }),
            site.probe,
            "Enter the credential again: a saved credential is only sent to the certificates that were trusted when it was entered.",
        ),
        (
            json!({ "collectionMethod": "Agent", "authUrl": "https://elsewhere.example.com" }),
            json!({ "collectionMethod": "Probe", "authUrl": KEYSTONE }),
            site.probe,
            NO_ADDRESS,
        ),
    ] {
        site.set("OpenStackCloud", site.cloud, change.clone()).await?;
        let handed_out = site.asked_by(asked_by).await?;
        assert_eq!(handed_out, (Vec::new(), Vec::new()), "{change}");
        assert_eq!(site.error().await?.as_deref(), Some(reason), "{change}");
        site.set("OpenStackCloud", site.cloud, before).await?;
    }

    // Nothing is lost: as the cloud was, the checks go on.
    let (api, lifecycle) = site.asked_by(site.probe).await?;
    assert_eq!(
        (connection(&api), connection(&lifecycle)),
        (expected.clone(), expected)
    );
    Ok(())
}

/// The checks go to a probe that their project may choose, as the collection of their cloud does:
/// one of its own, or, on a server that does not bill its projects, one of the instance's
/// (#18924).
#[tokio::test]
async fn a_check_goes_only_to_a_probe_that_its_project_may_choose() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let other_project = insert_project(&site.pool).await?;
    for (project, is_shared, handed_out) in [(Some(other_project), false, 0), (None, true, 1)] {
        sqlx::query(
            r#"UPDATE "Probe" SET "projectId" = $2, "isGlobalProbe" = $3 WHERE "_id" = $1"#,
        )
        .bind(site.probe)
        .bind(project)
        .bind(is_shared)
        .execute(&site.pool)
        .await?;
        let (api, lifecycle) = site.asked_by(site.probe).await?;
        assert_eq!((api.len(), lifecycle.len()), (handed_out, handed_out));
    }
    Ok(())
}

/// The cloud's credential goes only where the cloud is collected from, through the probe that
/// collects it, and never to the check that writes.
#[tokio::test]
async fn the_clouds_credential_goes_only_over_the_clouds_own_connection() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let fingerprint = ["CD"; 32].join(":");
    let without = json!({
        "isCredentialSet": false, "credentialSecret": null, "credentialBinding": null,
        // What is left of a connection of its own counts only with an address.
        "endpointInterface": "admin", "regions": ["Other"],
        "trustedCertificateFingerprints": [fingerprint],
    });
    site.set("OpenStackCloudCheck", site.check, without).await?;
    let (api, lifecycle) = site.asked_by(site.probe).await?;
    let clouds = json!({
        "kind": "applicationCredential", "id": "the-clouds", "secret": "the-clouds-secret",
    });
    assert_eq!(
        connection(&api),
        json!([KEYSTONE, "internal", ["RegionOne"], [], clouds])
    );
    assert_eq!(lifecycle, Vec::<Value>::new());
    assert_eq!(
        site.error().await?.as_deref(),
        Some("Give the lifecycle check a credential of its own.")
    );

    for (own, asked_by) in [
        (json!({ "authUrl": KEYSTONE }), site.probe),
        (
            json!({ "authUrl": null, "probeId": site.other_probe }),
            site.other_probe,
        ),
    ] {
        let only_api = json!({ "isLifecycleCheckEnabled": false });
        site.set("OpenStackCloudCheck", site.check, only_api)
            .await?;
        site.set("OpenStackCloudCheck", site.check, own.clone())
            .await?;
        let handed_out = site.asked_by(asked_by).await?;
        assert_eq!(handed_out, (Vec::new(), Vec::new()), "{own}");
        assert_eq!(site.error().await?.as_deref(), Some(GONE), "{own}");
    }
    Ok(())
}

/// A check with no regions set is of every region that the catalog names when it runs, whichever
/// it last found, and what was handed out is no check of the cloud before its probe has reported
/// it.
#[tokio::test]
async fn a_check_that_is_handed_out_has_not_checked_anything_yet() -> TestResult {
    let Some(site) = Site::new().await? else {
        return Ok(());
    };
    let every_region = json!({ "collectionRegions": [] });
    site.set("OpenStackCloud", site.cloud, every_region).await?;
    let records = json!({
        "apiCheckResult": { "regionNames": ["RegionTwo"] },
        "lifecycleRecords": { "RegionTwo": { "regionName": "RegionTwo" }, "": {} },
        "isLifecycleCheckEnabled": false, "isSweepPending": true,
    });
    site.set("OpenStackCloudCheck", site.check, records).await?;
    let (api, lifecycle) = site.asked_by(site.probe).await?;
    assert_eq!(api[0]["regions"], json!([]));
    assert_eq!(lifecycle[0]["regions"], json!([]));
    // Switched off, it only clears up.
    assert_eq!(lifecycle[0]["isSweepOnly"], true);

    let (has_checked, may_have_left_something, is_due): (bool, bool, bool) = sqlx::query_as(
        r#"SELECT "lastApiCheckAt" IS NOT NULL, "lastLifecycleCheckAt" IS NOT NULL,
                  LEAST("nextApiCheckAt", "nextLifecycleCheckAt") <= NOW()
           FROM "OpenStackCloudCheck" WHERE "_id" = $1"#,
    )
    .bind(site.check)
    .fetch_one(&site.pool)
    .await?;
    assert_eq!(
        (has_checked, may_have_left_something, is_due),
        (false, true, false)
    );

    // Results that an earlier server kept in another form stop nothing.
    let former = json!({ "lifecycleRecords": [] });
    site.set("OpenStackCloudCheck", site.check, former).await?;
    let (_, lifecycle) = site.asked_by(site.probe).await?;
    assert_eq!(lifecycle[0]["regions"], json!([]));
    Ok(())
}
