//! What a custom probe reports of its scan of a database OneUptime cannot reach (#17693),
//! recorded as a scan of OneUptime's own: its findings, the issues they open, when the next scan
//! comes, and nothing at all once scanning is turned off.

use crate::support::{texts, Harness, TestResult};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::testing::Outage;
use ou_domain_platform::data_security::content_scan::probe_scan::record_probe_scan;
use ou_domain_platform::data_security::content_scan::runner::ScanOutcome;
use ou_domain_platform::data_security::data_type_proposal::{
    read_data_type_proposal_plan, DataTypeDraftVariant,
};
use ou_domain_platform::data_security::data_type_proving::{shadow_key, start_proving};
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::data_security::jobs::EVALUATE_PROJECT_JOB;
use serde_json::{json, Value};
use uuid::Uuid;

const FINDINGS: &str = r#"SELECT "_id", "findingKey", "location", "locationKind", "dataTypeName",
    "sensitivity", "confidence", "matchCount", "valueCount", "matchPercent", "maskedSamples",
    "isSuppressed", "suppressedReason" FROM "DataStoreFinding" WHERE "deletedAt" IS NULL
    ORDER BY "findingKey""#;
const SCANS: &str = r#"SELECT "dataStoreId", "probeId", "kind", "status", "errorMessage",
    "objectsRead", "rowsRead", "findingsFound" FROM "DataSecurityScan" ORDER BY "createdAt""#;

/// A project whose databases only its own probe reaches.
struct Office {
    h: Harness,
    probe: Uuid,
}

impl Office {
    async fn open() -> TestResult<Option<Self>> {
        let Some(h) = Harness::start().await? else {
            return Ok(None);
        };
        let office = Self {
            h,
            probe: Uuid::new_v4(),
        };
        office.probe_named(office.probe, "Office").await?;
        Ok(Some(office))
    }

    async fn probe_named(&self, id: Uuid, name: &str) -> TestResult {
        self.h
            .run(&[&format!(
                r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion")
                   VALUES ('{id}', 1, '{{project}}', '{name}', '{id}', 'key-{id}', '18.8.0')"#
            )])
            .await
    }

    /// A database of `kind` that the probe scans.
    async fn store(&self, kind: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        self.h
            .run(&[&format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "provider", "scanProbeId", "probeConnectionVariable")
                   VALUES ('{id}', 1, '{{project}}', 'Orders', 'manual:{id}', '{kind}', 'self-managed',
                           '{}', 'ORDERS_DATABASE')"#,
                self.probe
            )])
            .await?;
        Ok(id)
    }

    async fn report(&self, store: Uuid, what: &str, value: Value) -> TestResult<ScanOutcome> {
        let started_at = Utc::now() - Duration::minutes(2);
        let mut report = json!({
            "dataStoreId": store.to_string(),
            "startedAt": started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        });
        report[what] = value;
        let service = &self.h.deps.service;
        Ok(record_probe_scan(&self.h.pool, service, self.probe, &report).await?)
    }

    /// Everything kept on `store`'s own record.
    async fn record(&self, store: Uuid) -> TestResult<Value> {
        let rows = self
            .h
            .read(&format!(
                r#"SELECT * FROM "DataStore" WHERE "_id" = '{store}'"#
            ))
            .await?;
        Ok(rows.into_iter().next().ok_or("no such store")?)
    }

    /// How long from now `store`'s next scan is, in whole hours.
    async fn next_scan_in_hours(&self, store: Uuid) -> TestResult<i64> {
        let record = self.record(store).await?;
        let next = record["nextContentScanAt"].as_str().ok_or("no next scan")?;
        let next = DateTime::parse_from_rfc3339(next)?.with_timezone(&Utc);
        Ok((next - Utc::now() + Duration::minutes(5)).num_hours())
    }
}

/// What the Rust probe writes of a column that held `data_type`.
fn column(location: &str, data_type: &str, matches: u64, sample: &str) -> Value {
    json!({
        "location": location,
        "locationKind": "Column",
        "classifications": [{
            "dataTypeId": data_type, "matchCount": matches, "testValueCount": 0,
            "confidence": "High", "maskedSamples": [sample], "distinctValues": matches,
            "distinctValuesCapped": false, "matchRatio": 0.8, "valueCount": 50,
            "valuesWithMatch": 40, "isFreeText": false, "nameHinted": true, "foundByName": false,
        }],
    })
}

/// What the Rust probe writes of a scan that found `locations`.
fn scan(locations: &[Value]) -> Value {
    json!({
        "locations": locations,
        "readLog": ["public.customers", "public.payments"],
        "objectsRead": 2, "rowsRead": 100, "bytesRead": 4096, "warnings": [], "fingerprints": {},
        "plaintextPasswordFields": [], "estimatedRecords": 100, "isComplete": true,
        "unplacedFields": [],
    })
}

fn cards_and_emails() -> Value {
    scan(&[
        column(
            "public.payments.card",
            "credit-card-number",
            40,
            "**** 9805",
        ),
        column(
            "public.customers.email",
            "email-address",
            40,
            "a***@example.com",
        ),
    ])
}

const FOUND: ScanOutcome = ScanOutcome::Read {
    tables: 2,
    findings: 2,
};

#[tokio::test]
async fn what_a_probe_finds_opens_issues_as_a_scan_of_oneuptimes_own_does() -> TestResult {
    let Some(office) = Office::open().await? else {
        return Ok(());
    };
    let store = office.store("PostgreSQL").await?;
    let outcome = office.report(store, "result", cards_and_emails()).await?;
    assert_eq!(outcome, FOUND);

    let findings = office.h.read(FINDINGS).await?;
    assert_eq!(
        texts(&findings, "findingKey"),
        [
            "credit-card-number|public.payments.card",
            "email-address|public.customers.email"
        ]
    );
    let card = &findings[0];
    assert_eq!(card["locationKind"], "Column");
    assert_eq!(card["sensitivity"], "Restricted", "{card}");
    assert_eq!(card["confidence"], "High");
    assert_eq!(
        (&card["matchCount"], &card["matchPercent"]),
        (&json!(40), &json!(80))
    );
    assert_eq!(card["maskedSamples"], json!(["**** 9805"]));

    let scans = office.h.read(SCANS).await?;
    assert_eq!(
        scans,
        [json!({
            "dataStoreId": store.to_string(), "probeId": office.probe.to_string(),
            "kind": "Content", "status": "Succeeded", "errorMessage": null,
            "objectsRead": 2, "rowsRead": 100, "findingsFound": 2,
        })]
    );

    // The project is judged on it, by the job the scan queues.
    let jobs = office.h.take_jobs().await?;
    assert!(
        jobs.iter().any(|(name, data)| name == EVALUATE_PROJECT_JOB
            && data["projectId"] == office.h.project.to_string()),
        "{jobs:?}"
    );
    evaluate_project(&office.h.deps, office.h.project, Utc::now()).await?;
    let record = office.record(store).await?;
    assert_eq!(record["contentScanStatus"], "Succeeded");
    assert_eq!(record["sensitivity"], "Restricted");
    assert_eq!(record["findingCount"], 2);
    let open = record["openIssueCount"].as_i64();
    assert!(open.is_some_and(|open| open > 0), "{record}");
    Ok(())
}

#[tokio::test]
async fn a_finding_an_earlier_server_kept_is_updated_and_a_hidden_one_stays_hidden() -> TestResult {
    let Some(office) = Office::open().await? else {
        return Ok(());
    };
    let store = office.store("PostgreSQL").await?;
    let (card, email) = (Uuid::new_v4(), Uuid::new_v4());
    office
        .h
        .run(&[&format!(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId", "findingKey",
                   "dataTypeId", "location", "confidence", "matchCount", "isSuppressed", "suppressedReason",
                   "firstSeenAt", "lastSeenAt")
               VALUES ('{card}', 1, '{{project}}', '{store}', 'credit-card-number|public.payments.card',
                       'credit-card-number', 'public.payments.card', 'Medium', 3, false, NULL,
                       now() - interval '9 days', now() - interval '1 day'),
                      ('{email}', 1, '{{project}}', '{store}', 'email-address|public.customers.email',
                       'email-address', 'public.customers.email', 'High', 7, true, 'Made-up addresses',
                       now() - interval '9 days', now() - interval '1 day')"#
        )])
        .await?;
    assert_eq!(
        office.report(store, "result", cards_and_emails()).await?,
        FOUND
    );
    let findings = office.h.read(FINDINGS).await?;
    assert_eq!(
        texts(&findings, "_id"),
        [card.to_string(), email.to_string()]
    );
    assert_eq!(findings[0]["matchCount"], 40);
    assert_eq!(findings[0]["confidence"], "High");
    assert_eq!(findings[1]["matchCount"], 40);
    assert_eq!(findings[1]["isSuppressed"], true);
    assert_eq!(findings[1]["suppressedReason"], "Made-up addresses");
    evaluate_project(&office.h.deps, office.h.project, Utc::now()).await?;
    let record = office.record(store).await?;
    assert_eq!(record["dataTypeIds"], json!(["credit-card-number"]));
    Ok(())
}

#[tokio::test]
async fn the_next_scan_comes_after_the_projects_interval_and_sooner_after_a_failed_one(
) -> TestResult {
    let Some(office) = Office::open().await? else {
        return Ok(());
    };
    let store = office.store("PostgreSQL").await?;
    let setting = r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "contentScanIntervalInHours")
                     VALUES (1, '{project}', 48)"#;
    office.h.run(&[setting]).await?;
    office.report(store, "result", cards_and_emails()).await?;
    assert_eq!(office.next_scan_in_hours(store).await?, 48);

    // One that could not run is tried again after six hours, and says why.
    let why = "The login \"reader\" was refused.";
    let outcome = office.report(store, "error", json!(why)).await?;
    assert_eq!(outcome, ScanOutcome::NotRead(why.to_string()));
    assert_eq!(office.next_scan_in_hours(store).await?, 6);
    let scans = office.h.read(SCANS).await?;
    let last = scans.last().ok_or("no scan")?;
    assert_eq!(
        (&last["status"], &last["errorMessage"]),
        (&json!("Failed"), &json!(why))
    );
    assert_eq!(office.record(store).await?["contentScanStatus"], "Failed");
    // What was found before is still known.
    assert_eq!(office.h.read(FINDINGS).await?.len(), 2);

    // Or after the project's interval, where that is shorter.
    office
        .h
        .run(&[r#"UPDATE "DataSecuritySetting" SET "contentScanIntervalInHours" = 2"#])
        .await?;
    office.report(store, "error", json!(why)).await?;
    assert_eq!(office.next_scan_in_hours(store).await?, 2);
    Ok(())
}

#[tokio::test]
async fn a_scan_that_arrives_after_scanning_was_turned_off_leaves_nothing_behind() -> TestResult {
    let Some(office) = Office::open().await? else {
        return Ok(());
    };
    let another = Uuid::new_v4();
    office.probe_named(another, "Warehouse").await?;
    let setting = r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "isContentScanEnabled")
                     VALUES (1, '{project}', true)"#;
    office.h.run(&[setting]).await?;
    let another_probe = format!(r#""DataStore" SET "scanProbeId" = '{another}'"#);
    for (change, undone) in [
        (r#""DataStore" SET "isContentScanEnabled" = false"#, None),
        (r#""DataStore" SET "isArchived" = true"#, None),
        (r#""DataStore" SET "deletedAt" = now()"#, None),
        (another_probe.as_str(), None),
        (
            r#""DataSecuritySetting" SET "isContentScanEnabled" = false"#,
            Some(r#""DataSecuritySetting" SET "isContentScanEnabled" = true"#),
        ),
        (
            r#""Project" SET "isBlocked" = true"#,
            Some(r#""Project" SET "isBlocked" = false"#),
        ),
    ] {
        let store = office.store("PostgreSQL").await?;
        office.h.run(&[&format!("UPDATE {change}")]).await?;
        let before = office.record(store).await?;
        for (what, value) in [
            ("result", cards_and_emails()),
            ("error", json!("The login was refused.")),
        ] {
            let outcome = office.report(store, what, value).await?;
            assert_eq!(outcome, ScanOutcome::NotScanned, "{change}: {what}");
        }
        assert_eq!(office.record(store).await?, before, "{change}");
        assert!(office.h.read(FINDINGS).await?.is_empty(), "{change}");
        assert!(office.h.read(SCANS).await?.is_empty(), "{change}");
        assert!(office.h.take_jobs().await?.is_empty(), "{change}");
        if let Some(undone) = undone {
            office.h.run(&[&format!("UPDATE {undone}")]).await?;
        }
    }

    // What is no scan leaves nothing behind either.
    let store = office.store("PostgreSQL").await?;
    let before = office.record(store).await?;
    for (what, value) in [("result", json!("read")), ("nothing", json!(1))] {
        let outcome = office.report(store, what, value).await?;
        assert_eq!(outcome, ScanOutcome::NotScanned, "{what}");
    }
    assert_eq!(office.record(store).await?, before);
    Ok(())
}

#[tokio::test]
async fn a_scan_stopped_at_its_limits_says_so_and_goes_on_there_next_time() -> TestResult {
    let Some(office) = Office::open().await? else {
        return Ok(());
    };
    let store = office.store("PostgreSQL").await?;
    let mut stopped = cards_and_emails();
    stopped["isComplete"] = json!(false);
    stopped["plaintextPasswordFields"] = json!(["public.users.password"]);
    stopped["nextState"] = json!({
        "resumeAt": "public.orders",
        "model": { "resumeAt": "public.customers", "more": 1 },
        "part": { "passed": 1, "all": 3 },
        "fingerprint": "made up",
    });
    assert_eq!(office.report(store, "result", stopped).await?, FOUND);
    let record = office.record(store).await?;
    assert_eq!(record["contentScanStatus"], "Partly succeeded");
    let mut state = record["contentScanState"].clone();
    let rounds = state.as_object_mut().and_then(|it| it.remove("rounds"));
    assert_eq!(
        state,
        json!({
            "resumeAt": "public.orders",
            "model": { "resumeAt": "public.customers" },
            "plaintextPasswordFields": ["public.users.password"],
        })
    );
    // It read one of three tables, so the round that it began goes on.
    let rounds = rounds.ok_or("no rounds")?;
    assert_eq!(rounds["passed"], 1);
    assert_eq!(rounds["whole"], json!([]));
    Ok(())
}

#[tokio::test]
async fn a_database_holds_the_records_of_all_the_scans_that_get_around_it() -> TestResult {
    let Some(office) = Office::open().await? else {
        return Ok(());
    };
    let store = office.store("PostgreSQL").await?;
    // An older probe, whose scans these are first and once in between, says how many there are in
    // what it read, and not where.
    for (read, records) in [
        (Value::Null, 100),
        (json!({ "public.users": 900, "public.logs": 0 }), 900),
        (Value::Null, 100),
        (
            json!({ "public.orders": 40.4, "": -1, "public.carts": "7" }),
            940,
        ),
        (json!({ "public.users": 800 }), 840),
    ] {
        let mut stopped = cards_and_emails();
        if !read.is_null() {
            stopped["isComplete"] = json!(false);
            stopped["sensitiveRecords"] = read.clone();
            stopped["nextState"] = json!({
                "resumeAt": "public.orders", "part": { "passed": 1, "all": 3 },
            });
        }
        assert_eq!(office.report(store, "result", stopped).await?, FOUND);
        let record = office.record(store).await?;
        assert_eq!(record["estimatedRecords"], records, "{read}");
    }

    // One that reads all of it says all it holds.
    let mut whole = cards_and_emails();
    whole["sensitiveRecords"] = json!({ "public.orders": 45 });
    assert_eq!(office.report(store, "result", whole).await?, FOUND);
    assert_eq!(office.record(store).await?["estimatedRecords"], 45);
    Ok(())
}

#[tokio::test]
async fn a_finding_that_could_not_be_saved_is_looked_for_again_by_the_next_scan() -> TestResult {
    let Some(office) = Office::open().await? else {
        return Ok(());
    };
    let store = office.store("PostgreSQL").await?;
    let mut read = cards_and_emails();
    read["plaintextPasswordFields"] = json!(["public.users.password"]);
    read["nextState"] = json!({ "model": { "resumeAt": "public.customers" } });

    let outage = Outage::of_writes(&office.h.pool, &["DataStoreFinding"]).await?;
    let outcome = office.report(store, "result", read.clone()).await?;
    outage.end(&office.h.pool).await?;
    assert!(
        matches!(outcome, ScanOutcome::Read { findings: 0, .. }),
        "{outcome:?}"
    );
    let record = office.record(store).await?;
    assert_eq!(record["contentScanStatus"], "Partly succeeded");
    // The next scan starts where this one did.
    assert_eq!(
        record["contentScanState"],
        json!({ "plaintextPasswordFields": ["public.users.password"] })
    );
    let scans = office
        .h
        .read(r#"SELECT "warnings" FROM "DataSecurityScan""#)
        .await?;
    let warnings: Vec<String> = serde_json::from_value(scans[0]["warnings"].clone())?;
    assert_eq!(
        warnings,
        ["Could not save 2 of this scan's findings; the next scan looks for them again."]
    );
    // The store's page knows the sentence, and says it in the reader's language.
    let known = ou_testkit::ScanWarnings::read()?;
    assert!(known.unknown(&warnings).is_empty());

    assert_eq!(office.report(store, "result", read).await?, FOUND);
    let record = office.record(store).await?;
    assert_eq!(record["contentScanStatus"], "Succeeded");
    assert_eq!(
        record["contentScanState"]["model"]["resumeAt"],
        "public.customers"
    );
    assert_eq!(office.h.read(FINDINGS).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_search_cluster_says_how_exposed_it_is_and_a_database_does_not() -> TestResult {
    let Some(office) = Office::open().await? else {
        return Ok(());
    };
    let mut read = scan(&[]);
    read["posture"] = json!({
        "readAt": "2020-01-01T00:00:00.000Z", "readFrom": "Internet", "anonymousRead": true,
        "publicRead": true, "encryptionInTransitEnforced": false,
        "unknowableFacts": ["publicRead", "publicNetworkAccess"],
    });
    let cluster = office.store("Elasticsearch").await?;
    let database = office.store("PostgreSQL").await?;
    for store in [cluster, database] {
        let outcome = office.report(store, "result", read.clone()).await?;
        assert!(matches!(outcome, ScanOutcome::Read { .. }), "{outcome:?}");
    }
    let cluster = office.record(cluster).await?;
    let posture = &cluster["posture"];
    assert_eq!(posture["readFrom"], "Network", "{posture}");
    assert_eq!(posture["anonymousRead"], true);
    assert_eq!(posture["encryptionInTransitEnforced"], false);
    // From inside the customer's network nobody sees whether the internet reaches it.
    assert_ne!(posture["publicRead"], true, "{posture}");
    // Its page says when that was read: in this scan.
    assert!(cluster["contentScannedAt"].is_string(), "{cluster}");
    assert_eq!(cluster["configurationReadAt"], cluster["contentScannedAt"]);
    let database = office.record(database).await?;
    assert_eq!(database["posture"], Value::Null);
    assert_eq!(database["configurationReadAt"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn a_data_type_on_trial_is_counted_on_a_probes_scan() -> TestResult {
    let Some(office) = Office::open().await? else {
        return Ok(());
    };
    let (store, other) = (
        office.store("PostgreSQL").await?,
        office.store("PostgreSQL").await?,
    );
    let field = |store: Uuid| {
        json!({
            "dataStoreId": store.to_string(), "storeName": "Orders", "storeKind": "PostgreSQL",
            "location": "public.policies.number", "locationKind": "Column", "shapes": [],
            "valueCount": 50,
        })
    };
    let draft = json!({
        "name": "Policy number", "description": "A policy.", "category": "Contact and identity",
        "sensitivity": "Confidential", "pattern": "\\bPL-\\d{6}\\b", "ignoreCase": false,
        "keywords": ["policy"], "requiresKeyword": false, "nameHints": ["policy number"],
        "validator": "None",
    });
    let until = (Utc::now() + Duration::days(3)).to_rfc3339();
    let plan = read_data_type_proposal_plan(Some(&json!({
        "groupKey": "policy", "skeleton": "AA-999999", "words": ["policy"],
        "fields": [field(store), field(other)], "fieldCount": 2, "storeCount": 2, "shapes": [],
        "draft": draft, "narrowed": draft, "reason": "", "provingSince": Utc::now().to_rfc3339(),
        "provingUntil": until,
    })))
    .ok_or("the plan was not read")?;
    let trial = start_proving(&office.h.deps.service, office.h.project, &plan)
        .await?
        .ok_or("no trial")?;
    let counted = json!({
        "fields": 1, "values": 50, "matched": 45,
        "matchedFields": { "public.policies.number": { "values": 50, "matched": 45 } },
    });
    let mut read = scan(&[]);
    read["shadowCounts"] = json!({
        shadow_key(trial, DataTypeDraftVariant::AsDrafted): counted,
        shadow_key(trial, DataTypeDraftVariant::Narrowed): counted,
        shadow_key(Uuid::new_v4(), DataTypeDraftVariant::AsDrafted): counted,
    });
    office.report(store, "result", read).await?;
    let trials = office
        .h
        .read(r#"SELECT "status", "result" FROM "DataSecurityAiProposal""#)
        .await?;
    assert_eq!(trials[0]["status"], "Proving");
    let counted = trials[0]["result"]["stores"]
        .as_object()
        .ok_or("nothing was counted")?;
    assert_eq!(counted.len(), 1, "{counted:?}");
    assert!(counted.contains_key(&store.to_string()), "{counted:?}");
    Ok(())
}
