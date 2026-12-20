//! An exposure's assessment as facts (`exposureAssessmentFacts` of Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityAiInput.ts` at `9d77202ce4e`, #10377).
//!
//! OneUptime AI writes up an exposure's assessment - what it means, the notices, an internal
//! summary - from what plain code worked out ([`AssessmentView`]): the store, its exposure
//! issues, the window, whether reads were logged and who could read it, whose data it was, the
//! secrets found in it by type and place, where a person said the people live, and every breach
//! law of the table with whether it may apply, its deadline and what a person still checks. Never
//! a value, a sample, a record or a secret's value, and never who can reach the store by name:
//! the readers are counted. Every text a cloud or a person wrote is cleaned and held to a length
//! ([`customer_text`]). The page shows the same facts, and says which parts of a write-up were
//! written over facts that changed since.

use super::compliance_fact_list::{AiComplianceFacts, ComplianceFactList};
use super::data::Data;
use super::input::{
    customer_text, data_type_names, effective_sensitivity, Marks, StoreRecord,
    MAX_FINDING_LOCATION_LENGTH, MAX_ISSUE_VALUE_LENGTH, MAX_WORD_LENGTH,
};
use crate::data_security::cloud_region_country::cloud_region_location;
use crate::data_security::compliance_facts::kind;
use crate::data_security::exposure::breach_laws::{breach_law_rule, BreachPlace};
use crate::data_security::exposure::english::{
    describe_breach_check_in_english, describe_breach_deadline_in_english,
    describe_breach_place_in_english, format_bytes_in_english,
};
use crate::data_security::exposure::log_reads::LogReadStatus;
use crate::data_security::exposure::obligations::ObligationStatus;
use crate::data_security::exposure::view::{breach_law_name, AssessmentView};
use crate::data_security::exposure::window::WindowStartKind;
use ou_database_agent::js::{js_trim, utf16_prefix};

/// The most secrets an assessment's facts name (`MAX_EXPOSURE_SECRETS_FOR_AI`).
pub const MAX_EXPOSURE_SECRETS_FOR_AI: usize = 30;

/// The most exposure issues (`MAX_EXPOSURE_ISSUES_FOR_AI`).
pub const MAX_EXPOSURE_ISSUES_FOR_AI: usize = 10;

/// `lowerKey`: a part of a fact's key - trimmed, in lower case, held to a length.
fn lower_key(value: &str) -> String {
    utf16_prefix(&js_trim(value).to_lowercase(), 200).to_string()
}

fn text(value: &str) -> Option<Data> {
    Some(Data::text(value))
}

/// A text, or none for an empty one (`|| undefined`).
fn optional_text(value: Option<&str>) -> Option<Data> {
    value.filter(|value| !value.is_empty()).map(Data::text)
}

#[allow(clippy::cast_precision_loss)]
fn count(value: u64) -> Option<Data> {
    // As JavaScript holds it: a double.
    Some(Data::Number(value as f64))
}

/// `exposureAssessmentFacts`: the store's, then its exposure's, then the law's - each kind of
/// fact in that order.
pub fn exposure_assessment_facts(
    store: &StoreRecord,
    view: &AssessmentView,
    marks: Option<Marks>,
) -> AiComplianceFacts {
    let mut marks = marks.unwrap_or_default();
    let mut list = ComplianceFactList::new("F");

    add_store_facts(&mut list, store, view, &mut marks);
    add_exposure_facts(&mut list, view, &mut marks);
    add_law_obligation_facts(&mut list, view);

    list.into_facts(marks)
}

fn add_store_facts(
    list: &mut ComplianceFactList,
    store: &StoreRecord,
    view: &AssessmentView,
    marks: &mut Marks,
) {
    list.add(
        "store",
        kind::STORE_IDENTITY,
        vec![
            (
                "name",
                text(&customer_text(
                    store.name.as_deref(),
                    MAX_ISSUE_VALUE_LENGTH,
                    "store.name",
                    marks,
                )),
            ),
            ("storeKind", text(store.kind.as_deref().unwrap_or_default())),
            ("provider", optional_text(store.provider.as_deref())),
            ("environment", optional_text(store.environment.as_deref())),
        ],
    );

    let type_names: Vec<String> = view
        .whose
        .data_types
        .iter()
        .map(|data_type| data_type.name.clone())
        .collect();
    list.add(
        "store:holds",
        kind::STORE_HOLDS,
        vec![
            (
                "dataTypes",
                Some(Data::texts(&data_type_names(
                    &type_names,
                    "store.dataTypes",
                    marks,
                ))),
            ),
            ("categories", Some(Data::texts(&view.whose.categories))),
            ("sensitivity", text(&effective_sensitivity(store))),
            ("records", view.whose.records.map(Data::int)),
        ],
    );

    let location = cloud_region_location(store.region.as_deref());
    let region = customer_text(
        store.region.as_deref(),
        MAX_WORD_LENGTH,
        "store.region",
        marks,
    );
    list.add(
        "store:location",
        kind::LOCATION,
        vec![
            ("region", optional_text(Some(&region))),
            (
                "country",
                optional_text(location.as_ref().and_then(|location| location.country)),
            ),
            (
                "isInEea",
                location
                    .as_ref()
                    .map(|location| Data::Bool(location.is_in_eea)),
            ),
            ("replicationRegions", Some(Data::List(Vec::new()))),
            (
                "subjectCountries",
                Some(Data::texts(&view.whose.countries_from_data)),
            ),
        ],
    );

    list.add(
        "store:exposure",
        kind::EXPOSURE,
        vec![
            (
                "exposure",
                text(
                    store
                        .exposure
                        .as_deref()
                        .filter(|exposure| !exposure.is_empty())
                        .unwrap_or("Unknown"),
                ),
            ),
            (
                "isPublicByDesign",
                Some(Data::Bool(store.is_public_by_design)),
            ),
        ],
    );
}

fn add_exposure_facts(list: &mut ComplianceFactList, view: &AssessmentView, marks: &mut Marks) {
    for (index, issue) in view
        .exposure_issues
        .iter()
        .take(MAX_EXPOSURE_ISSUES_FOR_AI)
        .enumerate()
    {
        let title = customer_text(
            Some(&issue.title),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("exposureIssues[{index}].title"),
            marks,
        );
        list.add(
            &format!("issue:{}", issue.id.to_lowercase()),
            kind::EXPOSURE_ISSUE,
            vec![
                ("title", text(&title)),
                ("checkId", text(&issue.check_id)),
                ("severity", text(&issue.severity)),
                ("status", text(&issue.status)),
                (
                    "firstDetectedAt",
                    issue.first_detected_at.as_deref().map(Data::text),
                ),
                ("resolvedAt", issue.resolved_at.as_deref().map(Data::text)),
            ],
        );
    }

    if let Some(window) = &view.window {
        list.add(
            "exposure:window",
            kind::EXPOSURE_WINDOW,
            vec![
                ("foundAt", text(&window.found_at)),
                ("start", text(&window.start)),
                (
                    "startIsExact",
                    Some(Data::Bool(window.start_kind == WindowStartKind::Change)),
                ),
                (
                    "startOperation",
                    window.start_operation.as_deref().map(Data::text),
                ),
                ("end", window.end.as_deref().map(Data::text)),
                (
                    "endKind",
                    (!window.is_still_open).then(|| Data::text(window.end_kind.as_str())),
                ),
                ("isStillOpen", Some(Data::Bool(window.is_still_open))),
                ("hours", Some(Data::int(window.hours))),
                ("days", Some(Data::int(window.days))),
            ],
        );
    }

    // What the store's access logs say (#10951), when OneUptime read them for the window as it
    // is now: counts only - never a principal, an address or an object's name, which the read
    // keeps apart.
    let log_read = view.reads.from_logs.as_ref().filter(|read| {
        view.reads.is_from_logs_current == Some(true) && read.status == LogReadStatus::Read
    });
    let mut reads = vec![
        ("logged", text(view.reads.logged.as_str())),
        ("isPublic", Some(Data::Bool(view.reads.is_public))),
        (
            "outsideAccounts",
            Some(Data::int(
                i64::try_from(view.reads.outside_accounts).unwrap_or(i64::MAX),
            )),
        ),
        (
            "outsideAccountsUsedInWindow",
            Some(Data::int(
                i64::try_from(view.reads.outside_accounts_used_in_window).unwrap_or(i64::MAX),
            )),
        ),
        (
            "isTreatedAsRead",
            Some(Data::Bool(view.reads.is_treated_as_read)),
        ),
    ];
    if let Some(log_read) = log_read {
        let from_outside = log_read.reads_from_outside();
        reads.extend([
            ("logsRead", Some(Data::Bool(true))),
            ("logsComplete", Some(Data::Bool(log_read.is_complete))),
            ("logFilesRead", count(log_read.log_files_read)),
            (
                "logsReadThrough",
                if log_read.is_complete {
                    None
                } else {
                    log_read.read_through.as_deref().map(Data::text)
                },
            ),
            ("readsFromOutside", count(from_outside.reads)),
            ("anonymousReads", count(log_read.anonymous.reads)),
            ("anonymousAddresses", count(log_read.anonymous_addresses)),
            ("outsideAccountReads", count(log_read.outside.reads)),
            ("outsideAccountsThatRead", count(log_read.outside_accounts)),
            ("unplacedReads", count(log_read.unknown.reads)),
            ("objectsReadFromOutside", count(from_outside.objects)),
            (
                "sentToOutside",
                (from_outside.bytes > 0)
                    .then(|| Data::text(format_bytes_in_english(from_outside.bytes))),
            ),
            ("listingsFromOutside", count(log_read.listings_from_outside)),
        ]);
    }
    list.add("exposure:reads", kind::EXPOSURE_READS, reads);

    if let Some(places) = view
        .whose
        .places_named
        .as_ref()
        .filter(|places| !places.is_empty())
    {
        let words: Vec<&str> = places
            .iter()
            .map(|place| describe_breach_place_in_english(*place))
            .collect();
        list.add(
            "people:places",
            kind::PEOPLE_LIVE_IN,
            vec![("places", Some(Data::texts(&words)))],
        );
    }

    // Whose data it is, once a person said (#11513): a draft of the notice to the data's owner
    // rests on it, and only an organization that holds the data for another is asked for one.
    // Unanswered, nothing is said.
    if let Some(for_another) = view.holds_for_another {
        list.add(
            "data:held-for",
            kind::DATA_HELD_FOR,
            vec![("forAnother", Some(Data::Bool(for_another)))],
        );
    }

    for (index, secret) in view
        .secrets_to_rotate
        .iter()
        .take(MAX_EXPOSURE_SECRETS_FOR_AI)
        .enumerate()
    {
        let location = customer_text(
            Some(&secret.location),
            MAX_FINDING_LOCATION_LENGTH,
            &format!("secretsToRotate[{index}].location"),
            marks,
        );
        let data_type = customer_text(
            Some(&secret.data_type_name),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("secretsToRotate[{index}].dataType"),
            marks,
        );
        list.add(
            &format!(
                "secret:{}:{}",
                lower_key(&secret.data_type_id),
                lower_key(&location)
            ),
            kind::SECRET_FOUND,
            vec![
                ("dataType", text(&data_type)),
                ("location", text(&location)),
                (
                    "locationKind",
                    optional_text(secret.location_kind.as_deref()),
                ),
                ("isStillThere", Some(Data::Bool(secret.is_still_there))),
            ],
        );
    }
}

fn add_law_obligation_facts(list: &mut ComplianceFactList, view: &AssessmentView) {
    // A US state's notice is a fact of its own where some of the people are known to live in
    // that state (#10952): a person said so or - for Puerto Rico, Guam and the US Virgin Islands,
    // which have country codes of their own (#11424, #11426) - the data does. The others - every
    // state's, while nobody said which - are counted in one fact: fifty states' rows would crowd
    // the rest out of the draft's facts, and a draft names a state's law only once its people are
    // known to live there.
    let named = &view.whose.places;
    let mut states_if_people_live_there: Vec<BreachPlace> = Vec::new();
    let mut notices_if_people_live_there: i64 = 0;
    for obligation in &view.obligations {
        let Some(rule) = breach_law_rule(obligation.rule_id) else {
            continue;
        };
        let places = rule.places.unwrap_or_default();
        if rule.is_us_state_rule() && !places.iter().any(|place| named.contains(place)) {
            if obligation.status == ObligationStatus::MayApply {
                notices_if_people_live_there += 1;
                for place in places {
                    if !states_if_people_live_there.contains(place) {
                        states_if_people_live_there.push(*place);
                    }
                }
            }
            continue;
        }
        let checks: Vec<String> = obligation
            .checks
            .iter()
            .map(describe_breach_check_in_english)
            .filter(|check| !check.is_empty())
            .collect();
        let mut fields = vec![
            ("ruleId", text(rule.id.as_str())),
            ("family", text(rule.family.as_str())),
            ("law", text(&breach_law_name(rule.id))),
            ("status", text(obligation.status.as_str())),
            ("action", text(rule.action)),
            ("recipient", text(rule.recipient)),
            ("deadline", text(&describe_breach_deadline_in_english(rule))),
            (
                "deadlineAmount",
                rule.deadline
                    .amount
                    .map(|amount| Data::int(i64::from(amount))),
            ),
            ("deadlineUnit", text(rule.deadline.unit.as_str())),
            ("dueAt", obligation.due_at.as_deref().map(Data::text)),
            ("countsFrom", text(&obligation.found_at)),
            ("checks", Some(Data::texts(&checks))),
        ];
        // A notice owed to the data's owner (#11513): what its law says of the deadline beyond
        // its length, and what the notice must carry, which a draft of that notice says.
        if rule.for_data_holders {
            fields.extend([
                ("toDataOwner", Some(Data::Bool(true))),
                ("deadlineWords", rule.deadline_note.map(Data::text)),
                ("note", rule.note.map(Data::text)),
            ]);
        }
        list.add(
            &format!("obligation:{}", rule.id.as_str()),
            kind::BREACH_OBLIGATION,
            fields,
        );
    }
    if notices_if_people_live_there > 0 {
        list.add(
            "obligation:us-states",
            kind::US_STATE_LAWS,
            vec![
                (
                    "states",
                    Some(Data::int(
                        i64::try_from(states_if_people_live_there.len()).unwrap_or(i64::MAX),
                    )),
                ),
                ("notices", Some(Data::int(notices_if_people_live_there))),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::compliance_facts::{fact_text, read_compliance_fact};
    use crate::data_security::exposure::breach_laws::BreachDataElement;
    use crate::data_security::exposure::reads::{Reads, ReadsLogged};
    use crate::data_security::exposure::view::{build_view, IssueView, StoreView, ViewFacts};
    use crate::data_security::exposure::whose::{DataType, Secret, WhoseData};
    use crate::data_security::exposure::window::{to_iso, Window, WindowEndKind};
    use serde_json::json;

    /// 2026-12-01T00:00:00.000Z.
    const T0: i64 = 1_796_083_200_000;

    fn store() -> StoreRecord {
        StoreRecord {
            id: "s1".to_string(),
            name: Some("Example Store".to_string()),
            kind: Some("AWS S3 Bucket".to_string()),
            provider: Some("aws".to_string()),
            region: Some("eu-west-1".to_string()),
            sensitivity: Some("Restricted".to_string()),
            exposure: Some("Public".to_string()),
            ..StoreRecord::default()
        }
    }

    fn view(places: Vec<BreachPlace>, places_named: Option<Vec<BreachPlace>>) -> AssessmentView {
        build_view(ViewFacts {
            store: StoreView {
                id: "s1".to_string(),
                name: "Example Store".to_string(),
                kind: "AWS S3 Bucket".to_string(),
                sensitivity: "Restricted".to_string(),
                exposure: "Public".to_string(),
                ..StoreView::default()
            },
            exposure_issues: vec![IssueView {
                id: "I1".to_string(),
                check_id: "public-read".to_string(),
                title: "Anyone can read Example Store".to_string(),
                severity: "Critical".to_string(),
                status: "Open".to_string(),
                first_detected_at: Some(to_iso(T0)),
                resolved_at: None,
            }],
            window: Some(Window {
                found_at: to_iso(T0),
                start: to_iso(T0 - 2 * 60 * 60 * 1000),
                start_kind: WindowStartKind::Change,
                start_operation: Some("PutBucketPolicy".to_string()),
                end: None,
                end_kind: WindowEndKind::StillOpen,
                end_operation: None,
                is_still_open: true,
                hours: 3,
                days: 0,
                earlier_periods: Vec::new(),
            }),
            reads: Reads {
                logged: ReadsLogged::NotLogged,
                is_public: true,
                outside_accounts: 2,
                outside_accounts_used_in_window: 1,
                is_treated_as_read: true,
                from_logs: None,
                is_from_logs_current: None,
                is_read_from_outside: None,
            },
            whose: WhoseData {
                data_types: vec![DataType {
                    id: "email-address".to_string(),
                    name: "Email address".to_string(),
                    category: "Contact".to_string(),
                }],
                categories: vec!["Contact".to_string()],
                has_personal_data: true,
                records: Some(1_200),
                places,
                places_named,
                elements: vec![
                    BreachDataElement::PersonalData,
                    BreachDataElement::SocialSecurityNumber,
                ],
                ..WhoseData::default()
            },
            secrets_to_rotate: vec![Secret {
                data_type_id: "AWS-Access-Key".to_string(),
                data_type_name: "AWS access key".to_string(),
                location: " Exports/Example.csv ".to_string(),
                location_kind: Some("object".to_string()),
                is_still_there: true,
            }],
            has_more_secrets: false,
            holds_for_another: Some(false),
            now: T0 + 60 * 60 * 1000,
        })
    }

    fn keys(made: &AiComplianceFacts) -> Vec<&str> {
        made.facts
            .iter()
            .map(|fact| fact_text(fact, "key"))
            .collect()
    }

    #[test]
    fn the_store_comes_first_then_its_exposure_then_the_law() {
        let made = exposure_assessment_facts(&store(), &view(vec![BreachPlace::Eea], None), None);
        let keys = keys(&made);
        assert_eq!(
            keys[..9],
            [
                "store",
                "store:holds",
                "store:location",
                "store:exposure",
                "issue:i1",
                "exposure:window",
                "exposure:reads",
                "data:held-for",
                "secret:aws-access-key:exports/example.csv",
            ]
        );
        assert!(keys.contains(&"obligation:gdpr-art-33"), "{keys:?}");
        // Every fact is given its id in order, and reads back as the draft keeps it.
        for (index, fact) in made.facts.iter().enumerate() {
            assert_eq!(fact_text(fact, "id"), format!("F{}", index + 1));
            assert_eq!(read_compliance_fact(fact).as_ref(), Some(fact), "{fact}");
        }
        assert_eq!(made.data.len(), made.facts.len());
    }

    #[test]
    fn each_fact_says_what_plain_code_worked_out_and_is_sent_without_its_empty_fields() {
        let made = exposure_assessment_facts(&store(), &view(vec![BreachPlace::Eea], None), None);
        assert_eq!(
            made.facts[2],
            json!({ "id": "F3", "key": "store:location", "kind": "Location", "region": "eu-west-1",
                    "country": "IE", "isInEea": true, "replicationRegions": [], "subjectCountries": [] })
        );
        assert_eq!(
            made.data[2].to_json_text(),
            r#"{"id":"F3","fact":"where the store's data is","region":"eu-west-1","country":"IE","isInEea":true}"#
        );
        assert_eq!(
            made.facts[5],
            json!({ "id": "F6", "key": "exposure:window", "kind": "ExposureWindow",
                    "foundAt": "2026-12-01T00:00:00.000Z", "start": "2026-11-30T22:00:00.000Z",
                    "startIsExact": true, "startOperation": "PutBucketPolicy", "isStillOpen": true,
                    "hours": 3, "days": 0 })
        );
        assert_eq!(
            made.facts[6],
            json!({ "id": "F7", "key": "exposure:reads", "kind": "ExposureReads", "logged": "NotLogged",
                    "isPublic": true, "outsideAccounts": 2, "outsideAccountsUsedInWindow": 1,
                    "isTreatedAsRead": true })
        );
        let gdpr = made
            .facts
            .iter()
            .find(|fact| fact_text(fact, "key") == "obligation:gdpr-art-33")
            .cloned()
            .unwrap_or_default();
        assert_eq!(gdpr["law"], json!("GDPR Article 33"));
        assert_eq!(gdpr["deadline"], json!("72 hours from when it was found"));
        assert_eq!(gdpr["countsFrom"], json!("2026-12-01T00:00:00.000Z"));
        assert_eq!(gdpr["status"], json!("MayApply"));
    }

    #[test]
    fn a_us_state_s_notice_is_a_fact_of_its_own_only_where_its_people_are_known_to_live() {
        let unnamed_view = view(vec![BreachPlace::Eea], None);
        let unnamed = exposure_assessment_facts(&store(), &unnamed_view, None);
        // What the view says may apply in the states nobody said the people live in.
        let mut states: Vec<BreachPlace> = Vec::new();
        let mut notices = 0;
        for obligation in &unnamed_view.obligations {
            let Some(rule) = breach_law_rule(obligation.rule_id) else {
                continue;
            };
            if rule.is_us_state_rule() {
                assert!(
                    !keys(&unnamed).contains(&format!("obligation:{}", rule.id.as_str()).as_str()),
                    "{}",
                    rule.id.as_str()
                );
                if obligation.status == ObligationStatus::MayApply {
                    notices += 1;
                    for place in rule.places.unwrap_or_default() {
                        if !states.contains(place) {
                            states.push(*place);
                        }
                    }
                }
            }
        }
        assert!(notices > 0, "no US state's notice may apply");
        let counted = unnamed
            .facts
            .iter()
            .find(|fact| fact_text(fact, "key") == "obligation:us-states")
            .cloned()
            .unwrap_or_default();
        assert_eq!(counted["notices"], json!(notices));
        assert_eq!(counted["states"], json!(states.len()));

        let named = exposure_assessment_facts(
            &store(),
            &view(
                vec![BreachPlace::Eea, BreachPlace::California],
                Some(vec![BreachPlace::California]),
            ),
            None,
        );
        let keys_named = keys(&named);
        assert!(keys_named.contains(&"people:places"));
        assert!(
            keys_named.iter().any(|key| {
                breach_law_rule_of(key).is_some_and(|rule| {
                    rule.places
                        .unwrap_or_default()
                        .contains(&BreachPlace::California)
                })
            }),
            "{keys_named:?}"
        );
        let people = named
            .facts
            .iter()
            .find(|fact| fact_text(fact, "key") == "people:places")
            .cloned()
            .unwrap_or_default();
        assert_eq!(people["places"], json!(["California"]));
    }

    fn breach_law_rule_of(
        key: &str,
    ) -> Option<&'static crate::data_security::exposure::breach_laws::BreachLawRule> {
        let id = key.strip_prefix("obligation:")?;
        crate::data_security::exposure::breach_laws::BREACH_LAW_RULES
            .iter()
            .find(|rule| rule.id.as_str() == id)
    }

    #[test]
    fn what_the_store_s_logs_say_is_told_only_for_the_window_as_it_is_now() {
        let read = crate::data_security::exposure::log_reads::read_log_read(Some(&json!({
            "source": "S3ServerAccessLogs", "status": "Read", "readAt": "2026-12-01T01:00:00.000Z",
            "logFilesRead": 4, "isComplete": false, "readThrough": "2026-12-01T00:30:00.000Z",
            "anonymous": { "reads": 3, "bytes": 3_221_225_472_u64, "objects": 2, "addresses": 1 },
            "outside": { "reads": 1, "bytes": 0, "objects": 1, "accounts": 1 },
            "unknown": { "reads": 0, "bytes": 0, "objects": 0, "requesters": 0 },
            "services": { "reads": 0 }, "own": { "reads": 5 },
            "listingsFromOutside": 2, "isObjectCountCapped": false, "outsidePrincipals": [],
        })));
        let mut current = view(vec![BreachPlace::Eea], None);
        current.reads.from_logs = read.clone();
        current.reads.is_from_logs_current = Some(true);
        let made = exposure_assessment_facts(&store(), &current, None);
        let reads = &made.facts[6];
        assert_eq!(reads["logsRead"], json!(true));
        assert_eq!(reads["logsReadThrough"], json!("2026-12-01T00:30:00.000Z"));
        assert_eq!(reads["readsFromOutside"], json!(4));
        assert_eq!(reads["objectsReadFromOutside"], json!(3));
        assert_eq!(reads["sentToOutside"], json!("3\u{a0}GB"));
        assert_eq!(read_compliance_fact(reads).as_ref(), Some(reads));

        let mut stale = current.clone();
        stale.reads.is_from_logs_current = Some(false);
        let made = exposure_assessment_facts(&store(), &stale, None);
        assert_eq!(made.facts[6].get("logsRead"), None);
    }
}
