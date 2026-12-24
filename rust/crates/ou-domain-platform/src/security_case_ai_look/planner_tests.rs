//! What a look does next, beside Node's own answers, and where it ends what Node waits for without
//! an end.
//!
//! `fixtures/node_look_plans.json` holds what `planSecurityCaseResponse` of Node's server at
//! `9d77202ce4e` was given - a case each, only what is not as [`Asked`] has it by default - and
//! the plan it answered. The tests write their own cases the same way.

use super::*;
use crate::security_case_ai_look::limits::StoredWord;
use crate::security_case_step_checks::response_plan::{
    ResponseAction, ResponseStepCompletion, ResponseText,
};
use crate::security_case_step_checks::types::{evidence_of, plain_sentence, EvidenceBuilder};
use serde::Deserialize;
use serde_json::Map;
use std::collections::BTreeMap;

type Tested = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("fixtures/node_look_plans.json");
const ADDRESS: &str = "203.0.113.7";
const BLOCK: &str = "contain:block-ip:203.0.113.7";

/// What Node answers in another way, each with a test of its own below.
const CORRECTED: [&str; 5] = [
    "asked to raise it to the highest priority",
    "RequestCodeFix Done, then Looks Done",
    "ContainHost Done, then Not Done",
    "Likely Benign, close Off",
    "Likely False Positive, close Off",
];

fn at(time: &str) -> DateTime<Utc> {
    time.parse().unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn now() -> DateTime<Utc> {
    at("2026-11-22T12:00:00Z")
}

/// A case, and what became of it so far.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Asked {
    name: String,
    /// The modes that are not a new project's.
    modes: BTreeMap<String, String>,
    stamps: Value,
    trial: bool,
    gate: Option<String>,
    case: AskedCase,
    steps: Vec<AskedStep>,
    ready: bool,
    verified: bool,
    log: Vec<AskedRow>,
    block_destination: bool,
    users: bool,
    hosts: bool,
    blocks: Vec<AskedBlock>,
    working_since: DateTime<Utc>,
    /// The plan Node answered.
    plan: Value,
}

impl Default for Asked {
    fn default() -> Self {
        Self {
            name: String::new(),
            modes: BTreeMap::new(),
            stamps: json!({"Edge": {"at": "2026-11-20T10:00:00.000Z"}}),
            trial: false,
            gate: None,
            case: AskedCase::default(),
            steps: Vec::new(),
            ready: false,
            verified: false,
            log: Vec::new(),
            block_destination: true,
            users: true,
            hosts: true,
            blocks: Vec::new(),
            working_since: at("2026-11-22T11:50:00Z"),
            plan: json!({}),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AskedCase {
    stage: String,
    verdict: Option<String>,
    steering: bool,
    highest: bool,
    raise_to: Option<Uuid>,
    raising_to_highest: bool,
    last_detected_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

impl Default for AskedCase {
    fn default() -> Self {
        Self {
            stage: "New".to_string(),
            verdict: Some("Likely Malicious".to_string()),
            steering: false,
            highest: false,
            raise_to: None,
            raising_to_highest: false,
            last_detected_at: Some(at("2026-11-22T09:00:00Z")),
            created_at: at("2026-11-22T08:00:00Z"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AskedStep {
    key: String,
    phase: ResponsePhase,
    value: Option<String>,
    route: Option<String>,
    #[serde(default)]
    is_done: bool,
    check: Option<AskedCheck>,
    exception: Option<AskedException>,
}

#[derive(Debug, Clone, Deserialize)]
struct AskedCheck {
    state: CheckState,
    #[serde(default)]
    data: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AskedException {
    rule_id: String,
    r#type: String,
    value: String,
}

fn a_moment_ago() -> DateTime<Utc> {
    at("2026-11-22T11:55:00Z")
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AskedRow {
    kind: String,
    status: String,
    reason: String,
    mode: Option<String>,
    step_key: Option<String>,
    #[serde(default = "a_moment_ago")]
    created_at: DateTime<Utc>,
    done_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Deserialize)]
struct AskedBlock {
    id: Uuid,
    value: String,
}

impl AskedStep {
    fn step(&self) -> ResponseStep {
        let mut values = BTreeMap::new();
        for (key, value) in [("value", &self.value), ("route", &self.route)] {
            if let Some(value) = value {
                values.insert(key.to_string(), value.clone());
            }
        }
        ResponseStep {
            key: self.key.clone(),
            phase: self.phase,
            text: ResponseText {
                values,
                ..ResponseText::plain("A step")
            },
            ai_text: None,
            rule_text: None,
            detail: None,
            is_detail_warning: false,
            quotes: Vec::new(),
            is_outside_oneuptime: false,
            copy_value: None,
            unvouched_forwarding: None,
            action: self.exception.as_ref().map(|exception| ResponseAction {
                kind: ResponseActionKind::AddRuleException,
                title: "Add Exception".to_string(),
                playbook_id: None,
                detection_rule_id: Some(exception.rule_id.clone()),
                entity: Some(SecurityEntity::new(&exception.r#type, &exception.value)),
                link: None,
            }),
            completion: ResponseStepCompletion::ByTask,
            is_done: self.is_done,
            task_id: None,
            done_by_name: None,
            done_at: None,
            check: self.check.as_ref().map(|check| ResponseStepCheck {
                step_key: self.key.clone(),
                state: check.state,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: plain_sentence("A check", Vec::<(&str, &str)>::new()),
                    facts: Vec::new(),
                    links: Vec::new(),
                    docs_path: None,
                    data: check.data.clone(),
                }),
                checked_at: Some(at("2026-11-22T11:59:00Z")),
                state_since: None,
            }),
            is_checked_by_oneuptime: false,
        }
    }
}

impl AskedRow {
    fn row(&self) -> Option<LogRow> {
        Some(LogRow {
            kind: ActionKind::parse(&self.kind)?,
            status: ActionStatus::parse(&self.status)?,
            reason: ActionReason::parse(&self.reason)?,
            mode: self.mode.as_deref().and_then(Mode::parse),
            step_key: self.step_key.clone(),
            created_at: self.created_at,
            done_at: self.done_at,
        })
    }
}

impl Asked {
    /// The case `written`.
    fn case(written: Value) -> serde_json::Result<Self> {
        serde_json::from_value(written)
    }

    /// The plan of a look at it at `now`, as Node says it.
    fn look_at(&self, now: DateTime<Utc>) -> Result<Value, String> {
        let limits = Limits::read(
            true,
            |column| {
                let usual = [
                    ("Case", "OnItsOwn"),
                    ("Edge", "Ask"),
                    ("Accounts", "Ask"),
                    ("Hosts", "Ask"),
                    ("Code", "OnItsOwn"),
                    ("Close", "Ask"),
                ];
                usual.into_iter().find_map(|(area, mode)| {
                    let is_it = super::super::limits::Area::parse(area)?.column() == column;
                    is_it.then(|| {
                        self.modes
                            .get(area)
                            .map_or(mode, String::as_str)
                            .to_string()
                    })
                })
            },
            Some(self.stamps.clone()),
        );
        let steps: Vec<ResponseStep> = self.steps.iter().map(AskedStep::step).collect();
        let plan = ResponsePlan {
            done: 0,
            total: steps.len(),
            checked: 0,
            steps,
            is_ready_to_mark_contained: self.ready,
            is_containment_verified: self.verified,
            regressed_step_keys: Vec::new(),
        };
        let rows: Option<Vec<LogRow>> = self.log.iter().map(AskedRow::row).collect();
        let blocks: Vec<CaseBlock> = self
            .blocks
            .iter()
            .map(|block| CaseBlock {
                id: block.id,
                value: block.value.clone(),
            })
            .collect();
        let gate = self.gate.as_deref().map(|gate| {
            HandOffReason::parse(gate).ok_or_else(|| format!("{gate} hands nothing over"))
        });
        let verdict = self.case.verdict.as_deref().map(|verdict| {
            AiVerdict::parse(verdict).ok_or_else(|| format!("{verdict} is no read of a case"))
        });
        Ok(told(&plan_look(&Facts {
            now,
            limits: &limits,
            has_finished_trial: self.trial,
            gate: gate.transpose()?,
            case: CaseFacts {
                stage: SecurityCaseStage::from_name(&self.case.stage),
                verdict: verdict.transpose()?,
                has_steering_text: self.case.steering,
                is_at_highest_priority: self.case.highest,
                priority_to_raise_to: self.case.raise_to,
                is_raising_to_highest: self.case.raising_to_highest,
                last_detected_at: self.case.last_detected_at,
                created_at: self.case.created_at,
            },
            plan: &plan,
            log: &rows.ok_or_else(|| format!("{}: a row of its log does not read", self.name))?,
            working_since: self.working_since,
            has_block_destination: self.block_destination,
            can_contain_users: self.users,
            can_contain_hosts: self.hosts,
            case_blocks: &blocks,
        })))
    }
}

/// `plan` as Node says it, without what it has none of.
fn told(plan: &LookPlan) -> Value {
    let hand_off = plan.hand_off.as_ref().map(
        |hand_off| json!({"reason": hand_off.reason.as_str(), "stepKeys": hand_off.step_keys}),
    );
    let waits: Vec<String> = plan.waits.iter().map(|wait| format!("{wait:?}")).collect();
    let ends = plan
        .quiet_until
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    let intents: Vec<Value> = plan.intents.iter().map(told_intent).collect();
    said(json!({
        "handOff": hand_off, "waits": waits, "quietUntil": ends, "isFinished": plan.is_finished,
        "intents": intents,
    }))
}

fn told_intent(intent: &Intent) -> Value {
    said(json!({
        "kind": intent.kind.as_str(),
        "stepKey": intent.step_key,
        "target": intent.target,
        "decision": format!("{:?}", intent.decided.decision),
        "reason": intent.decided.reason.as_str(),
        "mode": intent.decided.mode.map(Mode::as_str),
        "check": intent.check.as_ref().map(|check| &check.step_key),
        "verdict": intent.verdict,
        "priorityId": intent.priority_id,
        "blockIds": intent.block_ids,
        "detectionRuleId": intent.detection_rule_id,
        "entity": intent.entity,
    }))
}

/// `value` without what is null, false or empty.
fn said(value: Value) -> Value {
    let Value::Object(fields) = value else {
        return value;
    };
    let is_said = |value: &Value| match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Array(values) => !values.is_empty(),
        _ => true,
    };
    let fields: Map<String, Value> = fields
        .into_iter()
        .filter(|(_, value)| is_said(value))
        .collect();
    Value::Object(fields)
}

/// Node's plan, without what a step is about where that is the tail of the step's key: an id or a
/// hash, which says nothing to anybody.
fn of_node(mut plan: Value) -> Value {
    let intents = plan.get_mut("intents").and_then(Value::as_array_mut);
    for intent in intents
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
    {
        let key = intent.get("stepKey").and_then(Value::as_str).unwrap_or("");
        if key.starts_with("ai:") || key.starts_with("playbook:") {
            intent.remove("target");
        }
    }
    plan
}

/// The reason the case goes to people for, and the steps it names.
fn handed_over(plan: &Value) -> (Option<&str>, Vec<&str>) {
    let hand_off = &plan["handOff"];
    let steps = hand_off["stepKeys"].as_array();
    (
        hand_off["reason"].as_str(),
        steps
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect(),
    )
}

/// The rows of the log a plan writes: what of each, what is decided and why.
fn intents(plan: &Value) -> Vec<(&str, &str, &str)> {
    fn text<'a>(intent: &'a Value, key: &str) -> &'a str {
        intent[key].as_str().unwrap_or("")
    }
    let intents = plan["intents"].as_array();
    intents
        .into_iter()
        .flatten()
        .map(|intent| {
            (
                text(intent, "kind"),
                text(intent, "decision"),
                text(intent, "reason"),
            )
        })
        .collect()
}

#[test]
fn it_plans_what_node_planned() -> Tested {
    let asked: Vec<Asked> = serde_json::from_str(NODE)?;
    assert!(asked.len() > 100, "{}", asked.len());
    let mut others = Vec::new();
    for case in &asked {
        let plan = case.look_at(now())?;
        let node = of_node(case.plan.clone());
        if CORRECTED.contains(&case.name.as_str()) {
            others.push(case.name.as_str());
            assert_ne!(plan, node, "{} is no longer another answer", case.name);
        } else {
            assert_eq!(plan, node, "{}", case.name);
        }
    }
    others.sort_unstable();
    let mut corrected = CORRECTED;
    corrected.sort_unstable();
    assert_eq!(others, corrected);
    Ok(())
}

/// Whatever a case waits for, it does not wait for it a month: what does not come is a person's.
/// Only a step the engine has not finished is waited for here, which the look settles itself.
#[test]
fn no_case_is_waited_on_without_an_end() -> Tested {
    let asked: Vec<Asked> = serde_json::from_str(NODE)?;
    let in_a_month = now() + Duration::days(31);
    for mut case in asked {
        if case.log.iter().any(|row| row.status == "Doing") {
            continue;
        }
        for last_detected_at in [case.case.last_detected_at, Some(in_a_month)] {
            case.case.last_detected_at = last_detected_at;
            let plan = case.look_at(in_a_month)?;
            assert_eq!(plan["waits"], Value::Null, "{}: {plan}", case.name);
            let is_acting = intents(&plan)
                .iter()
                .any(|(_, decision, _)| *decision != "Leave");
            assert!(
                is_acting || plan["isFinished"] == true || handed_over(&plan).0.is_some(),
                "{}: {plan}",
                case.name
            );
        }
    }
    Ok(())
}

/// `case`, looked at `after` it was taken up.
fn look_after(case: &Value, after: Duration) -> Result<Value, Box<dyn std::error::Error>> {
    let case = Asked::case(case.clone())?;
    let looked_at = case.working_since + after;
    Ok(case.look_at(looked_at)?)
}

#[test]
fn a_step_nobody_answers_or_checks_is_a_persons_in_the_end() -> Tested {
    let since = "2026-11-22T11:50:00.000Z";
    let block = json!({"key": BLOCK, "phase": "Contain", "value": ADDRESS});
    let row = |kind: &str, status: &str, key: &str| {
        json!([{
            "kind": kind, "status": status, "reason": "SettingAsks", "mode": "Ask", "stepKey": key,
            "createdAt": since, "doneAt": (status == "Done").then_some(since),
        }])
    };
    let fix = json!({"key": "fix:public-app", "phase": "Fix", "route": "/api/files"});
    let requests = json!({"key": "confirm:requests", "phase": "Confirm"});
    let done = json!({"key": "confirm:take", "phase": "Confirm", "isDone": true});
    let close = json!({"key": "close", "phase": "Close"});
    let cases = [
        // A person does not answer.
        (
            json!({"steps": [block], "log": row("BlockAddress", "Asked", BLOCK)}),
            "Approval",
            Duration::days(7),
            BLOCK,
        ),
        // Nothing says whether a block holds.
        (
            json!({"steps": [block], "log": row("BlockAddress", "Done", BLOCK)}),
            "Check",
            Duration::hours(2),
            BLOCK,
        ),
        // The pull request is not merged.
        (
            json!({"steps": [fix], "log": row("RequestCodeFix", "Done", "fix:public-app")}),
            "Fix",
            Duration::days(7),
            "fix:public-app",
        ),
        // The requests are never checked.
        (
            json!({"steps": [requests]}),
            "Check",
            Duration::hours(2),
            "confirm:requests",
        ),
    ];
    for (case, wait, bound, step) in &cases {
        let before = look_after(case, *bound - Duration::minutes(1))?;
        assert_eq!(before, json!({"waits": [wait]}), "{case}");
        let after = look_after(case, *bound)?;
        assert_eq!(after["waits"], Value::Null, "{after}");
        assert_eq!(
            handed_over(&after),
            (Some("OnlyPeopleCanDo"), vec![*step]),
            "{after}"
        );
    }

    // Every step is done, and the detection does not stop.
    for (days, is_waiting) in [(6, true), (7, false)] {
        let fired = at(since) + Duration::days(days);
        let case = json!({
            "case": {"lastDetectedAt": fired}, "steps": [done, close], "workingSince": since,
        });
        let plan = look_after(&case, Duration::days(days))?;
        if is_waiting {
            assert_eq!(plan["waits"], json!(["QuietWindow"]), "{plan}");
            let ends = plan["quietUntil"].as_str().unwrap_or("");
            assert_eq!(at(ends), fired + Duration::hours(24), "{plan}");
        } else {
            assert_eq!(
                handed_over(&plan),
                (Some("OnlyPeopleCanDo"), vec!["close"]),
                "{plan}"
            );
        }
    }
    Ok(())
}

/// A block is not in force the moment it is made, and a host is contained once it next reports
/// in; an account is suspended at once.
#[test]
fn a_containment_that_does_not_hold_goes_to_people_once_it_had_its_time() -> Tested {
    let cases = [
        ("BlockAddress", BLOCK, false),
        ("ContainHost", "contain:host:web-1", false),
        ("ContainAccount", "contain:user:jane", true),
    ];
    for (kind, key, is_at_once) in cases {
        let case = json!({
            "steps": [{
                "key": key, "phase": "Contain", "value": "x", "check": {"state": "Not Done"},
            }],
            "log": [{
                "kind": kind, "status": "Done", "reason": "OnItsOwn", "mode": "OnItsOwn",
                "stepKey": key, "createdAt": "2026-11-22T11:50:00.000Z",
                "doneAt": "2026-11-22T11:50:00.000Z",
            }],
        });
        let held = (Some("DidNotHold"), vec![key]);
        let soon = look_after(&case, Duration::minutes(10))?;
        if is_at_once {
            assert_eq!(handed_over(&soon), held, "{soon}");
        } else {
            assert_eq!(soon, json!({"waits": ["Check"]}), "{kind}");
        }
        let late = look_after(&case, Duration::hours(2))?;
        assert_eq!(handed_over(&late), held, "{late}");
    }
    Ok(())
}

#[test]
fn a_fix_that_shipped_and_only_looks_done_is_a_persons_to_confirm() -> Tested {
    let case = json!({
        "steps": [{
            "key": "fix:public-app", "phase": "Fix", "route": "/api/files",
            "check": {"state": "Looks Done"},
        }],
        "log": [{
            "kind": "RequestCodeFix", "status": "Done", "reason": "OnItsOwn", "mode": "OnItsOwn",
            "stepKey": "fix:public-app", "doneAt": "2026-11-22T11:56:00.000Z",
        }],
    });
    let plan = look_after(&case, Duration::minutes(10))?;
    assert_eq!(
        intents(&plan),
        [("StepForPeople", "Leave", "FixLooksDone")],
        "{plan}"
    );
    assert_eq!(
        handed_over(&plan),
        (Some("OnlyPeopleCanDo"), vec!["fix:public-app"]),
        "{plan}"
    );
    Ok(())
}

/// The case goes to people for the project's most urgent priority once it has it.
#[test]
fn a_case_whose_highest_priority_is_only_asked_for_is_worked_on() -> Tested {
    let priority = "88888888-8888-4888-8888-888888888888";
    let case = |mode: &str| {
        json!({
            "modes": {"Case": mode},
            "case": {"raiseTo": priority, "raisingToHighest": true},
            "steps": [{"key": BLOCK, "phase": "Contain", "value": ADDRESS}],
        })
    };
    let raised = look_after(&case("OnItsOwn"), Duration::minutes(10))?;
    assert_eq!(
        intents(&raised),
        [("SetPriority", "Do", "OnItsOwn")],
        "{raised}"
    );
    assert_eq!(handed_over(&raised).0, Some("HighestPriority"), "{raised}");
    for (mode, decision, reason) in [
        ("Ask", "Ask", "SettingAsks"),
        ("Off", "Leave", "SettingOff"),
    ] {
        let plan = look_after(&case(mode), Duration::minutes(10))?;
        assert_eq!(
            intents(&plan),
            [
                ("SetPriority", decision, reason),
                ("BlockAddress", "Ask", "SettingAsks")
            ],
            "{plan}"
        );
        assert_eq!(handed_over(&plan).0, None, "{plan}");
    }
    Ok(())
}

/// A case with nothing OneUptime AI may do or wait for goes to people, who are told what is left.
#[test]
fn a_case_it_can_do_nothing_on_goes_to_people() -> Tested {
    let no_threat = json!({
        "modes": {"Close": "Off"},
        "case": {"verdict": "Likely False Positive"},
        "steps": [
            {"key": "confirm:take", "phase": "Confirm"},
            {"key": "close", "phase": "Close"},
        ],
    });
    let plan = look_after(&no_threat, Duration::minutes(10))?;
    assert_eq!(
        intents(&plan),
        [("CloseCase", "Leave", "SettingOff")],
        "{plan}"
    );
    assert_eq!(
        handed_over(&plan),
        (Some("OnlyPeopleCanDo"), vec!["close"]),
        "{plan}"
    );

    // Nothing contains the threat, and so nothing says that it is contained.
    let not_contained = json!({
        "steps": [
            {"key": "confirm:take", "phase": "Confirm", "isDone": true},
            {"key": "contain:mark-contained", "phase": "Contain"},
            {"key": "close", "phase": "Close"},
        ],
    });
    let plan = look_after(&not_contained, Duration::minutes(10))?;
    assert_eq!(intents(&plan), [], "{plan}");
    assert_eq!(
        handed_over(&plan),
        (
            Some("OnlyPeopleCanDo"),
            vec!["contain:mark-contained", "close"]
        ),
        "{plan}"
    );
    Ok(())
}

#[test]
fn what_a_person_took_back_is_not_done_again() -> Tested {
    let case = |status: &str| {
        json!({
            "steps": [{"key": "confirm:take", "phase": "Confirm"}],
            "log": [{
                "kind": "TakeCase", "status": status, "reason": "OnItsOwn", "mode": "OnItsOwn",
                "stepKey": "confirm:take", "createdAt": "2026-11-22T11:50:00.000Z",
                "doneAt": "2026-11-22T11:50:00.000Z",
            }],
        })
    };
    let taken_back = (Some("Declined"), vec!["confirm:take"]);
    let soon = look_after(&case("Done"), Duration::minutes(2))?;
    assert_eq!(soon, json!({"waits": ["Engine"]}));
    let later = look_after(&case("Done"), Duration::minutes(15))?;
    assert_eq!(handed_over(&later), taken_back, "{later}");
    let undone = look_after(&case("Undone"), Duration::minutes(2))?;
    assert_eq!(handed_over(&undone), taken_back, "{undone}");
    Ok(())
}

/// What OneUptime AI set out to do and would not - the address is not the case's, somebody else
/// blocks it - is one row of the log and not one at every look. A changed setting is another
/// answer.
#[test]
fn a_step_it_would_not_do_is_not_tried_again_at_every_look() -> Tested {
    let case = |reason: &str, mode: &str| {
        json!({
            "steps": [{"key": BLOCK, "phase": "Contain", "value": ADDRESS}],
            "log": [{
                "kind": "BlockAddress", "status": "Left", "reason": reason, "mode": mode,
                "stepKey": BLOCK, "createdAt": "2026-11-22T11:50:00.000Z",
            }],
        })
    };
    let to_people = json!({"handOff": {"reason": "OnlyPeopleCanDo", "stepKeys": [BLOCK]}});
    let refused = look_after(&case("NeedsJudgement", "Ask"), Duration::minutes(2))?;
    assert_eq!(refused, to_people);

    let blocked = case("AlreadyBlocked", "OnItsOwn");
    let soon = look_after(&blocked, Duration::minutes(2))?;
    assert_eq!(soon, json!({"waits": ["Check"]}));
    assert_eq!(look_after(&blocked, Duration::hours(2))?, to_people);

    let turned_on = look_after(&case("SettingOff", "Off"), Duration::minutes(2))?;
    assert_eq!(
        intents(&turned_on),
        [("BlockAddress", "Ask", "SettingAsks")],
        "{turned_on}"
    );
    Ok(())
}
