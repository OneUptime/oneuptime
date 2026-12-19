//! The assessment as plain code works it out every time it is read (the "assessment as plain code
//! worked it out" section of Node's `Types/DataSecurity/ExposureAssessment.ts` at `9d77202ce4e`),
//! and the shape the server answers it in: the store, its exposure issues, the window, who read
//! it, whose data it was, the secrets to rotate, and what the law may ask. Pure.

use super::breach_laws::{breach_law_rule, BreachLawId, BREACH_LAW_RULES};
use super::obligations::{
    apply_breach_laws, is_place_unknown, most_urgent_obligation, the_uncovered_laws, LawFacts,
    Obligation, ObligationStatus, UncoveredLaw,
};
use super::reads::Reads;
use super::whose::{Secret, WhoseData};
use super::window::{time_of_text, to_iso, Window};
use serde_json::{json, Map, Value};

/// The store, as the assessment names it (`ExposureStoreView`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreView {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: String,
    /// Its provider.
    pub provider: Option<String>,
    /// Its region.
    pub region: Option<String>,
    /// Its environment.
    pub environment: Option<String>,
    /// How sensitive it is.
    pub sensitivity: String,
    /// How exposed it is.
    pub exposure: String,
}

/// One of the case's exposure issues, as the assessment lists it (`ExposureIssueView`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueView {
    /// Its id.
    pub id: String,
    /// Its check.
    pub check_id: String,
    /// Its title.
    pub title: String,
    /// Its severity.
    pub severity: String,
    /// Its status.
    pub status: String,
    /// When it was first detected, as an ISO text.
    pub first_detected_at: Option<String>,
    /// When it resolved.
    pub resolved_at: Option<String>,
}

/// The assessment as plain code worked it out (`ExposureAssessmentView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssessmentView {
    /// The store.
    pub store: StoreView,
    /// Its exposure issues.
    pub exposure_issues: Vec<IssueView>,
    /// How long it was open.
    pub window: Option<Window>,
    /// Who could read it, and whether anyone did.
    pub reads: Reads,
    /// Whose data it was.
    pub whose: WhoseData,
    /// The secrets to rotate.
    pub secrets_to_rotate: Vec<Secret>,
    /// More secrets were found than an assessment lists.
    pub has_more_secrets: bool,
    /// What the law may ask.
    pub obligations: Vec<Obligation>,
    /// The obligation to read first.
    pub most_urgent: Option<Obligation>,
    /// What the table does not cover.
    pub uncovered: Vec<UncoveredLaw>,
    /// Whether the facts tell where any of the people live.
    pub is_place_unknown: bool,
    /// Whether a person said the organization holds this data for another.
    pub holds_for_another: Option<bool>,
    /// When this was worked out, as an ISO text.
    pub now: String,
}

/// What the view is built of (the arguments of `buildExposureAssessmentView`).
#[derive(Debug, Clone)]
pub struct ViewFacts {
    /// The store.
    pub store: StoreView,
    /// Its exposure issues.
    pub exposure_issues: Vec<IssueView>,
    /// The window.
    pub window: Option<Window>,
    /// Who read it.
    pub reads: Reads,
    /// Whose data it was.
    pub whose: WhoseData,
    /// The secrets to rotate.
    pub secrets_to_rotate: Vec<Secret>,
    /// More secrets were found than an assessment lists.
    pub has_more_secrets: bool,
    /// Whether a person said the organization holds this data for another.
    pub holds_for_another: Option<bool>,
    /// Now, in milliseconds.
    pub now: i64,
}

/// `buildExposureAssessmentView`: the law applied from when the exposure was found - now, for one
/// with no window.
pub fn build_view(facts: ViewFacts) -> AssessmentView {
    let found_at = facts
        .window
        .as_ref()
        .and_then(|window| time_of_text(Some(&window.found_at)))
        .unwrap_or(facts.now);
    let obligations = apply_breach_laws(
        &LawFacts {
            whose: &facts.whose,
            reads: &facts.reads,
            found_at,
            now: facts.now,
            holds_for_another: facts.holds_for_another,
        },
        &BREACH_LAW_RULES,
    );
    let most_urgent = most_urgent_obligation(&obligations, &BREACH_LAW_RULES).cloned();
    AssessmentView {
        uncovered: the_uncovered_laws(&facts.whose, facts.holds_for_another),
        is_place_unknown: is_place_unknown(&facts.whose),
        store: facts.store,
        exposure_issues: facts.exposure_issues,
        window: facts.window,
        reads: facts.reads,
        whose: facts.whose,
        secrets_to_rotate: facts.secrets_to_rotate,
        has_more_secrets: facts.has_more_secrets,
        obligations,
        most_urgent,
        holds_for_another: facts.holds_for_another,
        now: to_iso(facts.now),
    }
}

/// `countObligationsThatMayApply`: the obligations that may apply, as a count - what the
/// checklist's answer and the timeline say.
pub fn count_obligations_that_may_apply(obligations: &[Obligation]) -> usize {
    obligations
        .iter()
        .filter(|obligation| obligation.status == ObligationStatus::MayApply)
        .count()
}

/// `getBreachLawName`: a row's name as written - "GDPR Article 33".
pub fn breach_law_name(id: BreachLawId) -> String {
    breach_law_rule(id)
        .map(|rule| format!("{} {}", rule.law, rule.provision))
        .unwrap_or_default()
}

/// Puts `value` under `key` when there is one.
fn put(out: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        out.insert(key.to_string(), value);
    }
}

/// The window as the server answers it.
pub fn window_json(window: &Window) -> Value {
    let mut out = Map::new();
    put(&mut out, "foundAt", Some(json!(window.found_at)));
    put(&mut out, "start", Some(json!(window.start)));
    put(
        &mut out,
        "startKind",
        Some(json!(window.start_kind.as_str())),
    );
    put(
        &mut out,
        "startOperation",
        window.start_operation.as_ref().map(|op| json!(op)),
    );
    put(&mut out, "end", window.end.as_ref().map(|end| json!(end)));
    put(&mut out, "endKind", Some(json!(window.end_kind.as_str())));
    put(
        &mut out,
        "endOperation",
        window.end_operation.as_ref().map(|op| json!(op)),
    );
    put(&mut out, "isStillOpen", Some(json!(window.is_still_open)));
    put(&mut out, "hours", Some(json!(window.hours)));
    put(&mut out, "days", Some(json!(window.days)));
    put(
        &mut out,
        "earlierPeriods",
        Some(Value::Array(
            window
                .earlier_periods
                .iter()
                .map(|period| {
                    let mut item = Map::from_iter([("start".to_string(), json!(period.start))]);
                    put(&mut item, "end", period.end.as_ref().map(|end| json!(end)));
                    Value::Object(item)
                })
                .collect(),
        )),
    );
    Value::Object(out)
}

/// Who read it, as the server answers it.
pub fn reads_json(reads: &Reads) -> Value {
    let mut out = Map::new();
    put(&mut out, "logged", Some(json!(reads.logged.as_str())));
    put(
        &mut out,
        "fromLogs",
        reads
            .from_logs
            .as_ref()
            .map(super::log_reads::LogRead::to_json),
    );
    put(
        &mut out,
        "isFromLogsCurrent",
        reads.is_from_logs_current.map(Value::Bool),
    );
    put(
        &mut out,
        "isReadFromOutside",
        reads.is_read_from_outside.map(Value::Bool),
    );
    put(&mut out, "isPublic", Some(json!(reads.is_public)));
    put(
        &mut out,
        "outsideAccounts",
        Some(json!(reads.outside_accounts)),
    );
    put(
        &mut out,
        "outsideAccountsUsedInWindow",
        Some(json!(reads.outside_accounts_used_in_window)),
    );
    put(
        &mut out,
        "isTreatedAsRead",
        Some(json!(reads.is_treated_as_read)),
    );
    Value::Object(out)
}

/// Whose data it was, as the server answers it.
pub fn whose_json(whose: &WhoseData) -> Value {
    let places = |places: &[super::breach_laws::BreachPlace]| {
        json!(places
            .iter()
            .map(|place| place.as_str())
            .collect::<Vec<_>>())
    };
    let mut out = Map::new();
    put(
        &mut out,
        "dataTypes",
        Some(Value::Array(
            whose
                .data_types
                .iter()
                .map(|data_type| {
                    json!({ "id": data_type.id, "name": data_type.name, "category": data_type.category })
                })
                .collect(),
        )),
    );
    put(&mut out, "categories", Some(json!(whose.categories)));
    put(
        &mut out,
        "hasPersonalData",
        Some(json!(whose.has_personal_data)),
    );
    put(
        &mut out,
        "specialCategories",
        Some(json!(whose.special_categories)),
    );
    put(
        &mut out,
        "records",
        whose.records.map(|records| json!(records)),
    );
    put(
        &mut out,
        "countriesFromData",
        Some(json!(whose.countries_from_data)),
    );
    put(
        &mut out,
        "placesNamed",
        whose.places_named.as_deref().map(places),
    );
    put(&mut out, "places", Some(places(&whose.places)));
    put(
        &mut out,
        "region",
        whose.region.as_ref().map(|region| json!(region)),
    );
    put(
        &mut out,
        "regionCountry",
        whose.region_country.as_ref().map(|country| json!(country)),
    );
    put(
        &mut out,
        "regionIsInEea",
        whose.region_is_in_eea.map(Value::Bool),
    );
    put(&mut out, "people", Some(json!(whose.people)));
    put(
        &mut out,
        "includesChildren",
        Some(json!(whose.includes_children)),
    );
    put(
        &mut out,
        "elements",
        Some(json!(whose
            .elements
            .iter()
            .map(|element| element.as_str())
            .collect::<Vec<_>>())),
    );
    put(&mut out, "hasNames", Some(json!(whose.has_names)));
    Value::Object(out)
}

/// A secret, as the server answers it.
fn secret_json(secret: &Secret) -> Value {
    let mut out = Map::new();
    put(&mut out, "dataTypeId", Some(json!(secret.data_type_id)));
    put(&mut out, "dataTypeName", Some(json!(secret.data_type_name)));
    put(&mut out, "location", Some(json!(secret.location)));
    put(
        &mut out,
        "locationKind",
        secret.location_kind.as_ref().map(|kind| json!(kind)),
    );
    put(&mut out, "isStillThere", Some(json!(secret.is_still_there)));
    Value::Object(out)
}

impl AssessmentView {
    /// The view as the server answers it (`DataSecurityExposureAssessmentResponse.view`).
    pub fn to_json(&self) -> Value {
        let store = &self.store;
        let mut store_json = Map::new();
        put(&mut store_json, "id", Some(json!(store.id)));
        put(&mut store_json, "name", Some(json!(store.name)));
        put(&mut store_json, "kind", Some(json!(store.kind)));
        put(
            &mut store_json,
            "provider",
            store.provider.as_ref().map(|value| json!(value)),
        );
        put(
            &mut store_json,
            "region",
            store.region.as_ref().map(|value| json!(value)),
        );
        put(
            &mut store_json,
            "environment",
            store.environment.as_ref().map(|value| json!(value)),
        );
        put(
            &mut store_json,
            "sensitivity",
            Some(json!(store.sensitivity)),
        );
        put(&mut store_json, "exposure", Some(json!(store.exposure)));
        let issues: Vec<Value> = self
            .exposure_issues
            .iter()
            .map(|issue| {
                let mut out = Map::new();
                put(&mut out, "id", Some(json!(issue.id)));
                put(&mut out, "checkId", Some(json!(issue.check_id)));
                put(&mut out, "title", Some(json!(issue.title)));
                put(&mut out, "severity", Some(json!(issue.severity)));
                put(&mut out, "status", Some(json!(issue.status)));
                put(
                    &mut out,
                    "firstDetectedAt",
                    issue.first_detected_at.as_ref().map(|at| json!(at)),
                );
                put(
                    &mut out,
                    "resolvedAt",
                    issue.resolved_at.as_ref().map(|at| json!(at)),
                );
                Value::Object(out)
            })
            .collect();
        let mut out = Map::new();
        put(&mut out, "store", Some(Value::Object(store_json)));
        put(&mut out, "exposureIssues", Some(Value::Array(issues)));
        put(
            &mut out,
            "window",
            Some(self.window.as_ref().map_or(Value::Null, window_json)),
        );
        put(&mut out, "reads", Some(reads_json(&self.reads)));
        put(&mut out, "whose", Some(whose_json(&self.whose)));
        put(
            &mut out,
            "secretsToRotate",
            Some(Value::Array(
                self.secrets_to_rotate.iter().map(secret_json).collect(),
            )),
        );
        put(
            &mut out,
            "hasMoreSecrets",
            Some(json!(self.has_more_secrets)),
        );
        put(
            &mut out,
            "obligations",
            Some(Value::Array(
                self.obligations.iter().map(Obligation::to_json).collect(),
            )),
        );
        put(
            &mut out,
            "mostUrgent",
            Some(
                self.most_urgent
                    .as_ref()
                    .map_or(Value::Null, Obligation::to_json),
            ),
        );
        put(
            &mut out,
            "uncovered",
            Some(Value::Array(
                self.uncovered.iter().map(UncoveredLaw::to_json).collect(),
            )),
        );
        put(
            &mut out,
            "isPlaceUnknown",
            Some(json!(self.is_place_unknown)),
        );
        put(
            &mut out,
            "holdsForAnother",
            self.holds_for_another.map(Value::Bool),
        );
        put(&mut out, "now", Some(json!(self.now)));
        Value::Object(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::breach_laws::{BreachDataElement, BreachPlace};
    use super::super::reads::ReadsLogged;
    use super::super::window::{WindowEndKind, WindowStartKind};
    use super::*;

    /// 2026-12-01T00:00:00.000Z.
    const T0: i64 = 1_796_083_200_000;

    fn facts(window: Option<Window>) -> ViewFacts {
        ViewFacts {
            store: StoreView {
                id: "s1".to_string(),
                name: "Example Store".to_string(),
                kind: "AWS S3 Bucket".to_string(),
                provider: Some("aws".to_string()),
                sensitivity: "Restricted".to_string(),
                exposure: "Public".to_string(),
                ..StoreView::default()
            },
            exposure_issues: vec![IssueView {
                id: "i1".to_string(),
                check_id: "public-read".to_string(),
                title: "Anyone can read this store".to_string(),
                severity: "Critical".to_string(),
                status: "Open".to_string(),
                first_detected_at: Some(to_iso(T0)),
                resolved_at: None,
            }],
            window,
            reads: Reads {
                logged: ReadsLogged::NotLogged,
                is_public: true,
                outside_accounts: 0,
                outside_accounts_used_in_window: 0,
                is_treated_as_read: true,
                from_logs: None,
                is_from_logs_current: None,
                is_read_from_outside: None,
            },
            whose: WhoseData {
                places: vec![BreachPlace::Eea],
                elements: vec![BreachDataElement::PersonalData],
                has_personal_data: true,
                ..WhoseData::default()
            },
            secrets_to_rotate: vec![Secret {
                data_type_id: "aws-access-key".to_string(),
                data_type_name: "AWS access key".to_string(),
                location: "exports/example.csv".to_string(),
                location_kind: None,
                is_still_there: true,
            }],
            has_more_secrets: false,
            holds_for_another: None,
            now: T0 + 60 * 60 * 1000,
        }
    }

    #[test]
    fn the_law_counts_from_when_the_exposure_was_found_or_from_now() {
        let found = T0 - 24 * 60 * 60 * 1000;
        let window = Window {
            found_at: to_iso(found),
            start: to_iso(found),
            start_kind: WindowStartKind::FirstSeen,
            start_operation: None,
            end: None,
            end_kind: WindowEndKind::StillOpen,
            end_operation: None,
            is_still_open: true,
            hours: 25,
            days: 1,
            earlier_periods: Vec::new(),
        };
        let view = build_view(facts(Some(window)));
        let gdpr = view
            .obligations
            .iter()
            .find(|obligation| obligation.rule_id == BreachLawId::GdprAuthority);
        assert_eq!(
            gdpr.and_then(|obligation| obligation.due_at.clone()),
            Some("2026-12-03T00:00:00.000Z".to_string())
        );
        assert_eq!(
            view.most_urgent
                .as_ref()
                .map(|obligation| obligation.rule_id),
            Some(BreachLawId::GdprAuthority)
        );
        assert!(count_obligations_that_may_apply(&view.obligations) >= 2);
        assert_eq!(
            breach_law_name(BreachLawId::GdprAuthority),
            "GDPR Article 33"
        );
        // No window: the law counts from now.
        let view = build_view(facts(None));
        let gdpr = view
            .obligations
            .iter()
            .find(|obligation| obligation.rule_id == BreachLawId::GdprAuthority);
        assert_eq!(
            gdpr.map(|obligation| obligation.found_at.clone()),
            Some(to_iso(T0 + 60 * 60 * 1000))
        );
    }

    #[test]
    fn the_view_answers_in_node_s_keys() {
        let view = build_view(facts(None)).to_json();
        assert_eq!(view["window"], Value::Null);
        assert_eq!(
            view["store"],
            json!({ "id": "s1", "name": "Example Store", "kind": "AWS S3 Bucket", "provider": "aws",
                    "sensitivity": "Restricted", "exposure": "Public" })
        );
        assert_eq!(
            view["reads"],
            json!({ "logged": "NotLogged", "isPublic": true, "outsideAccounts": 0,
                    "outsideAccountsUsedInWindow": 0, "isTreatedAsRead": true })
        );
        assert_eq!(view["whose"]["places"], json!(["EEA"]));
        assert_eq!(view["whose"]["elements"], json!(["PersonalData"]));
        assert!(view["whose"].get("records").is_none());
        assert_eq!(view["secretsToRotate"][0]["isStillThere"], json!(true));
        assert_eq!(view["mostUrgent"]["ruleId"], json!("gdpr-art-33"));
        assert_eq!(view["isPlaceUnknown"], json!(false));
        assert!(view.get("holdsForAnother").is_none());
        assert_eq!(view["now"], json!("2026-12-01T01:00:00.000Z"));
        assert_eq!(
            view["uncovered"].as_array().map(Vec::len),
            Some(4),
            "{}",
            view["uncovered"]
        );
    }
}
