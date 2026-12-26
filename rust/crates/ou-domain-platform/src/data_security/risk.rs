//! How sensitive a store is, how risky each of its issues is, and whether it keeps to where its
//! data may live (Node's `DataSecurityRisk.ts`, `DataSensitivity.ts`, `DataSecurityResidency.ts`
//! and the personal categories of `DataCategory.ts` in `Types/DataSecurity`, at `9d77202ce4e`).
//!
//! A store is as sensitive as the most sensitive data type found in it with at least Medium
//! confidence. An issue's severity comes from its check and the store's sensitivity; its risk
//! score orders issues inside a severity:
//!
//! ```text
//! risk = base(severity) + 10 x exposure + 6 x volume + 5 x activity + 4 x production, at most 100
//! ```

use super::posture::exposure_weight;
use crate::data_observability::data_type_catalog::{country_of_data_type, DATA_TYPE_CATALOG};
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// How sensitive data is (`DataSensitivity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Sensitivity {
    /// Anyone may read it.
    #[default]
    Public,
    /// For the organization.
    Internal,
    /// Harmful in the wrong hands.
    Confidential,
    /// The most harmful.
    Restricted,
}

impl Sensitivity {
    /// The value a column holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "Public",
            Self::Internal => "Internal",
            Self::Confidential => "Confidential",
            Self::Restricted => "Restricted",
        }
    }

    /// `isDataSensitivity`, read.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "Public" => Self::Public,
            "Internal" => Self::Internal,
            "Confidential" => Self::Confidential,
            "Restricted" => Self::Restricted,
            _ => return None,
        })
    }
}

/// How severe an issue is (`SecuritySeverity`), least severe first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Low.
    Low,
    /// Medium.
    Medium,
    /// High.
    High,
    /// Critical.
    Critical,
}

impl Severity {
    /// The value a column holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Critical => "Critical",
        }
    }

    /// The severity `value` names.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "Low" => Self::Low,
            "Medium" => Self::Medium,
            "High" => Self::High,
            "Critical" => Self::Critical,
            _ => return None,
        })
    }

    /// `RISK_BASE_BY_SEVERITY`.
    const fn risk_base(self) -> i64 {
        match self {
            Self::Low => 0,
            Self::Medium => 25,
            Self::High => 50,
            Self::Critical => 75,
        }
    }
}

/// One finding a store's sensitivity is worked out from (`SensitivityFinding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitivityFinding {
    /// The data type.
    pub data_type_id: String,
    /// `DataConfidence`.
    pub confidence: String,
    /// The sensitivity the project gave a data type of its own.
    pub custom_sensitivity: Option<Sensitivity>,
    /// The category the project gave it.
    pub custom_category: Option<String>,
}

/// What a store's findings make it (`StoreSensitivity`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreSensitivity {
    /// The most sensitive data in it.
    pub sensitivity: Sensitivity,
    /// The data types found with at least Medium confidence.
    pub data_type_ids: Vec<String>,
    /// Their categories.
    pub data_categories: Vec<String>,
}

/// `getStoreSensitivity`.
pub fn store_sensitivity(findings: &[SensitivityFinding]) -> StoreSensitivity {
    let mut sensitivity = Sensitivity::Public;
    let mut data_type_ids = BTreeSet::new();
    let mut data_categories = BTreeSet::new();
    for finding in findings {
        // `isConfidentEnough`: Medium or High.
        if !matches!(finding.confidence.as_str(), "Medium" | "High") {
            continue;
        }
        let info = DATA_TYPE_CATALOG
            .iter()
            .find(|info| info.id == finding.data_type_id);
        let Some(level) = finding
            .custom_sensitivity
            .or_else(|| info.and_then(|info| Sensitivity::parse(info.sensitivity)))
        else {
            continue;
        };
        sensitivity = sensitivity.max(level);
        data_type_ids.insert(finding.data_type_id.clone());
        if let Some(category) = finding
            .custom_category
            .clone()
            .or_else(|| info.map(|info| info.category.to_string()))
        {
            data_categories.insert(category);
        }
    }
    StoreSensitivity {
        sensitivity,
        data_type_ids: data_type_ids.into_iter().collect(),
        data_categories: data_categories.into_iter().collect(),
    }
}

/// What makes one misconfiguration worse than another (`RiskScoreInput`).
#[derive(Debug, Clone, Copy)]
pub struct RiskInput<'a> {
    /// The issue's severity.
    pub severity: Severity,
    /// The store's exposure.
    pub exposure: &'a str,
    /// How many records it holds, about.
    pub estimated_records: Option<i64>,
    /// Whether Security Operations saw activity on it lately.
    pub has_recent_security_activity: bool,
    /// Whether it serves production.
    pub is_production: bool,
}

/// An issue's risk score and what it is made of, as the issue page draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct RiskScore {
    /// From 0 to 100.
    pub score: i64,
    /// `[{ label, points }]`.
    pub factors: Value,
}

/// `volumeWeight`: records on a log scale - 0 for none, 1 at ten million or more.
fn volume_weight(records: Option<i64>) -> f64 {
    match records {
        Some(records) if records > 1 => ((records as f64).log10() / 7.0).min(1.0),
        _ => 0.0,
    }
}

/// `getRiskScore`.
pub fn risk_score(input: RiskInput<'_>) -> RiskScore {
    let mut factors = vec![(
        format!("{} severity", input.severity.as_str()),
        input.severity.risk_base(),
    )];
    let exposure_points = (10.0 * exposure_weight(input.exposure)).round() as i64;
    if exposure_points > 0 {
        factors.push((format!("Exposure: {}", input.exposure), exposure_points));
    }
    let volume_points = (6.0 * volume_weight(input.estimated_records)).round() as i64;
    if volume_points > 0 {
        factors.push(("Number of records it holds".to_string(), volume_points));
    }
    if input.has_recent_security_activity {
        factors.push((
            "Security Operations saw activity on it this week".to_string(),
            5,
        ));
    }
    if input.is_production {
        factors.push(("Production store".to_string(), 4));
    }
    RiskScore {
        score: factors
            .iter()
            .map(|(_, points)| points)
            .sum::<i64>()
            .min(100),
        factors: factors
            .into_iter()
            .map(|(label, points)| json!({ "label": label, "points": points }))
            .collect(),
    }
}

/// A rule on where data may live (`ResidencyRuleInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResidencyRule {
    /// Its name.
    pub name: String,
    /// The categories it covers: every kind of personal data when none.
    pub data_categories: Vec<String>,
    /// The people it covers, by country: everyone when none.
    pub subject_countries: Vec<String>,
    /// The regions it allows, `*` for any characters.
    pub allowed_regions: Vec<String>,
}

/// A store as a residency rule judges it (`ResidencyStoreInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResidencyStore {
    /// Where it is.
    pub region: Option<String>,
    /// Where its data is copied to.
    pub replication_regions: Vec<String>,
    /// What it holds.
    pub data_categories: Vec<String>,
    /// Whose data it holds.
    pub subject_countries: Vec<String>,
}

/// A region a rule does not allow (`ResidencyViolation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidencyViolation {
    /// The rule.
    pub rule_name: String,
    /// The region.
    pub region: String,
}

/// `PERSONAL_DATA_CATEGORIES`: what is about a person, in the sense GDPR, CCPA, LGPD and DPDP
/// use - secrets and business documents are about nobody.
pub const PERSONAL_DATA_CATEGORIES: [&str; 5] = [
    "Contact and identity",
    "Government ID",
    "Financial",
    "Health",
    "Special category",
];

/// `isPersonalDataCategory`: a category of data about people.
pub fn is_personal_data_category(category: &str) -> bool {
    PERSONAL_DATA_CATEGORIES.contains(&category)
}

/// `getSubjectCountries`: the countries whose people's data the data types say a store holds.
pub fn subject_countries(data_type_ids: &[String]) -> Vec<String> {
    data_type_ids
        .iter()
        .filter_map(|id| country_of_data_type(id))
        .map(str::to_string)
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect()
}

/// `regionMatches`: the whole region, whatever its case, `*` for any run of characters.
pub fn region_matches(pattern: &str, region: &str) -> bool {
    let wanted = pattern.trim().to_lowercase();
    let actual = region.trim().to_lowercase();
    if wanted.is_empty() || actual.is_empty() {
        return false;
    }
    let parts: Vec<&str> = wanted.split('*').collect();
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return false;
    };
    if parts.len() == 1 {
        return wanted == actual;
    }
    if first.len() + last.len() > actual.len()
        || !actual.starts_with(first)
        || !actual.ends_with(last)
    {
        return false;
    }
    let middle = &actual[first.len()..actual.len() - last.len()];
    let mut rest = middle;
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

/// `ruleCoversStore`: whether `rule` applies to `store` (based on data categories and subject countries).
pub fn rule_covers_store(rule: &ResidencyRule, store: &ResidencyStore) -> bool {
    let covers_data = store.data_categories.iter().any(|category| {
        if rule.data_categories.is_empty() {
            PERSONAL_DATA_CATEGORIES.contains(&category.as_str())
        } else {
            rule.data_categories.contains(category)
        }
    });
    covers_data
        && (rule.subject_countries.is_empty()
            || store
                .subject_countries
                .iter()
                .any(|country| rule.subject_countries.contains(country)))
}

/// Whether a residency rule of `rules` covers `store`, so that it matters where its data is.
pub fn is_residency_judged(rules: &[ResidencyRule], store: &ResidencyStore) -> bool {
    rules
        .iter()
        .any(|rule| !rule.allowed_regions.is_empty() && rule_covers_store(rule, store))
}

/// `getResidencyViolations`.
pub fn residency_violations(
    rules: &[ResidencyRule],
    store: &ResidencyStore,
) -> Vec<ResidencyViolation> {
    let regions: Vec<&String> = store
        .region
        .iter()
        .filter(|region| !region.is_empty())
        .chain(&store.replication_regions)
        .collect();
    rules
        .iter()
        .filter(|rule| !rule.allowed_regions.is_empty() && rule_covers_store(rule, store))
        .flat_map(|rule| {
            regions
                .iter()
                .filter(|region| {
                    !rule
                        .allowed_regions
                        .iter()
                        .any(|pattern| region_matches(pattern, region))
                })
                .map(|region| ResidencyViolation {
                    rule_name: rule.name.clone(),
                    region: (*region).clone(),
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::posture::exposure;
    use super::*;

    fn finding(data_type_id: &str, confidence: &str) -> SensitivityFinding {
        SensitivityFinding {
            data_type_id: data_type_id.to_string(),
            confidence: confidence.to_string(),
            custom_sensitivity: None,
            custom_category: None,
        }
    }

    #[test]
    fn a_store_is_as_sensitive_as_the_most_sensitive_data_found_with_confidence() {
        let custom = SensitivityFinding {
            custom_sensitivity: Some(Sensitivity::Internal),
            custom_category: Some("Business confidential".to_string()),
            ..finding("custom:1", "Medium")
        };
        let store = store_sensitivity(&[
            finding("email-address", "High"),
            finding("credit-card-number", "Low"),
            finding("a-type-nobody-knows", "High"),
            custom,
        ]);
        assert_eq!(store.data_type_ids, vec!["custom:1", "email-address"]);
        assert!(store.sensitivity >= Sensitivity::Internal);
        assert!(store
            .data_categories
            .contains(&"Business confidential".to_string()));
        let card = store_sensitivity(&[finding("credit-card-number", "Medium")]);
        assert_eq!(card.sensitivity, Sensitivity::Restricted);
        assert_eq!(store_sensitivity(&[]).sensitivity, Sensitivity::Public);
    }

    #[test]
    fn risk_adds_up_to_at_most_a_hundred_and_says_what_it_is_made_of() {
        let risk = risk_score(RiskInput {
            severity: Severity::Critical,
            exposure: exposure::PUBLIC,
            estimated_records: Some(10_000_000),
            has_recent_security_activity: true,
            is_production: true,
        });
        assert_eq!(risk.score, 100);
        assert_eq!(
            risk.factors,
            json!([
                { "label": "Critical severity", "points": 75 },
                { "label": "Exposure: Public", "points": 10 },
                { "label": "Number of records it holds", "points": 6 },
                { "label": "Security Operations saw activity on it this week", "points": 5 },
                { "label": "Production store", "points": 4 },
            ])
        );
        let low = risk_score(RiskInput {
            severity: Severity::Low,
            exposure: exposure::PRIVATE,
            estimated_records: Some(1),
            has_recent_security_activity: false,
            is_production: false,
        });
        assert_eq!(low.score, 0);
        assert_eq!(
            low.factors,
            json!([{ "label": "Low severity", "points": 0 }])
        );
    }

    #[test]
    fn a_region_a_rule_does_not_allow_breaks_it() {
        assert!(region_matches("eu-*", "EU-west-1"));
        assert!(!region_matches("eu-*", "us-eu-1"));
        assert!(region_matches("*-west-*", "eu-west-1"));
        assert!(!region_matches("eu*eu", "eu"));
        assert!(!region_matches("", "eu"));
        let rule = ResidencyRule {
            name: "EU data".to_string(),
            allowed_regions: vec!["eu-*".to_string()],
            ..ResidencyRule::default()
        };
        let store = ResidencyStore {
            region: Some("eu-west-1".to_string()),
            replication_regions: vec!["us-east-1".to_string()],
            data_categories: vec!["Financial".to_string()],
            subject_countries: Vec::new(),
        };
        assert_eq!(
            residency_violations(std::slice::from_ref(&rule), &store),
            vec![ResidencyViolation {
                rule_name: "EU data".to_string(),
                region: "us-east-1".to_string(),
            }]
        );
        // Secrets are no personal data; a rule for another country's people covers nobody here.
        let secrets = ResidencyStore {
            data_categories: vec!["Secrets and credentials".to_string()],
            ..store.clone()
        };
        assert!(residency_violations(std::slice::from_ref(&rule), &secrets).is_empty());
        let german = ResidencyRule {
            subject_countries: vec!["DE".to_string()],
            ..rule
        };
        assert!(residency_violations(&[german], &store).is_empty());
    }
}
