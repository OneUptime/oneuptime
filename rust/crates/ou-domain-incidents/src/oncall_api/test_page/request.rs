//! What a test page's request says (`OnCallTestPageAPI`): the page it stands in for, and the
//! policy or the person it is of. What is missing or wrong is refused by its name, once it is
//! known who asks.

use super::*;
use crate::escalation::TestedKind;

/// What `body` holds under `field`: nothing where it is null or an empty text.
fn sent<'a>(body: &'a Value, field: &str) -> Option<&'a Value> {
    let value = body.get(field)?;
    (!value.is_null() && value.as_str() != Some("")).then_some(value)
}

/// The policy that a test is of, when the request names one: as `policyId`, or by the name of
/// its column.
pub(in crate::oncall_api) fn policy_sent(body: &Value) -> Result<Option<String>, DomainError> {
    let policy = sent(body, "policyId").or_else(|| sent(body, "onCallDutyPolicyId"));
    policy
        .map(|id| read_object_id(Some(id), "policyId"))
        .transpose()
}

/// The member that a test page is for, when the request names one.
pub(in crate::oncall_api) fn person_sent(body: &Value) -> Result<Option<String>, DomainError> {
    let person = sent(body, "userId");
    person
        .map(|id| read_object_id(Some(id), "userId"))
        .transpose()
}

/// The page that a test stands in for. Whom it reaches, and how, depends on its kind and its
/// severity: people have rules for each.
#[derive(Debug)]
pub(in crate::oncall_api) struct TestedPage {
    pub(in crate::oncall_api) kind: TestedKind,
    /// One of the project's severities of incidents, or of alerts, as the kind has them.
    pub(in crate::oncall_api) severity_id: String,
}

impl TestedPage {
    /// Reads `recordKind` and `severityId`. No test goes without them.
    pub(in crate::oncall_api) async fn read(
        state: &IncidentsDomainState,
        project_id: &str,
        body: &Value,
    ) -> Result<Self, DomainError> {
        let named = body.get("recordKind").and_then(Value::as_str);
        let kind = named.and_then(TestedKind::read).ok_or_else(|| {
            DomainError::BadData(format!(
                "Say which kind of page to test, as recordKind: {}.",
                TestedKind::ALL.map(TestedKind::as_str).join(", ")
            ))
        })?;
        let severity_id = read_object_id(body.get("severityId"), "severityId")?;
        let severity = state
            .incidents_store
            .find_project_severity(project_id, kind.records(), &severity_id)
            .await?;
        if severity.is_none() {
            let of = kind.records().to_lowercase();
            return Err(DomainError::BadData(format!(
                "Pick one of this project's {of} severities."
            )));
        }
        Ok(Self { kind, severity_id })
    }
}
