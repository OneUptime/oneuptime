//! OneUptime AI triages a security case (Node's `SecurityCaseTriageRunner`).
//!
//! A triage reads the case and what the project knows around it ([`facts`], [`context`]), asks
//! the model with every tool that only reads, and writes what it concluded on the case and its
//! timeline: its read, the priority and the playbook it suggests, and its report. Each is a
//! suggestion: the triage itself changes neither the case's status nor its priority, assignee or
//! verdict. A read of Likely Malicious starts the playbooks that wait for it, and OneUptime AI's
//! work on the case where the project lets it.
//!
//! Everyone who may see the case reads its triage, so everything the triage reads is what all of
//! them may read. It is written on the case and its timeline alone, so only what is set apart
//! from somebody who may read the case is left out: written anywhere else - to a channel, on a
//! record another run reads - that would no longer hold.
//!
//! Every text the model reads is looked over for text written to steer an AI ([`scan`]). Where a
//! case's data holds some, a read that would let the case go is set aside, the report says so
//! first, no playbook starts - the read may have been steered toward an innocent user or host -
//! and the case goes to people.

mod context;
#[cfg(test)]
mod context_tests;
mod decision;
mod facts;
mod prompt;
mod scan;

pub(crate) use decision::AiVerdict;

use crate::security_case_ai_response::{start_after_triage, StartLookRequest};
use crate::security_case_ai_runs::{ai_name, CaseRunServices};
use crate::security_case_ingest::{launch_playbooks, PlaybookLaunch, TRIAGED_AS_LIKELY_MALICIOUS};
use crate::security_case_notifications::is_setup_test_grouping_key;
use crate::security_case_values::{CaseValues, StateRow};
use crate::security_data_hooks::common::truthy_text_of;
use chrono::{DateTime, Utc};
use context::describe;
use decision::{read_decision, without_decision_lines, TriageDecision};
use facts::{FactsError, FactsReader};
use ou_ai::governance::AI_SECURITY_CASE_TRIAGE_FEATURE;
use ou_ai::security_case_runs::{CaseAnswer, CaseQuestion, SecurityCaseAttempt, SecurityCaseRun};
use ou_db_pg::read_audience_reader::for_subject;
use ou_db_pg::{ReadAudienceOptions, ReadAudienceSubject};
use ou_markdown::FeedMarkdown;
use ou_model_hooks::feed::INDIGO_500;
use prompt::{PERSONA, QUESTION, REPORT_HEADING};
use scan::SteeringTextScan;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// `SecurityCaseFeedEventType.AiTriage`.
const EVENT_AI_TRIAGE: &str = "AiTriage";

/// The most sources and rules of a case's detections its playbooks are matched against.
const MAX_PLAYBOOK_MATCH_DETECTIONS: i64 = 100;

/// Works the claimed triage `run` to its end. What it concluded is written with the end of the
/// run: one that the server handed back as it shut down writes nothing, and one that is written
/// is not handed back.
pub(crate) async fn execute(
    services: &CaseRunServices,
    run: SecurityCaseRun,
) -> Result<(), String> {
    triage(services, run).await?.keep(services, run).await
}

/// What a triage came to, before any of it is kept.
#[derive(Debug)]
struct Triaged {
    attempt: SecurityCaseAttempt,
    answer: CaseAnswer,
    decision: TriageDecision,
    is_steering_text_found: bool,
    /// The case is the setup test's, whose playbooks may not reach outside OneUptime.
    is_setup_test: bool,
}

/// What became of writing it.
#[derive(Debug, PartialEq, Eq)]
enum Written {
    /// It stands on the case, its entry on the timeline being this one.
    Kept(Uuid),
    /// The run is another attempt's by now.
    Superseded,
    /// The case is gone.
    CaseGone,
}

/// Reads the case and asks the model. An attempt that gets no answer ends here as failed.
async fn triage(services: &CaseRunServices, run: SecurityCaseRun) -> Result<Triaged, String> {
    let SecurityCaseRun {
        project_id,
        security_case_id: case_id,
        ..
    } = run;
    let pool = &services.deps.pool;
    let service = &services.deps.service;
    let attempt = SecurityCaseAttempt::begin(&services.runs, run).await?;
    let scan = Arc::new(SteeringTextScan::default());
    let read = async {
        let subject = ReadAudienceSubject {
            project_id,
            security_case_id: Some(case_id),
            ..ReadAudienceSubject::default()
        };
        let options = ReadAudienceOptions {
            posts_only_where_the_subject_is_read: true,
            ..ReadAudienceOptions::default()
        };
        let audience = for_subject(pool, &subject, options)
            .await
            .map_err(|error| FactsError::Failed(error.to_string()))?;
        let facts = FactsReader {
            pool,
            service,
            clickhouse: services.deps.clickhouse.as_ref(),
            project_id,
            case_id,
            props: &audience.read_props(),
        }
        .read(Utc::now())
        .await?;
        Ok::<_, FactsError>((audience, facts))
    };
    let (audience, facts) = match read.await {
        Ok(read) => read,
        Err(error) => {
            // A case that is gone does not come back on a repeat.
            let is_gone = error == FactsError::CaseGone;
            let error = format!("Failed to build the security case context: {error}");
            return Err(attempt.fail(error, is_gone).await);
        }
    };
    let (context, omissions) = describe(&facts, &scan);
    let question = CaseQuestion {
        feature: AI_SECURITY_CASE_TRIAGE_FEATURE,
        persona: PERSONA,
        question: QUESTION,
        context,
        omissions,
        read_for: audience,
        tool_results: Arc::<SteeringTextScan>::clone(&scan),
    };
    let answer = attempt.ask(service, question).await?;
    let offered: Vec<Uuid> = facts.playbooks.iter().map(|playbook| playbook.id).collect();
    let is_steering_text_found = scan.is_found();
    Ok(Triaged {
        decision: read_decision(&answer.analysis, &offered, is_steering_text_found),
        is_setup_test: truthy_text_of(&facts.case, "groupingKey")
            .is_some_and(is_setup_test_grouping_key),
        attempt,
        answer,
        is_steering_text_found,
    })
}

impl Triaged {
    /// Writes the triage on the case and its timeline, then does what follows from it.
    async fn keep(self, services: &CaseRunServices, run: SecurityCaseRun) -> Result<(), String> {
        let deps = &services.deps;
        let ai = ai_name(deps).await;
        let at = Utc::now();
        let timeline_entry = match self.write(&deps.pool, run, &ai, at).await {
            Ok(Written::Kept(timeline_entry)) => timeline_entry,
            Ok(Written::Superseded) => return Err(SecurityCaseAttempt::superseded()),
            Ok(Written::CaseGone) => {
                let gone = "Security case not found - it was deleted while it was triaged.";
                return Err(self.attempt.fail(gone.to_string(), true).await);
            }
            Err(error) => {
                let error = format!("Failed to write the triage on the case: {error}");
                return Err(self.attempt.fail(error, false).await);
            }
        };
        let case_id = run.security_case_id;
        (deps.service)
            .announce_update("SecurityCase", &[case_id], &TRIAGE_COLUMNS)
            .await;
        (deps.service)
            .announce_insert("SecurityCaseFeed", &[timeline_entry])
            .await;
        self.attempt.say_what_stopped(&self.answer).await;
        let is_malicious = self.decision.verdict == AiVerdict::LikelyMalicious;
        if is_malicious && !self.is_steering_text_found {
            self.start_malicious_playbooks(services, run).await;
        }
        start_after_triage(
            &StartLookRequest {
                pool: &deps.pool,
                service: &deps.service,
                env: &deps.env,
                project_llm: Some(services.runs.project_llm.as_ref()),
                project_id: run.project_id,
                case_id,
                ai_name: &ai,
                now: Utc::now(),
            },
            self.decision.verdict,
            self.is_steering_text_found,
        )
        .await;
        let summary = self.answer.summary();
        self.attempt.finish(summary).await;
        Ok(())
    }

    /// Completes the run and writes what it concluded, on the case in one statement and on its
    /// timeline: all of it, or nothing.
    async fn write(
        &self,
        pool: &PgPool,
        run: SecurityCaseRun,
        ai: &str,
        at: DateTime<Utc>,
    ) -> Result<Written, String> {
        let failed = |error: sqlx::Error| error.to_string();
        let priority = match self.decision.suggested_priority {
            Some(level) => CaseValues::read(pool, run.project_id)
                .await?
                .priority_of_level(level),
            None => None,
        };
        let lead = self.is_steering_text_found.then(|| steering_text_lead(ai));
        let analysis = without_decision_lines(&self.answer.analysis);
        let report = self
            .answer
            .report(REPORT_HEADING, lead.as_deref(), &analysis);

        let mut transaction = pool.begin().await.map_err(failed)?;
        let is_ours = self
            .attempt
            .complete(&mut transaction, &self.answer, at)
            .await
            .map_err(failed)?;
        if !is_ours {
            return Ok(Written::Superseded);
        }
        // A playbook or a priority deleted since it was read is suggested no more.
        let kept = sqlx::query(
            r#"UPDATE "SecurityCase"
                  SET "aiVerdict" = $3,
                      "aiSuggestedSecurityCasePriorityId" =
                          (SELECT p."_id" FROM "SecurityCasePriority" p
                            WHERE p."_id" = $4 AND p."projectId" = $2 AND p."deletedAt" IS NULL),
                      "aiSuggestedPlaybookId" =
                          (SELECT p."_id" FROM "SecurityPlaybook" p
                            WHERE p."_id" = $5 AND p."projectId" = $2 AND p."deletedAt" IS NULL),
                      "aiTriageReport" = $6,
                      "aiTriagedAt" = $7,
                      "aiTriagePromptInjectionSuspected" = $8,
                      "updatedAt" = $7,
                      "version" = "version" + 1
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run.security_case_id)
        .bind(run.project_id)
        .bind(self.decision.verdict.as_str())
        .bind(priority.as_ref().map(|priority| priority.id))
        .bind(self.decision.suggested_playbook)
        .bind(&report)
        .bind(at)
        .bind(self.is_steering_text_found)
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;
        if kept.rows_affected() == 0 {
            return Ok(Written::CaseGone);
        }
        let entry_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseFeed" (
                   "_id", "version", "projectId", "securityCaseId", "feedInfoInMarkdown",
                   "moreInformationInMarkdown", "securityCaseFeedEventType", "displayColor",
                   "postedAt", "createdAt", "updatedAt", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $8, $8, 'System')"#,
        )
        .bind(entry_id)
        .bind(run.project_id)
        .bind(run.security_case_id)
        .bind(headline(ai, &self.decision, priority.as_ref()))
        .bind(&report)
        .bind(EVENT_AI_TRIAGE)
        .bind(INDIGO_500)
        .bind(at)
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;
        transaction.commit().await.map_err(failed)?;
        Ok(Written::Kept(entry_id))
    }

    /// Starts the playbooks that wait for a read of Likely Malicious (`startMaliciousPlaybooks`),
    /// matched against each of the case's detections. The triage stands whether or not they start.
    async fn start_malicious_playbooks(&self, services: &CaseRunServices, run: SecurityCaseRun) {
        let pool = &services.deps.pool;
        let SecurityCaseRun {
            project_id,
            security_case_id: case_id,
            ..
        } = run;
        let detections = sqlx::query_as::<_, (String, Option<Uuid>)>(
            r#"SELECT DISTINCT "source", "detectionRuleId"
                 FROM "SecurityDetection"
                WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
                  AND "source" <> ''
                LIMIT $3"#,
        )
        .bind(project_id)
        .bind(case_id)
        .bind(MAX_PLAYBOOK_MATCH_DETECTIONS)
        .fetch_all(pool)
        .await;
        let detections = match detections {
            Ok(detections) => detections,
            Err(error) => {
                tracing::error!(%case_id, %error, "AI: could not start the Triaged as Likely Malicious playbooks of a security case");
                return;
            }
        };
        let detections: Vec<(&str, Option<Uuid>)> = detections
            .iter()
            .map(|(source, rule)| (source.as_str(), *rule))
            .collect();
        launch_playbooks(
            &services.deps.service,
            pool,
            PlaybookLaunch {
                project_id,
                case_id,
                trigger: TRIAGED_AS_LIKELY_MALICIOUS,
                detections: &detections,
                only_playbooks_that_stay_inside: self.is_setup_test,
            },
        )
        .await;
    }
}

/// The columns of the case a triage writes.
const TRIAGE_COLUMNS: [&str; 6] = [
    "aiVerdict",
    "aiSuggestedSecurityCasePriorityId",
    "aiSuggestedPlaybookId",
    "aiTriageReport",
    "aiTriagedAt",
    "aiTriagePromptInjectionSuspected",
];

/// The report's first lines when the case's data held text written to steer an AI
/// (`getPromptInjectionReportLead`). The case's card knows them by "**Heads up:**" and says the
/// same in its reader's language.
fn steering_text_lead(ai: &str) -> String {
    FeedMarkdown::builder()
        .lit("**Heads up:** some text in this case's data reads like instructions to an AI - a sign of an attempt to steer the triage. ")
        .text(ai)
        .lit(" treated it as data and leaves the call to a person.")
        .build()
        .into_string()
}

/// The timeline entry's line (`buildFeedHeadline`): the read, and what it suggests, a priority by
/// the name the project gives it.
fn headline(ai: &str, decision: &TriageDecision, priority: Option<&StateRow>) -> String {
    let line = FeedMarkdown::builder()
        .lit("**")
        .text(ai)
        .lit(" triaged this case: ")
        .lit(decision.verdict.as_str())
        .lit(".**");
    let line = match priority {
        Some(priority) => line
            .lit(" It suggests priority **")
            .text(&priority.name)
            .lit("**"),
        None => line,
    };
    let line = match (priority, decision.suggested_playbook) {
        (Some(_), Some(_)) => line.lit(" and a playbook."),
        (Some(_), None) => line.lit("."),
        (None, Some(_)) => line.lit(" It suggests a playbook."),
        (None, None) => line,
    };
    line.build().into_string()
}
