//! `SecurityAutomaticResponsePolicy`'s hooks, as Node's `SecurityAutomaticResponsePolicyService`
//! runs them, with the rules of `Common/Types/SecurityAutomaticResponse/
//! SecurityAutomaticResponsePolicy.ts` they keep: a person makes their own policy, Off, that
//! acts on something with an action and a first length it can run with; a ready policy is
//! switched on as it is; a policy's kind never changes, and its mode changes one policy at a
//! time, OneUptime stamping when, by whom, the trial's week, and who turned it on.

use super::common::{date_of, date_text, id_of, now, person_of, select, text_of};
use crate::security_automatic_response::rules::run_in_real_time;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// A project's own policy, made from the blank one.
pub const KIND_CUSTOM: &str = "Custom";

/// The ready policies' kinds (`SECURITY_AUTOMATIC_RESPONSE_READY_KINDS`).
pub const READY_KINDS: [&str; 3] = ["Scanners", "PasswordGuessing", "KnownBadAddresses"];

/// A policy that does nothing.
pub const MODE_OFF: &str = "Off";
/// A policy recording what it would do, for a week.
pub const MODE_TRIAL_RUN: &str = "TrialRun";
/// A policy that blocks.
pub const MODE_ON: &str = "On";

/// How long a policy's trial run lasts (`SECURITY_AUTOMATIC_RESPONSE_TRIAL_IN_MS`): a week.
pub const TRIAL_IN_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// The most techniques a policy keeps (`SECURITY_AUTOMATIC_RESPONSE_MAX_TECHNIQUES`).
pub const MAX_TECHNIQUES: usize = 50;

/// The most detection rules a policy keeps (`SECURITY_AUTOMATIC_RESPONSE_MAX_RULES`).
pub const MAX_RULES: usize = 50;

/// A policy that acts on nothing (`SECURITY_AUTOMATIC_RESPONSE_MESSAGES.matchNamesNothing`).
pub const MATCH_NAMES_NOTHING_MESSAGE: &str = "Choose what the policy acts on: at least one ATT&CK technique, one detection rule, or addresses your threat intel lists.";
/// A change of what a ready policy fixes (`readyPolicyFixed`).
pub const READY_POLICY_FIXED_MESSAGE: &str = "A ready policy is switched on as it is. To act on something else, or for another length, create a policy from the blank one.";
/// A first length a policy cannot run with (`notADuration`).
pub const NOT_A_DURATION_MESSAGE: &str =
    "Choose how long the policy's first block lasts: 1 hour, 24 hours or 7 days.";
/// An action a policy cannot run with (`notAnAction`).
pub const NOT_AN_ACTION_MESSAGE: &str = "Choose Block or Challenge.";
/// A policy without a name (`nameRequired`).
pub const NAME_REQUIRED_MESSAGE: &str = "Name the policy.";
/// A change of a policy's kind (`SecurityAutomaticResponsePolicyService.onBeforeUpdate`).
pub const KIND_NEVER_CHANGES_MESSAGE: &str =
    "A policy's kind never changes. Create a policy from the blank one instead.";
/// A mode that is none of a policy's.
pub const CHOOSE_MODE_MESSAGE: &str = "Choose Off, Trial Run or On for the policy.";
/// A change of mode of several policies at once.
pub const ONE_AT_A_TIME_MESSAGE: &str = "Turn automatic response policies on or off one at a time.";

/// The columns a ready policy keeps as they are (`READY_POLICY_FIXED_COLUMNS`).
const READY_POLICY_FIXED_COLUMNS: [&str; 5] = [
    "name",
    "description",
    "blockAction",
    "duration",
    "matchConditions",
];

/// What the update hooks read of the policies a write changes (`POLICY_SELECT`).
const POLICY_SELECT: [&str; 9] = [
    "_id",
    "projectId",
    "kind",
    "mode",
    "matchConditions",
    "trialStartedAt",
    "trialEndsAt",
    "trialFinishedAt",
    "trialSkippedAt",
];

/// Whether `value` is a policy's mode (`isSecurityAutomaticResponseMode`).
pub fn is_mode(value: Option<&Value>) -> bool {
    matches!(
        value.and_then(Value::as_str),
        Some(MODE_OFF | MODE_TRIAL_RUN | MODE_ON)
    )
}

/// Whether `value` is a ready policy's kind (`isReadySecurityAutomaticResponsePolicyKind`).
pub fn is_ready_kind(value: Option<&str>) -> bool {
    value.is_some_and(|kind| READY_KINDS.contains(&kind))
}

/// The texts of a list, trimmed, each once, the first `max` of them
/// (`readStringList`).
fn read_string_list(value: Option<&Value>, max: usize) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let items = value
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for item in items {
        if let Some(text) = item.as_str().map(js::trim) {
            if !text.is_empty() && !kept.iter().any(|known| known == text) {
                kept.push(text.to_string());
            }
        }
        if kept.len() >= max {
            break;
        }
    }
    kept
}

/// An ATT&CK technique id as policies keep it - "T1110" or "T1110.003", in capitals - or
/// `None` (`readMitreTechniqueId`).
pub fn read_mitre_technique_id(value: &str) -> Option<String> {
    let text = js::trim(value).to_uppercase();
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|digits| digits.iter().all(u8::is_ascii_digit))
    };
    let technique = bytes.first() == Some(&b'T') && digits(1..5);
    let shape = match bytes.len() {
        5 => technique,
        9 => technique && bytes.get(5) == Some(&b'.') && digits(6..9),
        _ => false,
    };
    shape.then_some(text)
}

/// What a policy matches, read as stored: anything it cannot read matches nothing more
/// (`readSecurityAutomaticResponseMatch`).
pub fn read_match(value: Option<&Value>) -> Value {
    let empty = Map::new();
    let record = value.and_then(Value::as_object).unwrap_or(&empty);
    // Each technique once, however it was written.
    let mut techniques: Vec<String> = Vec::new();
    let ids = read_string_list(record.get("mitreTechniques"), MAX_TECHNIQUES)
        .into_iter()
        .filter_map(|item| read_mitre_technique_id(&item));
    for id in ids {
        if !techniques.contains(&id) {
            techniques.push(id);
        }
    }
    json!({
        "mitreTechniques": techniques,
        "detectionRuleIds": read_string_list(record.get("detectionRuleIds"), MAX_RULES),
        "requiresThreatIntel": record.get("requiresThreatIntel") == Some(&Value::Bool(true)),
        "requiresEveryRequestTurnedAway":
            record.get("requiresEveryRequestTurnedAway") == Some(&Value::Bool(true)),
    })
}

/// Whether a policy names anything a detection must be: a technique, a rule or threat intel
/// (`doesSecurityAutomaticResponseMatchNameAnything`).
fn does_match_name_anything(read: &Value) -> bool {
    let named = |list: &str| read[list].as_array().is_some_and(|items| !items.is_empty());
    named("mitreTechniques") || named("detectionRuleIds") || read["requiresThreatIntel"] == true
}

/// What is wrong with a project's own policy as it would be written, or `None`: a name, an
/// action and a first length it can run with, conditions that match on something - of the
/// columns the write sets (`writes`; a create sets them all)
/// (`getSecurityAutomaticResponsePolicyProblem`).
pub fn policy_problem(data: &PgRow, writes: &[&str]) -> Option<&'static str> {
    let has = |column: &str| writes.contains(&column);
    let name = data.get("name").and_then(Value::as_str).map(js::trim);
    if has("name") && name.is_none_or(str::is_empty) {
        return Some(NAME_REQUIRED_MESSAGE);
    }
    // An address's action at the edge: never a file's BlockAndQuarantine.
    let action = data.get("blockAction");
    let is_action = matches!(action.and_then(Value::as_str), Some("Block" | "Challenge"));
    if has("blockAction") && action.is_some() && !is_action {
        return Some(NOT_AN_ACTION_MESSAGE);
    }
    let duration = data.get("duration");
    let is_duration = matches!(
        duration.and_then(Value::as_str),
        Some("OneHour" | "OneDay" | "SevenDays")
    );
    if has("duration") && duration.is_some() && !is_duration {
        return Some(NOT_A_DURATION_MESSAGE);
    }
    let names_anything = || does_match_name_anything(&read_match(data.get("matchConditions")));
    if has("matchConditions") && !names_anything() {
        return Some(MATCH_NAMES_NOTHING_MESSAGE);
    }
    None
}

/// A moment a policy keeps, read as a JavaScript date reads it: `None` for none or one that
/// cannot be read (`readTime`).
fn time_of(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.get(column)
        .filter(|at| !js::is_falsy(Some(at)))
        .and_then(date_of)
}

/// Whether a policy's trial ran its whole week: written down as finished, or in its trial run
/// past its end (`hasSecurityAutomaticResponseTrialFinished`).
pub fn has_trial_finished(policy: &PgRow, now: DateTime<Utc>) -> bool {
    if time_of(policy, "trialFinishedAt").is_some() {
        return true;
    }
    text_of(policy, "mode") == Some(MODE_TRIAL_RUN)
        && time_of(policy, "trialEndsAt").is_some_and(|ends_at| ends_at <= now)
}

/// What OneUptime stamps when a policy's mode changes from its own to `to`, at `now`, by
/// `user_id` (none for OneUptime's own change) (`getSecurityAutomaticResponseModeStamps`).
pub fn mode_stamps(
    policy: &PgRow,
    to: &str,
    now: DateTime<Utc>,
    user_id: Option<&str>,
) -> Vec<(&'static str, Value)> {
    let from = text_of(policy, "mode")
        .filter(|mode| !mode.is_empty())
        .unwrap_or(MODE_OFF);
    if from == to {
        return Vec::new();
    }
    let at = json!(date_text(now));
    let by = json!(user_id);
    let mut stamps = vec![
        ("modeChangedAt", at.clone()),
        ("modeChangedByUserId", by.clone()),
    ];
    let finished = has_trial_finished(policy, now);
    // A week of trial run that is over, written down as it leaves it.
    let unwritten = js::is_falsy(policy.get("trialFinishedAt"));
    if let Some(ends_at) = time_of(policy, "trialEndsAt").filter(|_| finished && unwritten) {
        stamps.push(("trialFinishedAt", json!(date_text(ends_at))));
    }
    if to == MODE_TRIAL_RUN {
        let ends_at = now + Duration::milliseconds(TRIAL_IN_MS);
        stamps.extend([
            ("trialStartedAt", at.clone()),
            ("trialEndsAt", json!(date_text(ends_at))),
            ("trialSkippedAt", Value::Null),
            ("trialSkippedByUserId", Value::Null),
        ]);
    }
    if to == MODE_ON {
        stamps.extend([("turnedOnAt", at.clone()), ("turnedOnByUserId", by.clone())]);
        if !finished {
            stamps.extend([("trialSkippedAt", at), ("trialSkippedByUserId", by)]);
        }
    }
    stamps
}

/// `SecurityAutomaticResponsePolicy`'s hooks (`SecurityAutomaticResponsePolicyService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SecurityAutomaticResponsePolicyHooks;

#[async_trait]
impl ModelHooks for SecurityAutomaticResponsePolicyHooks {
    /// OneUptime makes the ready policies; a person makes their own, Off.
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        if !create_by.props.is_root {
            data.insert("kind".to_string(), json!(KIND_CUSTOM));
            data.insert("mode".to_string(), json!(MODE_OFF));
            let writes = ["name", "blockAction", "duration", "matchConditions"];
            if let Some(problem) = policy_problem(data, &writes) {
                return Err(DbError::BadData(problem.to_string()));
            }
            let read = read_match(data.get("matchConditions"));
            data.insert("matchConditions".to_string(), read);
        }
        trim_name(data);
        Ok(OnCreate::new(create_by))
    }

    /// Who made it: written once the create is permitted, as no caller writes it.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if let Some(user_id) = person_of(&on_create.create_by.props).map(String::from) {
            // The id column, and no other name of it to be stored instead.
            let keys = ["createdByUserId", "createdByUser"];
            relation_id::stamp(&mut on_create.create_by.data, &keys, Some(&user_id));
        }
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }
        let data = &update_by.data;
        if data.contains_key("kind") {
            return Err(DbError::BadData(KIND_NEVER_CHANGES_MESSAGE.to_string()));
        }
        let changes_mode = data.contains_key("mode");
        if changes_mode && !is_mode(data.get("mode")) {
            return Err(DbError::BadData(CHOOSE_MODE_MESSAGE.to_string()));
        }
        let writes: Vec<String> = data.keys().cloned().collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select(&POLICY_SELECT))
            .await?;
        if changes_mode && rows.len() > 1 {
            return Err(DbError::BadData(ONE_AT_A_TIME_MESSAGE.to_string()));
        }
        let writes: Vec<&str> = writes.iter().map(String::as_str).collect();
        let fixed = writes
            .iter()
            .any(|column| READY_POLICY_FIXED_COLUMNS.contains(column));
        if fixed && rows.iter().any(|row| is_ready_kind(text_of(row, "kind"))) {
            return Err(DbError::BadData(READY_POLICY_FIXED_MESSAGE.to_string()));
        }
        let data = &mut update_by.data;
        if let Some(problem) = policy_problem(data, &writes) {
            return Err(DbError::BadData(problem.to_string()));
        }
        if data.contains_key("matchConditions") {
            let read = read_match(data.get("matchConditions"));
            data.insert("matchConditions".to_string(), read);
        }
        trim_name(data);
        Ok(OnUpdate::new(update_by))
    }

    /// A change of mode is stamped - when, by whom, the trial's week, who turned it on and
    /// whether that skipped the trial - once the update has passed every check.
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let Some(to) = text_of(&update_by.data, "mode")
            .filter(|_| is_mode(update_by.data.get("mode")))
            .map(String::from)
        else {
            return Ok(());
        };
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select(&POLICY_SELECT))
            .await?;
        if let [row] = rows.as_slice() {
            let user_id = person_of(&update_by.props).map(String::from);
            for (column, value) in mode_stamps(row, &to, now(), user_id.as_deref()) {
                update_by.data.insert(column.to_string(), value);
            }
        }
        Ok(())
    }

    /// A ready policy turned into its trial run or on runs the Rule Library rules it acts on in
    /// real time (`SecurityAutomaticResponseRules.runInRealTime`), adding any the project has not
    /// got yet.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mode = text_of(&on_update.update_by.data, "mode");
        if !matches!(mode, Some(MODE_TRIAL_RUN | MODE_ON)) {
            return Ok(());
        }
        let root = InteractionProps::root();
        let columns = select(&["_id", "projectId", "kind"]);
        for id in updated_ids {
            match ctx
                .service
                .find_one_by_id(ctx.table, *id, Some(&columns), &root)
                .await
            {
                Ok(Some(policy)) => {
                    let project_id =
                        id_of(&policy, "projectId").and_then(|value| Uuid::parse_str(&value).ok());
                    let kind = text_of(&policy, "kind").unwrap_or_default();
                    if let Some(project_id) = project_id {
                        run_in_real_time(ctx.service, project_id, kind, None).await;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(
                        policy_id = %id,
                        %error,
                        "SecurityAutomaticResponsePolicyService: could not ready policy after its change"
                    );
                }
            }
        }
        Ok(())
    }
}

/// A policy's name, trimmed, when it is text.
fn trim_name(data: &mut PgRow) {
    if let Some(name) = data.get("name").and_then(Value::as_str) {
        let name = js::trim(name).to_string();
        data.insert("name".to_string(), Value::String(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_technique_is_kept_in_capitals_with_its_sub_technique() {
        assert_eq!(read_mitre_technique_id(" t1110 ").as_deref(), Some("T1110"));
        assert_eq!(
            read_mitre_technique_id("T1110.003").as_deref(),
            Some("T1110.003")
        );
        for refused in [
            "T111",
            "T11100",
            "T1110.03",
            "T1110-003",
            "X1110",
            "T111a",
            "T1110.00a",
            "",
        ] {
            assert_eq!(read_mitre_technique_id(refused), None, "{refused}");
        }
    }

    #[test]
    fn what_a_policy_matches_is_read_as_node_reads_it() {
        let read = read_match(Some(&json!({
            "mitreTechniques": [" t1595 ", "T1595", "bad", 7, "T1190.001"],
            "detectionRuleIds": [" r1 ", "r1", "", "r2", null],
            "requiresThreatIntel": "yes",
            "requiresEveryRequestTurnedAway": true,
        })));
        assert_eq!(
            read,
            json!({
                "mitreTechniques": ["T1595", "T1190.001"],
                "detectionRuleIds": ["r1", "r2"],
                "requiresThreatIntel": false,
                "requiresEveryRequestTurnedAway": true,
            })
        );
        assert_eq!(
            read_match(Some(&json!(["T1595"]))),
            json!({
                "mitreTechniques": [],
                "detectionRuleIds": [],
                "requiresThreatIntel": false,
                "requiresEveryRequestTurnedAway": false,
            })
        );
        // The first fifty texts are read, and only then their ids.
        let many: Vec<String> = (0..60)
            .map(|index| format!("x{index}"))
            .chain(["T1110".to_string()])
            .collect();
        assert_eq!(
            read_match(Some(&json!({ "mitreTechniques": many })))["mitreTechniques"],
            json!([])
        );
        let rules: Vec<String> = (0..60).map(|index| format!("r{index}")).collect();
        let read = read_match(Some(&json!({ "detectionRuleIds": rules })));
        assert_eq!(
            read["detectionRuleIds"].as_array().map(Vec::len),
            Some(MAX_RULES)
        );
        assert!(does_match_name_anything(&read));
        assert!(does_match_name_anything(&read_match(Some(
            &json!({"requiresThreatIntel": true})
        ))));
        assert!(!does_match_name_anything(&read_match(None)));
    }

    #[test]
    fn what_is_wrong_with_a_policy_is_said_in_nodes_words() {
        let all = ["name", "blockAction", "duration", "matchConditions"];
        let good = json!({
            "name": "Scanners too",
            "blockAction": "Challenge",
            "duration": "SevenDays",
            "matchConditions": {"detectionRuleIds": ["r1"]},
        });
        assert_eq!(policy_problem(&row(good.clone()), &all), None);
        let with = |key: &str, value: Value| {
            let mut data = row(good.clone());
            data.insert(key.to_string(), value);
            policy_problem(&data, &all)
        };
        assert_eq!(with("name", json!("  ")), Some(NAME_REQUIRED_MESSAGE));
        assert_eq!(with("name", json!(5)), Some(NAME_REQUIRED_MESSAGE));
        assert_eq!(
            with("blockAction", json!("BlockAndQuarantine")),
            Some(NOT_AN_ACTION_MESSAGE)
        );
        assert_eq!(
            with("blockAction", Value::Null),
            Some(NOT_AN_ACTION_MESSAGE)
        );
        assert_eq!(
            with("duration", json!("TwoDays")),
            Some(NOT_A_DURATION_MESSAGE)
        );
        assert_eq!(
            with("matchConditions", json!({})),
            Some(MATCH_NAMES_NOTHING_MESSAGE)
        );
        // Only what the write sets.
        assert_eq!(
            policy_problem(&row(json!({"duration": "TwoDays"})), &["name"]),
            Some(NAME_REQUIRED_MESSAGE)
        );
        assert_eq!(
            policy_problem(&row(json!({"duration": "TwoDays"})), &["blockAction"]),
            None
        );
        assert_eq!(policy_problem(&row(json!({})), &all[1..3]), None);
    }

    #[test]
    fn a_change_of_mode_is_stamped_as_node_stamps_it() {
        let now = now();
        let at = json!(date_text(now));
        let week = json!(date_text(now + Duration::milliseconds(TRIAL_IN_MS)));
        let off = row(json!({"mode": "Off"}));
        assert_eq!(mode_stamps(&off, "Off", now, Some("u")), Vec::new());
        assert_eq!(
            mode_stamps(&row(json!({"mode": ""})), "Off", now, None),
            Vec::new()
        );
        assert_eq!(
            mode_stamps(&off, "TrialRun", now, Some("u")),
            vec![
                ("modeChangedAt", at.clone()),
                ("modeChangedByUserId", json!("u")),
                ("trialStartedAt", at.clone()),
                ("trialEndsAt", week),
                ("trialSkippedAt", Value::Null),
                ("trialSkippedByUserId", Value::Null),
            ]
        );
        assert_eq!(
            mode_stamps(&off, "On", now, None),
            vec![
                ("modeChangedAt", at.clone()),
                ("modeChangedByUserId", Value::Null),
                ("turnedOnAt", at.clone()),
                ("turnedOnByUserId", Value::Null),
                ("trialSkippedAt", at.clone()),
                ("trialSkippedByUserId", Value::Null),
            ]
        );
        let ended = "2026-11-19T09:00:00.000Z";
        let over = row(json!({"mode": "TrialRun", "trialEndsAt": ended}));
        assert!(has_trial_finished(&over, now));
        assert_eq!(
            mode_stamps(&over, "On", now, Some("u")),
            vec![
                ("modeChangedAt", at.clone()),
                ("modeChangedByUserId", json!("u")),
                ("trialFinishedAt", json!(ended)),
                ("turnedOnAt", at.clone()),
                ("turnedOnByUserId", json!("u")),
            ]
        );
        let written = row(json!({"mode": "Off", "trialEndsAt": ended, "trialFinishedAt": ended}));
        assert!(has_trial_finished(&written, now));
        assert_eq!(mode_stamps(&written, "On", now, None).len(), 4);
        let running = row(json!({"mode": "TrialRun", "trialEndsAt": "2026-11-21T09:00:00Z"}));
        assert!(!has_trial_finished(&running, now));
        assert!(!has_trial_finished(
            &row(json!({"mode": "Off", "trialEndsAt": ended})),
            now
        ));
        assert!(!has_trial_finished(
            &row(json!({"mode": "TrialRun", "trialEndsAt": "soon"})),
            now
        ));
    }

    #[test]
    fn modes_and_ready_kinds_are_named_as_node_names_them() {
        assert!(is_mode(Some(&json!("TrialRun"))));
        assert!(!is_mode(Some(&json!("Paused"))) && !is_mode(Some(&json!(1))) && !is_mode(None));
        assert!(is_ready_kind(Some("KnownBadAddresses")));
        assert!(!is_ready_kind(Some("Custom")) && !is_ready_kind(None));
    }
}
