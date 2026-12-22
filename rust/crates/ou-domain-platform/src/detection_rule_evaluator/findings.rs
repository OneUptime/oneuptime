//! Detection rule match evaluation, correlation finding writers, and entity risk recording.

use super::*;
use crate::detection_reads::{
    detection_read_settings, read_date, read_number, read_rows, read_text, read_texts,
    DetectionMatchGroup as MatchGroup,
};
use crate::detection_rule_exceptions::{
    and_restrictions, exceptions_filter, DetectionRuleException,
};
use crate::security_case_ingest::{
    record_detections_with_ai, SecurityDetectionSignal, SOURCE_DETECTION_RULE,
};
use crate::security_entity_links::EventConnectionWindow;
use crate::security_entity_risk::recorder::{EntityRisk, RiskFinding};
use crate::security_entity_risk::score::{
    risk_points_for_severity, Observation as RiskObservation,
};
use crate::security_event_alerting::{
    open_deduped_records_with_links, resolve_severity_id, AlertableMatch, SecurityRecordKind,
};
use crate::security_event_rows::{
    insert_security_event_rows, project_retention_days, retention_date,
    telemetry_service_from_name, time_ordered_id,
};
use crate::security_signals::entities::{
    entities_from_observables, infer_security_entity_type, merge_security_entities,
    security_entity_type_for_field, SecurityEntity,
};
use crate::security_signals::matched_events::{
    matched_events_share, matched_events_statement, matched_outcomes_statement,
    read_matched_events_rows, MatchedEvents, MatchedEventsRead,
};
use crate::security_signals::{
    detection_fingerprints_of_source, is_severe_sigma_level, ocsf_severity_id,
    sigma_level_severity, DetectionFingerprintKind, DetectionFingerprints,
};
use crate::sigma_clickhouse::{distinct_count_expression, field_expression, field_has_value};
use crate::sigma_correlations::{Correlation, CorrelationRead, TEMPORAL_CANDIDATE_LIMIT};
use chrono::{DateTime, Utc};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, Statement};
use ou_markdown::FeedMarkdown;
use ou_security::sigma::DetectionRuleHeader;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The groups a correlation matched in one read, and what the run says of it.
pub(super) async fn find_correlation_matches(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    correlation: &Correlation<'_>,
    read: &RuleRead,
    filter: Option<&Statement>,
) -> Result<(Vec<MatchGroup>, Option<String>), String> {
    let retention_in_days = project_retention_days(&context.deps.pool, rule.project_id).await?;
    let restrict_to = and_restrictions(read.restrict_to.as_ref(), filter);
    let matches = CorrelationRead {
        project_id: rule.project_id,
        start: read.start,
        end: read.end,
        restrict_to: restrict_to.as_ref(),
        arrival: read.count_arrival.as_ref(),
        kept_at: Utc::now(),
        retention_in_days,
        max_groups: DETECTION_MAX_FINDINGS_PER_EVALUATION + 1,
    }
    .find_matches(correlation, context.clickhouse)
    .await?;
    let capped = matches.is_capped.then(|| {
        format!("This run checked the {TEMPORAL_CANDIDATE_LIMIT} most recently active groups; the next runs check the rest.")
    });
    let notices: Vec<String> = [capped, describe_retention(correlation, retention_in_days)]
        .into_iter()
        .flatten()
        .collect();
    Ok((
        matches.groups,
        (!notices.is_empty()).then(|| notices.join(" ")),
    ))
}

/// The groups of one read (`findSingleRuleMatches` through `SecurityEventService.findDetectionMatches`).
pub(super) async fn find_matches(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    definition: &RuleDefinition,
    read: &RuleRead,
    filter: Option<&Statement>,
) -> Result<Vec<MatchGroup>, String> {
    let restricted = and_restrictions(Some(&definition.condition), read.restrict_to.as_ref());
    let condition = and_restrictions(restricted.as_ref(), filter)
        .unwrap_or_else(|| definition.condition.clone());
    let group = rule.group_field().map(field_expression);
    let distinct = rule.distinct_field().map(distinct_count_expression);
    let has_value = rule.group_field().map(field_has_value);
    let threshold = rule.effective_threshold();
    let mut stmt = Statement::from_sql("SELECT ");
    match &group {
        Some(group) => {
            stmt.append(group);
        }
        None => {
            stmt.push_sql("''");
        }
    }
    stmt.push_sql(" AS groupValue, count() AS matchCount, ");
    match &distinct {
        Some(distinct) => {
            stmt.push_sql("uniqExact(nullIf(");
            stmt.append(distinct);
            stmt.push_sql(", ''))");
        }
        None => {
            stmt.push_sql("0");
        }
    }
    stmt.push_sql(" AS distinctCount");
    if let Some(arrival) = &read.count_arrival {
        stmt.push_sql(", countIf(");
        stmt.append(&arrival.arrived_before());
        stmt.push_sql(") AS matchCountBefore, ");
        match &distinct {
            Some(distinct) => {
                stmt.push_sql("uniqExactIf(nullIf(");
                stmt.append(distinct);
                stmt.push_sql(", ''), ");
                stmt.append(&arrival.arrived_before());
                stmt.push_sql(")");
            }
            None => {
                stmt.push_sql("0");
            }
        }
        stmt.push_sql(" AS distinctCountBefore, countIf(");
        stmt.append(&arrival.is_candidate());
        stmt.push_sql(") AS candidateMatches");
    }
    if read.read_first_seen {
        stmt.push_sql(", min(time) AS firstSeenAt");
    }
    stmt.push_sql(", any(message) AS sampleMessage, arrayDistinct(arrayFlatten(groupArray(20)(observables))) AS sampleObservables FROM ");
    stmt.push_identifier(context.clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, rule.project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(read.start),
    );
    stmt.push_sql(" AND time < ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(read.end),
    );
    stmt.push_sql(" AND (");
    stmt.append(&condition);
    stmt.push_sql(")");
    let leaves_out_no_value = group.is_some() && (distinct.is_some() || threshold > 1);
    if leaves_out_no_value {
        if let Some(has_value) = &has_value {
            stmt.push_sql(" AND (");
            stmt.append(has_value);
            stmt.push_sql(")");
        }
    }
    if let Some(arrival) = &read.count_arrival {
        stmt.push_sql(" AND ");
        stmt.append(&arrival.arrived_by());
        if let Some(group) = &group {
            stmt.push_sql(" AND ");
            stmt.append(group);
            stmt.push_sql(" IN (SELECT ");
            stmt.append(group);
            stmt.push_sql(" FROM ");
            stmt.push_identifier(context.clickhouse.database());
            stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
            stmt.push_param(ChParamType::String, rule.project_id.to_string());
            stmt.push_sql(" AND time >= ");
            stmt.push_param(
                ChParamType::DateTime64,
                format_clickhouse_datetime64(arrival.candidate_start),
            );
            stmt.push_sql(" AND time < ");
            stmt.push_param(
                ChParamType::DateTime64,
                format_clickhouse_datetime64(arrival.candidate_end),
            );
            stmt.push_sql(" AND ");
            stmt.append(&arrival.is_candidate());
            if leaves_out_no_value {
                if let Some(has_value) = &has_value {
                    stmt.push_sql(" AND (");
                    stmt.append(has_value);
                    stmt.push_sql(")");
                }
            }
            stmt.push_sql(")");
        }
    }
    stmt.push_sql(" GROUP BY groupValue");
    let counted = if distinct.is_some() {
        "distinctCount"
    } else {
        "matchCount"
    };
    if read.count_arrival.is_some() {
        stmt.push_sql(&format!(" HAVING candidateMatches > 0 AND {counted} >= "));
        stmt.push_param(ChParamType::Int64, threshold.to_string());
        stmt.push_sql(&format!(" AND {counted}Before < "));
        stmt.push_param(ChParamType::Int64, threshold.to_string());
    } else if distinct.is_some() || threshold > 1 {
        stmt.push_sql(&format!(" HAVING {counted} >= "));
        stmt.push_param(ChParamType::Int64, threshold.to_string());
    }
    stmt.push_sql(&format!(" ORDER BY {counted} DESC LIMIT "));
    stmt.push_param(
        ChParamType::Int64,
        (DETECTION_MAX_FINDINGS_PER_EVALUATION + 1).to_string(),
    );
    let rows = read_rows(context.clickhouse, &stmt, "The rule's matches").await?;
    let uses_distinct = distinct.is_some();
    Ok(rows
        .iter()
        .map(|row| MatchGroup {
            group_value: read_text(row.get("groupValue")),
            match_count: read_number(row.get("matchCount")),
            distinct_count: read_number(row.get("distinctCount")),
            sample_message: read_text(row.get("sampleMessage")),
            sample_observables: read_texts(row.get("sampleObservables")),
            first_seen_at: read
                .read_first_seen
                .then(|| read_date(row.get("firstSeenAt")))
                .flatten(),
            ..MatchGroup::default()
        })
        // The query's HAVING already enforces the threshold; it is applied again here so the
        // firing does not depend on which side built the rows (`doesGroupMeetDetectionThreshold`).
        .filter(|group| {
            group.match_count > 0
                && (if uses_distinct {
                    group.distinct_count
                } else {
                    group.match_count
                }) >= threshold
        })
        .collect())
}

pub(super) fn fingerprints_of(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    group_value: &str,
) -> DetectionFingerprints {
    detection_fingerprints_of_source(
        &context.encryption_secret,
        &rule.project_id.to_string(),
        DetectionFingerprintKind::DetectionRule,
        &rule.id.to_string(),
        group_value,
    )
}

/// The name of one group's firing, and the names it had before #11130
/// (`getDetectionFiringKey`, `getDetectionFormerFiringKeys`).
pub(super) fn firing_keys_of(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    firing: Option<&Firing>,
    group_value: &str,
) -> (Option<String>, Vec<String>) {
    let Some(prefix) = firing.map(firing_key_prefix) else {
        return (None, Vec::new());
    };
    let project = rule.project_id.to_string();
    let current = format!(
        "{prefix}{}",
        crate::security_signals::detection_fingerprint(
            &context.encryption_secret,
            &project,
            DetectionFingerprintKind::DetectionRule,
            group_value,
        )
    );
    let legacy = format!(
        "{prefix}{}",
        crate::security_signals::legacy_detection_fingerprint(
            DetectionFingerprintKind::DetectionRule,
            group_value
        )
    );
    let former = if legacy == current {
        Vec::new()
    } else {
        vec![legacy]
    };
    (Some(current), former)
}

/// What a group is about: its value - or each a correlation grouped by - typed by its field, and
/// its sample observables (`getMatchGroupEntities`).
pub(super) fn group_entities(rule: &DetectionRule, group: &MatchGroup) -> Vec<SecurityEntity> {
    let entity = |field: Option<&str>, value: &str| {
        let entity_type = security_entity_type_for_field(field)
            .unwrap_or_else(|| infer_security_entity_type(value));
        SecurityEntity::new(entity_type, value)
    };
    let group_entities: Vec<SecurityEntity> = match &group.group_fields {
        Some(fields) => fields
            .iter()
            .map(|(field, value)| entity(Some(field), value))
            .collect(),
        None if group.group_value.is_empty() => Vec::new(),
        None => vec![entity(rule.group_field(), &group.group_value)],
    };
    let observed = entities_from_observables(&group.sample_observables);
    merge_security_entities(&[&group_entities, &observed])
}

pub(super) fn match_title(rule: &DetectionRule, group: &MatchGroup) -> String {
    if group.group_value.is_empty() {
        format!("[Detection] {}", rule.name)
    } else {
        format!("[Detection] {} — {}", rule.name, group.group_value)
    }
}

pub(super) fn match_description(
    rule: &DetectionRule,
    header: &DetectionRuleHeader,
    group: &MatchGroup,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let description = if rule.description.is_empty() {
        &header.description
    } else {
        &rule.description
    };
    if !description.is_empty() {
        parts.push(description.clone());
    }
    parts.push(format!(
        "Detection rule matched {} security event{} between {} and {}.",
        group.match_count,
        if group.match_count == 1 { "" } else { "s" },
        formatted_date(start),
        formatted_date(end)
    ));
    if let Some(summary) = &group.summary {
        parts.push(format!("What happened: {summary}."));
    } else if let Some(field) = rule.distinct_field() {
        parts.push(format!(
            "{} distinct {field} value{} across these events (rule threshold: {}).",
            group.distinct_count,
            if group.distinct_count == 1 { "" } else { "s" },
            rule.effective_threshold()
        ));
    }
    if !group.sample_message.is_empty() {
        parts.push(format!("Sample event: {}", group.sample_message));
    }
    if !group.sample_observables.is_empty() {
        let shown: Vec<&str> = group
            .sample_observables
            .iter()
            .take(20)
            .map(String::as_str)
            .collect();
        parts.push(format!("Observables: {}", shown.join(", ")));
    }
    parts.join("\n\n")
}

/// A case detection's description (`detectionRuleMatchMarkdown`).
pub(super) fn match_markdown(
    rule_name: &str,
    rule_description: &str,
    group: &MatchGroup,
    distinct: Option<(&str, i64)>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> String {
    use ou_markdown::FeedMarkdown;
    let mut parts: Vec<String> = Vec::new();
    if !rule_description.trim().is_empty() {
        parts.push(rule_description.trim().to_string());
    }
    let count = group.match_count.to_string();
    let plural = if group.match_count == 1 { "" } else { "s" };
    let window_start = formatted_date(start);
    let window_end = formatted_date(end);
    parts.push(
        FeedMarkdown::builder()
            .lit("Detection rule **")
            .text(rule_name)
            .lit("** matched ")
            .text(&count)
            .lit(" security event")
            .lit(plural)
            .lit(" between ")
            .text(&window_start)
            .lit(" and ")
            .text(&window_end)
            .lit(".")
            .build()
            .into_string(),
    );
    if let Some(summary) = &group.summary {
        parts.push(
            FeedMarkdown::builder()
                .lit("What happened: ")
                .text(summary)
                .lit(".")
                .build()
                .into_string(),
        );
    }
    if let Some((field, threshold)) = distinct.filter(|_| group.summary.is_none()) {
        let distinct_count = group.distinct_count.to_string();
        let code = FeedMarkdown::code(field);
        let threshold = threshold.to_string();
        parts.push(
            FeedMarkdown::builder()
                .text(&distinct_count)
                .lit(" distinct ")
                .markdown(&code)
                .lit(if group.distinct_count == 1 {
                    " value"
                } else {
                    " values"
                })
                .lit(" across these events (rule threshold: ")
                .text(&threshold)
                .lit(").")
                .build()
                .into_string(),
        );
    }
    if !group.sample_message.is_empty() {
        let code = FeedMarkdown::code(&group.sample_message);
        parts.push(
            FeedMarkdown::builder()
                .lit("Sample event: ")
                .markdown(&code)
                .build()
                .into_string(),
        );
    }
    if !group.sample_observables.is_empty() {
        let codes: Vec<String> = group
            .sample_observables
            .iter()
            .take(20)
            .map(|value| FeedMarkdown::code(value).into_string())
            .collect();
        parts.push(format!("Observables: {}", codes.join(", ")));
    }
    parts.join("\n\n")
}

pub(super) fn root_cause(rule_name: &str) -> String {
    ou_markdown::FeedMarkdown::builder()
        .lit("Sigma detection rule \"")
        .text(rule_name)
        .lit("\" matched security events.")
        .build()
        .into_string()
}

pub(super) struct JudgeRequest<'a> {
    pub(super) rule: &'a DetectionRule,
    pub(super) definition: &'a RuleDefinition,
    pub(super) read: &'a RuleRead,
    pub(super) exceptions: &'a [DetectionRuleException],
    pub(super) range: &'a ArrivalRange,
    pub(super) judged_until: DateTime<Utc>,
}

/// One judgement of a rule's read: its groups recorded, alerted, declared, written and handed to
/// the cases as the rule's switches say (`judge`).
pub(super) async fn judge(
    context: &RunContext<'_>,
    req: &JudgeRequest<'_>,
    marked: &mut bool,
) -> Result<Judgement, String> {
    let &JudgeRequest {
        rule,
        definition,
        read,
        exceptions,
        range,
        judged_until,
    } = req;
    let filter = exceptions_filter(exceptions);
    let (matched, read_notice) = match definition.correlation() {
        Some(correlation) => {
            find_correlation_matches(context, rule, &correlation, read, filter.as_ref()).await?
        }
        None => (
            find_matches(context, rule, definition, read, filter.as_ref()).await?,
            None,
        ),
    };
    let recorded: Vec<MatchGroup> = matched
        .iter()
        .take(DETECTION_MAX_FINDINGS_PER_EVALUATION)
        .cloned()
        .collect();
    let more_than_read = matched.len() > DETECTION_MAX_FINDINGS_PER_EVALUATION;
    let opened: Vec<MatchGroup> = recorded
        .iter()
        .take(DETECTION_MAX_GROUPS_PER_EVALUATION)
        .cloned()
        .collect();
    let overflow: Vec<MatchGroup> = recorded
        .iter()
        .skip(DETECTION_MAX_GROUPS_PER_EVALUATION)
        .cloned()
        .collect();
    let mut covered_from = read.covered_from.unwrap_or(read.start);
    for group in &recorded {
        if let Some(first) = group.first_seen_at {
            covered_from = covered_from.min(first);
        }
    }
    let setup_test = read.is_setup_test;
    let covered_until = read.covered_until;
    let writes_findings = !setup_test && rule.should_write_detection_finding != Some(false);
    let overflow_notice = (!overflow.is_empty() || more_than_read).then(|| {
        describe_overflow(
            recorded.len(),
            more_than_read,
            opened.len(),
            writes_findings,
        )
    });
    let mut judgement = Judgement {
        matched_groups: u64::try_from(recorded.len()).unwrap_or(u64::MAX),
        overflow_notice: overflow_notice.clone(),
        read_notice,
        ..Judgement::default()
    };
    if recorded.is_empty() {
        return Ok(judgement);
    }
    // The stretch is marked on the rule before any of its firings does anything.
    if !setup_test && !*marked {
        mark_scheduled_run(context, rule, range.arrived_after, judged_until).await?;
        *marked = true;
    }
    let rule_name = if rule.name.is_empty() {
        definition.header.title.clone()
    } else {
        rule.name.clone()
    };
    let level = definition.header.level.as_str();
    let severity = sigma_level_severity(level);

    if !setup_test
        && (rule.should_create_alert != Some(false) || rule.should_create_incident == Some(true))
    {
        let matches: Vec<AlertableMatch> = opened
            .iter()
            .map(|group| {
                let fingerprints = fingerprints_of(context, rule, &group.group_value);
                AlertableMatch {
                    fingerprint: fingerprints.fingerprint,
                    former_fingerprints: fingerprints.former_fingerprints,
                    title: match_title(rule, group),
                    description: match_description(
                        rule,
                        &definition.header,
                        group,
                        covered_from,
                        covered_until,
                    ),
                    root_cause: root_cause(&rule.name),
                    entities: group_entities(rule, group),
                    ..AlertableMatch::default()
                }
            })
            .collect();
        let label = format!("DetectionRuleEvaluator: rule {}", rule.id);
        for (kind, wanted, explicit) in [
            (
                SecurityRecordKind::Alert,
                rule.should_create_alert != Some(false),
                rule.alert_severity_id,
            ),
            (
                SecurityRecordKind::Incident,
                rule.should_create_incident == Some(true),
                rule.incident_severity_id,
            ),
        ] {
            if !wanted {
                continue;
            }
            let severity_id = resolve_severity_id(
                &context.deps.pool,
                kind,
                rule.project_id,
                explicit,
                level,
                is_severe_sigma_level(level),
            )
            .await?;
            let Some(severity_id) = severity_id else {
                tracing::warn!(project_id = %rule.project_id, rule_id = %rule.id, ?kind, "DetectionRuleEvaluator: the project has no severities of this kind; none is opened");
                continue;
            };
            let created = open_deduped_records_with_links(
                &context.deps.service,
                &context.deps.pool,
                Some(context.clickhouse),
                kind,
                rule.project_id,
                severity_id,
                &matches,
                Some(EventConnectionWindow {
                    start: covered_from,
                    end: covered_until,
                }),
                &label,
            )
            .await;
            match kind {
                SecurityRecordKind::Alert => judgement.alerts_created = created,
                SecurityRecordKind::Incident => judgement.incidents_created = created,
            }
        }
    }

    let mut finding_uids: BTreeMap<String, String> = BTreeMap::new();
    if writes_findings {
        let (uids, written) = write_findings(
            context,
            rule,
            definition,
            &rule_name,
            severity,
            &recorded,
            read.firing.as_ref(),
        )
        .await?;
        finding_uids = uids;
        judgement.findings_written = written;
    }

    if setup_test || rule.should_create_case != Some(false) {
        let matched_events =
            read_matched_events_of(context, rule, definition, read, filter.as_ref(), &opened).await;
        let description = if rule.description.is_empty() {
            definition.header.description.clone()
        } else {
            rule.description.clone()
        };
        let mut signals: Vec<SecurityDetectionSignal> = opened
            .iter()
            .map(|group| {
                let fingerprints = fingerprints_of(context, rule, &group.group_value);
                let (firing_key, former_firing_keys) = if setup_test {
                    (None, Vec::new())
                } else {
                    firing_keys_of(context, rule, read.firing.as_ref(), &group.group_value)
                };
                SecurityDetectionSignal {
                    project_id: rule.project_id,
                    source: SOURCE_DETECTION_RULE.to_string(),
                    fingerprint: fingerprints.fingerprint,
                    former_fingerprints: fingerprints.former_fingerprints,
                    title: if group.group_value.is_empty() {
                        rule_name.clone()
                    } else {
                        format!("{} — {}", rule.name, group.group_value)
                    },
                    description: Some(match_markdown(
                        &rule_name,
                        &description,
                        group,
                        rule.distinct_field()
                            .map(|f| (f, rule.effective_threshold())),
                        covered_from,
                        covered_until,
                    )),
                    severity: severity.to_string(),
                    event_count: u64::try_from(group.match_count).unwrap_or(0),
                    group_value: (!group.group_value.is_empty()).then(|| group.group_value.clone()),
                    entities: group_entities(rule, group),
                    mitre_tactics: definition.header.mitre_tactics.clone(),
                    mitre_techniques: definition.header.mitre_techniques.clone(),
                    rule_name: Some(rule_name.clone()),
                    detection_rule_id: Some(rule.id),
                    sample_message: (!group.sample_message.is_empty())
                        .then(|| group.sample_message.clone()),
                    event_uid: finding_uids.get(&group.group_value).cloned(),
                    matched_events: matched_events.get(&group.group_value).cloned(),
                    seen_at: covered_until,
                    firing_key,
                    former_firing_keys,
                    is_setup_test: setup_test,
                    ..SecurityDetectionSignal::default()
                }
            })
            .collect();
        if let Some(notice) = &overflow_notice {
            if !setup_test {
                signals.push(overflow_signal(&OverflowSignalInput {
                    rule,
                    definition,
                    rule_name: &rule_name,
                    overflow: &overflow,
                    summary: notice,
                    start: covered_from,
                    end: covered_until,
                    firing: read.firing.as_ref(),
                }));
            }
        }
        let ingested = record_detections_with_ai(context.deps, context.project_llm, signals).await;
        judgement.cases_opened = ingested.cases_opened;
    }

    if !setup_test {
        record_risk(
            context,
            &RiskRecordInput {
                rule,
                rule_name: &rule_name,
                severity,
                definition,
                opened: &opened,
                read,
                seen_at: covered_until,
            },
        )
        .await;
    }
    Ok(judgement)
}

struct OverflowSignalInput<'a> {
    rule: &'a DetectionRule,
    definition: &'a RuleDefinition,
    rule_name: &'a str,
    overflow: &'a [MatchGroup],
    summary: &'a str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    firing: Option<&'a Firing>,
}

fn overflow_signal(input: &OverflowSignalInput<'_>) -> SecurityDetectionSignal {
    let &OverflowSignalInput {
        rule,
        definition,
        rule_name,
        overflow,
        summary,
        start,
        end,
        firing,
    } = input;
    let event_count: i64 = overflow.iter().map(|g| g.match_count).sum();
    let window_start = formatted_date(start);
    let window_end = formatted_date(end);
    let mut parts = vec![
        FeedMarkdown::builder()
            .lit("**")
            .text(rule_name)
            .lit("** matched more than one run opens cases for, between ")
            .text(&window_start)
            .lit(" and ")
            .text(&window_end)
            .lit(".")
            .build()
            .into_string(),
        FeedMarkdown::builder().text(summary).build().into_string(),
    ];
    let examples: Vec<String> = overflow
        .iter()
        .map(|g| g.group_value.clone())
        .filter(|v| !v.is_empty())
        .take(20)
        .map(|v| FeedMarkdown::code(&v).into_string())
        .collect();
    if !examples.is_empty() {
        parts.push(format!("Among the rest: {}", examples.join(", ")));
    }
    SecurityDetectionSignal {
        project_id: rule.project_id,
        source: SOURCE_DETECTION_RULE.to_string(),
        fingerprint: format!("detection-rule:{}:overflow", rule.id),
        title: format!("{rule_name} — more matches than one run opens cases for"),
        description: Some(parts.join("\n\n")),
        severity: sigma_level_severity(definition.header.level.as_str()).to_string(),
        event_count: u64::try_from(event_count).unwrap_or(0),
        mitre_tactics: definition.header.mitre_tactics.clone(),
        mitre_techniques: definition.header.mitre_techniques.clone(),
        rule_name: Some(rule_name.to_string()),
        detection_rule_id: Some(rule.id),
        seen_at: end,
        firing_key: firing.map(|firing| format!("{}overflow", firing_key_prefix(firing))),
        ..SecurityDetectionSignal::default()
    }
}

/// The events behind each group the run opens, as the run read them, every group in one read
/// (`readMatchedEvents`). A read that fails keeps nothing.
pub(super) async fn read_matched_events_of(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    definition: &RuleDefinition,
    read: &RuleRead,
    filter: Option<&Statement>,
    opened: &[MatchGroup],
) -> BTreeMap<String, MatchedEvents> {
    if opened.is_empty() {
        return BTreeMap::new();
    }
    let restricted = and_restrictions(Some(&definition.condition), read.restrict_to.as_ref());
    let mut condition = and_restrictions(restricted.as_ref(), filter)
        .unwrap_or_else(|| definition.condition.clone());
    if let Some(arrival) = &read.count_arrival {
        condition =
            and_restrictions(Some(&condition), Some(&arrival.arrived_by())).unwrap_or(condition);
    }
    let values: Vec<String> = opened.iter().map(|g| g.group_value.clone()).collect();
    let project = rule.project_id.to_string();
    let matched_read = MatchedEventsRead {
        database: context.clickhouse.database(),
        project_id: &project,
        // A correlation's events reach back past the window that completed it.
        start: definition
            .correlation()
            .map_or(read.start, |correlation| correlation.reads_from(read.start)),
        end: read.end,
        condition: &condition,
        group_expression: definition.group.as_ref(),
        group_values: &values,
        group_by_observable: false,
        group_ranges: &[],
        group_range_addresses: &[],
        exclude_class_uids: &[],
    };
    let share = matched_events_share(values.len());
    let settings = detection_read_settings();
    let events = context
        .clickhouse
        .query_statement_json_values(
            &matched_events_statement(&matched_read, share.max_events),
            &settings,
        )
        .await;
    let outcomes = context
        .clickhouse
        .query_statement_json_values(&matched_outcomes_statement(&matched_read), &settings)
        .await;
    match (events, outcomes) {
        (Ok(events), Ok(outcomes)) => read_matched_events_rows(&events, &outcomes, share),
        (Err(error), _) | (_, Err(error)) => {
            tracing::warn!(rule_id = %rule.id, error = %error, "DetectionRuleEvaluator: the rule's matched events could not be read; its detections keep none");
            BTreeMap::new()
        }
    }
}

/// A Detection Finding for each group, written back into the events; a firing that may have been
/// recorded already looks for its findings first and writes only those it does not find
/// (`writeDetectionFindings`).
pub(super) async fn write_findings(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    definition: &RuleDefinition,
    rule_name: &str,
    severity: &str,
    groups: &[MatchGroup],
    firing: Option<&Firing>,
) -> Result<(BTreeMap<String, String>, u64), String> {
    let mut uids: BTreeMap<String, String> = BTreeMap::new();
    let mut former_uids: BTreeMap<String, String> = BTreeMap::new();
    for group in groups {
        let fingerprints = fingerprints_of(context, rule, &group.group_value);
        let (firing_key, former_keys) = firing_keys_of(context, rule, firing, &group.group_value);
        // A firing with no other to tell it from is told by when it is.
        let firing_key = firing_key.unwrap_or_else(|| {
            let now = Utc::now();
            now.timestamp_nanos_opt()
                .unwrap_or_else(|| now.timestamp_millis())
                .to_string()
        });
        uids.insert(
            group.group_value.clone(),
            format!(
                "detection:{}:{}:{firing_key}",
                rule.id, fingerprints.fingerprint
            ),
        );
        if let (Some(former_fingerprint), Some(former_key)) = (
            fingerprints.former_fingerprints.first(),
            former_keys.first(),
        ) {
            former_uids.insert(
                group.group_value.clone(),
                format!("detection:{}:{former_fingerprint}:{former_key}", rule.id),
            );
        }
    }
    let repeated = firing.filter(|firing| firing.may_repeat);
    let written: BTreeSet<String> = if let Some(firing) = repeated {
        let all: Vec<String> = uids.values().chain(former_uids.values()).cloned().collect();
        read_written_findings(context, rule.project_id, &all, firing.stretch_start).await?
    } else {
        BTreeSet::new()
    };
    for (group_value, former) in &former_uids {
        let current_written = uids
            .get(group_value)
            .is_some_and(|uid| written.contains(uid));
        if written.contains(former) && !current_written {
            uids.insert(group_value.clone(), former.clone());
        }
    }
    let to_write: Vec<&MatchGroup> = groups
        .iter()
        .filter(|g| {
            !uids
                .get(&g.group_value)
                .is_some_and(|uid| written.contains(uid))
        })
        .collect();
    if to_write.is_empty() {
        return Ok((uids, 0));
    }
    let service =
        telemetry_service_from_name(&context.deps.pool, rule.project_id, DETECTIONS_SERVICE_NAME)
            .await?;
    let now = Utc::now();
    let rows: Vec<Value> = to_write
        .iter()
        .map(|group| {
            let distinct_suffix = match (&group.summary, rule.distinct_field()) {
                (Some(summary), _) => format!("; {summary}"),
                (None, Some(field)) => format!(", {} distinct {field}", group.distinct_count),
                (None, None) => String::new(),
            };
            let message = if group.group_value.is_empty() {
                format!(
                    "Detection: {} ({} events{distinct_suffix})",
                    rule.name, group.match_count
                )
            } else {
                format!(
                    "Detection: {} — {} ({} events{distinct_suffix})",
                    rule.name, group.group_value, group.match_count
                )
            };
            let mut observables = group.group_observables();
            for observable in &group.sample_observables {
                if !observables.contains(observable) {
                    observables.push(observable.clone());
                }
            }
            let mut attributes = Map::new();
            attributes.insert(
                "oneuptime.detection.rule_id".into(),
                json!(rule.id.to_string()),
            );
            attributes.insert("oneuptime.detection.rule_name".into(), json!(rule_name));
            attributes.insert(
                "oneuptime.detection.match_count".into(),
                json!(group.match_count.to_string()),
            );
            match definition.definition.correlation_type() {
                Some(correlation_type) => {
                    attributes.insert(
                        "oneuptime.detection.correlation_type".into(),
                        json!(correlation_type.as_str()),
                    );
                    if let Some(summary) = &group.summary {
                        attributes.insert("oneuptime.detection.summary".into(), json!(summary));
                    }
                }
                None if rule.distinct_field().is_some() => {
                    attributes.insert(
                        "oneuptime.detection.distinct_count".into(),
                        json!(group.distinct_count.to_string()),
                    );
                }
                None => {}
            }
            if !group.group_value.is_empty() {
                attributes.insert(
                    "oneuptime.detection.group_value".into(),
                    json!(group.group_value),
                );
            }
            if !definition.header.id.is_empty() {
                attributes.insert(
                    "oneuptime.detection.sigma_id".into(),
                    json!(definition.header.id),
                );
            }
            let attribute_keys: Vec<String> = attributes.keys().cloned().collect();
            let mut row = Map::new();
            let empty_text = [
                "principalUser",
                "principalHost",
                "principalIp",
                "principalProcess",
                "processName",
                "processPath",
                "processCommandLine",
                "parentProcessName",
                "parentProcessPath",
                "parentProcessCommandLine",
                "targetUser",
                "targetHost",
                "targetIp",
                "targetResource",
                "traceId",
                "spanId",
                "sessionId",
                "requestOutcome",
            ];
            for column in empty_text {
                row.insert(column.into(), json!(""));
            }
            row.insert("_id".into(), json!(time_ordered_id()));
            row.insert(
                "createdAt".into(),
                json!(ou_db_ch::format_clickhouse_datetime(now)),
            );
            row.insert("projectId".into(), json!(rule.project_id.to_string()));
            row.insert(
                "primaryEntityId".into(),
                json!(service.service_id.to_string()),
            );
            row.insert("primaryEntityType".into(), json!(service.entity_type));
            row.insert("time".into(), json!(format_clickhouse_datetime64(now)));
            row.insert(
                "eventUid".into(),
                json!(uids.get(&group.group_value).cloned().unwrap_or_default()),
            );
            row.insert("categoryUid".into(), json!(FINDINGS_CATEGORY_UID));
            row.insert("categoryName".into(), json!(FINDINGS_CATEGORY_NAME));
            row.insert("classUid".into(), json!(DETECTION_FINDING_CLASS_UID));
            row.insert("className".into(), json!(DETECTION_FINDING_CLASS_NAME));
            row.insert("activityName".into(), json!("Create"));
            row.insert(
                "severityId".into(),
                json!(ocsf_severity_id(severity).unwrap_or(3)),
            );
            row.insert("severityName".into(), json!(severity));
            row.insert("statusName".into(), json!("New"));
            row.insert("message".into(), json!(message));
            row.insert("vendorName".into(), json!("OneUptime"));
            row.insert("productName".into(), json!("OneUptime Detections"));
            row.insert("ruleId".into(), json!(rule.id.to_string()));
            row.insert("ruleName".into(), json!(rule_name));
            row.insert(
                "mitreTactics".into(),
                json!(definition.header.mitre_tactics),
            );
            row.insert(
                "mitreTechniques".into(),
                json!(definition.header.mitre_techniques),
            );
            row.insert("targetPort".into(), json!(0));
            row.insert("observables".into(), json!(observables));
            row.insert("attributes".into(), Value::Object(attributes));
            row.insert("attributeKeys".into(), json!(attribute_keys));
            row.insert(
                "retentionDate".into(),
                json!(retention_date(now, service.retention_days)),
            );
            Value::Object(row)
        })
        .collect();
    insert_security_event_rows(context.clickhouse, &rows).await?;
    Ok((uids, u64::try_from(rows.len()).unwrap_or(u64::MAX)))
}

pub(super) async fn read_written_findings(
    context: &RunContext<'_>,
    project_id: Uuid,
    uids: &[String],
    written_after: DateTime<Utc>,
) -> Result<BTreeSet<String>, String> {
    if uids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut stmt = Statement::from_sql("SELECT eventUid FROM ");
    stmt.push_identifier(context.clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND has(");
    stmt.push_param(ChParamType::ArrayString, ou_db_ch::to_array_text(uids));
    stmt.push_sql(", eventUid) AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(written_after),
    );
    stmt.push_sql(" LIMIT ");
    stmt.push_param(ChParamType::Int64, uids.len().to_string());
    let rows = read_rows(context.clickhouse, &stmt, "The findings already written").await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            row.get("eventUid")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|uid| !uid.is_empty())
        .collect())
}

struct RiskRecordInput<'a> {
    rule: &'a DetectionRule,
    rule_name: &'a str,
    severity: &'a str,
    definition: &'a RuleDefinition,
    opened: &'a [MatchGroup],
    read: &'a RuleRead,
    seen_at: DateTime<Utc>,
}

/// Each group the run opens adds to the risk of what it is about, after its case
/// (`SecurityEntityRiskRecorder.record` of `riskFindingsForRuleMatches`).
async fn record_risk(context: &RunContext<'_>, input: &RiskRecordInput<'_>) {
    let &RiskRecordInput {
        rule,
        rule_name,
        severity,
        definition,
        opened,
        read,
        seen_at,
    } = input;
    let points = rule
        .risk_score
        .unwrap_or_else(|| risk_points_for_severity(severity));
    if points <= 0 {
        return;
    }
    let findings: Vec<RiskFinding> = opened
        .iter()
        .map(|group| {
            let (firing_key, former_firing_keys) =
                firing_keys_of(context, rule, read.firing.as_ref(), &group.group_value);
            RiskFinding {
                project_id: rule.project_id,
                entities: group_entities(rule, group)
                    .iter()
                    .map(|entity| (entity.entity_type.clone(), entity.value.clone()))
                    .collect(),
                observation: RiskObservation {
                    source_key: format!("rule:{}", rule.id),
                    source: SOURCE_DETECTION_RULE.to_string(),
                    source_name: rule_name.to_string(),
                    severity: severity.to_string(),
                    points,
                    seen_at,
                    mitre_tactics: definition.header.mitre_tactics.clone(),
                    mitre_techniques: definition.header.mitre_techniques.clone(),
                    detection_rule_id: Some(rule.id.to_string()),
                    threat_intel_feed_id: None,
                    security_event_connection_id: None,
                    firing_key,
                    former_firing_keys,
                },
            }
        })
        .collect();
    EntityRisk::new(context.deps.clone()).record(findings).await;
}
