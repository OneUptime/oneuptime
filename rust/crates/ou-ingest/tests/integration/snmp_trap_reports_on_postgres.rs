//! What a probe reports of its SNMP trap receiver, and who can read which part of it (#17352).

use super::probe_work_claims_on_postgres::{insert_project, post_json, TestResult};
use super::snmp_trap_users_on_postgres::{fleet, Fallible, Fleet};
use axum::http::StatusCode;
use ou_cache::testing::each_server_cache;
use serde_json::{json, Value};
use uuid::Uuid;

const FIRST: &str = "2026-12-24T09:00:00.000Z";
const LAST: &str = "2026-12-24T10:00:00.000Z";

/// Traps of `user_name` that a probe refused from `address`.
fn refused(address: &str, reason: &str, user_name: &str, count: u64) -> Value {
    json!({
        "sourceAddress": address, "reason": reason, "userName": user_name, "count": count,
        "firstSeenAt": FIRST, "lastSeenAt": LAST,
    })
}

/// What is kept of `refusal` when it came from `devices`.
fn from(mut refusal: Value, devices: &[&String]) -> Value {
    refusal["deviceIds"] = json!(devices);
    refusal
}

impl Fleet {
    async fn report(&self, report: &Value, replica: Option<&str>) -> Fallible<(StatusCode, Value)> {
        let sent = json!({
            "probeId": self.probe_id,
            "probeKey": self.probe_key,
            "snmpTrapReceiver": report,
            "probeInstanceId": replica,
        });
        post_json(&self.router, "/probe/snmp-trap/receiver", sent).await
    }

    /// The report on the probe, which everyone reads who can read the probe.
    async fn on_the_probe(&self) -> Result<Value, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT "snmpTrapReceiver" FROM "Probe" WHERE "_id" = $1"#)
            .bind(self.probe_id)
            .fetch_one(&self.pool)
            .await
    }

    /// Has the database count from now on how often the report on the probe is written: the
    /// probe's row is written for its heartbeat too.
    async fn count_writes(&self) -> Result<(), sqlx::Error> {
        sqlx::raw_sql(
            r#"CREATE TABLE "ReportWrite" ("at" timestamptz DEFAULT now());
               CREATE FUNCTION "countReportWrite"() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN INSERT INTO "ReportWrite" DEFAULT VALUES; RETURN NULL; END $$;
               CREATE TRIGGER "reportWritten" AFTER UPDATE OF "snmpTrapReceiver" ON "Probe"
                 FOR EACH ROW EXECUTE FUNCTION "countReportWrite"()"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn writes(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ReportWrite""#)
            .fetch_one(&self.pool)
            .await
    }

    /// What a project can read of the traps that a global probe refused.
    async fn share_of(&self, project_id: Uuid) -> Result<Option<Value>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "refusals" FROM "GlobalProbeSnmpTrapReport"
               WHERE "projectId" = $1 AND "probeId" = $2"#,
        )
        .bind(project_id)
        .bind(self.probe_id)
        .fetch_optional(&self.pool)
        .await
    }
}

#[tokio::test]
async fn a_projects_probe_keeps_each_refused_trap_with_the_devices_it_came_from() -> TestResult {
    let Some((_db, fleet)) = fleet().await? else {
        return Ok(());
    };
    let more = json!({ "otherAddresses": "10.4.0.2; 2001:DB8:0::4" });
    let core = fleet.device("10.4.0.1", more).await?;
    let twin = fleet.device("10.4.0.2", json!({})).await?;
    let named = fleet.device("localhost", json!({})).await?;
    let mut twins = [&core, &twin];
    twins.sort();
    let mut report = json!({
        "isEnabled": true, "port": 162, "engineId": "0x80:00:1f:88:04", "userCount": 3,
        "lastReceivedAt": LAST,
        "closedPorts": [
            { "receiver": "syslog", "protocol": "udp", "port": 514, "listenError": "EACCES" },
        ],
        "refusals": [
            refused("10.4.0.2", "wrongDigest", "core", 7),
            refused("2001:db8::4", "unknownUser", "nobody", 1),
            refused("127.0.0.1", "notInTimeWindow", "core", 2),
            refused("::1", "notInTimeWindow", "core", 2),
            refused("198.51.100.9", "unknownUser", "", 1),
        ],
        "ofALaterRelease": 1,
    });
    // Which device it was is not the probe's to say.
    report["refusals"][4]["deviceIds"] = json!([core]);
    fleet.count_writes().await?;
    let (status, answer) = fleet.report(&report, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["isReportKept"], json!(true));

    let mut kept = fleet.on_the_probe().await?;
    let refusals: Vec<Value> = kept["refusals"]
        .take()
        .as_array()
        .cloned()
        .ok_or("refusals")?;
    let mut expected = report.clone();
    expected["engineId"] = json!("80001F8804");
    expected["refusals"] = Value::Null;
    expected
        .as_object_mut()
        .ok_or("report")?
        .remove("ofALaterRelease");
    assert_eq!(kept, expected);
    assert_eq!(refusals.len(), 5);
    assert_eq!(
        refusals[0],
        from(refused("10.4.0.2", "wrongDigest", "core", 7), &twins)
    );
    assert_eq!(
        refusals[1],
        from(refused("2001:db8::4", "unknownUser", "nobody", 1), &[&core])
    );
    // The name leads to one of the two at least.
    let of_name = refusals[2..4]
        .iter()
        .filter(|refusal| refusal["deviceIds"] == json!([named]));
    assert!(of_name.count() >= 1, "{refusals:?}");
    assert_eq!(refusals[4], refused("198.51.100.9", "unknownUser", "", 1));

    // A report comes every 30 seconds, and most say what the last one did.
    fleet.report(&report, None).await?;
    assert_eq!(fleet.writes().await?, 1);

    let (status, answer) = fleet.report(&json!({ "port": 162 }), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        answer
            .to_string()
            .contains("snmpTrapReceiver must be an object with isEnabled true or false"),
        "{answer}"
    );
    assert_eq!(fleet.writes().await?, 1);

    let (_, answer) = fleet
        .report(&json!({ "isEnabled": false, "port": 162 }), None)
        .await?;
    assert_eq!(answer["users"], json!([]));
    let kept = fleet.on_the_probe().await?;
    assert_eq!(kept, json!({ "isEnabled": false, "refusals": [] }));
    Ok(())
}

/// A global probe is shared by projects that know nothing of each other: none may read the
/// addresses, the user names or the devices of another, nor that another has a user of a name.
#[tokio::test]
async fn a_global_probe_tells_a_project_of_its_own_refused_traps_only() -> TestResult {
    let Some((_db, fleet)) = fleet().await? else {
        return Ok(());
    };
    let (ours, theirs) = (fleet.project_id, insert_project(&fleet.pool).await?);
    sqlx::query(r#"UPDATE "Probe" SET "isGlobalProbe" = true, "projectId" = NULL"#)
        .execute(&fleet.pool)
        .await?;
    let login = json!({
        "snmpVersion": "V3", "snmpV3SecurityLevel": "authNoPriv", "snmpV3Username": "core",
        "snmpV3AuthProtocol": "SHA", "snmpV3AuthKey": "an-auth-key",
    });
    let our_device = fleet.device("10.5.0.1", login).await?;
    let their_device = fleet
        .device("10.5.0.2", json!({ "projectId": theirs }))
        .await?;
    for project in [ours, theirs] {
        fleet
            .device("10.5.0.3", json!({ "projectId": project }))
            .await?;
    }

    let mut report = json!({
        "isEnabled": true, "port": 162, "listenError": "EACCES", "engineId": "80001F8804",
        "userCount": 1, "lastReceivedAt": LAST,
        "refusals": [
            refused("10.5.0.1", "wrongDigest", "core", 4),
            refused("10.5.0.2", "wrongDigest", "core", 5),
            refused("10.5.0.2", "unknownUser", "core", 1),
            refused("10.5.0.3", "wrongDigest", "core", 6),
            refused("198.51.100.9", "unknownUser", "scanner", 9),
        ],
    });
    let (_, answer) = fleet.report(&report, None).await?;
    assert_eq!(answer["isReportKept"], json!(true));
    let shared = json!({
        "isEnabled": true, "port": 162, "listenError": "EACCES", "engineId": "80001F8804",
        "refusals": [],
    });
    assert_eq!(fleet.on_the_probe().await?, shared);
    let of_ours = from(
        refused("10.5.0.1", "wrongDigest", "core", 4),
        &[&our_device],
    );
    assert_eq!(fleet.share_of(ours).await?, Some(json!([of_ours])));
    let of_theirs = from(
        refused("10.5.0.2", "unknownUser", "core", 6),
        &[&their_device],
    );
    assert_eq!(fleet.share_of(theirs).await?, Some(json!([of_theirs])));

    // Their device has the right login now.
    report["refusals"] = json!([refused("10.5.0.1", "wrongDigest", "core", 8)]);
    fleet.report(&report, None).await?;
    let of_ours = from(
        refused("10.5.0.1", "wrongDigest", "core", 8),
        &[&our_device],
    );
    assert_eq!(fleet.share_of(ours).await?, Some(json!([of_ours])));
    assert_eq!(fleet.share_of(theirs).await?, None);
    assert_eq!(fleet.on_the_probe().await?, shared);
    Ok(())
}

/// Each trap reaches one replica of a probe, so that each reports only what it saw. A server
/// without Valkey puts them together as one with it does (#20961).
#[tokio::test]
async fn the_replicas_of_a_probe_are_reported_together() -> TestResult {
    for cache in each_server_cache().await? {
        let Some((_db, fleet)) = fleet().await? else {
            return Ok(());
        };
        let fleet = fleet.with_cache(cache);
        let mut report = json!({
            "isEnabled": true, "port": 162, "userCount": 0,
            "refusals": [refused("10.6.0.1", "unknownUser", "core", 3)],
        });
        fleet.report(&report, Some("replica-1")).await?;
        report["refusals"][0]["count"] = json!(4);
        report["listenError"] = json!("EADDRINUSE");
        fleet.report(&report, Some("replica-2")).await?;
        let mut together = report.clone();
        together["refusals"][0]["count"] = json!(7);
        assert_eq!(fleet.on_the_probe().await?, together);

        // One of them is switched off.
        let off = json!({ "isEnabled": false, "refusals": [] });
        let (_, answer) = fleet.report(&off, Some("replica-1")).await?;
        assert_eq!(answer["users"], json!([]));
        assert_eq!(fleet.on_the_probe().await?, report);
    }
    Ok(())
}
