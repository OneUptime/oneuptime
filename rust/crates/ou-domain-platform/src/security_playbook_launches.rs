//! Starts the playbooks that wait for what happened on a case (Node's
//! `SecurityPlaybook/SecurityPlaybookLauncher.ts`): it opened, a detection joined it, or OneUptime
//! AI's triage read it as Likely Malicious.
//!
//! A job comes here ([`crate::security_case_follow_ups`]), and comes again while the database
//! does not answer. Each playbook starts once all the same: its run's id is made of the playbook
//! and of what it starts for.

use crate::security_case_values::CaseValues;
use crate::security_data_hooks::common::table;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// `SecurityPlaybookTrigger.CaseOpened`.
pub(crate) const TRIGGER_CASE_OPENED: &str = "Case Opened";
/// `SecurityPlaybookTrigger.DetectionAdded`.
pub(crate) const TRIGGER_DETECTION_ADDED: &str = "Detection Added";
/// The trigger of a playbook that runs when OneUptime AI's triage reads a case as Likely Malicious
/// (`SecurityPlaybookTrigger.TriagedAsLikelyMalicious`).
pub(crate) const TRIAGED_AS_LIKELY_MALICIOUS: &str = "Triaged as Likely Malicious";

/// The most of a project's playbooks one launch reads, the newest first (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// Playbook action types whose steps only read and write the case inside OneUptime
/// (`SECURITY_PLAYBOOK_INSIDE_CATEGORIES`: Case, Investigate, FlowControl).
const INSIDE_ONEUPTIME_ACTIONS: [&str; 10] = [
    "Assign Case",
    "Set Case Priority",
    "Set Case Status",
    "Add Case Note",
    "Add Case Labels",
    "Add Case Tasks",
    "Check Threat Intel",
    "Look Up Entity Activity",
    "Preserve Evidence",
    "Stop Run",
];

/// Whether every step in a playbook's stored `steps` JSON array stays inside OneUptime
/// (`doStepsStayInsideOneUptime`). Any unrecognized or malformed step errs on the side of false.
fn do_steps_stay_inside_oneuptime(steps: Option<&Value>) -> bool {
    let Some(Value::Array(items)) = steps else {
        return false;
    };
    items.iter().all(|step| {
        step.as_object()
            .and_then(|obj| obj.get("action"))
            .and_then(Value::as_str)
            .is_some_and(|action| INSIDE_ONEUPTIME_ACTIONS.contains(&action))
    })
}

/// A detection's source and its rule.
pub(crate) type SourceAndRule = (String, Option<Uuid>);

/// What starts playbooks on a case (`SecurityPlaybookLauncher.launchForCase`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PlaybookLaunch<'a> {
    /// The case's project.
    pub(crate) project_id: Uuid,
    /// The case.
    pub(crate) case_id: Uuid,
    /// What happened, as a playbook's trigger names it.
    pub(crate) trigger: &'a str,
    /// What it happened to: the detection that joined, else the case. A playbook starts once for
    /// each.
    pub(crate) about: Uuid,
    /// The detections it is about: the one behind it or, for what is about the whole case, each
    /// of the case's, any of which may meet a playbook's conditions. None for a case opened by
    /// hand.
    pub(crate) detections: &'a [SourceAndRule],
    /// Only the playbooks whose every step stays inside OneUptime: for the setup test's case, so
    /// a test never tells, pages, escalates or contains anything.
    pub(crate) only_playbooks_that_stay_inside: bool,
}

/// What became of a launch.
#[derive(Debug, Default)]
pub(crate) struct Launched {
    /// How many runs it started.
    pub(crate) started: u64,
    /// The playbooks that cannot run on the case as they are, by name, each with why.
    pub(crate) refused: Vec<(String, String)>,
    /// Those that another try may start, by name, each with what kept it.
    pub(crate) failed: Vec<(String, String)>,
}

/// A playbook that waits for what happened.
struct Playbook {
    id: Uuid,
    name: String,
    minimum_priority: Option<Uuid>,
    source: Option<String>,
    rule_ids: Vec<String>,
    steps: Option<Value>,
}

/// Whether a playbook limited to a detection source and to detection rules is for `detection`;
/// none of either is for every one, a case opened by hand included (`doesPlaybookMatch`).
fn is_for_detection(playbook: &Playbook, detection: Option<&SourceAndRule>) -> bool {
    let is_from_source = playbook
        .source
        .as_ref()
        .is_none_or(|wanted| detection.is_some_and(|(source, _)| source == wanted));
    // A playbook that was saved with its rule's ID in capitals is for that rule too.
    let is_by_rule = playbook.rule_ids.is_empty()
        || detection.and_then(|(_, rule)| *rule).is_some_and(|rule| {
            let rule = rule.to_string();
            (playbook.rule_ids.iter()).any(|id| id.eq_ignore_ascii_case(&rule))
        });
    is_from_source && is_by_rule
}

async fn read_playbooks(
    pool: &PgPool,
    launch: &PlaybookLaunch<'_>,
) -> Result<Vec<Playbook>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "minimumSecurityCasePriorityId", "detectionSource",
                  "detectionRuleIds", "steps"
           FROM "SecurityPlaybook"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE AND "trigger" = $2
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(launch.project_id)
    .bind(launch.trigger)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let source: Option<String> = row.try_get("detectionSource")?;
            let rule_ids: Option<Value> = row.try_get("detectionRuleIds")?;
            let rule_ids = rule_ids.as_ref().and_then(Value::as_array);
            Ok(Playbook {
                id: row.try_get("_id")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                minimum_priority: row.try_get("minimumSecurityCasePriorityId")?,
                source: source.filter(|source| !source.is_empty()),
                rule_ids: (rule_ids.into_iter().flatten())
                    .filter_map(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .collect(),
                steps: row.try_get("steps")?,
            })
        })
        .collect()
}

/// The case's priority, while something may start on it: one that was closed since it opened, or
/// since the detection joined it, needs no answer any more, and one that was deleted has none.
async fn read_priority(
    pool: &PgPool,
    launch: &PlaybookLaunch<'_>,
) -> Result<Option<Option<Uuid>>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "securityCasePriorityId" FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
             AND ("closedAt" IS NULL OR $3)"#,
    )
    .bind(launch.case_id)
    .bind(launch.project_id)
    .bind(launch.trigger == TRIAGED_AS_LIKELY_MALICIOUS)
    .fetch_optional(pool)
    .await
}

/// Starts the project's enabled playbooks of the trigger that the case and one of its detections
/// meet - their minimum priority, detection source and rules - as runs of the case, through the
/// run's hooks that queue them. The case's triage starts each playbook once per case: one triaged
/// again never runs it a second time.
///
/// # Errors
///
/// When what it reads first could not be read, and nothing started.
pub(crate) async fn launch_playbooks(
    service: &PgService,
    pool: &PgPool,
    launch: &PlaybookLaunch<'_>,
) -> Result<Launched, String> {
    let playbooks = read_playbooks(pool, launch)
        .await
        .map_err(|error| format!("The playbooks could not be read: {error}"))?;
    let mut launched = Launched::default();
    if playbooks.is_empty() {
        return Ok(launched);
    }
    let priority = read_priority(pool, launch)
        .await
        .map_err(|error| format!("The case could not be read: {error}"))?;
    let Some(priority) = priority else {
        return Ok(launched);
    };
    let values = CaseValues::read(pool, launch.project_id)
        .await
        .map_err(|error| format!("The case priorities could not be read: {error}"))?;
    for playbook in playbooks {
        let is_for_a_detection = if launch.detections.is_empty() {
            is_for_detection(&playbook, None)
        } else {
            (launch.detections.iter()).any(|detection| is_for_detection(&playbook, Some(detection)))
        };
        let may_do_its_steps = !launch.only_playbooks_that_stay_inside
            || do_steps_stay_inside_oneuptime(playbook.steps.as_ref());
        let is_at_its_priority = values.is_at_least(priority, playbook.minimum_priority);
        if !(is_for_a_detection && may_do_its_steps && is_at_its_priority) {
            continue;
        }
        match start(service, pool, launch, playbook.id).await {
            Ok(is_new) => launched.started += u64::from(is_new),
            Err(error) => {
                tracing::error!(case_id = %launch.case_id, playbook_id = %playbook.id, %error, "SecurityPlaybookLauncher: could not start the playbook");
                let kept_from = if error.is_refusal() {
                    &mut launched.refused
                } else {
                    &mut launched.failed
                };
                kept_from.push((playbook.name, error.to_string()));
            }
        }
    }
    Ok(launched)
}

/// The id of the playbook's run for what happened.
fn run_id_of(launch: &PlaybookLaunch<'_>, playbook_id: Uuid) -> Uuid {
    let named = format!("{}:{}:{playbook_id}", launch.about, launch.trigger);
    let named = Sha256::digest(named.as_bytes());
    let mut id = [0_u8; 16];
    id.copy_from_slice(&named[..16]);
    uuid::Builder::from_random_bytes(id).into_uuid()
}

/// Whether the playbook need not start: its run for what happened is there, another one of it is
/// not at its end on the case, or the case's triage has started it before.
async fn need_not_start(
    pool: &PgPool,
    launch: &PlaybookLaunch<'_>,
    playbook_id: Uuid,
) -> Result<bool, DbError> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "SecurityPlaybookRun" WHERE "_id" = $1)
               OR EXISTS (
                   SELECT 1 FROM "SecurityPlaybookRun"
                   WHERE "projectId" = $2 AND "securityCaseId" = $3 AND "securityPlaybookId" = $4
                     AND "deletedAt" IS NULL
                     AND (($6 AND "trigger" = $5)
                          OR "status" IN ('Queued', 'Running', 'Waiting for Approval',
                                          'Waiting for OneUptime AI'))
               )"#,
    )
    .bind(run_id_of(launch, playbook_id))
    .bind(launch.project_id)
    .bind(launch.case_id)
    .bind(playbook_id)
    .bind(launch.trigger)
    .bind(launch.trigger == TRIAGED_AS_LIKELY_MALICIOUS)
    .fetch_one(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))
}

/// Starts the playbook's run, unless it need not start: whether it started now.
async fn start(
    service: &PgService,
    pool: &PgPool,
    launch: &PlaybookLaunch<'_>,
    playbook_id: Uuid,
) -> Result<bool, DbError> {
    if need_not_start(pool, launch, playbook_id).await? {
        return Ok(false);
    }
    let mut run: PgRow = Map::new();
    run.insert("_id".into(), json!(run_id_of(launch, playbook_id)));
    run.insert("projectId".into(), json!(launch.project_id));
    run.insert("securityCaseId".into(), json!(launch.case_id));
    run.insert("securityPlaybookId".into(), json!(playbook_id));
    run.insert("trigger".into(), json!(launch.trigger));
    let created = service
        .create(
            table("SecurityPlaybookRun")?,
            run,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await;
    match created {
        Ok(_) => Ok(true),
        // The answer to a write that went through may be what was lost, and somebody may have
        // started the playbook right then.
        Err(error) => match need_not_start(pool, launch, playbook_id).await {
            Ok(true) => Ok(false),
            Ok(false) | Err(_) => Err(error),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_playbooks_run_has_one_id_for_what_it_starts_for() {
        let (project_id, case_id, joined) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let playbook = Uuid::new_v4();
        let launch = |trigger, about| PlaybookLaunch {
            project_id,
            case_id,
            trigger,
            about,
            detections: &[],
            only_playbooks_that_stay_inside: false,
        };
        let opened = run_id_of(&launch(TRIGGER_CASE_OPENED, case_id), playbook);
        assert_eq!(
            opened,
            run_id_of(&launch(TRIGGER_CASE_OPENED, case_id), playbook)
        );
        for other in [
            run_id_of(&launch(TRIGGER_CASE_OPENED, case_id), Uuid::new_v4()),
            run_id_of(&launch(TRIGGER_DETECTION_ADDED, joined), playbook),
            run_id_of(&launch(TRIAGED_AS_LIKELY_MALICIOUS, case_id), playbook),
        ] {
            assert_ne!(opened, other);
        }
    }

    #[test]
    fn a_playbook_is_for_the_source_and_the_rules_it_names() {
        let rule = Uuid::new_v4();
        let playbook = |source: Option<&str>, rule_ids: Vec<String>| Playbook {
            id: Uuid::new_v4(),
            name: "Contain".to_string(),
            minimum_priority: None,
            source: source.map(str::to_string),
            rule_ids,
            steps: None,
        };
        let detection = ("Detection Rule".to_string(), Some(rule));
        assert!(is_for_detection(&playbook(None, Vec::new()), None));
        assert!(!is_for_detection(
            &playbook(Some("Detection Rule"), Vec::new()),
            None
        ));
        assert!(!is_for_detection(
            &playbook(Some("Threat Intel"), Vec::new()),
            Some(&detection)
        ));
        let in_capitals = vec![rule.to_string().to_uppercase()];
        assert!(is_for_detection(
            &playbook(Some("Detection Rule"), in_capitals),
            Some(&detection)
        ));
        assert!(!is_for_detection(
            &playbook(None, vec![Uuid::new_v4().to_string()]),
            Some(&detection)
        ));
    }
}
