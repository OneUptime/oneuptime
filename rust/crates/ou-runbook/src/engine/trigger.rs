//! What starts a run.

use serde::{Deserialize, Serialize};

/// What started a run, as its row says it (Node's `RunbookTriggerType`). Scripts read it as
/// `ONEUPTIME_TRIGGER` and `args.trigger`, so a value is never renamed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum RunbookTriggerType {
    /// A person, or a tool with an API key.
    Manual,
    /// A runbook rule, when an incident, an alert or a maintenance event was created.
    Rule,
    /// Auto-remediation, by itself or once a person approved it.
    AutoRemediation,
    /// OneUptime AI, for the person it was talking to.
    Ai,
    /// The runbook's schedule.
    Schedule,
    /// A call of the runbook's webhook.
    Webhook,
    /// A step of a security playbook.
    SecurityPlaybook,
    /// A step of a workflow.
    Workflow,
    /// One this version does not know, as it stands in the row.
    Other(String),
}

impl RunbookTriggerType {
    /// The value as rows and scripts have it.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Manual => "Manual",
            Self::Rule => "Rule",
            Self::AutoRemediation => "AutoRemediation",
            Self::Ai => "AI",
            Self::Schedule => "Schedule",
            Self::Webhook => "Webhook",
            Self::SecurityPlaybook => "SecurityPlaybook",
            Self::Workflow => "Workflow",
            Self::Other(value) => value,
        }
    }
}

impl From<String> for RunbookTriggerType {
    fn from(value: String) -> Self {
        match value.as_str() {
            "Manual" => Self::Manual,
            "Rule" => Self::Rule,
            "AutoRemediation" => Self::AutoRemediation,
            "AI" => Self::Ai,
            "Schedule" => Self::Schedule,
            "Webhook" => Self::Webhook,
            "SecurityPlaybook" => Self::SecurityPlaybook,
            "Workflow" => Self::Workflow,
            _ => Self::Other(value),
        }
    }
}

impl From<RunbookTriggerType> for String {
    fn from(trigger: RunbookTriggerType) -> Self {
        trigger.as_str().to_owned()
    }
}
