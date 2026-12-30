//! External product containment and undo steps for security playbooks
//! (Node's `Server/Utils/SecurityPlaybook/SecurityPlaybookContainment.ts` and
//! `SecurityPlaybookActions.contain`):
//!
//! - Okta: Suspend User, Unsuspend User, End Sessions
//! - CrowdStrike Falcon: Contain Host, Lift Containment
//! - Microsoft Defender: Isolate Device, Release Device
//! - NeuVector: Quarantine Workload, Unquarantine Workload
//! - Microsoft Entra ID: Disable User, Enable User, Sign Out User
//! - Google Workspace: Suspend User, Unsuspend User, Sign Out User

use super::action::PlaybookAction;
use super::actions::{Outcome, StepContext};
use super::engine::EVENT_RESPONSE_ACTION;
use super::result::{StepStatus, TargetState};
use super::targets;
use ou_domain_platform::security_playbook_containment::{
    run_containment_step, ContainmentAction, ContainmentOutcomeState, DefenderIsolationType,
};
use ou_domain_platform::security_protected_entities::protected_rules;
use ou_domain_platform::security_signals::entities::{
    ENTITY_CONTAINER, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use uuid::Uuid;

/// Maps an external containment or undo [`PlaybookAction`] to its
/// [`ContainmentAction`], or `None` for non-external-containment steps.
pub const fn containment_action_of(action: PlaybookAction) -> Option<ContainmentAction> {
    match action {
        PlaybookAction::SuspendOktaUser => Some(ContainmentAction::SuspendOktaUser),
        PlaybookAction::UnsuspendOktaUser => Some(ContainmentAction::UnsuspendOktaUser),
        PlaybookAction::EndOktaSessions => Some(ContainmentAction::EndOktaSessions),
        PlaybookAction::ContainCrowdStrikeHost => Some(ContainmentAction::ContainCrowdStrikeHost),
        PlaybookAction::LiftCrowdStrikeContainment => {
            Some(ContainmentAction::LiftCrowdStrikeContainment)
        }
        PlaybookAction::IsolateDefenderDevice => Some(ContainmentAction::IsolateDefenderDevice),
        PlaybookAction::ReleaseDefenderDevice => Some(ContainmentAction::ReleaseDefenderDevice),
        PlaybookAction::QuarantineNeuVectorWorkload => {
            Some(ContainmentAction::QuarantineNeuVectorWorkload)
        }
        PlaybookAction::UnquarantineNeuVectorWorkload => {
            Some(ContainmentAction::UnquarantineNeuVectorWorkload)
        }
        PlaybookAction::DisableEntraIdUser => Some(ContainmentAction::DisableEntraIdUser),
        PlaybookAction::EnableEntraIdUser => Some(ContainmentAction::EnableEntraIdUser),
        PlaybookAction::SignOutEntraIdUser => Some(ContainmentAction::SignOutEntraIdUser),
        PlaybookAction::SuspendGoogleWorkspaceUser => {
            Some(ContainmentAction::SuspendGoogleWorkspaceUser)
        }
        PlaybookAction::UnsuspendGoogleWorkspaceUser => {
            Some(ContainmentAction::UnsuspendGoogleWorkspaceUser)
        }
        PlaybookAction::SignOutGoogleWorkspaceUser => {
            Some(ContainmentAction::SignOutGoogleWorkspaceUser)
        }
        _ => None,
    }
}

/// Returns the target entity type for a containment/undo [`PlaybookAction`]
/// (`User`, `Host`, or `Container`), or `None` if it is not an external
/// containment step.
pub const fn containment_entity_type(action: PlaybookAction) -> Option<&'static str> {
    match containment_action_of(action) {
        Some(
            ContainmentAction::SuspendOktaUser
            | ContainmentAction::UnsuspendOktaUser
            | ContainmentAction::EndOktaSessions
            | ContainmentAction::DisableEntraIdUser
            | ContainmentAction::EnableEntraIdUser
            | ContainmentAction::SignOutEntraIdUser
            | ContainmentAction::SuspendGoogleWorkspaceUser
            | ContainmentAction::UnsuspendGoogleWorkspaceUser
            | ContainmentAction::SignOutGoogleWorkspaceUser,
        ) => Some(ENTITY_USER),
        Some(
            ContainmentAction::ContainCrowdStrikeHost
            | ContainmentAction::LiftCrowdStrikeContainment
            | ContainmentAction::IsolateDefenderDevice
            | ContainmentAction::ReleaseDefenderDevice,
        ) => Some(ENTITY_HOST),
        Some(
            ContainmentAction::QuarantineNeuVectorWorkload
            | ContainmentAction::UnquarantineNeuVectorWorkload,
        ) => Some(ENTITY_CONTAINER),
        None => None,
    }
}

fn noun_one(entity_type: &str) -> &'static str {
    match entity_type {
        ENTITY_USER => "user",
        ENTITY_CONTAINER => "container",
        ENTITY_IP_ADDRESS => "address",
        _ => "host",
    }
}

/// Runs an external product containment or undo playbook step
/// (`SecurityPlaybookActions.contain` + `SecurityPlaybookContainment.run`).
pub async fn run_containment(
    context: &StepContext<'_>,
    action: ContainmentAction,
) -> Result<Outcome, String> {
    let entity_type = action.entity_type();

    let raw_connection_id = context.step.text("connectionId").trim();
    let Ok(connection_id) = Uuid::parse_str(raw_connection_id) else {
        return Ok(Outcome::failed(
            "The connection this step acts through no longer exists.",
        ));
    };

    let targets = match context.targets {
        Some(passed) => {
            let rules = protected_rules(
                &context.deps.service,
                &context.run.project_id.to_string(),
                entity_type,
            )
            .await
            .map_err(|error| error.to_string())?;
            targets::protect(passed.to_vec(), &rules)
        }
        None => {
            targets::select_targets(
                context.deps,
                context.run.project_id,
                context.case,
                entity_type,
            )
            .await?
        }
    };

    let values: Vec<String> = targets
        .iter()
        .filter(|target| target.is_proposed())
        .map(|target| target.value.clone())
        .collect();

    if values.is_empty() {
        let summary = targets::describe_nothing_to_act_on(entity_type, &targets);
        return Ok(Outcome {
            targets: Some(targets),
            ..Outcome::skipped(summary)
        });
    }

    let isolation_type = DefenderIsolationType::parse(context.step.text("isolationType"));
    let outcomes = match run_containment_step(
        &context.deps.service,
        &context.deps.env,
        context.deps.billing_enabled,
        context.run.project_id,
        connection_id,
        action,
        &values,
        isolation_type,
        &context.case.number,
        context.containment_transport.clone(),
    )
    .await
    {
        Ok(outcomes) => outcomes,
        Err(error) => {
            return Ok(Outcome {
                targets: Some(targets),
                ..Outcome::failed(error)
            });
        }
    };

    let updated_targets: Vec<super::result::Target> = targets
        .into_iter()
        .map(|mut target| {
            if target.is_proposed() {
                if let Some(outcome) = outcomes.get(&target.value) {
                    target.state = match outcome.state {
                        ContainmentOutcomeState::Done => TargetState::Done,
                        ContainmentOutcomeState::AlreadyDone => TargetState::AlreadyDone,
                        ContainmentOutcomeState::NotFound => TargetState::NotFound,
                        ContainmentOutcomeState::Failed => TargetState::Failed,
                    };
                    target.detail = Some(outcome.detail.clone());
                }
            }
            target
        })
        .collect();

    Ok(summarize(action, entity_type, updated_targets))
}

fn summarize(
    action: ContainmentAction,
    entity_type: &str,
    targets: Vec<super::result::Target>,
) -> Outcome {
    let acted_on: Vec<&super::result::Target> = targets
        .iter()
        .filter(|t| matches!(t.state, TargetState::Done | TargetState::AlreadyDone))
        .collect();
    let failures: Vec<&super::result::Target> = targets
        .iter()
        .filter(|t| t.state == TargetState::Failed)
        .collect();
    let not_found: Vec<&super::result::Target> = targets
        .iter()
        .filter(|t| t.state == TargetState::NotFound)
        .collect();

    let details_items: Vec<MarkdownText> = targets
        .iter()
        .map(|target| {
            let code = FeedMarkdown::code(&target.value);
            let desc = targets::describe_target(target);
            FeedMarkdown::template(
                &["", ": ", ""],
                &[MarkdownArg::Markdown(&code), MarkdownArg::Text(&desc)],
            )
        })
        .collect();
    let details_args: Vec<MarkdownArg<'_>> =
        details_items.iter().map(MarkdownArg::Markdown).collect();
    let details = FeedMarkdown::bullet_list(&details_args, None);

    let summary = if !acted_on.is_empty() {
        let codes: Vec<MarkdownText> = acted_on
            .iter()
            .map(|t| FeedMarkdown::code(&t.value))
            .collect();
        let code_args: Vec<MarkdownArg<'_>> = codes.iter().map(MarkdownArg::Markdown).collect();
        let joined = FeedMarkdown::join(&code_args, ", ");
        if !failures.is_empty() {
            let count = failures.len().to_string();
            FeedMarkdown::template(
                &["", ": done for ", "; ", " could not be."],
                &[
                    MarkdownArg::Text(action.title()),
                    MarkdownArg::Markdown(&joined),
                    MarkdownArg::Text(&count),
                ],
            )
        } else {
            FeedMarkdown::template(
                &["", ": done for ", "."],
                &[
                    MarkdownArg::Text(action.title()),
                    MarkdownArg::Markdown(&joined),
                ],
            )
        }
    } else {
        FeedMarkdown::template(
            &["", ": no ", " of the case could be acted on."],
            &[
                MarkdownArg::Text(action.title()),
                MarkdownArg::Text(noun_one(entity_type)),
            ],
        )
    };

    if !failures.is_empty() || acted_on.is_empty() {
        let error = failures
            .iter()
            .chain(not_found.iter())
            .map(|target| format!("{}: {}", target.value, targets::describe_target(target)))
            .collect::<Vec<_>>()
            .join(" ");
        return Outcome {
            status: StepStatus::Failed,
            summary,
            details: Some(details),
            error: Some(error),
            threat_intel_matched: false,
            found: None,
            has_written_own_line: false,
            event_type: EVENT_RESPONSE_ACTION,
            targets: Some(targets),
        };
    }

    Outcome {
        details: Some(details),
        targets: Some(targets),
        ..Outcome::succeeded(summary).about(EVENT_RESPONSE_ACTION)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playbook::result::{Target, TargetReason};

    fn make_target(value: &str, state: TargetState, detail: Option<&str>) -> Target {
        Target {
            entity_type: ENTITY_USER.to_string(),
            value: value.to_string(),
            reason: TargetReason::GroupedOn,
            state,
            detail: detail.map(String::from),
            protected_by: None,
            undone_by_user_id: None,
            undone_at: None,
            unvouched_proxy: None,
        }
    }

    #[test]
    fn containment_mapping_nouns_and_summarize_cover_all_branches() {
        for (action, expected_entity) in [
            (PlaybookAction::SuspendOktaUser, Some(ENTITY_USER)),
            (PlaybookAction::UnsuspendOktaUser, Some(ENTITY_USER)),
            (PlaybookAction::EndOktaSessions, Some(ENTITY_USER)),
            (PlaybookAction::ContainCrowdStrikeHost, Some(ENTITY_HOST)),
            (
                PlaybookAction::LiftCrowdStrikeContainment,
                Some(ENTITY_HOST),
            ),
            (PlaybookAction::IsolateDefenderDevice, Some(ENTITY_HOST)),
            (PlaybookAction::ReleaseDefenderDevice, Some(ENTITY_HOST)),
            (
                PlaybookAction::QuarantineNeuVectorWorkload,
                Some(ENTITY_CONTAINER),
            ),
            (
                PlaybookAction::UnquarantineNeuVectorWorkload,
                Some(ENTITY_CONTAINER),
            ),
            (PlaybookAction::DisableEntraIdUser, Some(ENTITY_USER)),
            (PlaybookAction::EnableEntraIdUser, Some(ENTITY_USER)),
            (PlaybookAction::SignOutEntraIdUser, Some(ENTITY_USER)),
            (
                PlaybookAction::SuspendGoogleWorkspaceUser,
                Some(ENTITY_USER),
            ),
            (
                PlaybookAction::UnsuspendGoogleWorkspaceUser,
                Some(ENTITY_USER),
            ),
            (
                PlaybookAction::SignOutGoogleWorkspaceUser,
                Some(ENTITY_USER),
            ),
            (PlaybookAction::AddCaseNote, None),
        ] {
            assert_eq!(containment_entity_type(action), expected_entity);
            assert_eq!(
                containment_action_of(action).is_some(),
                expected_entity.is_some()
            );
        }

        assert_eq!(noun_one(ENTITY_USER), "user");
        assert_eq!(noun_one(ENTITY_CONTAINER), "container");
        assert_eq!(noun_one(ENTITY_IP_ADDRESS), "address");
        assert_eq!(noun_one(ENTITY_HOST), "host");

        let partial = summarize(
            ContainmentAction::SuspendOktaUser,
            ENTITY_USER,
            vec![
                make_target("alice@acme.test", TargetState::Done, Some("suspended")),
                make_target("bob@acme.test", TargetState::Failed, Some("HTTP 500")),
            ],
        );
        assert_eq!(partial.status, StepStatus::Failed);
        assert!(partial.summary.as_str().contains("1 could not be"));
        assert!(partial
            .error
            .as_deref()
            .is_some_and(|e| e.contains("bob@acme.test")));

        let none_acted = summarize(
            ContainmentAction::ContainCrowdStrikeHost,
            ENTITY_HOST,
            vec![make_target(
                "host-1",
                TargetState::NotFound,
                Some("not found"),
            )],
        );
        assert_eq!(none_acted.status, StepStatus::Failed);
        assert!(none_acted.summary.as_str().contains("no host of the case"));

        let ok = summarize(
            ContainmentAction::QuarantineNeuVectorWorkload,
            ENTITY_CONTAINER,
            vec![make_target(
                "pod-1",
                TargetState::AlreadyDone,
                Some("already quarantined"),
            )],
        );
        assert_eq!(ok.status, StepStatus::Succeeded);
    }
}
