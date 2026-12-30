//! Sigma rules as detection rules hold them (`Types/SecurityEvent/SigmaRule.ts`,
//! `SigmaCorrelation.ts`, `Utils/SecurityEvent/Sigma`): one rule, or the rules a correlation
//! reads and how they go together, parsed once and read the same by every part of the product
//! that judges events with them.
//!
//! - [`yaml`] reads the YAML as Node's js-yaml does.
//! - [`rule`] parses one rule, [`rule_set`] a whole detection rule with its correlation.
//! - [`fields`] says where an event keeps the field a rule names.
//! - [`screen`] says whether an event may match a rule, before ClickHouse is asked.
//! - [`watchlists`] finds the watchlists a rule names and gives it their values.
//! - [`timeline`] finds a correlation's steps in the times its rules matched.
//!
//! What a rule becomes in ClickHouse is `ou-domain-platform`'s `sigma_clickhouse`.

pub mod fields;
pub mod rule;
pub mod rule_set;
pub mod screen;
pub mod timeline;
pub mod watchlists;
pub mod yaml;

use crate::log_parsers::js::{js_number_to_string, js_string_to_number};
use std::collections::BTreeMap;
use std::fmt;

#[cfg(any(test, feature = "testkit"))]
pub use rule::parse_rule;
pub use rule_set::{parse_definition, SigmaRuleIndex};
pub use watchlists::{SigmaWatchlist, SigmaWatchlists};

/// How bad a rule's finding is (`SigmaLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum SigmaLevel {
    /// Informational.
    Informational,
    /// Low.
    Low,
    /// Medium: what a rule that does not say is.
    #[default]
    Medium,
    /// High.
    High,
    /// Critical.
    Critical,
}

impl SigmaLevel {
    /// The level a rule's text names, whatever its case; medium when it names none.
    pub fn of(text: &str) -> Self {
        match text.to_lowercase().as_str() {
            "informational" => Self::Informational,
            "low" => Self::Low,
            "high" => Self::High,
            "critical" => Self::Critical,
            _ => Self::Medium,
        }
    }

    /// As a rule writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Informational => "informational",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

/// The modifiers a field may carry (`SIGMA_SUPPORTED_MODIFIERS`).
pub const SIGMA_SUPPORTED_MODIFIERS: [&str; 14] = [
    "contains",
    "startswith",
    "endswith",
    "all",
    "re",
    "cased",
    "gt",
    "gte",
    "lt",
    "lte",
    "cidr",
    "exists",
    "windash",
    "expand",
];

/// One value a rule compares a field with.
#[derive(Debug, Clone, PartialEq)]
pub enum SigmaValue {
    /// `null`: the field has no value.
    Null,
    /// A boolean.
    Bool(bool),
    /// A number.
    Number(f64),
    /// Text.
    Text(String),
}

impl SigmaValue {
    /// As JavaScript writes it (`String(value)`).
    pub fn to_text(&self) -> String {
        match self {
            Self::Null => "null".to_owned(),
            Self::Bool(value) => value.to_string(),
            Self::Number(value) => js_number_to_string(*value),
            Self::Text(text) => text.clone(),
        }
    }

    /// As JavaScript counts it (`Number(value)`).
    pub fn to_number(&self) -> f64 {
        match self {
            Self::Null => 0.0,
            Self::Bool(value) => f64::from(u8::from(*value)),
            Self::Number(value) => *value,
            Self::Text(text) => js_string_to_number(text),
        }
    }
}

/// A field and what its value must be (`SigmaFieldRequirement`).
#[derive(Debug, Clone, PartialEq)]
pub struct SigmaFieldRequirement {
    /// The field, as the rule names it.
    pub field: String,
    /// How its value is compared, in lower case.
    pub modifiers: Vec<String>,
    /// What with: any of them, or all with the `all` modifier.
    pub values: Vec<SigmaValue>,
}

impl SigmaFieldRequirement {
    /// Whether it carries a modifier.
    pub fn has(&self, modifier: &str) -> bool {
        self.modifiers.iter().any(|m| m == modifier)
    }
}

/// A named selection of a rule (`SigmaSelection`): any of its maps of fields, or any of its
/// keywords.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SigmaSelection {
    /// Its name.
    pub name: String,
    /// Maps of fields: every requirement of one of them.
    pub field_maps: Vec<Vec<SigmaFieldRequirement>>,
    /// Words its message holds.
    pub keywords: Vec<String>,
}

/// How many of the selections a pattern names must match.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SigmaQuantifier {
    /// At least one.
    Any,
    /// Every one.
    All,
    /// At least this many.
    Count(f64),
}

/// A rule's condition over its selections (`SigmaConditionNode`).
#[derive(Debug, Clone, PartialEq)]
pub enum SigmaConditionNode {
    /// A selection matches.
    Selection(String),
    /// Every one of these.
    And(Vec<SigmaConditionNode>),
    /// Any of these.
    Or(Vec<SigmaConditionNode>),
    /// Not this.
    Not(Box<SigmaConditionNode>),
    /// Some of the selections a pattern names (`1 of selection_*`).
    Of {
        /// How many.
        quantifier: SigmaQuantifier,
        /// `them`, a name, or the start of one and `*`.
        pattern: String,
    },
}

/// One Sigma rule (`SigmaRule`).
#[derive(Debug, Clone, PartialEq)]
pub struct SigmaRule {
    /// Its title.
    pub title: String,
    /// Its id, empty when it has none.
    pub id: String,
    /// What it looks for.
    pub description: String,
    /// How bad a match is.
    pub level: SigmaLevel,
    /// How far it has been tested.
    pub status: String,
    /// Its tags.
    pub tags: Vec<String>,
    /// The MITRE ATT&CK tactics its tags name.
    pub mitre_tactics: Vec<String>,
    /// The techniques they name.
    pub mitre_techniques: Vec<String>,
    /// The logs it is for.
    pub logsource: BTreeMap<String, String>,
    /// Its selections.
    pub selections: Vec<SigmaSelection>,
    /// How they go together.
    pub condition: SigmaConditionNode,
    /// The watchlists it names, once they are bound ([`watchlists::bind`]).
    pub watchlists: Option<SigmaWatchlists>,
}

/// How a correlation's rules go together (`SigmaCorrelationType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SigmaCorrelationType {
    /// Many events of one group.
    EventCount,
    /// Many values of a field in one group.
    ValueCount,
    /// Every rule matches for one group, in any order.
    Temporal,
    /// Every rule matches for one group, in order.
    TemporalOrdered,
    /// A value the group has not shown before.
    NewValue,
}

impl SigmaCorrelationType {
    /// Every one, in Node's order.
    pub const ALL: [Self; 5] = [
        Self::EventCount,
        Self::ValueCount,
        Self::Temporal,
        Self::TemporalOrdered,
        Self::NewValue,
    ];

    /// As a correlation writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EventCount => "event_count",
            Self::ValueCount => "value_count",
            Self::Temporal => "temporal",
            Self::TemporalOrdered => "temporal_ordered",
            Self::NewValue => "new_value",
        }
    }

    /// The type a correlation's text names.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == text)
    }

    /// Whether its rules must match together in time.
    pub fn is_temporal(self) -> bool {
        matches!(self, Self::Temporal | Self::TemporalOrdered)
    }
}

impl fmt::Display for SigmaCorrelationType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a count is compared (`SigmaComparisonOperator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SigmaComparisonOperator {
    /// More than.
    Gt,
    /// At least.
    Gte,
    /// Fewer than.
    Lt,
    /// At most.
    Lte,
    /// Exactly.
    Eq,
    /// Any other number than.
    Neq,
}

impl SigmaComparisonOperator {
    /// The operator a condition's key names.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "gt" => Self::Gt,
            "gte" => Self::Gte,
            "lt" => Self::Lt,
            "lte" => Self::Lte,
            "eq" => Self::Eq,
            "neq" => Self::Neq,
            _ => return None,
        })
    }

    /// As SQL writes it.
    pub fn sql(self) -> &'static str {
        match self {
            Self::Gt => ">",
            Self::Gte => ">=",
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Eq => "=",
            Self::Neq => "!=",
        }
    }

    /// Whether `count` compares so with `value`.
    pub fn holds(self, count: i64, value: i64) -> bool {
        match self {
            Self::Gt => count > value,
            Self::Gte => count >= value,
            Self::Lt => count < value,
            Self::Lte => count <= value,
            Self::Eq => count == value,
            Self::Neq => count != value,
        }
    }
}

/// A comparison of a correlation's count (`SigmaComparison`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SigmaComparison {
    /// How.
    pub operator: SigmaComparisonOperator,
    /// With what.
    pub value: i64,
}

/// A correlation's condition (`SigmaCorrelationCondition`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SigmaCorrelationCondition {
    /// What its count must be: every one of these.
    pub comparisons: Vec<SigmaComparison>,
    /// The fields whose values it counts.
    pub fields: Vec<String>,
}

/// How rules go together (`SigmaCorrelation`).
#[derive(Debug, Clone, PartialEq)]
pub struct SigmaCorrelation {
    /// Its title.
    pub title: String,
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it looks for.
    pub description: String,
    /// How bad a match is.
    pub level: SigmaLevel,
    /// Its tags, or its rules' when it has none.
    pub tags: Vec<String>,
    /// The MITRE ATT&CK tactics they name.
    pub mitre_tactics: Vec<String>,
    /// The techniques they name.
    pub mitre_techniques: Vec<String>,
    /// What it asks of its rules.
    pub correlation_type: SigmaCorrelationType,
    /// The rules it reads, by name or id.
    pub rules: Vec<String>,
    /// The fields whose values make a group.
    pub group_by: Vec<String>,
    /// How far apart its events may be, as written.
    pub timespan: String,
    /// The same in seconds.
    pub timespan_in_seconds: i64,
    /// Its condition.
    pub condition: SigmaCorrelationCondition,
    /// For a group field each rule keeps elsewhere: which field each keeps it in.
    pub aliases: BTreeMap<String, BTreeMap<String, String>>,
}

/// The event-count correlation a step reads, and its rules.
#[derive(Debug, Clone, PartialEq)]
pub struct SigmaCountStep {
    /// The correlation.
    pub correlation: SigmaCorrelation,
    /// Its rules.
    pub rules: Vec<SigmaRule>,
}

/// Where a step's rule is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigmaStepOrigin {
    /// In the same YAML.
    File,
    /// Another detection rule of the project.
    Project,
}

/// One rule a correlation reads (`SigmaCorrelationStep`).
#[derive(Debug, Clone, PartialEq)]
pub struct SigmaCorrelationStep {
    /// How the correlation names it.
    pub reference: String,
    /// Its title.
    pub title: String,
    /// The rule, when it is one that was found.
    pub rule: Option<SigmaRule>,
    /// The event count, when it is one.
    pub count: Option<SigmaCountStep>,
    /// Where it is.
    pub origin: SigmaStepOrigin,
}

/// What a detection rule's YAML holds (`DetectionRuleDefinition`).
#[derive(Debug, Clone, PartialEq)]
pub enum DetectionRuleDefinition {
    /// One Sigma rule.
    Single {
        /// The rule.
        rule: SigmaRule,
        /// The name other rules read it by.
        name: String,
    },
    /// A correlation and the rules it reads.
    Correlation {
        /// The correlation.
        correlation: SigmaCorrelation,
        /// Its rules, in its order.
        steps: Vec<SigmaCorrelationStep>,
        /// Those not in the YAML and not looked for yet.
        unresolved_references: Vec<String>,
    },
}

/// What a detection rule's matches are called by, whichever kind it is (`detectionRuleHeader`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetectionRuleHeader {
    /// Its title.
    pub title: String,
    /// Its Sigma id.
    pub id: String,
    /// What it looks for.
    pub description: String,
    /// How bad a match is.
    pub level: SigmaLevel,
    /// The MITRE ATT&CK tactics it names.
    pub mitre_tactics: Vec<String>,
    /// The techniques it names.
    pub mitre_techniques: Vec<String>,
}

impl DetectionRuleDefinition {
    /// What its matches are called by.
    pub fn header(&self) -> DetectionRuleHeader {
        match self {
            Self::Single { rule, .. } => DetectionRuleHeader {
                title: rule.title.clone(),
                id: rule.id.clone(),
                description: rule.description.clone(),
                level: rule.level,
                mitre_tactics: rule.mitre_tactics.clone(),
                mitre_techniques: rule.mitre_techniques.clone(),
            },
            Self::Correlation { correlation, .. } => DetectionRuleHeader {
                title: correlation.title.clone(),
                id: correlation.id.clone(),
                description: correlation.description.clone(),
                level: correlation.level,
                mitre_tactics: correlation.mitre_tactics.clone(),
                mitre_techniques: correlation.mitre_techniques.clone(),
            },
        }
    }

    /// Every Sigma rule it reads (`sigmaRulesOf`).
    pub fn rules(&self) -> Vec<&SigmaRule> {
        match self {
            Self::Single { rule, .. } => vec![rule],
            Self::Correlation { steps, .. } => steps
                .iter()
                .flat_map(|step| match (&step.rule, &step.count) {
                    (Some(rule), _) => vec![rule],
                    (None, Some(count)) => count.rules.iter().collect(),
                    (None, None) => Vec::new(),
                })
                .collect(),
        }
    }

    /// How its rules go together, when it is a correlation.
    pub fn correlation_type(&self) -> Option<SigmaCorrelationType> {
        match self {
            Self::Single { .. } => None,
            Self::Correlation { correlation, .. } => Some(correlation.correlation_type),
        }
    }

    /// The kind of rule the Dashboard calls it (`detectionRuleTypeOf`).
    pub fn rule_type(&self) -> &'static str {
        match self.correlation_type() {
            None => "single-event",
            Some(SigmaCorrelationType::EventCount) => "event-count",
            Some(SigmaCorrelationType::ValueCount) => "value-count",
            Some(SigmaCorrelationType::Temporal) => "temporal",
            Some(SigmaCorrelationType::TemporalOrdered) => "temporal-ordered",
            Some(SigmaCorrelationType::NewValue) => "new-value",
        }
    }
}
