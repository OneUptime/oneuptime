//! Every rule against what Node's answers: `node_rules.json` holds the inputs and the answers
//! of Node's `Types/DataSecurity` at `9d77202ce4e`, for each kind of store at its worst and for
//! stores of every other shape. Only the evidence of `stale-sensitive-data` is worded as it is now.

use crate::support::{at, TestResult};
use ou_domain_platform::data_security::checks::{
    check_of, evaluate_checks, CheckInput, CheckResult, DATA_SECURITY_CHECKS,
};
use ou_domain_platform::data_security::exposure::breach_law_table::{
    BreachCondition, BreachDataElement, BreachDeadlineStart, BreachDeadlineUnit, BreachLawFamily,
    BreachLawId, BreachPlace, BREACH_LAW_RULES,
};
use ou_domain_platform::data_security::grouping::{
    group_issues, CommonWords, GroupIssue, GroupStore,
};
use ou_domain_platform::data_security::kinds::{
    exposure_check_of, infer_environment, kind, ExposureCheck, DATA_STORE_KINDS,
};
use ou_domain_platform::data_security::posture::{exposure_of, Posture};
use ou_domain_platform::data_security::risk::{
    region_matches, residency_violations, risk_score, store_sensitivity, subject_countries,
    ResidencyRule, ResidencyStore, ResidencyViolation, RiskInput, Sensitivity, SensitivityFinding,
    Severity,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

fn node() -> TestResult<Value> {
    Ok(serde_json::from_str(include_str!("node_rules.json"))?)
}

fn list<'a>(value: &'a Value, key: &str) -> Vec<&'a Value> {
    value[key].as_array().into_iter().flatten().collect()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn violations(value: &Value) -> Vec<ResidencyViolation> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|found| ResidencyViolation {
            rule_name: text(&found["ruleName"]).to_string(),
            region: text(&found["region"]).to_string(),
        })
        .collect()
}

#[test]
fn every_check_is_nodes() -> TestResult {
    let node = node()?;
    let checks = list(&node, "checks");
    assert_eq!(checks.len(), DATA_SECURITY_CHECKS.len());
    for (check, theirs) in DATA_SECURITY_CHECKS.iter().zip(checks) {
        let severity = |of| check.severity_on(of).map(Severity::as_str);
        let ours = json!([
            check.id,
            check.group,
            check.title,
            {
                "Restricted": severity(Sensitivity::Restricted),
                "Confidential": severity(Sensitivity::Confidential),
                "Internal": severity(Sensitivity::Internal),
                "Public": severity(Sensitivity::Public),
            },
            check.requirements,
        ]);
        assert_eq!(&ours, theirs);
    }
    assert!(check_of("no-such-check").is_none());
    Ok(())
}

#[test]
fn a_store_is_judged_as_node_judges_it() -> TestResult {
    let node = node()?;
    let now = at("2026-12-17T08:00:00.000Z");
    let mut failures = 0;
    for case in list(&node, "cases") {
        let input = &case["input"];
        let posture = Posture::of(Some(&input["posture"]));
        let data_type_ids = strings(&input["dataTypeIds"]);
        let names: HashMap<String, String> = input["dataTypeNames"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(id, name)| (id.clone(), text(name).to_string()))
            .collect();
        let ours = evaluate_checks(
            &CheckInput {
                kind: text(&input["kind"]),
                environment: text(&input["environment"]),
                sensitivity: Sensitivity::parse(text(&input["sensitivity"])).unwrap_or_default(),
                data_type_ids: &data_type_ids,
                posture: &posture,
                is_public_by_design: input["isPublicByDesign"] == json!(true),
                has_owner: input["hasOwner"] == json!(true),
                last_activity_at: input["lastActivityAt"].as_str().map(at),
                reader_count: input["readerCount"]
                    .as_u64()
                    .and_then(|count| usize::try_from(count).ok()),
                is_every_reader_known: true,
                unused_reader_names: (!input["unusedReaderNames"].is_null())
                    .then(|| strings(&input["unusedReaderNames"])),
                is_every_use_known: true,
                copied_from_production_store_name: input["copiedFromProductionStoreName"].as_str(),
                unscrubbed_data_type_ids: strings(&input["unscrubbedDataTypeIds"]),
                data_type_names: &names,
                ai_providers_reached: strings(&input["aiProvidersReached"]),
                is_ai_data: input["isAiData"] == json!(true),
                residency_violations: violations(&input["residencyViolations"]),
                is_every_region_known: true,
                plaintext_password_fields: strings(&input["plaintextPasswordFields"]),
                new_personal_data_columns: input.get("newPersonalDataColumns").map(strings),
                now,
            },
            &HashSet::new(),
            &HashMap::new(),
        );
        let ours: Vec<Value> = ours
            .iter()
            .map(|found| match &found.result {
                CheckResult::Fail { evidence, .. } => {
                    failures += 1;
                    json!([
                        found.check.id,
                        evidence,
                        found.severity.map(Severity::as_str)
                    ])
                }
                CheckResult::Pass => json!(format!("{} Pass", found.check.id)),
                CheckResult::Unknown => json!(format!("{} Unknown", found.check.id)),
                CheckResult::NotApplicable => {
                    json!(format!("{} Not applicable", found.check.id))
                }
            })
            .collect();
        let mut expected = case["results"].clone();
        // Backups nobody could read are not backups that are there, as Node took them.
        if posture.is_null("backupsEnabled") {
            for result in expected.as_array_mut().into_iter().flatten() {
                if *result == json!("no-backups Pass") {
                    *result = json!("no-backups Unknown");
                }
            }
        }
        assert_eq!(json!(ours), expected, "{input}");
    }
    assert!(failures > 400, "{failures}");
    Ok(())
}

/// A production store of Restricted data, of which everything was read and nothing is wrong
/// but what `posture` says.
fn read_whole<'a>(
    kind: &'a str,
    posture: &'a Posture,
    names: &'a HashMap<String, String>,
) -> CheckInput<'a> {
    CheckInput {
        kind,
        environment: "Production",
        sensitivity: Sensitivity::Restricted,
        data_type_ids: &[],
        posture,
        is_public_by_design: false,
        has_owner: true,
        last_activity_at: None,
        reader_count: Some(0),
        is_every_reader_known: true,
        unused_reader_names: Some(Vec::new()),
        is_every_use_known: true,
        copied_from_production_store_name: None,
        unscrubbed_data_type_ids: Vec::new(),
        data_type_names: names,
        ai_providers_reached: Vec::new(),
        is_ai_data: false,
        residency_violations: Vec::new(),
        is_every_region_known: true,
        plaintext_password_fields: Vec::new(),
        new_personal_data_columns: None,
        now: at("2026-12-17T08:00:00.000Z"),
    }
}

/// What `check` finds in `input`.
fn found(check: &str, input: &CheckInput<'_>) -> Option<CheckResult> {
    evaluate_checks(input, &HashSet::new(), &HashMap::new())
        .into_iter()
        .find(|evaluated| evaluated.check.id == check)
        .map(|evaluated| evaluated.result)
}

#[test]
fn no_check_answers_from_what_could_not_be_read() {
    let posture = Posture::of(Some(&json!({
        "readAt": "2026-12-17T07:00:00.000Z",
        "publicRead": null, "publicWrite": null, "blockPublicAccess": null,
        "publicNetworkAccess": null, "openToAllAddresses": null,
        "anonymousRead": null, "anonymousWrite": null,
        "sharedWithExternal": null, "snapshotPublic": null, "snapshotSharedWith": null,
        "encryptedAtRest": null, "customerManagedKey": null,
        "encryptionInTransitEnforced": null, "minimumTlsVersion": null,
        "backupsEnabled": null, "backupRetentionDays": null, "pointInTimeRecovery": null,
        "deletionProtection": null, "versioning": null, "softDelete": null,
        "accessLogging": null, "sharedKeyAccess": null, "uniformAccess": null
    })));
    // What was found in the store, who owns it and what its telemetry holds are no part of its
    // configuration.
    let answered = [
        "secrets-stored",
        "card-security-codes-stored",
        "card-numbers-readable",
        "plaintext-passwords",
        "production-data-in-non-production",
        "new-personal-data-column",
        "no-owner",
        "sensitive-data-in-telemetry",
        "secrets-in-telemetry",
        "sensitive-data-to-ai",
        "sensitive-data-in-ai-store",
    ];
    let names = HashMap::new();
    let mut seen = HashSet::new();
    for info in DATA_STORE_KINDS {
        let mut input = read_whole(info.kind, &posture, &names);
        input.is_every_reader_known = false;
        input.is_every_use_known = false;
        input.is_every_region_known = false;
        for evaluated in evaluate_checks(&input, &HashSet::new(), &HashMap::new()) {
            seen.insert(evaluated.check.id);
            assert_eq!(
                evaluated.result != CheckResult::Unknown,
                answered.contains(&evaluated.check.id),
                "{} of {}: {:?}",
                evaluated.check.id,
                info.kind,
                evaluated.result
            );
        }
    }
    assert_eq!(seen.len(), DATA_SECURITY_CHECKS.len());
}

#[test]
fn a_part_of_who_can_reach_a_store_is_never_told_as_all_of_them() {
    let posture = Posture::default();
    let names = HashMap::new();
    let mut input = read_whole(kind::AWS_S3_BUCKET, &posture, &names);
    let many = |input: &CheckInput<'_>| found("many-readers", input);
    let unused = |input: &CheckInput<'_>| found("unused-access", input);
    let fails = |evidence: &str| {
        Some(CheckResult::Fail {
            evidence: evidence.to_string(),
            severity: None,
        })
    };
    assert_eq!(many(&input), Some(CheckResult::Pass));
    assert_eq!(unused(&input), Some(CheckResult::Pass));

    // Three were read, and there may be more.
    input.reader_count = Some(3);
    input.is_every_reader_known = false;
    assert_eq!(many(&input), Some(CheckResult::Unknown));
    assert_eq!(unused(&input), Some(CheckResult::Unknown));
    // More than there should be were read already.
    input.reader_count = Some(26);
    input.unused_reader_names = Some(vec!["old-app".to_string()]);
    assert_eq!(many(&input), fails("At least 26 identities can read it."));
    assert_eq!(
        unused(&input),
        fails("At least 1 identity not used in 90 days can reach it: old-app.")
    );

    // All of them were read, but not of each when it was last used.
    input.is_every_reader_known = true;
    input.is_every_use_known = false;
    input.unused_reader_names = Some(Vec::new());
    assert_eq!(many(&input), fails("26 identities can read it."));
    assert_eq!(unused(&input), Some(CheckResult::Unknown));
}

#[test]
fn a_store_is_as_exposed_as_node_says() -> TestResult {
    let node = node()?;
    for case in list(&node, "exposures") {
        let posture = Posture::of(Some(&case[1]));
        assert_eq!(
            exposure_of(&posture, Some(text(&case[0]))),
            text(&case[2]),
            "{case}"
        );
    }
    for case in list(&node, "exposureChecks") {
        let ours = match exposure_check_of(text(&case[0])) {
            ExposureCheck::CloudApi => "CloudApi",
            ExposureCheck::Endpoint => "Endpoint",
            ExposureCheck::HeldByOneUptime => "HeldByOneUptime",
            ExposureCheck::None => "None",
        };
        assert_eq!(ours, text(&case[1]), "{case}");
    }
    Ok(())
}

#[test]
fn an_issue_weighs_what_node_says() -> TestResult {
    for case in list(&node()?, "risks") {
        let input = &case[0];
        // No check gives an issue a severity below Low: Node's own score of one is not a number.
        let Some(severity) = Severity::parse(text(&input["severity"])) else {
            assert!(case[1].is_null(), "{case}");
            continue;
        };
        let ours = risk_score(RiskInput {
            severity,
            exposure: text(&input["exposure"]),
            estimated_records: input["estimatedRecords"].as_f64().map(|count| count as i64),
            has_recent_security_activity: input["hasRecentSecurityActivity"] == json!(true),
            is_production: input["isProduction"] == json!(true),
        });
        assert_eq!(
            (json!(ours.score), &ours.factors),
            (case[1].clone(), &case[2]),
            "{input}"
        );
    }
    Ok(())
}

#[test]
fn what_is_found_in_a_store_makes_it_as_sensitive_as_node_says() -> TestResult {
    let node = node()?;
    for case in list(&node, "sensitivities") {
        let findings: Vec<SensitivityFinding> = case[0]
            .as_array()
            .into_iter()
            .flatten()
            .map(|finding| SensitivityFinding {
                data_type_id: text(&finding["dataTypeId"]).to_string(),
                confidence: text(&finding["confidence"]).to_string(),
                custom_sensitivity: Sensitivity::parse(text(&finding["customSensitivity"])),
                custom_category: finding["customCategory"].as_str().map(str::to_string),
            })
            .collect();
        let ours = store_sensitivity(&findings);
        assert_eq!(
            json!([
                ours.sensitivity.as_str(),
                ours.data_type_ids,
                ours.data_categories
            ]),
            json!([case[1], case[2], case[3]]),
            "{}",
            case[0]
        );
    }
    for case in list(&node, "countries") {
        assert_eq!(
            subject_countries(&[text(&case[0]).to_string()]),
            strings(&case[1]),
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn names_and_regions_are_read_as_node_reads_them() -> TestResult {
    let node = node()?;
    for case in list(&node, "environments") {
        let tags = case[1].as_object().cloned().unwrap_or_default();
        assert_eq!(
            infer_environment(text(&case[0]), &tags),
            text(&case[2]),
            "{case}"
        );
    }
    for case in list(&node, "regions") {
        assert_eq!(
            json!(region_matches(text(&case[0]), text(&case[1]))),
            case[2],
            "{case}"
        );
    }
    for case in list(&node, "residency") {
        let rules: Vec<ResidencyRule> = case[0]
            .as_array()
            .into_iter()
            .flatten()
            .map(|rule| ResidencyRule {
                name: text(&rule["name"]).to_string(),
                data_categories: strings(&rule["dataCategories"]),
                subject_countries: strings(&rule["subjectCountries"]),
                allowed_regions: strings(&rule["allowedRegions"]),
            })
            .collect();
        let store = ResidencyStore {
            region: case[1]["region"].as_str().map(str::to_string),
            replication_regions: strings(&case[1]["replicationRegions"]),
            data_categories: strings(&case[1]["dataCategories"]),
            subject_countries: strings(&case[1]["subjectCountries"]),
        };
        assert_eq!(
            residency_violations(&rules, &store),
            violations(&case[2]),
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn issues_are_grouped_as_node_groups_them() -> TestResult {
    let some = |value: &Value| value.as_str().map(str::to_string);
    let mut grouped = 0;
    for case in list(&node()?, "groups") {
        let stores: Vec<GroupStore> = case[0]
            .as_array()
            .into_iter()
            .flatten()
            .map(|store| GroupStore {
                id: text(&store["id"]).to_string(),
                name: text(&store["name"]).to_string(),
                kind: some(&store["kind"]),
                provider: some(&store["provider"]),
                region: some(&store["region"]),
                account_number: some(&store["accountNumber"]),
                tags: store["tags"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(key, value)| (key.clone(), text(value).to_string()))
                    .collect(),
                managed_as_code: some(&store["managedAsCode"]),
                creator: some(&store["creator"]),
            })
            .collect();
        let issues: Vec<GroupIssue> = case[1]
            .as_array()
            .into_iter()
            .flatten()
            .map(|issue| GroupIssue {
                id: text(&issue["id"]).to_string(),
                check_id: text(&issue["checkId"]).to_string(),
                data_store_id: text(&issue["dataStoreId"]).to_string(),
                group_key: some(&issue["groupKey"]),
            })
            .collect();
        let ours: Vec<Value> = group_issues(&issues, &stores, &CommonWords::default())
            .into_iter()
            .map(|draft| {
                json!([
                    draft.key,
                    draft.facts.to_json(),
                    draft.issue_ids,
                    draft.data_store_ids
                ])
            })
            .collect();
        grouped += ours.len();
        assert_eq!(json!(ours), case[2]);
    }
    assert!(grouped > 20, "{grouped}");
    Ok(())
}

#[test]
fn breach_law_table_enums_roundtrip_and_rules_are_well_formed() {
    let mut place_codes = HashSet::new();
    for place in BreachPlace::ALL {
        let code = place.as_str();
        assert!(place_codes.insert(code), "duplicate place code {code}");
        assert_eq!(BreachPlace::parse(code), Some(place));
        assert!(!place.words().is_empty());
        assert!(!place.choice().is_empty());
    }
    assert_eq!(BreachPlace::parse("NO-SUCH-PLACE"), None);

    let mut element_codes = HashSet::new();
    for element in BreachDataElement::ALL {
        let code = element.as_str();
        assert!(element_codes.insert(code), "duplicate element code {code}");
        assert_eq!(BreachDataElement::parse(code), Some(element));
        assert!(!element.words().is_empty());
        let _ = element.data_types();
    }
    assert_eq!(BreachDataElement::parse("NoSuchElement"), None);

    let mut condition_codes = HashSet::new();
    for cond in BreachCondition::ALL {
        let code = cond.as_str();
        assert!(condition_codes.insert(code), "duplicate condition {code}");
        assert_eq!(BreachCondition::parse(code), Some(cond));
        assert!(!cond.words().is_empty());
    }
    assert_eq!(BreachCondition::parse("NoSuchCondition"), None);

    for unit in BreachDeadlineUnit::ALL {
        assert_eq!(BreachDeadlineUnit::parse(unit.as_str()), Some(unit));
    }
    assert_eq!(BreachDeadlineUnit::parse("Decades"), None);

    for start in BreachDeadlineStart::ALL {
        assert_eq!(BreachDeadlineStart::parse(start.as_str()), Some(start));
    }
    assert_eq!(BreachDeadlineStart::parse("Never"), None);

    let mut family_codes = HashSet::new();
    for family in BreachLawFamily::ALL {
        let code = family.as_str();
        assert!(family_codes.insert(code), "duplicate family {code}");
        assert_eq!(BreachLawFamily::parse(code), Some(family));
    }
    assert_eq!(BreachLawFamily::parse("NoSuchFamily"), None);

    let mut id_codes = HashSet::new();
    for id in BreachLawId::ALL {
        let code = id.as_str();
        assert!(id_codes.insert(code), "duplicate id {code}");
        assert_eq!(BreachLawId::parse(code), Some(id));
    }
    assert_eq!(BreachLawId::parse("no-such-id"), None);

    assert_eq!(BREACH_LAW_RULES.len(), BreachLawId::ALL.len());
    for rule in &BREACH_LAW_RULES {
        assert!(!rule.law.is_empty());
        assert!(!rule.provision.is_empty());
        assert!(!rule.data_elements.is_empty());
        assert_eq!(BreachLawId::parse(rule.id.as_str()), Some(rule.id));
        assert_eq!(
            BreachLawFamily::parse(rule.family.as_str()),
            Some(rule.family)
        );
    }
}
