//! What each step of a run did (`Types/SecurityPlaybook/SecurityPlaybookStepResult.ts`), as the run
//! stores it and the Dashboard reads it: its status, what it said, who approved it, and, for a
//! step that contains, each user, host, container or address it acted on and what became of it.

use super::step::Step;
use ou_domain_platform::security_signals::entities::{ENTITY_TYPES, SECURITY_ENTITY_LIMIT};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};

/// The most text of a step's result a run stores.
const TEXT_LIMIT: usize = 20_000;

macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($(#[$variant_doc:meta])* $variant:ident = $word:literal,)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $($(#[$variant_doc])* $variant,)*
        }

        impl $name {
            /// What a run stores.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $word,)*
                }
            }

            /// The one a run stored as `word`.
            pub fn parse(word: &str) -> Option<Self> {
                match word {
                    $($word => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

words! {
    /// Where a run is (`SecurityPlaybookRunStatus`).
    RunStatus {
        /// It waits for a worker.
        Queued = "Queued",
        /// A worker runs it.
        Running = "Running",
        /// A step waits for somebody to approve it.
        WaitingForApproval = "Waiting for Approval",
        /// A step waits while OneUptime AI responds first.
        WaitingForOneUptimeAi = "Waiting for OneUptime AI",
        /// It is done.
        Succeeded = "Succeeded",
        /// A step failed, and stopped it.
        Failed = "Failed",
        /// Somebody stopped it.
        Cancelled = "Cancelled",
    }
}

impl RunStatus {
    /// Whether nothing more of the run happens (`isFinishedSecurityPlaybookRunStatus`).
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

words! {
    /// Where a step is (`SecurityPlaybookStepStatus`).
    StepStatus {
        /// Its turn has not come.
        Pending = "Pending",
        /// It runs.
        Running = "Running",
        /// It waits for somebody to approve it.
        WaitingForApproval = "Waiting for Approval",
        /// It waits while OneUptime AI responds first.
        WaitingForOneUptimeAi = "Waiting for OneUptime AI",
        /// It worked.
        Succeeded = "Succeeded",
        /// It did not.
        Failed = "Failed",
        /// It had nothing to do, or its condition did not hold.
        Skipped = "Skipped",
        /// Somebody turned it down.
        Rejected = "Rejected",
    }
}

words! {
    /// Why a step acts on what it does (`SecurityPlaybookTargetReason`).
    TargetReason {
        /// The case's detections are grouped on it.
        GroupedOn = "Grouped On",
        /// A threat intel feed knows it.
        ThreatIntel = "Threat Intel",
        /// Somebody picked it on the case.
        OnTheCase = "On the Case",
        /// Somebody picked it of an attack campaign.
        InTheCampaign = "In the Campaign",
    }
}

words! {
    /// What became of one target (`SecurityPlaybookTargetState`).
    TargetState {
        /// The step would act on it.
        Proposed = "Proposed",
        /// Whoever approved the step left it out.
        LeftOut = "Left Out",
        /// The project protects it.
        Protected = "Protected",
        /// The step contained it.
        Done = "Done",
        /// It was contained before.
        AlreadyDone = "Already Done",
        /// The product does not know it.
        NotFound = "Not Found",
        /// The product refused.
        Failed = "Failed",
        /// Somebody undid what the step did.
        Undone = "Undone",
    }
}

/// What a step acts on (`SecurityPlaybookTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The kind of entity it is.
    pub entity_type: String,
    /// Its name or address.
    pub value: String,
    /// Why the step acts on it.
    pub reason: TargetReason,
    /// What became of it.
    pub state: TargetState,
    /// What became of it, in words.
    pub detail: Option<String>,
    /// The entry of the project's list that protects it.
    pub protected_by: Option<String>,
    /// Who undid what the step did to it.
    pub undone_by_user_id: Option<String>,
    /// When.
    pub undone_at: Option<String>,
    /// The proxy nobody vouched for whose word is all there is for the address: `""` when that
    /// could not be told.
    pub unvouched_proxy: Option<String>,
}

impl Target {
    /// Whether the step would act on it.
    pub fn is_proposed(&self) -> bool {
        self.state == TargetState::Proposed
    }

    fn read(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        let word = |key: &str| record.get(key).and_then(Value::as_str);
        let entity_type = ENTITY_TYPES
            .into_iter()
            .find(|known| word("type") == Some(known))?;
        Some(Self {
            entity_type: entity_type.to_string(),
            value: read_text(record, "value")?,
            reason: TargetReason::parse(word("reason")?)?,
            state: TargetState::parse(word("state")?)?,
            detail: read_text(record, "detail"),
            protected_by: read_text(record, "protectedBy"),
            undone_by_user_id: read_text(record, "undoneByUserId"),
            undone_at: read_text(record, "undoneAt"),
            unvouched_proxy: word("unvouchedProxy")
                .map(|proxy| js::slice(js::trim(proxy), 64).to_string()),
        })
    }

    fn to_json(&self) -> Value {
        let mut target = json!({
            "type": self.entity_type,
            "value": self.value,
            "reason": self.reason.as_str(),
            "state": self.state.as_str(),
        });
        put(
            &mut target,
            [
                ("detail", self.detail.as_deref()),
                ("protectedBy", self.protected_by.as_deref()),
                ("undoneByUserId", self.undone_by_user_id.as_deref()),
                ("undoneAt", self.undone_at.as_deref()),
                ("unvouchedProxy", self.unvouched_proxy.as_deref()),
            ],
        );
        target
    }
}

/// Who approved or turned down a step (`SecurityPlaybookApproval`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    /// Whether they approved it.
    pub is_approved: bool,
    /// Who they are.
    pub decided_by_user_id: String,
    /// When they did.
    pub decided_at: String,
    /// What they said.
    pub comment: Option<String>,
    /// What they approved acting on.
    pub targets: Option<Vec<String>>,
}

impl Approval {
    fn read(value: Option<&Value>) -> Option<Self> {
        let record = value?.as_object()?;
        let is_approved = match record.get("decision").and_then(Value::as_str)? {
            "Approved" => true,
            "Rejected" => false,
            _ => return None,
        };
        let texts = |value: &Value| -> Option<Vec<String>> {
            let items = value.as_array()?.iter().filter_map(Value::as_str);
            Some(
                items
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
                    .take(SECURITY_ENTITY_LIMIT)
                    .collect(),
            )
        };
        Some(Self {
            is_approved,
            decided_by_user_id: read_text(record, "decidedByUserId").unwrap_or_default(),
            decided_at: read_text(record, "decidedAt").unwrap_or_default(),
            comment: read_text(record, "comment"),
            targets: record.get("targets").and_then(texts),
        })
    }

    fn to_json(&self) -> Value {
        let mut approval = json!({
            "decision": if self.is_approved { "Approved" } else { "Rejected" },
            "decidedByUserId": self.decided_by_user_id,
            "decidedAt": self.decided_at,
        });
        put(&mut approval, [("comment", self.comment.as_deref())]);
        if let Some(targets) = &self.targets {
            approval["targets"] = json!(targets);
        }
        approval
    }
}

/// What one step of a run did (`SecurityPlaybookStepResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepResult {
    /// The step.
    pub step_id: String,
    /// What it does.
    pub action: &'static str,
    /// Where it is.
    pub status: StepStatus,
    /// When it started.
    pub started_at: Option<String>,
    /// When it was over.
    pub completed_at: Option<String>,
    /// What it did, in words.
    pub message: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
    /// Who approved or turned it down.
    pub approval: Option<Approval>,
    /// What it acts on, once that is chosen.
    pub targets: Option<Vec<Target>>,
    /// Whether it found what it looked for.
    pub found: Option<bool>,
}

impl StepResult {
    fn pending(step: &Step) -> Self {
        Self {
            step_id: step.id.clone(),
            action: step.action.as_str(),
            status: StepStatus::Pending,
            started_at: None,
            completed_at: None,
            message: None,
            error: None,
            approval: None,
            targets: None,
            found: None,
        }
    }

    /// Whether somebody approved it.
    pub fn is_approved(&self) -> bool {
        self.approval
            .as_ref()
            .is_some_and(|approval| approval.is_approved)
    }

    /// As a run stores it.
    pub fn to_json(&self) -> Value {
        let mut result = json!({
            "stepId": self.step_id,
            "action": self.action,
            "status": self.status.as_str(),
        });
        put(
            &mut result,
            [
                ("startedAt", self.started_at.as_deref()),
                ("completedAt", self.completed_at.as_deref()),
                ("message", self.message.as_deref()),
                ("error", self.error.as_deref()),
            ],
        );
        if let Some(approval) = &self.approval {
            result["approval"] = approval.to_json();
        }
        if let Some(targets) = &self.targets {
            result["targets"] = targets.iter().map(Target::to_json).collect();
        }
        if let Some(found) = self.found {
            result["found"] = json!(found);
        }
        result
    }
}

fn put<'a>(into: &mut Value, texts: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) {
    for (key, text) in texts {
        if let Some(text) = text {
            into[key] = json!(text);
        }
    }
}

/// A stored text, when there is some (`readText`).
fn read_text(record: &Map<String, Value>, key: &str) -> Option<String> {
    record
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// As much of a step's text as a run stores (`clampStepResultText`).
pub fn clamp_text(text: &str) -> String {
    if js::length(text) > TEXT_LIMIT {
        format!("{}…", js::slice(text, TEXT_LIMIT))
    } else {
        text.to_string()
    }
}

/// The results of a run no step of which ran yet (`buildPendingStepResults`).
pub fn pending_results(steps: &[Step]) -> Vec<StepResult> {
    steps.iter().map(StepResult::pending).collect()
}

/// What a run's steps did, one result for each step (`readStepResults`).
pub fn read_results(value: Option<&Value>, steps: &[Step]) -> Vec<StepResult> {
    let stored: Vec<&Map<String, Value>> = value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect();
    steps
        .iter()
        .map(|step| {
            let pending = StepResult::pending(step);
            // The last of two under one id, as a map keeps it.
            let record = stored
                .iter()
                .rev()
                .find(|record| read_text(record, "stepId").as_deref() == Some(step.id.as_str()));
            let Some(record) = record else {
                return pending;
            };
            let status = record.get("status").and_then(Value::as_str);
            StepResult {
                status: status
                    .and_then(StepStatus::parse)
                    .unwrap_or(StepStatus::Pending),
                started_at: read_text(record, "startedAt"),
                completed_at: read_text(record, "completedAt"),
                message: read_text(record, "message"),
                error: read_text(record, "error"),
                approval: Approval::read(record.get("approval")),
                targets: record
                    .get("targets")
                    .and_then(Value::as_array)
                    .map(|targets| {
                        targets
                            .iter()
                            .filter_map(Target::read)
                            .take(SECURITY_ENTITY_LIMIT)
                            .collect()
                    }),
                found: record.get("found").and_then(Value::as_bool),
                ..pending
            }
        })
        .collect()
}

/// The results as a run stores them.
pub fn results_to_json(results: &[StepResult]) -> Value {
    results.iter().map(StepResult::to_json).collect()
}

#[cfg(test)]
mod tests {
    use super::super::step::parse_steps;
    use super::*;

    #[test]
    fn results_are_read_back_as_they_are_stored() -> Result<(), String> {
        let steps = parse_steps(Some(&json!([
            { "id": "a", "action": "Block Address" },
            { "id": "b", "action": "Preserve Evidence" },
        ])))?;
        let stored = json!([
            {
                "stepId": "a", "action": "Block Address", "status": "Waiting for Approval",
                "startedAt": "2026-10-10T00:00:00.000Z",
                "approval": {
                    "decision": "Approved", "decidedByUserId": "u", "decidedAt": "2026-10-10T00:00:01.000Z",
                    "targets": ["203.0.113.9"],
                },
                "targets": [
                    { "type": "IP Address", "value": "203.0.113.9", "reason": "Grouped On", "state": "Done", "detail": "blocked", "unvouchedProxy": "" },
                    { "type": "Nonsense", "value": "x", "reason": "Grouped On", "state": "Done" },
                    { "type": "Host", "value": "", "reason": "Grouped On", "state": "Done" },
                ],
                "found": true,
            },
            { "stepId": "gone", "status": "Succeeded" },
        ]);
        let results = read_results(Some(&stored), &steps);
        assert_eq!(results.len(), 2);
        assert!(results[0].is_approved());
        assert_eq!(results[0].targets.as_ref().map(Vec::len), Some(1));
        assert_eq!(results[1].status, StepStatus::Pending);
        let mut expected = stored[0].clone();
        expected["targets"] = json!([stored[0]["targets"][0]]);
        assert_eq!(results_to_json(&results)[0], expected);
        assert_eq!(
            read_results(Some(&results_to_json(&results)), &steps),
            results
        );
        assert_eq!(
            js::length(&clamp_text(&"x".repeat(TEXT_LIMIT + 5))),
            TEXT_LIMIT + 1
        );
        assert_eq!(RunStatus::parse("Bogus"), None);
        let rejected = json!([
            {
                "stepId": "a", "action": "Block Address", "status": "Rejected",
                "approval": { "decision": "Rejected", "decidedByUserId": "u", "decidedAt": "2026-10-10T00:00:01.000Z" }
            },
            {
                "stepId": "b", "action": "Preserve Evidence", "status": "Pending",
                "approval": { "decision": "Maybe", "decidedByUserId": "u", "decidedAt": "2026-10-10T00:00:01.000Z" }
            }
        ]);
        let parsed = read_results(Some(&rejected), &steps);
        assert!(parsed[0].approval.as_ref().is_some_and(|a| !a.is_approved));
        assert!(parsed[1].approval.is_none());
        Ok(())
    }
}
