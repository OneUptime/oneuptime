//! What OneUptime AI does next on a case it works (Node's `SecurityCaseResponsePlanner`): one
//! look's plan, worked out from the case's Response Plan, what OneUptime's own checks found of its
//! steps, OneUptime AI's log of the case and what the project lets it do. Nothing is read or
//! written here: the look reads everything first and carries the plan out.
//!
//! Every open step, most urgent first, is done, asked of a person, left to one and why, or waited
//! on. Nothing it cannot be sure of is done: a false positive is ruled out only when OneUptime's
//! own facts of the address leave no doubt, a step that only looks done is a person's, and a block
//! or a containment that does not hold is not tried again.
//!
//! A plan always ends: it goes on, it waits for something and until when, or the case goes to
//! people. What Node waits for without an end is a person's after a while here ([`Wait`]).

use super::limits::{
    decide, quiet_until, ActionKind, ActionReason, ActionStatus, Decided, Decision, HandOffReason,
    Limits, Mode, PRIORITY_STEP_KEY,
};
use crate::security_case_ai_triage::AiVerdict;
use crate::security_case_step_checks::response_plan::{
    get_step_value, is_response_step_of_kind, ResponseActionKind, ResponsePhase, ResponsePlan,
    ResponseStep, ResponseStepCheck, SecurityCaseStage, RESPONSE_STEP_KINDS as KINDS,
};
use crate::security_case_step_checks::types::SecurityCaseStepCheckState as CheckState;
use crate::security_signals::entities::SecurityEntity;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// The case, as the planner reads it (`ResponderCase`).
#[derive(Debug, Clone)]
pub(crate) struct CaseFacts {
    /// Where the case stands.
    pub(crate) stage: SecurityCaseStage,
    /// What the triage made of it.
    pub(crate) verdict: Option<AiVerdict>,
    /// Its data held text written to steer an AI.
    pub(crate) has_steering_text: bool,
    /// It is at the project's most urgent priority.
    pub(crate) is_at_highest_priority: bool,
    /// The priority the triage suggested, when it is more urgent than the case's.
    pub(crate) priority_to_raise_to: Option<Uuid>,
    /// That priority is the project's most urgent one.
    pub(crate) is_raising_to_highest: bool,
    /// When its detection last fired.
    pub(crate) last_detected_at: Option<DateTime<Utc>>,
    /// When it was opened.
    pub(crate) created_at: DateTime<Utc>,
}

/// One row of OneUptime AI's log of the case (`ResponderLogRow`).
#[derive(Debug, Clone)]
pub(crate) struct LogRow {
    /// What it did, asked or left.
    pub(crate) kind: ActionKind,
    /// What became of it.
    pub(crate) status: ActionStatus,
    /// Why.
    pub(crate) reason: ActionReason,
    /// The mode it was decided under; none for what the planner left to a person itself.
    pub(crate) mode: Option<Mode>,
    /// The step it is about.
    pub(crate) step_key: Option<String>,
    /// When it was written.
    pub(crate) created_at: DateTime<Utc>,
    /// When it was done.
    pub(crate) done_at: Option<DateTime<Utc>>,
}

impl LogRow {
    /// Whether OneUptime AI set out to do it and would not after all: what it acts on is
    /// protected, blocked already or not the case's, or there was nothing to do. The answer
    /// stays the same however often it looks.
    fn was_refused(&self) -> bool {
        self.status == ActionStatus::Left
            && self.mode.is_some_and(|mode| mode != Mode::Off)
            && self.reason != ActionReason::SettingOff
    }
}

/// A block the case made that still stands (`ResponderCaseBlock`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CaseBlock {
    /// Its id.
    pub(crate) id: Uuid,
    /// What it blocks.
    pub(crate) value: String,
}

/// Everything a look read (`ResponderInput`).
#[derive(Debug, Clone)]
pub(crate) struct Facts<'a> {
    /// Now.
    pub(crate) now: DateTime<Utc>,
    /// What the project lets OneUptime AI do.
    pub(crate) limits: &'a Limits,
    /// Whether the project's Scanners policy finished its trial, which vouches for blocks at the
    /// edge.
    pub(crate) has_finished_trial: bool,
    /// What stops OneUptime AI working any case of the project now.
    pub(crate) gate: Option<HandOffReason>,
    /// The case.
    pub(crate) case: CaseFacts,
    /// Its Response Plan, built without the triage's report.
    pub(crate) plan: &'a ResponsePlan,
    /// The log since the case was last handed to people, oldest first.
    pub(crate) log: &'a [LogRow],
    /// Since when OneUptime AI has worked the case, this time.
    pub(crate) working_since: DateTime<Utc>,
    /// Something enforces the project's blocklist.
    pub(crate) has_block_destination: bool,
    /// One of the project's playbooks has a step that contains users.
    pub(crate) can_contain_users: bool,
    /// One of them has a step that contains hosts.
    pub(crate) can_contain_hosts: bool,
    /// The case's own blocks, for the close of a case that was no threat to lift.
    pub(crate) case_blocks: &'a [CaseBlock],
}

/// One thing a look does, asks or leaves (`ResponderIntent`).
#[derive(Debug, Clone)]
pub(crate) struct Intent {
    /// What.
    pub(crate) kind: ActionKind,
    /// The step it is about.
    pub(crate) step_key: String,
    /// What it acts on: an address, a user, a host, a route, a value an exception skips.
    pub(crate) target: Option<String>,
    /// Whether it is done, asked or left, and why.
    pub(crate) decided: Decided,
    /// The step's check: what OneUptime AI goes by.
    pub(crate) check: Option<ResponseStepCheck>,
    /// The verdict of a close.
    pub(crate) verdict: Option<&'static str>,
    /// The priority a raise sets.
    pub(crate) priority_id: Option<Uuid>,
    /// The blocks a lift takes away.
    pub(crate) block_ids: Vec<Uuid>,
    /// The rule an exception is offered to.
    pub(crate) detection_rule_id: Option<Uuid>,
    /// What that exception skips.
    pub(crate) entity: Option<SecurityEntity>,
}

impl Intent {
    fn new(kind: ActionKind, step_key: &str, decided: Decided) -> Self {
        Self {
            kind,
            step_key: step_key.to_string(),
            target: None,
            decided,
            check: None,
            verdict: None,
            priority_id: None,
            block_ids: Vec::new(),
            detection_rule_id: None,
            entity: None,
        }
    }
}

/// What a look leaves OneUptime AI waiting for (`ResponderWait`). Each ends by itself: the engine
/// finishes a step or gives it up, and a check, an answer, a fix or a quiet day that does not come
/// makes the step a person's ([`CHECK_HOURS`], [`PEOPLE_DAYS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// A person's answer.
    Approval,
    /// A step of its own that the engine carries out.
    Engine,
    /// OneUptime's check of a step.
    Check,
    /// The quiet window before it closes the case.
    QuietWindow,
    /// The fix it asked for: a person merges it, it ships, and it is checked.
    Fix,
}

/// How long a change of the case that the engine made may take to show on it. One that is not
/// there by then was taken back by a person.
const SETTLE_MINUTES: i64 = 15;
/// How long OneUptime AI waits for a check of a step.
const CHECK_HOURS: i64 = 2;
/// How long it waits for people: for an answer, and for a fix to be merged and to ship. A case it
/// could do nothing on for as long, since its detection does not stop, is a person's too.
const PEOPLE_DAYS: i64 = 7;

/// Why the case goes to people, and the steps it is about (`ResponderHandOff`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HandOff {
    /// Why.
    pub(crate) reason: HandOffReason,
    /// The steps a person has to do, or that did not hold.
    pub(crate) step_keys: Vec<String>,
}

impl HandOff {
    fn of_step(reason: HandOffReason, step_key: &str) -> Self {
        Self {
            reason,
            step_keys: vec![step_key.to_string()],
        }
    }
}

/// What one look does (`ResponderPlan`).
#[derive(Debug, Clone, Default)]
pub(crate) struct LookPlan {
    /// The case goes to people, once the intents before it are carried out.
    pub(crate) hand_off: Option<HandOff>,
    /// What it does, asks and leaves, in this order.
    pub(crate) intents: Vec<Intent>,
    /// What it waits for.
    pub(crate) waits: Vec<Wait>,
    /// When the quiet window ends, while it waits for it.
    pub(crate) quiet_until: Option<DateTime<Utc>>,
    /// The case is closed: nothing is left once the intents are carried out.
    pub(crate) is_finished: bool,
}

/// What a step is, by its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepKind {
    Take,
    Requests,
    FalsePositive,
    BlockIp,
    User,
    Host,
    Incident,
    MarkContained,
    FixPublicApp,
    /// A fix whose check may only say that it looks done.
    FixBruteForce,
    FixAccountChanges,
    /// A fix there is no need of when no request got through.
    FixIfReached,
    Close,
    /// The rule author's own steps, and every other fix.
    Judgement,
    /// Anything OneUptime has no way to do.
    Other,
}

impl StepKind {
    fn of(step: &ResponseStep) -> Self {
        let kinds = [
            (KINDS.take, Self::Take),
            (KINDS.requests, Self::Requests),
            (KINDS.false_positive, Self::FalsePositive),
            (KINDS.block_ip, Self::BlockIp),
            (KINDS.user, Self::User),
            (KINDS.host, Self::Host),
            (KINDS.incident, Self::Incident),
            (KINDS.mark_contained, Self::MarkContained),
            (KINDS.fix_public_app, Self::FixPublicApp),
            (KINDS.fix_brute_force, Self::FixBruteForce),
            (KINDS.fix_account_changes, Self::FixAccountChanges),
            ("fix:general", Self::FixIfReached),
            ("fix:discovery", Self::FixIfReached),
            (KINDS.close, Self::Close),
            ("rule", Self::Judgement),
        ];
        kinds
            .into_iter()
            .find_map(|(key, kind)| is_response_step_of_kind(&step.key, key).then_some(kind))
            .unwrap_or(if step.phase == ResponsePhase::Fix {
                Self::Judgement
            } else {
                Self::Other
            })
    }
}

/// What the planner makes of one open step.
enum Planned {
    /// Something to do, to ask or to leave.
    Act(Box<Intent>),
    /// Nothing until OneUptime has checked it.
    AwaitCheck,
    /// Nothing yet: it follows from other steps.
    Later,
}

/// The step `intent`, whose own reason leaves it to a person.
const fn left(reason: ActionReason) -> Decided {
    Decided {
        decision: Decision::Leave,
        reason,
        mode: None,
    }
}

fn is_in(check: Option<&ResponseStepCheck>, states: &[CheckState]) -> bool {
    check.is_some_and(|check| states.contains(&check.state))
}

/// What stops OneUptime AI working the case at all (`getImmediateHandOff`).
fn immediate_hand_off(facts: &Facts<'_>) -> Option<HandOffReason> {
    let case = &facts.case;
    if facts.gate.is_some() {
        facts.gate
    } else if case.has_steering_text {
        Some(HandOffReason::SteeringText)
    } else if case.is_at_highest_priority {
        Some(HandOffReason::HighestPriority)
    } else if case.verdict.and_then(AiVerdict::closing_verdict).is_none() {
        Some(HandOffReason::NotLikelyMalicious)
    } else {
        None
    }
}

/// What came of OneUptime AI's own steps that hands the case to people: a person turned one down
/// or took it back, or one failed (`getOutcomeHandOff`).
fn outcome_hand_off(log: &[LogRow]) -> Option<HandOff> {
    log.iter()
        .filter(|row| row.kind != ActionKind::HandToPeople)
        .find_map(|row| {
            let reason = match row.status {
                ActionStatus::Declined | ActionStatus::Undone => HandOffReason::Declined,
                ActionStatus::Failed => HandOffReason::StepFailed,
                _ => return None,
            };
            Some(HandOff {
                reason,
                step_keys: row.step_key.iter().cloned().collect(),
            })
        })
}

/// Each step's latest row of the log (`getLatestRowsByStep`).
fn latest_by_step(log: &[LogRow]) -> HashMap<&str, &LogRow> {
    let mut latest: HashMap<&str, &LogRow> = HashMap::new();
    for row in log {
        let Some(key) = row.step_key.as_deref() else {
            continue;
        };
        if latest
            .get(key)
            .is_none_or(|known| known.created_at <= row.created_at)
        {
            latest.insert(key, row);
        }
    }
    latest
}

/// Whether nothing OneUptime knows of the address speaks for it: it is none of the project's own
/// and nobody signed in from it.
fn is_address_clear(check: &ResponseStepCheck) -> bool {
    let data = &check.evidence.data;
    data.get("reason") == Some(&json!("Judgement"))
        && data.get("isOwnAddress") == Some(&json!(false))
        && data.get("signedInUsers").and_then(Value::as_f64) == Some(0.0)
}

/// A look's plan as it is worked out.
struct Planner<'a> {
    facts: &'a Facts<'a>,
    latest: HashMap<&'a str, &'a LogRow>,
    plan: LookPlan,
    /// The steps left for a person, this time or before.
    left: Vec<String>,
}

/// What a look does next on its case (`planSecurityCaseResponse`).
pub(crate) fn plan_look(facts: &Facts<'_>) -> LookPlan {
    let mut planner = Planner {
        facts,
        latest: latest_by_step(facts.log),
        plan: LookPlan::default(),
        left: Vec::new(),
    };
    let is_dismissed = facts.case.verdict.is_some_and(AiVerdict::is_dismissing);
    // A closed case is done with, but for what follows the close of a case that was no threat.
    if facts.case.stage == SecurityCaseStage::Closed {
        if is_dismissed {
            planner.plan_after_dismissal();
        }
        planner.plan.is_finished = true;
        return planner.plan;
    }
    let at_once = immediate_hand_off(facts)
        .map(|reason| HandOff {
            reason,
            step_keys: Vec::new(),
        })
        .or_else(|| outcome_hand_off(facts.log));
    if at_once.is_some() {
        planner.plan.hand_off = at_once;
        return planner.plan;
    }
    if is_dismissed {
        planner.plan_dismissal();
    } else if !planner.raise_priority() {
        return planner.plan;
    } else {
        for step in facts.plan.steps.iter().filter(|step| !step.is_done) {
            planner.plan_step(step);
        }
    }
    planner.finish()
}

impl Planner<'_> {
    /// Nothing to go on with, to ask or to wait for: the case is people's now, and they are told
    /// which steps are left. Node looks again in two minutes when it left no step itself, and so
    /// for ever.
    fn finish(mut self) -> LookPlan {
        let is_acting = self
            .plan
            .intents
            .iter()
            .any(|intent| intent.decided.decision != Decision::Leave);
        if self.plan.hand_off.is_none() && !is_acting && self.plan.waits.is_empty() {
            if self.left.is_empty() {
                let open = self.facts.plan.steps.iter().filter(|step| !step.is_done);
                self.left = open.map(|step| step.key.clone()).collect();
            }
            self.plan.hand_off = Some(HandOff {
                reason: HandOffReason::OnlyPeopleCanDo,
                step_keys: self.left,
            });
        }
        self.plan
    }

    /// Whether OneUptime AI has done nothing on the case for so long that it waits no longer.
    fn is_stalled(&self) -> bool {
        let last = self
            .facts
            .log
            .iter()
            .map(|row| row.done_at.unwrap_or(row.created_at))
            .fold(self.facts.working_since, DateTime::max);
        self.facts.now - last >= Duration::days(PEOPLE_DAYS)
    }

    fn wait(&mut self, wait: Wait) {
        if !self.plan.waits.contains(&wait) {
            self.plan.waits.push(wait);
        }
    }

    fn decide(&self, kind: ActionKind) -> Decided {
        decide(kind, self.facts.limits, self.facts.has_finished_trial)
    }

    /// Adds a step's intent. One left for the reason it was left before stays one row of the log,
    /// and one OneUptime AI set out on and would not do is not set out on again (`addIntent`).
    fn add(&mut self, intent: Intent, previous: Option<&LogRow>) {
        let is_left = intent.decided.decision == Decision::Leave;
        let is_known = previous.is_some_and(|row| {
            row.kind == intent.kind
                && if is_left {
                    row.status == ActionStatus::Left && row.reason == intent.decided.reason
                } else {
                    row.was_refused()
                }
        });
        if is_left || is_known {
            self.left.push(intent.step_key.clone());
        }
        if !is_known {
            self.plan.intents.push(intent);
        }
    }

    /// The priority the triage suggested, raised once when it is more urgent; whether OneUptime AI
    /// goes on with the case: one it raises to the project's most urgent priority is people's.
    fn raise_priority(&mut self) -> bool {
        let case = &self.facts.case;
        let Some(priority_id) = case.priority_to_raise_to else {
            return true;
        };
        if self.latest.contains_key(PRIORITY_STEP_KEY) {
            return true;
        }
        let decided = self.decide(ActionKind::SetPriority);
        self.plan.intents.push(Intent {
            priority_id: Some(priority_id),
            ..Intent::new(ActionKind::SetPriority, PRIORITY_STEP_KEY, decided)
        });
        // One it only asks about, or may not raise, is not at that priority: its work goes on.
        if !case.is_raising_to_highest || decided.decision != Decision::Do {
            return true;
        }
        self.plan.hand_off = Some(HandOff {
            reason: HandOffReason::HighestPriority,
            step_keys: Vec::new(),
        });
        false
    }

    /// One open step of a case that is real.
    fn plan_step(&mut self, step: &ResponseStep) {
        let row = self.latest.get(step.key.as_str()).copied();
        match row.map(|row| (row, row.status)) {
            Some((_, ActionStatus::Doing)) => self.wait(Wait::Engine),
            Some((row, ActionStatus::Asked)) => self.wait_for_people(step, row, Wait::Approval),
            Some((row, ActionStatus::Done)) => self.plan_done_step(step, row),
            Some((row, ActionStatus::Left))
                if row.reason == ActionReason::AlreadyBlocked
                    && self.facts.now - row.created_at < Duration::hours(CHECK_HOURS) =>
            {
                // Somebody else's block holds the address: its check says so shortly.
                self.wait(Wait::Check);
            }
            _ => match self.plan_open_step(step) {
                Planned::Later => {}
                Planned::AwaitCheck => self.await_check(step, row),
                Planned::Act(intent) if intent.kind == ActionKind::CloseCase => {
                    self.close_once_quiet(*intent, row);
                }
                Planned::Act(intent) => self.add(*intent, row),
            },
        }
    }

    /// Waits for `wait` since `row` was written, or done; what has not come within a week is a
    /// person's.
    fn wait_for_people(&mut self, step: &ResponseStep, row: &LogRow, wait: Wait) {
        let since = row.done_at.unwrap_or(row.created_at);
        if self.facts.now - since < Duration::days(PEOPLE_DAYS) {
            self.wait(wait);
        } else {
            self.left.push(step.key.clone());
        }
    }

    /// A step OneUptime has not checked since the case was taken up, or its detection last fired.
    fn await_check(&mut self, step: &ResponseStep, row: Option<&LogRow>) {
        let working_since = self.facts.working_since;
        let news = self.facts.case.last_detected_at;
        let since = news.map_or(working_since, |at| at.max(working_since));
        if self.facts.now - since < Duration::hours(CHECK_HOURS) && !self.is_stalled() {
            self.wait(Wait::Check);
        } else {
            self.add(
                self.leave(
                    step,
                    ActionKind::StepForPeople,
                    ActionReason::NeedsJudgement,
                ),
                row,
            );
        }
    }

    /// A step OneUptime AI did, which its check has not settled yet. Found not to hold, it is not
    /// done again: the case goes to people (`planDoneStep`).
    fn plan_done_step(&mut self, step: &ResponseStep, row: &LogRow) {
        let check = step.check.as_ref();
        let done_at = row.done_at.unwrap_or(row.created_at);
        let since = self.facts.now - done_at;
        match row.kind {
            ActionKind::BlockAddress | ActionKind::ContainAccount | ActionKind::ContainHost => {
                let is_late = since >= Duration::hours(CHECK_HOURS);
                // An account is suspended at once. A block is not in force the moment it is made,
                // and a host is contained once it next reports in: Node gives up on a host that is
                // still being contained.
                let is_checked_since = check
                    .and_then(|check| check.checked_at)
                    .is_some_and(|at| at > done_at);
                let is_at_once = row.kind == ActionKind::ContainAccount;
                let does_not_hold = is_in(check, &[CheckState::Regressed])
                    || is_in(check, &[CheckState::NotDone])
                        && (is_late || is_at_once && is_checked_since);
                if does_not_hold {
                    self.hand_off(HandOffReason::DidNotHold, step);
                } else if is_late {
                    self.left.push(step.key.clone());
                } else {
                    self.wait(Wait::Check);
                }
            }
            // The fix is there, and only looks as if it held: a person says so.
            ActionKind::RequestCodeFix if is_in(check, &[CheckState::LooksDone]) => {
                let intent =
                    self.leave(step, ActionKind::StepForPeople, ActionReason::FixLooksDone);
                self.add(intent, Some(row));
            }
            ActionKind::RequestCodeFix => self.wait_for_people(step, row, Wait::Fix),
            // The case itself says it is done, once the change lands.
            _ if since < Duration::minutes(SETTLE_MINUTES) => self.wait(Wait::Engine),
            // It landed, and a person took it back.
            _ => self.hand_off(HandOffReason::Declined, step),
        }
    }

    /// Hands the case over for one of its steps, unless another one does already.
    fn hand_off(&mut self, reason: HandOffReason, step: &ResponseStep) {
        self.plan
            .hand_off
            .get_or_insert_with(|| HandOff::of_step(reason, &step.key));
    }

    /// The close, once the case's detection has been quiet for a day.
    fn close_once_quiet(&mut self, intent: Intent, row: Option<&LogRow>) {
        let case = &self.facts.case;
        let ends = quiet_until(case.last_detected_at, case.created_at);
        if ends <= self.facts.now {
            self.add(intent, row);
        } else if self.is_stalled() {
            self.left.push(intent.step_key);
        } else {
            self.plan.quiet_until = Some(ends);
            self.wait(Wait::QuietWindow);
        }
    }

    /// `step`, left to a person.
    fn leave(&self, step: &ResponseStep, kind: ActionKind, reason: ActionReason) -> Intent {
        Intent {
            target: Some(get_step_value(step)).filter(|value| !value.is_empty()),
            check: step.check.clone(),
            ..Intent::new(kind, &step.key, left(reason))
        }
    }

    /// `step`, done, asked or left as the project's settings say.
    fn act(&self, step: &ResponseStep, kind: ActionKind) -> Intent {
        Intent {
            target: Some(get_step_value(step)).filter(|value| !value.is_empty()),
            check: step.check.clone(),
            ..Intent::new(kind, &step.key, self.decide(kind))
        }
    }

    /// What OneUptime AI does about an open step of a case that is real (`planMaliciousStep`).
    fn plan_open_step(&self, step: &ResponseStep) -> Planned {
        use ActionReason as Why;
        let check = step.check.as_ref();
        let leave = |kind, reason| Planned::Act(Box::new(self.leave(step, kind, reason)));
        let for_people = |reason| leave(ActionKind::StepForPeople, reason);
        let act = |kind| Planned::Act(Box::new(self.act(step, kind)));
        let act_on_case = |kind| {
            Planned::Act(Box::new(Intent {
                target: None,
                ..self.act(step, kind)
            }))
        };
        let looks_done = is_in(check, &[CheckState::LooksDone]);
        match (StepKind::of(step), check) {
            (StepKind::Take, _) => act_on_case(ActionKind::TakeCase),
            (StepKind::Requests | StepKind::FalsePositive | StepKind::Incident, None) => {
                Planned::AwaitCheck
            }
            // What got through, or could not be read, is a person's to weigh.
            (StepKind::Requests, Some(_)) => for_people(Why::NeedsJudgement),
            (StepKind::FalsePositive, Some(check)) if is_address_clear(check) => {
                act(ActionKind::MarkStepDone)
            }
            (StepKind::FalsePositive, Some(_)) => for_people(Why::NeedsJudgement),
            (StepKind::BlockIp, _) if !self.facts.has_block_destination => {
                leave(ActionKind::BlockAddress, Why::NoBlockDestination)
            }
            (StepKind::BlockIp, _) => act(ActionKind::BlockAddress),
            (StepKind::User, _) if !self.facts.can_contain_users => {
                leave(ActionKind::ContainAccount, Why::NoWayToDoIt)
            }
            (StepKind::User, _) => act(ActionKind::ContainAccount),
            (StepKind::Host, _) if !self.facts.can_contain_hosts => {
                leave(ActionKind::ContainHost, Why::NoWayToDoIt)
            }
            (StepKind::Host, _) => act(ActionKind::ContainHost),
            (StepKind::Incident, Some(_)) => act_on_case(ActionKind::DeclareIncident),
            (StepKind::MarkContained, _) if self.facts.plan.is_containment_verified => {
                act_on_case(ActionKind::MarkContained)
            }
            // Every step that contains the threat is done, and one was only ticked: a person can
            // say the case is contained, OneUptime cannot.
            (StepKind::MarkContained, _) if self.facts.plan.is_ready_to_mark_contained => {
                leave(ActionKind::MarkContained, Why::NeedsJudgement)
            }
            (StepKind::MarkContained, _) => Planned::Later,
            (StepKind::FixPublicApp, _) if looks_done => for_people(Why::FixLooksDone),
            (StepKind::FixPublicApp, _) => Planned::Act(Box::new(Intent {
                target: step.text.values.get("route").cloned(),
                ..self.act(step, ActionKind::RequestCodeFix)
            })),
            (StepKind::FixBruteForce | StepKind::FixAccountChanges, _) if looks_done => {
                for_people(Why::FixLooksDone)
            }
            (StepKind::FixBruteForce, _) => for_people(Why::NeedsJudgement),
            // OneUptime AI undoes nothing on an account: what is still there may be the owner's
            // own.
            (StepKind::FixAccountChanges, _)
                if is_in(check, &[CheckState::NotDone, CheckState::Regressed]) =>
            {
                for_people(Why::NeedsJudgement)
            }
            (StepKind::FixAccountChanges, _) => for_people(Why::FixNotChecked),
            (StepKind::FixIfReached, _) => self.fix_if_reached(step),
            (StepKind::Close, _) => self.close(step),
            (StepKind::Judgement, _) => for_people(Why::NeedsJudgement),
            (StepKind::Other, _) => for_people(Why::NoWayToDoIt),
        }
    }

    /// Nothing to fix in the app, and nothing a scan could reach, when OneUptime saw every request
    /// turned away. Until the requests are checked, that is what it waits for.
    fn fix_if_reached(&self, step: &ResponseStep) -> Planned {
        let requests = self
            .facts
            .plan
            .steps
            .iter()
            .find(|step| is_response_step_of_kind(&step.key, KINDS.requests));
        match requests.map(|step| step.check.as_ref()) {
            Some(None) => Planned::AwaitCheck,
            Some(Some(check)) if check.state == CheckState::Verified => {
                Planned::Act(Box::new(Intent {
                    target: None,
                    check: Some(check.clone()),
                    ..self.act(step, ActionKind::MarkStepDone)
                }))
            }
            _ => Planned::Act(Box::new(self.leave(
                step,
                ActionKind::StepForPeople,
                ActionReason::NeedsJudgement,
            ))),
        }
    }

    /// The close of a case that was real, once every other step is done.
    fn close(&self, step: &ResponseStep) -> Planned {
        let mut others = self
            .facts
            .plan
            .steps
            .iter()
            .filter(|other| other.key != step.key);
        if !others.all(|other| other.is_done) {
            return Planned::Later;
        }
        Planned::Act(Box::new(Intent {
            target: None,
            verdict: self.facts.case.verdict.and_then(AiVerdict::closing_verdict),
            ..self.act(step, ActionKind::CloseCase)
        }))
    }

    /// A case OneUptime AI reads as no threat: it closes it with that verdict, as the setting for
    /// closing says (`planDismissal`).
    fn plan_dismissal(&mut self) {
        let mut steps = self.facts.plan.steps.iter();
        let Some(step) =
            steps.find(|step| !step.is_done && is_response_step_of_kind(&step.key, KINDS.close))
        else {
            return;
        };
        let row = self.latest.get(step.key.as_str()).copied();
        match row.map(|row| (row, row.status)) {
            Some((row, ActionStatus::Asked)) => self.wait_for_people(step, row, Wait::Approval),
            Some((_, ActionStatus::Doing)) => self.wait(Wait::Engine),
            Some((row, ActionStatus::Done)) => self.plan_done_step(step, row),
            _ => {
                let intent = Intent {
                    verdict: self.facts.case.verdict.and_then(AiVerdict::closing_verdict),
                    ..Intent::new(
                        ActionKind::CloseCase,
                        &step.key,
                        self.decide(ActionKind::CloseCase),
                    )
                };
                self.add(intent, row);
            }
        }
    }

    /// Once OneUptime AI closed a case that was no threat: the case's blocks are lifted, and its
    /// rule is offered an exception, each once and as the close went (`planAfterDismissal`).
    fn plan_after_dismissal(&mut self) {
        let log = self.facts.log;
        let close = log
            .iter()
            .find(|row| row.kind == ActionKind::CloseCase && row.status == ActionStatus::Done);
        let Some(close) = close else {
            return;
        };
        let has = |kind: ActionKind| log.iter().any(|row| row.kind == kind);
        let mode = Some(self.facts.limits.mode(super::limits::Area::Close));
        let blocks = self.facts.case_blocks;
        if !has(ActionKind::LiftBlock) && !blocks.is_empty() {
            let values: Vec<&str> = blocks.iter().map(|block| block.value.as_str()).collect();
            let decided = Decided {
                decision: Decision::Do,
                reason: if close.reason == ActionReason::Approved {
                    ActionReason::Approved
                } else {
                    ActionReason::OnItsOwn
                },
                mode,
            };
            self.plan.intents.push(Intent {
                target: Some(values.join(", ")),
                block_ids: blocks.iter().map(|block| block.id).collect(),
                ..Intent::new(
                    ActionKind::LiftBlock,
                    close.step_key.as_deref().unwrap_or(KINDS.close),
                    decided,
                )
            });
        }
        if has(ActionKind::OfferRuleException) {
            return;
        }
        let offer = self.facts.plan.steps.iter().find_map(|step| {
            let action = step.action.as_ref()?;
            let rule_id = action.detection_rule_id.as_deref()?;
            (is_response_step_of_kind(&step.key, KINDS.false_positive)
                && action.kind == ResponseActionKind::AddRuleException)
                .then_some((step, Uuid::parse_str(rule_id).ok()?, action.entity.clone()))
        });
        if let Some((step, rule_id, entity)) = offer {
            let decided = Decided {
                decision: Decision::Ask,
                reason: ActionReason::AlwaysAsks,
                mode,
            };
            self.plan.intents.push(Intent {
                target: entity.as_ref().map(|entity| entity.value.clone()),
                detection_rule_id: Some(rule_id),
                entity,
                ..Intent::new(ActionKind::OfferRuleException, &step.key, decided)
            });
        }
    }
}

#[cfg(test)]
#[path = "planner_tests.rs"]
mod tests;
