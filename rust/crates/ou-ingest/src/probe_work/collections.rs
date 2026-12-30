//! What a probe collects without an agent, and the connections that somebody has it test
//! (`POST /probe/{host,vmware,xcp-ng,storage-array,openstack}/work`).
//!
//! A collection is claimed when it is due (`planned.rs`). One with no due time is claimed only
//! while it was never tried (it has no status): the rest are halted - the login was refused, and
//! trying it again could lock the account - or not a probe's any more, until an edit makes them
//! due. An archived record is only hidden from the lists, and is collected as before. When a
//! record was last collected is written as its probe reports, not here.
//!
//! A connection test is handed out once, and the secrets it carried for its probe are wiped from
//! its row by the same statement, so none waits in the table for a report.

use super::planned::{
    as_json, row_and_beside, Planned, MAY_USE_THE_PROBE, USUAL_INTERVAL_IN_MINUTES,
};
use super::*;
use ou_monitor::probe_extras::pending_work_feature as feature;

/// The records that say themselves whether a probe or an agent collects them.
const COLLECTED_BY_PROBE: &str = r#"r."collectionMethod" = 'Probe'"#;

/// The credential profile of the host, or of the test of one, `r`, as JSON.
const ITS_PROFILE: &str = r#"(SELECT to_jsonb(cp) FROM "HostCredentialProfile" cp
                                WHERE cp."_id" = r."hostCredentialProfileId"
                                  AND cp."projectId" = r."projectId"
                                  AND cp."deletedAt" IS NULL)"#;

/// One kind of what probes collect without an agent.
pub(crate) struct CollectionKind {
    /// What its probe is told of when there is work of this kind.
    pub(crate) feature: &'static str,
    /// Where a probe says which records it is collecting.
    pub(crate) running_ids: &'static str,
    table: &'static str,
    /// Which of the records `r` a probe collects.
    is_by_probe: &'static str,
    /// What else is written of a record as it is handed out, with a comma after it.
    also_written: &'static str,
    /// The most that a probe collects at once.
    at_once: usize,
    /// The table of its connection tests, its column with when one was handed out, and the most
    /// that a probe is handed at once.
    tests: &'static str,
    handed_out_at: &'static str,
    tests_at_once: i64,
    /// The columns with secrets, of a test as of what a record is logged in to with.
    secrets: &'static [&'static str],
    /// Whether a credential profile holds what to log in with, and not the record itself.
    has_profiles: bool,
    /// Whether its probe reads the events of its pools too (`XcpNgProbeEvents.attachEventsJobs`).
    has_events: bool,
    /// What a job calls the record's id, its name, and the id of a test.
    id: &'static str,
    name: &'static str,
    test_ids: &'static [&'static str],
    /// Where a record or a test, the first, is reached, and what to log in with, from the second.
    connection: fn(&Value, &Value) -> Value,
    /// What else is told of a record: the job's name for it, and the column.
    also_told: &'static [(&'static str, &'static str)],
}

pub(crate) static HOSTS: CollectionKind = CollectionKind {
    feature: feature::HOST_COLLECTION,
    running_ids: "runningHostIds",
    table: "Host",
    is_by_probe: r#"r."collectionMethod" = 'Probe'
                   AND (r."collectionStatus" IS NULL
                        OR r."collectionStatus" <> ALL(ARRAY['AuthFailed', 'UntrustedIdentity', 'Paused']))"#,
    also_written: r#""collectionClaimedAt" = $4, "collectionClaimedByProbeId" = $1,"#,
    at_once: 16,
    tests: "HostConnectionTest",
    handed_out_at: "startedAt",
    tests_at_once: 5,
    secrets: &[
        "password",
        "sshPrivateKey",
        "sshPassphrase",
        "snmpCommunity",
        "snmpV3AuthKey",
        "snmpV3PrivKey",
    ],
    has_profiles: true,
    has_events: false,
    id: "hostId",
    name: "hostName",
    test_ids: &["hostConnectionTestId"],
    connection: host_connection,
    also_told: &[
        ("hostIdentifier", "hostIdentifier"),
        ("options", "collectionOptions"),
    ],
};

pub(crate) static VCENTERS: CollectionKind = CollectionKind {
    feature: feature::VMWARE,
    running_ids: "runningVMwareVCenterIds",
    table: "VMwareVCenter",
    is_by_probe: COLLECTED_BY_PROBE,
    also_written: "",
    at_once: 4,
    tests: "VMwareVCenterConnectionTest",
    handed_out_at: "claimedAt",
    tests_at_once: 4,
    secrets: &["vcenterPassword"],
    has_profiles: false,
    has_events: false,
    id: "vmwareVCenterId",
    name: "vcenterName",
    test_ids: &["vmwareVCenterConnectionTestId", "vmwareConnectionTestId"],
    connection: vcenter_connection,
    also_told: &[],
};

pub(crate) static XCP_NG: CollectionKind = CollectionKind {
    feature: feature::XCP_NG,
    running_ids: "runningXcpNgConnectionIds",
    table: "XcpNgConnection",
    is_by_probe: "TRUE",
    also_written: "",
    at_once: 4,
    tests: "XcpNgConnectionTest",
    handed_out_at: "claimedAt",
    tests_at_once: 4,
    secrets: &["password", "apiToken", "openMetricsSecret"],
    has_profiles: false,
    has_events: true,
    id: "xcpNgConnectionId",
    name: "connectionName",
    test_ids: &["xcpNgConnectionTestId"],
    connection: xcp_ng_connection,
    also_told: &[
        ("xapiPoolId", "xapiPoolId"),
        ("xapiMasterAddress", "xapiMasterAddress"),
        ("xapiPoolHosts", "xapiPoolHosts"),
        ("messageWatermark", "messageWatermark"),
    ],
};

pub(crate) static STORAGE_ARRAYS: CollectionKind = CollectionKind {
    feature: feature::STORAGE_ARRAY,
    running_ids: "runningStorageArrayConnectionIds",
    table: "StorageArrayConnection",
    is_by_probe: "TRUE",
    also_written: "",
    at_once: 2,
    tests: "StorageArrayConnectionTest",
    handed_out_at: "claimedAt",
    tests_at_once: 4,
    secrets: &["password"],
    has_profiles: false,
    has_events: false,
    id: "storageArrayConnectionId",
    name: "connectionName",
    test_ids: &["storageArrayConnectionTestId"],
    connection: storage_array_connection,
    also_told: &[],
};

pub(crate) static OPENSTACK_CLOUDS: CollectionKind = CollectionKind {
    feature: feature::OPENSTACK_WORK,
    running_ids: "runningOpenStackCloudIds",
    table: "OpenStackCloud",
    is_by_probe: COLLECTED_BY_PROBE,
    also_written: "",
    at_once: 4,
    tests: "OpenStackCloudConnectionTest",
    handed_out_at: "claimedAt",
    tests_at_once: 5,
    secrets: &["credentialSecret"],
    has_profiles: false,
    has_events: false,
    id: "openStackCloudId",
    name: "cloudName",
    test_ids: &[
        "openStackCloudConnectionTestId",
        "openStackConnectionTestId",
    ],
    connection: openstack_connection,
    also_told: &[("collectionOptions", "collectionOptions")],
};

/// The login that a probe is given stands both beside the address and in `credentials`.
fn host_connection(row: &Value, login: &Value) -> Value {
    // A host says how it is collected; a test, how it is reached.
    let told = |of_a_test: &str, of_a_host: &str| row.get(of_a_test).or_else(|| row.get(of_a_host));
    let mut job = json!({
        "protocol": told("protocol", "collectionProtocol"),
        "authMethod": login["authMethod"],
        "username": login["username"],
        "password": login["password"],
        "sshPrivateKey": login["sshPrivateKey"],
        "sshPassphrase": login["sshPassphrase"],
        "winRmDomain": login["winRmDomain"],
        "snmpCommunity": login["snmpCommunity"],
        "snmpV3SecurityLevel": login["snmpV3SecurityLevel"],
        "snmpV3AuthProtocol": login["snmpV3AuthProtocol"],
        "snmpV3AuthKey": login["snmpV3AuthKey"],
        "snmpV3PrivProtocol": login["snmpV3PrivProtocol"],
        "snmpV3PrivKey": login["snmpV3PrivKey"],
    });
    job["credentials"] = job.clone();
    job["address"] = json!(told("address", "collectionAddress"));
    job["port"] = json!(told("port", "collectionPort"));
    job["useTls"] = json!(told("useTls", "collectionUseTls") == Some(&Value::Bool(true)));
    job["trustedIdentityFingerprint"] = row["trustedIdentityFingerprint"].clone();
    job
}

fn vcenter_connection(_: &Value, login: &Value) -> Value {
    json!({
        "vcenterUrl": login["vcenterUrl"],
        "username": login["vcenterUsername"],
        "vcenterUsername": login["vcenterUsername"],
        "password": login["vcenterPassword"],
        "vcenterPassword": login["vcenterPassword"],
        "trustedCertificateFingerprint": login["trustedCertificateFingerprint"],
    })
}

fn xcp_ng_connection(_: &Value, login: &Value) -> Value {
    json!({
        "address": login["address"],
        "endpointUrl": login["address"],
        "connectionType": login["connectionType"],
        "username": login["username"],
        "password": login["password"],
        "apiToken": login["apiToken"],
        "openMetricsSecret": login["openMetricsSecret"],
        "trustedCertificateFingerprint": login["trustedCertificateFingerprint"],
    })
}

fn storage_array_connection(_: &Value, login: &Value) -> Value {
    json!({
        "address": login["address"],
        "managementUrl": login["address"],
        "storageSystem": login["storageSystem"],
        "username": login["username"],
        "password": login["password"],
        "trustedCertificateFingerprint": login["trustedCertificateFingerprint"],
    })
}

fn openstack_connection(_: &Value, login: &Value) -> Value {
    let text = |column: &str| login[column].as_str();
    let list = |column: &str| match &login[column] {
        Value::Array(entries) => Value::Array(entries.clone()),
        _ => json!([]),
    };
    let endpoint_interface = text("endpointInterface").filter(|name| !name.trim().is_empty());
    let mut job = json!({
        "authUrl": login["authUrl"],
        "credentialKind": login["credentialKind"],
        "applicationCredentialId": login["applicationCredentialId"],
        "keystoneUsername": login["keystoneUsername"],
        "credentialSecret": login["credentialSecret"],
        "userDomainName": login["userDomainName"],
        "projectName": login["projectName"],
        "projectDomainName": login["projectDomainName"],
        "endpointInterface": endpoint_interface.unwrap_or("public"),
        "collectionRegions": login["collectionRegions"],
        "regions": list("collectionRegions"),
        "trustedCertificateFingerprints": list("trustedCertificateFingerprints"),
    });
    if let Some(credential) = build_openstack_credential(
        text("credentialKind"),
        text("applicationCredentialId"),
        text("keystoneUsername"),
        text("credentialSecret"),
        text("userDomainName"),
        text("projectName"),
        text("projectDomainName"),
    ) {
        job["credential"] = credential;
    }
    if let Some(options) = merge_openstack_job_options(
        login.get("collectionOptions"),
        login.get("instanceMetricsOptions"),
    ) {
        job["options"] = options;
    }
    job
}

impl CollectionKind {
    fn planned(&self) -> Planned {
        Planned {
            table: self.table,
            is_its: format!(r#"r."collectionProbeId" = $1 AND {}"#, self.is_by_probe),
            is_new: r#"r."collectionStatus" IS NULL"#,
            next: "nextCollectionAt",
            interval: "collectionIntervalInMinutes",
            also_written: self.also_written,
            beside: if self.has_profiles {
                ITS_PROFILE.to_string()
            } else {
                as_json("r")
            },
            set_aside_sources: vec![(
                format!(r#""{}" r"#, self.table),
                r#"r."collectionProbeId" = $1"#.to_string(),
            )],
            set_aside_extra_joins: "",
            set_aside_is_probes_row: r#"r."collectionProbeId" = $1"#,
            set_aside_claimable_self: self.is_by_probe.to_string(),
        }
    }

    /// What a probe is told to collect.
    fn collection(&self, record: &Value, login: &Value) -> Value {
        let mut job = (self.connection)(record, login);
        for (field, column) in [
            ("id", "_id"),
            (self.id, "_id"),
            ("projectId", "projectId"),
            ("name", "name"),
            (self.name, "name"),
            ("settingsVersion", "collectionSettingsVersion"),
        ]
        .iter()
        .chain(self.also_told)
        {
            job[*field] = record[*column].clone();
        }
        let interval = record["collectionIntervalInMinutes"].as_i64();
        let interval = interval.unwrap_or(USUAL_INTERVAL_IN_MINUTES).max(1);
        job["collectionIntervalInMinutes"] = interval.into();
        job
    }

    /// What a probe is told to test: a record's connection, or one that is not saved yet.
    fn test(&self, test: &Value, login: &Value) -> Value {
        let mut job = (self.connection)(test, login);
        for field in ["id"].iter().chain(self.test_ids) {
            job[*field] = test["_id"].clone();
        }
        for field in ["projectId", self.id] {
            job[field] = test[field].clone();
        }
        job
    }

    /// The row that holds what a test `r` logs in with: a host's that types no secret of its own
    /// is run with its credential profile's.
    fn login_of_a_test(&self) -> String {
        let itself = as_json("r");
        if !self.has_profiles {
            return itself;
        }
        format!(
            r#"CASE WHEN r."hostCredentialProfileId" IS NOT NULL
                         AND CONCAT(r."password", r."sshPrivateKey", r."snmpCommunity",
                                    r."snmpV3AuthKey", r."snmpV3PrivKey") = ''
                    THEN {ITS_PROFILE} ELSE {itself} END"#
        )
    }
}

impl PgProbeWorkStore {
    /// The collections of a kind that are due for a probe which is `running` some already.
    pub(crate) async fn claim_collections(
        &self,
        kind: &CollectionKind,
        probe: Uuid,
        running: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let due = self
            .claim_due(&kind.planned(), probe, running, kind.at_once, now)
            .await?;
        let mut collections = Vec::with_capacity(due.len());
        let mut project_of = HashMap::new();
        for (record, mut login) in due {
            self.reveal_in(&mut login, kind.secrets);
            let collection = kind.collection(&record, &login);
            let id = |field: &str| collection[field].as_str().unwrap_or_default();
            if let Some(project) = parse_uuid(id("projectId")) {
                project_of.insert(id("id").to_string(), project);
            }
            collections.push(collection);
        }
        if kind.has_events && !collections.is_empty() {
            xcp_ng_events::attach_events_jobs_pg(&self.pool, &mut collections, &project_of, now)
                .await;
        }
        Ok(collections)
    }

    /// When the next collection of a kind is due for a probe which is `running` some already.
    pub(crate) async fn next_collection_at(
        &self,
        kind: &CollectionKind,
        probe: Uuid,
        running: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        self.next_due_at(&kind.planned(), probe, running, now).await
    }

    /// The connections of a kind that somebody waits for a probe to test, the first asked for
    /// first. The probe has each from here on, and with it the secrets that were typed for it.
    pub(crate) async fn claim_connection_tests(
        &self,
        kind: &CollectionKind,
        probe: Uuid,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let CollectionKind {
            tests: table,
            handed_out_at,
            ..
        } = kind;
        let (row, login) = (as_json("r"), kind.login_of_a_test());
        let wiped: String = kind
            .secrets
            .iter()
            .map(|column| format!(r#""{column}" = NULL, "#))
            .collect();
        let sql = format!(
            r#"WITH "pending" AS (
                 SELECT r.*
                 FROM "{table}" r
                 INNER JOIN "Probe" pr ON pr."_id" = $1
                 WHERE r."probeId" = $1
                   AND r."status" = 'Pending'
                   AND r."deletedAt" IS NULL
                   AND {MAY_USE_THE_PROBE}
                 ORDER BY r."createdAt" ASC
                 LIMIT $3
                 FOR NO KEY UPDATE OF r SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "{table}" AS r
                 SET {wiped}"status" = 'Running', "{handed_out_at}" = now(), "updatedAt" = now()
                 FROM "pending"
                 WHERE r."_id" = "pending"."_id"
                 RETURNING r."_id"
               )
               SELECT {row} AS "row", {login} AS "beside"
               FROM "pending" r
               INNER JOIN "claimed" ON "claimed"."_id" = r."_id"
               ORDER BY r."createdAt" ASC"#
        );
        let claimed = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(probe)
            .bind(self.is_billing_enabled)
            .bind(kind.tests_at_once)
            .fetch_all(&self.pool)
            .await?;
        let mut tests = Vec::with_capacity(claimed.len());
        for row in &claimed {
            let (test, mut login) = row_and_beside(row)?;
            if login.is_null() {
                let id = test["_id"].as_str().and_then(parse_uuid);
                self.fail_host_test_without_credentials(id).await?;
                continue;
            }
            self.reveal_in(&mut login, kind.secrets);
            tests.push(kind.test(&test, &login));
        }
        Ok(tests)
    }

    /// Fails a host connection test whose credential profile was deleted since it was asked for:
    /// its probe would have nothing to log in with.
    async fn fail_host_test_without_credentials(
        &self,
        test: Option<Uuid>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "HostConnectionTest"
               SET "status" = 'Failed',
                   "errorCode" = 'AuthenticationFailed',
                   "errorMessage" = 'Credentials for this test are missing or the credential profile was deleted.',
                   "completedAt" = now(),
                   "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(test)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Puts the secrets of `login` as they were typed in place of what is stored of them.
    fn reveal_in(&self, login: &mut Value, secrets: &[&str]) {
        for column in secrets {
            if let Some(secret) = login.get_mut(*column) {
                let typed = self.reveal_opt(secret.as_str().map(str::to_string));
                *secret = json!(typed);
            }
        }
    }
}
