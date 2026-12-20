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
use ou_model_hooks::rule_patterns::test_regex;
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
    test_regex(&draft.name_regex_pattern, name).unwrap_or(false)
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
