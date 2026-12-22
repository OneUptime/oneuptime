//! A group's fix, proven by its issues' own checks (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityIssueGroupFixProof.ts` and
//! `Types/DataSecurity/DataSecurityIssueGroupFix.ts` proof helpers at `9d77202ce4e`, `#10738`).
//!
//! Run after each grouping, for the project's group fixes made in the last
//! [`PROVE_APPLIED_WITHIN_DAYS`] days that are not proven yet.

use super::plan::ProposalKind;
use crate::data_security::issue_groups::issue_ids_of_task;
use crate::data_security::reconciler::status;
use crate::data_security::resolution::resolved;
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::js::is_js_uuid;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How long after it was made a group's fix is still looked at (`PROVE_APPLIED_WITHIN_DAYS`).
pub const PROVE_APPLIED_WITHIN_DAYS: i64 = 90;

/// The most group fixes one run looks at, newest first (`MAX_GROUP_FIXES_PROVEN_PER_RUN`).
pub const MAX_GROUP_FIXES_PROVEN_PER_RUN: i64 = 50;

/// The most issues one fix is proven by (`MAX_PROVING_ISSUES`).
const MAX_PROVING_ISSUES: usize = 500;

/// Where an applied group fix stands against the checks of the issues it fixed
/// (`IssueGroupFixProofStanding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofStanding {
    /// Every issue it fixed was closed by it: its check passed after the change.
    Proven,
    /// An issue it fixed is still open.
    Waiting,
    /// An issue it fixed was closed some other way.
    ClosedOtherwise,
    /// It fixed no issue: nothing to prove.
    NothingToProve,
}

/// One issue a group's fix fixed, as its proof reads it (`IssueGroupFixProofIssue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofIssue {
    /// Issue status (`Open`, `Resolved`, `Accepted`, `NotAnIssue`, `Deleted`, ...).
    pub status: Option<String>,
    /// Resolution kind (`FixedInInfrastructureCode`, `FixedFromHere`, ...).
    pub resolution: Option<String>,
    /// When it resolved.
    pub resolved_at: Option<DateTime<Utc>>,
    /// The code task of the pull request it was fixed in (`resolutionDetails.fix.taskId`).
    pub fix_task_id: Option<String>,
    /// The response action it was fixed from here by (`resolutionDetails.responseAction`).
    pub response_action: Option<String>,
    /// The action the proposal ran on this issue's store, when the proposal says.
    pub expected_action: Option<String>,
}

/// Result of inspecting one applied group fix (`GroupFixProof`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupFixProof {
    /// Standing against the checks of the issues it fixed.
    pub standing: ProofStanding,
    /// The issues the fix fixed, that its proof read.
    pub issue_ids: Vec<String>,
}

/// `isIssueClosedByGroupFix`: whether the fix itself closed this issue.
pub fn is_issue_closed_by_group_fix(
    kind: ProposalKind,
    task_id: Option<&str>,
    applied_at: Option<DateTime<Utc>>,
    issue: &ProofIssue,
) -> bool {
    if issue.status.as_deref() != Some(status::RESOLVED) {
        return false;
    }

    if kind == ProposalKind::FixIssueGroupInCode {
        let (Some(expected_task), Some(actual_task)) = (
            task_id.filter(|s| !s.is_empty()),
            issue.fix_task_id.as_deref().filter(|s| !s.is_empty()),
        ) else {
            return false;
        };
        return issue.resolution.as_deref() == Some(resolved::FIXED_IN_INFRASTRUCTURE_CODE)
            && actual_task.eq_ignore_ascii_case(expected_task);
    }

    if kind != ProposalKind::FixIssueGroupInCloud
        || issue.resolution.as_deref() != Some(resolved::FIXED_FROM_HERE)
    {
        return false;
    }

    if let Some(expected_action) = issue.expected_action.as_deref().filter(|s| !s.is_empty()) {
        if issue.response_action.as_deref() != Some(expected_action) {
            return false;
        }
    }

    match (applied_at, issue.resolved_at) {
        (Some(ran_at), Some(resolved_at)) => resolved_at >= ran_at,
        _ => true,
    }
}

/// `getIssueGroupFixProofStanding`.
pub fn proof_standing(
    kind: ProposalKind,
    task_id: Option<&str>,
    applied_at: Option<DateTime<Utc>>,
    issues: &[ProofIssue],
) -> ProofStanding {
    if issues.is_empty() {
        return ProofStanding::NothingToProve;
    }
    if issues
        .iter()
        .any(|issue| issue.status.as_deref() == Some(status::OPEN))
    {
        return ProofStanding::Waiting;
    }
    if issues
        .iter()
        .all(|issue| is_issue_closed_by_group_fix(kind, task_id, applied_at, issue))
    {
        ProofStanding::Proven
    } else {
        ProofStanding::ClosedOtherwise
    }
}

fn read_ids(value: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| is_js_uuid(id))
        .map(str::to_lowercase)
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// `DataSecurityIssueGroupFixProof.readExpectedActions`: the action each issue's store took, by
/// issue id.
pub fn read_expected_actions(plan: Option<&Value>) -> HashMap<String, String> {
    let mut expected = HashMap::new();
    let Some(plan) = plan else {
        return expected;
    };
    if let Some(actions) = plan
        .get("actions")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        for entry in actions {
            let Some(action) = entry.get("action").and_then(Value::as_str) else {
                continue;
            };
            for issue_id in read_ids(entry.get("issueIds")) {
                expected.insert(issue_id, action.to_string());
            }
        }
        return expected;
    }
    if let Some(action) = plan.get("action").and_then(Value::as_str) {
        for issue_id in read_ids(plan.get("issueIds")) {
            expected.insert(issue_id, action.to_string());
        }
    }
    expected
}

struct StoredProposal {
    id: Uuid,
    kind: ProposalKind,
    plan: Option<Value>,
    result: Option<Value>,
    applied_at: Option<DateTime<Utc>>,
    group_id: Option<Uuid>,
}

async fn read_issues(
    pool: &PgPool,
    project_id: Uuid,
    issue_ids: &[String],
) -> Result<Vec<(String, ProofIssue)>, sqlx::Error> {
    let capped = &issue_ids[..issue_ids.len().min(MAX_PROVING_ISSUES)];
    if capped.is_empty() {
        return Ok(Vec::new());
    }
    let uuids: Vec<Uuid> = capped
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "status", "resolution", "resolutionDetails", "resolvedAt"
           FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&uuids)
    .fetch_all(pool)
    .await?;

    let mut by_id: HashMap<String, ProofIssue> = HashMap::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let status_val: Option<String> = row.try_get("status")?;
        let resolution: Option<String> = row.try_get("resolution")?;
        let details: Option<Value> = row.try_get("resolutionDetails")?;
        let resolved_at: Option<DateTime<Utc>> = row.try_get("resolvedAt")?;
        let fix_task_id = details
            .as_ref()
            .and_then(|d| d.get("fix"))
            .and_then(|f| f.get("taskId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let response_action = details
            .as_ref()
            .and_then(|d| d.get("responseAction"))
            .and_then(Value::as_str)
            .map(str::to_string);
        by_id.insert(
            id.to_string(),
            ProofIssue {
                status: status_val,
                resolution,
                resolved_at,
                fix_task_id,
                response_action,
                expected_action: None,
            },
        );
    }

    Ok(capped
        .iter()
        .map(|id| {
            let issue = by_id.remove(id).unwrap_or(ProofIssue {
                status: Some("Deleted".to_string()),
                resolution: None,
                resolved_at: None,
                fix_task_id: None,
                response_action: None,
                expected_action: None,
            });
            (id.clone(), issue)
        })
        .collect())
}

async fn read_issues_of_listed_stores(
    pool: &PgPool,
    project_id: Uuid,
    proposal: &StoredProposal,
) -> Result<Vec<String>, sqlx::Error> {
    let store_ids: Vec<Uuid> = read_ids(proposal.plan.as_ref().and_then(|p| p.get("storeIds")))
        .into_iter()
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    let Some(group_id) = proposal.group_id.filter(|_| !store_ids.is_empty()) else {
        return Ok(Vec::new());
    };
    let rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2
             AND "dataStoreId" = ANY($3) AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(group_id)
    .bind(&store_ids)
    .bind(i64::try_from(MAX_PROVING_ISSUES).unwrap_or(500))
    .fetch_all(pool)
    .await?;
    let mut seen = HashSet::new();
    Ok(rows
        .into_iter()
        .map(|id| id.to_string())
        .filter(|id| seen.insert(id.clone()))
        .collect())
}

async fn read_proposal_proof(
    pool: &PgPool,
    project_id: Uuid,
    proposal: &StoredProposal,
) -> Result<GroupFixProof, sqlx::Error> {
    match proposal.kind {
        ProposalKind::FixIssueGroupInCode => {
            let Some(ai_run_id) = proposal
                .result
                .as_ref()
                .and_then(|r| r.get("aiRunId"))
                .and_then(Value::as_str)
                .filter(|id| is_js_uuid(id))
                .and_then(|id| Uuid::parse_str(id).ok())
            else {
                return Ok(GroupFixProof {
                    standing: ProofStanding::NothingToProve,
                    issue_ids: Vec::new(),
                });
            };
            // Verify task belongs to this project and resolve first turn.
            let run: Option<(Uuid, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
                r#"SELECT "_id", "projectId", "codeTaskId" FROM "AIRun"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ai_run_id)
            .fetch_optional(pool)
            .await?;
            let Some((run_id, Some(run_project), code_task_id)) = run else {
                return Ok(GroupFixProof {
                    standing: ProofStanding::NothingToProve,
                    issue_ids: Vec::new(),
                });
            };
            if run_project != project_id {
                return Ok(GroupFixProof {
                    standing: ProofStanding::NothingToProve,
                    issue_ids: Vec::new(),
                });
            }
            let root_task_id = code_task_id.unwrap_or(run_id);
            let issue_ids: Vec<String> = issue_ids_of_task(pool, ai_run_id)
                .await?
                .into_iter()
                .map(|id| id.to_lowercase())
                .collect();
            let issues: Vec<ProofIssue> = read_issues(pool, project_id, &issue_ids)
                .await?
                .into_iter()
                .map(|(_, issue)| issue)
                .collect();
            let task_str = root_task_id.to_string();
            Ok(GroupFixProof {
                standing: proof_standing(
                    ProposalKind::FixIssueGroupInCode,
                    Some(&task_str),
                    None,
                    &issues,
                ),
                issue_ids,
            })
        }
        ProposalKind::FixIssueGroupInCloud => {
            let changed_field = proposal
                .result
                .as_ref()
                .and_then(|r| r.get("changedIssueIds"));
            let issue_ids = if changed_field.is_some_and(Value::is_array) {
                read_ids(changed_field)
            } else {
                read_issues_of_listed_stores(pool, project_id, proposal).await?
            };
            let expected = read_expected_actions(proposal.plan.as_ref());
            let issues: Vec<ProofIssue> = read_issues(pool, project_id, &issue_ids)
                .await?
                .into_iter()
                .map(|(id, mut issue)| {
                    if let Some(action) = expected.get(&id) {
                        issue.expected_action = Some(action.clone());
                    }
                    issue
                })
                .collect();
            Ok(GroupFixProof {
                standing: proof_standing(
                    ProposalKind::FixIssueGroupInCloud,
                    None,
                    proposal.applied_at,
                    &issues,
                ),
                issue_ids,
            })
        }
        _ => Ok(GroupFixProof {
            standing: ProofStanding::NothingToProve,
            issue_ids: Vec::new(),
        }),
    }
}

/// `DataSecurityAiProposalService.markGroupFixProven`: stamps `verifiedAt` atomically on one
/// applied, not-yet-verified group fix proposal.
async fn mark_group_fix_proven(
    pool: &PgPool,
    proposal_id: Uuid,
    at: DateTime<Utc>,
) -> Result<usize, sqlx::Error> {
    let result = sqlx::query(
        r#"UPDATE "DataSecurityAiProposal"
           SET "verifiedAt" = $2, "updatedAt" = now()
           WHERE "_id" = $1
             AND "kind" IN ('FixIssueGroupInCode', 'FixIssueGroupInCloud')
             AND "status" IN ('Applied', 'AppliedWithoutAsking')
             AND "verifiedAt" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(proposal_id)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(usize::try_from(result.rows_affected()).unwrap_or(0))
}

/// `DataSecurityIssueGroupFixProof.proveForProject`: checks every unverified applied group fix
/// made within [`PROVE_APPLIED_WITHIN_DAYS`] days and marks proven ones verified. Never throws.
pub async fn prove_for_project(pool: &PgPool, project_id: Uuid, now: DateTime<Utc>) -> usize {
    let cutoff = now - Duration::days(PROVE_APPLIED_WITHIN_DAYS);
    let rows = match sqlx::query(
        r#"SELECT "_id", "kind", "plan", "result", "appliedAt", "dataSecurityIssueGroupId"
           FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1
             AND "kind" IN ('FixIssueGroupInCode', 'FixIssueGroupInCloud')
             AND "status" IN ('Applied', 'AppliedWithoutAsking')
             AND "verifiedAt" IS NULL
             AND "appliedAt" >= $2
             AND "deletedAt" IS NULL
           ORDER BY "appliedAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(cutoff)
    .bind(MAX_GROUP_FIXES_PROVEN_PER_RUN)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not prove the group fixes of project {project_id}: {error}"
            );
            return 0;
        }
    };

    let mut proven = 0usize;
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(kind_raw) = row.try_get::<String, _>("kind") else {
            continue;
        };
        let Some(kind) = ProposalKind::parse(&kind_raw) else {
            continue;
        };
        let proposal = StoredProposal {
            id,
            kind,
            plan: row.try_get("plan").ok().flatten(),
            result: row.try_get("result").ok().flatten(),
            applied_at: row.try_get("appliedAt").ok().flatten(),
            group_id: row.try_get("dataSecurityIssueGroupId").ok().flatten(),
        };
        match read_proposal_proof(pool, project_id, &proposal).await {
            Ok(proof) if proof.standing == ProofStanding::Proven => {
                match mark_group_fix_proven(pool, proposal.id, now).await {
                    Ok(marked) => proven += marked,
                    Err(error) => tracing::error!(
                        "DataSecurity AI: could not mark group fix {} proven: {error}",
                        proposal.id
                    ),
                }
            }
            Ok(_) => {}
            Err(error) => tracing::error!(
                "DataSecurity AI: could not prove the group fix {} of project {project_id}: {error}",
                proposal.id
            ),
        }
    }
    proven
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn group_fix_proof_standing_checks_task_id_and_action_and_timestamps() {
        let ran_at = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .ok()
            .map(|d| d.with_timezone(&Utc));
        let later = DateTime::parse_from_rfc3339("2026-06-01T12:05:00Z")
            .ok()
            .map(|d| d.with_timezone(&Utc));
        let earlier = DateTime::parse_from_rfc3339("2026-06-01T11:55:00Z")
            .ok()
            .map(|d| d.with_timezone(&Utc));

        let code_issue = ProofIssue {
            status: Some("Resolved".to_string()),
            resolution: Some("FixedInInfrastructureCode".to_string()),
            resolved_at: later,
            fix_task_id: Some("TASK-1".to_string()),
            response_action: None,
            expected_action: None,
        };
        assert_eq!(
            proof_standing(
                ProposalKind::FixIssueGroupInCode,
                Some("task-1"),
                None,
                &[code_issue]
            ),
            ProofStanding::Proven
        );

        let cloud_ok = ProofIssue {
            status: Some("Resolved".to_string()),
            resolution: Some("FixedFromHere".to_string()),
            resolved_at: later,
            fix_task_id: None,
            response_action: Some("Block public access".to_string()),
            expected_action: Some("Block public access".to_string()),
        };
        assert_eq!(
            proof_standing(
                ProposalKind::FixIssueGroupInCloud,
                None,
                ran_at,
                std::slice::from_ref(&cloud_ok)
            ),
            ProofStanding::Proven
        );
        // Resolved before the approval ran -> ClosedOtherwise.
        let cloud_before = ProofIssue {
            resolved_at: earlier,
            ..cloud_ok.clone()
        };
        assert_eq!(
            proof_standing(
                ProposalKind::FixIssueGroupInCloud,
                None,
                ran_at,
                &[cloud_before]
            ),
            ProofStanding::ClosedOtherwise
        );
        // Wrong action -> ClosedOtherwise.
        let cloud_wrong_action = ProofIssue {
            response_action: Some("Turn on versioning".to_string()),
            ..cloud_ok
        };
        assert_eq!(
            proof_standing(
                ProposalKind::FixIssueGroupInCloud,
                None,
                ran_at,
                &[cloud_wrong_action]
            ),
            ProofStanding::ClosedOtherwise
        );
        // Empty -> NothingToProve.
        assert_eq!(
            proof_standing(ProposalKind::FixIssueGroupInCloud, None, ran_at, &[]),
            ProofStanding::NothingToProve
        );
    }

    #[test]
    fn read_expected_actions_handles_multi_action_and_legacy_plans() {
        let i1 = Uuid::new_v4().to_string();
        let i2 = Uuid::new_v4().to_string();
        let multi = json!({
            "actions": [
                { "action": "Turn on versioning", "issueIds": [i1] },
                { "action": "Turn on soft delete", "issueIds": [i2] }
            ]
        });
        let map = read_expected_actions(Some(&multi));
        assert_eq!(map.get(&i1).map(String::as_str), Some("Turn on versioning"));
        assert_eq!(
            map.get(&i2).map(String::as_str),
            Some("Turn on soft delete")
        );

        let legacy = json!({ "action": "Block public access", "issueIds": [i1] });
        let map = read_expected_actions(Some(&legacy));
        assert_eq!(
            map.get(&i1).map(String::as_str),
            Some("Block public access")
        );
    }
}
