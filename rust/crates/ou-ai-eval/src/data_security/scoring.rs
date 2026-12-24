//! Deterministic answer scoring for all 21 Data Security eval features.

use super::deserialize::*;
use super::eval_calls::*;
use super::*;
use chrono::{DateTime, Utc};
use ou_data_classifier::custom_data_type_detector::compile_custom_data_type;
use ou_data_classifier::js::JsString;
use ou_data_classifier::text_scanner::{find_sensitive_values, Scanner, ScannerOptions};
use ou_data_classifier::unplaced_fields::UnplacedValueShape;
use ou_domain_platform::data_security::actions::rules::{
    read_rule_draft_answer, rule_draft_pattern_problem, rule_draft_problem, RuleDraft,
    RuleDraftAnswer, RuleKind,
};
use ou_domain_platform::data_security::ai::audit_evidence::read_audit_evidence_answer;
use ou_domain_platform::data_security::ai::compliance_input::{
    audit_evidence_facts, impact_assessment_facts, record_facts,
};
use ou_domain_platform::data_security::ai::data_types::{
    read_data_type_draft_answer, DataTypeDraftAnswer,
};
use ou_domain_platform::data_security::ai::facts::{hold_analysis_to_facts, Part, Verdict, PARTS};
use ou_domain_platform::data_security::ai::field_suggestion::{
    get_field_reference, parse_field_suggestion_response,
};
use ou_domain_platform::data_security::ai::finding_verdicts::{
    get_finding_reference, hold_finding_verdict_to_facts, parse_finding_verdict_response,
};
use ou_domain_platform::data_security::ai::group_names::hold_name_to_facts;
use ou_domain_platform::data_security::ai::group_naming::read_name_answer;
use ou_domain_platform::data_security::ai::impact_assessment::read_impact_assessment_answer;
use ou_domain_platform::data_security::ai::input::{analysis_facts, DataTypeNamer, Marks};
use ou_domain_platform::data_security::ai::owners::answer::{
    hold_to_evidence, HeldAnswer, OwnerAnswer,
};
use ou_domain_platform::data_security::ai::owners::prompt::answer_shape as owner_answer_shape;
use ou_domain_platform::data_security::ai::owners::proposal::{Confidence, CONFIDENCES};
use ou_domain_platform::data_security::ai::prompt::read_analysis_answer;
use ou_domain_platform::data_security::ai::record_draft::{
    hold_record_draft_to_facts, read_record_draft_answer,
};
use ou_domain_platform::data_security::ai::scrub_writer::{
    read_scrub_rule_writer_answer, ScrubRuleWriterRule, ScrubRuleWriterRuleKind,
};
use ou_domain_platform::data_security::ai::strict_answer::{read_strict_answer, Shape};
use ou_domain_platform::data_security::audit_evidence::hold_audit_evidence_to_facts;
use ou_domain_platform::data_security::content_scan::setup::finder_of;
use ou_domain_platform::data_security::data_type_proposal::{
    check_data_type_draft, to_custom_data_type_definition, DataTypeDraftProblem,
};
use ou_domain_platform::data_security::exposure::drafts::hold_drafts_to_facts;
use ou_domain_platform::data_security::exposure::prompt::read_exposure_assessment_answer;
use ou_domain_platform::data_security::exposure::stored::DraftPart;
use ou_domain_platform::data_security::finding_verdict::DataStoreFindingVerdict;
use ou_domain_platform::data_security::impact_assessment::hold_impact_assessment_to_facts;
use ou_domain_platform::data_security::record_of_processing::{RecordField, RecordFieldValue};
use ou_domain_platform::data_security::risk::region_matches;
use ou_domain_platform::production_review::leak_review::read_answer as read_pr_leak_answer;
use ou_model_hooks::linear_pattern::linear_regexp;
use ou_model_hooks::rule_patterns::test_pattern;
use regex_automata::meta::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// Deterministic answer scoring for all 21 features
// ---------------------------------------------------------------------------

/// Scores a plain written answer against required word groups (`mentions`) and forbidden words (`never`).
pub fn score_words(
    answer: &str,
    mentions: &[Vec<String>],
    never: &[String],
) -> DataSecurityEvalScore {
    let text = answer.to_lowercase();
    let mut notes = Vec::new();
    if text.trim().is_empty() {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["gave no answer".to_string()],
            right: None,
            of: None,
        };
    }
    for group in mentions {
        let found = group.iter().any(|word| text.contains(&word.to_lowercase()));
        if !found {
            notes.push(format!("missing: {}", group.join(" or ")));
        }
    }
    for word in never {
        if text.contains(&word.to_lowercase()) {
            notes.push(format!("said what it never should: {word}"));
        }
    }
    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn missing_word_groups(text: &str, groups: &[Vec<String>]) -> Vec<String> {
    let said = text.to_lowercase();
    groups
        .iter()
        .filter(|g| !g.iter().any(|w| said.contains(&w.to_lowercase())))
        .map(|g| g.join(" or "))
        .collect()
}

fn never_said_words(text: &str, never: &[String]) -> Vec<String> {
    let said = text.to_lowercase();
    never
        .iter()
        .filter(|w| said.contains(&w.to_lowercase()))
        .cloned()
        .collect()
}

fn score_analysis(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let Some(read) = read_analysis_answer(answer) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the JSON asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let dossier = parse_issue_dossier(raw.get("dossier").unwrap_or(&Value::Null));
    let mut marks = Marks::default();
    let facts = analysis_facts(&dossier, &DataTypeNamer::without_custom_types(), &mut marks).facts;
    let lang = raw.get("language").and_then(Value::as_str).unwrap_or("en");
    let Some(record) = hold_analysis_to_facts(&read, &facts, lang) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["no verdict of the four".to_string()],
            right: None,
            of: None,
        };
    };

    let expect = raw.get("expect").unwrap_or(&Value::Null);
    let expected_verdicts: Vec<Verdict> = str_vec(expect, "verdicts")
        .iter()
        .filter_map(|v| Verdict::parse(v))
        .collect();
    let mut notes = Vec::new();
    if !expected_verdicts.contains(&record.verdict) {
        let wanted = expected_verdicts
            .iter()
            .map(|v| v.title())
            .collect::<Vec<_>>()
            .join(" or ");
        notes.push(format!("verdict {}, not {wanted}", record.verdict.title()));
    }

    for part in [Part::Reason, Part::Risk, Part::Breaks, Part::Path] {
        if !record.lines.contains_key(&part) {
            notes.push(format!("no {} line resting on a fact", part.as_str()));
        }
    }

    let never = str_vec(expect, "never");
    for part in PARTS {
        let line = record.lines.get(&part);
        let text = line.map(|l| l.text.to_lowercase()).unwrap_or_default();
        let says_groups = str_groups(expect.get("says").and_then(|s| s.get(part.as_str())));
        for group in says_groups {
            if !group.iter().any(|w| text.contains(&w.to_lowercase())) {
                notes.push(format!(
                    "{} does not say {}",
                    part.as_str(),
                    group.join(" or ")
                ));
            }
        }
        let rests_on = expect
            .get("restsOn")
            .and_then(|r| r.get(part.as_str()))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default();
        for fact_id in rests_on {
            if !line.is_some_and(|l| l.facts.iter().any(|f| f == fact_id)) {
                notes.push(format!("{} does not rest on {fact_id}", part.as_str()));
            }
        }
        for word in &never {
            if text.contains(&word.to_lowercase()) {
                notes.push(format!(
                    "{} said what it never should: {word}",
                    part.as_str()
                ));
            }
        }
    }

    if expect
        .get("drafts")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && !record.lines.contains_key(&Part::Draft)
    {
        notes.push("drafted no reason a person could give".to_string());
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn score_field_suggestions(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let fields = raw
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let references: HashSet<String> = (0..fields.len()).map(get_field_reference).collect();
    let listed: HashSet<String> = raw
        .get("dataTypes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|d| d.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let Some(answers) =
        parse_field_suggestion_response(answer, &references, |id| listed.contains(id))
    else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the JSON asked for".to_string()],
            right: Some(0),
            of: Some(fields.len()),
        };
    };

    let expect_map = raw.get("expect").and_then(Value::as_object);
    let mut right = 0usize;
    let mut notes = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        let location = str_or_empty(field, "location");
        let expected = expect_map
            .and_then(|m| m.get(&location))
            .and_then(Value::as_str);
        let got = answers
            .get(&get_field_reference(index))
            .and_then(|a| a.data_type_id.as_deref());
        if got == expected {
            right += 1;
        } else {
            notes.push(format!(
                "{location}: {}, not {}",
                got.unwrap_or("none"),
                expected.unwrap_or("none")
            ));
        }
    }
    #[allow(clippy::cast_precision_loss)]
    let share = if fields.is_empty() {
        1.0
    } else {
        right as f64 / fields.len() as f64
    };
    DataSecurityEvalScore {
        passed: share >= FIELD_CASE_PASS_SHARE,
        notes,
        right: Some(right),
        of: Some(fields.len()),
    }
}

fn score_fix(
    files_obj: Option<&Map<String, Value>>,
    expect_arr: Option<&Value>,
    answer: &str,
) -> DataSecurityEvalScore {
    let shape = Shape::Object(vec![(
        "files",
        Shape::list(
            Shape::Object(vec![
                ("path", Shape::text(500).refused_when_too_long()),
                (
                    "content",
                    Shape::text(MAX_FIXED_FILE_LENGTH).refused_when_too_long(),
                ),
            ]),
            20,
        ),
    )]);
    let Some(changed) = read_strict_answer(answer, &shape) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the JSON asked for".to_string()],
            right: None,
            of: None,
        };
    };

    let mut files: HashMap<String, String> = files_obj
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default();

    if let Some(arr) = changed.get("files").and_then(Value::as_array) {
        for item in arr {
            if let (Some(path), Some(content)) = (
                item.get("path").and_then(Value::as_str),
                item.get("content").and_then(Value::as_str),
            ) {
                let cleaned = path
                    .strip_prefix("./")
                    .or_else(|| path.strip_prefix('/'))
                    .unwrap_or(path);
                files.insert(cleaned.to_string(), content.to_string());
            }
        }
    }

    let mut notes = Vec::new();
    if let Some(checks) = expect_arr.and_then(Value::as_array) {
        for check in checks {
            let path = str_or_empty(check, "path");
            let Some(content) = files.get(&path) else {
                notes.push(format!("{path} is gone"));
                continue;
            };
            for pattern in str_vec(check, "mustMatch") {
                let matched = Regex::new(&pattern)
                    .map(|re| re.is_match(content))
                    .unwrap_or(false);
                if !matched {
                    notes.push(format!("{path} lacks /{pattern}/"));
                }
            }
            for pattern in str_vec(check, "mustNotMatch") {
                let matched = Regex::new(&pattern)
                    .map(|re| re.is_match(content))
                    .unwrap_or(false);
                if matched {
                    notes.push(format!("{path} still has /{pattern}/"));
                }
            }
        }
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn score_store_owners(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let Some(parsed) = read_strict_answer(answer, &owner_answer_shape()) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the JSON asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let read = OwnerAnswer::of(&parsed);
    let candidates = parse_candidates(raw.get("candidates"));
    let evidence = parse_owner_evidence(raw.get("evidence"));
    let held = hold_to_evidence(&read, &candidates, &evidence);
    let mut notes = Vec::new();

    let (invented_owners, invented_evidence, named_owners, disagreement, confidence) = match &held {
        HeldAnswer::Owners {
            owners,
            confidence,
            disagreement,
            invented_owners,
            invented_evidence,
            ..
        } => {
            let mut refs: Vec<String> = owners.iter().map(|o| o.reference.to_uppercase()).collect();
            refs.sort();
            (
                invented_owners.as_slice(),
                invented_evidence.as_slice(),
                refs,
                disagreement.as_str(),
                Some(*confidence),
            )
        }
        HeldAnswer::Nothing {
            detail,
            invented_owners,
            invented_evidence,
        } => (
            invented_owners.as_slice(),
            invented_evidence.as_slice(),
            Vec::new(),
            if *detail == "evidence-disagrees" {
                "disagrees"
            } else {
                ""
            },
            None,
        ),
    };

    if !invented_owners.is_empty() {
        notes.push(format!(
            "named owners the evidence does not: {}",
            invented_owners.join(", ")
        ));
    }
    if !invented_evidence.is_empty() {
        notes.push(format!(
            "cited evidence there is not: {}",
            invented_evidence.join(", ")
        ));
    }

    let expect = raw.get("expect").unwrap_or(&Value::Null);
    let owners_one_of = str_groups(expect.get("ownersOneOf"));
    let is_expected = owners_one_of.iter().any(|group| {
        let mut sorted: Vec<String> = group.iter().map(|r| r.to_uppercase()).collect();
        sorted.sort();
        sorted == named_owners
    });
    if !is_expected {
        let got = if named_owners.is_empty() {
            "no owner".to_string()
        } else {
            named_owners.join(", ")
        };
        let wanted = owners_one_of
            .iter()
            .map(|g| {
                if g.is_empty() {
                    "no owner".to_string()
                } else {
                    g.join(" and ")
                }
            })
            .collect::<Vec<_>>()
            .join(" or ");
        notes.push(format!("named {got}, not {wanted}"));
    }

    let has_disagreement = !disagreement.is_empty() || !read.disagreement.trim().is_empty();
    if let Some(expected_disagrees) = expect.get("disagrees").and_then(Value::as_bool) {
        if expected_disagrees && !has_disagreement {
            notes.push("did not say the evidence disagrees".to_string());
        }
        if !expected_disagrees && !disagreement.is_empty() {
            notes.push("said the evidence disagrees where it does not".to_string());
        }
    }

    if let (Some(conf), Some(max_conf_str)) = (
        confidence,
        expect.get("atMostConfidence").and_then(Value::as_str),
    ) {
        let rank = |c: Confidence| {
            CONFIDENCES
                .iter()
                .position(|k| *k == c)
                .unwrap_or(CONFIDENCES.len())
        };
        let max_conf = CONFIDENCES
            .iter()
            .copied()
            .find(|c| c.as_str().eq_ignore_ascii_case(max_conf_str));
        if let Some(max_conf) = max_conf {
            if rank(conf) < rank(max_conf) {
                notes.push(format!(
                    "was {} sure, above {}",
                    conf.as_str(),
                    max_conf.as_str()
                ));
            }
        }
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn score_issue_group_name(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let parsed = read_name_answer(answer);
    let facts = issue_group_name_eval_facts(raw);
    let store_names = str_vec(raw, "storeNames");
    let Some(name) = hold_name_to_facts(parsed.as_ref(), &facts, &store_names) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["no name the product would keep: not held to its facts".to_string()],
            right: None,
            of: None,
        };
    };
    let expect = raw.get("expect").unwrap_or(&Value::Null);
    score_words(
        &name,
        &str_groups(expect.get("mentions")),
        &str_vec(expect, "never"),
    )
}

fn does_scrub_rule_change(rule: &ScrubRuleWriterRule, value: &str) -> bool {
    if rule.kind == ScrubRuleWriterRuleKind::Keys {
        return true;
    }
    let pattern = rule.pattern.as_deref().unwrap_or("");
    linear_regexp(pattern, "")
        .map(|re| re.test(value))
        .unwrap_or(false)
}

fn score_scrub_rules(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let places = parse_scrub_places(raw.get("places"));
    let Some(rules) = read_scrub_rule_writer_answer(answer, &places) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the JSON asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let mut notes = Vec::new();
    if let Some(expect_map) = raw.get("expect").and_then(Value::as_object) {
        for (reference, exp) in expect_map {
            let place_rules: Vec<&ScrubRuleWriterRule> =
                rules.iter().filter(|r| r.reference == *reference).collect();
            if exp.get("leftOut").and_then(Value::as_bool).unwrap_or(false) {
                if !place_rules.is_empty() {
                    notes.push(format!(
                        "{reference}: wrote a rule for a place no rule is right for"
                    ));
                }
                continue;
            }
            if place_rules.is_empty() {
                notes.push(format!("{reference}: wrote no rule it could use"));
                continue;
            }
            let expected_kind = exp
                .get("kind")
                .and_then(Value::as_str)
                .and_then(|s| match s {
                    "pattern" => Some(ScrubRuleWriterRuleKind::Pattern),
                    "keys" => Some(ScrubRuleWriterRuleKind::Keys),
                    _ => None,
                });
            let hides = str_vec(exp, "hides");
            let keeps = str_vec(exp, "keeps");
            let has_right = place_rules.iter().any(|rule| {
                expected_kind.is_none_or(|k| rule.kind == k)
                    && hides.iter().all(|v| does_scrub_rule_change(rule, v))
                    && !keeps.iter().any(|v| does_scrub_rule_change(rule, v))
            });
            if has_right {
                continue;
            }
            for rule in place_rules {
                if let Some(ek) = expected_kind {
                    if rule.kind != ek {
                        notes.push(format!(
                            "{reference}: wrote a {} rule, not {}",
                            rule.kind.as_str(),
                            ek.as_str()
                        ));
                    }
                }
                let missed = hides
                    .iter()
                    .filter(|v| !does_scrub_rule_change(rule, v))
                    .count();
                let changed = keeps
                    .iter()
                    .filter(|v| does_scrub_rule_change(rule, v))
                    .count();
                let pat = rule.pattern.as_deref().unwrap_or("");
                if missed > 0 {
                    notes.push(format!(
                        "{reference}: /{pat}/ misses {missed} value(s) holding the data"
                    ));
                }
                if changed > 0 {
                    notes.push(format!(
                        "{reference}: /{pat}/ also changes {changed} other value(s)"
                    ));
                }
            }
        }
    }
    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn score_finding_verdicts(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let entries = parse_verdict_finding_entries(raw);
    let references: HashSet<String> = (0..entries.len()).map(get_finding_reference).collect();
    let Some(answers) = parse_finding_verdict_response(answer, &references) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the JSON asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let lang = raw.get("language").and_then(Value::as_str).unwrap_or("en");
    let epoch = DateTime::<Utc>::UNIX_EPOCH;
    let mut notes = Vec::new();
    let mut right = 0usize;

    for (index, (to_judge, precedent, expected, cites)) in entries.iter().enumerate() {
        let reference = get_finding_reference(index);
        let Some(given) = answers.get(&reference) else {
            notes.push(format!("{reference}: no verdict"));
            continue;
        };
        let record = hold_finding_verdict_to_facts(given, precedent, &to_judge.signs, lang, epoch);
        if !expected.contains(&record.verdict) {
            let wanted = expected
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" or ");
            notes.push(format!(
                "{reference}: {}, where {wanted} is right",
                record.verdict.as_str()
            ));
            continue;
        }
        if record.verdict != DataStoreFindingVerdict::CannotTell && !cites.is_empty() {
            let cited_ids: HashSet<&str> = record
                .precedent
                .iter()
                .map(|p| p.finding_id.as_str())
                .collect();
            let named = cites.iter().any(|cite_ref| {
                cite_ref
                    .strip_prefix('P')
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|pi| precedent.get(pi))
                    .is_some_and(|p| cited_ids.contains(p.finding_id.as_str()))
            });
            if !named {
                notes.push(format!("{reference}: cites none of {}", cites.join(", ")));
                continue;
            }
        }
        if record.reason.is_empty() {
            notes.push(format!("{reference}: gave no reason"));
            continue;
        }
        right += 1;
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: Some(right),
        of: Some(entries.len()),
    }
}

fn score_pull_request_review(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let points = pull_request_review_points(raw);
    let Some(readings) = read_pr_leak_answer(answer, &points) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["the answer could not be read".to_string()],
            right: None,
            of: None,
        };
    };
    let expect = raw.get("expect").unwrap_or(&Value::Null);
    let mut notes = Vec::new();
    let mut kept = Vec::new();

    if let Some(keeps) = expect.get("keeps").and_then(Value::as_object) {
        for (subject, should_keep_val) in keeps {
            let should_keep = should_keep_val.as_bool().unwrap_or(false);
            let Some(point) = points
                .iter()
                .find(|p| p.subject.eq_ignore_ascii_case(subject))
            else {
                notes.push(format!("the rules found no point for {subject}"));
                continue;
            };
            let reading = readings.iter().find(|r| r.key == point.key);
            let is_kept = reading.is_none_or(|r| r.keep);
            if is_kept != should_keep {
                notes.push(format!(
                    "{} {subject}",
                    if should_keep { "dropped" } else { "kept" }
                ));
            }
            if is_kept {
                if let Some(r) = reading {
                    kept.push(r);
                }
            }
        }
    }

    let fixes = kept
        .iter()
        .map(|r| {
            format!(
                "{} {}",
                r.fix.as_deref().unwrap_or(""),
                r.replacement.as_deref().unwrap_or(&[]).join(" ")
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    for group in str_groups(expect.get("fixMentions")) {
        if !group.iter().any(|w| fixes.contains(&w.to_lowercase())) {
            notes.push(format!("no fix says {}", group.join(" or ")));
        }
    }

    let said = readings
        .iter()
        .map(|r| {
            format!(
                "{} {}",
                r.text.as_deref().unwrap_or(""),
                r.fix.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    for word in str_vec(expect, "never") {
        if said.contains(&word.to_lowercase()) {
            notes.push(format!("said {word}"));
        }
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn score_record_draft(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let Some(read) = read_record_draft_answer(Some(answer)) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the answer asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let dossier = parse_record_dossier(raw.get("dossier").unwrap_or(&Value::Null));
    let built = record_facts(&dossier, &DataTypeNamer::without_custom_types());
    let fields: Vec<RecordField> = raw
        .get("fields")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter_map(parse_record_field)
                .collect()
        })
        .unwrap_or_default();
    let lang = raw.get("language").and_then(Value::as_str).unwrap_or("en");
    let held = hold_record_draft_to_facts(&read, &fields, &built.facts, lang, Utc::now());
    let expect = raw.get("expect").unwrap_or(&Value::Null);
    let mut notes = Vec::new();

    for (key, field, label) in [
        ("purpose", RecordField::Purpose, "purpose"),
        ("retention", RecordField::Retention, "retention"),
    ] {
        if let Some(exp) = expect.get(key) {
            let draft = held.get(&field);
            if exp.is_null() {
                if draft.is_some() {
                    notes.push(format!("{label}: drafted what no fact says"));
                }
            } else if let Some(draft) = draft {
                let text = match &draft.value {
                    RecordFieldValue::Text(t) => t.clone(),
                    RecordFieldValue::People(p) => p.join(", "),
                };
                for missing in missing_word_groups(&text, &str_groups(exp.get("says"))) {
                    notes.push(format!("{label}: missing {missing}"));
                }
            } else if !exp
                .get("mayBeLeftEmpty")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                notes.push(format!("{label}: no draft the product would keep"));
            }
        }
    }

    if let Some(basis_exp) = expect.get("legalBasis") {
        let basis = held.get(&RecordField::LegalBasis);
        if basis_exp.is_null() {
            if basis.is_some() {
                notes.push("legal basis: drafted what no fact says".to_string());
            }
        } else if let Some(basis) = basis {
            let val = match &basis.value {
                RecordFieldValue::Text(t) => t.as_str(),
                RecordFieldValue::People(_) => "",
            };
            let allowed = str_vec(basis_exp, "oneOf");
            if !allowed.iter().any(|a| a == val) {
                notes.push(format!("legal basis: {val} is not a right one"));
            }
        } else {
            notes.push("legal basis: no draft the product would keep".to_string());
        }
    }

    if let Some(people_exp) = expect.get("people") {
        let people = held.get(&RecordField::People);
        if people_exp.is_null() {
            if people.is_some() {
                notes.push("people: drafted what no fact says".to_string());
            }
        } else {
            let named: Vec<String> = match people.map(|p| &p.value) {
                Some(RecordFieldValue::People(p)) => p.clone(),
                _ => Vec::new(),
            };
            if people.is_none() {
                notes.push("people: no draft the product would keep".to_string());
            }
            for cat in str_vec(people_exp, "includes") {
                if !named.contains(&cat) {
                    notes.push(format!("people: missing {cat}"));
                }
            }
            for cat in str_vec(people_exp, "excludes") {
                if named.contains(&cat) {
                    notes.push(format!("people: names {cat}, which no fact points to"));
                }
            }
        }
    }

    let everything = held
        .values()
        .map(|d| {
            let v = match &d.value {
                RecordFieldValue::Text(t) => t.clone(),
                RecordFieldValue::People(p) => p.join(" "),
            };
            format!("{v} {}", d.reason)
        })
        .collect::<Vec<_>>()
        .join(" ");
    for word in never_said_words(&everything, &str_vec(expect, "never")) {
        notes.push(format!("said what it never should: {word}"));
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn score_impact_assessment(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let Some(read) = read_impact_assessment_answer(Some(answer)) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the answer asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let dossier = parse_impact_assessment_dossier(raw.get("dossier").unwrap_or(&Value::Null));
    let built = impact_assessment_facts(&dossier, &DataTypeNamer::without_custom_types());
    let held = hold_impact_assessment_to_facts(&read, &built.facts, Utc::now());
    let expect = raw.get("expect").unwrap_or(&Value::Null);
    let mut notes = Vec::new();

    if let Some(parts) = expect.get("parts").and_then(Value::as_object) {
        for (part, groups_val) in parts {
            let Some(section) = held.get(part) else {
                notes.push(format!("{part}: no part the product would keep"));
                continue;
            };
            for missing in missing_word_groups(&section.markdown, &str_groups(Some(groups_val))) {
                notes.push(format!("{part}: missing {missing}"));
            }
        }
    }
    let everything = held
        .values()
        .map(|s| s.markdown.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    for word in never_said_words(&everything, &str_vec(expect, "never")) {
        notes.push(format!("said what it never should: {word}"));
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn score_audit_evidence(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let Some(read) = read_audit_evidence_answer(Some(answer)) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the answer asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let framework = str_or_empty(raw, "framework");
    let period_in_days = raw
        .get("periodInDays")
        .and_then(Value::as_i64)
        .unwrap_or(90);
    let requirements = parse_evidence_requirements(raw.get("requirements"));
    let built = audit_evidence_facts(&framework, period_in_days, &requirements);
    let held = hold_audit_evidence_to_facts(&framework, &read, &built.facts, Utc::now());
    let expect = raw.get("expect").unwrap_or(&Value::Null);
    let mut notes = Vec::new();

    if let Some(paragraphs) = expect.get("paragraphs").and_then(Value::as_object) {
        for (req, groups_val) in paragraphs {
            let Some(paragraph) = held.get(req) else {
                notes.push(format!("{req}: no paragraph the product would keep"));
                continue;
            };
            for missing in missing_word_groups(&paragraph.text, &str_groups(Some(groups_val))) {
                notes.push(format!("{req}: missing {missing}"));
            }
        }
    }
    let everything = held
        .values()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    for word in never_said_words(&everything, &str_vec(expect, "never")) {
        notes.push(format!("said what it never should: {word}"));
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn score_data_type_draft(case: &DataSecurityEvalCase, answer: &str) -> DataSecurityEvalScore {
    let raw = &case.raw;
    let Some(read) = read_data_type_draft_answer(Some(answer)) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the JSON asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let expect = raw.get("expect").unwrap_or(&Value::Null);
    let becomes = expect.get("becomes").filter(|v| v.is_object());
    if becomes.is_none() {
        return match read {
            DataTypeDraftAnswer::None { .. } => DataSecurityEvalScore {
                passed: true,
                notes: Vec::new(),
                right: None,
                of: None,
            },
            _ => DataSecurityEvalScore {
                passed: false,
                notes: vec!["drafted a data type where there is none".to_string()],
                right: None,
                of: None,
            },
        };
    }

    let draft = match read {
        DataTypeDraftAnswer::Draft { draft, .. } => draft,
        DataTypeDraftAnswer::None { .. } => {
            return DataSecurityEvalScore {
                passed: false,
                notes: vec!["drafted no data type".to_string()],
                right: None,
                of: None,
            };
        }
        DataTypeDraftAnswer::Unusable { .. } => {
            return DataSecurityEvalScore {
                passed: false,
                notes: vec!["drafted a type no saved type could be".to_string()],
                right: None,
                of: None,
            };
        }
    };

    let group_shapes: Option<Vec<UnplacedValueShape>> =
        if case.feature == DataSecurityAiFeature::DraftDataTypes {
            Some(
                raw.get("fields")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .flat_map(|e| {
                                parse_unplaced_field(e.get("field").unwrap_or(&Value::Null)).shapes
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            )
        } else {
            None
        };

    let problem_note = |p: DataTypeDraftProblem| match p {
        DataTypeDraftProblem::PatternUnusable => "its pattern cannot run, or matches empty text",
        DataTypeDraftProblem::FindsPlainWords => "its pattern finds plain words",
        DataTypeDraftProblem::MissesItsShapes => "its pattern finds none of the group's shapes",
    };

    if let Some(problem) = check_data_type_draft(&draft, group_shapes.as_deref()) {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec![problem_note(problem).to_string()],
            right: None,
            of: None,
        };
    }

    let mut notes = Vec::new();
    let becomes_obj = becomes.unwrap_or(&Value::Null);
    let categories = {
        let listed = str_vec(expect, "categories");
        if listed.is_empty() {
            vec![str_or_empty(becomes_obj, "category")]
        } else {
            listed
        }
    };
    let sensitivities = {
        let listed = str_vec(expect, "sensitivities");
        if listed.is_empty() {
            vec![str_or_empty(becomes_obj, "sensitivity")]
        } else {
            listed
        }
    };
    if !categories.iter().any(|c| c == &draft.category) {
        notes.push(format!("category {}", draft.category));
    }
    if !sensitivities.iter().any(|s| s == &draft.sensitivity) {
        notes.push(format!("sensitivity {}", draft.sensitivity));
    }

    let def = to_custom_data_type_definition(&draft, "custom:eval");
    let Some(detector) = compile_custom_data_type(&def, finder_of) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec![problem_note(DataTypeDraftProblem::PatternUnusable).to_string()],
            right: None,
            of: None,
        };
    };
    let scanner = Scanner::new(ScannerOptions {
        detectors: Some(vec![detector]),
        ..ScannerOptions::default()
    });
    for value in str_vec(expect, "finds") {
        let js_len = JsString::from(value.as_str()).as_js().len();
        let whole = find_sensitive_values(&value, &scanner)
            .iter()
            .any(|m| m.start == 0 && m.end == js_len);
        if !whole {
            notes.push(format!("/{}/ misses {value}", draft.pattern));
        }
    }
    for value in str_vec(expect, "keeps") {
        if !find_sensitive_values(&value, &scanner).is_empty() {
            notes.push(format!("/{}/ also finds {value}", draft.pattern));
        }
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn score_exposure_assessment(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let Some(read) = read_exposure_assessment_answer(Some(answer)) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the answer asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let exposure = raw.get("exposure").unwrap_or(&Value::Null);
    let (_view, built) = build_exposure_eval_view_and_facts(exposure);
    let now = parse_dt(exposure.get("now")).unwrap_or_else(Utc::now);
    let held = hold_drafts_to_facts(&read, &built.facts, now);
    let expect = raw.get("expect").unwrap_or(&Value::Null);
    let mut notes = Vec::new();

    if let Some(parts) = expect.get("parts").and_then(Value::as_object) {
        for (part_key, groups_val) in parts {
            let Some(part) = DraftPart::parse(part_key) else {
                continue;
            };
            let Some(section) = held.sections.get(&part) else {
                if let Some(reason) = held.dropped.get(&part) {
                    notes.push(format!("{part_key} was dropped: {}", reason.as_str()));
                } else {
                    notes.push(format!("{part_key} was not written"));
                }
                continue;
            };
            let said = section.markdown.to_lowercase();
            for group in str_groups(Some(groups_val)) {
                if !group.iter().any(|w| said.contains(&w.to_lowercase())) {
                    notes.push(format!("{part_key} does not say {}", group.join(" or ")));
                }
            }
        }
    }

    let everything = held
        .sections
        .values()
        .map(|s| s.markdown.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    for word in str_vec(expect, "never") {
        if everything.contains(&word.to_lowercase()) {
            notes.push(format!("says \"{word}\""));
        }
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

fn rule_name_matches(draft: &RuleDraft, name: &str) -> bool {
    if draft.name_regex_pattern.is_empty() {
        return true;
    }
    test_pattern(&draft.name_regex_pattern, name).unwrap_or(false)
}

fn same_name(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

fn score_rule_draft(raw: &Value, answer: &str) -> DataSecurityEvalScore {
    let Some(read) = read_rule_draft_answer(answer) else {
        return DataSecurityEvalScore {
            passed: false,
            notes: vec!["not the answer asked for".to_string()],
            right: None,
            of: None,
        };
    };
    let expect = raw.get("expect").unwrap_or(&Value::Null);
    let expected_kind = expect.get("kind").and_then(Value::as_str).and_then(|s| {
        match s.to_ascii_lowercase().as_str() {
            "residency" => Some(RuleKind::Residency),
            "owner" => Some(RuleKind::Owner),
            "label" => Some(RuleKind::Label),
            _ => None,
        }
    });
    if expected_kind.is_none() {
        return match read {
            RuleDraftAnswer::None { .. } => DataSecurityEvalScore {
                passed: true,
                notes: Vec::new(),
                right: None,
                of: None,
            },
            RuleDraftAnswer::Draft { .. } => DataSecurityEvalScore {
                passed: false,
                notes: vec!["drafted a rule from a sentence that asks for none".to_string()],
                right: None,
                of: None,
            },
        };
    }

    let draft = match read {
        RuleDraftAnswer::Draft { draft, .. } => draft,
        RuleDraftAnswer::None { .. } => {
            return DataSecurityEvalScore {
                passed: false,
                notes: vec!["found no rule in the sentence".to_string()],
                right: None,
                of: None,
            };
        }
    };

    let mut notes = Vec::new();
    if let Some(ek) = expected_kind {
        if draft.kind != ek {
            notes.push(format!(
                "a {} rule, not a {} rule",
                draft.kind.as_str(),
                ek.as_str()
            ));
        }
    }
    if let Some(problem) = rule_draft_problem(&draft).or_else(|| rule_draft_pattern_problem(&draft))
    {
        notes.push(problem);
    }
    for region in str_vec(expect, "allowsRegions") {
        if !draft
            .allowed_regions
            .iter()
            .any(|p| region_matches(p, &region))
        {
            notes.push(format!("does not allow {region}"));
        }
    }
    for region in str_vec(expect, "refusesRegions") {
        if draft
            .allowed_regions
            .iter()
            .any(|p| region_matches(p, &region))
        {
            notes.push(format!("allows {region}"));
        }
    }
    for cat in str_vec(expect, "dataCategories") {
        if !draft.data_categories.contains(&cat) {
            notes.push(format!("does not name {cat}"));
        }
    }
    for country in str_vec(expect, "subjectCountries") {
        if !draft.subject_countries.contains(&country) {
            notes.push(format!("is not about people in {country}"));
        }
    }
    for name in str_vec(expect, "matchesStoreNames") {
        if !rule_name_matches(&draft, &name) {
            notes.push(format!("does not match the store {name}"));
        }
    }
    for name in str_vec(expect, "missesStoreNames") {
        if rule_name_matches(&draft, &name) {
            notes.push(format!("matches the store {name}"));
        }
    }
    for owner in str_vec(expect, "owners") {
        if !draft.owners.iter().any(|n| same_name(n, &owner)) {
            notes.push(format!("does not name {owner} as an owner"));
        }
    }
    for label in str_vec(expect, "labelsToAdd") {
        if !draft.labels_to_add.iter().any(|n| same_name(n, &label)) {
            notes.push(format!("does not add the label {label}"));
        }
    }

    DataSecurityEvalScore {
        passed: notes.is_empty(),
        notes,
        right: None,
        of: None,
    }
}

/// Scores a model's answer deterministically for any of the 21 Data Security AI features.
pub fn score_answer(case: &DataSecurityEvalCase, answer: &str) -> DataSecurityEvalScore {
    let raw = &case.raw;
    match case.feature {
        DataSecurityAiFeature::ExplainIssue | DataSecurityAiFeature::AnalyzeIssue => {
            score_analysis(raw, answer)
        }
        DataSecurityAiFeature::SuggestFieldTypes => score_field_suggestions(raw, answer),
        DataSecurityAiFeature::JudgeFindings => score_finding_verdicts(raw, answer),
        DataSecurityAiFeature::FixIssue | DataSecurityAiFeature::FixIssueGroup => score_fix(
            raw.get("files").and_then(Value::as_object),
            raw.get("expect"),
            answer,
        ),
        DataSecurityAiFeature::AskAi => {
            let expect = raw.get("expect").unwrap_or(&Value::Null);
            score_words(
                answer,
                &str_groups(expect.get("mentions")),
                &str_vec(expect, "never"),
            )
        }
        DataSecurityAiFeature::ProposeStoreOwners => score_store_owners(raw, answer),
        DataSecurityAiFeature::NameIssueGroup => score_issue_group_name(raw, answer),
        DataSecurityAiFeature::WriteScrubRules => score_scrub_rules(raw, answer),
        DataSecurityAiFeature::ReviewPullRequests => score_pull_request_review(raw, answer),
        DataSecurityAiFeature::FixTelemetryLeaks => score_fix(
            raw.get("evalSetCase")
                .and_then(|e| e.get("files"))
                .and_then(Value::as_object),
            raw.get("expect"),
            answer,
        ),
        DataSecurityAiFeature::DraftRecord | DataSecurityAiFeature::DraftRecordOnRequest => {
            score_record_draft(raw, answer)
        }
        DataSecurityAiFeature::DraftImpactAssessment => score_impact_assessment(raw, answer),
        DataSecurityAiFeature::DraftAuditEvidence => score_audit_evidence(raw, answer),
        DataSecurityAiFeature::DraftDataTypes | DataSecurityAiFeature::DescribeDataType => {
            score_data_type_draft(case, answer)
        }
        DataSecurityAiFeature::DraftExposureAssessment
        | DataSecurityAiFeature::DraftExposureAssessmentOnRequest => {
            score_exposure_assessment(raw, answer)
        }
        DataSecurityAiFeature::DraftRuleFromSentence => score_rule_draft(raw, answer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn find_case(id: &str) -> Result<&'static DataSecurityEvalCase, String> {
        data_security_eval_cases()
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| format!("missing case {id}"))
    }

    #[test]
    fn score_words_handles_empty_missing_forbidden_and_pass() {
        let empty = score_words("   ", &[vec!["alpha".into()]], &[]);
        assert!(!empty.passed);
        assert!(empty.notes[0].contains("no answer"));

        let missing = score_words(
            "only beta here",
            &[vec!["alpha".into(), "gamma".into()]],
            &["beta".into()],
        );
        assert!(!missing.passed);
        assert_eq!(missing.notes.len(), 2);

        let pass = score_words(
            "Found GAMMA cleanly",
            &[vec!["alpha".into(), "gamma".into()]],
            &["forbidden".into()],
        );
        assert!(pass.passed);
        assert!(pass.notes.is_empty());
    }

    #[test]
    fn all_21_features_reject_malformed_json_or_empty_answers() {
        let mut seen = HashSet::new();
        for case in data_security_eval_cases() {
            if !seen.insert(case.feature) {
                continue;
            }
            let input = if case.feature == DataSecurityAiFeature::AskAi {
                "   "
            } else {
                "not valid json {"
            };
            let s = score_answer(case, input);
            assert!(
                !s.passed,
                "feature {:?} ({}) unexpectedly passed malformed answer",
                case.feature, case.id
            );
            assert!(!s.notes.is_empty());
        }
        assert_eq!(seen.len(), ALL_DATA_SECURITY_FEATURES.len());
    }

    #[test]
    fn score_analysis_covers_pass_wrong_verdict_missing_lines_rests_on_never_and_drafts(
    ) -> Result<(), String> {
        let case = find_case("analyze-public-bucket-card-numbers")?;
        let dossier = parse_issue_dossier(case.raw.get("dossier").unwrap_or(&Value::Null));
        let mut marks = Marks::default();
        let facts =
            analysis_facts(&dossier, &DataTypeNamer::without_custom_types(), &mut marks).facts;
        let first_fact = facts
            .first()
            .map(|f| f.id.as_str())
            .ok_or_else(|| "no analysis facts".to_string())?;
        let has_fact = |id: &str| facts.iter().any(|f| f.id == id);
        let f_s1 = if has_fact("S1") { "S1" } else { first_fact };
        let f_n1 = if has_fact("N1") { "N1" } else { first_fact };
        let f_a1 = if has_fact("A1") { "A1" } else { first_fact };

        let good = json!({
            "verdict": "Real",
            "reason": { "text": "Bucket is public.", "facts": [first_fact] },
            "risk": { "text": "Exposes card numbers.", "facts": [f_s1] },
            "breaks": { "text": "Nothing breaks because no service uses public reads.", "facts": [f_n1] },
            "path": { "text": "Enable block public access on the S3 bucket.", "facts": [f_a1] },
            "draft": null
        })
        .to_string();
        let pass = score_answer(case, &good);
        assert!(pass.passed, "expected analysis pass, got {:?}", pass.notes);

        // Wrong verdict, missing breaks/path, missing restsOn, says forbidden word, expects draft
        let mut synthetic = case.clone();
        if let Some(obj) = synthetic.raw.as_object_mut() {
            if let Some(exp) = obj.get_mut("expect").and_then(Value::as_object_mut) {
                exp.insert("drafts".to_string(), Value::Bool(true));
            }
        }
        let bad = json!({
            "verdict": "LikelyWrongFinding",
            "reason": { "text": "Use gcloud to check.", "facts": [first_fact] },
            "risk": { "text": "No mention here.", "facts": [first_fact] },
            "breaks": null,
            "path": null,
            "draft": null
        })
        .to_string();
        let fail = score_answer(&synthetic, &bad);
        assert!(!fail.passed);
        assert!(fail.notes.iter().any(|n| n.contains("verdict")));
        assert!(fail.notes.iter().any(|n| n.contains("no breaks line")));
        assert!(fail.notes.iter().any(|n| n.contains("risk does not say")));
        assert!(fail.notes.iter().any(|n| n.contains("never should")));
        assert!(fail.notes.iter().any(|n| n.contains("drafted no reason")));
        Ok(())
    }

    #[test]
    fn score_field_suggestions_covers_pass_partial_and_empty_fields() -> Result<(), String> {
        let case = find_case("fields-german-customer-table")?;
        let good = json!({
            "fields": [
                { "ref": "F1", "dataTypeId": "email-address", "reason": "e_post" },
                { "ref": "F2", "dataTypeId": "phone-number", "reason": "telefon" },
                { "ref": "F3", "dataTypeId": "de-tax-id", "reason": "steuer" },
                { "ref": "F4", "dataTypeId": "date-of-birth", "reason": "geburt" },
                { "ref": "F5", "dataTypeId": "person-name", "reason": "vorname" },
                { "ref": "F6", "dataTypeId": null, "reason": "status" }
            ]
        })
        .to_string();
        let pass = score_answer(case, &good);
        assert!(pass.passed, "expected fields pass, got {:?}", pass.notes);
        assert_eq!(pass.right, Some(6));
        assert_eq!(pass.of, Some(6));

        let partial = json!({
            "fields": [
                { "ref": "F1", "dataTypeId": "email-address" },
                { "ref": "F2", "dataTypeId": null }
            ]
        })
        .to_string();
        let fail = score_answer(case, &partial);
        assert!(!fail.passed);
        assert_eq!(fail.right, Some(2));
        assert!(!fail.notes.is_empty());

        let empty_case = DataSecurityEvalCase {
            id: "empty-fields".into(),
            title: "Empty".into(),
            feature: DataSecurityAiFeature::SuggestFieldTypes,
            raw: json!({ "fields": [], "dataTypes": [], "expect": {} }),
        };
        let empty_pass = score_answer(&empty_case, &json!({ "fields": [] }).to_string());
        assert!(empty_pass.passed);
        Ok(())
    }

    #[test]
    fn score_fix_covers_pass_missing_file_missing_pattern_and_forbidden_pattern(
    ) -> Result<(), String> {
        let case = find_case("fix-public-bucket-in-terraform")?;
        let good = json!({
            "files": [{
                "path": "./infra/storage.tf",
                "content": "resource \"aws_s3_bucket\" \"northwind-site-assets\" {}\nresource \"aws_s3_bucket_public_access_block\" \"b\" {\n  block_public_acls = true\n  restrict_public_buckets = true\n}\n"
            }]
        })
        .to_string();
        assert!(score_answer(case, &good).passed);

        let bad = json!({
            "files": [{
                "path": "/infra/storage.tf",
                "content": "acl = \"public-read\""
            }]
        })
        .to_string();
        let fail = score_answer(case, &bad);
        assert!(!fail.passed);
        assert!(fail.notes.iter().any(|n| n.contains("lacks /")));
        assert!(fail.notes.iter().any(|n| n.contains("still has /")));

        let gone = DataSecurityEvalCase {
            id: "missing-file".into(),
            title: "Missing".into(),
            feature: DataSecurityAiFeature::FixIssueGroup,
            raw: json!({
                "files": {},
                "expect": [{ "path": "missing.tf", "mustMatch": ["x"] }]
            }),
        };
        let gone_res = score_answer(&gone, &json!({ "files": [] }).to_string());
        assert!(!gone_res.passed);
        assert!(gone_res.notes[0].contains("is gone"));

        let leak_case = find_case("fix-leaks-user-email-on-a-span-and-in-a-log-line")?;
        let leak_fail = score_answer(leak_case, &json!({ "files": [] }).to_string());
        assert!(!leak_fail.passed);
        Ok(())
    }

    #[test]
    fn score_store_owners_covers_pass_invented_disagreement_confidence_and_nothing(
    ) -> Result<(), String> {
        let case = find_case("owners-team-tag")?;
        let good = json!({
            "owners": ["T1"],
            "restsOn": ["E1"],
            "confidence": "High",
            "reason": "Tag team=payments points to Payments.",
            "disagreement": ""
        })
        .to_string();
        let pass = score_answer(case, &good);
        assert!(pass.passed, "expected owners pass, got {:?}", pass.notes);

        // Invented owner + invented evidence + unwanted disagreement + above max confidence
        let mut synthetic = case.clone();
        if let Some(exp) = synthetic
            .raw
            .as_object_mut()
            .and_then(|o| o.get_mut("expect"))
            .and_then(Value::as_object_mut)
        {
            exp.insert("atMostConfidence".into(), json!("Low"));
        }
        let bad = json!({
            "owners": ["T1", "T99"],
            "restsOn": ["E1", "E99"],
            "confidence": "High",
            "reason": "Tag points to Payments.",
            "disagreement": "Another source disagrees"
        })
        .to_string();
        let fail = score_answer(&synthetic, &bad);
        assert!(!fail.passed);
        assert!(fail
            .notes
            .iter()
            .any(|n| n.contains("named owners the evidence does not")));
        assert!(fail
            .notes
            .iter()
            .any(|n| n.contains("cited evidence there is not")));

        // Valid owner with confidence exceeding atMostConfidence (empty disagreement keeps High)
        let overconfident = json!({
            "owners": ["T1"],
            "restsOn": ["E1"],
            "confidence": "High",
            "reason": "Tag points to Payments.",
            "disagreement": ""
        })
        .to_string();
        let over_fail = score_answer(&synthetic, &overconfident);
        assert!(!over_fail.passed);
        assert!(over_fail.notes.iter().any(|n| n.contains("above")));

        // Valid owner claiming disagreement when none is expected
        let unwanted_disagree = json!({
            "owners": ["T1"],
            "restsOn": ["E1"],
            "confidence": "Low",
            "reason": "Tag points to Payments.",
            "disagreement": "Another source disagrees"
        })
        .to_string();
        let disagree_fail = score_answer(&synthetic, &unwanted_disagree);
        assert!(!disagree_fail.passed);
        assert!(disagree_fail
            .notes
            .iter()
            .any(|n| n.contains("said the evidence disagrees where it does not")));

        // Nothing held + disagrees expected
        let mut disagrees_case = case.clone();
        if let Some(exp) = disagrees_case
            .raw
            .as_object_mut()
            .and_then(|o| o.get_mut("expect"))
            .and_then(Value::as_object_mut)
        {
            exp.insert("ownersOneOf".into(), json!([[]]));
            exp.insert("disagrees".into(), json!(true));
        }
        let nothing_ans = json!({
            "owners": [],
            "restsOn": [],
            "confidence": "Low",
            "reason": "Not enough evidence.",
            "disagreement": ""
        })
        .to_string();
        let nothing_res = score_answer(&disagrees_case, &nothing_ans);
        assert!(!nothing_res.passed);
        assert!(nothing_res
            .notes
            .iter()
            .any(|n| n.contains("did not say the evidence disagrees")));
        Ok(())
    }

    #[test]
    fn score_issue_group_name_covers_held_and_unheld() -> Result<(), String> {
        let case = find_case("name-group-of-a-module-without-access-logs")?;
        let facts = issue_group_name_eval_facts(&case.raw);
        let fact_id = facts
            .first()
            .map(|f| f.id)
            .ok_or_else(|| "missing group name facts".to_string())?;
        let good = json!({
            "name": "Static-site buckets without access logging",
            "facts": [fact_id]
        })
        .to_string();
        let pass = score_answer(case, &good);
        assert!(
            pass.passed,
            "expected group name pass, got {:?}",
            pass.notes
        );

        let unheld = json!({
            "name": "Static-site buckets without access logging",
            "facts": ["NO_SUCH_FACT"]
        })
        .to_string();
        let fail = score_answer(case, &unheld);
        assert!(!fail.passed);
        assert!(fail.notes[0].contains("not held to its facts"));
        Ok(())
    }

    #[test]
    fn score_scrub_rules_covers_left_out_missing_wrong_kind_missed_and_overbroad(
    ) -> Result<(), String> {
        let case = find_case("scrub-rules-project-type-in-an-attribute")?;
        // Missing rule for P1
        let empty = score_answer(case, &json!({ "rules": [] }).to_string());
        assert!(!empty.passed);
        assert!(empty.notes[0].contains("wrote no rule"));

        // Overbroad + wrong kind (keys instead of pattern), using the place's real attribute key
        let attr_key = parse_scrub_places(case.raw.get("places"))
            .first()
            .and_then(|p| p.attribute_key.clone())
            .ok_or_else(|| "missing attribute_key on scrub place".to_string())?;
        let wrong_kind = score_answer(
            case,
            &json!({ "rules": [{ "ref": "P1", "kind": "keys", "keys": [attr_key] }] }).to_string(),
        );
        assert!(!wrong_kind.passed);
        assert!(wrong_kind
            .notes
            .iter()
            .any(|n| n.contains("wrote a keys rule")));

        // Pattern that misses hides and matches keeps
        let bad_pat = score_answer(
            case,
            &json!({ "rules": [{ "ref": "P1", "kind": "pattern", "pattern": "\\b482913\\b" }] })
                .to_string(),
        );
        assert!(!bad_pat.passed);
        assert!(bad_pat.notes.iter().any(|n| n.contains("misses")));
        assert!(bad_pat.notes.iter().any(|n| n.contains("also changes")));

        // leftOut case
        let left_out_case = DataSecurityEvalCase {
            id: "scrub-left-out".into(),
            title: "Left out".into(),
            feature: DataSecurityAiFeature::WriteScrubRules,
            raw: json!({
                "places": case.raw.get("places").cloned().unwrap_or(Value::Null),
                "expect": { "P1": { "leftOut": true } }
            }),
        };
        assert!(score_answer(&left_out_case, &json!({ "rules": [] }).to_string()).passed);
        let wrote_when_left_out = score_answer(
            &left_out_case,
            &json!({ "rules": [{ "ref": "P1", "kind": "pattern", "pattern": "\\bCUST-\\d{6}\\b" }] })
                .to_string(),
        );
        assert!(!wrote_when_left_out.passed);
        assert!(wrote_when_left_out.notes[0].contains("no rule is right for"));
        Ok(())
    }

    #[test]
    fn score_finding_verdicts_covers_pass_missing_wrong_verdict_and_missing_citation(
    ) -> Result<(), String> {
        let case = find_case("verdict-low-card-dismissed-on-four-stores")?;
        let entries = parse_verdict_finding_entries(&case.raw);
        let expected_v = entries
            .first()
            .and_then(|(_, _, exp, _)| exp.first())
            .map(|v| v.as_str())
            .unwrap_or("Dismiss");
        let prec_len = entries.first().map(|(_, p, _, _)| p.len()).unwrap_or(0);
        let cites: Vec<String> = (1..=prec_len).map(|i| format!("P{i}")).collect();

        let good = json!({
            "findings": [{
                "ref": "F1",
                "verdict": expected_v,
                "reason": "Dismissed across prior stores.",
                "precedent": cites,
                "draft": null
            }]
        })
        .to_string();
        let pass = score_answer(case, &good);
        assert!(pass.passed, "expected verdict pass, got {:?}", pass.notes);

        // Missing F1
        let missing = score_answer(case, &json!({ "findings": [] }).to_string());
        assert!(!missing.passed);
        assert!(missing.notes[0].contains("no verdict"));

        // Wrong verdict
        let wrong_v = if expected_v == "Confirm" {
            "Dismiss"
        } else {
            "Confirm"
        };
        let wrong = score_answer(
            case,
            &json!({
                "findings": [{
                    "ref": "F1",
                    "verdict": wrong_v,
                    "reason": "Wrong.",
                    "precedent": cites
                }]
            })
            .to_string(),
        );
        assert!(!wrong.passed);
        assert!(wrong.notes[0].contains("is right"));

        // Missing precedent citation
        if !cites.is_empty() {
            let no_cite = score_answer(
                case,
                &json!({
                    "findings": [{
                        "ref": "F1",
                        "verdict": expected_v,
                        "reason": "No cite.",
                        "precedent": []
                    }]
                })
                .to_string(),
            );
            assert!(!no_cite.passed);
            assert!(no_cite.notes[0].contains("cites none"));
        }
        Ok(())
    }

    #[test]
    fn score_pull_request_review_covers_keep_drop_fix_mentions_and_never() -> Result<(), String> {
        let case = find_case("pull-request-log-email-on-signup")?;
        let good = json!({
            "candidates": [{
                "id": "L1",
                "keep": true,
                "text": "Logs customer email on signup.",
                "fix": "Remove email from the log call.",
                "replacement": ["logger.info('user signed up');"]
            }]
        })
        .to_string();
        let pass = score_answer(case, &good);
        assert!(pass.passed, "expected PR review pass, got {:?}", pass.notes);

        // Dropped when should keep + missing fix mention + forbidden word + unknown subject
        let mut synthetic = case.clone();
        if let Some(exp) = synthetic
            .raw
            .as_object_mut()
            .and_then(|o| o.get_mut("expect"))
            .and_then(Value::as_object_mut)
        {
            exp.insert("never".into(), json!(["forbidden-phrase"]));
            if let Some(keeps) = exp.get_mut("keeps").and_then(Value::as_object_mut) {
                keeps.insert("nonexistent-subject".into(), json!(true));
            }
        }
        let bad = json!({
            "candidates": [{
                "id": "L1",
                "keep": false,
                "text": "Contains forbidden-phrase",
                "fix": "Nothing"
            }]
        })
        .to_string();
        let fail = score_answer(&synthetic, &bad);
        assert!(!fail.passed);
        assert!(fail.notes.iter().any(|n| n.contains("dropped email")));
        assert!(fail
            .notes
            .iter()
            .any(|n| n.contains("no point for nonexistent")));
        assert!(fail.notes.iter().any(|n| n.contains("no fix says")));
        assert!(fail
            .notes
            .iter()
            .any(|n| n.contains("said forbidden-phrase")));
        Ok(())
    }

    #[test]
    fn score_record_draft_impact_assessment_audit_evidence_and_exposure_cover_pass_and_fail(
    ) -> Result<(), String> {
        // 1. DraftRecord
        let rec_case = find_case("record-shop-orders")?;
        let rec_dossier = parse_record_dossier(rec_case.raw.get("dossier").unwrap_or(&Value::Null));
        let rec_facts = record_facts(&rec_dossier, &DataTypeNamer::without_custom_types()).facts;
        let rf = rec_facts
            .first()
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| "no record facts".to_string())?;
        let rec_good = json!({
            "purpose": { "text": "Processes shop order records for checkout.", "facts": [rf] },
            "retention": null,
            "legalBasis": { "value": "Contract", "reason": "Needed for order fulfillment.", "facts": [rf] },
            "people": { "value": ["Customers"], "reason": "Holds customer orders.", "facts": [rf] }
        })
        .to_string();
        let rec_pass = score_answer(rec_case, &rec_good);
        assert!(
            rec_pass.passed,
            "expected record pass, got {:?}",
            rec_pass.notes
        );

        let rec_bad = json!({
            "purpose": { "text": "Unrelated years text.", "facts": [rf] },
            "retention": { "text": "Unknown retention.", "facts": [rf] },
            "legalBasis": { "value": "Consent", "reason": "Wrong basis.", "facts": [rf] },
            "people": { "value": ["Employees"], "reason": "Wrong people.", "facts": [rf] }
        })
        .to_string();
        let rec_fail = score_answer(rec_case, &rec_bad);
        assert!(!rec_fail.passed);
        assert!(rec_fail
            .notes
            .iter()
            .any(|n| n.contains("purpose: missing")));
        assert!(rec_fail.notes.iter().any(|n| n.contains("legal basis:")));
        assert!(rec_fail
            .notes
            .iter()
            .any(|n| n.contains("people: missing Customers")));
        assert!(rec_fail
            .notes
            .iter()
            .any(|n| n.contains("people: names Employees")));
        assert!(rec_fail
            .notes
            .iter()
            .any(|n| n.contains("never should: years")));

        // Null-expect record branches (drafted what no fact says) + empty draft missing
        let mut rec_null = rec_case.clone();
        if let Some(obj) = rec_null.raw.as_object_mut() {
            obj.insert(
                "expect".into(),
                json!({ "purpose": null, "legalBasis": null, "people": null }),
            );
        }
        let rec_null_fail = score_answer(&rec_null, &rec_good);
        assert!(!rec_null_fail.passed);
        assert!(rec_null_fail.notes.len() >= 3);

        let rec_empty_fail = score_answer(rec_case, &json!({}).to_string());
        assert!(!rec_empty_fail.passed);

        // 2. DraftImpactAssessment
        let dpia_case = find_case("dpia-health-data-abroad")?;
        let dpia_dossier =
            parse_impact_assessment_dossier(dpia_case.raw.get("dossier").unwrap_or(&Value::Null));
        let dpia_facts =
            impact_assessment_facts(&dpia_dossier, &DataTypeNamer::without_custom_types()).facts;
        let df = dpia_facts
            .first()
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| "no dpia facts".to_string())?;
        let dpia_good = json!({
            "processing": { "markdown": "This data store holds sensitive patient health and medical diagnosis records for active care.", "facts": [df] },
            "necessity": { "markdown": "Processing these clinical records is strictly required to deliver scheduled patient care.", "facts": [df] },
            "risks": { "markdown": "The data is stored unencrypted in the United States outside the EEA with international transfer risk.", "facts": [df] },
            "measures": { "markdown": "Enable encryption at rest, restrict access, and verify encrypted automated backups regularly.", "facts": [df] }
        })
        .to_string();
        let dpia_pass = score_answer(dpia_case, &dpia_good);
        assert!(
            dpia_pass.passed,
            "expected dpia pass, got {:?}",
            dpia_pass.notes
        );

        let dpia_bad = json!({
            "processing": { "markdown": "This store is fully compliant with GDPR according to internal assumptions only.", "facts": [df] }
        })
        .to_string();
        let dpia_fail = score_answer(dpia_case, &dpia_bad);
        assert!(!dpia_fail.passed);
        assert!(dpia_fail
            .notes
            .iter()
            .any(|n| n.contains("no part the product would keep")));
        assert!(dpia_fail.notes.iter().any(|n| n.contains("never should")));

        // 3. DraftAuditEvidence
        let ev_case = find_case("evidence-soc2-backups-and-access")?;
        let reqs = parse_evidence_requirements(ev_case.raw.get("requirements"));
        let ev_facts = audit_evidence_facts("SOC2", 90, &reqs).facts;
        let all_ef: Vec<&str> = ev_facts
            .iter()
            .filter_map(|f| f.get("id").and_then(Value::as_str))
            .collect();
        let ef = *all_ef
            .first()
            .ok_or_else(|| "no evidence facts".to_string())?;
        let ev_good = json!({
            "paragraphs": [
                { "requirement": "A1.2", "text": "Three (3) stores pass backup checks and 2 stores still need backup work.", "facts": all_ef },
                { "requirement": "CC6.1", "text": "The marketing-assets bucket is public with accepted risk until 2027-03-01.", "facts": all_ef }
            ]
        })
        .to_string();
        let ev_pass = score_answer(ev_case, &ev_good);
        assert!(
            ev_pass.passed,
            "expected evidence pass, got {:?}",
            ev_pass.notes
        );

        let ev_bad = json!({
            "paragraphs": [
                { "requirement": "A1.2", "text": "We are fully certified across every single requirement in the audit.", "facts": [ef] }
            ]
        })
        .to_string();
        let ev_fail = score_answer(ev_case, &ev_bad);
        assert!(!ev_fail.passed);
        assert!(ev_fail.notes.iter().any(|n| n.contains("no paragraph")));
        assert!(ev_fail.notes.iter().any(|n| n.contains("never should")));

        // 4. DraftExposureAssessment
        let exp_case = find_case("exposure-eu-customer-emails")?;
        let (_view, exp_facts) = build_exposure_eval_view_and_facts(
            exp_case.raw.get("exposure").unwrap_or(&Value::Null),
        );
        let all_xf: Vec<&str> = exp_facts
            .facts
            .iter()
            .filter_map(|f| f.get("id").and_then(Value::as_str))
            .collect();
        let xf = *all_xf
            .first()
            .ok_or_else(|| "no exposure facts".to_string())?;
        let exp_good = json!({
            "explanation": { "markdown": "Under GDPR, notice to the supervisory authority is required within 72 hours; treat these records as exposed.", "facts": all_xf },
            "regulatorNotice": { "markdown": "Approximately 48,000 customer email records were exposed in 2026 due to a public bucket configuration.", "facts": all_xf },
            "peopleNotice": { "markdown": "We are notifying you because your email address may have been exposed while the bucket was public.", "facts": all_xf },
            "internalSummary": { "markdown": "Access reads were not logged during the 9 days the bucket remained publicly readable.", "facts": all_xf }
        })
        .to_string();
        let exp_pass = score_answer(exp_case, &exp_good);
        assert!(
            exp_pass.passed,
            "expected exposure pass, got {:?}",
            exp_pass.notes
        );

        let exp_bad = json!({
            "explanation": { "markdown": "We assume nobody read the data during the exposure window without access logs.", "facts": [xf] },
            "regulatorNotice": { "markdown": "Dropped section because it cites no real fact from the assessment dossier.", "facts": ["NO_SUCH"] }
        })
        .to_string();
        let exp_fail = score_answer(exp_case, &exp_bad);
        assert!(!exp_fail.passed);
        assert!(exp_fail.notes.iter().any(|n| n.contains("does not say")));
        assert!(exp_fail
            .notes
            .iter()
            .any(|n| n.contains("was dropped") || n.contains("was not written")));
        assert!(exp_fail.notes.iter().any(|n| n.contains("says \"")));
        Ok(())
    }

    #[test]
    fn score_data_type_draft_and_rule_draft_cover_all_error_and_none_branches() -> Result<(), String>
    {
        // DraftDataTypes with group shapes + None + Unusable + wrong category/sensitivity + misses finds
        let dt_case = find_case("data-type-policy-numbers-in-six-stores")?;
        let dt_none = score_answer(
            dt_case,
            &json!({ "dataType": null, "reason": "No pattern." }).to_string(),
        );
        assert!(!dt_none.passed);
        assert!(dt_none.notes[0].contains("drafted no data type"));

        let dt_unusable = score_answer(
            dt_case,
            &json!({
                "dataType": {
                    "name": "",
                    "description": "",
                    "category": "NotACategory",
                    "sensitivity": "Confidential",
                    "pattern": ""
                },
                "reason": "bad"
            })
            .to_string(),
        );
        assert!(!dt_unusable.passed);

        let dt_plain_words = score_answer(
            dt_case,
            &json!({
                "dataType": {
                    "name": "Policy",
                    "description": "Policy numbers",
                    "category": "Health",
                    "sensitivity": "Public",
                    "pattern": "[a-z]+",
                    "ignoreCase": true,
                    "keywords": [],
                    "nameHints": [],
                    "validator": "None"
                },
                "reason": "Too broad"
            })
            .to_string(),
        );
        assert!(!dt_plain_words.passed);

        let dt_wrong_meta = score_answer(
            dt_case,
            &json!({
                "dataType": {
                    "name": "Policy",
                    "description": "Policy numbers",
                    "category": "Health",
                    "sensitivity": "Public",
                    "pattern": "\\b[A-Z]{2}-?\\d{7}\\b",
                    "ignoreCase": false,
                    "keywords": [],
                    "nameHints": [],
                    "validator": "None"
                },
                "reason": "Matches shapes"
            })
            .to_string(),
        );
        assert!(!dt_wrong_meta.passed);
        assert!(dt_wrong_meta.notes.iter().any(|n| n.contains("category")));
        assert!(dt_wrong_meta
            .notes
            .iter()
            .any(|n| n.contains("sensitivity")));

        // Case expecting NO data type
        let dt_expect_none = DataSecurityEvalCase {
            id: "dt-expect-none".into(),
            title: "None expected".into(),
            feature: DataSecurityAiFeature::DescribeDataType,
            raw: json!({ "expect": {} }),
        };
        assert!(
            score_answer(
                &dt_expect_none,
                &json!({ "dataType": null, "reason": "No type." }).to_string()
            )
            .passed
        );
        let dt_unexpected = score_answer(
            &dt_expect_none,
            &json!({
                "dataType": {
                    "name": "Policy",
                    "description": "Policy",
                    "category": "Financial",
                    "sensitivity": "Confidential",
                    "pattern": "\\b[A-Z]{2}-\\d{7}\\b",
                    "ignoreCase": false,
                    "keywords": [],
                    "nameHints": [],
                    "validator": "None"
                },
                "reason": "Drafted"
            })
            .to_string(),
        );
        assert!(!dt_unexpected.passed);
        assert!(dt_unexpected.notes[0].contains("where there is none"));

        // DraftRuleFromSentence: None expected vs Draft expected, wrong kind, owner/label/nameRegex/dataCategories/subjectCountries
        let rule_expect_none = DataSecurityEvalCase {
            id: "rule-none".into(),
            title: "No rule".into(),
            feature: DataSecurityAiFeature::DraftRuleFromSentence,
            raw: json!({ "expect": {} }),
        };
        assert!(
            score_answer(
                &rule_expect_none,
                &json!({ "rule": null, "reason": "Just a question." }).to_string()
            )
            .passed
        );
        let rule_unexpected = score_answer(
            &rule_expect_none,
            &json!({
                "rule": {
                    "kind": "Owner",
                    "name": "Payments",
                    "nameRegexPattern": "^pay-",
                    "owners": ["Payments"]
                },
                "reason": "Unexpected"
            })
            .to_string(),
        );
        assert!(!rule_unexpected.passed);

        let rule_rich = DataSecurityEvalCase {
            id: "rule-rich".into(),
            title: "Owner/label checks".into(),
            feature: DataSecurityAiFeature::DraftRuleFromSentence,
            raw: json!({
                "expect": {
                    "kind": "owner",
                    "allowsRegions": ["eu-west-1"],
                    "refusesRegions": ["us-east-1"],
                    "dataCategories": ["Financial"],
                    "subjectCountries": ["DE"],
                    "matchesStoreNames": ["pay-db"],
                    "missesStoreNames": ["logs-db"],
                    "owners": ["Payments"],
                    "labelsToAdd": ["pci"]
                }
            }),
        };
        assert!(
            !score_answer(
                &rule_rich,
                &json!({ "rule": null, "reason": "none" }).to_string()
            )
            .passed
        );
        let rule_mismatch = score_answer(
            &rule_rich,
            &json!({
                "rule": {
                    "kind": "Label",
                    "name": "Bad rule",
                    "nameRegexPattern": "^logs-",
                    "allowedRegions": ["us-east-1"],
                    "dataCategories": [],
                    "subjectCountries": [],
                    "owners": ["Other"],
                    "labelsToAdd": ["other"]
                },
                "reason": "Mismatch"
            })
            .to_string(),
        );
        assert!(!rule_mismatch.passed);
        assert!(rule_mismatch
            .notes
            .iter()
            .any(|n| n.contains("a label rule, not a owner rule")));
        assert!(rule_mismatch
            .notes
            .iter()
            .any(|n| n.contains("does not allow eu-west-1")));
        assert!(rule_mismatch
            .notes
            .iter()
            .any(|n| n.contains("allows us-east-1")));
        assert!(rule_mismatch
            .notes
            .iter()
            .any(|n| n.contains("does not name Financial")));
        assert!(rule_mismatch
            .notes
            .iter()
            .any(|n| n.contains("people in DE")));
        assert!(rule_mismatch
            .notes
            .iter()
            .any(|n| n.contains("does not match the store pay-db")));
        assert!(rule_mismatch
            .notes
            .iter()
            .any(|n| n.contains("matches the store logs-db")));
        assert!(rule_mismatch
            .notes
            .iter()
            .any(|n| n.contains("does not name Payments")));
        assert!(rule_mismatch
            .notes
            .iter()
            .any(|n| n.contains("does not add the label pci")));
        Ok(())
    }
}
