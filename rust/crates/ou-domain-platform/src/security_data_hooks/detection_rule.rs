//! `DetectionRule` model hooks (`DetectionRuleService.ts`): a rule that is saved is one the
//! evaluator can judge - its YAML read, with the project's other rules and the watchlists it
//! names, and compiled - and a wrong one is refused in the words the rule's form shows, not on
//! its next run.
//!
//! A rule moved to real time is handed what arrived since its last scheduled run; one moved back
//! to its schedule, or turned off, goes on from now, since its events were judged as they came.
//! Both are written with the rule, so a server that stops right after it leaves no event out.

use super::common::{date_of, id_of, select, text_of};
use crate::detection_reads::check_read_fits;
use crate::sigma_clickhouse::compile;
use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use ou_jobs::PgJobQueue;
use ou_security::sigma::watchlists::definition_references;
use ou_security::sigma::{parse_definition, DetectionRuleDefinition};
use ou_security_rules::reader::RuleReader;
use ou_security_rules::real_time::{
    handover, handover_window, real_time_problem, MAX_REAL_TIME_RULES,
};
use serde_json::{json, Map, Value};
use sqlx::PgConnection;
use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::sync::Arc;
use uuid::Uuid;

/// The longest name a rule has.
const NAME_MAX_LENGTH: usize = 100;
const RESPONSE_STEPS_MAX: usize = 10;
const RESPONSE_STEP_TEXT_MAX_LENGTH: usize = 300;
const RESPONSE_STEP_ID_MAX_LENGTH: usize = 40;

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The id of the one row a query names by its id (`getOneRowIdNamedBy`).
fn one_row_id(query: &Map<String, Value>) -> Option<Uuid> {
    query
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
}

/// How far behind the clock a scheduled run judges.
const EVALUATION_DELAY_IN_SECONDS: i64 = 120;

/// Why a rule was not saved when what goes with its move could not be written.
const NOT_MOVED: &str =
    "The rule was not saved: its move to or from real time could not be written. Please try again.";

/// Whether a rule's row says that it judges events as they come.
fn runs_in_real_time(rule: &PgRow) -> bool {
    is_on(rule.get("isRealTime")) && rule.get("isEnabled").is_none_or(|on| is_on(Some(on)))
}

/// What is written with a rule that begins to run in real time, or ends to.
#[derive(Debug)]
struct RealTimeMove;

#[async_trait]
impl WritesWithRecord for RealTimeMove {
    fn columns(&self) -> &'static [&'static str] {
        &[
            "_id",
            "projectId",
            "isRealTime",
            "isEnabled",
            "lastEvaluatedAt",
            "evaluationIntervalInMinutes",
        ]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let id = |column: &str| id_of(after, column).and_then(|id| Uuid::parse_str(&id).ok());
        let Some((rule, project)) = id("_id").zip(id("projectId")) else {
            return Ok(());
        };
        let now = Utc::now();
        let written = match (runs_in_real_time(before), runs_in_real_time(after)) {
            (false, true) => {
                let last_evaluated_at = after.get("lastEvaluatedAt").and_then(date_of);
                let interval = after.get("evaluationIntervalInMinutes");
                let interval = interval.and_then(Value::as_i64);
                let arrivals = handover_window(now, last_evaluated_at, interval);
                PgJobQueue::enqueue_on(connection, &handover(project, rule, arrivals))
                    .await
                    .map_err(|error| error.to_string())
            }
            (true, false) => {
                sqlx::query(r#"UPDATE "DetectionRule" SET "lastEvaluatedAt" = $2 WHERE "_id" = $1"#)
                    .bind(rule)
                    .bind(now - Duration::seconds(EVALUATION_DELAY_IN_SECONDS))
                    .execute(connection)
                    .await
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }
            _ => Ok(()),
        };
        written.map_err(|error| {
            tracing::error!(%rule, %error, "a rule's move to or from real time could not be written");
            DbError::ServiceUnavailable(NOT_MOVED.to_string())
        })
    }
}

/// A switch as a request writes one.
fn is_on(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(is_on)) => *is_on,
        Some(Value::String(text)) => text == "true",
        _ => false,
    }
}

fn check_fits_real_time(definition: &DetectionRuleDefinition) -> Result<(), DbError> {
    match real_time_problem(definition) {
        None => Ok(()),
        Some(problem) => Err(bad_data(format!(
            "This rule cannot run in real time. {problem}"
        ))),
    }
}

/// Whether the project has room for one more real-time rule beside `except`
/// (`assertRealTimeRoom`).
async fn check_real_time_room(
    ctx: &HookContext<'_>,
    project: Uuid,
    except: Option<Uuid>,
) -> Result<(), DbError> {
    let Some(pool) = ctx.service.primary_pool() else {
        return Ok(());
    };
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DetectionRule"
           WHERE "projectId" = $1 AND "isRealTime" = true AND "deletedAt" IS NULL
             AND "_id" IS DISTINCT FROM $2"#,
    )
    .bind(project)
    .bind(except)
    .fetch_one(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    if count < MAX_REAL_TIME_RULES {
        return Ok(());
    }
    Err(bad_data(format!("A project runs at most {MAX_REAL_TIME_RULES} rules in real time, since every event it receives is checked against each. Turn real time off on another rule first.")))
}

/// Whether a changed YAML may be one that cannot run in real time (`mayEndRealTime`).
fn may_end_real_time(yaml: Option<&Value>) -> bool {
    let Some(yaml) = yaml else {
        return false;
    };
    match parse_definition(yaml.as_str().unwrap_or(""), None) {
        Ok(DetectionRuleDefinition::Correlation {
            unresolved_references,
            ..
        }) if !unresolved_references.is_empty() => true,
        Ok(definition) => real_time_problem(&definition).is_some(),
        Err(_) => true,
    }
}

/// Checks that each rule an update leaves in real time is one that can run so, and has what goes
/// with a move to or from it written with the rule (`checkRealTimeUpdate`).
async fn check_real_time_update(
    ctx: &HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let (real_time, enabled, yaml) = {
        let data = &update_by.data;
        let switch = |column: &str| data.get(column).map(|value| is_on(Some(value)));
        (
            switch("isRealTime"),
            switch("isEnabled"),
            data.get("sigmaRuleYaml").cloned(),
        )
    };
    if real_time.is_some() || enabled.is_some() {
        update_by.writes.push(Arc::new(RealTimeMove));
    } else if !may_end_real_time(yaml.as_ref()) {
        return Ok(());
    }
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(
            ctx.table,
            update_by,
            &select(&["_id", "projectId", "isRealTime", "sigmaRuleYaml"]),
        )
        .await?;
    for row in &rows {
        let id = |column: &str| id_of(row, column).and_then(|id| Uuid::parse_str(&id).ok());
        let (Some(rule), Some(project)) = (id("_id"), id("projectId")) else {
            continue;
        };
        let was_real_time = is_on(row.get("isRealTime"));
        if !real_time.unwrap_or(was_real_time) {
            continue;
        }
        let yaml = yaml.as_ref().or_else(|| row.get("sigmaRuleYaml"));
        let yaml = yaml.and_then(Value::as_str).unwrap_or("");
        let definition = match ctx.service.primary_pool() {
            Some(pool) => RuleReader::new(pool, project).parse(Some(rule), yaml).await,
            None => parse_definition(yaml, None),
        };
        check_fits_real_time(&definition.map_err(bad_data)?)?;
        if !was_real_time {
            check_real_time_room(ctx, project, Some(rule)).await?;
        }
    }
    Ok(())
}

/// Whether the events of each rule of `definition` can be asked for.
fn check_compiles(definition: &DetectionRuleDefinition) -> Result<(), DbError> {
    definition
        .rules()
        .into_iter()
        .try_for_each(|rule| check_read_fits(&compile(rule)?))
        .map_err(bad_data)
}

/// The rule's YAML, read whole for each project it is in (`validateSigmaRule`).
async fn check_yaml(
    ctx: &HookContext<'_>,
    yaml: Option<&Value>,
    projects: &[Uuid],
    rule_id: Option<Uuid>,
) -> Result<DetectionRuleDefinition, DbError> {
    let yaml = yaml
        .and_then(Value::as_str)
        .filter(|yaml| !yaml.trim().is_empty())
        .ok_or_else(|| bad_data("Sigma rule YAML is required."))?;
    let mut definition = parse_definition(yaml, None).map_err(bad_data)?;
    let pool = || {
        ctx.service
            .primary_pool()
            .ok_or_else(|| DbError::Database("The project's rules could not be read.".to_string()))
    };
    let reads_other_rules = matches!(
        &definition,
        DetectionRuleDefinition::Correlation { unresolved_references, .. }
            if !unresolved_references.is_empty()
    );
    if reads_other_rules {
        if projects.is_empty() {
            return Err(bad_data(
                "A correlation that reads your other detection rules needs the project it belongs to.",
            ));
        }
        for project in projects {
            definition = RuleReader::new(pool()?, *project)
                .parse(rule_id, yaml)
                .await
                .map_err(bad_data)?;
        }
    }
    if definition_references(&definition).is_empty() {
        check_compiles(&definition)?;
        return Ok(definition);
    }
    if projects.is_empty() {
        return Err(bad_data(
            "A rule that reads watchlists needs the project it belongs to.",
        ));
    }
    for project in projects {
        let bound = RuleReader::new(pool()?, *project)
            .bind(definition.clone())
            .await
            .map_err(bad_data)?;
        check_compiles(&bound)?;
    }
    Ok(definition)
}

fn check_whole_number(
    data: &PgRow,
    column: &str,
    range: RangeInclusive<i64>,
    message: &str,
) -> Result<(), DbError> {
    let Some(value) = data.get(column) else {
        return Ok(());
    };
    let is_allowed = value.as_f64().is_some_and(|number| {
        number.fract() == 0.0 && range.contains(&(number as i64)) && number.abs() < 1e15
    });
    if is_allowed {
        Ok(())
    } else {
        Err(bad_data(message))
    }
}

fn check_numbers(data: &PgRow) -> Result<(), DbError> {
    check_whole_number(
        data,
        "evaluationIntervalInMinutes",
        1..=1440,
        "Evaluation interval must be a whole number of minutes between 1 and 1440.",
    )?;
    check_whole_number(
        data,
        "matchCountThreshold",
        1..=1_000_000,
        "Match count threshold must be a whole number between 1 and 1000000.",
    )?;
    if data.get("riskScore").is_some_and(Value::is_null) {
        return Ok(());
    }
    check_whole_number(
        data,
        "riskScore",
        0..=100,
        "Risk points must be a whole number between 0 and 100, or empty for the points of the rule's level.",
    )
}

fn is_step_id(id: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    id.len() <= RESPONSE_STEP_ID_MAX_LENGTH
        && id.starts_with(plain)
        && id.chars().all(|c| plain(c) || c == '-')
}

/// The steps a responder is given with the rule's cases, tidied
/// (`checkDetectionRuleResponseSteps`); one left empty is no step.
fn response_steps(value: &Value) -> Result<Value, String> {
    let items = value.as_array().ok_or(
        "Response steps are a list of steps, each with the part of the plan it goes under and what to do.",
    )?;
    let mut steps = Vec::new();
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for item in items {
        let step = item
            .as_object()
            .ok_or("Each response step needs the part of the plan it goes under and what to do.")?;
        let text = |key: &str| step.get(key).and_then(Value::as_str).unwrap_or("");
        let words = text("text")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if words.is_empty() {
            continue;
        }
        if words.encode_utf16().count() > RESPONSE_STEP_TEXT_MAX_LENGTH {
            return Err(format!("A response step can be at most {RESPONSE_STEP_TEXT_MAX_LENGTH} characters. Shorten it, or split it into two steps."));
        }
        let phase = text("phase");
        if !matches!(phase, "Confirm" | "Contain" | "Fix") {
            return Err(
                "Each response step goes under Confirm, Contain or Fix. Choose where it goes."
                    .to_string(),
            );
        }
        let id = text("id");
        if !is_step_id(id) || !ids.insert(id) {
            return Err(format!("Each response step needs an id of its own: lower-case letters, digits and dashes, at most {RESPONSE_STEP_ID_MAX_LENGTH} characters."));
        }
        steps.push(json!({ "id": id, "phase": phase, "text": words }));
    }
    if steps.len() > RESPONSE_STEPS_MAX {
        return Err(format!("A rule can carry at most {RESPONSE_STEPS_MAX} response steps. Keep the ones a responder needs first."));
    }
    Ok(Value::Array(steps))
}

/// What the rule says beside its YAML, tidied as it is saved.
fn tidy(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(steps) = data
        .get_mut("responseSteps")
        .filter(|steps| !steps.is_null())
    {
        *steps = response_steps(steps).map_err(bad_data)?;
    }
    for (column, message) in [
        (
            "groupByField",
            "Group By Field must be the name of a security event field, such as principalHost, or empty to group every match together.",
        ),
        (
            "distinctCountField",
            "Distinct Count Field must be the name of a security event field, such as principalUser, or empty to count matching events.",
        ),
    ] {
        match data.get_mut(column) {
            None | Some(Value::Null) => {}
            Some(Value::String(name)) => *name = name.trim().to_string(),
            Some(_) => return Err(bad_data(message)),
        }
    }
    Ok(())
}

/// A title as a rule's name: one too long is cut at a word (`fitDetectionRuleName`).
fn name_of(title: &str) -> String {
    let name: Vec<char> = title.trim().chars().collect();
    if name.len() <= NAME_MAX_LENGTH {
        return name.into_iter().collect();
    }
    let cut: String = name[..NAME_MAX_LENGTH - 1].iter().collect();
    let kept = match cut.rfind(' ') {
        Some(at) if cut[..at].chars().count() >= (NAME_MAX_LENGTH - 1) / 2 => &cut[..at],
        _ => cut.as_str(),
    };
    let kept = kept.trim_end_matches([' ', '\t', '-', '–', '—', ',', ';', ':']);
    format!("{}…", if kept.is_empty() { &cut } else { kept })
}

/// Model hooks for `DetectionRule` (`DetectionRuleService`).
#[derive(Debug, Clone, Default)]
pub struct DetectionRuleHooks;

#[async_trait]
impl ModelHooks for DetectionRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project = id_of(&create_by.data, "projectId")
            .or_else(|| create_by.props.normalized_tenant_id())
            .and_then(|id| Uuid::parse_str(&id).ok());
        let definition = check_yaml(
            &ctx,
            create_by.data.get("sigmaRuleYaml"),
            project.as_slice(),
            None,
        )
        .await?;
        check_numbers(&create_by.data)?;
        tidy(&mut create_by.data)?;
        if is_on(create_by.data.get("isRealTime")) {
            check_fits_real_time(&definition)?;
            if let Some(project) = project {
                check_real_time_room(&ctx, project, None).await?;
            }
            create_by.writes.push(Arc::new(RealTimeMove));
        }
        if text_of(&create_by.data, "name").is_none_or(str::is_empty) {
            create_by.data.insert(
                "name".to_string(),
                json!(name_of(&definition.header().title)),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("sigmaRuleYaml") {
            let rule_id = one_row_id(&update_by.query);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(
                    ctx.table,
                    &mut update_by,
                    &select(&["_id", "projectId"]),
                )
                .await?;
            let projects: BTreeSet<Uuid> = rows
                .iter()
                .filter_map(|row| id_of(row, "projectId"))
                .filter_map(|id| Uuid::parse_str(&id).ok())
                .collect();
            let projects: Vec<Uuid> = projects.into_iter().collect();
            check_yaml(
                &ctx,
                update_by.data.get("sigmaRuleYaml"),
                &projects,
                rule_id,
            )
            .await?;
        }
        check_numbers(&update_by.data)?;
        tidy(&mut update_by.data)?;
        check_real_time_update(&ctx, &mut update_by).await?;
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_rule_library::{all_library_rules, build_detection_rule_from_library};

    /// A rule that OneUptime offers can be added with one click, so it passes what a rule that
    /// somebody writes has to, in a project without any other rule or watchlist.
    #[test]
    fn every_rule_of_the_library_is_saved_as_it_is() -> Result<(), DbError> {
        let mut names = BTreeSet::new();
        for entry in all_library_rules() {
            let title = &entry.title;
            let wrong = |error: DbError| bad_data(format!("{title}: {error}"));
            let offered = build_detection_rule_from_library(Uuid::nil(), entry);
            let mut saved = offered.clone();
            check_numbers(&saved).map_err(wrong)?;
            tidy(&mut saved).map_err(wrong)?;
            assert_eq!(saved, offered);

            let name = text_of(&saved, "name").unwrap_or_default();
            assert_eq!(name_of(name), name);
            assert!(names.insert(name.to_lowercase()), "{title} is there twice");

            let yaml = text_of(&saved, "sigmaRuleYaml").unwrap_or_default();
            let definition =
                parse_definition(yaml, None).map_err(|error| wrong(bad_data(error)))?;
            check_compiles(&definition).map_err(wrong)?;
            assert!(definition_references(&definition).is_empty(), "{title}");
            if let DetectionRuleDefinition::Correlation {
                unresolved_references,
                ..
            } = &definition
            {
                assert!(unresolved_references.is_empty(), "{title}");
            }
        }
        assert!(!names.is_empty());
        Ok(())
    }

    #[test]
    fn response_steps_are_tidied_and_wrong_ones_refused() {
        let step =
            |id: &str, phase: &str, text: &str| json!({ "id": id, "phase": phase, "text": text });
        assert_eq!(
            response_steps(&json!([
                step("s1", "Confirm", "  Ask the \n user "),
                step("s2", "Fix", "   "),
            ])),
            Ok(json!([step("s1", "Confirm", "Ask the user")]))
        );
        for (steps, words) in [
            (json!("one"), "Response steps are a list of steps"),
            (
                json!(["one"]),
                "Each response step needs the part of the plan",
            ),
            (
                json!([step("s1", "Later", "x")]),
                "Each response step goes under Confirm, Contain or Fix.",
            ),
            (
                json!([step("S 1", "Fix", "x")]),
                "Each response step needs an id of its own",
            ),
            (
                json!([step("a", "Fix", "x"), step("a", "Fix", "y")]),
                "Each response step needs an id of its own",
            ),
            (
                json!([step("a", "Fix", &"x".repeat(301))]),
                "A response step can be at most 300 characters.",
            ),
            (
                Value::Array(
                    (0..11)
                        .map(|n| step(&format!("s{n}"), "Fix", "x"))
                        .collect(),
                ),
                "A rule can carry at most 10 response steps.",
            ),
        ] {
            let refused = response_steps(&steps).err().unwrap_or_default();
            assert!(refused.starts_with(words), "{refused}");
        }
    }

    #[test]
    fn a_rule_without_a_name_has_its_titles_cut_at_a_word() {
        assert_eq!(name_of("  Brute force "), "Brute force");
        let long = format!("{} - and the rest", "word ".repeat(19).trim_end());
        let name = name_of(&long);
        assert!(name.chars().count() <= NAME_MAX_LENGTH, "{name}");
        assert!(name.ends_with("word…"), "{name}");
        assert_eq!(name_of(&"x".repeat(200)).chars().count(), NAME_MAX_LENGTH);
    }

    #[test]
    fn numbers_out_of_their_range_are_refused() {
        let data = |column: &str, value: Value| PgRow::from_iter([(column.to_string(), value)]);
        for (column, value, is_allowed) in [
            ("evaluationIntervalInMinutes", json!(5), true),
            ("evaluationIntervalInMinutes", json!(0), false),
            ("evaluationIntervalInMinutes", json!(1.5), false),
            ("matchCountThreshold", json!("3"), false),
            ("riskScore", Value::Null, true),
            ("riskScore", json!(101), false),
        ] {
            assert_eq!(
                check_numbers(&data(column, value.clone())).is_ok(),
                is_allowed,
                "{column} {value}"
            );
        }
    }
}
