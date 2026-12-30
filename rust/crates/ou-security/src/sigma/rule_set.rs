//! A detection rule's whole YAML (`SigmaRuleSetParser.ts`, `SigmaRuleIndex.ts`): one Sigma rule,
//! or a correlation with the rules it reads, in the same file or among the project's other rules.
//! Whatever could not be judged as written is refused, in the words the rule's form shows.

use super::rule::{parse_document, tags_of};
use super::yaml::{load_all, YamlValue};
use super::{
    DetectionRuleDefinition, SigmaComparison, SigmaComparisonOperator, SigmaConditionNode,
    SigmaCorrelation, SigmaCorrelationCondition, SigmaCorrelationStep, SigmaCorrelationType,
    SigmaCountStep, SigmaLevel, SigmaRule, SigmaStepOrigin,
};
use crate::log_parsers::js::{js_len, js_string_to_number, js_trim};
use crate::mitre::extract_mitre_from_sigma_tags;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The most documents one detection rule holds.
pub const MAX_DOCUMENTS: usize = 25;
/// The most rules a counting correlation reads.
pub const MAX_RULES: usize = 10;
/// The fewest rules a temporal correlation reads.
pub const MIN_TEMPORAL_RULES: usize = 2;
/// The most rules a temporal correlation reads.
pub const MAX_TEMPORAL_RULES: usize = 5;
/// The most fields a group is made of, or a new value.
pub const MAX_GROUP_BY_FIELDS: usize = 3;
const DAY: i64 = 24 * 60 * 60;
/// JavaScript's largest safe whole number.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const UNSUPPORTED_TYPES: [&str; 4] = ["value_sum", "value_avg", "value_percentile", "value_median"];

/// Finds another detection rule of the project by its Sigma id or name.
pub type ResolveReference<'a> = &'a dyn Fn(&str) -> Option<SigmaRule>;

fn text_of(value: Option<&YamlValue>) -> String {
    match value {
        None | Some(YamlValue::Null) => String::new(),
        Some(value) => js_trim(&value.to_text()).to_owned(),
    }
}

fn types() -> String {
    SigmaCorrelationType::ALL
        .map(SigmaCorrelationType::as_str)
        .join(", ")
}

/// A time span in seconds (`parseSigmaTimespan`): a whole number and `s`, `m`, `h`, `d` or `w`.
///
/// # Errors
///
/// When it is no such thing, or nothing.
pub fn parse_timespan(text: &str) -> Result<i64, String> {
    let refused = || {
        format!("Sigma correlation: timespan \"{text}\" must be a whole number and a unit, such as 30s, 10m, 2h or 7d.")
    };
    if !(2..=12).contains(&js_len(text)) {
        return Err(refused());
    }
    let unit = text.chars().last().ok_or_else(refused)?;
    let count = &text[..text.len() - unit.len_utf8()];
    let seconds = match unit {
        's' => 1,
        'm' => 60,
        'h' => 60 * 60,
        'd' => DAY,
        'w' => 7 * DAY,
        _ => return Err(refused()),
    };
    if !count.chars().all(|c| c.is_ascii_digit()) {
        return Err(refused());
    }
    count
        .parse::<i64>()
        .ok()
        .and_then(|count| count.checked_mul(seconds))
        .filter(|seconds| (1..=MAX_SAFE_INTEGER).contains(seconds))
        .ok_or_else(|| {
            format!("Sigma correlation: timespan \"{text}\" must be longer than nothing.")
        })
}

/// A time span in words (`describeSigmaTimespan`): "10 minutes", "1 day".
pub fn describe_timespan(seconds: i64) -> String {
    for (size, name) in [
        (7 * DAY, "week"),
        (DAY, "day"),
        (60 * 60, "hour"),
        (60, "minute"),
        (1, "second"),
    ] {
        if seconds >= size && seconds % size == 0 {
            let count = seconds / size;
            return format!("{count} {name}{}", if count == 1 { "" } else { "s" });
        }
    }
    format!("{seconds} seconds")
}

/// The names a list holds, or one name, each once (`readStringList`).
fn read_names(
    value: Option<&YamlValue>,
    what: &str,
    refuses_twice: bool,
) -> Result<Vec<String>, String> {
    let items = match value {
        None | Some(YamlValue::Null) => return Ok(Vec::new()),
        Some(YamlValue::List(items)) => items.as_slice(),
        Some(value) => std::slice::from_ref(value),
    };
    let mut names: Vec<String> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    for item in items {
        if matches!(
            item,
            YamlValue::Null | YamlValue::List(_) | YamlValue::Map(_) | YamlValue::Date(_)
        ) {
            return Err(format!(
                "Sigma correlation: every entry of {what} must be a name, not a list or a mapping."
            ));
        }
        let name = text_of(Some(item));
        if name.is_empty() {
            return Err(format!("Sigma correlation: {what} has an empty entry."));
        }
        if known.insert(name.clone()) {
            names.push(name);
        } else if refuses_twice {
            return Err(format!("Sigma correlation: {what} names \"{name}\" twice."));
        }
    }
    Ok(names)
}

fn parse_condition(value: Option<&YamlValue>) -> Result<SigmaCorrelationCondition, String> {
    let mut condition = SigmaCorrelationCondition::default();
    let entries = match value {
        None | Some(YamlValue::Null) => return Ok(condition),
        Some(value) => value
            .entries()
            .ok_or("Sigma correlation: `condition` must be a mapping, such as `gte: 10`.")?,
    };
    for (key, value) in entries {
        if key == "field" {
            condition.fields = read_names(Some(value), "`condition.field`", false)?;
            continue;
        }
        let operator = SigmaComparisonOperator::parse(key).ok_or_else(|| {
            format!("Sigma correlation: \"{key}\" is not a condition. Use gt, gte, lt, lte, eq or neq, and field for value_count and new_value.")
        })?;
        let written = text_of(Some(value));
        let number = match value {
            YamlValue::Number(number) => *number,
            _ => js_string_to_number(&written),
        };
        if number.fract() != 0.0 || !(0.0..=MAX_SAFE_INTEGER as f64).contains(&number) {
            return Err(format!(
                "Sigma correlation: condition \"{key}\" must be a whole number, not \"{written}\"."
            ));
        }
        condition.comparisons.push(SigmaComparison {
            operator,
            value: number as i64,
        });
    }
    Ok(condition)
}

fn parse_aliases(
    value: Option<&YamlValue>,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
    let entries = match value {
        None | Some(YamlValue::Null) => return Ok(BTreeMap::new()),
        Some(value) => value.entries().ok_or(
            "Sigma correlation: `aliases` must map each alias to the field every rule keeps it in.",
        )?,
    };
    let mut aliases = BTreeMap::new();
    for (alias, fields) in entries {
        let fields = fields.entries().ok_or_else(|| {
            format!("Sigma correlation: alias \"{alias}\" must map each rule to a field, such as `failed_sign_in: principalIp`.")
        })?;
        let mut by_rule = BTreeMap::new();
        for (reference, field) in fields {
            let field = text_of(Some(field));
            if field.is_empty() {
                return Err(format!(
                    "Sigma correlation: alias \"{alias}\" names no field for \"{reference}\"."
                ));
            }
            by_rule.insert(reference.clone(), field);
        }
        aliases.insert(alias.clone(), by_rule);
    }
    Ok(aliases)
}

fn parse_correlation(document: &YamlValue, index: usize) -> Result<SigmaCorrelation, String> {
    let label = format!("Sigma correlation (document {})", index + 1);
    let section = document
        .get("correlation")
        .filter(|section| section.entries().is_some())
        .ok_or_else(|| {
            format!(
                "{label}: `correlation` must be a mapping with type, rules, group-by and timespan."
            )
        })?;
    if document.get("detection").is_some() {
        return Err(format!(
            "{label}: a document is a rule (detection) or a correlation, not both."
        ));
    }
    let kind = text_of(section.get("type"));
    if UNSUPPORTED_TYPES.contains(&kind.as_str()) {
        return Err(format!(
            "Sigma correlation: type \"{kind}\" is not supported. Supported: {}.",
            types()
        ));
    }
    let correlation_type = SigmaCorrelationType::parse(&kind).ok_or_else(|| {
        let given = if kind.is_empty() {
            String::new()
        } else {
            format!(", not \"{kind}\"")
        };
        format!("{label}: `type` must be one of {}{given}.", types())
    })?;
    let rules = read_names(section.get("rules"), "`rules`", true)?;
    if rules.is_empty() {
        return Err(format!(
            "{label}: `rules` must name at least one rule, by its name or id."
        ));
    }
    let group_by = ["group-by", "group_by", "groupBy"]
        .iter()
        .find_map(|key| section.get(key));
    let group_by = read_names(group_by, "`group-by`", false)?;
    if group_by.len() > MAX_GROUP_BY_FIELDS {
        return Err(format!(
            "Sigma correlation: `group-by` takes at most {MAX_GROUP_BY_FIELDS} fields."
        ));
    }
    if matches!(section.get("timespan"), None | Some(YamlValue::Null)) {
        return Err(format!("{label}: `timespan` is required, such as 10m."));
    }
    let timespan = text_of(section.get("timespan"));
    let timespan_in_seconds = parse_timespan(&timespan)?;
    let tags = tags_of(document);
    let (mitre_tactics, mitre_techniques) = extract_mitre_from_sigma_tags(&tags);
    let title = text_of(document.get("title"));
    Ok(SigmaCorrelation {
        title: if title.is_empty() {
            "Untitled correlation".to_owned()
        } else {
            title
        },
        id: text_of(document.get("id")),
        name: text_of(document.get("name")),
        description: text_of(document.get("description")),
        level: SigmaLevel::of(&text_of(document.get("level"))),
        tags,
        mitre_tactics,
        mitre_techniques,
        correlation_type,
        rules,
        group_by,
        timespan,
        timespan_in_seconds,
        condition: parse_condition(section.get("condition"))?,
        aliases: parse_aliases(section.get("aliases"))?,
    })
}

/// The fewest events that meet a condition (`minimumCountFor`).
pub fn minimum_count(comparisons: &[SigmaComparison]) -> i64 {
    comparisons
        .iter()
        .map(|comparison| match comparison.operator {
            SigmaComparisonOperator::Gte | SigmaComparisonOperator::Eq => comparison.value,
            SigmaComparisonOperator::Gt => comparison.value.saturating_add(1),
            _ => 1,
        })
        .fold(1, i64::max)
}

/// Whether a correlation is one of its type (`validateCorrelationShape`).
fn check_shape(correlation: &SigmaCorrelation) -> Result<(), String> {
    use SigmaComparisonOperator::{Eq, Gte};
    let kind = correlation.correlation_type;
    let (rules, comparisons, fields) = (
        correlation.rules.len(),
        correlation.condition.comparisons.as_slice(),
        correlation.condition.fields.len(),
    );
    let refused = |reason: String| {
        Err(format!(
            "Sigma correlation \"{}\": {reason}",
            correlation.title
        ))
    };
    if kind.is_temporal() {
        if !(MIN_TEMPORAL_RULES..=MAX_TEMPORAL_RULES).contains(&rules) {
            return refused(format!(
                "a {kind} correlation reads {MIN_TEMPORAL_RULES} to {MAX_TEMPORAL_RULES} rules."
            ));
        }
    } else if rules > MAX_RULES {
        return refused(format!("a correlation reads at most {MAX_RULES} rules."));
    }
    let timespan = correlation.timespan_in_seconds;
    if kind == SigmaCorrelationType::NewValue {
        if !(DAY..=30 * DAY).contains(&timespan) {
            return refused("a new_value correlation's timespan is how far back \"seen before\" reaches, 1d to 30d.".to_owned());
        }
    } else if !(1..=DAY).contains(&timespan) {
        return refused("its timespan is at most 24h.".to_owned());
    }
    let reason = match kind {
        SigmaCorrelationType::EventCount if comparisons.is_empty() => {
            "an event_count correlation needs a condition, such as `gte: 10`."
        }
        SigmaCorrelationType::EventCount if fields > 0 => {
            "an event_count correlation counts events. To count the different values of a field, use value_count."
        }
        SigmaCorrelationType::ValueCount if fields == 0 => {
            "a value_count correlation needs `condition.field`, the field whose different values it counts."
        }
        SigmaCorrelationType::ValueCount if comparisons.is_empty() => {
            "a value_count correlation needs a condition, such as `gte: 5`."
        }
        SigmaCorrelationType::Temporal if fields > 0 => {
            "a temporal correlation's condition counts the rules that matched; it takes no field."
        }
        SigmaCorrelationType::Temporal => {
            let says_how_many = |comparison: &SigmaComparison| {
                comparison.operator == Gte
                    && usize::try_from(comparison.value)
                        .is_ok_and(|count| (MIN_TEMPORAL_RULES..=rules).contains(&count))
            };
            if comparisons.iter().all(says_how_many) {
                return Ok(());
            }
            return refused(format!(
                "its condition can only say how many of its {rules} rules must match, as `gte: N` with N from {MIN_TEMPORAL_RULES} to {rules}. Without one, every rule must."
            ));
        }
        SigmaCorrelationType::TemporalOrdered
            if fields > 0
                || !comparisons.iter().all(|comparison| {
                    matches!(comparison.operator, Gte | Eq)
                        && usize::try_from(comparison.value) == Ok(rules)
                }) =>
        {
            "a temporal_ordered correlation matches when every rule matches, in order. Leave its condition out."
        }
        SigmaCorrelationType::NewValue if correlation.group_by.is_empty() => {
            "a new_value correlation needs `group-by`: whose values are new, such as principalUser."
        }
        SigmaCorrelationType::NewValue if fields == 0 => {
            "a new_value correlation needs `condition.field`: the value that is new for the group, such as principalIp."
        }
        SigmaCorrelationType::NewValue if fields > MAX_GROUP_BY_FIELDS => {
            return refused(format!(
                "`condition.field` takes at most {MAX_GROUP_BY_FIELDS} fields."
            ))
        }
        SigmaCorrelationType::NewValue if !comparisons.is_empty() => {
            "a new_value correlation fires on every new value; its condition takes only `field`."
        }
        _ => return Ok(()),
    };
    refused(reason.to_owned())
}

enum SetDocument {
    Rule { name: String, rule: Box<SigmaRule> },
    Correlation(Box<SigmaCorrelation>),
}

impl SetDocument {
    fn keys(&self) -> [&str; 2] {
        match self {
            Self::Rule { name, rule } => [name, &rule.id],
            Self::Correlation(correlation) => [&correlation.name, &correlation.id],
        }
    }
}

/// The documents of one file, and which a name or an id names.
struct RuleSet<'a> {
    documents: &'a [SetDocument],
    by_key: HashMap<&'a str, usize>,
    resolve: Option<ResolveReference<'a>>,
}

impl<'a> RuleSet<'a> {
    fn read(
        documents: &'a [SetDocument],
        resolve: Option<ResolveReference<'a>>,
    ) -> Result<Self, String> {
        let mut by_key: HashMap<&str, usize> = HashMap::new();
        for (index, document) in documents.iter().enumerate() {
            for key in document.keys() {
                if key.is_empty() {
                    continue;
                }
                match by_key.insert(key, index) {
                    Some(owner) if owner != index => {
                        return Err(format!(
                            "Sigma rule: \"{key}\" names both document {} and document {}. Every name and id in the file must be its own.",
                            owner + 1,
                            index + 1
                        ))
                    }
                    _ => {}
                }
            }
        }
        Ok(Self {
            documents,
            by_key,
            resolve,
        })
    }

    fn find(&self, reference: &str) -> Option<&'a SetDocument> {
        self.by_key
            .get(reference)
            .and_then(|index| self.documents.get(*index))
    }

    /// The one correlation nothing else reads: the rule's own.
    fn outermost(&self) -> Result<&'a SigmaCorrelation, String> {
        let correlations: Vec<(usize, &SigmaCorrelation)> = self
            .documents
            .iter()
            .enumerate()
            .filter_map(|(index, document)| match document {
                SetDocument::Correlation(correlation) => Some((index, correlation.as_ref())),
                SetDocument::Rule { .. } => None,
            })
            .collect();
        if correlations.is_empty() {
            return Err("Sigma rule: several rules in one detection rule need a correlation that says how they go together. Save each rule on its own, or add a correlation document that reads them.".to_owned());
        }
        let mut read: BTreeSet<usize> = BTreeSet::new();
        for (index, correlation) in &correlations {
            for reference in &correlation.rules {
                let Some(target) = self.by_key.get(reference.as_str()) else {
                    continue;
                };
                if target == index {
                    return Err(format!(
                        "Sigma correlation \"{}\" reads itself.",
                        correlation.title
                    ));
                }
                read.insert(*target);
            }
        }
        let outermost: Vec<&SigmaCorrelation> = correlations
            .iter()
            .filter(|(index, _)| !read.contains(index))
            .map(|(_, correlation)| *correlation)
            .collect();
        let main = match outermost.as_slice() {
            [main] => *main,
            [] => return Err("Sigma rule: the correlations read each other in a circle; one of them must be the rule's, read by no other.".to_owned()),
            several => {
                let titles: Vec<String> =
                    several.iter().map(|c| format!("\"{}\"", c.title)).collect();
                return Err(format!(
                    "Sigma rule: one detection rule holds one correlation, and this file has {} that nothing else reads ({}). Save each as its own rule.",
                    several.len(),
                    titles.join(", ")
                ));
            }
        };
        for (index, document) in self.documents.iter().enumerate() {
            if let SetDocument::Rule { name, rule } = document {
                if !read.contains(&index) {
                    let name = if name.is_empty() { &rule.title } else { name };
                    return Err(format!(
                        "Sigma rule: \"{name}\" (document {}) is in the file, but no correlation reads it. Name it under a correlation's `rules`, or remove it.",
                        index + 1
                    ));
                }
            }
        }
        Ok(main)
    }

    /// A step that is itself an event count (`buildCountStep`).
    fn count_step(
        &self,
        main: &SigmaCorrelation,
        reference: &str,
        inner: &SigmaCorrelation,
    ) -> Result<SigmaCorrelationStep, String> {
        if !main.correlation_type.is_temporal() {
            return Err(format!(
                "Sigma correlation \"{}\": a {} correlation reads Sigma rules; only temporal and temporal_ordered correlations can read another correlation.",
                main.title, main.correlation_type
            ));
        }
        if inner.correlation_type != SigmaCorrelationType::EventCount {
            return Err(format!(
                "Sigma correlation \"{}\": its step \"{reference}\" is a {} correlation. A step can be a Sigma rule or an event_count correlation.",
                main.title, inner.correlation_type
            ));
        }
        check_shape(inner)?;
        let takes_enough = inner.condition.comparisons.iter().all(|comparison| {
            matches!(
                comparison.operator,
                SigmaComparisonOperator::Gt | SigmaComparisonOperator::Gte
            )
        });
        if !takes_enough {
            return Err(format!(
                "Sigma correlation \"{}\": as a step, its condition says how many events it takes (gte or gt), not fewer.",
                inner.title
            ));
        }
        let rules = inner
            .rules
            .iter()
            .map(|reference| match self.find(reference) {
                Some(SetDocument::Rule { rule, .. }) => Ok(rule.as_ref().clone()),
                Some(SetDocument::Correlation(_)) => Err(format!(
                    "Sigma correlation \"{}\": it reads \"{reference}\", another correlation. A correlation read as a step reads Sigma rules.",
                    inner.title
                )),
                None => match self.resolve {
                    None => Ok(unresolved_rule(reference)),
                    Some(resolve) => resolve(reference).ok_or_else(|| {
                        format!(
                            "Sigma correlation \"{}\": \"{reference}\" is not in this YAML, nor the name or id of one of your detection rules.",
                            inner.title
                        )
                    }),
                },
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(SigmaCorrelationStep {
            reference: reference.to_owned(),
            title: inner.title.clone(),
            rule: None,
            count: Some(SigmaCountStep {
                correlation: inner.clone(),
                rules,
            }),
            origin: SigmaStepOrigin::File,
        })
    }

    fn definition(&self) -> Result<DetectionRuleDefinition, String> {
        let main = self.outermost()?;
        check_shape(main)?;
        let mut unresolved = Vec::new();
        let mut steps = Vec::new();
        for reference in &main.rules {
            let step = |title: &str, rule: Option<SigmaRule>, origin| SigmaCorrelationStep {
                reference: reference.clone(),
                title: title.to_owned(),
                rule,
                count: None,
                origin,
            };
            steps.push(match self.find(reference) {
                Some(SetDocument::Rule { rule, .. }) => step(
                    &rule.title,
                    Some(rule.as_ref().clone()),
                    SigmaStepOrigin::File,
                ),
                Some(SetDocument::Correlation(inner)) => self.count_step(main, reference, inner)?,
                None => match self.resolve.and_then(|resolve| resolve(reference)) {
                    Some(rule) => step(&rule.title.clone(), Some(rule), SigmaStepOrigin::Project),
                    None => {
                        unresolved.push(reference.clone());
                        step(reference, None, SigmaStepOrigin::Project)
                    }
                },
            });
        }
        if self.resolve.is_some() && !unresolved.is_empty() {
            let names: Vec<String> = unresolved
                .iter()
                .map(|name| format!("\"{name}\""))
                .collect();
            return Err(format!(
                "Sigma correlation \"{}\": {} is not in this YAML, nor the name or id of one of your detection rules.",
                main.title,
                names.join(", ")
            ));
        }
        for (field, by_rule) in main
            .group_by
            .iter()
            .filter_map(|field| main.aliases.get_key_value(field))
        {
            if let Some(step) = steps
                .iter()
                .find(|step| !by_rule.contains_key(&step.reference))
            {
                return Err(format!(
                    "Sigma correlation \"{}\": alias \"{field}\" does not say which field \"{}\" keeps it in.",
                    main.title, step.reference
                ));
            }
        }
        Ok(DetectionRuleDefinition::Correlation {
            correlation: with_step_tags(main.clone(), &steps),
            steps,
            unresolved_references: unresolved,
        })
    }
}

/// A rule of the project that has not been looked for yet: it stands in its place, and matches
/// nothing.
fn unresolved_rule(reference: &str) -> SigmaRule {
    SigmaRule {
        title: reference.to_owned(),
        id: String::new(),
        description: String::new(),
        level: SigmaLevel::default(),
        status: String::new(),
        tags: Vec::new(),
        mitre_tactics: Vec::new(),
        mitre_techniques: Vec::new(),
        logsource: BTreeMap::new(),
        selections: Vec::new(),
        condition: SigmaConditionNode::Selection(reference.to_owned()),
        watchlists: None,
    }
}

/// A correlation without tags has its rules' (`withStepTags`).
fn with_step_tags(
    mut correlation: SigmaCorrelation,
    steps: &[SigmaCorrelationStep],
) -> SigmaCorrelation {
    if !correlation.tags.is_empty() {
        return correlation;
    }
    let mut tags: Vec<String> = Vec::new();
    for step in steps {
        let of_count = step
            .count
            .iter()
            .flat_map(|count| count.correlation.tags.iter())
            .chain(
                step.count
                    .iter()
                    .flat_map(|c| c.rules.iter().flat_map(|r| &r.tags)),
            );
        for tag in step.rule.iter().flat_map(|rule| &rule.tags).chain(of_count) {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
    }
    (correlation.mitre_tactics, correlation.mitre_techniques) =
        extract_mitre_from_sigma_tags(&tags);
    correlation.tags = tags;
    correlation
}

/// A detection rule's YAML (`SigmaRuleSetParser.parse`). With `resolve`, a rule the file names and
/// does not hold is one of the project's others, and one that is neither is refused; without it,
/// such a name is kept in `unresolved_references`.
///
/// # Errors
///
/// What is wrong with it, in the words the rule's form shows.
pub fn parse_definition(
    yaml: &str,
    resolve: Option<ResolveReference<'_>>,
) -> Result<DetectionRuleDefinition, String> {
    let empty = || "Sigma rule: YAML is empty.".to_owned();
    if js_trim(yaml).is_empty() {
        return Err(empty());
    }
    let documents: Vec<YamlValue> = load_all(yaml)
        .map_err(|reason| format!("Sigma rule: invalid YAML — {reason}"))?
        .into_iter()
        .filter(|document| *document != YamlValue::Null)
        .collect();
    let first = documents.first().ok_or_else(empty)?;
    if documents.len() > MAX_DOCUMENTS {
        return Err(format!(
            "Sigma rule: one detection rule holds at most {MAX_DOCUMENTS} YAML documents."
        ));
    }
    if let Some(index) = documents.iter().position(|d| d.entries().is_none()) {
        return Err(if documents.len() == 1 {
            "Sigma rule: YAML must be a mapping.".to_owned()
        } else {
            format!("Sigma rule: document {} must be a mapping.", index + 1)
        });
    }
    if documents.len() == 1 && first.get("correlation").is_none() {
        return Ok(DetectionRuleDefinition::Single {
            rule: parse_document(first)?,
            name: text_of(first.get("name")),
        });
    }
    let documents = documents
        .iter()
        .enumerate()
        .map(|(index, document)| {
            if document.get("correlation").is_some() {
                return parse_correlation(document, index)
                    .map(|correlation| SetDocument::Correlation(Box::new(correlation)));
            }
            if document.get("detection").is_none() {
                return Err(format!(
                    "Sigma rule: document {} is neither a rule (it has no `detection`) nor a correlation (it has no `correlation`).",
                    index + 1
                ));
            }
            parse_document(document)
                .map(|rule| SetDocument::Rule {
                    name: text_of(document.get("name")),
                    rule: Box::new(rule),
                })
                .map_err(|reason| format!("document {}: {reason}", index + 1))
        })
        .collect::<Result<Vec<_>, String>>()?;
    RuleSet::read(&documents, resolve)?.definition()
}

/// The project's single rules by their Sigma id and name (`indexSigmaRules`), for a correlation
/// that reads them.
#[derive(Debug, Default)]
pub struct SigmaRuleIndex {
    by_id: HashMap<String, SigmaRule>,
    by_name: HashMap<String, SigmaRule>,
}

impl SigmaRuleIndex {
    /// Indexes the YAML of the project's rules; the first to have an id or a name keeps it. A
    /// rule that cannot be read, or is itself a correlation, is none a correlation reads.
    pub fn of<'a>(rules: impl IntoIterator<Item = &'a str>) -> Self {
        let mut index = Self::default();
        for yaml in rules {
            let Ok(DetectionRuleDefinition::Single { rule, name }) = parse_definition(yaml, None)
            else {
                continue;
            };
            if !rule.id.is_empty() {
                index
                    .by_id
                    .entry(rule.id.clone())
                    .or_insert_with(|| rule.clone());
            }
            if !name.is_empty() {
                index.by_name.entry(name).or_insert(rule);
            }
        }
        index
    }

    /// The rule a reference names, by its id or else its name.
    pub fn resolve(&self, reference: &str) -> Option<SigmaRule> {
        self.by_id
            .get(reference)
            .or_else(|| self.by_name.get(reference))
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a count meets every comparison (`countMeetsComparisons`).
    fn count_meets(count: i64, comparisons: &[SigmaComparison]) -> bool {
        comparisons
            .iter()
            .all(|comparison| comparison.operator.holds(count, comparison.value))
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const FAILED: &str = "title: Failed sign-in
name: failed_sign_in
id: 11111111-1111-4111-8111-111111111111
tags:
  - attack.credential_access
  - attack.t1110
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection";
    const SUCCEEDED: &str = "title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection";
    /// Failed sign-ins followed by one that worked, as the Sigma specification writes it.
    const BRUTE_FORCE: &str = "title: Failed sign-ins, then one that worked
level: high
correlation:
  type: temporal_ordered
  rules: [many_failures, successful_sign_in]
  group-by: principalUser
  timespan: 10m
---
title: Many failures
name: many_failures
correlation:
  type: event_count
  rules: [failed_sign_in]
  group-by: [principalUser]
  timespan: 5m
  condition:
    gte: 10";

    fn correlation(section: &str) -> String {
        format!("title: C\ncorrelation:\n{section}\n---\n{FAILED}")
    }

    fn refusal(yaml: &str) -> String {
        parse_definition(yaml, None).err().unwrap_or_default()
    }

    #[test]
    fn one_rule_is_read_alone_and_its_errors_are_its_own() -> TestResult {
        let single = parse_definition(&format!("---\n{FAILED}\n---\n"), None)?;
        let DetectionRuleDefinition::Single { rule, name } = &single else {
            return Err(format!("{single:?}").into());
        };
        assert_eq!(
            (name.as_str(), rule.title.as_str()),
            ("failed_sign_in", "Failed sign-in")
        );
        assert_eq!(single.rule_type(), "single-event");
        for (yaml, words) in [
            ("", "Sigma rule: YAML is empty."),
            ("---\n---\n", "Sigma rule: YAML is empty."),
            ("- a\n- b", "Sigma rule: YAML must be a mapping."),
            (
                "title: Just a title",
                "Sigma rule: a `detection` mapping is required.",
            ),
        ] {
            assert_eq!(refusal(yaml), words, "{yaml:?}");
        }
        assert!(refusal("title: [unclosed").starts_with("Sigma rule: invalid YAML"));
        Ok(())
    }

    #[test]
    fn a_sequence_reads_an_event_count_and_a_rule_and_has_their_tags() -> TestResult {
        let yaml = format!("{BRUTE_FORCE}\n---\n{FAILED}\n---\n{SUCCEEDED}");
        let definition = parse_definition(&yaml, None)?;
        assert_eq!(definition.rule_type(), "temporal-ordered");
        let header = definition.header();
        assert_eq!(
            (header.level, header.title.as_str()),
            (SigmaLevel::High, "Failed sign-ins, then one that worked")
        );
        assert_eq!(header.mitre_tactics, ["TA0006"]);
        assert_eq!(header.mitre_techniques, ["T1110"]);
        assert_eq!(definition.rules().len(), 2);
        let DetectionRuleDefinition::Correlation {
            correlation,
            steps,
            unresolved_references,
        } = definition
        else {
            return Err("a correlation".into());
        };
        assert_eq!(
            (correlation.timespan_in_seconds, correlation.group_by),
            (600, vec!["principalUser".to_owned()])
        );
        assert!(unresolved_references.is_empty());
        let count = steps[0].count.as_ref().ok_or("a counted step")?;
        assert_eq!(minimum_count(&count.correlation.condition.comparisons), 10);
        assert_eq!(
            steps[1].rule.as_ref().map(|rule| rule.title.as_str()),
            Some("Successful sign-in")
        );
        Ok(())
    }

    #[test]
    fn a_correlation_reads_the_projects_other_rules_by_name_or_id() -> TestResult {
        let yaml = format!("{BRUTE_FORCE}\n---\n{FAILED}");
        let DetectionRuleDefinition::Correlation {
            unresolved_references,
            ..
        } = parse_definition(&yaml, None)?
        else {
            return Err("a correlation".into());
        };
        assert_eq!(unresolved_references, ["successful_sign_in"]);
        let project = SigmaRuleIndex::of([SUCCEEDED, "not: a rule", BRUTE_FORCE]);
        let resolved = parse_definition(&yaml, Some(&|name| project.resolve(name)))?;
        let DetectionRuleDefinition::Correlation { steps, .. } = resolved else {
            return Err("a correlation".into());
        };
        assert_eq!(steps[1].origin, SigmaStepOrigin::Project);
        assert_eq!(
            parse_definition(&yaml, Some(&|_| None)).err().unwrap_or_default(),
            "Sigma correlation \"Failed sign-ins, then one that worked\": \"successful_sign_in\" is not in this YAML, nor the name or id of one of your detection rules."
        );
        let failed = SigmaRuleIndex::of([FAILED]);
        assert!(failed
            .resolve("11111111-1111-4111-8111-111111111111")
            .is_some());
        Ok(())
    }

    #[test]
    fn what_could_not_be_judged_is_refused_in_the_words_of_the_form() {
        let count = "  type: event_count\n  rules: [failed_sign_in]\n  timespan: 5m\n";
        let of_type = |kind: &str, rest: &str| {
            correlation(&format!(
                "  type: {kind}\n  rules: [failed_sign_in]\n  timespan: 5m\n{rest}"
            ))
        };
        for (yaml, words) in [
            (correlation("  type: value_avg"), "Sigma correlation: type \"value_avg\" is not supported."),
            (correlation("  type: other"), "Sigma correlation (document 1): `type` must be one of event_count, value_count, temporal, temporal_ordered, new_value, not \"other\"."),
            (correlation("  type: event_count"), "Sigma correlation (document 1): `rules` must name at least one rule"),
            (correlation("  type: event_count\n  rules: [a, a]"), "Sigma correlation: `rules` names \"a\" twice."),
            (correlation("  type: event_count\n  rules: failed_sign_in"), "Sigma correlation (document 1): `timespan` is required"),
            (of_type("event_count", "  group-by: [a, b, c, d]"), "Sigma correlation: `group-by` takes at most 3 fields."),
            (of_type("event_count", "  timespam: 1"), "Sigma correlation \"C\": an event_count correlation needs a condition"),
            (correlation(&format!("{count}  condition: {{gte: 1.5}}")), "Sigma correlation: condition \"gte\" must be a whole number, not \"1.5\"."),
            (correlation(&format!("{count}  condition: {{more: 1}}")), "Sigma correlation: \"more\" is not a condition."),
            (correlation(&format!("{count}  condition: {{gte: 1, field: a}}")), "Sigma correlation \"C\": an event_count correlation counts events."),
            (of_type("value_count", "  condition: {gte: 2}"), "Sigma correlation \"C\": a value_count correlation needs `condition.field`"),
            (of_type("temporal", ""), "Sigma correlation \"C\": a temporal correlation reads 2 to 5 rules."),
            (of_type("new_value", "  condition: {field: a}"), "Sigma correlation \"C\": a new_value correlation's timespan"),
            (of_type("event_count", "  condition: {gte: 1}\n  aliases: {who: {failed_sign_in: ''}}"), "Sigma correlation: alias \"who\" names no field for \"failed_sign_in\"."),
            (of_type("event_count", "  condition: {gte: 1}\n  group-by: who\n  aliases: {who: {other: a}}"), "Sigma correlation \"C\": alias \"who\" does not say which field \"failed_sign_in\" keeps it in."),
            (correlation("  type: event_count\n  rules: [other]\n  timespan: 5m\n  condition: {gte: 1}"), "Sigma rule: \"failed_sign_in\" (document 2) is in the file, but no correlation reads it."),
            (format!("{FAILED}\n---\n{SUCCEEDED}"), "Sigma rule: several rules in one detection rule need a correlation"),
            (format!("{FAILED}\n---\n{FAILED}"), "Sigma rule: \"failed_sign_in\" names both document 1 and document 2."),
            (format!("{FAILED}\n---\ntitle: neither"), "Sigma rule: document 2 is neither a rule"),
            (format!("{FAILED}\n---\n- a"), "Sigma rule: document 2 must be a mapping."),
            (["a: 1"; 26].join("\n---\n"), "Sigma rule: one detection rule holds at most 25 YAML documents."),
        ] {
            let refused = refusal(&yaml);
            assert!(refused.starts_with(words), "{yaml}\n{refused}");
        }
    }

    #[test]
    fn time_spans_are_read_and_written_in_words() {
        for (text, seconds, words) in [
            ("30s", 30, "30 seconds"),
            ("1m", 60, "1 minute"),
            ("90m", 5400, "90 minutes"),
            ("24h", 86_400, "1 day"),
            ("2w", 1_209_600, "2 weeks"),
        ] {
            assert_eq!(parse_timespan(text), Ok(seconds));
            assert_eq!(describe_timespan(seconds), words);
        }
        for wrong in [
            "",
            "5",
            "m",
            "5 m",
            "1.5h",
            "5y",
            "-5m",
            "0m",
            "1234567890123s",
        ] {
            assert!(parse_timespan(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_count_meets_every_comparison() {
        let comparisons = |list: &[(SigmaComparisonOperator, i64)]| -> Vec<SigmaComparison> {
            list.iter()
                .map(|(operator, value)| SigmaComparison {
                    operator: *operator,
                    value: *value,
                })
                .collect()
        };
        let between = comparisons(&[
            (SigmaComparisonOperator::Gt, 4),
            (SigmaComparisonOperator::Lte, 9),
        ]);
        assert_eq!(minimum_count(&between), 5);
        assert!(count_meets(5, &between) && count_meets(9, &between));
        assert!(!count_meets(4, &between) && !count_meets(10, &between));
        assert_eq!(minimum_count(&[]), 1);
    }

    #[test]
    fn many_names_of_a_correlation_are_read_in_a_time_in_line_with_their_number() -> TestResult {
        let names: Vec<String> = (0..300_000).map(|n| format!("rule_{n}")).collect();
        let texts = names.iter().chain(&names[..1]).cloned();
        let twice = YamlValue::List(texts.map(YamlValue::Text).collect());
        assert_eq!(read_names(Some(&twice), "rules", false)?, names);
        let refused = read_names(Some(&twice), "rules", true);
        assert_eq!(
            refused.err().as_deref(),
            Some("Sigma correlation: rules names \"rule_0\" twice.")
        );
        Ok(())
    }
}
