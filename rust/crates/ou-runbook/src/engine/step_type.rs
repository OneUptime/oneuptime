//! The type of a runbook's step, as the runbook holds it.

use crate::governance::RunbookStepType;
use crate::js_json::{js_truthy, js_value_string};
use serde_json::Value;
use std::fmt;

/// The type a runbook's step was saved with: one of the seven a person gives a step
/// ([`RunbookStepType::is_authored`]), or whatever else stands there. A run fails a step of any
/// other type, and that step alone: a type this server does not know, and the three only
/// OneUptime AI's own commands have, which a runbook must not reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthoredStepType {
    known: Option<RunbookStepType>,
    saved: Option<Value>,
}

impl AuthoredStepType {
    /// Reads what a stored step says its type is, which may be anything, or nothing.
    pub(super) fn read(saved: Option<&Value>) -> Self {
        Self {
            known: saved
                .and_then(|name| serde_json::from_value::<RunbookStepType>(name.clone()).ok())
                .filter(|step_type| step_type.is_authored()),
            saved: saved.cloned(),
        }
    }

    /// How a run carries the step out, or `None` where it cannot.
    pub fn known(&self) -> Option<RunbookStepType> {
        self.known
    }

    /// What the step was saved with, `None` where it has no type at all.
    pub(super) fn saved(&self) -> Option<&Value> {
        self.saved.as_ref()
    }

    /// Whether the step says any type, known or not.
    pub(super) fn is_named(&self) -> bool {
        js_truthy(self.saved.as_ref())
    }
}

impl From<RunbookStepType> for AuthoredStepType {
    fn from(step_type: RunbookStepType) -> Self {
        Self {
            known: Some(step_type).filter(|step_type| step_type.is_authored()),
            saved: Some(Value::String(step_type.name().to_string())),
        }
    }
}

impl PartialEq<RunbookStepType> for AuthoredStepType {
    fn eq(&self, other: &RunbookStepType) -> bool {
        self.known == Some(*other)
    }
}

/// The type as Node prints it in "Unknown step type: ...".
impl fmt::Display for AuthoredStepType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&js_value_string(self.saved.as_ref()))
    }
}
