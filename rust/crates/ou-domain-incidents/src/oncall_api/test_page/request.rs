//! What a test page's request says (`OnCallTestPageAPI`): the page it stands in for, and the
//! policy or the person it is of. What is missing or wrong is refused by its name, once it is
//! known who asks.

use super::*;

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

/// The page that a test stands in for. Whom it reaches, and how, depends on the severity: people
/// have rules for each.
#[derive(Debug)]
pub(in crate::oncall_api) struct TestedPage {
    /// `"Incident"` or `"Alert"`.
    pub(in crate::oncall_api) record_kind: &'static str,
    /// One of the project's severities of that kind.
    pub(in crate::oncall_api) severity_id: String,
}

impl TestedPage {
    /// Reads `recordKind` and `severityId`. No test goes without them.
    pub(in crate::oncall_api) async fn read(
        state: &IncidentsDomainState,
        project_id: &str,
        body: &Value,
    ) -> Result<Self, DomainError> {
        let kind = body.get("recordKind").and_then(Value::as_str);
        let kind = kind.unwrap_or_default().trim();
        let (record_kind, no_severity) = if kind.eq_ignore_ascii_case("Incident") {
            (
                "Incident",
                "Pick one of this project's incident severities.",
            )
        } else if kind.eq_ignore_ascii_case("Alert") {
            ("Alert", "Pick one of this project's alert severities.")
        } else {
            return Err(DomainError::BadData(
                "Say which kind of page to test: an Incident or an Alert.".to_string(),
            ));
        };
        let severity_id = read_object_id(body.get("severityId"), "severityId")?;
        let severity = state
            .incidents_store
            .find_project_severity(project_id, record_kind, &severity_id)
            .await?;
        if severity.is_none() {
            return Err(DomainError::BadData(no_severity.to_string()));
        }
        Ok(Self {
            record_kind,
            severity_id,
        })
    }
}
