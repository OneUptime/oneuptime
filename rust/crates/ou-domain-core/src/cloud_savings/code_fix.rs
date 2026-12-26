//! Or fix it in code (#11010, Node's `CloudSavingsCodeFix` and
//! `CloudSavingsActions.getDeclaredInCode`).
//!
//! A saving on a resource declared in infrastructure code (Terraform, CloudFormation, Pulumi,
//! Bicep, as its tags say) is better made in that code, or the next deploy puts the resource
//! back as it was: a disk deleted in the console comes back, a resized instance is resized
//! again. So its dialog offers a pull request first: a task in Code, in the repository that
//! declares the resource, asking OneUptime AI to make the saving's change there. The task is
//! the person's own, started as them and held to what asking in Code is held to, and they
//! review and merge it. OneUptime changes nothing in the cloud for it.
//!
//! Code's tasks are OneUptime AI's (`ou_ai`), which this crate does not build on: the server
//! hands them in as [`SavingsCodeTasks`].

use super::actions::{read_saving, Ask, Saving, MAY_NOT_REQUEST, PULL_REQUEST_NOT_SERVED_MESSAGE};
use super::owners;
use super::plan::{self, Plan};
use crate::DomainError;
use async_trait::async_trait;
use ou_code_host::declared_code::{managed_as_code, read_declared_code, DeclaredCode};
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// Why a saving whose change cannot be written for code has no pull request.
pub const NOT_DESCRIBED_FOR_CODE: &str =
    "This saving is not a change OneUptime can describe for code. Make it in your cloud's console.";

/// Why a saving on a resource nothing says is declared in code has no pull request.
pub const NOT_DECLARED_IN_CODE: &str = "Nothing says this resource is declared in code, so there is no code to change. Apply it in the cloud instead.";

/// Why a pull request needs a repository picked.
pub const NO_REPOSITORY_FOUND: &str = "OneUptime found no repository that declares this resource. Choose the repository the pull request goes to.";

/// What OneUptime AI's Code tasks do for a saving's pull request, as the server wires them.
#[async_trait]
pub trait SavingsCodeTasks: Send + Sync + std::fmt::Debug {
    /// The repository AI can work in that OneUptime finds declares the resource named
    /// `resource_name` with `tags`, by its id and full name ("acme/infra"), or none when
    /// nothing points to one (`DeclaredCodeOwner.findCandidates` and `getBest`).
    async fn declaring_repository(
        &self,
        project_id: Uuid,
        declared: &DeclaredCode,
        resource_name: &str,
        tags: &Map<String, Value>,
    ) -> Result<Option<(Uuid, String)>, DomainError>;

    /// Starts a task in Code for `props` in the repository `repository_id`, asking `message`,
    /// as asking in Code is held (`CodeTaskAccess.getReadableRepository`,
    /// `CodeTaskGate.assertCanStart`, `CodeTaskRuns.start`): the task's id, and the
    /// repository's full name.
    async fn start(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        message: &str,
    ) -> Result<(Uuid, String), DomainError>;
}

/// The request a Code task is asked: the saving's change, in the code that declares the
/// resource (`getCloudSavingsCodeFixRequest`).
pub fn code_fix_request(
    plan: &Plan,
    resource_name: &str,
    resource_id: &str,
    managed_as: &str,
    monthly_savings: &str,
) -> String {
    let what = format!("{resource_name} ({resource_id})");
    let from = |otherwise: &str| {
        plan.from
            .clone()
            .filter(|from| !from.is_empty())
            .unwrap_or_else(|| otherwise.to_string())
    };
    let to = plan.to.clone().unwrap_or_default();
    let change = match plan.kind {
        plan::STOP_INSTANCE => format!(
            "Stop the instance {what} where the code allows it (an instance count of 0, a desired state of stopped), or remove it if nothing needs it."
        ),
        plan::STOP_DATABASE => format!("Stop or remove the database {what}, which is idle."),
        plan::CHANGE_VOLUME_TYPE => format!(
            "Change the volume {what} from {} to {}, keeping its size, with at least the IOPS and throughput it has now.",
            from("its type"),
            if to.is_empty() { "gp3" } else { to.as_str() }
        ),
        plan::DELETE_VOLUME => format!(
            "Remove the unattached disk {what}. Keep a final snapshot of it if the code can take one (a final snapshot or a snapshot resource)."
        ),
        plan::DELETE_SNAPSHOT => format!("Remove the old snapshot {what}."),
        plan::DELETE_IMAGE => format!("Remove the old image {what}."),
        plan::RELEASE_ADDRESS => format!("Remove the public address {what}, which nothing uses."),
        plan::RESIZE_INSTANCE => format!(
            "Resize the instance {what} from {} to {to}.",
            from("its size")
        ),
        _ => format!(
            "Resize the database {what} from {} to {to}.",
            from("its class")
        ),
    };
    [
        format!(
            "Make this cloud cost saving in the infrastructure code that declares the resource ({managed_as}), so the next deploy keeps it: {change}"
        ),
        format!(
            "It saves about {monthly_savings} a month. Change only what this needs, and leave the resource's name and everything else as it is."
        ),
    ]
    .join("\n\n")
}

/// What a saving saves a month, as the request says it: "41.20 USD", the amount and its
/// currency held together by a no-break space.
fn monthly_savings_of(saving: &Saving) -> String {
    let amount = (saving.recommendation.monthly_savings * 100.0).round() / 100.0;
    let currency = if saving.recommendation.currency.is_empty() {
        "USD".to_string()
    } else {
        saving.recommendation.currency.to_uppercase()
    };
    format!("{amount:.2}\u{a0}{currency}")
}

/// A resource declared in code, and the repository a pull request would go to when one is
/// found (`getDeclaredInCode`): what manages it, as its tags say, and the repository's id
/// and full name. A lookup that fails is logged and names no repository.
pub async fn declared_in_code(
    code_tasks: Option<&dyn SavingsCodeTasks>,
    project_id: Uuid,
    saving: &Saving,
) -> Option<Value> {
    if !saving.has_resource {
        return None;
    }
    let tags = saving.resource_tags.as_ref()?;
    let managed_as = managed_as_code(
        tags.iter()
            .map(|(key, value)| (key, value.as_str().unwrap_or_default())),
    )?;
    let declared = read_declared_code(Some(&managed_as))?;
    let mut answer = Map::new();
    answer.insert("managedAs".into(), json!(managed_as));
    if let Some(code_tasks) = code_tasks {
        match code_tasks
            .declaring_repository(
                project_id,
                &declared,
                saving.resource_name.as_deref().unwrap_or_default(),
                tags,
            )
            .await
        {
            Ok(Some((id, name))) => {
                answer.insert("codeRepositoryId".into(), json!(id.to_string()));
                answer.insert("codeRepositoryName".into(), json!(name));
            }
            Ok(None) => {}
            Err(error) => tracing::error!(
                "Cloud savings: the code that declares a resource could not be looked for: {error}"
            ),
        }
    }
    Some(Value::Object(answer))
}

/// A pull request instead (`CloudSavingsCodeFix.start`): a task in Code, started as the
/// person, in the repository they picked (`picked`) or the one OneUptime found, asking AI to
/// make the saving's change in the code that declares the resource. Its run's id, and the
/// repository's full name.
pub async fn fix_in_code(
    ask: Ask<'_>,
    recommendation_id: Uuid,
    picked: Option<&Value>,
) -> Result<Value, DomainError> {
    if owners::user_of(ask.props).is_none() {
        return Err(DomainError::BadData(
            "Sign in to open a pull request.".to_string(),
        ));
    }
    if !owners::can_request(ask.props, ask.project) {
        return Err(DomainError::BadData(MAY_NOT_REQUEST.to_string()));
    }
    let saving = read_saving(ask.pool, ask.project_id, recommendation_id).await?;
    let Ok(plan) = &saving.plan else {
        return Err(DomainError::BadData(NOT_DESCRIBED_FOR_CODE.to_string()));
    };
    // A server built without OneUptime AI's Code tasks says so, before anything is asked.
    let Some(code_tasks) = ask.code_tasks else {
        return Err(DomainError::BadData(
            PULL_REQUEST_NOT_SERVED_MESSAGE.to_string(),
        ));
    };
    let declared = declared_in_code(Some(code_tasks), ask.project_id, &saving)
        .await
        .ok_or_else(|| DomainError::BadData(NOT_DECLARED_IN_CODE.to_string()))?;
    let found = declared
        .get("codeRepositoryId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok());
    let repository_id = picked
        .and_then(Value::as_str)
        .filter(|id| is_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .or(found)
        .ok_or_else(|| DomainError::BadData(NO_REPOSITORY_FOUND.to_string()))?;
    let resource_name = [
        saving.resource_name.as_deref(),
        Some(saving.recommendation.resource_name.as_str()),
    ]
    .into_iter()
    .flatten()
    .find(|name| !name.is_empty())
    .unwrap_or(plan.target.id.as_str());
    let resource_id = if saving.recommendation.resource_id.is_empty() {
        plan.target.id.as_str()
    } else {
        saving.recommendation.resource_id.as_str()
    };
    let managed_as = declared
        .get("managedAs")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let message = code_fix_request(
        plan,
        resource_name,
        resource_id,
        managed_as,
        &monthly_savings_of(&saving),
    );
    let (run_id, repository_name) = code_tasks
        .start(ask.props, ask.project_id, repository_id, &message)
        .await?;
    Ok(json!({
        "aiRunId": run_id.to_string(),
        "codeRepositoryName": repository_name,
    }))
}

/// Whether `text` is a UUID written out with its dashes (`ObjectID.isValidUUID`).
fn is_uuid(text: &str) -> bool {
    text.len() == 36 && Uuid::parse_str(text).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::target::Target;

    fn plan_of(kind: &'static str, from: Option<&str>, to: Option<&str>) -> Plan {
        Plan {
            kind,
            target: Target {
                provider: "aws".to_string(),
                target_type: "Instance".to_string(),
                id: "i-0abc".to_string(),
                location: "us-east-1".to_string(),
                account: "123456789012".to_string(),
                resource_group: None,
                arm_id: None,
                gcp_scope: None,
            },
            from: from.map(str::to_string),
            to: to.map(str::to_string),
            final_snapshot: None,
            restarts: false,
        }
    }

    #[test]
    fn the_request_names_the_change_in_the_code_that_declares_the_resource() {
        assert_eq!(
            code_fix_request(
                &plan_of(plan::RESIZE_INSTANCE, Some("m5.2xlarge"), Some("m5.xlarge")),
                "web",
                "i-0abc",
                "Terraform",
                "41.20\u{a0}USD"
            ),
            "Make this cloud cost saving in the infrastructure code that declares the resource (Terraform), so the next deploy keeps it: Resize the instance web (i-0abc) from m5.2xlarge to m5.xlarge.\n\nIt saves about 41.20\u{a0}USD a month. Change only what this needs, and leave the resource's name and everything else as it is."
        );
        let change = |kind, from, to| {
            code_fix_request(
                &plan_of(kind, from, to),
                "data",
                "vol-1",
                "Pulumi",
                "5.00\u{a0}EUR",
            )
        };
        assert!(change(plan::CHANGE_VOLUME_TYPE, None, None).contains(
            "Change the volume data (vol-1) from its type to gp3, keeping its size, with at least the IOPS and throughput it has now."
        ));
        assert!(change(plan::DELETE_VOLUME, None, None).contains(
            "Remove the unattached disk data (vol-1). Keep a final snapshot of it if the code can take one (a final snapshot or a snapshot resource)."
        ));
        assert!(change(plan::RESIZE_DATABASE, None, Some("db.t3.medium"))
            .contains("Resize the database data (vol-1) from its class to db.t3.medium."));
        assert!(change(plan::STOP_DATABASE, None, None)
            .contains("Stop or remove the database data (vol-1), which is idle."));
        assert!(change(plan::RELEASE_ADDRESS, None, None)
            .contains("Remove the public address data (vol-1), which nothing uses."));
    }

    #[test]
    fn only_a_uuid_written_out_picks_a_repository() {
        assert!(is_uuid("11111111-1111-4111-8111-111111111111"));
        assert!(!is_uuid("11111111111141118111111111111111"));
        assert!(!is_uuid("acme/infra"));
    }
}
