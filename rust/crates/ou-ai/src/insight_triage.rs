//! The triage of an AI insight (Node's `InsightTriage` and `InsightTriageRunner`, #14462): a
//! run nobody waits for reads what a detector found, says what it most likely comes from and
//! what to do first, and ends with a verdict - a fault in the code, a wrong input, a check
//! doing its job, the environment, or unknown.
//!
//! - It runs on the investigation queue, behind the investigations a paged person waits for
//!   ([`crate::run_queue`]), and only reads this project's telemetry and records.
//! - Its report and its verdict are kept on the insight, and the verdict on the exception the
//!   insight is about. An expected refusal's exception is archived when the project asked so.
//! - What it finds to be expected is only noted from then on
//!   ([`crate::insight_scan::attention`]).
//! - A triage that did not finish is tried again from the insight's page.
//! - It is told who owns the finding's files, as their repository's CODEOWNERS file says, and
//!   the insight keeps them.
//!
//! - A new one starts by itself: for what AI Insights looks for, and for what a telemetry
//!   product's own AI looks for, as that product's AI rules say ([`start_waiting_triages`]) -
//!   and whenever the pull request the product's rules open on their own waits for its verdict.
//!
//! The pull requests that wait for the verdict open on their own once it is in: a product's
//! ([`crate::code_fix::telemetry_ai_routing`]) and AI Insights' own code faults'
//! ([`crate::code_fix::insight_fix_routing`]), on the scan after it.

mod prompt;

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_code_host::allowance::EVERY_CODE_REPOSITORY;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::ai_rules::{
    telemetry_rules, telemetry_work, InvestigationAllowance, RuleFix, RuleService, TelemetryRule,
};
use crate::code_task::file_owners::{owners_of_files, FileOwners, OwnersAsk, TRIAGE_WAITS};
use crate::code_task::normalize_path;
use crate::code_task::present::utf16_prefix;
use crate::code_task::stack_repository::{candidate_paths, merge_candidate_paths};
use crate::insight_scan::about::{kind_in_words, SERVICE};
use crate::insight_scan::attention::{is_only_noted, is_worked_on, set_aside};
use crate::insight_scan::impact_priority::{compare_impact_priority, score_persisted_insight};
use crate::insight_scan::turns::{turn_of_finding, StillFound};
use crate::investigation_card::{database, AiRunRefusal, CardError, AI_OFF};
use crate::investigation_engine::formatted_date;
use crate::investigation_report::{did_not_finish, TERMINAL_RUN_STATUSES};
use crate::investigation_start::InvestigationStarter;
use crate::pipelines::{accessible_insight, authenticate_user, AiState};
use crate::redaction::ToolResultSerializer;
use crate::run_queue::{send_to_workers, QueuedAiRun, INSUFFICIENT_AI_BALANCE, PROVIDER_MISSING};
use crate::run_readers::RunReaders;
use crate::telemetry_ai::lanes::{FixVerdict, TelemetryAiLane};

use prompt::Framing;
pub(crate) use prompt::PERSONA;

/// The heading of a triage's report, as the insight's page knows it (`InvestigationReport.ts`).
pub(crate) const REPORT_HEADING: &str = "Insight Triage";

/// How much of each part of the stored evidence a triage reads (`MAX_RENDERED_EVIDENCE_CHARS`).
const MAX_RENDERED_EVIDENCE_CHARS: usize = 4_000;

/// How many of the insights that wait behind one its triage is told of.
const MAX_FOUND_WITH: i64 = 20;

/// The verdicts a triage may end with.
const VERDICTS: [&str; 5] = [
    "code-fault",
    "user-error",
    "expected-denial",
    "infrastructure",
    "unknown",
];

const INSIGHT_NOT_FOUND: AiRunRefusal = AiRunRefusal {
    code: "insight_not_found",
    message: "This AI insight no longer exists.",
};
const INSIGHT_TRIAGE_RUNNING: AiRunRefusal = AiRunRefusal {
    code: "insight_triage_running",
    message: "This insight is being triaged already.",
};
const TRIAGE_FINISHED: AiRunRefusal = AiRunRefusal {
    code: "triage_finished",
    message: "Only a triage that did not finish can be tried again.",
};
const INSIGHTS_OFF: AiRunRefusal = AiRunRefusal {
    code: "insights_off",
    message: "AI Insights is switched off for this project, so no insight is triaged. A Project Owner or Project Admin can turn on Watch telemetry for problems in AI → Insights → Settings.",
};
const NO_PROVIDER_TO_TRIAGE: AiRunRefusal = AiRunRefusal {
    code: "no_provider_to_triage",
    message: "This project has no LLM provider to triage with. Add one in Project Settings > AI > LLM Providers, then try again.",
};
const TRIAGE_NOT_QUEUED: AiRunRefusal = AiRunRefusal {
    code: "triage_not_queued",
    message: "The triage could not start: the project may have reached its daily AI limit, which resets at midnight UTC. Try again later.",
};
const TRIAGE_NOT_STARTED: AiRunRefusal = AiRunRefusal {
    code: "triage_not_started",
    message: "The triage could not start. Try again in a moment.",
};

/// A product of telemetry whose own AI works on the problems found in it
/// (`TELEMETRY_AI_LANES`), as its rules say.
struct Product {
    /// What its AI rules name it (`triggerEntityType`).
    trigger: &'static str,
    /// The column of its switch.
    switch: &'static str,
    insight_types: &'static [&'static str],
    /// Whether AI Insights works on them while its own switch is off.
    is_shared: bool,
}

const PRODUCTS: [Product; 6] = [
    Product {
        trigger: "Exception",
        switch: "enableExceptionInsights",
        insight_types: &["NewException", "ExceptionSpike"],
        is_shared: true,
    },
    Product {
        trigger: "Exception",
        switch: "enableExceptionInsights",
        insight_types: &["ExceptionMissingStackTrace"],
        is_shared: false,
    },
    Product {
        trigger: "Profile",
        switch: "enableProfileInsights",
        insight_types: &["ProfileHotspot"],
        is_shared: false,
    },
    Product {
        trigger: "Trace",
        switch: "enableTraceInsights",
        insight_types: &[
            "TraceSlowOperation",
            "TraceFailingOperation",
            "TraceMissingTracing",
        ],
        is_shared: false,
    },
    Product {
        trigger: "Log",
        switch: "enableLogInsights",
        insight_types: &["LogErrorPattern", "LogMissingLogging", "LogNoisyPattern"],
        is_shared: false,
    },
    Product {
        trigger: "Metric",
        switch: "enableMetricInsights",
        insight_types: &[
            "MetricHighCardinality",
            "MetricHistogramBuckets",
            "MetricMissingMetrics",
            "MetricMissingRequestMetrics",
        ],
        is_shared: false,
    },
];

/// Who works on an insight.
#[derive(Clone, Copy)]
enum WorkedOnBy {
    /// Its product's own AI, as the product's rules say.
    Product(&'static Product),
    /// AI Insights.
    AiInsights,
    /// Nobody: what looks for it is switched off.
    Nobody,
}

impl WorkedOnBy {
    /// Its name: each has places of its own for the triages it starts.
    fn name(self) -> Option<&'static str> {
        match self {
            Self::Product(product) => Some(product.trigger),
            Self::AiInsights => Some("AI Insights"),
            Self::Nobody => None,
        }
    }
}

/// A project's switches, as the triage reads them.
struct Switches(sqlx::postgres::PgRow);

impl Switches {
    async fn load(pool: &PgPool, project_id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        Ok(sqlx::query(
            r#"SELECT COALESCE("enableAi", TRUE) AS "enableAi", "enableAiInsights",
                      "enableProfileInsights", "enableTraceInsights", "enableExceptionInsights",
                      "enableLogInsights", "enableMetricInsights",
                      "enableAutomaticProfileRemediation", "enableAutomaticTraceRemediation",
                      "enableAutomaticExceptionRemediation", "enableAutomaticLogRemediation",
                      "enableAutomaticMetricRemediation"
                 FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await?
        .map(Self))
    }

    fn is_on(&self, switch: &str) -> Result<bool, sqlx::Error> {
        self.0.try_get(switch)
    }

    /// Whether the product working on an insight of this type opens its pull requests on its
    /// own: its insights switch and its fix switch both on (`isFixOn`).
    fn is_fix_on(&self, insight_type: &str) -> Result<bool, sqlx::Error> {
        let Some(lane) = TelemetryAiLane::of_insight_type(insight_type) else {
            return Ok(false);
        };
        let definition = lane.definition();
        Ok(self
            .0
            .try_get::<Option<bool>, _>(definition.insights_switch_column)?
            == Some(true)
            && self
                .0
                .try_get::<Option<bool>, _>(definition.fix_switch_column)?
                == Some(true))
    }

    /// Who works on an insight of this type (`getLaneWorkingOn`).
    fn who_works_on(&self, insight_type: &str) -> Result<WorkedOnBy, sqlx::Error> {
        let product = PRODUCTS
            .iter()
            .find(|product| product.insight_types.contains(&insight_type));
        Ok(match product {
            Some(product) if self.is_on(product.switch)? => WorkedOnBy::Product(product),
            Some(product) if !product.is_shared => WorkedOnBy::Nobody,
            _ if self.is_on("enableAiInsights")? => WorkedOnBy::AiInsights,
            _ => WorkedOnBy::Nobody,
        })
    }
}

/// Queues a triage of the insight (`enqueueInsightTriage`), one at a time, and links it to the
/// insight, whose page shows it. `Ok(Err)` is why none was queued.
async fn enqueue_insight_triage(
    starter: &InvestigationStarter<'_>,
    insight_id: Uuid,
    llm_provider_id: Option<Uuid>,
) -> Result<Result<Uuid, AiRunRefusal>, sqlx::Error> {
    let pool = starter.pool;
    let insight = sqlx::query(
        r#"SELECT "projectId", "insightType" FROM "AIInsight"
            WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .fetch_optional(pool)
    .await?;
    let Some(insight) = insight else {
        return Ok(Err(INSIGHT_NOT_FOUND));
    };
    let project_id: Uuid = insight.try_get("projectId")?;
    let Some(switches) = Switches::load(pool, project_id).await? else {
        return Ok(Err(INSIGHT_NOT_FOUND));
    };
    if !switches.is_on("enableAi")? {
        return Ok(Err(AI_OFF));
    }
    let insight_type: String = insight.try_get("insightType")?;
    if matches!(switches.who_works_on(&insight_type)?, WorkedOnBy::Nobody) {
        return Ok(Err(INSIGHTS_OFF));
    }
    if let Some(project_llm) = starter.project_llm {
        match project_llm
            .automatic_work_blocker(project_id, llm_provider_id)
            .await
        {
            Ok(Some(PROVIDER_MISSING)) => return Ok(Err(NO_PROVIDER_TO_TRIAGE)),
            // Credits are asked for by the call itself, which says so.
            Ok(None | Some(INSUFFICIENT_AI_BALANCE)) => {}
            Ok(Some(_)) => return Ok(Err(TRIAGE_NOT_QUEUED)),
            Err(error) => {
                tracing::error!(%insight_id, "AI insights: could not read what stops OneUptime AI: {error}");
                return Ok(Err(TRIAGE_NOT_STARTED));
            }
        }
        if project_llm
            .queueing_must_skip(project_id, None, None)
            .await
            .is_some()
        {
            return Ok(Err(TRIAGE_NOT_QUEUED));
        }
    }

    let mut tx = pool.begin().await?;
    // One at a time: whoever asks second finds the first one's run.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("ai-insight-triage:{insight_id}"))
        .execute(&mut *tx)
        .await?;
    let is_running: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun"
                WHERE "triggeredByAiInsightId" = $1 AND "runType" = 'Investigation'
                  AND status <> ALL($2) AND "deletedAt" IS NULL)"#,
    )
    .bind(insight_id)
    .bind(&TERMINAL_RUN_STATUSES[..])
    .fetch_one(&mut *tx)
    .await?;
    if is_running {
        return Ok(Err(INSIGHT_TRIAGE_RUNNING));
    }
    let run_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (
               "version", "projectId", "runType", "status", "attemptCount", "handedBackCount",
               "codeFixRecommendation", "triggeredByAiInsightId", "llmProviderId",
               "createdByActorType"
           )
           VALUES (1, $1, 'Investigation', 'Queued', 0, 0, 'NotRecommended', $2, $3, 'System')
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(insight_id)
    .bind(llm_provider_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        r#"UPDATE "AIInsight" SET "triageAiRunId" = $2, "updatedAt" = now(), "version" = "version" + 1
            WHERE "_id" = $1"#,
    )
    .bind(insight_id)
    .bind(run_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let run = QueuedAiRun {
        id: run_id,
        project_id,
        run_type: "Investigation".to_string(),
        insight_id: Some(insight_id),
        ..QueuedAiRun::default()
    };
    if let Err(error) = send_to_workers(pool, &run).await {
        tracing::error!(%run_id, "AI: could not send a run to the workers; the poller sends it again: {error}");
    }
    Ok(Ok(run_id))
}

/// How old an insight may be for its triage to be started by itself, in days.
const MAX_AGE_DAYS: i64 = 7;
/// How many triages of an insight may fail before only a person starts another.
const MAX_FAILED_TRIAGES: i64 = 3;
/// How many insights one statement reads.
const INSIGHTS_PER_PAGE: i64 = 50;
/// How many triages that started by themselves each product of a project, and AI Insights, may
/// have on their way at a time (`TELEMETRY_AI_MAX_PROBLEMS_PER_SWEEP`); the others follow as those
/// end. An insight that needs none now, or may have none, takes none of the places, nor does the
/// first triage of what AI Insights found: the scan that finds it starts it.
const MAX_TRIAGES_ON_THEIR_WAY: i64 = 50;

/// What the triage of an insight may use (`getTelemetryAiScope`). What a product's own AI works
/// on is triaged with the code repositories and the MCP servers that the matching rules of the
/// product allow, where they investigate it, and with the notes of those rules. What AI Insights
/// works on has no such rules: it is triaged with every connected repository, and no MCP server.
/// Nothing when the insight or the rules cannot be read: a rule might have kept something out.
pub(crate) async fn allowance_of_triage(
    pool: &PgPool,
    project_id: Uuid,
    insight_id: Uuid,
) -> InvestigationAllowance {
    let read = async {
        let Some(insight) = sqlx::query(
            r#"SELECT i."insightType", s."_id" AS "serviceId", s.name AS "serviceName",
                      ARRAY(SELECT "labelId" FROM "ServiceLabel" WHERE "serviceId" = s."_id") AS "labelIds"
                 FROM "AIInsight" i
                 LEFT JOIN "Service" s ON s."_id" = i."telemetryServiceId" AND s."projectId" = $1
                WHERE i."_id" = $2 AND i."projectId" = $1 AND i."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(insight_id)
        .fetch_optional(pool)
        .await?
        else {
            return Ok(InvestigationAllowance::nothing());
        };
        let Some(switches) = Switches::load(pool, project_id).await? else {
            return Ok(InvestigationAllowance::nothing());
        };
        let insight_type: String = insight.try_get("insightType")?;
        Ok::<_, sqlx::Error>(match switches.who_works_on(&insight_type)? {
            WorkedOnBy::Product(product) => {
                let rules = telemetry_rules(pool, project_id, product.trigger).await?;
                // What it fixes is no matter here: whether it does is asked when it does.
                telemetry_work(&rules, &RuleService::of_row(&insight)?, false).map_or_else(
                    InvestigationAllowance::nothing,
                    |work| InvestigationAllowance {
                        code_repositories: work.investigation_repositories,
                        mcp_servers: work.mcp_servers,
                        ai_context_rules: work.investigation_notes,
                    },
                )
            }
            WorkedOnBy::AiInsights => InvestigationAllowance {
                code_repositories: EVERY_CODE_REPOSITORY,
                ..InvestigationAllowance::nothing()
            },
            WorkedOnBy::Nobody => InvestigationAllowance::nothing(),
        })
    };
    read.await.unwrap_or_else(|error| {
        tracing::error!(%project_id, %insight_id, "AI insights: could not read which code repositories and MCP servers the AI rules allow; triaging without them: {error}");
        InvestigationAllowance::nothing()
    })
}

/// The insights of the project `$1` that OneUptime AI works on, not older than `$2`, that no
/// triage has finished.
fn untriaged() -> String {
    format!(
        r#"i."projectId" = $1 AND {}
              AND i."triageCompletedAt" IS NULL AND i."createdAt" >= $2 AND i."deletedAt" IS NULL"#,
        is_worked_on()
    )
}

/// The insights that one of those who work on them has no finished triage of.
struct Share {
    worker: WorkedOnBy,
    insight_types: Vec<String>,
    untriaged: i64,
    /// How many triages it may still start.
    places: i64,
}

/// The insights no triage has finished, by who works on them. Those that nobody works on are in
/// no share.
async fn untriaged_shares(
    pool: &PgPool,
    project_id: Uuid,
    switches: &Switches,
    now: DateTime<Utc>,
) -> Result<BTreeMap<&'static str, Share>, sqlx::Error> {
    let counts: Vec<(String, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT i."insightType"::text, COUNT(*), COUNT(*) FILTER (WHERE r.status::text <> ALL($3))
             FROM "AIInsight" i
             LEFT JOIN "AIRun" r ON r."_id" = i."triageAiRunId" AND r."deletedAt" IS NULL
            WHERE {}
            GROUP BY 1"#,
        untriaged()
    )))
    .bind(project_id)
    .bind(now - Duration::days(MAX_AGE_DAYS))
    .bind(&TERMINAL_RUN_STATUSES[..])
    .fetch_all(pool)
    .await?;
    let mut shares = BTreeMap::new();
    for (insight_type, untriaged, on_their_way) in counts {
        let worker = switches.who_works_on(&insight_type)?;
        let Some(name) = worker.name() else {
            continue;
        };
        let share = shares.entry(name).or_insert_with(|| Share {
            worker,
            insight_types: Vec::new(),
            untriaged: 0,
            places: MAX_TRIAGES_ON_THEIR_WAY,
        });
        share.insight_types.push(insight_type);
        share.untriaged += untriaged;
        share.places -= on_their_way;
    }
    Ok(shares)
}

/// A page of those of these types, the most severe first, after the first `offset`.
async fn untriaged_insights(
    pool: &PgPool,
    project_id: Uuid,
    insight_types: &[String],
    now: DateTime<Utc>,
    offset: i64,
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    let turn = turn_of_finding();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT i."_id", i."insightType", {turn} AS turn, i."firstSeenAt", i."lastSeenAt",
                  i."fingerprint", i."title", i."severity", i."occurrenceCount", i."evidence",
                  i."triageAiRunId" IS NOT NULL AS "isStarted", i."fixAiRunId" IS NOT NULL AS "hasFix",
                  EXISTS (SELECT 1 FROM "AIRun" r
                    WHERE r."_id" = i."triageAiRunId" AND r."deletedAt" IS NULL
                      AND r.status::text <> ALL($5)) AS "isOnItsWay",
                  (SELECT COUNT(*) FROM "AIRun" r
                    WHERE r."triggeredByAiInsightId" = i."_id" AND r."runType" = 'Investigation'
                      AND r.status IN ('Error', 'Cancelled', 'Stale')) AS "failed",
                  s."_id" AS "serviceId", s.name AS "serviceName",
                  ARRAY(SELECT "labelId" FROM "ServiceLabel" WHERE "serviceId" = s."_id") AS "labelIds"
             FROM "AIInsight" i
             LEFT JOIN "Service" s ON s."_id" = i."telemetryServiceId" AND s."projectId" = $1
            WHERE {} AND i."insightType"::text = ANY($6)
            ORDER BY array_position(ARRAY['Critical', 'High', 'Medium', 'Low'], i.severity::text) NULLS LAST,
                     i."occurrenceCount" DESC, i."lastSeenAt" DESC, i."_id"
            LIMIT $3 OFFSET $4"#,
        untriaged()
    )))
    .bind(project_id)
    .bind(now - Duration::days(MAX_AGE_DAYS))
    .bind(INSIGHTS_PER_PAGE)
    .bind(offset)
    .bind(&TERMINAL_RUN_STATUSES[..])
    .bind(insight_types)
    .fetch_all(pool)
    .await
}

/// Untriaged insights by their persisted business and user impact: in this order they are queued.
fn rank_by_impact(insights: &mut [sqlx::postgres::PgRow]) {
    insights.sort_by(|a, b| {
        let score_of = |row: &sqlx::postgres::PgRow| {
            let id = row.try_get::<Uuid, _>("_id").ok().map(|u| u.to_string());
            let fp = row
                .try_get::<Option<String>, _>("fingerprint")
                .ok()
                .flatten();
            let title = row.try_get::<Option<String>, _>("title").ok().flatten();
            let sev = row.try_get::<Option<String>, _>("severity").ok().flatten();
            let occ = row
                .try_get::<Option<i32>, _>("occurrenceCount")
                .ok()
                .flatten()
                .map(|c| f64::from(c.max(0)));
            let detected_ms = row
                .try_get::<Option<DateTime<Utc>>, _>("lastSeenAt")
                .ok()
                .flatten()
                .or_else(|| {
                    row.try_get::<Option<DateTime<Utc>>, _>("firstSeenAt")
                        .ok()
                        .flatten()
                })
                .map_or(0, |dt| dt.timestamp_millis());
            let evidence = row.try_get::<Option<Value>, _>("evidence").ok().flatten();
            score_persisted_insight(
                id.as_deref(),
                fp.as_deref(),
                title.as_deref(),
                sev.as_deref(),
                occ,
                detected_ms,
                evidence.as_ref(),
            )
        };
        compare_impact_priority(&score_of(a), &score_of(b))
    });
}

/// Starts the triages the project's open insights wait for, the most severe first
/// (`resweepUntriagedInsights`, `TelemetryAiRouting.sweepLane`). How many were queued.
/// - What a product's own AI works on is triaged once, while it is still found, as the rules
///   of the product say: all of it with no rule set up, else what a matching rule
///   investigates, after the rule's wait.
/// - What AI Insights works on is triaged until three triages failed.
/// - Each product, and AI Insights, has places of its own ([`MAX_TRIAGES_ON_THEIR_WAY`]).
pub async fn start_waiting_triages(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    still_found: &StillFound,
) -> Result<u64, sqlx::Error> {
    let pool = starter.pool;
    let Some(switches) = Switches::load(pool, project_id).await? else {
        return Ok(0);
    };
    if !switches.is_on("enableAi")? {
        return Ok(0);
    }
    let now = Utc::now();
    let mut queued = 0;
    for (name, share) in untriaged_shares(pool, project_id, &switches, now).await? {
        let look =
            start_triages_of(starter, project_id, &switches, still_found, now, &share).await?;
        queued += look.queued;
        if look.left > 0 {
            tracing::info!(%project_id, worker = name, left = look.left, "AI insights: as many triages are on their way as there may be at a time; a later look comes to the insights that are left");
        }
        if look.is_stopped {
            break;
        }
    }
    Ok(queued)
}

/// What a look at one share came to.
#[derive(Default)]
struct Look {
    queued: u64,
    /// How many insights it did not come to, for want of a place.
    left: i64,
    /// Whether something stops every triage of the project.
    is_stopped: bool,
}

/// Starts the triages that the insights of one share wait for.
async fn start_triages_of(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    switches: &Switches,
    still_found: &StillFound,
    now: DateTime<Utc>,
    share: &Share,
) -> Result<Look, sqlx::Error> {
    let pool = starter.pool;
    let is_ai_insights = matches!(share.worker, WorkedOnBy::AiInsights);
    let mut rules: HashMap<&'static str, Vec<TelemetryRule>> = HashMap::new();
    let mut look = Look::default();
    let mut places = share.places;
    let mut looked_at = 0;
    while places > 0 || is_ai_insights {
        let mut page =
            untriaged_insights(pool, project_id, &share.insight_types, now, looked_at).await?;
        let is_last = (page.len() as i64) < INSIGHTS_PER_PAGE;
        rank_by_impact(&mut page);
        for insight in page {
            let is_started: bool = insight.try_get("isStarted")?;
            let takes_a_place = is_started || !is_ai_insights;
            if !is_ai_insights && places <= 0 {
                break;
            }
            looked_at += 1;
            let insight_id: Uuid = insight.try_get("_id")?;
            if insight.try_get::<bool, _>("isOnItsWay")? {
                continue;
            }
            let insight_type: String = insight.try_get("insightType")?;
            let llm_provider_id = match share.worker {
                WorkedOnBy::Nobody => continue,
                WorkedOnBy::AiInsights => {
                    if insight.try_get::<i64, _>("failed")? >= MAX_FAILED_TRIAGES {
                        continue;
                    }
                    if takes_a_place && places <= 0 {
                        look.left += 1;
                        continue;
                    }
                    None
                }
                WorkedOnBy::Product(product) => {
                    let last_seen: DateTime<Utc> = insight.try_get("lastSeenAt")?;
                    let turn: Option<String> = insight.try_get("turn")?;
                    let is_found =
                        TelemetryAiLane::of_insight_type(&insight_type).is_some_and(|lane| {
                            last_seen >= still_found.since(lane, turn.as_deref(), now)
                        });
                    if is_started || !is_found {
                        continue;
                    }
                    let rules = match rules.entry(product.trigger) {
                        Entry::Occupied(read) => read.into_mut(),
                        Entry::Vacant(unread) => {
                            unread.insert(telemetry_rules(pool, project_id, product.trigger).await?)
                        }
                    };
                    let service = RuleService::of_row(&insight)?;
                    let Some(work) =
                        telemetry_work(rules, &service, switches.is_fix_on(&insight_type)?)
                    else {
                        continue;
                    };
                    let first_seen: DateTime<Utc> = insight.try_get("firstSeenAt")?;
                    let is_waiting =
                        now - first_seen < Duration::minutes(i64::from(work.wait_minutes));
                    // A pull request the rules open on their own that waits for the verdict has
                    // the problem investigated, whatever the rules say of investigating it.
                    let needs_verdict = work.fix == RuleFix::WithoutAsking
                        && !insight.try_get::<bool, _>("hasFix")?
                        && FixVerdict::of(&insight_type, false, None) != FixVerdict::NotNeeded;
                    if !(work.investigate || needs_verdict) || is_waiting {
                        continue;
                    }
                    work.llm_provider_id
                }
            };
            match enqueue_insight_triage(starter, insight_id, llm_provider_id).await? {
                Ok(_) => {
                    look.queued += 1;
                    places -= i64::from(takes_a_place);
                }
                // What stops one for the project stops the next one too.
                Err(refusal) if refusal != INSIGHT_TRIAGE_RUNNING => {
                    tracing::debug!(%project_id, %insight_id, "AI insights: no triage was started: {}", refusal.message);
                    look.is_stopped = true;
                    return Ok(look);
                }
                Err(_) => {}
            }
        }
        if is_last {
            break;
        }
    }
    if !is_ai_insights && places <= 0 {
        look.left = share.untriaged - looked_at;
    }
    Ok(look)
}

/// `POST /ai-insight/triage-try-again` (`InsightTriage.tryAgain`): the insight triaged again,
/// with the same LLM provider, after a triage that did not finish. Answers `{ runId }`.
pub(crate) async fn insight_triage_try_again(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    if let Some(products) = state.server_products() {
        products
            .assert_product_is_on(ProductKey::AIInsights)
            .await?;
    }
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    if let Some(props) = &caller {
        props.assert_credential_can_write()?;
    }
    let insight = accessible_insight(&state, caller.as_ref(), &body).await?;
    let failed = |error: sqlx::Error| {
        tracing::error!("AI insights: could not start a triage: {error}");
        CardError::from(TRIAGE_NOT_STARTED)
    };
    let (pool, _) = database(&state)?;
    let insight_id = Uuid::parse_str(&insight.id).map_err(|_| INSIGHT_NOT_FOUND)?;
    let last = sqlx::query(
        r#"SELECT r.status, r."llmProviderId" FROM "AIInsight" i
             JOIN "AIRun" r ON r."_id" = i."triageAiRunId" AND r."deletedAt" IS NULL
            WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .fetch_optional(&pool)
    .await
    .map_err(failed)?;
    let Some(last) = last else {
        return Err(TRIAGE_FINISHED.into());
    };
    let status: String = last.try_get("status").map_err(failed)?;
    if !TERMINAL_RUN_STATUSES.contains(&status.as_str()) {
        return Err(INSIGHT_TRIAGE_RUNNING.into());
    }
    if !did_not_finish(&status) {
        return Err(TRIAGE_FINISHED.into());
    }
    let llm_provider_id: Option<Uuid> = last.try_get("llmProviderId").map_err(failed)?;
    let starter = InvestigationStarter {
        pool: &pool,
        project_llm: state.project_llm.as_deref(),
        server_products: None,
    };
    let run_id = enqueue_insight_triage(&starter, insight_id, llm_provider_id)
        .await
        .map_err(failed)??;
    Ok(Json(json!({ "runId": run_id.to_string() })))
}

/// The finding a triage reads, with who owns its files, or `None` when the insight is gone.
/// `readers` are everyone who may read the insight.
pub(crate) async fn insight_summary(
    readers: &RunReaders,
    insight_id: Uuid,
) -> Result<Option<(String, Option<FileOwners>)>, sqlx::Error> {
    let Some(insight) = sqlx::query(
        r#"SELECT "insightType", "title", "severity", "serviceName", "telemetryServiceId",
                  "resourceType", "metricName", "traceId", "firstSeenAt", "lastSeenAt",
                  "occurrenceCount", "detailMarkdown", "evidence", "telemetryExceptionId"
             FROM "AIInsight" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(readers.audience().project_id)
    .fetch_optional(readers.pool())
    .await?
    else {
        return Ok(None);
    };
    let finding = Finding {
        insight_type: insight.try_get("insightType")?,
        title: insight.try_get("title")?,
        severity: insight.try_get("severity")?,
        service_name: insight.try_get("serviceName")?,
        telemetry_service_id: insight.try_get("telemetryServiceId")?,
        resource_type: insight.try_get("resourceType")?,
        metric_name: insight.try_get("metricName")?,
        trace_id: insight.try_get("traceId")?,
        first_seen_at: insight.try_get("firstSeenAt")?,
        last_seen_at: insight.try_get("lastSeenAt")?,
        occurrence_count: insight.try_get("occurrenceCount")?,
        detail: insight.try_get("detailMarkdown")?,
        evidence: insight.try_get("evidence")?,
        telemetry_exception_id: insight.try_get("telemetryExceptionId")?,
        found_with: found_with(readers, insight_id).await?,
    };
    let owners = owners_of(readers, &finding).await;
    let question = question_of(&finding, owners.as_ref());
    Ok(Some((question, owners)))
}

/// The titles of what waits behind an insight in the same place, the oldest first: whoever may
/// read the one may read these.
async fn found_with(readers: &RunReaders, insight_id: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT waits."title" FROM "AIInsight" first
             JOIN "AIInsight" waits ON waits."projectId" = first."projectId"
              AND waits."evidence" ->> 'relatedTo' = first."_id"::text
              AND COALESCE(waits."telemetryServiceId", waits."resourceId")
                    = COALESCE(first."telemetryServiceId", first."resourceId")
            WHERE first."_id" = $1 AND first."projectId" = $2
              AND waits."status" = 'Detected' AND waits."deletedAt" IS NULL
            ORDER BY waits."firstSeenAt", waits."_id" LIMIT $3"#,
    )
    .bind(insight_id)
    .bind(readers.audience().project_id)
    .bind(MAX_FOUND_WITH)
    .fetch_all(readers.pool())
    .await
}

/// Who owns the files of a finding (`CodeOwnersTriageContext.resolveForInsight`), by the
/// repositories that all `readers` may read and the AI rules allow.
async fn owners_of(readers: &RunReaders, finding: &Finding) -> Option<FileOwners> {
    let repositories = readers.repositories()?;
    let evidence = finding.evidence.as_ref().unwrap_or(&Value::Null);
    let mut paths = files_of_evidence(evidence);
    // An insight filed before an exception's own frames were kept with it names none: they are
    // in the stack trace of the exception.
    if paths.is_empty() && evidence.pointer("/exception/ownCodeFrames").is_none() {
        let id = finding.telemetry_exception_id?;
        paths = candidate_paths(&stack_trace_of(readers, id).await?);
    }
    let props = readers.audience().read_props();
    // A host or a cluster may be called like a service, whose repository is not its own.
    let service_name = finding
        .telemetry_service_id
        .and(finding.service_name.as_deref());
    let ask = OwnersAsk {
        project_id: readers.audience().project_id,
        paths: &paths,
        service_name,
        props: &props,
        within: TRIAGE_WAITS,
    };
    owners_of_files(&repositories, ask).await
}

/// The stack trace of the exception `id`, when all `readers` may read it.
async fn stack_trace_of(readers: &RunReaders, id: Uuid) -> Option<String> {
    let query = Map::from_iter([("_id".to_string(), json!(id.to_string()))]);
    let found = readers
        .find("TelemetryException", query, &["stackTrace"], 1)
        .await;
    match found {
        Ok(rows) => rows
            .first()
            .and_then(|row| row.get("stackTrace")?.as_str())
            .map(str::to_string),
        Err(error) => {
            tracing::debug!(exception_id = %id, "AI insights: could not read the exception of an insight: {error}");
            None
        }
    }
}

/// The files the evidence of a finding names, the likeliest first
/// (`extractCandidatePathsFromInsight`): an exception's own frames, a profile's function, then
/// the code of a trace, of a slow operation and of a log, with the errors of the first and last.
fn files_of_evidence(evidence: &Value) -> Vec<String> {
    let text = |at: &str| evidence.pointer(at).and_then(Value::as_str);
    let listed = |at: &str, name: &str| -> Vec<String> {
        let entries = evidence.pointer(at).and_then(Value::as_array);
        entries
            .into_iter()
            .flatten()
            .filter_map(|entry| normalize_path(entry.get(name)?.as_str()?))
            .collect()
    };
    let thrown = |at: &str| text(at).map(candidate_paths).unwrap_or_default();
    let files = [
        listed("/exception/ownCodeFrames", "fileName"),
        text("/profile/fileName")
            .and_then(normalize_path)
            .into_iter()
            .collect(),
        listed("/trace/codeLocations", "filePath"),
        thrown("/trace/error/stackTrace"),
        listed("/latency/codeLocations", "filePath"),
        listed("/log/codeLocations", "filePath"),
        thrown("/log/error/stackTrace"),
    ];
    merge_candidate_paths(&files.concat(), &[])
}

/// An insight, as far as its triage reads it.
struct Finding {
    insight_type: Option<String>,
    title: Option<String>,
    severity: Option<String>,
    /// What it was found in, by name.
    service_name: Option<String>,
    /// The service that is, if it is one.
    telemetry_service_id: Option<Uuid>,
    /// The kind of what it is about, by its table: none on an insight of before kinds were kept.
    resource_type: Option<String>,
    metric_name: Option<String>,
    trace_id: Option<String>,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    occurrence_count: i32,
    detail: Option<String>,
    evidence: Option<Value>,
    /// The exception it is about.
    telemetry_exception_id: Option<Uuid>,
    /// The titles of what is taken for the same cause.
    found_with: Vec<String>,
}

/// What a triage is asked about a finding whose files `owners` own (`buildInsightSummary`). A
/// detector quotes the messages of exceptions and logs, so secrets and personal data are taken
/// out.
fn question_of(finding: &Finding, owners: Option<&FileOwners>) -> String {
    fn said(value: &Option<String>) -> Option<&str> {
        value.as_deref().filter(|value| !value.is_empty())
    }
    let mut lines = vec![
        Framing::of(finding.insight_type.as_deref()).told(),
        String::new(),
        "# Insight finding".to_string(),
    ];
    for (label, value) in [
        ("Finding type", &finding.insight_type),
        ("Title", &finding.title),
        ("Severity", &finding.severity),
    ] {
        lines.push(format!("{label}: {}", said(value).unwrap_or("N/A")));
    }
    let attributed = match finding.resource_type.as_deref() {
        None | Some(SERVICE) => "Attributed service".to_string(),
        Some(kind) => format!("Attributed {}", kind_in_words(kind)),
    };
    for (label, value) in [
        (attributed.as_str(), &finding.service_name),
        ("Metric", &finding.metric_name),
        ("Representative trace id", &finding.trace_id),
    ] {
        if let Some(value) = said(value) {
            lines.push(format!("{label}: {value}"));
        }
    }
    lines.push(format!(
        "First seen: {}",
        formatted_date(finding.first_seen_at)
    ));
    lines.push(format!(
        "Last seen: {}",
        formatted_date(finding.last_seen_at)
    ));
    if finding.occurrence_count != 0 {
        lines.push(format!("Times detected: {}", finding.occurrence_count));
    }
    if let Some(detail) = said(&finding.detail) {
        lines.push(String::new());
        lines.push("## Detector's evidence (deterministic, computed at detect time)".to_string());
        lines.push(detail.to_string());
    }
    if !finding.found_with.is_empty() {
        lines.push(String::new());
        lines.push("## Found together with it, most likely of the same cause".to_string());
        lines.extend(finding.found_with.iter().map(|title| format!("- {title}")));
    }
    let evidence = evidence_lines(finding.evidence.as_ref());
    if !evidence.is_empty() {
        lines.push(String::new());
        lines.push("## Raw evidence values".to_string());
        lines.extend(evidence);
    }
    if let Some(owners) = owners {
        lines.push(String::new());
        lines.extend(owners.section(str::to_string));
    }
    ToolResultSerializer::redact(&lines.join("\n")).text
}

/// The parts of the stored evidence a triage reads, in this order (`renderEvidence`).
const EVIDENCE_PARTS: [&str; 19] = [
    "exception",
    "logSpike",
    "latency",
    "metricDrift",
    "dataDrift",
    "deployRegression",
    "featureFlagRegression",
    "profile",
    "trace",
    "exceptionStackTrace",
    "log",
    "metric",
    "llmBadAnswer",
    "llmToolLoop",
    "llmCostRegression",
    "rumFrustration",
    "rumWebVitals",
    "productFunnel",
    "codeOwners",
];

/// The stored evidence, a line for each part, its values as they are and each held to a length
/// (`renderEvidence`).
fn evidence_lines(evidence: Option<&Value>) -> Vec<String> {
    let Some(evidence) = evidence else {
        return Vec::new();
    };
    EVIDENCE_PARTS
        .into_iter()
        .filter_map(|part| {
            let value = evidence.get(part).filter(|value| !value.is_null())?;
            let rendered = value.to_string();
            let shown = utf16_prefix(&rendered, MAX_RENDERED_EVIDENCE_CHARS);
            let cut = if shown.len() < rendered.len() {
                "\u{2026} (truncated)"
            } else {
                ""
            };
            Some(format!("- {part}: {shown}{cut}"))
        })
        .collect()
}

/// The verdict a triage's report ends with (`parseClassification`): the last line that says
/// one, whatever stars it is set in; `unknown` without one.
fn verdict_of(report: &str) -> &'static str {
    let unset = |text: &str| -> String {
        text.trim_start_matches(|c: char| c.is_whitespace() || c == '*')
            .to_string()
    };
    report
        .lines()
        .filter_map(|line| {
            let line = unset(line).to_lowercase();
            let value = unset(line.strip_prefix("classification")?);
            let value = unset(value.strip_prefix([':', '='])?);
            VERDICTS.into_iter().find(|verdict| {
                value.strip_prefix(verdict).is_some_and(|rest| {
                    !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                })
            })
        })
        .next_back()
        .unwrap_or("unknown")
}

/// Keeps a triage on its insight: `posted`, the report with who wrote it and what it is based
/// on, and the verdict `report` ends with - on the exception the insight is about too
/// (`postAnalysis`, `actOnClassification`). A class someone gave the exception, or its service
/// declared, outranks the verdict. The insight keeps `owners`, who own its files, with what
/// its detector found.
pub(crate) async fn keep_triage(
    pool: &PgPool,
    service: Option<&PgService>,
    insight_id: Uuid,
    report: &str,
    posted: &str,
    owners: Option<&FileOwners>,
) -> Result<(), sqlx::Error> {
    let verdict = verdict_of(report);
    let insight = sqlx::query(
        r#"UPDATE "AIInsight"
              SET "triageSummaryMarkdown" = $2, "triageCompletedAt" = now(),
                  classification = $3, "updatedAt" = now(), "version" = "version" + 1,
                  evidence = CASE WHEN $4::jsonb IS NULL THEN evidence
                                  ELSE COALESCE(evidence, '{}'::jsonb)
                                       || jsonb_build_object('codeOwners', $4::jsonb) END
            WHERE "_id" = $1 AND "deletedAt" IS NULL
        RETURNING "projectId", "telemetryExceptionId", severity,
                  "humanVerdictAt" IS NOT NULL AS "answered",
                  status NOT IN ('Resolved', 'Dismissed') AS "isOpen""#,
    )
    .bind(insight_id)
    .bind(posted)
    .bind(verdict)
    .bind(owners.map(FileOwners::to_evidence))
    .fetch_optional(pool)
    .await?;
    let Some(insight) = insight else {
        return Ok(());
    };
    let severity: String = insight.try_get("severity")?;
    if is_only_noted(&severity, Some(verdict), insight.try_get("answered")?) {
        set_aside(pool, insight_id).await?;
    }
    let exception_id: Option<Uuid> = insight.try_get("telemetryExceptionId")?;
    let Some(exception_id) = exception_id else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "TelemetryException"
              SET "aiClassification" = $2,
                  "errorClass" = CASE WHEN "errorClassSource" = 'default' THEN $2 ELSE "errorClass" END,
                  "errorClassSource" = CASE WHEN "errorClassSource" = 'default' THEN 'ai' ELSE "errorClassSource" END,
                  "updatedAt" = now(), "version" = "version" + 1
            WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(exception_id)
    .bind(verdict)
    .execute(pool)
    .await?;
    if verdict == "expected-denial" && insight.try_get::<bool, _>("isOpen")? {
        let project_id: Uuid = insight.try_get("projectId")?;
        let archives: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "autoArchiveNonActionableExceptions" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
        if archives.flatten() == Some(true) {
            archive(service, project_id, exception_id).await;
        }
    }
    Ok(())
}

/// Archives an exception as OneUptime's own change: its activity and the audit log say so, and
/// what counts its occurrences reads it again. One archived already is left as it is.
async fn archive(service: Option<&PgService>, project_id: Uuid, exception_id: Uuid) {
    let (Some(service), Some(table)) = (service, find_table("TelemetryException")) else {
        tracing::error!(%exception_id, "AI insights: an exception could not be archived: the triage has no service to write it with");
        return;
    };
    let shown = Map::from_iter([
        ("_id".to_string(), json!(exception_id)),
        ("projectId".to_string(), json!(project_id)),
        ("isArchived".to_string(), json!(false)),
    ]);
    let archived = Map::from_iter([("isArchived".to_string(), json!(true))]);
    let root = InteractionProps::root();
    if let Err(error) = service.update_one_by(table, shown, archived, &root).await {
        tracing::error!(%exception_id, %error, "AI insights: an exception could not be archived");
    }
}

#[cfg(test)]
mod repositories_tests;

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    fn expired_session() -> Finding {
        let at = |hour, minute| {
            Utc.with_ymd_and_hms(2026, 10, 5, hour, minute, 5)
                .single()
                .unwrap_or_default()
        };
        let password = ["hunter2", "hunter2"].concat();
        Finding {
            insight_type: Some("NewException".to_string()),
            title: Some("New exception: Session expired".to_string()),
            severity: Some("High".to_string()),
            service_name: Some("gateway".to_string()),
            telemetry_service_id: None,
            resource_type: None,
            metric_name: Some("http.server.request.duration".to_string()),
            trace_id: Some("0af7651916cd43dd8448eb211c80319c".to_string()),
            first_seen_at: at(3, 4),
            last_seen_at: at(14, 9),
            occurrence_count: 2,
            detail: Some(format!(
                "Seen 12 times in an hour.\n\nLast message: login of ada@example.com failed, password={password}"
            )),
            evidence: Some(json!({
                "exception": { "count": 12, "message": "Session of ada@example.com expired" },
                "impactPriority": { "score": 3 },
                "relatedTo": "5229aaaa-0000-4000-8000-000000000002",
                "trace": null,
            })),
            telemetry_exception_id: None,
            found_with: vec![
                "Failing operation: POST /session".to_string(),
                "Error in logs: no session for ada@example.com".to_string(),
            ],
        }
    }

    #[test]
    fn a_finding_is_asked_about_as_its_kind_with_what_its_detector_measured() {
        let told = Framing::of(Some("NewException")).told();
        assert_eq!(
            question_of(&expired_session(), None),
            format!(
                "{told}

# Insight finding
Finding type: NewException
Title: New exception: Session expired
Severity: High
Attributed service: gateway
Metric: http.server.request.duration
Representative trace id: 0af7651916cd43dd8448eb211c80319c
First seen: Oct 5, 2026, 03:04 UTC
Last seen: Oct 5, 2026, 14:09 UTC
Times detected: 2

## Detector's evidence (deterministic, computed at detect time)
Seen 12 times in an hour.

Last message: login of [redacted-email] failed, password=[redacted]

## Found together with it, most likely of the same cause
- Failing operation: POST /session
- Error in logs: no session for [redacted-email]

## Raw evidence values
- exception: {{\"count\":12,\"message\":\"Session of [redacted-email] expired\"}}"
            )
        );
    }

    #[test]
    fn a_finding_in_a_cluster_is_asked_about_as_the_clusters() {
        for (kind, told) in [
            ("Service", "\nAttributed service: gateway\n"),
            ("ProxmoxCluster", "\nAttributed Proxmox Cluster: gateway\n"),
        ] {
            let finding = Finding {
                resource_type: Some(kind.to_string()),
                ..expired_session()
            };
            let question = question_of(&finding, None);
            assert!(question.contains(told), "{question}");
        }
    }

    #[test]
    fn the_files_of_a_finding_are_those_its_evidence_names() {
        for (evidence, files) in [
            // A library's frame is none of the project's files.
            (
                json!({ "exception": { "ownCodeFrames": [
                    { "functionName": "chargeCard", "fileName": "/app/src/payments/charge.ts" },
                    { "functionName": "handle", "fileName": "/app/node_modules/express/index.js" },
                ] } }),
                &["src/payments/charge.ts"][..],
            ),
            (
                json!({ "profile": { "fileName": "/usr/src/app/src/billing/invoice.ts" } }),
                &["src/billing/invoice.ts"],
            ),
            (
                json!({ "trace": {
                    "codeLocations": [{ "filePath": "/app/src/orders/submit.ts", "lineNumber": 18 }],
                    "error": { "stackTrace": "Error: boom\n    at validate (/app/src/orders/validate.ts:9:4)\n    at submit (/app/src/orders/submit.ts:18:2)" },
                } }),
                &["src/orders/submit.ts", "src/orders/validate.ts"],
            ),
            (
                json!({
                    "latency": { "codeLocations": [{ "filePath": "src/list.ts" }] },
                    "log": {
                        "codeLocations": [{ "filePath": "src/log.ts" }],
                        "error": { "stackTrace": "Error: x\n    at y (/app/src/y.ts:1:1)" },
                    },
                }),
                &["src/list.ts", "src/log.ts", "src/y.ts"],
            ),
            (json!({ "exception": { "count": 12 } }), &[]),
            (Value::Null, &[]),
        ] {
            assert_eq!(files_of_evidence(&evidence), files, "{evidence}");
        }
    }

    #[test]
    fn each_part_of_the_evidence_is_held_to_a_length() {
        let long = "x".repeat(MAX_RENDERED_EVIDENCE_CHARS);
        let evidence = json!({ "log": { "message": long }, "exception": { "count": 12 } });
        let lines = evidence_lines(Some(&evidence));
        assert_eq!(lines[0], r#"- exception: {"count":12}"#);
        assert!(lines[1].starts_with(r#"- log: {"message":"xxx"#));
        assert!(lines[1].ends_with("x\u{2026} (truncated)"));
        assert_eq!(
            lines[1].chars().count(),
            "- log: ".len() + MAX_RENDERED_EVIDENCE_CHARS + "\u{2026} (truncated)".chars().count()
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(evidence_lines(None), Vec::<String>::new());
    }

    #[test]
    fn the_last_verdict_of_a_report_counts() {
        for (report, verdict) in [
            (
                "It timed out.\nClassification: infrastructure",
                "infrastructure",
            ),
            ("**Classification:** code-fault", "code-fault"),
            (
                "Classification: unknown at first.\n  * Classification = User-Error.",
                "user-error",
            ),
            ("The classification: code-fault", "unknown"),
            ("Classification: code-faulty", "unknown"),
            ("", "unknown"),
        ] {
            assert_eq!(verdict_of(report), verdict, "{report}");
        }
    }
}
