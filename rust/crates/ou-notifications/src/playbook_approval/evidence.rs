//! The evidence behind a step that waits for approval, read in one place for its message in a
//! chat, its email and its card in the mobile app (`SecurityPlaybookApprovalReader.getEvidence`):
//! how far the requests behind the case got, what threat intel knows of what the case is about,
//! that nothing the step acts on is protected and, for a block, that the addresses are none of
//! the project's own. What cannot be read is left out and logged: an approval never says more
//! than OneUptime knows.

use std::collections::HashSet;

use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::{acts_on_entities, proposed_values, ApprovalEvidence, PlaybookApprovalEvidenceReader};

/// How many of the case's detections are read for how far their requests got.
const DETECTIONS_LIMIT: i64 = 100;
/// How many values one line names.
const VALUES_LIMIT: usize = 10;

/// The step an approval asks about, as far as its evidence goes.
#[derive(Debug, Clone, Copy)]
pub struct EvidenceOf<'a> {
    pub project_id: Uuid,
    pub case_id: Uuid,
    /// What the step does (`Block Address`, `Suspend Okta User`, ...).
    pub action: &'a str,
    /// The step's targets, as its result stores them.
    pub targets: &'a [Value],
    /// Who and what the case is about (`SecurityCase.entities`).
    pub case_entities: Option<&'a Value>,
}

/// The evidence behind the step, in the order it is said. Without a `reader`, what threat intel
/// knows and whose an address is stay unsaid.
pub async fn read_approval_evidence(
    pool: &PgPool,
    reader: Option<&dyn PlaybookApprovalEvidenceReader>,
    of: &EvidenceOf<'_>,
) -> Vec<ApprovalEvidence> {
    let mut evidence = Vec::new();
    evidence.extend(requests_behind(pool, of).await);
    if let Some(reader) = reader {
        let asked = entities_not_said_to_be_known(of);
        if !asked.is_empty() {
            let known = reader
                .threat_intel_values(of.project_id, &asked, VALUES_LIMIT)
                .await;
            if !known.is_empty() {
                evidence.push(ApprovalEvidence::ThreatIntel(known));
            }
        }
    }
    let acts_on_some = of
        .targets
        .iter()
        .any(|target| text_of(target, "state") != Some("Protected"));
    if acts_on_entities(of.action) && acts_on_some {
        evidence.push(ApprovalEvidence::NotProtected);
    }
    if let Some(reader) = reader.filter(|_| of.action == "Block Address") {
        let proposed: Vec<String> = proposed_values(of.targets)
            .into_iter()
            .map(str::to_owned)
            .collect();
        if !proposed.is_empty() {
            let not_own = reader
                .not_own_addresses(of.project_id, &proposed, VALUES_LIMIT)
                .await;
            if !not_own.is_empty() {
                evidence.push(ApprovalEvidence::NotOwnAddress(not_own));
            }
        }
    }
    evidence
}

/// How far the requests behind the case got, as its detections kept them when they fired
/// (`readRequestOutcomes`); none when no request was followed.
async fn requests_behind(pool: &PgPool, of: &EvidenceOf<'_>) -> Option<ApprovalEvidence> {
    let kept = sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT "matchedEvents" FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(of.project_id)
    .bind(of.case_id)
    .bind(DETECTIONS_LIMIT)
    .fetch_all(pool)
    .await;
    let kept = match kept {
        Ok(kept) => kept,
        Err(error) => {
            tracing::error!(
                project_id = %of.project_id,
                security_case_id = %of.case_id,
                error = %error,
                "SecurityPlaybookApprovalReader: could not read the requests behind a case"
            );
            return None;
        }
    };
    let outcomes: Vec<&Map<String, Value>> = kept
        .iter()
        .flatten()
        .filter_map(|matched| matched.get("outcomes")?.as_object())
        .collect();
    let count = |outcome: SecurityEventRequestOutcome| -> u64 {
        outcomes
            .iter()
            .filter_map(|counts| counts.get(outcome.as_str()))
            .map(whole_count)
            .fold(0, u64::saturating_add)
    };
    let rejected = count(SecurityEventRequestOutcome::Rejected);
    let reached_app = count(SecurityEventRequestOutcome::ReachedApp);
    let errored = count(SecurityEventRequestOutcome::Errored);
    let reached_database = count(SecurityEventRequestOutcome::ReachedDatabase);
    [rejected, reached_app, errored, reached_database]
        .iter()
        .any(|count| *count > 0)
        .then_some(ApprovalEvidence::Requests {
            rejected,
            reached_app,
            errored,
            reached_database,
        })
}

/// A count as a detection keeps it, without what is after its point: 0 for one below it, and for
/// what is no number.
fn whole_count(count: &Value) -> u64 {
    count
        .as_u64()
        .or_else(|| {
            count
                .as_f64()
                .filter(|count| *count > 0.0)
                .map(|count| count as u64)
        })
        .unwrap_or(0)
}

/// Who and what the case is about, each once, without the targets whose reason says already that
/// threat intel knows them.
fn entities_not_said_to_be_known(of: &EvidenceOf<'_>) -> Vec<String> {
    let mut said: HashSet<String> = of
        .targets
        .iter()
        .filter(|target| text_of(target, "reason") == Some("Threat Intel"))
        .filter_map(|target| text_of(target, "value"))
        .map(|value| value.trim().to_lowercase())
        .collect();
    of.case_entities
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entity| text_of(entity, "value"))
        .map(str::trim)
        .filter(|value| !value.is_empty() && said.insert(value.to_lowercase()))
        .map(str::to_owned)
        .collect()
}

fn text_of<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
    value.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;

    use super::*;

    /// Knows every value of threat intel's, and no address as the project's own.
    #[derive(Debug)]
    struct KnowsAll;

    #[async_trait]
    impl PlaybookApprovalEvidenceReader for KnowsAll {
        async fn threat_intel_values(
            &self,
            _project_id: Uuid,
            entity_values: &[String],
            limit: usize,
        ) -> Vec<String> {
            entity_values.iter().take(limit).cloned().collect()
        }

        async fn not_own_addresses(
            &self,
            _project_id: Uuid,
            proposed_values: &[String],
            limit: usize,
        ) -> Vec<String> {
            proposed_values.iter().take(limit).cloned().collect()
        }
    }

    /// The database does not answer, so nothing is said of the requests. The rest is: who and
    /// what the case is about once each, without a target threat intel gave the reason for; that
    /// nothing is protected, unless all of it is; and whose the addresses are of a block alone.
    #[tokio::test]
    async fn what_cannot_be_read_is_left_out_and_the_rest_is_said() -> Result<(), sqlx::Error> {
        let pool = PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/unused")?;
        pool.close().await;
        let entities = json!([
            { "value": "203.0.113.5" },
            { "value": " Mallory@example.com " },
            { "value": "mallory@example.com" },
            { "value": "" },
            { "type": "Host" }
        ]);
        let targets = [
            json!({ "value": "203.0.113.5", "reason": "Threat Intel", "state": "Proposed" }),
            json!({ "value": "198.51.100.1", "reason": "On the Case", "state": "Protected" }),
        ];
        let block = EvidenceOf {
            project_id: Uuid::from_u128(1),
            case_id: Uuid::from_u128(2),
            action: "Block Address",
            targets: &targets,
            case_entities: Some(&entities),
        };
        let known = ApprovalEvidence::ThreatIntel(vec!["Mallory@example.com".to_owned()]);
        assert_eq!(
            read_approval_evidence(&pool, Some(&KnowsAll), &block).await,
            [
                known.clone(),
                ApprovalEvidence::NotProtected,
                ApprovalEvidence::NotOwnAddress(vec!["203.0.113.5".to_owned()]),
            ]
        );
        let suspend = EvidenceOf {
            action: "Suspend Okta User",
            ..block
        };
        assert_eq!(
            read_approval_evidence(&pool, Some(&KnowsAll), &suspend).await,
            [known, ApprovalEvidence::NotProtected]
        );
        let all_protected = EvidenceOf {
            targets: &targets[1..],
            case_entities: None,
            ..block
        };
        assert!(
            read_approval_evidence(&pool, Some(&KnowsAll), &all_protected)
                .await
                .is_empty()
        );
        // Nobody to ask: what threat intel knows and whose an address is stay unsaid.
        assert_eq!(
            read_approval_evidence(&pool, None, &block).await,
            [ApprovalEvidence::NotProtected]
        );
        Ok(())
    }
}
