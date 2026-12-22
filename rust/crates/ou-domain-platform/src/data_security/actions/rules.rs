//! `draft_data_security_rule` and `save_data_security_rule`
//! (Node's `DataSecurityRuleDraft.ts`, `RuleDraftPrompt.ts`, `RuleFromSentence.ts` and
//! `DataSecurityRuleTools.ts` at `9d77202ce4e`).

use super::gates::{
    arg_string, ActionContext, ActionEffects, ActionExecutionResult, ActionRefusal, PreparedAction,
};
use super::people::{find_named_labels, find_named_people, NamedLabel, NamedPeople};
use super::words::{
    asks_because, changes, plain_list, plural_changes, quoted, quoted_list, stops_working,
    store_in_region, titles, CitationTarget, MAX_NAMES_ON_A_CARD, TEMPLATE_NAME,
    TEMPLATE_RULE_CLOUD_TAG_MATCHES, TEMPLATE_RULE_DESCRIPTION_MATCHES, TEMPLATE_RULE_HAS_LABELS,
    TEMPLATE_RULE_NAME_MATCHES, TERM_EVERY_STORE, TERM_PERSONAL_DATA,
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
use ou_ai::setup_actions::words::{Sentence, SentenceValue};
use ou_ai::INTERACTIVE_AI_GENERATION_TIMEOUT_MS;
use ou_database_agent::js::{utf16_len, utf16_prefix};
use ou_db_pg::{find_table, DbError, PgRow};
use regex_automata::meta::Regex as MetaRegex;
use regex_automata::util::syntax::Config as RegexSyntaxConfig;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Schema keys allowed for `draft_data_security_rule`.
pub const DRAFT_RULE_SCHEMA_KEYS: &[&str] = &["sentence"];

/// Schema keys allowed for `save_data_security_rule`.
pub const SAVE_RULE_SCHEMA_KEYS: &[&str] = &[
    "kind",
    "name",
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
];

const MAX_RULE_NAME_LENGTH: usize = 100;
const MAX_RULE_DESCRIPTION_LENGTH: usize = 500;
const MAX_RULE_PATTERN_LENGTH: usize = 300;
const MAX_RULE_LIST_ITEMS: usize = 20;
const MAX_RULE_REGIONS: usize = 100;
const MAX_RULE_DRAFT_REASON_LENGTH: usize = 300;
pub const RULE_DRAFT_MAX_COMPLETION_TOKENS: u32 = 1_500;
const RULE_DRAFT_ATTEMPTS: usize = 2;
const MIN_RULE_SENTENCE_LENGTH: usize = 6;
const MAX_PREVIEW_STORES: u32 = 1_000;
const MAX_STORES_NAMED_FOR_MODEL: usize = 20;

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

/// `getRuleDraftPatternProblem`: Rust's `regex::Regex` guarantees linear-time execution and rejects
/// backreferences and lookarounds, matching Node's `new LinearRegExp(pattern, "i")`.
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
        if MetaRegex::builder()
            .syntax(RegexSyntaxConfig::new().case_insensitive(true))
            .build(pattern)
            .is_err()
        {
            return Some(format!(
                "{field} {} is not a regular expression OneUptime can run: it does not compile, or uses a backreference or a lookaround.",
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
    row.get(key)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|s| Uuid::parse_str(&s).ok())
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

fn cloud_tag_values(tags: Option<&Value>) -> Vec<String> {
    tags.and_then(Value::as_object)
        .map(|tags| {
            tags.iter()
                .filter_map(|(k, v)| Some(format!("{k}={}", v.as_str()?)))
                .collect()
        })
        .unwrap_or_default()
}

fn compile_optional_regex(pattern: &str) -> Option<MetaRegex> {
    if pattern.is_empty() {
        return None;
    }
    MetaRegex::builder()
        .syntax(RegexSyntaxConfig::new().case_insensitive(true))
        .build(pattern)
        .ok()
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
        find_named_labels(ctx.service, ctx.project_id, ctx.props, match_label_names),
        find_named_labels(ctx.service, ctx.project_id, ctx.props, add_label_names),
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

    let store_table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore table missing".to_string()))?;

    if draft.kind == RuleKind::Residency {
        let rule = ResidencyRule {
            name: draft.name.clone(),
            data_categories: draft.data_categories.clone(),
            subject_countries: draft.subject_countries.clone(),
            allowed_regions: draft.allowed_regions.clone(),
        };
        let check = check_of("residency-violation");
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        query.insert("isArchived".to_string(), Value::Bool(false));
        let select: Map<String, Value> = [
            "_id",
            "name",
            "kind",
            "region",
            "sensitivity",
            "sensitivityOverride",
            "dataCategories",
            "subjectCountries",
            "posture",
        ]
        .iter()
        .map(|col| ((*col).to_string(), Value::Bool(true)))
        .collect();
        let stores = ctx
            .service
            .find_by(
                store_table,
                query,
                Some(&select),
                None,
                0,
                MAX_PREVIEW_STORES,
                ctx.props,
                false,
            )
            .await?
            .rows;

        for store in stores {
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

    // Owner or Label rule: read readable unarchived stores as the person, load store labels if
    // `match_labels` is non-empty, and evaluate legacy rule conditions matching
    // `DataStoreOwnerRuleEngineService.doesMatchLegacyRule`.
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    query.insert("isArchived".to_string(), Value::Bool(false));
    let select: Map<String, Value> = ["_id", "name", "description", "cloudTags"]
        .iter()
        .map(|col| ((*col).to_string(), Value::Bool(true)))
        .collect();
    let stores = ctx
        .service
        .find_by(
            store_table,
            query,
            Some(&select),
            None,
            0,
            MAX_PREVIEW_STORES,
            ctx.props,
            false,
        )
        .await?
        .rows;

    let store_ids: Vec<Uuid> = stores.iter().filter_map(|s| row_uuid(s, "_id")).collect();
    let mut labels_by_store: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    if !preview.match_labels.is_empty() && !store_ids.is_empty() {
        let rows = sqlx::query(
            r#"SELECT "dataStoreId", "labelId" FROM "DataStoreLabel"
               WHERE "dataStoreId" = ANY($1)"#,
        )
        .bind(&store_ids)
        .fetch_all(ctx.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        for row in rows {
            if let (Ok(sid), Ok(lid)) = (
                row.try_get::<Uuid, _>("dataStoreId"),
                row.try_get::<Uuid, _>("labelId"),
            ) {
                labels_by_store.entry(sid).or_default().insert(lid);
            }
        }
    }

    let name_re = compile_optional_regex(&draft.name_regex_pattern);
    let desc_re = compile_optional_regex(&draft.description_regex_pattern);
    let tag_re = compile_optional_regex(&draft.cloud_tag_pattern);
    let required_label_ids: HashSet<Uuid> = preview.match_labels.iter().map(|l| l.id).collect();

    for store in stores {
        let Some(id) = row_uuid(&store, "_id") else {
            continue;
        };
        if !required_label_ids.is_empty() {
            let has_any = labels_by_store
                .get(&id)
                .is_some_and(|have| have.iter().any(|l| required_label_ids.contains(l)));
            if !has_any {
                continue;
            }
        }
        if !draft.name_regex_pattern.is_empty() {
            let name = row_str(&store, "name").unwrap_or_default();
            if name.is_empty() || !name_re.as_ref().is_some_and(|re| re.is_match(&name)) {
                continue;
            }
        }
        if !draft.description_regex_pattern.is_empty() {
            let desc = row_str(&store, "description").unwrap_or_default();
            if desc.is_empty() || !desc_re.as_ref().is_some_and(|re| re.is_match(&desc)) {
                continue;
            }
        }
        if !draft.cloud_tag_pattern.is_empty() {
            let tags = cloud_tag_values(store.get("cloudTags"));
            let matched = tag_re
                .as_ref()
                .is_some_and(|re| tags.iter().any(|t| re.is_match(t)));
            if !matched {
                continue;
            }
        }
        preview.matched.push(PreviewStore {
            id,
            name: row_str(&store, "name").unwrap_or_else(|| id.to_string()),
            region: String::new(),
        });
    }

    Ok(preview)
}

// ============================================================================
// Card & Model Formatting
// ============================================================================

fn describe_conditions(draft: &RuleDraft, match_labels: &[NamedLabel]) -> SentenceValue {
    if is_draft_for_every_store(draft) {
        return SentenceValue::Term(TERM_EVERY_STORE);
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
        let categories = if draft.data_categories.is_empty() {
            SentenceValue::Term(TERM_PERSONAL_DATA)
        } else {
            SentenceValue::List(
                draft
                    .data_categories
                    .iter()
                    .map(|cat| {
                        Sentence::of(
                            TEMPLATE_NAME,
                            vec![("name", SentenceValue::Text(cat.clone()))],
                        )
                    })
                    .collect(),
            )
        };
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
                rule_picked_provider_id: "",
            },
            RunBounds {
                ai_run_id: None,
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
        citation_target: Some(page),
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
        "resolved".to_string(),
        json!({
            "ownerUserIds": preview.owners.users.iter().map(|u| u.id.to_string()).collect::<Vec<_>>(),
            "ownerTeamIds": preview.owners.teams.iter().map(|t| t.id.to_string()).collect::<Vec<_>>(),
            "matchLabelIds": preview.match_labels.iter().map(|l| l.id.to_string()).collect::<Vec<_>>(),
            "labelIdsToAdd": preview.labels_to_add.iter().map(|l| l.id.to_string()).collect::<Vec<_>>(),
        }),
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
    if !preview.not_found.is_empty() {
        let names = preview
            .not_found
            .iter()
            .map(|n| quoted(n))
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(Some(ActionRefusal::told(format!(
            "Nothing proposed: this project has no label, member or team named {names}. Ask the person who or which they meant."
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

        let lookaround = parse_rule_draft(&json!({
            "kind": "owner",
            "name": "Payments",
            "nameRegexPattern": "(?=payments)",
            "owners": ["Payments"]
        }));
        assert!(lookaround
            .as_ref()
            .and_then(rule_draft_pattern_problem)
            .unwrap_or_default()
            .contains("backreference or a lookaround"));
    }
}
