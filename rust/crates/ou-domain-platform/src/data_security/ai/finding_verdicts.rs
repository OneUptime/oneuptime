//! OneUptime AI's verdicts on findings that wait for a person + `ConfirmFindings` action (Node's
//! `Server/Utils/AI/DataSecurity/FindingVerdictPrompt.ts`, `FindingVerdicts.ts`, and
//! `Actions/ConfirmFindingsAction.ts` at `9d77202ce4e`).

use super::analysis::project_language;
use super::call::{ask_within, CallRequest, Feature, ForRules, RunBounds};
use super::data::Data;
use super::engine::{
    match_rules, read_data_types, read_rule_subject, read_rules, read_switches, RuleSubject,
};
use super::facts::{round_count, sha256_hex};
use super::input::{
    customer_text, DataTypeNamer, Marks, Prompt, MAX_FINDING_LOCATION_LENGTH,
    MAX_ISSUE_VALUE_LENGTH, MAX_WORD_LENGTH,
};
use super::owners::actions::{ChangeMade, Maker};
use super::owners::reader::{read_owner_store, OwnerStore};
use super::owners::writes::holds_any_of;
use super::plan::{
    decide_work, without_asking_verdict, Autonomy, ChangeFacts, ChangeSafety, ProposalKind, Work,
    WorkDecision, WorkRules,
};
use super::prompt::analysis_language_name;
use super::proposals::{count_changes_without_asking_this_hour, propose, PlannedChange, Proposal};
use super::strict_answer::{read_strict_answer, Shape};
use crate::data_security::feed::DATA_STORE_FEED;
use crate::data_security::finding_verdict::{
    collapse_whitespace, finding_field_name, get_finding_verdict_input_hash, get_wrong_match_signs,
    is_finding_awaiting_judgement, select_finding_precedent, DataStoreFindingDecision,
    DataStoreFindingPrecedent, DataStoreFindingVerdict, DataStoreFindingVerdictRecord,
    FindingJudgementFacts, FindingPlaceFacts, FindingWrongMatchSign, PrecedentCandidate,
    PrecedentSubject, DATA_STORE_FINDING_VERDICTS, DATA_STORE_FINDING_VERDICT_VERSION,
    MAX_PRECEDENT_REASON_LENGTH, MAX_VERDICT_PRECEDENT, MAX_VERDICT_REASON_LENGTH,
};
use crate::data_security::jobs::queue_evaluation;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::ProjectLlm;
use ou_data_classifier::field_name_hints::hinted_data_type_ids;
use ou_data_classifier::js::JsString;
use ou_data_classifier::text_scanner::{find_sensitive_values, Scanner, ScannerOptions};
use ou_database_agent::js::{is_js_uuid, utf16_prefix};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use uuid::Uuid;

/// The most findings asked about in one call (`MAX_FINDINGS_PER_VERDICT_REQUEST`).
pub const MAX_FINDINGS_PER_VERDICT_REQUEST: usize = 20;
/// The most verdict calls per store run (`MAX_VERDICT_REQUESTS_PER_RUN`).
pub const MAX_VERDICT_REQUESTS_PER_RUN: usize = 2;
/// Verdict LLM call parameters. The time is that on a provider without a Response Timeout.
pub const FINDING_VERDICT_MAX_TOKENS: u32 = 4_000;
pub const FINDING_VERDICT_TEMPERATURE: f64 = 0.0;
const FINDING_VERDICT_TIMEOUT_IN_MS: u64 = 90_000;
/// The most decided findings of one data type read as precedent, per decision.
pub const MAX_PRECEDENT_CANDIDATES_PER_TYPE: i64 = 500;
/// The most findings one `ConfirmFindings` proposal confirms.
pub const MAX_FINDINGS_CONFIRMED_AT_ONCE: usize = 40;
/// The most findings read per store.
const MAX_FINDINGS_PER_STORE: i64 = 2_000;
const MAX_ANSWER_TEXT_LENGTH: usize = 800;

/// Permission refusal for approving `ConfirmFindings`.
pub const CONFIRM_FINDINGS_PERMISSION_MESSAGE: &str = "Approving this confirms findings of a data store, and you do not have permission to change findings. Ask a Project Owner or Project Admin, or for Edit Data Store Finding.";
/// Permission refusal for undoing `ConfirmFindings`.
pub const UNDO_CONFIRMED_FINDINGS_PERMISSION_MESSAGE: &str = "Undoing this takes back the confirmation of findings of a data store, and you do not have permission to change findings. Ask a Project Owner or Project Admin, or for Edit Data Store Finding.";

static BUILT_IN_SCANNER: LazyLock<Scanner> =
    LazyLock::new(|| Scanner::new(ScannerOptions::default()));

/// `getFindingReference`.
pub fn get_finding_reference(index: usize) -> String {
    format!("F{}", index + 1)
}

/// `getPrecedentReference`.
pub fn get_precedent_reference(index: usize) -> String {
    format!("P{}", index + 1)
}

/// `matchShareBucket`.
pub fn match_share_bucket(percent: Option<f64>) -> &'static str {
    let share = percent.unwrap_or(0.0);
    if share >= 60.0 {
        "60% or more"
    } else if share >= 25.0 {
        "25% to 60%"
    } else if share >= 10.0 {
        "10% to 25%"
    } else if share > 0.0 {
        "under 10%"
    } else {
        "none"
    }
}

/// Replaces every run of 6+ digits (with optional single separators) with `[a number]`.
fn replace_long_digit_runs(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut digits = 1usize;
            let mut end = i + 1;
            let mut cursor = i + 1;
            while cursor < bytes.len() {
                if bytes[cursor].is_ascii_digit() {
                    digits += 1;
                    cursor += 1;
                    end = cursor;
                } else if matches!(
                    bytes[cursor],
                    b' ' | b'\t' | b'\r' | b'\n' | b'.' | b'-' | b'/'
                ) && cursor + 1 < bytes.len()
                    && bytes[cursor + 1].is_ascii_digit()
                {
                    digits += 1;
                    cursor += 2;
                    end = cursor;
                } else {
                    break;
                }
            }
            if digits >= 6 {
                out.push_str("[a number]");
                i = end;
                continue;
            }
            out.push_str(&input[start..end]);
            i = end;
            continue;
        }
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `personText`: strips detected sensitive values and long digit runs from a person's reason
/// before passing it to OneUptime AI.
pub fn person_text(value: &str, max_length: usize, path: &str, marks: &mut Marks) -> String {
    if value.is_empty() {
        return String::new();
    }
    let read = utf16_prefix(value, max_length * 4);
    let read_js = JsString::from(read);
    let mut matches = find_sensitive_values(read, &BUILT_IN_SCANNER);
    matches.sort_by_key(|m| (m.start, std::cmp::Reverse(m.end)));
    let mut text = String::new();
    let mut at = 0usize;
    for m in matches {
        if m.start < at {
            continue;
        }
        if let Some(slice) = read_js.units().get(at..m.start) {
            text.push_str(&String::from_utf16_lossy(slice));
        }
        text.push_str(&format!("[a {} value]", m.data_type_id));
        at = m.end;
    }
    if let Some(tail) = read_js.units().get(at..) {
        text.push_str(&String::from_utf16_lossy(tail));
    }
    let stripped = replace_long_digit_runs(&text);
    customer_text(Some(&stripped), max_length, path, marks)
}

/// `getFindingVerdictInstructions`.
pub fn finding_verdict_instructions(language: &str) -> String {
    let language_name = analysis_language_name(language);
    let max_length = MAX_VERDICT_REASON_LENGTH - 100;
    [
        "You are OneUptime's data security analyst. OneUptime Data Security's scan found the findings below in one of the team's data stores, and each waits for a person to confirm it holds that kind of data, or to mark it not sensitive. The user message holds each finding's facts, each by a ref (F1, F2...), and the team's own earlier decisions on findings like it - its precedent, each by a ref (P1, P2...).".to_string(),
        String::new(),
        "For each finding, give one verdict:".to_string(),
        r#"- "Confirm": the field really holds this kind of data, and a person should confirm it."#.to_string(),
        r#"- "NotSensitive": what the scan found there is not that kind of data - such as order numbers that happen to pass a card number's checksum, test values, or a field named for something else - and a person should mark it not sensitive."#.to_string(),
        r#"- "CannotTell": the facts and the precedent do not say."#.to_string(),
        String::new(),
        "How to judge:".to_string(),
        r#"- The team's own decisions are the strongest evidence. When precedent found by the same field name agrees, follow it, and say so. When the precedent disagrees with itself, answer "CannotTell" unless the finding's own facts settle it."#.to_string(),
        "- Precedent found by a name like it is weaker evidence than precedent found by the same field name.".to_string(),
        "- signsOfAWrongMatch are signs the scan matched wrongly: most matches were well-known test values; the field's name points at another data type; an id field holds numbers that pass the Luhn check, which one in ten of any digits does.".to_string(),
        "- A Low finding is one the scan was not sure of. A finding suggestedByOneUptimeAi was named only from its field's name and the shapes of its values.".to_string(),
        r#"- Answer "NotSensitive" for a secret, a password, a key or a token only when precedent for the same field name marks it not sensitive."#.to_string(),
        String::new(),
        format!(
            r#"Write reason as one or two plain sentences of at most {max_length} characters, in {language_name}: what the verdict rests on, in words a person reads in a list - such as "Your team marked order_number not sensitive on 4 stores, and it is named like an order number." No Markdown, and no refs in the text."#
        ),
        "precedent lists the refs of that finding's precedent the verdict rests on, and only those that agree with it; [] when none does.".to_string(),
        format!(
            r#"draft: for "NotSensitive" only, the reason a person would give for marking it not sensitive, in one sentence in {language_name}; otherwise null."#
        ),
        String::new(),
        "Answer with JSON only, no other text, in this form:".to_string(),
        r#"{"findings":[{"ref":"F1","verdict":"NotSensitive","reason":"...","precedent":["P1","P2"],"draft":"..."}]}"#.to_string(),
        "Answer for every finding, by its ref.".to_string(),
    ]
    .join("\n")
}

/// One finding row read for judging.
#[derive(Debug, Clone)]
pub struct VerdictFindingRow {
    pub id: Uuid,
    pub data_type_id: String,
    pub data_type_name: Option<String>,
    pub data_category: Option<String>,
    pub sensitivity: Option<String>,
    pub location: String,
    pub location_kind: Option<String>,
    pub confidence: Option<String>,
    pub value_count: i64,
    pub match_percent: Option<f64>,
    pub match_count: i64,
    pub distinct_values: i64,
    pub test_value_count: i64,
    pub is_free_text: bool,
    pub is_name_hinted: bool,
    pub is_found_by_name: bool,
    pub is_ai_suggested: bool,
    pub is_scrubbed: bool,
    pub is_suppressed: bool,
    pub is_confirmed: bool,
    pub ai_verdict_input_hash: Option<String>,
}

impl VerdictFindingRow {
    fn judgement_facts(&self) -> FindingJudgementFacts<'_> {
        FindingJudgementFacts {
            data_type_id: Some(&self.data_type_id),
            location: Some(&self.location),
            location_kind: self.location_kind.as_deref(),
            is_free_text: self.is_free_text,
            confidence: self.confidence.as_deref(),
            match_count: self.match_count,
            test_value_count: self.test_value_count,
            is_name_hinted: self.is_name_hinted,
            is_ai_suggested: self.is_ai_suggested,
            is_suppressed: self.is_suppressed,
            is_confirmed: self.is_confirmed,
        }
    }
}

/// One earlier decision formatted for the verdict prompt (`AiFindingPrecedent`).
#[derive(Debug, Clone)]
pub struct AiFindingPrecedent {
    pub reference: String,
    pub decision: DataStoreFindingDecision,
    pub location: String,
    pub is_same_name: bool,
    pub reason: String,
    pub store_kind: Option<String>,
    pub store_environment: Option<String>,
    pub is_same_store: bool,
}

/// One finding formatted for the verdict prompt (`AiFindingToJudge`).
#[derive(Debug, Clone)]
pub struct AiFindingToJudge {
    pub reference: String,
    pub finding: VerdictFindingRow,
    pub signs: Vec<FindingWrongMatchSign>,
    pub name_says_instead: Vec<String>,
    pub precedent: Vec<AiFindingPrecedent>,
}

fn verdict_store_facts(store: &OwnerStore, marks: &mut Marks) -> Data {
    Data::without_empty(vec![
        (
            "name",
            Some(Data::text(customer_text(
                store.record.name.as_deref(),
                MAX_ISSUE_VALUE_LENGTH,
                "store.name",
                marks,
            ))),
        ),
        ("kind", store.record.kind.as_deref().map(Data::text)),
        ("provider", store.record.provider.as_deref().map(Data::text)),
        (
            "environment",
            store.record.environment.as_deref().map(Data::text),
        ),
    ])
}

fn precedent_facts(precedent: &AiFindingPrecedent, path: &str, marks: &mut Marks) -> Data {
    let store_data = Data::without_empty(vec![
        ("kind", precedent.store_kind.as_deref().map(Data::text)),
        (
            "environment",
            precedent.store_environment.as_deref().map(Data::text),
        ),
        (
            "sameStore",
            precedent.is_same_store.then_some(Data::Bool(true)),
        ),
    ]);
    Data::without_empty(vec![
        (
            "ref",
            Some(Data::text(utf16_prefix(&precedent.reference, 10))),
        ),
        (
            "decision",
            Some(Data::text(match precedent.decision {
                DataStoreFindingDecision::NotSensitive => "markedNotSensitive",
                DataStoreFindingDecision::Confirmed => "confirmed",
            })),
        ),
        (
            "location",
            Some(Data::text(customer_text(
                Some(&precedent.location),
                MAX_FINDING_LOCATION_LENGTH,
                &format!("{path}.location"),
                marks,
            ))),
        ),
        (
            "foundBy",
            Some(Data::text(if precedent.is_same_name {
                "the same field name"
            } else {
                "a name like it"
            })),
        ),
        ("store", Some(store_data)),
        (
            "reason",
            Some(Data::text(person_text(
                &precedent.reason,
                MAX_PRECEDENT_REASON_LENGTH,
                &format!("{path}.reason"),
                marks,
            ))),
        ),
    ])
}

fn test_values_words(finding: &VerdictFindingRow) -> &'static str {
    if finding.test_value_count <= 0 {
        "none"
    } else if finding.test_value_count > finding.match_count {
        "more than real matches"
    } else {
        "fewer than real matches"
    }
}

fn finding_to_judge_facts(
    item: &AiFindingToJudge,
    index: usize,
    namer: &DataTypeNamer,
    marks: &mut Marks,
    with_ref: bool,
) -> Data {
    let path = format!("findings[{index}]");
    let f = &item.finding;
    let name_display = namer.name_of(&f.data_type_id, f.data_type_name.as_deref());
    let data_type = Data::List(vec![
        Data::text(utf16_prefix(&f.data_type_id, MAX_WORD_LENGTH)),
        Data::text(customer_text(
            Some(&name_display),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("{path}.dataType"),
            marks,
        )),
    ]);
    let name_says_instead: Vec<Data> = item
        .name_says_instead
        .iter()
        .take(5)
        .enumerate()
        .map(|(i, name)| {
            Data::text(customer_text(
                Some(name),
                MAX_ISSUE_VALUE_LENGTH,
                &format!("{path}.fieldNameSaysInstead[{i}]"),
                marks,
            ))
        })
        .collect();
    let signs: Vec<Data> = item
        .signs
        .iter()
        .map(|sign| Data::text(sign.prompt_word()))
        .collect();
    let precedent: Vec<Data> = item
        .precedent
        .iter()
        .take(MAX_VERDICT_PRECEDENT)
        .enumerate()
        .map(|(pi, entry)| precedent_facts(entry, &format!("{path}.precedent[{pi}]"), marks))
        .collect();

    Data::without_empty(vec![
        (
            "ref",
            with_ref.then(|| Data::text(utf16_prefix(&item.reference, 10))),
        ),
        ("dataType", Some(data_type)),
        ("category", f.data_category.as_deref().map(Data::text)),
        ("sensitivity", f.sensitivity.as_deref().map(Data::text)),
        (
            "location",
            Some(Data::text(customer_text(
                Some(&f.location),
                MAX_FINDING_LOCATION_LENGTH,
                &format!("{path}.location"),
                marks,
            ))),
        ),
        (
            "kind",
            Some(Data::text(customer_text(
                f.location_kind.as_deref(),
                MAX_WORD_LENGTH,
                &format!("{path}.kind"),
                marks,
            ))),
        ),
        ("confidence", f.confidence.as_deref().map(Data::text)),
        (
            "valuesRead",
            Some(Data::Number(
                round_count(Some(f.value_count as f64)).unwrap_or(0) as f64,
            )),
        ),
        (
            "valuesThatMatched",
            Some(Data::text(match_share_bucket(f.match_percent))),
        ),
        (
            "differentValues",
            Some(Data::Number(
                round_count(Some(f.distinct_values as f64)).unwrap_or(0) as f64,
            )),
        ),
        ("testValues", Some(Data::text(test_values_words(f)))),
        ("inFreeText", Some(Data::Bool(f.is_free_text))),
        ("fieldNameSaysThisType", Some(Data::Bool(f.is_name_hinted))),
        ("foundByFieldNameOnly", Some(Data::Bool(f.is_found_by_name))),
        (
            "suggestedByOneUptimeAi",
            Some(Data::Bool(f.is_ai_suggested)),
        ),
        (
            "scrubbedAtIngest",
            f.is_scrubbed.then_some(Data::Bool(true)),
        ),
        ("fieldNameSaysInstead", Some(Data::List(name_says_instead))),
        ("signsOfAWrongMatch", Some(Data::List(signs))),
        ("precedent", Some(Data::List(precedent))),
    ])
}

/// `findingVerdictData`: what one finding's verdict is written from (no ref), as JSON for hashing.
pub fn finding_verdict_data(
    store: &OwnerStore,
    item: &AiFindingToJudge,
    namer: &DataTypeNamer,
) -> Value {
    let mut marks = Marks::default();
    let data = Data::object(vec![
        ("store", verdict_store_facts(store, &mut marks)),
        (
            "finding",
            finding_to_judge_facts(item, 0, namer, &mut marks, false),
        ),
    ]);
    data.to_value()
}

/// `buildFindingVerdictPrompt` / `buildJudgeFindingsPrompt`.
pub fn build_finding_verdict_prompt(
    store: &OwnerStore,
    findings: &[AiFindingToJudge],
    language: &str,
    namer: &DataTypeNamer,
) -> Prompt {
    let mut marks = Marks::default();
    let store_data = verdict_store_facts(store, &mut marks);
    let items: Vec<Data> = findings
        .iter()
        .take(MAX_FINDINGS_PER_VERDICT_REQUEST)
        .enumerate()
        .map(|(index, item)| finding_to_judge_facts(item, index, namer, &mut marks, true))
        .collect();
    let facts = Data::object(vec![("store", store_data), ("findings", Data::List(items))]);
    Prompt::new(&finding_verdict_instructions(language), facts, &marks)
}

/// One parsed verdict answer before holding to facts (`FindingVerdictAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingVerdictAnswer {
    pub verdict: DataStoreFindingVerdict,
    pub reason: String,
    pub precedent_refs: Vec<String>,
    pub draft: String,
}

/// `parseFindingVerdictResponse`.
pub fn parse_finding_verdict_response(
    content: &str,
    references: &HashSet<String>,
) -> Option<HashMap<String, FindingVerdictAnswer>> {
    let item_shape = Shape::Object(vec![
        ("ref", Shape::text(20).refused_when_too_long()),
        (
            "verdict",
            Shape::text(40)
                .refused_when_too_long()
                .one_line()
                .one_of(&DATA_STORE_FINDING_VERDICTS),
        ),
        (
            "reason",
            Shape::optional(Shape::nullable(
                Shape::text(MAX_ANSWER_TEXT_LENGTH).one_line(),
            )),
        ),
        (
            "precedent",
            Shape::optional(Shape::nullable(Shape::list(
                Shape::text(12).refused_when_too_long().one_line(),
                MAX_VERDICT_PRECEDENT * 2,
            ))),
        ),
        (
            "draft",
            Shape::optional(Shape::nullable(
                Shape::text(MAX_ANSWER_TEXT_LENGTH).one_line(),
            )),
        ),
    ]);
    let root_shape = Shape::Object(vec![(
        "findings",
        Shape::list(item_shape, MAX_FINDINGS_PER_VERDICT_REQUEST * 2),
    )]);

    let parsed = read_strict_answer(content, &root_shape)?;
    let findings = parsed.get("findings")?.as_array()?;
    let mut answers = HashMap::new();
    for entry in findings {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(reference) = obj.get("ref").and_then(Value::as_str) else {
            continue;
        };
        if !references.contains(reference) || answers.contains_key(reference) {
            continue;
        }
        let Some(verdict) = obj
            .get("verdict")
            .and_then(Value::as_str)
            .and_then(DataStoreFindingVerdict::parse)
        else {
            continue;
        };
        let reason = obj
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let draft = obj
            .get("draft")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let precedent_refs = obj
            .get("precedent")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        answers.insert(
            reference.to_string(),
            FindingVerdictAnswer {
                verdict,
                reason,
                precedent_refs,
                draft,
            },
        );
    }
    Some(answers)
}

fn parse_precedent_ref(reference: &str) -> Option<usize> {
    let trimmed = reference.trim();
    let digits = trimmed.strip_prefix('P')?;
    if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: usize = digits.parse().ok()?;
    number.checked_sub(1)
}

/// `holdFindingVerdictToFacts`.
pub fn hold_finding_verdict_to_facts(
    answer: &FindingVerdictAnswer,
    precedent: &[DataStoreFindingPrecedent],
    signs: &[FindingWrongMatchSign],
    language: &str,
    now: DateTime<Utc>,
) -> DataStoreFindingVerdictRecord {
    let collapsed = collapse_whitespace(&answer.reason);
    let reason = utf16_prefix(&collapsed, MAX_VERDICT_REASON_LENGTH).to_string();
    let verdict = if answer.verdict != DataStoreFindingVerdict::CannotTell && reason.is_empty() {
        DataStoreFindingVerdict::CannotTell
    } else {
        answer.verdict
    };
    let agreeing = match verdict {
        DataStoreFindingVerdict::NotSensitive => Some(DataStoreFindingDecision::NotSensitive),
        DataStoreFindingVerdict::Confirm => Some(DataStoreFindingDecision::Confirmed),
        DataStoreFindingVerdict::CannotTell => None,
    };

    let mut cited: Vec<DataStoreFindingPrecedent> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for reference in &answer.precedent_refs {
        let Some(index) = parse_precedent_ref(reference) else {
            continue;
        };
        let Some(entry) = precedent.get(index) else {
            continue;
        };
        if seen.contains(&entry.finding_id) {
            continue;
        }
        if let Some(agreeing) = agreeing {
            if entry.decision != agreeing {
                continue;
            }
        }
        seen.insert(entry.finding_id.clone());
        cited.push(entry.clone());
    }
    cited.truncate(MAX_VERDICT_PRECEDENT);

    let draft = if verdict == DataStoreFindingVerdict::NotSensitive {
        let teams_own = cited.iter().find(|entry| !entry.reason.is_empty());
        let cleaned_draft = collapse_whitespace(&answer.draft);
        let chosen = if !cleaned_draft.is_empty() {
            cleaned_draft
        } else if let Some(entry) = teams_own {
            entry.reason.clone()
        } else {
            reason.clone()
        };
        utf16_prefix(&chosen, MAX_VERDICT_REASON_LENGTH).to_string()
    } else {
        String::new()
    };

    DataStoreFindingVerdictRecord {
        version: DATA_STORE_FINDING_VERDICT_VERSION,
        verdict,
        reason,
        draft,
        precedent: cited,
        signs: signs.to_vec(),
        language: language.to_string(),
        written_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
    }
}

/// `canConfirmOnItsOwn`.
pub fn can_confirm_on_its_own(
    record: &DataStoreFindingVerdictRecord,
    is_name_hinted: bool,
) -> bool {
    if record.verdict != DataStoreFindingVerdict::Confirm {
        return false;
    }
    is_name_hinted
        || record
            .precedent
            .iter()
            .any(|entry| entry.decision == DataStoreFindingDecision::Confirmed)
}

/// One finding item in a `ConfirmFindings` proposal plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmFindingEntry {
    pub finding_id: String,
    pub data_type_id: String,
    pub data_type_name: String,
    pub location: String,
    pub reason: String,
}

/// `ConfirmFindingsPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmFindingsPlan {
    pub data_store_id: String,
    pub store_name: String,
    pub findings: Vec<ConfirmFindingEntry>,
}

fn read_trimmed(value: Option<&Value>, max_length: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| utf16_prefix(s.trim(), max_length).to_string())
        .unwrap_or_default()
}

/// `readConfirmFindingsPlan`.
pub fn read_confirm_findings_plan(value: Option<&Value>) -> Option<ConfirmFindingsPlan> {
    let plan = value?.as_object()?;
    let data_store_id = read_trimmed(plan.get("dataStoreId"), 64);
    if data_store_id.is_empty() {
        return None;
    }
    let findings: Vec<ConfirmFindingEntry> = plan
        .get("findings")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|entry| {
                    let obj = entry.as_object()?;
                    let finding_id = read_trimmed(obj.get("findingId"), 64);
                    if !is_js_uuid(&finding_id) {
                        return None;
                    }
                    Some(ConfirmFindingEntry {
                        finding_id,
                        data_type_id: read_trimmed(obj.get("dataTypeId"), 100),
                        data_type_name: read_trimmed(obj.get("dataTypeName"), 100),
                        location: read_trimmed(obj.get("location"), 500),
                        reason: read_trimmed(obj.get("reason"), 500),
                    })
                })
                .take(MAX_FINDINGS_CONFIRMED_AT_ONCE)
                .collect()
        })
        .unwrap_or_default();
    if findings.is_empty() {
        return None;
    }
    Some(ConfirmFindingsPlan {
        data_store_id,
        store_name: read_trimmed(plan.get("storeName"), 500),
        findings,
    })
}

fn finding_line(entry: &ConfirmFindingEntry) -> MarkdownText {
    let name = if entry.data_type_name.is_empty() {
        entry.data_type_id.as_str()
    } else {
        entry.data_type_name.as_str()
    };
    FeedMarkdown::template(
        &["**", "** at `", "`"],
        &[MarkdownArg::Text(name), MarkdownArg::Text(&entry.location)],
    )
}

/// `planConfirmFindings`.
pub fn plan_confirm_findings(plan: &ConfirmFindingsPlan) -> PlannedChange {
    let findings = &plan.findings[..plan.findings.len().min(MAX_FINDINGS_CONFIRMED_AT_ONCE)];
    let mut ids: Vec<String> = findings
        .iter()
        .map(|f| f.finding_id.to_lowercase())
        .collect();
    ids.sort();
    let count = findings.len();
    let store_label = if plan.store_name.is_empty() {
        "a data store"
    } else {
        plan.store_name.as_str()
    };
    let title = if count == 1 {
        format!("Confirm 1 finding of {store_label}")
    } else {
        format!("Confirm {count} findings of {store_label}")
    };

    let mut change_lines = vec![
        "OneUptime AI confirms these findings, as a person's Confirm does: each counts as High toward the store's sensitivity and its checks.".to_string(),
    ];
    let mut reason_lines = Vec::with_capacity(findings.len());
    for f in findings {
        let line = finding_line(f);
        change_lines.push(format!("- {}", line.as_str()));
        let reason_line = FeedMarkdown::template(
            &["- ", ": ", ""],
            &[MarkdownArg::Markdown(&line), MarkdownArg::Text(&f.reason)],
        );
        reason_lines.push(reason_line.as_str().to_string());
    }

    let plan_json = json!({
        "dataStoreId": plan.data_store_id,
        "storeName": plan.store_name,
        "findings": findings.iter().map(|f| json!({
            "findingId": f.finding_id,
            "dataTypeId": f.data_type_id,
            "dataTypeName": f.data_type_name,
            "location": f.location,
            "reason": f.reason,
        })).collect::<Vec<_>>(),
    });

    PlannedChange {
        title,
        change_markdown: change_lines.join("\n"),
        reason_markdown: reason_lines.join("\n"),
        proof_markdown: "Each rests on your team's own confirmation of a finding like it, or on a field whose name says it holds the type. The store's checks run again with them, as they do after a person confirms a finding.".to_string(),
        undo_markdown: "Undo takes the confirmations back: each finding is Low again and waits for a person. A finding someone decided since is left as they decided it.".to_string(),
        plan: plan_json,
        plan_key: format!("confirm:{}", &sha256_hex(&ids.join(","))[..32]),
        safety: None,
        meets_default_conditions: false,
        can_run_without_asking: None,
        is_named_by_rule: false,
    }
}

fn holds_finding_edit(props: &InteractionProps) -> bool {
    let Some(table) = find_table("DataStoreFinding") else {
        return false;
    };
    holds_any_of(props, table.update_permissions())
}

/// `ConfirmFindingsAction.getApproveRefusal`.
pub fn confirm_findings_approve_refusal(props: &InteractionProps) -> Option<String> {
    (!holds_finding_edit(props)).then(|| CONFIRM_FINDINGS_PERMISSION_MESSAGE.to_string())
}

/// `ConfirmFindingsAction.getUndoRefusal`.
pub fn confirm_findings_undo_refusal(props: &InteractionProps) -> Option<String> {
    (!holds_finding_edit(props)).then(|| UNDO_CONFIRMED_FINDINGS_PERMISSION_MESSAGE.to_string())
}

/// `ConfirmFindingsAction.apply`: works for both a person approving and OneUptime AI running
/// without asking (`maker.user_id.is_empty()`).
pub async fn apply_confirm_findings(
    maker: &Maker<'_>,
    plan_value: Option<&Value>,
    now: DateTime<Utc>,
) -> Result<ChangeMade, DbError> {
    let Some(plan) = read_confirm_findings_plan(plan_value) else {
        return Err(DbError::BadData(
            "This proposal no longer says which findings it confirms, so nothing was done."
                .to_string(),
        ));
    };
    let Ok(store_id) = Uuid::parse_str(&plan.data_store_id) else {
        return Err(DbError::BadData(
            "This proposal no longer says which findings it confirms, so nothing was done."
                .to_string(),
        ));
    };
    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("Unknown table DataStoreFinding".to_string()))?;
    let is_one_uptime_ai = maker.user_id.is_empty();
    let mut confirmed: Vec<&ConfirmFindingEntry> = Vec::new();

    for entry in &plan.findings {
        let Ok(finding_id) = Uuid::parse_str(&entry.finding_id) else {
            continue;
        };
        let row: Option<(Uuid, Option<bool>, Option<bool>)> = sqlx::query_as(
            r#"SELECT "_id", "isSuppressed", "isConfirmed"
               FROM "DataStoreFinding"
               WHERE "_id" = $1 AND "projectId" = $2 AND "dataStoreId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(finding_id)
        .bind(maker.project_id)
        .bind(store_id)
        .fetch_optional(maker.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some((row_id, is_suppressed, is_confirmed)) = row else {
            continue;
        };
        if is_suppressed == Some(true) || is_confirmed == Some(true) {
            continue;
        }

        let mut update = Map::new();
        update.insert("isConfirmed".to_string(), json!(true));
        maker
            .service
            .update_one_by_id(table, row_id, update, None, maker.props)
            .await?;

        if is_one_uptime_ai {
            let mut ai_cols = Map::new();
            ai_cols.insert("confidence".to_string(), json!("High"));
            ai_cols.insert("isConfirmedByAi".to_string(), json!(true));
            ai_cols.insert(
                "decidedAt".to_string(),
                json!(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
            maker
                .service
                .update_columns_by_id_without_hooks(table, row_id, ai_cols)
                .await?;
        }
        confirmed.push(entry);
    }

    if !confirmed.is_empty() {
        queue_evaluation(maker.pool, maker.project_id).await;
    }

    let summary_markdown = if confirmed.is_empty() {
        "Every finding it would confirm was decided already, so none was confirmed.".to_string()
    } else {
        let joined = confirmed
            .iter()
            .map(|f| finding_line(f).as_str().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        format!("Confirmed, and counted as High: {joined}")
    };

    Ok(ChangeMade {
        result: json!({
            "confirmedFindingIds": confirmed.iter().map(|f| f.finding_id.clone()).collect::<Vec<_>>(),
            "byOneUptimeAi": is_one_uptime_ai,
        }),
        summary_markdown,
    })
}

/// `ConfirmFindingsAction.undo`.
pub async fn undo_confirm_findings(
    maker: &Maker<'_>,
    result: Option<&Value>,
) -> Result<String, DbError> {
    let ids: Vec<String> = result
        .and_then(|v| v.get("confirmedFindingIds"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| is_js_uuid(id))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let by_one_uptime_ai = result
        .and_then(|v| v.get("byOneUptimeAi"))
        .and_then(Value::as_bool)
        == Some(true);
    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("Unknown table DataStoreFinding".to_string()))?;
    let mut undone = 0usize;

    for id_str in ids {
        let Ok(finding_id) = Uuid::parse_str(&id_str) else {
            continue;
        };
        type FindingConfirmRow = (Uuid, Option<bool>, Option<bool>, Option<bool>);
        let row: Option<FindingConfirmRow> = sqlx::query_as(
            r#"SELECT "_id", "isSuppressed", "isConfirmed", "isConfirmedByAi"
               FROM "DataStoreFinding"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(finding_id)
        .bind(maker.project_id)
        .fetch_optional(maker.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some((row_id, is_suppressed, is_confirmed, is_confirmed_by_ai)) = row else {
            continue;
        };
        if is_confirmed != Some(true)
            || is_suppressed == Some(true)
            || (by_one_uptime_ai && is_confirmed_by_ai != Some(true))
        {
            continue;
        }

        let mut update = Map::new();
        update.insert("isConfirmed".to_string(), json!(false));
        maker
            .service
            .update_one_by_id(table, row_id, update, None, maker.props)
            .await?;

        if maker.user_id.is_empty() {
            let mut reset = Map::new();
            reset.insert("confidence".to_string(), json!("Low"));
            reset.insert("isConfirmedByAi".to_string(), json!(false));
            reset.insert("decidedAt".to_string(), Value::Null);
            maker
                .service
                .update_columns_by_id_without_hooks(table, row_id, reset)
                .await?;
        }
        undone += 1;
    }

    if undone > 0 {
        queue_evaluation(maker.pool, maker.project_id).await;
    }

    Ok(if undone > 0 {
        "The confirmations were taken back: the findings are Low again and wait for a person."
            .to_string()
    } else {
        "Every finding it confirmed was decided since, so each was left as it was.".to_string()
    })
}

/// Why a store's verdict run skipped (`FindingVerdictSkip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingVerdictSkip {
    AiOff,
    StoreGone,
    NothingWaits,
    RulesUnreadable,
    JudgeOff,
    NoAnswer,
}

/// Outcome of judging a store's findings (`FindingVerdictOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindingVerdictOutcome {
    pub waiting: usize,
    pub judged: usize,
    pub unchanged: usize,
    pub confirmed_on_its_own: usize,
    pub skipped: Option<FindingVerdictSkip>,
}

#[derive(Debug, Clone)]
struct JudgeDecision {
    judge: WorkDecision,
    /// The rules that have the finding judged.
    rules: WorkRules,
}

#[derive(Debug, Clone)]
struct FindingToJudge {
    finding: VerdictFindingRow,
    item: AiFindingToJudge,
    precedent: Vec<DataStoreFindingPrecedent>,
    signs: Vec<FindingWrongMatchSign>,
    hash: String,
}

fn sensitivity_rank(value: Option<&str>) -> i32 {
    match value.unwrap_or_default() {
        "Restricted" => 4,
        "Confidential" => 3,
        "Internal" => 2,
        "Public" => 1,
        _ => 0,
    }
}

async fn decide_judge(
    pool: &PgPool,
    project_id: Uuid,
    store: &OwnerStore,
    data_type_id: &str,
    rules: &[PgRow],
    category_of: &HashMap<String, String>,
) -> Result<Option<JudgeDecision>, sqlx::Error> {
    let dt_ids = if data_type_id.is_empty() {
        Vec::new()
    } else {
        vec![data_type_id.to_string()]
    };
    let sensitivity = store
        .record
        .sensitivity_override
        .as_deref()
        .or(store.record.sensitivity.as_deref())
        .unwrap_or_default();
    let subject = RuleSubject {
        check_id: "",
        check_group: "",
        severity: "",
        data_type_ids: &dt_ids,
        sensitivity,
        kind: store.record.kind.as_deref().unwrap_or_default(),
        provider: store.record.provider.as_deref().unwrap_or_default(),
        environment: store.record.environment.as_deref().unwrap_or_default(),
        label_ids: &store.label_ids,
        service_id: store.service_id,
    };
    let facts = read_rule_subject(pool, project_id, subject, category_of).await?;
    let plan = decide_work(true, true, match_rules(project_id, rules, &facts), None);
    if plan.skip.is_some() {
        return Ok(None);
    }
    let judge = plan.work(Work::Judge).clone();
    if judge.autonomy == Autonomy::Off {
        Ok(None)
    } else {
        Ok(Some(JudgeDecision {
            judge,
            rules: plan.rules_of(Work::Judge),
        }))
    }
}

async fn read_precedent_candidates(
    pool: &PgPool,
    project_id: Uuid,
    data_type_ids: &[String],
) -> Result<HashMap<String, Vec<PrecedentCandidate>>, sqlx::Error> {
    let mut by_type: HashMap<String, Vec<PrecedentCandidate>> = HashMap::new();
    for data_type_id in data_type_ids {
        if data_type_id.is_empty() {
            continue;
        }
        let mut list = Vec::new();
        for sql in [
            r#"SELECT "_id", "dataStoreId", "dataTypeId", "location", "locationKind", "isFreeText",
                      "isSuppressed", "isConfirmed", "isConfirmedByAi", "suppressedReason", "decidedAt"
               FROM "DataStoreFinding"
               WHERE "projectId" = $1 AND "dataTypeId" = $2 AND "isSuppressed" = true
                 AND "deletedAt" IS NULL
               ORDER BY "updatedAt" DESC LIMIT $3"#,
            r#"SELECT "_id", "dataStoreId", "dataTypeId", "location", "locationKind", "isFreeText",
                      "isSuppressed", "isConfirmed", "isConfirmedByAi", "suppressedReason", "decidedAt"
               FROM "DataStoreFinding"
               WHERE "projectId" = $1 AND "dataTypeId" = $2 AND "isConfirmed" = true
                 AND COALESCE("isConfirmedByAi", false) = false
                 AND COALESCE("isSuppressed", false) = false
                 AND "deletedAt" IS NULL
               ORDER BY "updatedAt" DESC LIMIT $3"#,
        ] {
            let rows = sqlx::query(sql)
                .bind(project_id)
                .bind(data_type_id)
                .bind(MAX_PRECEDENT_CANDIDATES_PER_TYPE)
                .fetch_all(pool)
                .await?;
            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let store_id: Option<Uuid> = row.try_get("dataStoreId")?;
                list.push(PrecedentCandidate {
                    id: id.to_string().to_lowercase(),
                    data_store_id: store_id
                        .map(|u| u.to_string().to_lowercase())
                        .unwrap_or_default(),
                    data_type_id: row
                        .try_get::<Option<String>, _>("dataTypeId")?
                        .unwrap_or_default(),
                    location: row
                        .try_get::<Option<String>, _>("location")?
                        .unwrap_or_default(),
                    location_kind: row
                        .try_get::<Option<String>, _>("locationKind")?
                        .unwrap_or_default(),
                    is_free_text: row
                        .try_get::<Option<bool>, _>("isFreeText")?
                        .unwrap_or(false),
                    is_suppressed: row
                        .try_get::<Option<bool>, _>("isSuppressed")?
                        .unwrap_or(false),
                    is_confirmed: row
                        .try_get::<Option<bool>, _>("isConfirmed")?
                        .unwrap_or(false),
                    is_confirmed_by_ai: row
                        .try_get::<Option<bool>, _>("isConfirmedByAi")?
                        .unwrap_or(false),
                    suppressed_reason: row
                        .try_get::<Option<String>, _>("suppressedReason")?
                        .unwrap_or_default(),
                    decided_at: row.try_get("decidedAt")?,
                });
            }
        }
        by_type.insert(data_type_id.clone(), list);
    }
    Ok(by_type)
}

async fn read_precedent_stores(
    pool: &PgPool,
    project_id: Uuid,
    store_ids: &HashSet<String>,
) -> Result<HashMap<String, (String, String)>, sqlx::Error> {
    let uuids: Vec<Uuid> = store_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if uuids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "kind", "environment" FROM "DataStore"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&uuids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, kind, env)| {
            (
                id.to_string().to_lowercase(),
                (kind.unwrap_or_default(), env.unwrap_or_default()),
            )
        })
        .collect())
}

async fn read_turned_down(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<HashSet<String>, sqlx::Error> {
    let plans: Vec<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "plan" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "dataStoreId" = $2
             AND "kind" = 'ConfirmFindings'
             AND "status" IN ('Undone', 'Dismissed')
             AND "deletedAt" IS NULL
           LIMIT 500"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .fetch_all(pool)
    .await?;
    let mut ids = HashSet::new();
    for plan in plans {
        if let Some(parsed) = read_confirm_findings_plan(plan.as_ref()) {
            for f in parsed.findings {
                ids.insert(f.finding_id.to_lowercase());
            }
        }
    }
    Ok(ids)
}

struct VerdictBatchContext<'a> {
    deps: &'a ExecutorDeps,
    llm: &'a dyn ProjectLlm,
    project_id: Uuid,
    data_store_id: Uuid,
    store: &'a OwnerStore,
    decisions: &'a HashMap<String, Option<JudgeDecision>>,
    language: &'a str,
    namer: &'a DataTypeNamer,
    now: DateTime<Utc>,
}

async fn load_waiting_findings(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<Vec<VerdictFindingRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "dataTypeId", "dataTypeName", "dataCategory", "sensitivity",
                  "location", "locationKind", "confidence", "valueCount", "matchPercent",
                  "matchCount", "distinctValues", "testValueCount", "isFreeText",
                  "isNameHinted", "isFoundByName", "isAiSuggested", "isScrubbed",
                  "isSuppressed", "isConfirmed", "aiVerdictInputHash"
           FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "dataStoreId" = $2
             AND COALESCE("isSuppressed", false) = false
             AND COALESCE("isConfirmed", false) = false
             AND "deletedAt" IS NULL
           ORDER BY "matchCount" DESC NULLS LAST
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .bind(MAX_FINDINGS_PER_STORE)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let finding = VerdictFindingRow {
                id,
                data_type_id: row
                    .try_get::<Option<String>, _>("dataTypeId")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                data_type_name: row.try_get("dataTypeName").ok().flatten(),
                data_category: row.try_get("dataCategory").ok().flatten(),
                sensitivity: row.try_get("sensitivity").ok().flatten(),
                location: row
                    .try_get::<Option<String>, _>("location")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                location_kind: row.try_get("locationKind").ok().flatten(),
                confidence: row.try_get("confidence").ok().flatten(),
                value_count: row
                    .try_get::<Option<i32>, _>("valueCount")
                    .ok()
                    .flatten()
                    .map(i64::from)
                    .unwrap_or(0),
                match_percent: row
                    .try_get::<Option<f64>, _>("matchPercent")
                    .ok()
                    .flatten()
                    .or_else(|| {
                        row.try_get::<Option<i32>, _>("matchPercent")
                            .ok()
                            .flatten()
                            .map(f64::from)
                    }),
                match_count: row
                    .try_get::<Option<i32>, _>("matchCount")
                    .ok()
                    .flatten()
                    .map(i64::from)
                    .unwrap_or(0),
                distinct_values: row
                    .try_get::<Option<i32>, _>("distinctValues")
                    .ok()
                    .flatten()
                    .map(i64::from)
                    .unwrap_or(0),
                test_value_count: row
                    .try_get::<Option<i32>, _>("testValueCount")
                    .ok()
                    .flatten()
                    .map(i64::from)
                    .unwrap_or(0),
                is_free_text: row
                    .try_get::<Option<bool>, _>("isFreeText")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                is_name_hinted: row
                    .try_get::<Option<bool>, _>("isNameHinted")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                is_found_by_name: row
                    .try_get::<Option<bool>, _>("isFoundByName")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                is_ai_suggested: row
                    .try_get::<Option<bool>, _>("isAiSuggested")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                is_scrubbed: row
                    .try_get::<Option<bool>, _>("isScrubbed")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                is_suppressed: row
                    .try_get::<Option<bool>, _>("isSuppressed")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                is_confirmed: row
                    .try_get::<Option<bool>, _>("isConfirmed")
                    .ok()
                    .flatten()
                    .unwrap_or(false),
                ai_verdict_input_hash: row.try_get("aiVerdictInputHash").ok().flatten(),
            };
            is_finding_awaiting_judgement(&finding.judgement_facts()).then_some(finding)
        })
        .collect())
}

async fn prepare_findings_to_judge(
    pool: &PgPool,
    project_id: Uuid,
    store_id_lower: &str,
    store: &OwnerStore,
    judged_findings: &[VerdictFindingRow],
    namer: &DataTypeNamer,
    language: &str,
) -> Option<Vec<FindingToJudge>> {
    let unique_types: Vec<String> = judged_findings
        .iter()
        .map(|f| f.data_type_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let candidates = match read_precedent_candidates(pool, project_id, &unique_types).await {
        Ok(c) => c,
        Err(error) => {
            tracing::error!("DataSecurity verdicts: could not read precedent: {error}");
            return None;
        }
    };

    let mut chosen_precedent: HashMap<Uuid, Vec<DataStoreFindingPrecedent>> = HashMap::new();
    let mut precedent_store_ids: HashSet<String> = HashSet::new();
    for f in judged_findings {
        let fid_lower = f.id.to_string().to_lowercase();
        let subject = PrecedentSubject {
            id: &fid_lower,
            data_store_id: store_id_lower,
            data_type_id: &f.data_type_id,
            location: &f.location,
            location_kind: f.location_kind.as_deref().unwrap_or_default(),
            is_free_text: f.is_free_text,
        };
        let list = candidates
            .get(&f.data_type_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let picked = select_finding_precedent(&subject, list, None);
        for entry in &picked {
            precedent_store_ids.insert(entry.data_store_id.clone());
        }
        chosen_precedent.insert(f.id, picked);
    }

    let precedent_stores = match read_precedent_stores(pool, project_id, &precedent_store_ids).await
    {
        Ok(s) => s,
        Err(error) => {
            tracing::error!("DataSecurity verdicts: could not read precedent stores: {error}");
            return None;
        }
    };

    let mut to_judge: Vec<FindingToJudge> = Vec::new();
    for f in judged_findings {
        let precedent = chosen_precedent.remove(&f.id).unwrap_or_default();
        let signs = get_wrong_match_signs(&f.judgement_facts());
        let place = FindingPlaceFacts {
            location: Some(&f.location),
            location_kind: f.location_kind.as_deref(),
            is_free_text: f.is_free_text,
        };
        let name_says_instead = match finding_field_name(&place) {
            Some(field) => {
                let js = JsString::from(field.as_str());
                hinted_data_type_ids(js.as_js(), &[])
                    .into_iter()
                    .filter(|id| id != &f.data_type_id)
                    .map(|id| namer.name_of(&id, None))
                    .collect()
            }
            None => Vec::new(),
        };
        let ai_precedent: Vec<AiFindingPrecedent> = precedent
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let st = precedent_stores.get(&entry.data_store_id.to_lowercase());
                AiFindingPrecedent {
                    reference: get_precedent_reference(index),
                    decision: entry.decision,
                    location: entry.location.clone(),
                    is_same_name: entry.is_same_name,
                    reason: entry.reason.clone(),
                    store_kind: st.map(|(k, _)| k.clone()).filter(|s| !s.is_empty()),
                    store_environment: st.map(|(_, e)| e.clone()).filter(|s| !s.is_empty()),
                    is_same_store: entry.data_store_id.to_lowercase() == store_id_lower,
                }
            })
            .collect();
        let item = AiFindingToJudge {
            reference: String::new(),
            finding: f.clone(),
            signs: signs.clone(),
            name_says_instead,
            precedent: ai_precedent,
        };
        let data_json = finding_verdict_data(store, &item, namer);
        let hash = get_finding_verdict_input_hash(&data_json, language, None);
        if f.ai_verdict_input_hash.as_deref() == Some(hash.as_str()) {
            continue;
        }
        to_judge.push(FindingToJudge {
            finding: f.clone(),
            item,
            precedent,
            signs,
            hash,
        });
    }

    Some(to_judge)
}

/// The findings of each request of a run, in their order: at most
/// [`MAX_FINDINGS_PER_VERDICT_REQUEST`] in one, and only findings that the same rules have
/// judged, as a rule's LLM provider and its notes are for what it matches. What the run's
/// requests do not hold waits for the next run.
fn requests_by_rules<'a>(
    to_judge: &'a [FindingToJudge],
    decisions: &'a HashMap<String, Option<JudgeDecision>>,
) -> Vec<(&'a WorkRules, Vec<&'a FindingToJudge>)> {
    let mut requests: Vec<(&WorkRules, Vec<&FindingToJudge>)> = Vec::new();
    for finding in to_judge {
        let Some(Some(decision)) = decisions.get(&finding.finding.data_type_id) else {
            continue;
        };
        let with_room = requests.iter_mut().find(|(rules, findings)| {
            **rules == decision.rules && findings.len() < MAX_FINDINGS_PER_VERDICT_REQUEST
        });
        if let Some((_, findings)) = with_room {
            findings.push(finding);
        } else if requests.len() < MAX_VERDICT_REQUESTS_PER_RUN {
            requests.push((&decision.rules, vec![finding]));
        }
    }
    requests
}

async fn request_and_save_verdicts(
    ctx: &VerdictBatchContext<'_>,
    to_judge: &[FindingToJudge],
    outcome: &mut FindingVerdictOutcome,
) -> Vec<(FindingToJudge, DataStoreFindingVerdictRecord)> {
    let Some(findings_table) = find_table("DataStoreFinding") else {
        return Vec::new();
    };
    let mut written: Vec<(FindingToJudge, DataStoreFindingVerdictRecord)> = Vec::new();
    for (rules, findings) in requests_by_rules(to_judge, ctx.decisions) {
        let batch_items: Vec<AiFindingToJudge> = findings
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let mut item = entry.item.clone();
                item.reference = get_finding_reference(idx);
                item
            })
            .collect();
        let prompt = build_finding_verdict_prompt(ctx.store, &batch_items, ctx.language, ctx.namer);
        let references: HashSet<String> = batch_items.iter().map(|i| i.reference.clone()).collect();
        let response = ask_within(
            ctx.llm,
            CallRequest {
                project_id: ctx.project_id,
                user_id: None,
                feature: Feature::JudgeFindings,
                prompt: &prompt,
                max_tokens: FINDING_VERDICT_MAX_TOKENS,
                temperature: Some(FINDING_VERDICT_TEMPERATURE),
                protect_request_parameters: true,
                for_rules: Some(ForRules::new(
                    rules,
                    &ctx.deps.service,
                    &ctx.deps.pool,
                    DATA_STORE_FEED,
                    ctx.data_store_id,
                )),
            },
            RunBounds {
                default_timeout_in_ms: Some(FINDING_VERDICT_TIMEOUT_IN_MS),
                request_retries: Some(0),
                ..RunBounds::default()
            },
        )
        .await;
        let answers = match response {
            Err(error) => {
                tracing::info!(
                    "DataSecurity verdicts: OneUptime AI did not judge the findings of store {}: {error}",
                    ctx.data_store_id
                );
                outcome.skipped = Some(FindingVerdictSkip::NoAnswer);
                break;
            }
            Ok(resp) => match parse_finding_verdict_response(&resp.content, &references) {
                Some(parsed) => parsed,
                None => {
                    tracing::warn!(
                        "DataSecurity verdicts: OneUptime AI's verdicts on the findings of store {} were not the JSON asked for.",
                        ctx.data_store_id
                    );
                    outcome.skipped = Some(FindingVerdictSkip::NoAnswer);
                    break;
                }
            },
        };

        for (index, entry) in findings.into_iter().enumerate() {
            let Some(answer) = answers.get(&get_finding_reference(index)) else {
                continue;
            };
            let record = hold_finding_verdict_to_facts(
                answer,
                &entry.precedent,
                &entry.signs,
                ctx.language,
                ctx.now,
            );
            let mut cols = Map::new();
            cols.insert("aiVerdict".to_string(), json!(record.verdict.as_str()));
            cols.insert("aiVerdictAnalysis".to_string(), record.to_json());
            cols.insert(
                "aiVerdictAt".to_string(),
                json!(ctx.now.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
            cols.insert("aiVerdictInputHash".to_string(), json!(entry.hash));
            if let Err(error) = ctx
                .deps
                .service
                .update_columns_by_id_without_hooks(findings_table, entry.finding.id, cols)
                .await
            {
                tracing::error!(
                    "DataSecurity verdicts: could not save verdict on finding {}: {error}",
                    entry.finding.id
                );
                continue;
            }
            outcome.judged += 1;
            written.push((entry.clone(), record));
        }
    }
    written
}

async fn propose_without_asking_confirmations(
    ctx: &VerdictBatchContext<'_>,
    store_id_lower: &str,
    require_two_approvals: bool,
    written: &[(FindingToJudge, DataStoreFindingVerdictRecord)],
    outcome: &mut FindingVerdictOutcome,
) {
    let mut eligible: Vec<(
        &FindingToJudge,
        &DataStoreFindingVerdictRecord,
        &WorkDecision,
    )> = Vec::new();
    for (entry, record) in written {
        if let Some(Some(decision)) = ctx.decisions.get(&entry.finding.data_type_id) {
            if record.verdict == DataStoreFindingVerdict::Confirm
                && decision.judge.autonomy == Autonomy::WithoutAsking
                && !decision.judge.from_defaults
                && can_confirm_on_its_own(record, entry.finding.is_name_hinted)
            {
                eligible.push((entry, record, &decision.judge));
            }
        }
    }
    if eligible.is_empty() {
        return;
    }

    let pool = &ctx.deps.pool;
    let turned_down = match read_turned_down(pool, ctx.project_id, ctx.data_store_id).await {
        Ok(turned_down) => turned_down,
        Err(error) => {
            tracing::error!(
                "DataSecurity verdicts: could not read what somebody turned down in store {}, so its findings wait for a person: {error}",
                ctx.data_store_id
            );
            return;
        }
    };
    let mut by_rule: Vec<(String, WorkDecision, Vec<ConfirmFindingEntry>)> = Vec::new();
    for (entry, record, judge) in eligible {
        let fid = entry.finding.id.to_string().to_lowercase();
        if turned_down.contains(&fid) {
            continue;
        }
        let key = judge.rule_id.clone().unwrap_or_default();
        let pos = match by_rule.iter().position(|(k, _, _)| *k == key) {
            Some(pos) => pos,
            None => {
                by_rule.push((key, (*judge).clone(), Vec::new()));
                by_rule.len() - 1
            }
        };
        let group = &mut by_rule[pos].2;
        if group.len() < MAX_FINDINGS_CONFIRMED_AT_ONCE {
            group.push(ConfirmFindingEntry {
                finding_id: fid,
                data_type_id: entry.finding.data_type_id.clone(),
                data_type_name: ctx.namer.name_of(
                    &entry.finding.data_type_id,
                    entry.finding.data_type_name.as_deref(),
                ),
                location: entry.finding.location.clone(),
                reason: record.reason.clone(),
            });
        }
    }

    for (_, judge, findings) in by_rule {
        if findings.is_empty() {
            continue;
        }
        let changes_this_hour = match count_changes_without_asking_this_hour(
            pool,
            ctx.project_id,
            ctx.now,
        )
        .await
        {
            Ok(changes) => changes,
            Err(error) => {
                tracing::error!(
                        "DataSecurity verdicts: could not count the changes of this hour, so the findings of store {} wait for a person: {error}",
                        ctx.data_store_id
                    );
                return;
            }
        };
        let verdict = without_asking_verdict(&ChangeFacts {
            work: &judge,
            safety: ChangeSafety::RecordsJudgement,
            meets_default_conditions: false,
            can_run_without_asking: true,
            is_named_by_rule: false,
            require_two_approvals_for_riskier_changes: require_two_approvals,
            changes_without_asking_this_hour: changes_this_hour,
        });
        let change = plan_confirm_findings(&ConfirmFindingsPlan {
            data_store_id: store_id_lower.to_string(),
            store_name: ctx.store.name().to_string(),
            findings: findings.clone(),
        });
        if let Err(error) = propose(
            ctx.deps,
            Proposal {
                project_id: ctx.project_id,
                issue: None,
                data_store_id: Some(ctx.data_store_id),
                group_id: None,
                kind: ProposalKind::ConfirmFindings,
                change: &change,
                work: &judge,
                verdict,
                risk_score: Some(0),
                now: ctx.now,
                code_tasks: None,
                clouds: None,
            },
        )
        .await
        {
            tracing::error!(
                "DataSecurity verdicts: could not propose ConfirmFindings for store {}: {error}",
                ctx.data_store_id
            );
            continue;
        }
        outcome.confirmed_on_its_own += findings.len();
    }
}

/// `DataSecurityFindingVerdicts.judgeStore` (`DataSecurity:JudgeFindings`).
pub async fn judge_findings_for_store(
    deps: &ExecutorDeps,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    data_store_id: Uuid,
    now: DateTime<Utc>,
) -> FindingVerdictOutcome {
    let mut outcome = FindingVerdictOutcome::default();
    let pool = &deps.pool;

    let switches = match read_switches(pool, project_id).await {
        Ok(Some(switches)) if switches.are_on() => switches,
        Ok(_) => {
            outcome.skipped = Some(FindingVerdictSkip::AiOff);
            return outcome;
        }
        Err(error) => {
            tracing::error!(
                "DataSecurity verdicts: could not read switches of project {project_id}: {error}"
            );
            return outcome;
        }
    };

    let store = match read_owner_store(pool, project_id, data_store_id).await {
        Ok(Some(store)) => store,
        Ok(None) => {
            outcome.skipped = Some(FindingVerdictSkip::StoreGone);
            return outcome;
        }
        Err(error) => {
            tracing::error!("DataSecurity verdicts: could not read store {data_store_id}: {error}");
            return outcome;
        }
    };

    let waiting = match load_waiting_findings(pool, project_id, data_store_id).await {
        Ok(waiting) => waiting,
        Err(error) => {
            tracing::error!(
                "DataSecurity verdicts: could not read findings of store {data_store_id}: {error}"
            );
            return outcome;
        }
    };

    outcome.waiting = waiting.len();
    if waiting.is_empty() {
        outcome.skipped = Some(FindingVerdictSkip::NothingWaits);
        return outcome;
    }

    let Some(rules) = read_rules(pool, project_id).await else {
        outcome.skipped = Some(FindingVerdictSkip::RulesUnreadable);
        return outcome;
    };
    let (namer, category_of) = match read_data_types(pool, project_id).await {
        Ok(v) => v,
        Err(error) => {
            tracing::error!("DataSecurity verdicts: could not read data types: {error}");
            return outcome;
        }
    };

    let mut decisions: HashMap<String, Option<JudgeDecision>> = HashMap::new();
    for finding in &waiting {
        if !decisions.contains_key(&finding.data_type_id) {
            let decision = match decide_judge(
                pool,
                project_id,
                &store,
                &finding.data_type_id,
                &rules,
                &category_of,
            )
            .await
            {
                Ok(d) => d,
                Err(error) => {
                    tracing::error!(
                        "DataSecurity verdicts: could not evaluate judge rules: {error}"
                    );
                    return outcome;
                }
            };
            decisions.insert(finding.data_type_id.clone(), decision);
        }
    }

    let judged_findings: Vec<VerdictFindingRow> = waiting
        .into_iter()
        .filter(|f| {
            decisions
                .get(&f.data_type_id)
                .and_then(|d| d.as_ref())
                .is_some()
        })
        .collect();
    if judged_findings.is_empty() {
        outcome.skipped = Some(FindingVerdictSkip::JudgeOff);
        return outcome;
    }

    let language = project_language(pool, project_id).await;
    let store_id_lower = data_store_id.to_string().to_lowercase();
    let Some(mut to_judge) = prepare_findings_to_judge(
        pool,
        project_id,
        &store_id_lower,
        &store,
        &judged_findings,
        &namer,
        &language,
    )
    .await
    else {
        return outcome;
    };

    outcome.unchanged = judged_findings.len().saturating_sub(to_judge.len());
    to_judge.sort_by(|a, b| {
        let never_a = i32::from(a.finding.ai_verdict_input_hash.is_some());
        let never_b = i32::from(b.finding.ai_verdict_input_hash.is_some());
        never_a
            .cmp(&never_b)
            .then_with(|| {
                sensitivity_rank(b.finding.sensitivity.as_deref())
                    .cmp(&sensitivity_rank(a.finding.sensitivity.as_deref()))
            })
            .then_with(|| b.finding.match_count.cmp(&a.finding.match_count))
    });

    let ctx = VerdictBatchContext {
        deps,
        llm,
        project_id,
        data_store_id,
        store: &store,
        decisions: &decisions,
        language: &language,
        namer: &namer,
        now,
    };
    let written = request_and_save_verdicts(&ctx, &to_judge, &mut outcome).await;
    propose_without_asking_confirmations(
        &ctx,
        &store_id_lower,
        switches.require_two_approvals,
        &written,
        &mut outcome,
    )
    .await;

    outcome
}

#[cfg(test)]
mod tests {
    use super::super::plan::{RuleFacts, RulesRead};
    use super::*;

    #[test]
    fn hold_verdict_to_facts_filters_disagreeing_precedent_and_uses_teams_reason() {
        let p_confirm = DataStoreFindingPrecedent {
            finding_id: "f1".to_string(),
            data_store_id: "s1".to_string(),
            location: "orders.card".to_string(),
            decision: DataStoreFindingDecision::Confirmed,
            reason: String::new(),
            is_same_name: true,
            decided_at: None,
        };
        let p_not = DataStoreFindingPrecedent {
            finding_id: "f2".to_string(),
            data_store_id: "s2".to_string(),
            location: "orders.order_number".to_string(),
            decision: DataStoreFindingDecision::NotSensitive,
            reason: "Internal order id".to_string(),
            is_same_name: true,
            decided_at: None,
        };
        let answer = FindingVerdictAnswer {
            verdict: DataStoreFindingVerdict::NotSensitive,
            reason: "Marked not sensitive before.".to_string(),
            precedent_refs: vec!["P1".to_string(), "P2".to_string(), "P99".to_string()],
            draft: String::new(),
        };
        let record = hold_finding_verdict_to_facts(
            &answer,
            &[p_confirm, p_not],
            &[FindingWrongMatchSign::IdFieldWithLuhnNumbers],
            "en",
            Utc::now(),
        );
        assert_eq!(record.verdict, DataStoreFindingVerdict::NotSensitive);
        assert_eq!(record.precedent.len(), 1);
        assert_eq!(record.precedent[0].finding_id, "f2");
        assert_eq!(record.draft, "Internal order id");
        assert!(!can_confirm_on_its_own(&record, true));
    }

    #[test]
    fn person_text_strips_sensitive_values_and_long_digit_runs() {
        let mut marks = Marks::default();
        let cleaned = person_text(
            "Test values like test@example.com and order 1234567890",
            300,
            "reason",
            &mut marks,
        );
        assert!(!cleaned.contains("test@example.com"));
        assert!(!cleaned.contains("1234567890"));
        assert!(cleaned.contains("[a number]"));
    }

    /// A finding of the data type `data_type_id`, as a run holds it to be judged.
    fn to_judge(data_type_id: &str) -> FindingToJudge {
        let finding = VerdictFindingRow {
            id: Uuid::new_v4(),
            data_type_id: data_type_id.to_string(),
            data_type_name: None,
            data_category: None,
            sensitivity: None,
            location: "public.users.contact".to_string(),
            location_kind: None,
            confidence: None,
            value_count: 0,
            match_percent: None,
            match_count: 0,
            distinct_values: 0,
            test_value_count: 0,
            is_free_text: false,
            is_name_hinted: false,
            is_found_by_name: false,
            is_ai_suggested: false,
            is_scrubbed: false,
            is_suppressed: false,
            is_confirmed: false,
            ai_verdict_input_hash: None,
        };
        FindingToJudge {
            item: AiFindingToJudge {
                reference: String::new(),
                finding: finding.clone(),
                signs: Vec::new(),
                name_says_instead: Vec::new(),
                precedent: Vec::new(),
            },
            finding,
            precedent: Vec::new(),
            signs: Vec::new(),
            hash: String::new(),
        }
    }

    /// The rules `ids` have a finding judged.
    fn judged_by(ids: &[u128]) -> Option<JudgeDecision> {
        let judges = |id: &u128| RuleFacts {
            id: Uuid::from_u128(*id).to_string(),
            works: [None, None, None, Some("Suggest".to_string())],
            ..RuleFacts::default()
        };
        let rules = RulesRead {
            rules_set_up: true,
            matching: ids.iter().map(judges).collect(),
        };
        let plan = decide_work(true, true, Some(rules), None);
        Some(JudgeDecision {
            judge: plan.work(Work::Judge).clone(),
            rules: plan.rules_of(Work::Judge),
        })
    }

    #[test]
    fn a_request_holds_only_findings_that_the_same_rules_have_judged() {
        let decisions = HashMap::from([
            ("email-address".to_string(), judged_by(&[1])),
            ("phone-number".to_string(), judged_by(&[1, 2])),
            ("full-name".to_string(), judged_by(&[1])),
            ("postal-address".to_string(), judged_by(&[3])),
            ("ip-address".to_string(), None),
        ]);
        let waiting = [
            "email-address",
            "phone-number",
            "ip-address",
            "full-name",
            "postal-address",
        ]
        .map(to_judge);
        let requests: Vec<(usize, Vec<&str>)> = requests_by_rules(&waiting, &decisions)
            .into_iter()
            .map(|(rules, findings)| {
                let types = findings
                    .iter()
                    .map(|entry| entry.finding.data_type_id.as_str());
                (rules.rules.len(), types.collect())
            })
            .collect();
        // The third rules' finding waits for the next run.
        assert_eq!(
            requests,
            [
                (1, vec!["email-address", "full-name"]),
                (2, vec!["phone-number"])
            ]
        );

        let many = vec![to_judge("email-address"); 50];
        let sizes: Vec<usize> = requests_by_rules(&many, &decisions)
            .iter()
            .map(|(_, findings)| findings.len())
            .collect();
        assert_eq!(
            sizes,
            [MAX_FINDINGS_PER_VERDICT_REQUEST; MAX_VERDICT_REQUESTS_PER_RUN]
        );
    }
}
