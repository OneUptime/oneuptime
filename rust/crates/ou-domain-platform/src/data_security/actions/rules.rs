//! `draft_data_security_rule` and `save_data_security_rule`
//! (Node's `DataSecurityRuleDraft.ts`, `RuleDraftPrompt.ts`, `RuleFromSentence.ts` and
//! `DataSecurityRuleTools.ts` at `9d77202ce4e`).

use super::gates::{
    arg_string, ActionContext, ActionEffects, ActionExecutionResult, ActionRefusal, PreparedAction,
};
use super::people::{find_named_labels, find_named_people, NamedLabel, NamedPeople};
use super::words::{
    asks_because, card_kinds, card_lines, changes, plain_list, plural_changes, quoted, quoted_list,
    result_card, rule_citation, rule_draft_citation, stops_working, store_in_region, titles,
    CitationTarget, MAX_NAMES_ON_A_CARD, TEMPLATE_NAME, TEMPLATE_RULE_CLOUD_TAG_MATCHES,
    TEMPLATE_RULE_DESCRIPTION_MATCHES, TEMPLATE_RULE_HAS_LABELS, TEMPLATE_RULE_NAME_MATCHES,
    TERM_EVERY_STORE, TERM_PERSONAL_DATA,
};
use super::{DRAFT_DATA_SECURITY_RULE, SAVE_DATA_SECURITY_RULE};
use crate::data_security::ai::call::{ask_within, CallRequest, Feature, RunBounds};
use crate::data_security::ai::input::{
    build_rule_from_sentence_prompt, MAX_RULE_DRAFT_NAMES, MAX_RULE_SENTENCE_LENGTH,
};
use crate::data_security::ai::strict_answer::answer_json_text;
use crate::data_security::checks::check_of;
use crate::data_security::cloud_region_country::known_cloud_regions;
use crate::data_security::risk::{
    residency_violations, rule_covers_store, ResidencyRule, ResidencyStore,
};
use crate::rule_run::{RuleRunRequest, RULE_CANNOT_BE_RUN};
use crate::rule_run_permission::assert_can_run_rule;
use ou_ai::setup_actions::words::{Sentence, SentenceValue};
use ou_ai::INTERACTIVE_AI_GENERATION_TIMEOUT_MS;
use ou_database_agent::js::{utf16_len, utf16_prefix};
use ou_db_pg::{find_table, DbError, PgRow};
use ou_model_hooks::linear_pattern::linear_regexp;
use ou_model_hooks::resource_rules::{matches_rule, ruled_resource};
use ou_model_hooks::rule_evaluation::RuleEvaluation;
use ou_wire::ExceptionCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// Schema keys allowed for `draft_data_security_rule`.
pub const DRAFT_RULE_SCHEMA_KEYS: &[&str] = &["sentence"];

const MAX_RULE_NAME_LENGTH: usize = 100;
const MAX_RULE_DESCRIPTION_LENGTH: usize = 500;
const MAX_RULE_PATTERN_LENGTH: usize = 300;
const MAX_RULE_LIST_ITEMS: usize = 20;
const MAX_RULE_REGIONS: usize = 100;
const MAX_RULE_DRAFT_REASON_LENGTH: usize = 300;
pub const RULE_DRAFT_MAX_COMPLETION_TOKENS: u32 = 1_500;
const RULE_DRAFT_ATTEMPTS: usize = 2;
const MIN_RULE_SENTENCE_LENGTH: usize = 6;
/// The most stores of a project a preview reads (`LIMIT_PER_PROJECT`): the rules' engine reads
/// as many.
const MAX_PREVIEW_STORES: u32 = 10_000;
const MAX_STORES_NAMED_FOR_MODEL: usize = 20;
/// The most passes a rule just saved is run in; the rest waits for Run Now.
const MAX_RUN_PASSES: usize = 50;

/// Where the prepare keeps what a draft names, on the call: what the card shows is what is saved.
/// The model never writes it (its schema does not take it).
const RESOLVED_KEY: &str = "resolved";

pub const ALL_DATA_CATEGORIES: &[&str] = &[
    "Contact and identity",
    "Government ID",
    "Financial",
    "Health",
    "Special category",
    "Secrets and credentials",
    "Business confidential",
];

const RULE_SENTENCE_MISSING_MESSAGE: &str =
    "Say the rule in a sentence, such as: EU personal data must stay in the EU.";
const RULE_SENTENCE_TOO_LONG_MESSAGE: &str = "Say the rule in at most 1,000 characters.";
const RULE_NO_ANSWER_MESSAGE: &str =
    "OneUptime AI did not answer with a rule. Try again, or say it differently.";
const RULE_UNUSABLE_MESSAGE: &str = "OneUptime AI could not draft a rule OneUptime can save from that sentence. Say it differently, or write the rule in Data Security's Settings.";

pub const RULE_FROM_SENTENCE_SYSTEM_PROMPT: &str = "\
You draft one Data Security rule for OneUptime from a person's sentence. A rule is one of three kinds:
- residency: which kinds of personal data, about people of which countries, may be kept only in which cloud regions. A data store that holds such data in any other region breaks it.
- owner: who owns every data store whose name, description, cloud tags or labels match. Owners are emailed each new issue on their stores.
- label: which labels every data store whose name, description, cloud tags or labels match gets.

The user message is one JSON value of data: the person's sentence; dataCategories, the kinds of data a residency rule can name; cloudRegions, the regions OneUptime knows, each with its cloud and the country it keeps its data in (EEA marks the European Economic Area); and the project's labels and teams, by name. It never holds a data store, anything found in one, or a person.

Draft the rule the sentence asks for, of the kind it asks for. A rule has these fields:
- kind: one of \"residency\", \"owner\", \"label\".
- name: a short name, at most 100 characters, such as \"EU personal data stays in the EU\".
- description: one sentence of what the rule does.
- residency only: dataCategories, from \"Contact and identity\", \"Government ID\", \"Financial\", \"Health\", \"Special category\", \"Secrets and credentials\", \"Business confidential\", or [] for every kind of personal data; subjectCountries, the ISO 3166-1 alpha-2 codes of the countries of the people the data is about, or [] for anyone; allowedRegions, every region the data may be kept in, as cloudRegions names them - a * matches any characters, such as eu-* for every AWS region in the EU and europe-* for every Google Cloud region in Europe. \"In the EU\" or \"in Europe\" names every EEA region of every cloud, Azure's by name.
- owner and label only: what a store must match, each optional and all of them must hold - nameRegexPattern and descriptionRegexPattern, a regular expression matched against the store's name or description, ignoring case; cloudTagPattern, a regular expression matched against each of the store's cloud tags, written key=value; matchLabels, labels the store has, by name from labels. Leave them all out only when the sentence means every store. A regular expression uses no backreference and no lookaround.
- owner only: owners, each member by the name or email address the sentence gives, and each team by its name from teams.
- label only: labelsToAdd, labels by name from labels.

Answer with JSON only, no other text, in this form:
{\"rule\":{\"kind\":\"residency\",\"name\":\"...\",\"description\":\"...\",\"dataCategories\":[],\"subjectCountries\":[],\"allowedRegions\":[\"...\"]},\"reason\":\"one sentence of at most 30 words\"}
or, when the sentence asks for no rule of these kinds, or for one that names nothing a rule can hold:
{\"rule\":null,\"reason\":\"one sentence of at most 30 words\"}

previousDraft, when present, says what was wrong with your last answer: write one without that problem.";

/// Kind of Data Security rule (`DataSecurityRuleKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    Residency,
    Owner,
    Label,
}

impl RuleKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "residency" => Some(Self::Residency),
            "owner" => Some(Self::Owner),
            "label" => Some(Self::Label),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Residency => "residency",
            Self::Owner => "owner",
            Self::Label => "label",
        }
    }

    /// The kind's table, by which its rules are run too.
    const fn table(self) -> &'static str {
        match self {
            Self::Residency => "DataSecurityResidencyRule",
            Self::Owner => "DataStoreOwnerRule",
            Self::Label => "DataStoreLabelRule",
        }
    }

    pub fn page(self) -> CitationTarget {
        match self {
            Self::Residency => CitationTarget::residency_rules_page(),
            Self::Owner => CitationTarget::owner_rules_page(),
            Self::Label => CitationTarget::label_rules_page(),
        }
    }
}

/// Parsed rule draft (`DataSecurityRuleDraft`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleDraft {
    pub kind: RuleKind,
    pub name: String,
    pub description: String,
    pub data_categories: Vec<String>,
    pub subject_countries: Vec<String>,
    pub allowed_regions: Vec<String>,
    pub name_regex_pattern: String,
    pub description_regex_pattern: String,
    pub cloud_tag_pattern: String,
    pub match_labels: Vec<String>,
    pub owners: Vec<String>,
    pub labels_to_add: Vec<String>,
}

fn collapse_text(val: Option<&Value>, max_len: usize) -> String {
    val.and_then(Value::as_str)
        .map(|s| {
            let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
            utf16_prefix(&collapsed, max_len).to_string()
        })
        .unwrap_or_default()
}

fn read_list(val: Option<&Value>, max_item_len: usize, max_items: usize) -> Vec<String> {
    let Some(items) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let text = collapse_text(Some(item), max_item_len);
        if !text.is_empty() && !out.contains(&text) {
            out.push(text);
        }
        if out.len() >= max_items {
            break;
        }
    }
    out
}

/// `readDataSecurityRuleDraft`.
pub fn parse_rule_draft(val: &Value) -> Option<RuleDraft> {
    let fields = val.as_object()?;
    let kind = RuleKind::parse(fields.get("kind")?.as_str()?)?;
    let data_categories: Vec<String> =
        read_list(fields.get("dataCategories"), 100, MAX_RULE_LIST_ITEMS)
            .into_iter()
            .filter(|c| ALL_DATA_CATEGORIES.contains(&c.as_str()))
            .collect();
    let subject_countries: Vec<String> =
        read_list(fields.get("subjectCountries"), 2, MAX_RULE_LIST_ITEMS)
            .into_iter()
            .map(|c| c.to_uppercase())
            .collect();
    let allowed_regions: Vec<String> =
        read_list(fields.get("allowedRegions"), 64, MAX_RULE_REGIONS)
            .into_iter()
            .map(|r| {
                r.to_lowercase()
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect()
            })
            .collect();

    Some(RuleDraft {
        kind,
        name: collapse_text(fields.get("name"), MAX_RULE_NAME_LENGTH),
        description: collapse_text(fields.get("description"), MAX_RULE_DESCRIPTION_LENGTH),
        data_categories,
        subject_countries,
        allowed_regions,
        name_regex_pattern: collapse_text(fields.get("nameRegexPattern"), MAX_RULE_PATTERN_LENGTH),
        description_regex_pattern: collapse_text(
            fields.get("descriptionRegexPattern"),
            MAX_RULE_PATTERN_LENGTH,
        ),
        cloud_tag_pattern: collapse_text(fields.get("cloudTagPattern"), MAX_RULE_PATTERN_LENGTH),
        match_labels: read_list(fields.get("matchLabels"), 100, MAX_RULE_LIST_ITEMS),
        owners: read_list(fields.get("owners"), 200, MAX_RULE_LIST_ITEMS),
        labels_to_add: read_list(fields.get("labelsToAdd"), 100, MAX_RULE_LIST_ITEMS),
    })
}

fn is_valid_region_pattern(region: &str) -> bool {
    let bytes = region.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    let first_ok = first.is_ascii_lowercase() || first.is_ascii_digit() || first == b'*';
    first_ok
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'*' || b == b'-')
}

fn is_valid_country_code(country: &str) -> bool {
    let bytes = country.as_bytes();
    bytes.len() == 2 && bytes.iter().all(|b| b.is_ascii_uppercase())
}

/// `getDataSecurityRuleDraftProblem`.
pub fn rule_draft_problem(draft: &RuleDraft) -> Option<String> {
    if draft.name.is_empty() {
        return Some("A rule needs a name.".to_string());
    }
    if draft.kind == RuleKind::Residency {
        if draft.allowed_regions.is_empty() {
            return Some(
                "A residency rule names at least one region the data may be kept in.".to_string(),
            );
        }
        if let Some(bad) = draft
            .allowed_regions
            .iter()
            .find(|r| !is_valid_region_pattern(r))
        {
            return Some(format!(
                "{} is not a region. Regions are written as a cloud names them, such as eu-west-1, europe-west4 or westeurope; * matches any characters.",
                quoted(bad)
            ));
        }
        if let Some(bad) = draft
            .subject_countries
            .iter()
            .find(|c| !is_valid_country_code(c))
        {
            return Some(format!(
                "{} is not a country's two-letter code, such as DE or FR.",
                quoted(bad)
            ));
        }
        return None;
    }
    if draft.kind == RuleKind::Owner && draft.owners.is_empty() {
        return Some(
            "An owner rule names at least one member or team who owns the stores it matches."
                .to_string(),
        );
    }
    if draft.kind == RuleKind::Label && draft.labels_to_add.is_empty() {
        return Some(
            "A label rule names at least one label the stores it matches get.".to_string(),
        );
    }
    None
}

/// Which pattern of a draft cannot run, none when all can (`getRuleDraftPatternProblem`): each is
/// compiled as the rules' engine compiles it, as the JavaScript regular expression it is.
pub fn rule_draft_pattern_problem(draft: &RuleDraft) -> Option<String> {
    if draft.kind == RuleKind::Residency {
        return None;
    }
    for (field, pattern) in [
        ("nameRegexPattern", draft.name_regex_pattern.as_str()),
        (
            "descriptionRegexPattern",
            draft.description_regex_pattern.as_str(),
        ),
        ("cloudTagPattern", draft.cloud_tag_pattern.as_str()),
    ] {
        if pattern.is_empty() {
            continue;
        }
        if linear_regexp(pattern, "i").is_err() {
            return Some(format!(
                "{field} {} is not a regular expression OneUptime can run: it does not compile, or uses a backreference.",
                quoted(pattern)
            ));
        }
    }
    None
}

fn is_draft_for_every_store(draft: &RuleDraft) -> bool {
    draft.name_regex_pattern.is_empty()
        && draft.description_regex_pattern.is_empty()
        && draft.cloud_tag_pattern.is_empty()
        && draft.match_labels.is_empty()
}

fn to_json_draft(draft: &RuleDraft) -> Value {
    let mut obj = Map::new();
    obj.insert("kind".to_string(), json!(draft.kind.as_str()));
    obj.insert("name".to_string(), json!(draft.name));
    obj.insert("description".to_string(), json!(draft.description));
    if draft.kind == RuleKind::Residency {
        obj.insert("dataCategories".to_string(), json!(draft.data_categories));
        obj.insert(
            "subjectCountries".to_string(),
            json!(draft.subject_countries),
        );
        obj.insert("allowedRegions".to_string(), json!(draft.allowed_regions));
    } else {
        if !draft.name_regex_pattern.is_empty() {
            obj.insert(
                "nameRegexPattern".to_string(),
                json!(draft.name_regex_pattern),
            );
        }
        if !draft.description_regex_pattern.is_empty() {
            obj.insert(
                "descriptionRegexPattern".to_string(),
                json!(draft.description_regex_pattern),
            );
        }
        if !draft.cloud_tag_pattern.is_empty() {
            obj.insert(
                "cloudTagPattern".to_string(),
                json!(draft.cloud_tag_pattern),
            );
        }
        if !draft.match_labels.is_empty() {
            obj.insert("matchLabels".to_string(), json!(draft.match_labels));
        }
        if draft.kind == RuleKind::Owner {
            obj.insert("owners".to_string(), json!(draft.owners));
        } else {
            obj.insert("labelsToAdd".to_string(), json!(draft.labels_to_add));
        }
    }
    Value::Object(obj)
}

// ============================================================================
// LLM Answer Parsing (`readRuleDraftAnswer`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleDraftAnswer {
    Draft {
        draft: Box<RuleDraft>,
        reason: String,
    },
    None {
        reason: String,
    },
}

fn clean_one_line(raw: &str, max_len: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    utf16_prefix(&collapsed, max_len).to_string()
}

fn read_strict_pattern(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
            if utf16_len(&collapsed) > MAX_RULE_PATTERN_LENGTH {
                return Err(());
            }
            Ok(Some(collapsed))
        }
        _ => Err(()),
    }
}

pub fn read_rule_draft_answer(content: &str) -> Option<RuleDraftAnswer> {
    let json_text = answer_json_text(content)?;
    let parsed: Value = serde_json::from_str(json_text).ok()?;
    let root = parsed.as_object()?;
    let reason = match root.get("reason") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => clean_one_line(s, MAX_RULE_DRAFT_REASON_LENGTH),
        _ => return None,
    };
    let rule_val = root.get("rule")?;
    if rule_val.is_null() {
        return Some(RuleDraftAnswer::None { reason });
    }
    let rule_obj = rule_val.as_object()?;
    let kind_str = rule_obj.get("kind")?.as_str()?;
    let _kind = RuleKind::parse(kind_str)?;
    let name = rule_obj.get("name")?.as_str()?;
    if name.trim().is_empty() {
        return None;
    }
    // Enforce `whenTooLong: "refuse"` on pattern fields, matching `RULE_DRAFT_ANSWER`.
    let _ = read_strict_pattern(rule_obj, "nameRegexPattern").ok()?;
    let _ = read_strict_pattern(rule_obj, "descriptionRegexPattern").ok()?;
    let _ = read_strict_pattern(rule_obj, "cloudTagPattern").ok()?;

    let draft = parse_rule_draft(rule_val)?;
    Some(RuleDraftAnswer::Draft {
        draft: Box::new(draft),
        reason,
    })
}

// ============================================================================
// Preview (`previewDataSecurityRule`)
// ============================================================================

#[derive(Debug, Clone)]
struct PreviewStore {
    id: Uuid,
    name: String,
    region: String,
}

#[derive(Debug, Clone)]
struct RulePreview {
    matched: Vec<PreviewStore>,
    breaking: Vec<PreviewStore>,
    match_labels: Vec<NamedLabel>,
    labels_to_add: Vec<NamedLabel>,
    owners: NamedPeople,
    not_found: Vec<String>,
}

fn row_uuid(row: &PgRow, key: &str) -> Option<Uuid> {
    row_uuid_of(row.get(key))
}

fn row_uuid_of(value: Option<&Value>) -> Option<Uuid> {
    value
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
}

fn row_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn row_string_vec(row: &PgRow, key: &str) -> Vec<String> {
    row.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The conditions of an owner or a label rule, as its form keeps them.
fn conditions_of(draft: &RuleDraft, match_label_ids: &[Uuid]) -> Map<String, Value> {
    let mut rule = Map::new();
    for (column, pattern) in [
        ("nameRegexPattern", &draft.name_regex_pattern),
        ("descriptionRegexPattern", &draft.description_regex_pattern),
        ("cloudTagPattern", &draft.cloud_tag_pattern),
    ] {
        if !pattern.is_empty() {
            rule.insert(column.to_string(), json!(pattern));
        }
    }
    if !match_label_ids.is_empty() {
        rule.insert("matchLabels".to_string(), id_rows(match_label_ids));
    }
    rule
}

/// Rows of a rule's lists, as its form sends them: each by its id.
fn id_rows(ids: &[Uuid]) -> Value {
    ids.iter().map(|id| json!({ "_id": id })).collect()
}

/// The project's stores that are not archived and the person may read, the newest first.
async fn read_stores(
    ctx: &ActionContext<'_>,
    select: Map<String, Value>,
) -> Result<Vec<PgRow>, DbError> {
    let table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    query.insert("isArchived".to_string(), Value::Bool(false));
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            MAX_PREVIEW_STORES,
            ctx.props,
            false,
        )
        .await?;
    Ok(found.rows)
}

fn selecting(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

async fn preview_rule(ctx: &ActionContext<'_>, draft: &RuleDraft) -> Result<RulePreview, DbError> {
    let empty: [String; 0] = [];
    let match_label_names: &[String] = if draft.kind == RuleKind::Residency {
        &empty
    } else {
        &draft.match_labels
    };
    let add_label_names: &[String] = if draft.kind == RuleKind::Label {
        &draft.labels_to_add
    } else {
        &empty
    };

    let (match_labels, labels_to_add, owners) = tokio::try_join!(
        find_named_labels(ctx, match_label_names),
        find_named_labels(ctx, add_label_names),
        async {
            if draft.kind == RuleKind::Owner {
                find_named_people(ctx, &draft.owners).await
            } else {
                Ok(NamedPeople::default())
            }
        }
    )?;

    let mut not_found = Vec::new();
    not_found.extend(match_labels.not_found);
    not_found.extend(labels_to_add.not_found);
    not_found.extend(owners.not_found.clone());

    let mut preview = RulePreview {
        matched: Vec::new(),
        breaking: Vec::new(),
        match_labels: match_labels.labels,
        labels_to_add: labels_to_add.labels,
        owners,
        not_found,
    };

    if draft.kind == RuleKind::Residency {
        let rule = ResidencyRule {
            name: draft.name.clone(),
            data_categories: draft.data_categories.clone(),
            subject_countries: draft.subject_countries.clone(),
            allowed_regions: draft.allowed_regions.clone(),
        };
        let check = check_of("residency-violation");
        let select = selecting(&[
            "_id",
            "name",
            "kind",
            "region",
            "sensitivity",
            "sensitivityOverride",
            "dataCategories",
            "subjectCountries",
            "posture",
        ]);

        for store in read_stores(ctx, select).await? {
            let Some(id) = row_uuid(&store, "_id") else {
                continue;
            };
            let kind = row_str(&store, "kind").unwrap_or_default();
            if let Some(check) = check {
                if !check.applies_to_kind(&kind) {
                    continue;
                }
            }
            let effective_sensitivity = row_str(&store, "sensitivityOverride")
                .or_else(|| row_str(&store, "sensitivity"))
                .unwrap_or_default();
            if effective_sensitivity == "Public" {
                continue;
            }
            let replication_regions = store
                .get("posture")
                .and_then(Value::as_object)
                .and_then(|p| p.get("replicationRegions"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let input = ResidencyStore {
                region: row_str(&store, "region"),
                replication_regions,
                data_categories: row_string_vec(&store, "dataCategories"),
                subject_countries: row_string_vec(&store, "subjectCountries"),
            };
            if !rule_covers_store(&rule, &input) {
                continue;
            }
            let entry = PreviewStore {
                id,
                name: row_str(&store, "name").unwrap_or_else(|| id.to_string()),
                region: input.region.clone().unwrap_or_default(),
            };
            preview.matched.push(entry.clone());
            let violations = residency_violations(std::slice::from_ref(&rule), &input);
            if let Some(first) = violations.first() {
                preview.breaking.push(PreviewStore {
                    id: entry.id,
                    name: entry.name,
                    region: first.region.clone(),
                });
            }
        }
        return Ok(preview);
    }

    // What Run Now would match, asked of the rules' own engine, among the stores the person may
    // read: only those are named or counted.
    let kind = ruled_resource("DataStore")
        .ok_or_else(|| DbError::Database("no rule is over data stores".to_string()))?;
    let label_ids: Vec<Uuid> = preview.match_labels.iter().map(|label| label.id).collect();
    let rule = conditions_of(draft, &label_ids);
    let mut select = selecting(&["_id", "name", "description", "cloudTags"]);
    if !label_ids.is_empty() {
        select.insert("labels".to_string(), json!({ "_id": true }));
    }
    let evaluation = RuleEvaluation::of("a data store rule, in a preview", Some(ctx.project_id));
    for store in read_stores(ctx, select).await? {
        let Some(id) = row_uuid(&store, "_id") else {
            continue;
        };
        if evaluation.matches(|| matches_rule(kind, &rule, &store)) {
            preview.matched.push(PreviewStore {
                id,
                name: row_str(&store, "name").unwrap_or_else(|| id.to_string()),
                region: String::new(),
            });
        }
    }

    Ok(preview)
}

// ============================================================================
// Card & Model Formatting
// ============================================================================

fn describe_conditions(draft: &RuleDraft, match_labels: &[NamedLabel]) -> SentenceValue {
    if is_draft_for_every_store(draft) {
        return SentenceValue::TermInSentence(TERM_EVERY_STORE);
    }
    let mut conds = Vec::new();
    if !draft.name_regex_pattern.is_empty() {
        conds.push(Sentence::of(
            TEMPLATE_RULE_NAME_MATCHES,
            vec![(
                "pattern",
                SentenceValue::Text(quoted(&draft.name_regex_pattern)),
            )],
        ));
    }
    if !draft.description_regex_pattern.is_empty() {
        conds.push(Sentence::of(
            TEMPLATE_RULE_DESCRIPTION_MATCHES,
            vec![(
                "pattern",
                SentenceValue::Text(quoted(&draft.description_regex_pattern)),
            )],
        ));
    }
    if !draft.cloud_tag_pattern.is_empty() {
        conds.push(Sentence::of(
            TEMPLATE_RULE_CLOUD_TAG_MATCHES,
            vec![(
                "pattern",
                SentenceValue::Text(quoted(&draft.cloud_tag_pattern)),
            )],
        ));
    }
    if !match_labels.is_empty() {
        let names: Vec<String> = match_labels.iter().map(|l| l.name.clone()).collect();
        conds.push(Sentence::of(
            TEMPLATE_RULE_HAS_LABELS,
            vec![("labels", quoted_list(&names))],
        ));
    }
    SentenceValue::List(conds)
}

fn stores_on_card(stores: &[PreviewStore], with_region: bool) -> SentenceValue {
    SentenceValue::List(
        stores
            .iter()
            .take(MAX_NAMES_ON_A_CARD)
            .map(|store| {
                if with_region && !store.region.is_empty() {
                    store_in_region(&store.name, &store.region)
                } else {
                    Sentence::of(
                        TEMPLATE_NAME,
                        vec![("name", SentenceValue::Text(quoted(&store.name)))],
                    )
                }
            })
            .collect(),
    )
}

/// The kinds of data a residency rule is about, each in words of its own language.
fn categories_on_card(categories: &[String]) -> SentenceValue {
    let named: Vec<Sentence> = categories
        .iter()
        .filter_map(|category| {
            let mut known = ALL_DATA_CATEGORIES.iter().copied();
            known.find(|known| known == category)
        })
        .map(|category| {
            Sentence::of(
                TEMPLATE_NAME,
                vec![("name", SentenceValue::TermInSentence(category))],
            )
        })
        .collect();
    if named.is_empty() {
        SentenceValue::Term(TERM_PERSONAL_DATA)
    } else {
        SentenceValue::List(named)
    }
}

fn describe_draft_card(draft: &RuleDraft, preview: &RulePreview) -> (Vec<Sentence>, Vec<Sentence>) {
    let mut change_lines = Vec::new();
    let mut stop_lines = Vec::new();

    let matches = if preview.matched.is_empty() {
        Sentence::counting(plural_changes::RULE_MATCHES_NO_STORE, 0, Vec::new())
    } else {
        Sentence::counting(
            plural_changes::RULE_MATCHES_STORES,
            preview.matched.len() as i64,
            vec![(
                "stores",
                stores_on_card(&preview.matched, draft.kind == RuleKind::Residency),
            )],
        )
    };

    if draft.kind == RuleKind::Residency {
        let categories = categories_on_card(&draft.data_categories);
        if !draft.subject_countries.is_empty() {
            change_lines.push(Sentence::of(
                changes::RESIDENCY_RULE_FOR_COUNTRIES,
                vec![
                    ("categories", categories),
                    ("countries", plain_list(&draft.subject_countries)),
                    ("regions", quoted_list(&draft.allowed_regions)),
                ],
            ));
        } else {
            change_lines.push(Sentence::of(
                changes::RESIDENCY_RULE,
                vec![
                    ("categories", categories),
                    ("regions", quoted_list(&draft.allowed_regions)),
                ],
            ));
        }
        change_lines.push(matches);
        if !preview.breaking.is_empty() {
            change_lines.push(Sentence::counting(
                plural_changes::RESIDENCY_BREAKING_STORES,
                preview.breaking.len() as i64,
                vec![("stores", stores_on_card(&preview.breaking, true))],
            ));
        }
        change_lines.push(Sentence::plain(changes::RESIDENCY_ISSUES_OPEN));
        return (change_lines, stop_lines);
    }

    let conditions = describe_conditions(draft, &preview.match_labels);
    if draft.kind == RuleKind::Owner {
        let mut owner_names: Vec<String> = preview
            .owners
            .users
            .iter()
            .map(|u| u.name.clone())
            .collect();
        owner_names.extend(preview.owners.teams.iter().map(|t| t.name.clone()));
        change_lines.push(Sentence::of(
            changes::OWNER_RULE,
            vec![
                ("owners", plain_list(&owner_names)),
                ("conditions", conditions),
            ],
        ));
    } else {
        let labels: Vec<String> = preview
            .labels_to_add
            .iter()
            .map(|l| l.name.clone())
            .collect();
        change_lines.push(Sentence::of(
            changes::LABEL_RULE,
            vec![("labels", quoted_list(&labels)), ("conditions", conditions)],
        ));
        stop_lines.push(Sentence::of(
            stops_working::LABELS_CHANGE_WHO_READS,
            vec![("labels", quoted_list(&labels))],
        ));
    }
    change_lines.push(matches);
    change_lines.push(Sentence::plain(changes::RULE_APPLIED_TO_STORES_TODAY));
    (change_lines, stop_lines)
}

fn describe_draft_for_model(draft: &RuleDraft, reason: &str, preview: &RulePreview) -> String {
    let mut lines = vec![
        format!(
            "Draft (pass it to {SAVE_DATA_SECURITY_RULE} unchanged): {}",
            to_json_draft(draft)
        ),
        format!("Why: {reason}"),
        format!(
            "It matches {} store(s) the person may see today{}.",
            preview.matched.len(),
            if draft.kind == RuleKind::Residency {
                format!(", and {} break it", preview.breaking.len())
            } else {
                String::new()
            }
        ),
    ];

    let named = |stores: &[PreviewStore]| -> String {
        let shown: Vec<String> = stores
            .iter()
            .take(MAX_STORES_NAMED_FOR_MODEL)
            .map(|store| {
                if !store.region.is_empty() {
                    format!("{} ({})", quoted(&store.name), store.region)
                } else {
                    quoted(&store.name)
                }
            })
            .collect();
        let more = stores.len().saturating_sub(shown.len());
        if more > 0 {
            format!("{}, and {more} more", shown.join(", "))
        } else {
            shown.join(", ")
        }
    };

    if draft.kind == RuleKind::Residency {
        if !preview.breaking.is_empty() {
            lines.push(format!(
                "Stores that break it: {}.",
                named(&preview.breaking)
            ));
        }
        let breaking_ids: HashSet<Uuid> = preview.breaking.iter().map(|s| s.id).collect();
        let keeping: Vec<PreviewStore> = preview
            .matched
            .iter()
            .filter(|s| !breaking_ids.contains(&s.id))
            .cloned()
            .collect();
        if !keeping.is_empty() {
            lines.push(format!("Stores that keep to it: {}.", named(&keeping)));
        }
    } else if !preview.matched.is_empty() {
        lines.push(format!("Stores it matches: {}.", named(&preview.matched)));
    }

    if !preview.not_found.is_empty() {
        let missing = preview
            .not_found
            .iter()
            .map(|n| quoted(n))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "Not found in the project: {missing}. Ask the person who or which they meant before you save it."
        ));
    }

    lines.join("\n")
}

// ============================================================================
// draft_data_security_rule
// ============================================================================

async fn read_project_names(ctx: &ActionContext<'_>, table_name: &str) -> Vec<String> {
    let Some(table) = find_table(table_name) else {
        return Vec::new();
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = ["_id", "name"]
        .iter()
        .map(|col| ((*col).to_string(), Value::Bool(true)))
        .collect();
    match ctx
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            MAX_RULE_DRAFT_NAMES as u32,
            ctx.props,
            false,
        )
        .await
    {
        Ok(found) => found
            .rows
            .iter()
            .filter_map(|row| row_str(row, "name"))
            .collect(),
        Err(error) => {
            tracing::debug!(
                project_id = %ctx.project_id,
                table = table_name,
                %error,
                "could not read names for rule draft; drafting without them"
            );
            Vec::new()
        }
    }
}

/// Executes `draft_data_security_rule`.
pub async fn execute_draft_rule(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<ActionExecutionResult, DbError> {
    let raw_sentence = arg_string(args, "sentence").unwrap_or_default();
    let sentence = raw_sentence
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let len = utf16_len(&sentence);
    if len < MIN_RULE_SENTENCE_LENGTH {
        return Err(DbError::BadData(RULE_SENTENCE_MISSING_MESSAGE.to_string()));
    }
    if len > MAX_RULE_SENTENCE_LENGTH {
        return Err(DbError::BadData(RULE_SENTENCE_TOO_LONG_MESSAGE.to_string()));
    }

    let llm = ctx.state.project_llm.as_deref().ok_or_else(|| {
        DbError::BadData(
            "OneUptime AI is not available on this server to draft a Data Security rule."
                .to_string(),
        )
    })?;

    llm.assert_project_ai_enabled(ctx.project_id).await?;

    let (labels, teams) = tokio::join!(
        read_project_names(ctx, "Label"),
        read_project_names(ctx, "Team"),
    );
    let user_id = ctx
        .props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok());
    let regions = known_cloud_regions();

    let mut retry_problem: Option<String> = None;
    let mut drafted: Option<(RuleDraft, String)> = None;

    for attempt in 1..=RULE_DRAFT_ATTEMPTS {
        let prompt = build_rule_from_sentence_prompt(
            RULE_FROM_SENTENCE_SYSTEM_PROMPT,
            &sentence,
            ALL_DATA_CATEGORIES,
            &regions,
            &labels,
            &teams,
            retry_problem.as_deref(),
        );
        let response = ask_within(
            llm,
            CallRequest {
                project_id: ctx.project_id,
                user_id,
                feature: Feature::DraftRuleFromSentence,
                prompt: &prompt,
                max_tokens: RULE_DRAFT_MAX_COMPLETION_TOKENS,
                temperature: Some(0.0),
                protect_request_parameters: false,
                for_rules: None,
            },
            RunBounds {
                ai_run_id: None,
                llm_provider_id: None,
                request_timeout_in_ms: Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS),
                request_retries: Some(0),
            },
        )
        .await?;

        let Some(answer) = read_rule_draft_answer(&response.content) else {
            if attempt < RULE_DRAFT_ATTEMPTS {
                retry_problem = Some(
                    "the answer was not the JSON object asked for, or its kind is not one of the three"
                        .to_string(),
                );
                continue;
            }
            return Err(DbError::BadData(RULE_NO_ANSWER_MESSAGE.to_string()));
        };

        match answer {
            RuleDraftAnswer::None { reason } => {
                let cleaned = reason.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
                let msg = if cleaned.is_empty() {
                    "OneUptime AI found no rule to draft in that sentence. Say it differently, or write the rule in Data Security's Settings.".to_string()
                } else {
                    format!(
                        "OneUptime AI found no rule to draft in that sentence: {cleaned}. Say it differently, or write the rule in Data Security's Settings."
                    )
                };
                return Err(DbError::BadData(msg));
            }
            RuleDraftAnswer::Draft { draft, reason } => {
                if let Some(problem) =
                    rule_draft_problem(&draft).or_else(|| rule_draft_pattern_problem(&draft))
                {
                    retry_problem = Some(problem);
                    continue;
                }
                drafted = Some((*draft, reason));
                break;
            }
        }
    }

    let Some((draft, reason)) = drafted else {
        return Err(DbError::BadData(RULE_UNUSABLE_MESSAGE.to_string()));
    };

    let preview = preview_rule(ctx, &draft).await?;
    let page = draft.kind.page();

    Ok(ActionExecutionResult {
        data_for_llm: describe_draft_for_model(&draft, &reason, &preview),
        row_count: preview.matched.len(),
        citation: rule_draft_citation(&draft.name),
        citation_target: Some(page),
        card: None,
    })
}

// ============================================================================
// save_data_security_rule
// ============================================================================

fn read_draft_argument(args: &Map<String, Value>) -> (Option<RuleDraft>, Option<String>) {
    let val = Value::Object(args.clone());
    let Some(draft) = parse_rule_draft(&val) else {
        return (
            None,
            Some(
                "kind must be \"residency\", \"owner\" or \"label\": pass the draft draft_data_security_rule answered with, unchanged."
                    .to_string(),
            ),
        );
    };
    let problem = rule_draft_problem(&draft).or_else(|| rule_draft_pattern_problem(&draft));
    (Some(draft), problem)
}

pub fn build_save_title(draft: Option<&RuleDraft>) -> Sentence {
    let Some(draft) = draft.filter(|d| !d.name.is_empty()) else {
        return Sentence::plain(titles::SAVE_RULE_UNNAMED);
    };
    let template = match draft.kind {
        RuleKind::Residency => titles::SAVE_RESIDENCY_RULE,
        RuleKind::Owner => titles::SAVE_OWNER_RULE,
        RuleKind::Label => titles::SAVE_LABEL_RULE,
    };
    Sentence::of(
        template,
        vec![("name", SentenceValue::Text(quoted(&draft.name)))],
    )
}

/// What a draft names, found in the project, by id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ResolvedNames {
    owner_user_ids: Vec<Uuid>,
    owner_team_ids: Vec<Uuid>,
    match_label_ids: Vec<Uuid>,
    label_ids_to_add: Vec<Uuid>,
    /// The names nothing in the project has.
    not_found: Vec<String>,
}

impl ResolvedNames {
    fn of(preview: &RulePreview) -> Self {
        Self {
            owner_user_ids: preview.owners.users.iter().map(|user| user.id).collect(),
            owner_team_ids: preview.owners.teams.iter().map(|team| team.id).collect(),
            match_label_ids: preview.match_labels.iter().map(|label| label.id).collect(),
            label_ids_to_add: preview.labels_to_add.iter().map(|label| label.id).collect(),
            not_found: preview.not_found.clone(),
        }
    }

    /// What the prepare wrote onto the call, read back; none when there is none.
    fn on_call(args: &Map<String, Value>) -> Option<Self> {
        serde_json::from_value(args.get(RESOLVED_KEY)?.clone()).ok()
    }

    /// Why a rule that names what the project does not have is not saved: without that name it
    /// would match other stores than the sentence said. None when everything was found.
    fn problem(&self) -> Option<String> {
        let names: Vec<String> = self.not_found.iter().map(|name| quoted(name)).collect();
        (!names.is_empty()).then(|| {
            format!(
                "this project has no label, member or team named {}. Ask the person who or which they meant.",
                names.join(", ")
            )
        })
    }
}

/// `SaveDataSecurityRuleTool.prepareMutation`.
pub async fn prepare_save_rule(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<PreparedAction, DbError> {
    let (draft, problem) = read_draft_argument(args);
    let (Some(draft), None) = (draft, problem) else {
        return Ok(PreparedAction::unchanged(args.clone()));
    };
    let preview = preview_rule(ctx, &draft).await?;
    let (change_lines, stop_lines) = describe_draft_card(&draft, &preview);

    let mut next_args = match to_json_draft(&draft) {
        Value::Object(map) => map,
        _ => args.clone(),
    };
    next_args.insert(
        RESOLVED_KEY.to_string(),
        serde_json::to_value(ResolvedNames::of(&preview))
            .map_err(|error| DbError::Database(error.to_string()))?,
    );

    Ok(PreparedAction {
        arguments: next_args,
        title: Some(build_save_title(Some(&draft))),
        description: Vec::new(),
        effects: Some(ActionEffects {
            changes: change_lines,
            stops_working: stop_lines,
            costs: Vec::new(),
            asks_because: Some(Sentence::plain(asks_because::RULE)),
        }),
        button_page: Some(draft.kind.page()),
        named_arguments: &["name"],
        described_arguments: &[
            "kind",
            "description",
            "dataCategories",
            "subjectCountries",
            "allowedRegions",
            "nameRegexPattern",
            "descriptionRegexPattern",
            "cloudTagPattern",
            "matchLabels",
            "owners",
            "labelsToAdd",
        ],
    })
}

/// `SaveDataSecurityRuleTool.checkBeforeApproval`.
pub async fn check_save_rule(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<Option<ActionRefusal>, DbError> {
    let (draft, problem) = read_draft_argument(args);
    let (Some(draft), None) = (draft, problem.clone()) else {
        let why = problem.unwrap_or_else(|| "this is no rule.".to_string());
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: {why} Draft it with {DRAFT_DATA_SECURITY_RULE} first, and pass its draft unchanged."
        ))));
    };

    let preview = preview_rule(ctx, &draft).await?;
    if let Some(problem) = ResolvedNames::of(&preview).problem() {
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: {problem}"
        ))));
    }
    if draft.kind == RuleKind::Owner
        && preview.owners.users.is_empty()
        && preview.owners.teams.is_empty()
    {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: an owner rule names at least one member or team of the project.",
        )));
    }
    if draft.kind == RuleKind::Label && preview.labels_to_add.is_empty() {
        return Ok(Some(ActionRefusal::told(
            "Nothing proposed: a label rule names at least one label of the project.",
        )));
    }
    Ok(None)
}

/// The rule a draft makes, as its form in Settings sends it, created as the person
/// (`createRule`).
async fn create_rule(
    ctx: &ActionContext<'_>,
    draft: &RuleDraft,
    resolved: &ResolvedNames,
) -> Result<Uuid, DbError> {
    let mut row = match draft.kind {
        RuleKind::Residency => Map::new(),
        RuleKind::Owner | RuleKind::Label => conditions_of(draft, &resolved.match_label_ids),
    };
    row.insert("projectId".to_string(), json!(ctx.project_id));
    row.insert("name".to_string(), json!(draft.name));
    if !draft.description.is_empty() {
        row.insert("description".to_string(), json!(draft.description));
    }
    row.insert("isEnabled".to_string(), Value::Bool(true));
    match draft.kind {
        RuleKind::Residency => {
            row.insert("dataCategories".to_string(), json!(draft.data_categories));
            row.insert(
                "subjectCountries".to_string(),
                json!(draft.subject_countries),
            );
            row.insert("allowedRegions".to_string(), json!(draft.allowed_regions));
        }
        RuleKind::Owner => {
            row.insert("notifyOwners".to_string(), Value::Bool(true));
            row.insert("ownerUsers".to_string(), id_rows(&resolved.owner_user_ids));
            row.insert("ownerTeams".to_string(), id_rows(&resolved.owner_team_ids));
        }
        RuleKind::Label => {
            row.insert(
                "labelsToAdd".to_string(),
                id_rows(&resolved.label_ids_to_add),
            );
        }
    }
    let created = ctx.create_record(draft.kind.table(), row).await?;
    row_uuid(&created, "_id")
        .ok_or_else(|| DbError::Database("the rule was saved without an id".to_string()))
}

/// Runs an owner or a label rule just saved on the stores it matches today, as Run Now runs it,
/// telling no owner it adds, as Run Now does unless asked (`runSavedRule`). None when it ran, else
/// why it did not: the rule is saved either way.
async fn run_saved_rule(ctx: &ActionContext<'_>, kind: RuleKind, rule_id: Uuid) -> Option<String> {
    let rule_type = kind.table();
    let engines = ctx.state.rule_runs.as_ref();
    let Some(engines) = engines.filter(|engines| engines.runs(rule_type)) else {
        return Some(RULE_CANNOT_BE_RUN.to_string());
    };
    if let Err((_, message)) = assert_can_run_rule(rule_type, ctx.props) {
        return Some(message);
    }
    let mut cursor = None;
    for _ in 0..MAX_RUN_PASSES {
        let pass = engines
            .run_pass(RuleRunRequest {
                rule_type: rule_type.to_string(),
                rule_id,
                project_id: ctx.project_id,
                cursor,
                notify_owners: false,
                props: ctx.props.clone(),
            })
            .await;
        match pass {
            Ok(done) => {
                // Without a next page every store was evaluated.
                let next = row_uuid_of(done.get("nextCursor"))?;
                cursor = Some(next);
            }
            Err(refusal) if refusal.code == ExceptionCode::ServerException => {
                tracing::error!(
                    error = %refusal.message,
                    %rule_id,
                    "a rule Ask AI saved could not be run"
                );
                return Some(
                    "something went wrong on the server: press Run Now on the rule to run it."
                        .to_string(),
                );
            }
            Err(refusal) => return Some(refusal.message),
        }
    }
    Some(
        "the project has more stores than one run covers here: press Run Now on the rule to finish it."
            .to_string(),
    )
}

/// Saves the rule its card showed with the form's own write, as the person, and applies an owner
/// or a label rule to the stores it matches today (`SaveDataSecurityRuleTool.execute`).
pub async fn execute_save_rule(
    args: &Map<String, Value>,
    ctx: &ActionContext<'_>,
) -> Result<ActionExecutionResult, DbError> {
    let refused = |problem: &str| {
        DbError::BadData(format!(
            "{problem} Draft it with {DRAFT_DATA_SECURITY_RULE} first."
        ))
    };
    let (draft, problem) = read_draft_argument(args);
    if let Some(problem) = problem {
        return Err(refused(&problem));
    }
    let draft = draft.ok_or_else(|| refused("This is no rule."))?;
    let resolved = match ResolvedNames::on_call(args) {
        Some(resolved) => resolved,
        None => ResolvedNames::of(&preview_rule(ctx, &draft).await?),
    };
    if let Some(problem) = resolved.problem() {
        return Err(DbError::BadData(format!("Nothing was saved: {problem}")));
    }

    let rule_id = create_rule(ctx, &draft, &resolved).await?;
    let what_now = if draft.kind == RuleKind::Residency {
        "Each store that breaks it gets an issue at the next check.".to_string()
    } else {
        match run_saved_rule(ctx, draft.kind, rule_id).await {
            None => "It was applied to the stores it matches today, and applies to every store found from now on.".to_string(),
            Some(why) => format!("It applies to every store found from now on; it was not applied to today's stores: {why}"),
        }
    };
    let target = draft.kind.page();
    Ok(ActionExecutionResult {
        data_for_llm: format!(
            "Saved the {} rule \"{}\" ({rule_id}). {what_now}",
            draft.kind.as_str(),
            draft.name
        ),
        row_count: 1,
        citation: rule_citation(&draft.name),
        card: Some(result_card(
            "Rule saved",
            &draft.name,
            card_kinds::DATA_SECURITY_RULE,
            vec![Sentence::plain(card_lines::RULE_SAVED)],
            Some(&target),
        )),
        citation_target: Some(target),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_draft_validates_regions_countries_and_linear_regex() {
        let good = parse_rule_draft(&json!({
            "kind": "residency",
            "name": "EU personal data",
            "dataCategories": ["Health"],
            "subjectCountries": ["de"],
            "allowedRegions": ["EU-*", "westeurope"]
        }));
        assert!(good.is_some());
        if let Some(good) = good {
            assert_eq!(good.subject_countries, vec!["DE"]);
            assert_eq!(good.allowed_regions, vec!["eu-*", "westeurope"]);
            assert_eq!(rule_draft_problem(&good), None);
        }

        let bad_region = parse_rule_draft(&json!({
            "kind": "residency",
            "name": "Bad",
            "allowedRegions": ["eu/west"]
        }));
        assert!(bad_region
            .as_ref()
            .and_then(rule_draft_problem)
            .unwrap_or_default()
            .contains("is not a region"));

        let problem_of = |pattern: &str| {
            parse_rule_draft(&json!({
                "kind": "owner",
                "name": "Payments",
                "nameRegexPattern": pattern,
                "owners": ["Payments"]
            }))
            .as_ref()
            .and_then(rule_draft_pattern_problem)
        };
        // What the engine cannot run is said; what it runs as JavaScript is taken.
        for pattern in ["(payments)-\\1", "(?x) payments", "payments["] {
            assert!(
                problem_of(pattern)
                    .unwrap_or_default()
                    .contains("is not a regular expression OneUptime can run"),
                "{pattern}"
            );
        }
        for pattern in ["^payments-", "payments(?=-eu)", "pay\\-ments"] {
            assert_eq!(problem_of(pattern), None, "{pattern}");
        }
    }
}
