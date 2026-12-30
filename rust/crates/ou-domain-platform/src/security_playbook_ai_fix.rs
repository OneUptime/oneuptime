//! `Fix the code with AI` playbook step (`SecurityPlaybookResponseSteps.fixWithAi`):
//!
//! - On a **Data Security** case: asks OneUptime AI for the pull requests that fix the case's open
//!   issues in the code that declares their stores ([`fix_data_security_case`]).
//! - On every other case: checks project AI enablement and `CodeFixReadiness` for up to 3
//!   unresolved, unarchived `TelemetryException`s thrown by the case's traced requests, and queues
//!   a `CodeFix` (`FixException`) `AIRun` with `triggeredBySecurityCaseId` for each ready one.

mod data_security_case;

pub use data_security_case::fix_data_security_case;
/// What starts Code's tasks: what [`fix_data_security_case`] asks for its pull requests.
pub use ou_ai::code_task::CodeTaskApiState;

use crate::security_data_hooks::common::table;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::on_its_way::{find_turn_on_its_way, RunFacts};
use ou_ai::code_fix::subject_run::is_ai_enabled;
use ou_ai::code_task::readiness::{CodeFixReadiness, ExceptionTrace, Readiness};
use ou_ai::store::pg::PgAiStore;
use ou_config::EnvSource;
use ou_db_pg::server_products::{product_off_message, OffProduct, ProductKey, ServerProducts};
use ou_db_pg::{InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The most telemetry exceptions one playbook step asks AI to fix (`MAX_FIXED_EXCEPTIONS`).
pub const MAX_FIXED_EXCEPTIONS: usize = 3;

/// Outcome of the `Fix the code with AI` step.
#[derive(Debug, Clone)]
pub struct PlaybookAiFixOutcome {
    /// `true` -> `StepStatus::Succeeded`; `false` -> `StepStatus::Skipped`.
    pub is_succeeded: bool,
    /// Summary line for the step result and case timeline.
    pub summary: MarkdownText,
    /// Optional expanded details (`Not asked for:`, `Waiting for a person:`).
    pub details: Option<MarkdownText>,
}

/// One unresolved, unarchived `TelemetryException` ready to evaluate for an AI code fix.
#[derive(Debug, Clone)]
pub struct PlaybookExceptionToFix {
    pub id: Uuid,
    pub label: String,
    pub stack_trace: Option<String>,
    pub service_id: Option<Uuid>,
    pub first_seen_in_release: Option<String>,
    pub last_seen_in_release: Option<String>,
    pub is_fix_declined: bool,
}

/// What a readiness check that failed says is missing, as one sentence (`describeMissingReadiness`).
pub fn describe_missing_readiness(readiness: &Readiness) -> String {
    let missing = readiness.missing_titles();
    if missing.is_empty() {
        "OneUptime AI is not ready to fix it".to_string()
    } else {
        format!("missing {}", missing.join(", "))
    }
}

fn build_readiness(pool: &PgPool, service: &Arc<PgService>, env: &EnvSource) -> CodeFixReadiness {
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(service)));
    let mut warnings = Vec::new();
    let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
    let keeps_off_global = billing_enabled
        || env.parse_switch(
            "GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY",
            false,
            false,
            &mut warnings,
        );
    let billing = AiBilling::new(
        store.clone(),
        RechargeGuard::without_valkey(),
        billing_enabled,
        None,
    );
    CodeFixReadiness::new(
        Arc::clone(service),
        pool.clone(),
        store.clone(),
        store,
        billing,
        keeps_off_global,
    )
}

/// Runs `Fix the code with AI` for unresolved, unarchived telemetry exceptions found on a
/// security case (`SecurityPlaybookResponseSteps.fixWithAi`).
///
/// # Errors
///
/// When project AI status cannot be read from Postgres.
/// Starts code-fix `AIRun`s for open telemetry exceptions linked to a security case,
/// reusing the server's shared [`CodeTaskApiState`] when present so readiness and
/// `ProductKey::Code` enforcement stay in one place.
pub async fn fix_telemetry_exceptions(
    pool: &PgPool,
    service: &Arc<PgService>,
    env: &EnvSource,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    case_id: Uuid,
    exceptions: &[PlaybookExceptionToFix],
) -> Result<PlaybookAiFixOutcome, String> {
    if let Some(code_tasks) = code_tasks {
        if let Err(err) = code_tasks.assert_code_product_is_on().await {
            return Ok(PlaybookAiFixOutcome {
                is_succeeded: false,
                summary: FeedMarkdown::as_markdown(&err.to_string()),
                details: None,
            });
        }
    } else {
        let products = ServerProducts::from_env(Arc::clone(service), env, &mut Vec::new());
        if let Some(reason) = products.off_reason_of_server_work(ProductKey::Code).await {
            let msg = product_off_message(OffProduct {
                product: ProductKey::Code,
                reason,
            });
            return Ok(PlaybookAiFixOutcome {
                is_succeeded: false,
                summary: FeedMarkdown::as_markdown(&msg),
                details: None,
            });
        }
    }

    if !is_ai_enabled(pool, project_id)
        .await
        .map_err(|error| format!("Project AI status could not be read: {error}"))?
    {
        return Ok(PlaybookAiFixOutcome {
            is_succeeded: false,
            summary: FeedMarkdown::as_markdown(
                "OneUptime AI is turned off for this project, so no fix was asked for. Turn it on in Project Settings > AI.",
            ),
            details: None,
        });
    }

    let fallback_readiness = code_tasks
        .is_none()
        .then(|| build_readiness(pool, service, env));
    let dashboard = DashboardUrl::from_env(env);
    let mut started: Vec<MarkdownText> = Vec::new();
    let mut not_fixed: Vec<(String, String)> = Vec::new();

    for exception in exceptions.iter().take(MAX_FIXED_EXCEPTIONS) {
        let trace = ExceptionTrace {
            stack_trace: exception.stack_trace.as_deref(),
            service_id: exception.service_id,
            last_seen_in_release: exception.last_seen_in_release.as_deref(),
            first_seen_in_release: exception.first_seen_in_release.as_deref(),
        };
        let resolved = match (code_tasks, fallback_readiness.as_ref()) {
            (Some(tasks), _) => {
                tasks
                    .exception_readiness_and_repository(project_id, trace)
                    .await
            }
            (None, Some(readiness)) => {
                readiness
                    .exception_readiness_and_repository(project_id, trace)
                    .await
            }
            (None, None) => continue,
        };
        let (check, repo_id) = match resolved {
            Ok(pair) => pair,
            Err(error) => {
                not_fixed.push((exception.label.clone(), error.to_string()));
                continue;
            }
        };
        let missing = check.missing_titles();
        let Some(repository_id) = repo_id.filter(|_| missing.is_empty()) else {
            not_fixed.push((exception.label.clone(), describe_missing_readiness(&check)));
            continue;
        };

        match queue_exception_fix_run(pool, service, project_id, case_id, exception, repository_id)
            .await
        {
            Ok(()) => {
                let url = dashboard.add_route(&format!(
                    "/{project_id}/exceptions/{}/ai-assistance",
                    exception.id
                ));
                started.push(FeedMarkdown::link(
                    MarkdownArg::Text(&exception.label),
                    &url,
                ));
            }
            Err(reason) => {
                not_fixed.push((exception.label.clone(), reason));
            }
        }
    }

    let not_fixed_md = (!not_fixed.is_empty()).then(|| {
        let items: Vec<MarkdownText> = not_fixed
            .iter()
            .map(|(label, reason)| {
                FeedMarkdown::template(
                    &["", ": ", ""],
                    &[MarkdownArg::Text(label), MarkdownArg::Text(reason)],
                )
            })
            .collect();
        let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&args, None);
        FeedMarkdown::template(&["Not asked for:\n", ""], &[MarkdownArg::Markdown(&list)])
    });

    if started.is_empty() {
        return Ok(PlaybookAiFixOutcome {
            is_succeeded: false,
            summary: FeedMarkdown::as_markdown(
                "OneUptime AI could not take a fix for the exceptions behind the case.",
            ),
            details: not_fixed_md,
        });
    }

    let started_args: Vec<MarkdownArg<'_>> = started.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&started_args, ", ");
    Ok(PlaybookAiFixOutcome {
        is_succeeded: true,
        summary: FeedMarkdown::template(
            &[
                "Asked OneUptime AI to fix ",
                ". Its pull request shows on each exception's AI page.",
            ],
            &[MarkdownArg::Markdown(&joined)],
        ),
        details: not_fixed_md,
    })
}

async fn queue_exception_fix_run(
    pool: &PgPool,
    service: &Arc<PgService>,
    project_id: Uuid,
    case_id: Uuid,
    exception: &PlaybookExceptionToFix,
    repository_id: Uuid,
) -> Result<(), String> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|error| format!("Could not lock project exception fixes: {error}"))?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("ai-exception-fix:{project_id}"))
        .execute(&mut *tx)
        .await
        .map_err(|error| format!("Could not lock project exception fixes: {error}"))?;

    let problems = RunFacts {
        code_fix_task_type: Some("FixException"),
        telemetry_exception_id: Some(exception.id),
        ..RunFacts::default()
    }
    .problems();
    for problem in &problems {
        if find_turn_on_its_way(&mut tx, project_id, problem)
            .await
            .map_err(|error| format!("Could not check active exception fixes: {error}"))?
            .is_some()
        {
            return Err("A fix is already on its way for this exception.".to_string());
        }
    }

    let data = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("runType".to_string(), json!("CodeFix")),
        ("codeFixTaskType".to_string(), json!("FixException")),
        ("status".to_string(), json!("Queued")),
        (
            "triggeredByTelemetryExceptionId".to_string(),
            json!(exception.id),
        ),
        ("triggeredBySecurityCaseId".to_string(), json!(case_id)),
        ("codeRepositoryId".to_string(), json!(repository_id)),
    ]);
    let ai_runs = table("AIRun").map_err(|error| error.to_string())?;
    let created = service
        .create(ai_runs, data, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|error| error.to_string())?;
    tx.commit()
        .await
        .map_err(|error| format!("Could not commit exception fix lock: {error}"))?;

    if created.record.get("_id").and_then(Value::as_str).is_none() {
        return Err("no fix run was queued".to_string());
    }

    if exception.is_fix_declined {
        if let Ok(exceptions_table) = table("TelemetryException") {
            let _ = service
                .update_one_by_id(
                    exceptions_table,
                    exception.id,
                    Map::from_iter([("aiFixDeclinedAt".to_string(), Value::Null)]),
                    None,
                    &InteractionProps::root(),
                )
                .await;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_ai::code_task::readiness::ReadinessCheck;

    #[test]
    fn describe_missing_readiness_lists_failed_check_titles() {
        let missing = Readiness {
            checks: vec![
                ReadinessCheck {
                    id: "llmProvider",
                    ok: false,
                    title: "AI provider configured".to_string(),
                    detail: String::new(),
                    blocker: None,
                },
                ReadinessCheck {
                    id: "repositoryResolved",
                    ok: true,
                    title: "Repository resolved".to_string(),
                    detail: String::new(),
                    blocker: None,
                },
                ReadinessCheck {
                    id: "agentAvailable",
                    ok: false,
                    title: "Runner online".to_string(),
                    detail: String::new(),
                    blocker: None,
                },
            ],
        };
        assert_eq!(
            describe_missing_readiness(&missing),
            "missing AI provider configured, Runner online"
        );
        let ready = Readiness { checks: vec![] };
        assert_eq!(
            describe_missing_readiness(&ready),
            "OneUptime AI is not ready to fix it"
        );
    }
}
