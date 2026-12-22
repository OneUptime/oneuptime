//! Whether a fix a person asks for outside Code could do its work now, and in which
//! repository (Node's `CodeFixStartGate`, `CodeFixPersonRepository` and
//! `CodeFixRepositoryPick`).
//!
//! An incident's or alert's fix pull request, a trace's performance fix and a service's
//! logging or tracing each start a code task on the person's behalf, so each is held to the
//! rule Code holds a request to: the person may use the repository the fix works in - read it,
//! and ask OneUptime AI to work in it - and it is connected. A pick is refused in words that
//! say which of the three is missing; without one, the fix's facts are resolved among the
//! repositories the person may use, and the run is held to the one decided
//! (`pickedCodeRepositoryId`), when it is queued and again when it starts.
//!
//! Before a fix is offered or queued, Code's own gate is asked about the repository it will be
//! queued on, or - while none resolves - about everything that does not depend on one: the
//! plan and the bill, the AI switch, the LLM provider and its credits, the daily limits, and a
//! Runner online. Refused in Code's order: what stops everyone in the project first, then why
//! this person may not use the repository, then whatever else the gate says, then a pick to
//! make.
//!
//! Then the policy gateway is asked ([`crate::policy_gateway`]), as Node's `CodeFixStartGate`
//! asked it: a code write of the fix's kind - a reliability fix, a security fix or a feature
//! change - in the repository, touching the files its context names, on the service it names.
//! A change freeze (a scheduled maintenance event in progress, an open critical incident) stops a
//! feature change and not a reliability fix; a sensitive file (a CI workflow, Terraform, a secret
//! or key) needs two people's approval, which nobody has given when the fix starts. Refused in
//! the gateway's words, as Code's gate refuses (`NoPermission`).

use ou_code_host::allowance::{
    is_code_repository_allowed, CodeRepositoryAllowance, EVERY_CODE_REPOSITORY, NO_CODE_REPOSITORY,
};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::code_task::access::{connection_summaries, Access, ConnectionState, Repository};
use crate::code_task::gate::{Blocker, Gate};
use crate::code_task::readiness::{CodeFixReadiness, ExceptionTrace, ResolvableRepository};
use crate::policy_gateway::types::{
    PolicyActionCategory, PolicyEvaluationRequest, PolicyExecutionPlane, PolicyRiskTier,
    PolicyTarget,
};
use crate::policy_gateway::PolicyGateway;

/// The most repositories one suggestion lists (`MAX_CODE_FIX_REPOSITORY_CHOICES`).
pub const MAX_CODE_FIX_REPOSITORY_CHOICES: usize = 200;

/// `PICKED_REPOSITORY_NOT_CONNECTED_MESSAGE`.
pub const PICKED_REPOSITORY_NOT_CONNECTED_MESSAGE: &str = "That repository is not one of this project's connected repositories OneUptime AI can work in. Pick another, or connect it in Code.";

/// `PICKED_REPOSITORY_NOT_FOUND_MESSAGE`.
pub const PICKED_REPOSITORY_NOT_FOUND_MESSAGE: &str =
    "That repository was not found, or you do not have access to it in Code. Pick another.";

/// `PICKED_REPOSITORY_NOT_ASKABLE_MESSAGE`.
pub const PICKED_REPOSITORY_NOT_ASKABLE_MESSAGE: &str = "You can read that repository, but asking OneUptime AI to work in it takes permission to edit it in Code. Pick another, or ask a Project Admin for that permission.";

/// `NO_REPOSITORY_YOU_MAY_USE_MESSAGE`.
pub const NO_REPOSITORY_YOU_MAY_USE_MESSAGE: &str = "None of this project's connected repositories is one you may ask OneUptime AI to work in. Asking it to work in a repository takes permission to edit that repository in Code - ask a Project Admin for it.";

/// What a fix's repository is resolved by (`getResolutionFacts`): the files a stack trace
/// names, and the name of the service.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolutionFacts {
    /// A stack trace whose files are looked for in each repository.
    pub stack_trace: Option<String>,
    /// The name a repository may be named like.
    pub service_name: Option<String>,
}

/// The fix a person asks for, as the policy gateway is asked about it: its recipe, and the
/// incident or alert it is about (`CodeFixStartGate.check`'s `taskType`, `incidentId`,
/// `alertId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PolicyAsk {
    pub(crate) task_type: CodeFixTaskType,
    pub(crate) incident_id: Option<Uuid>,
    pub(crate) alert_id: Option<Uuid>,
}

impl PolicyAsk {
    /// A fix of `task_type` about no incident or alert.
    pub(crate) fn of(task_type: CodeFixTaskType) -> Self {
        Self {
            task_type,
            incident_id: None,
            alert_id: None,
        }
    }
}

/// `RELIABILITY_FIX_TASK_TYPES`: fixes that restore reliability, which a change freeze lets
/// through.
const RELIABILITY_FIX_TASK_TYPES: [CodeFixTaskType; 5] = [
    CodeFixTaskType::FixFromIncident,
    CodeFixTaskType::FixException,
    CodeFixTaskType::WriteRegressionTest,
    CodeFixTaskType::ImproveExceptionHandling,
    CodeFixTaskType::ImproveInstrumentation,
];

/// `SECURITY_FIX_TASK_TYPES`.
const SECURITY_FIX_TASK_TYPES: [CodeFixTaskType; 2] = [
    CodeFixTaskType::FixInfrastructureCode,
    CodeFixTaskType::FixSensitiveDataInTelemetry,
];

/// `READ_ONLY_TASK_TYPES`: reviews, which change no code.
const READ_ONLY_TASK_TYPES: [CodeFixTaskType; 2] = [
    CodeFixTaskType::GitHubPullRequestReview,
    CodeFixTaskType::GitHubPullRequestProductionReview,
];

/// `extractTargetFilePaths`: the files a fix's context names - its code locations, the paths
/// of an infrastructure fix, the start files of a telemetry-leak or UX fix, the targets of an
/// LLM-quality fix, and the files a request was given - each once, in that order.
pub(crate) fn target_file_paths(task_context: &Map<String, Value>) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut push = |candidate: Option<&Value>| {
        let Some(path) = candidate.and_then(Value::as_str).map(str::trim) else {
            return;
        };
        if !path.is_empty() && !paths.iter().any(|seen| seen == path) {
            paths.push(path.to_string());
        }
    };
    let list = |value: Option<&Value>| value.and_then(Value::as_array).cloned().unwrap_or_default();
    for location in list(task_context.get("codeLocations")) {
        push(location.get("filePath"));
    }
    for (holder, field) in [
        ("infrastructureFix", "paths"),
        ("telemetryLeakFix", "startFiles"),
        ("llmQualityFix", "targetPaths"),
        ("rumUxFix", "startFiles"),
    ] {
        for path in list(
            task_context
                .get(holder)
                .and_then(|holder| holder.get(field)),
        ) {
            push(Some(&path));
        }
    }
    let request_context = task_context
        .get("request")
        .and_then(|request| request.get("context"));
    for item in list(request_context) {
        if item.get("type").and_then(Value::as_str) == Some("File") {
            push(item.get("path"));
        }
    }
    paths
}

/// `buildCodeFixPolicyTarget`: what a fix changes - its repository (`org/name` of the pull
/// request it works on, and the repository it is queued on), the branch of that pull request,
/// its files and its service.
pub(crate) fn code_fix_policy_target(
    code_repository_id: Option<Uuid>,
    task_context: &Map<String, Value>,
) -> PolicyTarget {
    let text = |holder: &str, field: &str| {
        task_context
            .get(holder)
            .and_then(|holder| holder.get(field))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(ToString::to_string)
    };
    let named = |holder: &str| match (
        text(holder, "organizationName"),
        text(holder, "repositoryName"),
    ) {
        (Some(organization), Some(repository)) => Some(format!("{organization}/{repository}")),
        _ => None,
    };
    let file_paths = target_file_paths(task_context);
    PolicyTarget {
        repository: named("github").or_else(|| named("codeHostCommand")),
        repository_id: code_repository_id.map(|id| id.to_string()),
        branch_name: text("github", "pullRequestHeadRefName")
            .or_else(|| text("codeHostCommand", "pullRequestHeadRefName")),
        file_paths: (!file_paths.is_empty()).then_some(file_paths),
        service_id: task_context
            .get("telemetryServiceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(ToString::to_string),
        ..PolicyTarget::default()
    }
}

/// What `CodeFixStartGate.check` asks the policy gateway about `fix`: a person's code write
/// (`code_fix_start`), a read for a review.
pub(crate) fn code_fix_policy_request(
    project_id: Uuid,
    code_repository_id: Option<Uuid>,
    fix: &PolicyAsk,
    task_context: &Map<String, Value>,
) -> PolicyEvaluationRequest {
    let is_read_only = READ_ONLY_TASK_TYPES.contains(&fix.task_type);
    let is_reliability_fix = RELIABILITY_FIX_TASK_TYPES.contains(&fix.task_type);
    let category = if is_read_only {
        PolicyActionCategory::DiagnosticRead
    } else if is_reliability_fix {
        PolicyActionCategory::ReliabilityFix
    } else if SECURITY_FIX_TASK_TYPES.contains(&fix.task_type) {
        PolicyActionCategory::SecurityFix
    } else {
        PolicyActionCategory::FeatureChange
    };
    let mut request = PolicyEvaluationRequest::new(
        project_id.to_string(),
        PolicyExecutionPlane::CodeWrite,
        "code_fix_start",
        if is_read_only {
            PolicyRiskTier::Read
        } else {
            PolicyRiskTier::StandardWrite
        },
    );
    request.category = Some(category);
    request.is_reliability_fix = Some(is_reliability_fix);
    request.is_automated = Some(false);
    request.target = Some(code_fix_policy_target(code_repository_id, task_context));
    request.correlation_id = fix.incident_id.or(fix.alert_id).map(|id| id.to_string());
    request
}

/// What Code's gate says of a fix (`CodeFixStart`).
#[derive(Debug, Clone, Default)]
pub(crate) struct CodeFixStart {
    /// The repository the run will be queued on, when one resolved.
    pub(crate) code_repository_id: Option<Uuid>,
    /// What stops it now, in Code's words.
    pub(crate) blocker: Option<Blocker>,
}

/// The connected repositories a person may have a fix made in (`CodeFixRepositoryUse`).
#[derive(Debug, Clone)]
pub(crate) struct RepositoryUse {
    /// How many repositories OneUptime AI can work in, whoever may use them.
    pub(crate) connected_count: usize,
    /// Those the person may read and ask OneUptime AI to work in, in that list's order.
    pub(crate) usable: Vec<ResolvableRepository>,
    /// Every connected one when the person may use each, those when only some, none when none.
    pub(crate) allowance: CodeRepositoryAllowance,
}

/// What a fix's refusals say, in its own words (`CodeFixPersonRepositoryRefusals`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Refusals {
    /// No connected repository OneUptime AI can work in.
    pub(crate) no_connected_repository: &'static str,
    /// Several the person may use, and the fix's facts match none.
    pub(crate) pick_a_repository: &'static str,
}

/// `CodeFixPersonRepository.isEveryonesBlocker`: the bill and the plan, which stop everyone in
/// the project.
pub(crate) fn is_everyones_blocker(blocker: Option<&Blocker>) -> bool {
    blocker.is_some_and(|blocker| matches!(blocker.kind, "SubscriptionUnpaid" | "PlanRequired"))
}

/// `toSuggestionBlocker`: Code's gate's answer as a suggestion carries it, with the repository
/// it was asked about.
pub(crate) fn suggestion_blocker(blocker: &Blocker, repository_id: Option<Uuid>) -> Value {
    let mut json = match blocker.to_json() {
        Value::Object(json) => json,
        _ => Map::new(),
    };
    if let Some(repository_id) = repository_id {
        json.insert("repositoryId".to_string(), json!(repository_id));
    }
    Value::Object(json)
}

/// What the gate reads.
pub(crate) struct StartGate<'a> {
    pub(crate) db: &'a PgService,
    pub(crate) gate: Gate<'a>,
    pub(crate) readiness: &'a CodeFixReadiness,
    pub(crate) policy: &'a PolicyGateway,
}

impl StartGate<'_> {
    /// `CodeFixStartGate.check`: the repository a new run with `facts` resolves to among
    /// `allowance`, and what Code's gate says about it - or, while none resolves, about
    /// everything that does not depend on one - then what the policy gateway says of `fix`
    /// with `task_context` in it. `plan` carries the project's plan and bill.
    pub(crate) async fn check(
        &self,
        plan: &InteractionProps,
        project_id: Uuid,
        facts: &ResolutionFacts,
        allowance: &CodeRepositoryAllowance,
        fix: &PolicyAsk,
        task_context: &Map<String, Value>,
    ) -> CodeFixStart {
        let code_repository_id = match self
            .readiness
            .resolve_for_run(
                project_id,
                ExceptionTrace::reported(facts.stack_trace.as_deref()),
                facts.service_name.as_deref(),
                allowance,
            )
            .await
        {
            Ok(id) => id,
            Err(error) => {
                tracing::error!(%project_id, "Could not decide the repository of a new fix; asking Code's gate without one: {error}");
                None
            }
        };
        let repository = code_repository_id.map(|id| Repository {
            id,
            ..Repository::default()
        });
        let mut props = InteractionProps::root();
        props.current_plan = plan.current_plan;
        props.is_subscription_unpaid = plan.is_subscription_unpaid;
        let blocker = self
            .gate
            .blocker(&props, project_id, repository.as_ref(), true)
            .await;
        if blocker.is_some() {
            return CodeFixStart {
                code_repository_id,
                blocker,
            };
        }
        let policy = self
            .policy
            .evaluate(
                code_fix_policy_request(project_id, code_repository_id, fix, task_context),
                None,
            )
            .await;
        let blocker = (!policy.decision.allowed).then_some(Blocker {
            kind: "NoPermission",
            message: policy.decision.summary,
            runner_name: None,
        });
        CodeFixStart {
            code_repository_id,
            blocker,
        }
    }

    /// `CodeFixPersonRepository.getUsableRepositories`: of every repository OneUptime AI can
    /// work in, those `person` may read and ask it to work in.
    pub(crate) async fn usable_repositories(
        &self,
        project_id: Uuid,
        person: &InteractionProps,
    ) -> Result<RepositoryUse, DbError> {
        let resolvable = self.readiness.resolvable(project_id).await?;
        if resolvable.is_empty() {
            return Ok(RepositoryUse {
                connected_count: 0,
                usable: Vec::new(),
                allowance: NO_CODE_REPOSITORY,
            });
        }
        let access = Access {
            db: self.db,
            props: person,
            project_id,
        };
        let ids: Vec<Uuid> = resolvable.iter().map(|repository| repository.id).collect();
        let readable: Vec<Uuid> = match access.readable_repositories_by_ids(&ids).await {
            Ok(readable) => readable.iter().map(|repository| repository.id).collect(),
            Err(error) if is_read_refusal(&error) => Vec::new(),
            Err(error) => return Err(error),
        };
        let askable = access.askable_repository_ids(&readable).await?;
        let connected_count = resolvable.len();
        let usable: Vec<ResolvableRepository> = resolvable
            .into_iter()
            .filter(|repository| {
                readable.contains(&repository.id) && askable.contains(&repository.id)
            })
            .collect();
        let allowance = if usable.is_empty() {
            NO_CODE_REPOSITORY
        } else if usable.len() < connected_count {
            CodeRepositoryAllowance {
                is_every_repository: false,
                repository_ids: usable
                    .iter()
                    .map(|repository| repository.id.to_string())
                    .collect(),
            }
        } else {
            EVERY_CODE_REPOSITORY
        };
        Ok(RepositoryUse {
            connected_count,
            usable,
            allowance,
        })
    }

    /// `CodeFixPersonRepository.checkRepositoryPick`: why `person` may not have the fix made
    /// in `picked`, or none when they may - read it, ask AI in it, and it is connected.
    pub(crate) async fn pick_refusal(
        &self,
        project_id: Uuid,
        picked: Uuid,
        person: &InteractionProps,
    ) -> Result<Option<DbError>, DbError> {
        let access = Access {
            db: self.db,
            props: person,
            project_id,
        };
        let readable = match access.find_readable_repository(picked).await {
            Ok(found) => found,
            Err(error) if is_read_refusal(&error) => None,
            Err(error) => return Err(error),
        };
        if readable.is_none() {
            return Ok(Some(DbError::NotFound(
                PICKED_REPOSITORY_NOT_FOUND_MESSAGE.to_string(),
            )));
        }
        if !access.can_ask(picked).await? {
            return Ok(Some(DbError::NotAuthorized(
                PICKED_REPOSITORY_NOT_ASKABLE_MESSAGE.to_string(),
            )));
        }
        let summaries = connection_summaries(self.db, project_id, &[picked]).await?;
        let is_connected = summaries
            .get(&picked)
            .is_some_and(|summary| summary.state == ConnectionState::Connected);
        Ok((!is_connected)
            .then(|| DbError::BadData(PICKED_REPOSITORY_NOT_CONNECTED_MESSAGE.to_string())))
    }

    /// `CodeFixPersonRepository.decideRepository`: the repository the person's click has the
    /// run made in, and queued on - their pick when they may use it, else the one the fix's
    /// facts resolve to among those they may use, or the only one of those - written into
    /// `task_context` as its pin. Refused in Code's order; the project's plan and bill are read
    /// off the person's request, and the policy gateway is asked about `fix`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn decide_repository(
        &self,
        project_id: Uuid,
        task_context: &mut Map<String, Value>,
        person: &InteractionProps,
        picked: Option<Uuid>,
        facts: &ResolutionFacts,
        refusals: Refusals,
        fix: &PolicyAsk,
    ) -> Result<Uuid, DbError> {
        let mut allowance = NO_CODE_REPOSITORY;
        let mut refusal = None;
        let mut usable = Vec::new();
        if let Some(picked) = picked {
            refusal = self.pick_refusal(project_id, picked, person).await?;
            if refusal.is_none() {
                task_context.insert(
                    "pickedCodeRepositoryId".to_string(),
                    json!(picked.to_string()),
                );
                allowance = CodeRepositoryAllowance {
                    is_every_repository: false,
                    repository_ids: vec![picked.to_string()],
                };
            }
        } else {
            let usage = self.usable_repositories(project_id, person).await?;
            if usage.connected_count == 0 {
                refusal = Some(DbError::BadData(
                    refusals.no_connected_repository.to_string(),
                ));
            } else if usage.usable.is_empty() {
                refusal = Some(DbError::NotAuthorized(
                    NO_REPOSITORY_YOU_MAY_USE_MESSAGE.to_string(),
                ));
            }
            usable = usage.usable;
            allowance = usage.allowance;
        }
        let start = self
            .check(person, project_id, facts, &allowance, fix, task_context)
            .await;
        if let Some(blocker) = start.blocker.as_ref() {
            if refusal.is_none() || is_everyones_blocker(Some(blocker)) {
                return Err(blocker.to_error());
            }
        }
        if let Some(refusal) = refusal {
            return Err(refusal);
        }
        let pinned = task_context
            .get("pickedCodeRepositoryId")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        let repository_id = pinned
            .or(start.code_repository_id)
            .or(match usable.as_slice() {
                [only] => Some(only.id),
                _ => None,
            });
        let Some(repository_id) = repository_id else {
            return Err(DbError::BadData(refusals.pick_a_repository.to_string()));
        };
        task_context.insert(
            "pickedCodeRepositoryId".to_string(),
            json!(repository_id.to_string()),
        );
        Ok(start.code_repository_id.unwrap_or(repository_id))
    }
}

/// `getRepositoryChoices`: the repositories a person may pick, by name - at most
/// [`MAX_CODE_FIX_REPOSITORY_CHOICES`].
pub(crate) fn repository_choices(usage: &RepositoryUse) -> Vec<Value> {
    let mut choices: Vec<(String, String)> = usage
        .usable
        .iter()
        .map(|repository| {
            let name = Some(repository.name.trim())
                .filter(|name| !name.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    let joined = [
                        repository.organization_name.as_str(),
                        repository.repository_name.as_str(),
                    ]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("/");
                    (!joined.is_empty()).then_some(joined)
                })
                .unwrap_or_else(|| repository.id.to_string());
            (repository.id.to_string(), name)
        })
        .collect();
    choices.sort_by(|(a_id, a_name), (b_id, b_name)| {
        a_name
            .to_lowercase()
            .cmp(&b_name.to_lowercase())
            .then_with(|| a_id.cmp(b_id))
    });
    choices
        .into_iter()
        .take(MAX_CODE_FIX_REPOSITORY_CHOICES)
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect()
}

/// Whether a read by the person was refused outright (`isReadRefusal`): none of the
/// repositories is theirs.
fn is_read_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::PaymentRequired(_) | DbError::NotFound(_)
    )
}

/// The repositories of `resolvable` an allowance lets a fix use, in their order.
pub(crate) fn keep_allowed(
    allowance: &CodeRepositoryAllowance,
    resolvable: Vec<ResolvableRepository>,
) -> Vec<ResolvableRepository> {
    resolvable
        .into_iter()
        .filter(|repository| {
            is_code_repository_allowed(Some(allowance), Some(&json!(repository.id.to_string())))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_task::readiness::resolve_by_name;

    fn repository(
        id: u128,
        name: &str,
        organization: &str,
        repository: &str,
    ) -> ResolvableRepository {
        ResolvableRepository {
            id: Uuid::from_u128(id),
            name: name.to_string(),
            organization_name: organization.to_string(),
            repository_name: repository.to_string(),
        }
    }

    #[test]
    fn choices_are_named_and_sorted_as_the_picker_lists_them() {
        let usage = RepositoryUse {
            connected_count: 3,
            usable: vec![
                repository(3, "  ", "acme", "web"),
                repository(1, "billing", "acme", "billing"),
                repository(2, "", "", ""),
            ],
            allowance: EVERY_CODE_REPOSITORY,
        };
        let names: Vec<String> = repository_choices(&usage)
            .iter()
            .filter_map(|choice| {
                choice
                    .get("name")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            })
            .collect();
        assert_eq!(
            names,
            vec![
                Uuid::from_u128(2).to_string(),
                "acme/web".to_string(),
                "billing".to_string()
            ]
        );
    }

    #[test]
    fn the_bill_and_the_plan_stop_everyone() {
        let blocker = |kind: &'static str| Blocker {
            kind,
            message: String::new(),
            runner_name: None,
        };
        assert!(is_everyones_blocker(Some(&blocker("PlanRequired"))));
        assert!(is_everyones_blocker(Some(&blocker("SubscriptionUnpaid"))));
        assert!(!is_everyones_blocker(Some(&blocker("NoAgent"))));
        assert!(!is_everyones_blocker(None));
        let repository_id = Uuid::from_u128(9);
        assert_eq!(
            suggestion_blocker(&blocker("NoAgent"), Some(repository_id)),
            json!({ "type": "NoAgent", "message": "", "repositoryId": repository_id })
        );
    }

    #[test]
    fn a_fix_resolves_only_among_the_repositories_it_may_use() {
        let all = vec![
            repository(1, "checkout", "acme", "checkout"),
            repository(2, "billing", "acme", "billing"),
        ];
        let only_billing = CodeRepositoryAllowance {
            is_every_repository: false,
            repository_ids: vec![Uuid::from_u128(2).to_string()],
        };
        let kept = keep_allowed(&only_billing, all.clone());
        assert_eq!(kept.len(), 1);
        // Named like the service among them, else the only one.
        assert_eq!(
            resolve_by_name(Some("Checkout"), &all),
            Some(Uuid::from_u128(1))
        );
        assert_eq!(
            resolve_by_name(Some("Checkout"), &kept),
            Some(Uuid::from_u128(2))
        );
        assert_eq!(resolve_by_name(None, &all), None);
    }
}
