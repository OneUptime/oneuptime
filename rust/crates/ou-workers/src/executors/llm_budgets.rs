//! `Llm:EvaluateLlmCostBudgets`: each enabled LLM cost budget's spend so far in the UTC day,
//! from the LLM telemetry in its scope (Node's `LlmCostBudgetEvaluator`, #14466).
//!
//! A budget's scope is a service, a provider and a model, each optional. Its spend is what the
//! Usage tab counts for that scope:
//!
//! - the AI calls (GenAI spans), each model call counted once: the cost a wrapper (an agent
//!   run, a parent span) repeats of the calls inside it is left out (Node's
//!   `LlmCountedCallsSql`);
//! - the usage metrics (the GenAI cost metrics), read the way a counter counts: a delta series
//!   adds its points up, a cumulative one what it grew by, restarts included (Node's
//!   `LlmMetricUsageReader`).
//!
//! Each service is counted from the signal it sends: its AI calls when they report a cost,
//! else its usage metrics. So a coding tool that sends only metrics counts beside the apps
//! that send calls, and an app that sends both counts once (Node's `LlmUsageUtil.fold`).
//!
//! The spend is stamped on the budget (`currentDaySpendInUSD`, `spendLastEvaluatedAt`) for the
//! Budgets tab, and published as two gauges a Metrics monitor alerts on,
//! [`LLM_BUDGET_SPEND_METRIC_NAME`] and [`LLM_BUDGET_PERCENT_METRIC_NAME`].
//!
//! A budget that counts the connected provider accounts (`spendSource` `providers`) counts their
//! bill and nothing else (Node's `LlmProviderSpend`): the cost points the connections' reads keep
//! (`oneuptime.llm.provider.cost`, `ou_ai::llm_connections`), of its provider and model. A bill
//! names no service, so a service scope does not apply to it.

use std::collections::HashMap;

use chrono::{DateTime, Duration, NaiveTime, Utc};
use futures::stream::{self, StreamExt};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, generate_time_ordered_id,
    ChParamType, ClickHouseClient, ParamOptions, QuerySettings, Statement, TimeoutOverflowMode,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::catalog::JobExecutionResult;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{describe, ExecutorDeps};
use crate::executors::telemetry::{ensure_metric_type_catalog_entries, insert_derived_metric_rows};

/// The job's name.
pub const LLM_COST_BUDGETS_JOB_NAME: &str = "Llm:EvaluateLlmCostBudgets";

/// The gauge of a budget's spend so far in the UTC day, in USD.
pub const LLM_BUDGET_SPEND_METRIC_NAME: &str = "oneuptime.llm.budget.spend.usd";

/// The gauge of a budget's spend as a percent of its daily amount.
pub const LLM_BUDGET_PERCENT_METRIC_NAME: &str = "oneuptime.llm.budget.percent.used";

/// The budget's id, on both gauges: what a monitor filters by (it survives a rename).
pub const LLM_BUDGET_ID_ATTRIBUTE: &str = "oneuptime.llm.budget.id";
/// The budget's name, on both gauges, for charts.
pub const LLM_BUDGET_NAME_ATTRIBUTE: &str = "oneuptime.llm.budget.name";
/// The budget's provider scope, when it has one.
pub const LLM_BUDGET_PROVIDER_ATTRIBUTE: &str = "oneuptime.llm.budget.provider";
/// The budget's model scope, when it has one.
pub const LLM_BUDGET_MODEL_ATTRIBUTE: &str = "oneuptime.llm.budget.model";
/// The budget's service scope, when it has one.
pub const LLM_BUDGET_SERVICE_ID_ATTRIBUTE: &str = "oneuptime.llm.budget.service.id";

const LLM_BUDGET_SPEND_METRIC_DESCRIPTION: &str = "LLM spend accrued so far in the current UTC day for an LLM cost budget, in USD. One point per budget every 15 minutes; filter by the oneuptime.llm.budget.id attribute.";
const LLM_BUDGET_PERCENT_METRIC_DESCRIPTION: &str = "LLM spend as a percent of an LLM cost budget's daily limit. One point per budget every 15 minutes \u{2014} alert with a Metrics monitor (e.g. value >= 80) using a rolling window of 30 minutes, filtered by oneuptime.llm.budget.id.";

/// How long the gauges are kept, as the recording rules' derived metrics are.
const BUDGET_METRIC_RETENTION_IN_DAYS: i64 = 15;

/// How many budgets one read of the budget table returns.
const BUDGET_PAGE_SIZE: i64 = 1000;

/// How many projects a sweep evaluates at once (each is two ClickHouse reads).
const PROJECTS_AT_ONCE: usize = 4;

/// The most rows one usage read returns; one more says the read was cut.
pub const LLM_USAGE_MAX_ROWS: usize = 20_000;

/// How long before the day a call inside a wrapper may start (another machine's clock).
const LLM_CARRIER_WINDOW_BEFORE_MINUTES: i64 = 10;

/// How long after now a call inside a wrapper may start (a long run).
const LLM_CARRIER_WINDOW_AFTER_HOURS: i64 = 6;

/// What a budget counting the connected provider accounts has as `spendSource`.
pub const LLM_BUDGET_SPEND_SOURCE_PROVIDERS: &str = "providers";

/// What a connected provider account cost per UTC day, as the connections' reads keep it
/// (Node's `LLM_PROVIDER_COST_METRIC_NAME`).
pub const LLM_PROVIDER_COST_METRIC_NAME: &str = "oneuptime.llm.provider.cost";
/// The provider of a provider account's point (`LLM_PROVIDER_NAME_ATTRIBUTE`).
const LLM_PROVIDER_NAME_ATTRIBUTE: &str = "gen_ai.provider.name";
/// The model of a provider account's point (`LLM_PROVIDER_MODEL_ATTRIBUTE`).
const LLM_PROVIDER_MODEL_ATTRIBUTE: &str = "gen_ai.request.model";

/// The cost metrics in USD (Node's `LlmCostMetricNames`), as they are stored.
pub const LLM_USD_COST_METRIC_NAMES: &[&str] = &[
    "gen_ai.client.cost",
    "gen_ai.client.cost.usd",
    "gen_ai.usage.cost",
    "litellm_spend_metric",
    "litellm.cost.total",
    "claude_code.cost.usage",
    "cursor.cost.usage",
];

/// The cost metrics in millionths of a USD (Node's `LlmMicroUsdCostMetricNames`): Codex's.
pub const LLM_MICRO_USD_COST_METRIC_NAMES: &[&str] = &["codex.turn.cost_microusd"];

/// What one micro-USD is in USD.
pub const MICRO_USD_TO_USD: f64 = 0.000_001;

/// The attribute keys a metric point names its model under, the first one set counting
/// (Node's `LlmMetricModelAttributeKeys`).
pub const LLM_METRIC_MODEL_ATTRIBUTE_KEYS: &[&str] = &[
    "gen_ai.request.model",
    "model",
    "cursor.model.name",
    "resource.gen_ai.request.model",
    "resource.model",
    "resource.cursor.model.name",
];

/// A provider as the GenAI conventions name it, and the other spellings it is known by
/// (Node's `LlmProviders`).
struct LlmProviderDefinition {
    name: &'static str,
    title: &'static str,
    aliases: &'static [&'static str],
}

const LLM_PROVIDERS: &[LlmProviderDefinition] = &[
    LlmProviderDefinition {
        name: "openai",
        title: "OpenAI",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "azure.ai.openai",
        title: "Azure OpenAI",
        aliases: &[
            "az.ai.openai",
            "azure_openai",
            "azure-openai",
            "azure.openai",
            "azureopenai",
            "azure",
        ],
    },
    LlmProviderDefinition {
        name: "azure.ai.inference",
        title: "Azure AI Inference",
        aliases: &[
            "az.ai.inference",
            "azure_ai_inference",
            "azure-ai-inference",
        ],
    },
    LlmProviderDefinition {
        name: "anthropic",
        title: "Anthropic",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "aws.bedrock",
        title: "Amazon Bedrock",
        aliases: &["aws_bedrock", "aws-bedrock", "bedrock"],
    },
    LlmProviderDefinition {
        name: "gcp.vertex_ai",
        title: "Google Vertex AI",
        aliases: &["vertex_ai", "vertexai", "gcp.vertexai"],
    },
    LlmProviderDefinition {
        name: "gcp.gemini",
        title: "Gemini API",
        aliases: &["gemini"],
    },
    LlmProviderDefinition {
        name: "gcp.gen_ai",
        title: "Google Gen AI",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "cohere",
        title: "Cohere",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "deepseek",
        title: "DeepSeek",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "groq",
        title: "Groq",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "ibm.watsonx.ai",
        title: "IBM watsonx.ai",
        aliases: &["ibm_watsonx_ai", "watsonx"],
    },
    LlmProviderDefinition {
        name: "mistral_ai",
        title: "Mistral AI",
        aliases: &["mistralai", "mistral"],
    },
    LlmProviderDefinition {
        name: "perplexity",
        title: "Perplexity",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "x_ai",
        title: "xAI",
        aliases: &["xai"],
    },
    LlmProviderDefinition {
        name: "github",
        title: "GitHub",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "cursor",
        title: "Cursor",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "microsoft.copilot",
        title: "Microsoft 365 Copilot",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "openrouter",
        title: "OpenRouter",
        aliases: &[],
    },
    LlmProviderDefinition {
        name: "ollama",
        title: "Ollama",
        aliases: &[],
    },
];

/// The name the GenAI conventions give the provider `value` names, under any of its spellings;
/// the value itself, trimmed, when no provider is known by it (Node's `normalizeLlmProvider`
/// with no address).
pub fn llm_provider_name(value: &str) -> String {
    let trimmed = value.trim();
    let spelling = trimmed.to_lowercase();
    LLM_PROVIDERS
        .iter()
        .find(|known| known.name == spelling || known.aliases.contains(&spelling.as_str()))
        .map_or_else(|| trimmed.to_string(), |known| known.name.to_string())
}

/// Every value a provider can be stored under: its name, its aliases, its title and the
/// value as given; a value no provider is known by matches itself only (Node's
/// `getLlmProviderStoredValues`).
pub fn llm_provider_stored_values(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let spelling = trimmed.to_lowercase();
    let Some(definition) = LLM_PROVIDERS
        .iter()
        .find(|known| known.name == spelling || known.aliases.contains(&spelling.as_str()))
    else {
        return vec![trimmed.to_string()];
    };
    let mut values: Vec<String> = Vec::new();
    let spellings = std::iter::once(definition.name)
        .chain(definition.aliases.iter().copied())
        .chain([definition.title, trimmed]);
    for candidate in spellings {
        if !values.iter().any(|known| known == candidate) {
            values.push(candidate.to_string());
        }
    }
    values
}

/// An enabled budget, as the sweep reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmCostBudget {
    /// `_id`.
    pub id: Uuid,
    /// `projectId`.
    pub project_id: Uuid,
    /// `name`.
    pub name: String,
    /// `dailyBudgetInUSD`.
    pub daily_budget_in_usd: f64,
    /// `serviceId`: only this telemetry service's spend.
    pub service_id: Option<Uuid>,
    /// `llmSystem`: only this provider's, under any spelling.
    pub llm_system: Option<String>,
    /// `llmModel`: only this model's.
    pub llm_model: Option<String>,
    /// `spendSource`: `calls` (the telemetry) or `providers` (the provider accounts).
    pub spend_source: String,
    /// `spendLastEvaluatedAt`.
    pub spend_last_evaluated_at: Option<DateTime<Utc>>,
}

impl LlmCostBudget {
    /// Whether an evaluation stamps it: it has a daily amount (Node's `isEvaluable`).
    pub fn is_evaluable(&self) -> bool {
        self.daily_budget_in_usd != 0.0 && !self.daily_budget_in_usd.is_nan()
    }

    /// Whether it counts the connected provider accounts' bill.
    pub fn counts_provider_accounts(&self) -> bool {
        self.spend_source == LLM_BUDGET_SPEND_SOURCE_PROVIDERS
    }

    fn provider(&self) -> Option<&str> {
        self.llm_system
            .as_deref()
            .filter(|system| !system.is_empty())
    }

    fn model(&self) -> Option<&str> {
        self.llm_model.as_deref().filter(|model| !model.is_empty())
    }
}

/// The percent of the daily amount spent, to a hundredth; 0 when either is not a usable
/// number, as these values feed monitors (Node's `computePercentUsed`).
pub fn compute_percent_used(spend_in_usd: f64, daily_budget_in_usd: f64) -> f64 {
    if !daily_budget_in_usd.is_finite()
        || daily_budget_in_usd <= 0.0
        || !spend_in_usd.is_finite()
        || spend_in_usd < 0.0
    {
        return 0.0;
    }
    let percent = spend_in_usd / daily_budget_in_usd * 100.0;
    (percent * 100.0).round() / 100.0
}

/// The start of the UTC day `now` falls in.
pub fn utc_day_start(now: DateTime<Utc>) -> DateTime<Utc> {
    now.date_naive().and_time(NaiveTime::MIN).and_utc()
}

/// How long a project's budgets have waited: for ever when one of them was never evaluated
/// (which sorts first, and all such projects alike), else since their oldest evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum WaitingSince {
    Ever,
    Since(DateTime<Utc>),
}

/// The budgets by project, the project whose budget has waited longest first: one never
/// evaluated before any other, then the oldest evaluation, ties by the project's id. A sweep
/// cut short leaves the projects it did not reach first in line for the next. A project's
/// budgets keep their order (Node's `groupByProjectStalestFirst`).
pub fn group_by_project_stalest_first(budgets: Vec<LlmCostBudget>) -> Vec<Vec<LlmCostBudget>> {
    struct Waiting {
        project_id: Uuid,
        since: Option<WaitingSince>,
        budgets: Vec<LlmCostBudget>,
    }
    let mut projects: Vec<Waiting> = Vec::new();
    let mut index_of: HashMap<Uuid, usize> = HashMap::new();
    for budget in budgets {
        let index = *index_of.entry(budget.project_id).or_insert_with(|| {
            projects.push(Waiting {
                project_id: budget.project_id,
                since: None,
                budgets: Vec::new(),
            });
            projects.len() - 1
        });
        let Some(project) = projects.get_mut(index) else {
            continue;
        };
        let since = budget
            .spend_last_evaluated_at
            .map_or(WaitingSince::Ever, WaitingSince::Since);
        project.since = Some(project.since.map_or(since, |known| known.min(since)));
        project.budgets.push(budget);
    }
    projects.sort_by(|a, b| {
        a.since
            .cmp(&b.since)
            .then_with(|| a.project_id.to_string().cmp(&b.project_id.to_string()))
    });
    projects
        .into_iter()
        .map(|project| project.budgets)
        .collect()
}

/// A project's AI calls of one service, provider and model, as stored (`''` for none).
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetScopeSpanRow {
    /// `primaryEntityId`.
    pub service: String,
    /// `llmSystem`.
    pub llm_system: String,
    /// `llmRequestModel`.
    pub llm_model: String,
    /// What the calls cost, each model call once.
    pub cost_usd: f64,
}

/// A project's points of one cost metric, service, provider and model, as sent.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetScopeMetricRow {
    /// The metric's name.
    pub metric: String,
    /// `primaryEntityId`.
    pub service: String,
    /// `gen_ai.system`'s value.
    pub llm_system: String,
    /// `gen_ai.provider.name`'s value.
    pub llm_provider_name: String,
    /// The first model key's value.
    pub llm_model: String,
    /// What its series added in the range: a delta sum, a counter's growth.
    pub value: f64,
}

/// Where a budget's spend came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmSpendSource {
    /// The AI calls.
    Spans,
    /// The usage metrics.
    Metrics,
    /// Some services' calls and other services' metrics.
    Both,
    /// The connected provider accounts' bill.
    Providers,
    /// Nothing in scope reported a cost.
    None,
}

/// A budget's spend, and the signal it came from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedSpend {
    /// USD, never negative.
    pub spend_in_usd: f64,
    /// Where it came from.
    pub source: LlmSpendSource,
}

fn finite(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// A cost metric's value in USD; `None` for a metric that is not one, or a value that is not
/// a number.
fn metric_cost_in_usd(metric: &str, value: f64) -> Option<f64> {
    if !value.is_finite() {
        return None;
    }
    let name = metric.trim().to_lowercase();
    if LLM_USD_COST_METRIC_NAMES.contains(&name.as_str()) {
        Some(value)
    } else if LLM_MICRO_USD_COST_METRIC_NAMES.contains(&name.as_str()) {
        Some(value * MICRO_USD_TO_USD)
    } else {
        None
    }
}

/// A budget's spend from rows of its project: the rows of its service, provider (any spelling,
/// on the calls' provider or either key a metric point names one under) and model, folded as
/// a read narrowed to its scope folds them (Node's `resolveSpendFromRows`).
pub fn resolve_spend_from_rows(
    budget: &LlmCostBudget,
    spans: &[BudgetScopeSpanRow],
    metrics: &[BudgetScopeMetricRow],
) -> ResolvedSpend {
    let service = budget.service_id.map(|id| id.to_string());
    let spellings = budget.provider().map(llm_provider_stored_values);
    let model = budget.model();
    let in_scope = |row_service: &str, row_model: &str, providers: &[&str]| -> bool {
        service.as_deref().is_none_or(|id| row_service == id)
            && spellings.as_ref().is_none_or(|spellings| {
                providers
                    .iter()
                    .any(|provider| spellings.iter().any(|spelling| spelling == provider))
            })
            && model.is_none_or(|model| row_model == model)
    };
    let spans: Vec<&BudgetScopeSpanRow> = spans
        .iter()
        .filter(|row| in_scope(&row.service, &row.llm_model, &[row.llm_system.as_str()]))
        .collect();
    let metrics: Vec<&BudgetScopeMetricRow> = metrics
        .iter()
        .filter(|row| {
            in_scope(
                &row.service,
                &row.llm_model,
                &[row.llm_system.as_str(), row.llm_provider_name.as_str()],
            )
        })
        .collect();
    fold_spend(spans, metrics)
}

/// What rows of a scope add up to: each service counted from its AI calls when they report a
/// cost, else from its cost metrics, never both (Node's `LlmUsageUtil.fold`, for the cost).
pub fn fold_spend<'a>(
    spans: impl IntoIterator<Item = &'a BudgetScopeSpanRow>,
    metrics: impl IntoIterator<Item = &'a BudgetScopeMetricRow>,
) -> ResolvedSpend {
    let mut services: Vec<String> = Vec::new();
    let mut calls_cost: HashMap<String, f64> = HashMap::new();
    for row in spans {
        let key = row.service.trim().to_string();
        if !services.contains(&key) {
            services.push(key.clone());
        }
        *calls_cost.entry(key).or_insert(0.0) += finite(row.cost_usd);
    }
    let mut metrics_cost: HashMap<String, f64> = HashMap::new();
    for row in metrics {
        let Some(cost) = metric_cost_in_usd(&row.metric, row.value) else {
            continue;
        };
        let key = row.service.trim().to_string();
        if !services.contains(&key) {
            services.push(key.clone());
        }
        *metrics_cost.entry(key).or_insert(0.0) += cost;
    }

    let mut total = 0.0;
    let mut from_calls = false;
    let mut from_metrics = false;
    for service in &services {
        let calls = finite(calls_cost.get(service).copied().unwrap_or(0.0));
        if calls > 0.0 {
            total += calls;
            from_calls = true;
            continue;
        }
        // A service with no cost metric point has none here, and adds nothing.
        if let Some(cost) = metrics_cost.get(service).copied().map(finite) {
            if cost > 0.0 {
                total += cost;
                from_metrics = true;
            }
        }
    }

    let spend_in_usd = finite(total).max(0.0);
    if spend_in_usd <= 0.0 {
        return ResolvedSpend {
            spend_in_usd: 0.0,
            source: LlmSpendSource::None,
        };
    }
    ResolvedSpend {
        spend_in_usd,
        source: match (from_calls, from_metrics) {
            (true, true) => LlmSpendSource::Both,
            (true, false) => LlmSpendSource::Spans,
            (false, true) => LlmSpendSource::Metrics,
            (false, false) => LlmSpendSource::None,
        },
    }
}

/// What one usage read is narrowed to: a budget's scope, or the project's whole day.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageReadScope {
    /// Only this service's.
    pub service_id: Option<Uuid>,
    /// Only these spellings of one provider.
    pub provider_spellings: Option<Vec<String>>,
    /// Only this model's.
    pub model: Option<String>,
}

impl UsageReadScope {
    /// A budget's scope.
    pub fn of_budget(budget: &LlmCostBudget) -> Self {
        Self {
            service_id: budget.service_id,
            provider_spellings: budget.provider().map(llm_provider_stored_values),
            model: budget.model().map(str::to_string),
        }
    }
}

const TOKENS_CARRIED_SQL: &str =
    "(llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0)";
const COST_CARRIED_SQL: &str = "llmCost > 0";
const FIGURES_CARRIED_SQL: &str = "arrayFilter(carriedTag -> carriedTag != '', [if((llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0), 't', ''), if(llmCost > 0, 'c', '')])";
const IS_CUMULATIVE_SQL: &str = "ifNull(aggregationTemporality, '') = 'Cumulative'";

fn push_time(statement: &mut Statement, at: DateTime<Utc>) {
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
}

/// `(p1, p2, ...)`: an `IN` list of text values, each its own parameter.
fn push_text_list(statement: &mut Statement, values: &[String]) {
    statement.push_sql("(");
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_text_param(value, ParamOptions::plain());
    }
    statement.push_sql(")");
}

/// ` WHERE` over a project's AI calls of the carrier window that report a figure (Node's
/// `appendCarrierWhere`). Only the project narrows them, never a budget's scope: a budget on
/// one service still sees that its agent run's calls were made, and counted, by another.
fn push_carrier_where(
    statement: &mut Statement,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    push_time(
        statement,
        start - Duration::minutes(LLM_CARRIER_WINDOW_BEFORE_MINUTES),
    );
    statement.push_sql(" AND startTime <= ");
    push_time(
        statement,
        end + Duration::hours(LLM_CARRIER_WINDOW_AFTER_HOURS),
    );
    statement.push_sql(&format!(
        " AND retentionDate >= now() AND ({TOKENS_CARRIED_SQL} OR {COST_CARRIED_SQL})"
    ));
}

/// Whether a call's cost is the calls' inside it: a direct child call reports a cost, or it
/// is an agent run that a call - not a run - reporting a cost starts inside, in the same trace
/// (Node's `buildCoveredCondition` for the cost).
fn push_cost_covered(
    statement: &mut Statement,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    statement.push_sql(&format!(
        "(cityHash64(traceId, spanId, 'c') IN (SELECT cityHash64(traceId, ifNull(parentSpanId, ''), arrayJoin({FIGURES_CARRIED_SQL})) FROM SpanItemV3"
    ));
    push_carrier_where(statement, project_id, start, end);
    statement.push_sql(
        " AND ifNull(parentSpanId, '') != '' AND ifNull(parentSpanId, '') != spanId) OR (llmCallKind = 'agent' AND cityHash64(traceId, spanId, 'c') IN (",
    );
    statement.push_sql(&format!(
        "SELECT cityHash64(runTraceId, runSpanId, runFigure) FROM (SELECT cityHash64(traceId) AS innerTraceHash, startTimeUnixNano AS innerStart, arrayJoin({FIGURES_CARRIED_SQL}) AS innerFigure FROM SpanItemV3"
    ));
    push_carrier_where(statement, project_id, start, end);
    statement.push_sql(
        " AND llmCallKind != 'agent' AND cityHash64(traceId) IN (SELECT cityHash64(traceId) FROM SpanItemV3",
    );
    push_carrier_where(statement, project_id, start, end);
    statement.push_sql(&format!(
        " AND llmCallKind = 'agent')) AS innerCall INNER JOIN (SELECT cityHash64(traceId) AS runTraceHash, traceId AS runTraceId, spanId AS runSpanId, startTimeUnixNano AS runStart, endTimeUnixNano AS runEnd, arrayJoin({FIGURES_CARRIED_SQL}) AS runFigure FROM SpanItemV3"
    ));
    push_carrier_where(statement, project_id, start, end);
    statement.push_sql(
        " AND llmCallKind = 'agent') AS agentRun ON innerCall.innerTraceHash = agentRun.runTraceHash AND innerCall.innerFigure = agentRun.runFigure WHERE innerCall.innerStart >= agentRun.runStart AND innerCall.innerStart <= agentRun.runEnd)))",
    );
}

fn push_row_limit(statement: &mut Statement) {
    statement.push_sql(" LIMIT ");
    statement.push_param(ChParamType::UInt64, (LLM_USAGE_MAX_ROWS + 1).to_string());
}

/// ` AND ...`: a budget's scope on the AI calls - one service, one provider under every
/// spelling it is stored as, one model (Node's `appendSpanScopeFilters`).
fn push_span_scope(statement: &mut Statement, scope: &UsageReadScope) {
    if let Some(service_id) = scope.service_id {
        statement.push_sql(" AND primaryEntityId = ");
        statement.push_param(ChParamType::String, service_id.to_string());
    }
    if let Some(spellings) = &scope.provider_spellings {
        if spellings.is_empty() {
            // A provider no spelling names: nothing is in scope.
            statement.push_sql(" AND 0");
        } else {
            statement.push_sql(" AND ifNull(llmSystem, '') IN ");
            push_text_list(statement, spellings);
        }
    }
    if let Some(model) = &scope.model {
        statement.push_sql(" AND ifNull(llmRequestModel, '') = ");
        statement.push_text_param(model, ParamOptions::plain());
    }
}

/// The AI calls a span read adds up, after the keys it groups them by: each call's cost and
/// whether it is the calls' inside it, of a project's range in `scope` (Node's `appendCalls`,
/// for the cost). The calls inside are looked for in the whole project, whatever the scope.
fn push_calls(
    statement: &mut Statement,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    scope: &UsageReadScope,
) {
    statement.push_sql("llmCost, if(llmCost > 0, ");
    push_cost_covered(statement, project_id, start, end);
    statement.push_sql(", 0) AS costCovered FROM SpanItemV3 WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    push_time(statement, start);
    statement.push_sql(" AND startTime <= ");
    push_time(statement, end);
    statement.push_sql(" AND retentionDate >= now()");
    push_span_scope(statement, scope);
}

/// What each row of a span read adds up: the calls, and each model call's cost once.
const CALL_FIGURES_SQL: &str = "count() AS calls, sum(if(costCovered, 0, llmCost)) AS costUsd";

/// A project's AI calls of a range, added up per service, provider and model, each as stored
/// (`''` for none): the rows each budget of the project keeps the rows of its scope from (Node's
/// `buildBudgetScopesSpanStatement`).
pub fn build_budget_scopes_span_statement(
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(&format!(
        "SELECT serviceKey, llmSystemKey, llmModelKey, {CALL_FIGURES_SQL} FROM (SELECT toString(primaryEntityId) AS serviceKey, ifNull(llmSystem, '') AS llmSystemKey, ifNull(llmRequestModel, '') AS llmModelKey, "
    ));
    push_calls(
        &mut statement,
        project_id,
        start,
        end,
        &UsageReadScope::default(),
    );
    statement.push_sql(
        ") GROUP BY serviceKey, llmSystemKey, llmModelKey ORDER BY costUsd DESC, serviceKey ASC, llmSystemKey ASC, llmModelKey ASC",
    );
    push_row_limit(&mut statement);
    statement
}

/// One budget's AI calls of a range, added up per service: the calls of its scope (Node's
/// `buildSpanStatement`, totals only).
pub fn build_scope_span_statement(
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    scope: &UsageReadScope,
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(&format!(
        "SELECT serviceKey, '' AS llmSystemKey, '' AS llmModelKey, {CALL_FIGURES_SQL} FROM (SELECT toString(primaryEntityId) AS serviceKey, "
    ));
    push_calls(&mut statement, project_id, start, end, scope);
    statement.push_sql(") GROUP BY serviceKey ORDER BY costUsd DESC, serviceKey ASC");
    push_row_limit(&mut statement);
    statement
}

/// `coalesce(nullIf(attributes['k1'], ''), ..., '')`: the first value of the keys set.
fn push_first_value(statement: &mut Statement, keys: &[&str]) {
    statement.push_sql("coalesce(");
    for key in keys {
        statement.push_sql("nullIf(attributes[");
        statement.push_param(ChParamType::String, *key);
        statement.push_sql("], ''), ");
    }
    statement.push_sql("'')");
}

/// One series of a cumulative counter per metric, attributes and start time; a delta series
/// needs no identity, its points add up the same either way (Node's `SERIES_IDENTITY_SQL`).
const SERIES_IDENTITY_SQL: &str = "aggregationTemporality, if(ifNull(aggregationTemporality, '') = 'Cumulative', cityHash64(mapKeys(attributes), mapValues(attributes)), 0), if(ifNull(aggregationTemporality, '') = 'Cumulative', ifNull(startTimeUnixNano, 0), 0)";

/// The series a metric read adds up, after the keys it groups them by: each series' growth in
/// the range, of a project's cost metrics in `scope` (Node's `appendSeries`).
///
/// A cumulative series adds each step up, and after a step down the value itself (the counter
/// started again from zero), and its first point when it started in the range. A delta series,
/// or one that names no temporality, adds its points up.
fn push_series(
    statement: &mut Statement,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    scope: &UsageReadScope,
) {
    let names: Vec<String> = LLM_USD_COST_METRIC_NAMES
        .iter()
        .chain(LLM_MICRO_USD_COST_METRIC_NAMES)
        .map(|name| (*name).to_string())
        .collect();
    statement.push_sql(&format!(
        "arraySort(groupArrayIf((timeUnixNano, ifNull(value, 0)), {IS_CUMULATIVE_SQL})) AS seriesPoints, if({IS_CUMULATIVE_SQL}, arraySum(arrayMap((current, previous) -> if(current >= previous, current - previous, greatest(current, 0)), arrayPopFront(arrayMap(seriesPoint -> seriesPoint.2, seriesPoints)), arrayPopBack(arrayMap(seriesPoint -> seriesPoint.2, seriesPoints)))) + if(ifNull(min(startTime) >= "
    ));
    push_time(statement, start);
    statement.push_sql(
        ", 0), greatest(ifNull(seriesPoints[1].2, 0), 0), 0), sum(ifNull(value, 0))) AS seriesIncrease FROM MetricItemV3 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND name IN ");
    push_text_list(statement, &names);
    statement.push_sql(" AND time >= ");
    push_time(statement, start);
    statement.push_sql(" AND time <= ");
    push_time(statement, end);
    statement.push_sql(" AND retentionDate >= now()");
    if let Some(service_id) = scope.service_id {
        statement.push_sql(" AND primaryEntityId = ");
        statement.push_param(ChParamType::String, service_id.to_string());
    }
    // Most coding tools' counters name no provider, so a provider scope reads none of theirs.
    if let Some(spellings) = &scope.provider_spellings {
        if spellings.is_empty() {
            statement.push_sql(" AND 0");
        } else {
            statement.push_sql(" AND (attributes['gen_ai.system'] IN ");
            push_text_list(statement, spellings);
            statement.push_sql(" OR attributes['gen_ai.provider.name'] IN ");
            push_text_list(statement, spellings);
            statement.push_sql(")");
        }
    }
    if let Some(model) = &scope.model {
        statement.push_sql(" AND ");
        push_first_value(statement, LLM_METRIC_MODEL_ATTRIBUTE_KEYS);
        statement.push_sql(" = ");
        statement.push_text_param(model, ParamOptions::plain());
    }
}

/// A project's cost metrics of a range, added up per metric, service, provider (`gen_ai.system`
/// and `gen_ai.provider.name`, each as sent) and model (the first model key a point carries),
/// each series counted the way a counter counts: the rows each budget of the project keeps the
/// rows of its scope from (Node's `buildBudgetScopesStatement`). A scope is a whole series'
/// (its attributes name the provider and the model), so each series counts the same as in a
/// read narrowed to that scope.
pub fn build_budget_scopes_metric_statement(
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(
        "SELECT metric, serviceKey, systemKey, providerNameKey, modelKey, sum(seriesIncrease) AS value FROM (SELECT name AS metric, toString(primaryEntityId) AS serviceKey, attributes['gen_ai.system'] AS systemKey, attributes['gen_ai.provider.name'] AS providerNameKey, ",
    );
    push_first_value(&mut statement, LLM_METRIC_MODEL_ATTRIBUTE_KEYS);
    statement.push_sql(" AS modelKey, ");
    push_series(
        &mut statement,
        project_id,
        start,
        end,
        &UsageReadScope::default(),
    );
    statement.push_sql(&format!(
        " GROUP BY metric, serviceKey, systemKey, providerNameKey, modelKey, {SERIES_IDENTITY_SQL}) GROUP BY metric, serviceKey, systemKey, providerNameKey, modelKey ORDER BY value DESC, metric ASC, serviceKey ASC, systemKey ASC, providerNameKey ASC, modelKey ASC"
    ));
    push_row_limit(&mut statement);
    statement
}

/// One budget's cost metrics of a range, added up per metric and service: the series of its
/// scope (Node's `buildStatement`, totals only).
pub fn build_scope_metric_statement(
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    scope: &UsageReadScope,
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(
        "SELECT metric, serviceKey, '' AS systemKey, '' AS providerNameKey, '' AS modelKey, sum(seriesIncrease) AS value FROM (SELECT name AS metric, toString(primaryEntityId) AS serviceKey, ",
    );
    push_series(&mut statement, project_id, start, end, scope);
    statement.push_sql(&format!(
        " GROUP BY metric, serviceKey, {SERIES_IDENTITY_SQL}) GROUP BY metric, serviceKey ORDER BY value DESC, metric ASC, serviceKey ASC"
    ));
    push_row_limit(&mut statement);
    statement
}

/// 45 seconds, then an error: a budget never reads a failed read as nothing spent.
fn usage_query_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(45),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    }
}

fn read_number(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    finite(number)
}

fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The rows of one read, and whether there were more than one read returns.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadRows<T> {
    /// At most [`LLM_USAGE_MAX_ROWS`].
    pub rows: Vec<T>,
    /// Whether there were more.
    pub truncated: bool,
}

async fn read_rows(
    clickhouse: &ClickHouseClient,
    statement: &Statement,
) -> Result<(Vec<Value>, bool), String> {
    let mut rows = clickhouse
        .query_statement_json_values(statement, &usage_query_settings())
        .await
        .map_err(describe)?;
    let truncated = rows.len() > LLM_USAGE_MAX_ROWS;
    rows.truncate(LLM_USAGE_MAX_ROWS);
    Ok((rows, truncated))
}

fn span_rows(rows: &[Value]) -> Vec<BudgetScopeSpanRow> {
    rows.iter()
        .map(|row| BudgetScopeSpanRow {
            service: read_text(row.get("serviceKey")),
            llm_system: read_text(row.get("llmSystemKey")),
            llm_model: read_text(row.get("llmModelKey")),
            cost_usd: read_number(row.get("costUsd")),
        })
        .collect()
}

fn metric_rows(rows: &[Value]) -> Vec<BudgetScopeMetricRow> {
    rows.iter()
        .map(|row| BudgetScopeMetricRow {
            metric: read_text(row.get("metric")),
            service: read_text(row.get("serviceKey")),
            llm_system: read_text(row.get("systemKey")),
            llm_provider_name: read_text(row.get("providerNameKey")),
            llm_model: read_text(row.get("modelKey")),
            value: read_number(row.get("value")),
        })
        .collect()
}

/// A project's AI calls of a range by service, provider and model.
pub async fn read_budget_scope_span_rows(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<ReadRows<BudgetScopeSpanRow>, String> {
    let statement = build_budget_scopes_span_statement(project_id, start, end);
    let (rows, truncated) = read_rows(clickhouse, &statement).await?;
    Ok(ReadRows {
        rows: span_rows(&rows),
        truncated,
    })
}

/// A project's cost metrics of a range by metric, service, provider and model.
pub async fn read_budget_scope_metric_rows(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<ReadRows<BudgetScopeMetricRow>, String> {
    let statement = build_budget_scopes_metric_statement(project_id, start, end);
    let (rows, truncated) = read_rows(clickhouse, &statement).await?;
    Ok(ReadRows {
        rows: metric_rows(&rows),
        truncated,
    })
}

/// One budget's AI calls of a range by service, in `scope`.
pub async fn read_scope_span_rows(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    scope: &UsageReadScope,
) -> Result<ReadRows<BudgetScopeSpanRow>, String> {
    let statement = build_scope_span_statement(project_id, start, end, scope);
    let (rows, truncated) = read_rows(clickhouse, &statement).await?;
    Ok(ReadRows {
        rows: span_rows(&rows),
        truncated,
    })
}

/// One budget's cost metrics of a range by metric and service, in `scope`.
pub async fn read_scope_metric_rows(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    scope: &UsageReadScope,
) -> Result<ReadRows<BudgetScopeMetricRow>, String> {
    let statement = build_scope_metric_statement(project_id, start, end, scope);
    let (rows, truncated) = read_rows(clickhouse, &statement).await?;
    Ok(ReadRows {
        rows: metric_rows(&rows),
        truncated,
    })
}

/// The two gauge rows one evaluation publishes for one budget (Node's
/// `buildBudgetMetricRows`).
pub fn build_budget_metric_rows(
    budget: &LlmCostBudget,
    spend_in_usd: f64,
    percent_used: f64,
    now: DateTime<Utc>,
) -> Vec<Value> {
    let mut attributes = Map::new();
    attributes.insert(
        LLM_BUDGET_ID_ATTRIBUTE.to_string(),
        Value::String(budget.id.to_string()),
    );
    attributes.insert(
        LLM_BUDGET_NAME_ATTRIBUTE.to_string(),
        Value::String(budget.name.clone()),
    );
    // A provider account's bill names no service.
    if let Some(service_id) = budget
        .service_id
        .filter(|_| !budget.counts_provider_accounts())
    {
        attributes.insert(
            LLM_BUDGET_SERVICE_ID_ATTRIBUTE.to_string(),
            Value::String(service_id.to_string()),
        );
    }
    if let Some(provider) = budget.provider() {
        attributes.insert(
            LLM_BUDGET_PROVIDER_ATTRIBUTE.to_string(),
            Value::String(provider.to_string()),
        );
    }
    if let Some(model) = budget.model() {
        attributes.insert(
            LLM_BUDGET_MODEL_ATTRIBUTE.to_string(),
            Value::String(model.to_string()),
        );
    }
    let mut attribute_keys: Vec<String> = attributes.keys().cloned().collect();
    attribute_keys.sort();
    let at = format_clickhouse_datetime(now);
    let retention =
        format_clickhouse_datetime(now + Duration::days(BUDGET_METRIC_RETENTION_IN_DAYS));
    let time_unix_nano = now.timestamp_millis().saturating_mul(1_000_000);
    [
        (LLM_BUDGET_SPEND_METRIC_NAME, spend_in_usd),
        (LLM_BUDGET_PERCENT_METRIC_NAME, percent_used),
    ]
    .into_iter()
    .map(|(name, value)| {
        json!({
            "_id": generate_time_ordered_id(now),
            "projectId": budget.project_id.to_string(),
            "createdAt": at,
            "time": at,
            "timeUnixNano": time_unix_nano,
            "primaryEntityType": "OpenTelemetry",
            "name": name,
            "metricPointType": "Gauge",
            "value": value,
            "attributes": attributes,
            "attributeKeys": attribute_keys,
            "retentionDate": retention,
        })
    })
    .collect()
}

/// Every enabled budget, read a page at a time (Node's `loadEnabledBudgets`).
pub async fn load_enabled_budgets(pool: &PgPool) -> Result<Vec<LlmCostBudget>, sqlx::Error> {
    let mut budgets = Vec::new();
    let mut after = Uuid::nil();
    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "dailyBudgetInUSD"::float8 AS "dailyBudgetInUSD",
                      "serviceId", "llmSystem", "llmModel", "spendSource", "spendLastEvaluatedAt"
               FROM "LlmCostBudget"
               WHERE "isEnabled" = TRUE AND "deletedAt" IS NULL AND "_id" > $1
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after)
        .bind(BUDGET_PAGE_SIZE)
        .fetch_all(pool)
        .await?;
        let page = rows.len();
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            after = id;
            budgets.push(LlmCostBudget {
                id,
                project_id: row.try_get("projectId")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                daily_budget_in_usd: row
                    .try_get::<Option<f64>, _>("dailyBudgetInUSD")?
                    .unwrap_or(0.0),
                service_id: row.try_get("serviceId")?,
                llm_system: row.try_get("llmSystem")?,
                llm_model: row.try_get("llmModel")?,
                spend_source: row
                    .try_get::<Option<String>, _>("spendSource")?
                    .unwrap_or_default(),
                spend_last_evaluated_at: row.try_get("spendLastEvaluatedAt")?,
            });
        }
        if i64::try_from(page).unwrap_or(i64::MAX) < BUDGET_PAGE_SIZE {
            return Ok(budgets);
        }
    }
}

/// A budget's spend from reads narrowed to its scope (Node's `resolveSpend` on the telemetry).
/// A read with more rows than one read returns would leave spend out: it fails the budget
/// rather than stamp a part of its spend as all of it.
async fn read_budget_spend(
    clickhouse: &ClickHouseClient,
    budget: &LlmCostBudget,
    day_start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<ResolvedSpend, String> {
    let scope = UsageReadScope::of_budget(budget);
    let (spans, metrics) = futures::try_join!(
        read_scope_span_rows(clickhouse, budget.project_id, day_start, now, &scope),
        read_scope_metric_rows(clickhouse, budget.project_id, day_start, now, &scope),
    )
    .map_err(|error| format!("its usage could not be read: {error}"))?;
    if spans.truncated || metrics.truncated {
        return Err(format!(
            "its usage today is more than the {LLM_USAGE_MAX_ROWS} rows one read returns, so its spend was not counted"
        ));
    }
    Ok(fold_spend(&spans.rows, &metrics.rows))
}

/// What the connected provider accounts billed a project from `start` to `end`, of `provider`
/// (under the conventions' name) and `model` when they are given (Node's
/// `LlmProviderSpend.buildQuery`): the sum of their cost points.
pub fn build_provider_spend_statement(
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    provider: Option<&str>,
    model: Option<&str>,
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql("SELECT sum(value) AS total FROM MetricItemV3 WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND name = ");
    statement.push_param(ChParamType::String, LLM_PROVIDER_COST_METRIC_NAME);
    statement.push_sql(" AND time >= ");
    push_time(&mut statement, start);
    statement.push_sql(" AND time <= ");
    push_time(&mut statement, end);
    if let Some(provider) = provider
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
    {
        statement.push_sql(" AND attributes[");
        statement.push_param(ChParamType::String, LLM_PROVIDER_NAME_ATTRIBUTE);
        statement.push_sql("] = ");
        statement.push_param(ChParamType::String, llm_provider_name(provider));
    }
    if let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) {
        statement.push_sql(" AND attributes[");
        statement.push_param(ChParamType::String, LLM_PROVIDER_MODEL_ATTRIBUTE);
        statement.push_sql("] = ");
        statement.push_param(ChParamType::String, model);
    }
    statement
}

/// A budget on the provider accounts' spend today (Node's `resolveSpend` for `providers`): their
/// bill, which holds every call the spans and metrics would count. A read that times out fails
/// the budget, never answers a part of the bill.
async fn read_provider_spend(
    clickhouse: &ClickHouseClient,
    budget: &LlmCostBudget,
    day_start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<ResolvedSpend, String> {
    let statement = build_provider_spend_statement(
        budget.project_id,
        day_start,
        now,
        budget.provider(),
        budget.model(),
    );
    let rows = clickhouse
        .query_statement_json_values(&statement, &usage_query_settings())
        .await
        .map_err(|error| format!("its bill could not be read: {}", describe(error)))?;
    let total = rows
        .first()
        .map_or(0.0, |row| finite(read_number(row.get("total"))));
    Ok(if total > 0.0 {
        ResolvedSpend {
            spend_in_usd: total,
            source: LlmSpendSource::Providers,
        }
    } else {
        ResolvedSpend {
            spend_in_usd: 0.0,
            source: LlmSpendSource::None,
        }
    })
}

/// The rows of a project's day by service, provider and model.
type ProjectSpendRows = (Vec<BudgetScopeSpanRow>, Vec<BudgetScopeMetricRow>);

/// A project's day by service, provider and model, read once for its budgets; `None` when
/// either read holds more rows than one read returns, and each budget reads its own (Node's
/// `readProjectSpendRows`).
async fn read_project_spend_rows(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    day_start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<Option<ProjectSpendRows>, String> {
    let (spans, metrics) = futures::try_join!(
        read_budget_scope_span_rows(clickhouse, project_id, day_start, now),
        read_budget_scope_metric_rows(clickhouse, project_id, day_start, now),
    )?;
    if spans.truncated || metrics.truncated {
        return Ok(None);
    }
    Ok(Some((spans.rows, metrics.rows)))
}

/// Stamps a budget's spend for the Budgets tab.
async fn stamp_spend(
    pool: &PgPool,
    budget_id: Uuid,
    spend_in_usd: f64,
    now: DateTime<Utc>,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "LlmCostBudget"
           SET "currentDaySpendInUSD" = $2::float8::numeric,
               "spendLastEvaluatedAt" = $3,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(budget_id)
    .bind(spend_in_usd)
    .bind(now)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(describe)
}

/// Evaluates one project's budgets: their spends, from one read of the project's day when
/// there are several (each keeping the rows of its own scope) and from a read narrowed to its
/// scope otherwise; then their stamps, and their gauges in one insert. A failed read or write
/// fails the budgets it was for, never the sweep (Node's `evaluateProjectBudgets` and
/// `recordSpend`).
async fn evaluate_project_budgets(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    budgets: &[LlmCostBudget],
    now: DateTime<Utc>,
) -> Vec<Result<ResolvedSpend, String>> {
    let Some(project_id) = budgets.first().map(|budget| budget.project_id) else {
        return Vec::new();
    };
    let day_start = utc_day_start(now);
    // The project's calls and metrics are read once when several of its budgets count them; a
    // budget on the provider accounts reads their bill instead.
    let on_telemetry = budgets
        .iter()
        .filter(|budget| !budget.counts_provider_accounts())
        .count();
    let project_rows = if on_telemetry > 1 {
        Some(read_project_spend_rows(clickhouse, project_id, day_start, now).await)
    } else {
        None
    };

    let mut spends: Vec<Result<ResolvedSpend, String>> = Vec::with_capacity(budgets.len());
    for budget in budgets {
        let spend = if budget.counts_provider_accounts() {
            read_provider_spend(clickhouse, budget, day_start, now).await
        } else {
            match &project_rows {
                Some(Err(error)) => Err(format!("its usage could not be read: {error}")),
                Some(Ok(Some((spans, metrics)))) => {
                    Ok(resolve_spend_from_rows(budget, spans, metrics))
                }
                Some(Ok(None)) | None => {
                    read_budget_spend(clickhouse, budget, day_start, now).await
                }
            }
        };
        if let Ok(resolved) = &spend {
            tracing::debug!(
                budget_id = %budget.id,
                spend_in_usd = resolved.spend_in_usd,
                source = ?resolved.source,
                "LLM cost budget spend"
            );
            if let Err(error) = stamp_spend(pool, budget.id, resolved.spend_in_usd, now).await {
                spends.push(Err(format!("its spend could not be saved: {error}")));
                continue;
            }
        }
        spends.push(spend);
    }

    let rows: Vec<Value> = budgets
        .iter()
        .zip(&spends)
        .filter_map(|(budget, spend)| {
            spend
                .as_ref()
                .ok()
                .map(|spend| (budget, spend.spend_in_usd))
        })
        .flat_map(|(budget, spend_in_usd)| {
            build_budget_metric_rows(
                budget,
                spend_in_usd,
                compute_percent_used(spend_in_usd, budget.daily_budget_in_usd),
                now,
            )
        })
        .collect();
    if rows.is_empty() {
        return spends;
    }
    if let Err(error) = insert_derived_metric_rows(clickhouse, &rows).await {
        // The spend is saved, but no monitor sees it.
        let error = format!("its spend was saved, but its gauges could not be written: {error}");
        for spend in spends.iter_mut().filter(|spend| spend.is_ok()) {
            *spend = Err(error.clone());
        }
        return spends;
    }
    // What makes the two names show up in the metric picker and the monitor builder.
    ensure_metric_type_catalog_entries(
        pool,
        project_id,
        &[
            (
                LLM_BUDGET_SPEND_METRIC_NAME,
                Some(LLM_BUDGET_SPEND_METRIC_DESCRIPTION),
                Some("USD"),
            ),
            (
                LLM_BUDGET_PERCENT_METRIC_NAME,
                Some(LLM_BUDGET_PERCENT_METRIC_DESCRIPTION),
                Some("%"),
            ),
        ],
    )
    .await;
    spends
}

/// What one sweep did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BudgetSweep {
    /// Budgets whose spend was published and stamped.
    pub evaluated: u64,
    /// Budgets whose read or writes failed.
    pub failed: u64,
    /// Budgets not reached before the run's time ran out.
    pub not_reached: u64,
    /// The first failure, in its own words.
    pub first_error: Option<String>,
}

impl BudgetSweep {
    /// What the run did, for its record.
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("evaluated {} LLM cost budget(s)", self.evaluated)];
        if self.failed > 0 {
            parts.push(format!(
                "{} failed ({})",
                self.failed,
                self.first_error.as_deref().unwrap_or("no reason given")
            ));
        }
        if self.not_reached > 0 {
            parts.push(format!(
                "{} not reached before the run's time ran out; the next run starts with them",
                self.not_reached
            ));
        }
        parts.join("; ")
    }
}

/// A project's budget count, and their spends; `None` when the project was not started.
type ProjectOutcome = (usize, Option<Vec<Result<ResolvedSpend, String>>>);

fn count(items: usize) -> u64 {
    u64::try_from(items).unwrap_or(u64::MAX)
}

/// Evaluates every enabled budget, a project at a time and a few projects at once, the
/// project waiting longest first. No project is started once the run's deadline has passed:
/// the next run starts with the ones this one did not reach (Node's `evaluateAllBudgets`).
///
/// It fails when it evaluated no budget and one failed, or when there is no ClickHouse to
/// read: it never stamps a spend it did not read.
pub async fn evaluate_llm_cost_budgets(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<JobExecutionResult, HandlerError> {
    let budgets = load_enabled_budgets(&deps.pool)
        .await
        .map_err(|error| HandlerError::Failed(describe(error)))?;
    // Only the budgets an evaluation stamps: one it skips would keep its project first in line.
    let budgets: Vec<LlmCostBudget> = budgets
        .into_iter()
        .filter(LlmCostBudget::is_evaluable)
        .collect();
    let mut sweep = BudgetSweep::default();
    if budgets.is_empty() {
        return Ok(JobExecutionResult {
            records_processed: 0,
            summary: sweep.summary(),
        });
    }
    let Some(clickhouse) = deps.clickhouse.as_ref() else {
        return Err(HandlerError::Failed(format!(
            "{LLM_COST_BUDGETS_JOB_NAME} reads the LLM telemetry from ClickHouse, which this process was not given; none of the {} budget(s) was evaluated.",
            budgets.len()
        )));
    };

    let now = Utc::now();
    let projects = group_by_project_stalest_first(budgets);
    let outcomes: Vec<ProjectOutcome> = stream::iter(projects)
        .map(|project| async move {
            if deadline.has_passed() {
                return (project.len(), None);
            }
            let spends = evaluate_project_budgets(&deps.pool, clickhouse, &project, now).await;
            for (budget, spend) in project.iter().zip(&spends) {
                if let Err(error) = spend {
                    tracing::warn!(
                        budget_id = %budget.id,
                        project_id = %budget.project_id,
                        %error,
                        "LLM cost budget could not be evaluated"
                    );
                }
            }
            (project.len(), Some(spends))
        })
        .buffer_unordered(PROJECTS_AT_ONCE)
        .collect()
        .await;

    for (budgets, spends) in outcomes {
        let Some(spends) = spends else {
            sweep.not_reached += count(budgets);
            continue;
        };
        for spend in spends {
            match spend {
                Ok(_) => sweep.evaluated += 1,
                Err(error) => {
                    sweep.failed += 1;
                    if sweep.first_error.is_none() {
                        sweep.first_error = Some(error);
                    }
                }
            }
        }
    }

    if sweep.evaluated == 0 && sweep.failed > 0 {
        return Err(HandlerError::Failed(sweep.summary()));
    }
    Ok(JobExecutionResult {
        records_processed: sweep.evaluated,
        summary: sweep.summary(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(project: u128, evaluated_at: Option<i64>) -> LlmCostBudget {
        LlmCostBudget {
            id: Uuid::new_v4(),
            project_id: Uuid::from_u128(project),
            name: "Daily".to_string(),
            daily_budget_in_usd: 10.0,
            service_id: None,
            llm_system: None,
            llm_model: None,
            spend_source: "calls".to_string(),
            spend_last_evaluated_at: evaluated_at
                .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0)),
        }
    }

    fn calls(service: &str, system: &str, model: &str, cost: f64) -> BudgetScopeSpanRow {
        BudgetScopeSpanRow {
            service: service.to_string(),
            llm_system: system.to_string(),
            llm_model: model.to_string(),
            cost_usd: cost,
        }
    }

    fn points(metric: &str, service: &str, system: &str, value: f64) -> BudgetScopeMetricRow {
        BudgetScopeMetricRow {
            metric: metric.to_string(),
            service: service.to_string(),
            llm_system: system.to_string(),
            llm_provider_name: String::new(),
            llm_model: String::new(),
            value,
        }
    }

    #[test]
    fn a_provider_is_matched_under_every_spelling_it_is_stored_as() {
        assert_eq!(
            llm_provider_stored_values(" Azure.AI.OpenAI "),
            vec![
                "azure.ai.openai",
                "az.ai.openai",
                "azure_openai",
                "azure-openai",
                "azure.openai",
                "azureopenai",
                "azure",
                "Azure OpenAI",
                "Azure.AI.OpenAI",
            ]
        );
        assert_eq!(
            llm_provider_stored_values("openai"),
            vec!["openai", "OpenAI"]
        );
        assert_eq!(llm_provider_stored_values("my-gateway"), vec!["my-gateway"]);
        assert!(llm_provider_stored_values("  ").is_empty());
    }

    #[test]
    fn the_percent_used_is_to_a_hundredth_and_0_for_what_is_not_a_number() {
        assert_eq!(compute_percent_used(6.5, 10.0), 65.0);
        assert_eq!(compute_percent_used(1.0, 3.0), 33.33);
        assert_eq!(compute_percent_used(1.0, 0.0), 0.0);
        assert_eq!(compute_percent_used(1.0, -5.0), 0.0);
        assert_eq!(compute_percent_used(f64::NAN, 5.0), 0.0);
        assert_eq!(compute_percent_used(-1.0, 5.0), 0.0);
    }

    #[test]
    fn the_project_waiting_longest_goes_first() {
        let recent = budget(1, Some(5_000));
        let grouped = group_by_project_stalest_first(vec![
            recent.clone(),
            budget(2, Some(1_000)),
            budget(3, None),
            budget(4, Some(1_000)),
            budget(1, Some(9_000)),
        ]);
        let order: Vec<Uuid> = grouped
            .iter()
            .filter_map(|project| project.first().map(|budget| budget.project_id))
            .collect();
        assert_eq!(
            order,
            vec![
                Uuid::from_u128(3),
                Uuid::from_u128(2),
                Uuid::from_u128(4),
                Uuid::from_u128(1)
            ]
        );
        assert_eq!(grouped.last().map(Vec::len), Some(2));
        assert_eq!(
            grouped.last().and_then(|project| project.first()),
            Some(&recent)
        );

        // Every project with a budget never evaluated waits alike: ties go by the project's id.
        let grouped = group_by_project_stalest_first(vec![
            budget(6, None),
            budget(5, Some(500)),
            budget(5, None),
        ]);
        let order: Vec<Uuid> = grouped
            .iter()
            .filter_map(|project| project.first().map(|budget| budget.project_id))
            .collect();
        assert_eq!(order, vec![Uuid::from_u128(5), Uuid::from_u128(6)]);
    }

    #[test]
    fn a_read_narrowed_to_a_budget_binds_its_scope_and_a_provider_no_spelling_names_reads_nothing()
    {
        let project = Uuid::from_u128(1);
        let service = Uuid::from_u128(2);
        let now = DateTime::<Utc>::from_timestamp(1_765_000_000, 0).unwrap_or_default();
        let scope = UsageReadScope {
            service_id: Some(service),
            provider_spellings: Some(vec!["openai".to_string(), "OpenAI".to_string()]),
            model: Some("gpt-4o".to_string()),
        };
        let spans = build_scope_span_statement(project, utc_day_start(now), now, &scope);
        assert!(
            spans.sql.contains(" AND ifNull(llmSystem, '') IN ("),
            "{}",
            spans.sql
        );
        assert!(
            spans.sql.contains(" AND ifNull(llmRequestModel, '') = "),
            "{}",
            spans.sql
        );
        // Each service's total, as Node's narrowed read answers it.
        assert!(
            spans
                .sql
                .contains(") GROUP BY serviceKey ORDER BY costUsd DESC, serviceKey ASC LIMIT "),
            "{}",
            spans.sql
        );
        for value in ["openai", "OpenAI", "gpt-4o", &service.to_string()] {
            assert!(
                spans.params.values().any(|bound| bound == value),
                "{value} is bound"
            );
        }
        let metrics = build_scope_metric_statement(project, utc_day_start(now), now, &scope);
        assert!(
            metrics
                .sql
                .contains(" AND (attributes['gen_ai.system'] IN ("),
            "{}",
            metrics.sql
        );
        assert!(
            metrics
                .sql
                .contains(" OR attributes['gen_ai.provider.name'] IN ("),
            "{}",
            metrics.sql
        );

        let nothing = UsageReadScope {
            provider_spellings: Some(Vec::new()),
            ..UsageReadScope::default()
        };
        for statement in [
            build_scope_span_statement(project, utc_day_start(now), now, &nothing),
            build_scope_metric_statement(project, utc_day_start(now), now, &nothing),
        ] {
            assert!(statement.sql.contains(" AND 0"), "{}", statement.sql);
            assert!(!statement.sql.contains("IN ()"), "{}", statement.sql);
        }
        // The project's whole day is narrowed by nothing but the project.
        let whole_day = build_budget_scopes_span_statement(project, utc_day_start(now), now);
        assert!(
            !whole_day.sql.contains("primaryEntityId = "),
            "{}",
            whole_day.sql
        );
        assert!(
            !whole_day.sql.contains("llmSystem, '') IN"),
            "{}",
            whole_day.sql
        );
    }

    #[test]
    fn each_service_counts_from_its_calls_when_they_report_a_cost_else_its_metrics() {
        let project_wide = budget(1, None);
        let spend = resolve_spend_from_rows(
            &project_wide,
            &[
                calls("app", "openai", "gpt-4o", 1.5),
                calls("app", "anthropic", "claude", 0.25),
                calls("free", "openai", "gpt-4o", 0.0),
            ],
            &[
                // The app sends both: its calls count, its metrics do not.
                points("gen_ai.client.cost", "app", "openai", 9.0),
                points("claude_code.cost.usage", "laptop", "", 2.0),
                points("codex.turn.cost_microusd", "laptop", "", 500_000.0),
                points("gen_ai.client.token.usage", "laptop", "", 1_000.0),
                points("claude_code.cost.usage", "free", "", 0.5),
            ],
        );
        assert_eq!(spend.source, LlmSpendSource::Both);
        assert!((spend.spend_in_usd - (1.75 + 2.5 + 0.5)).abs() < 1e-9);

        let nothing = resolve_spend_from_rows(&project_wide, &[], &[]);
        assert_eq!(nothing.spend_in_usd, 0.0);
        assert_eq!(nothing.source, LlmSpendSource::None);
    }

    #[test]
    fn a_budget_keeps_the_rows_of_its_service_provider_and_model() {
        let service = Uuid::from_u128(77);
        let mut scoped = budget(1, None);
        scoped.service_id = Some(service);
        scoped.llm_system = Some("azure.ai.openai".to_string());
        scoped.llm_model = Some("gpt-4o".to_string());
        let other = Uuid::from_u128(78).to_string();
        let service = service.to_string();
        let spend = resolve_spend_from_rows(
            &scoped,
            &[
                calls(&service, "az.ai.openai", "gpt-4o", 0.25),
                calls(&service, "Azure OpenAI", "gpt-4o", 0.5),
                calls(&service, "openai", "gpt-4o", 4.0),
                calls(&service, "azure.ai.openai", "gpt-4o-mini", 8.0),
                calls(&other, "azure.ai.openai", "gpt-4o", 16.0),
            ],
            &[],
        );
        assert_eq!(spend.source, LlmSpendSource::Spans);
        assert!((spend.spend_in_usd - 0.75).abs() < 1e-9);

        // A metric point may name its provider under gen_ai.provider.name instead.
        let mut by_provider_name = points("gen_ai.client.cost", &service, "", 3.0);
        by_provider_name.llm_provider_name = "azure".to_string();
        by_provider_name.llm_model = "gpt-4o".to_string();
        let spend = resolve_spend_from_rows(&scoped, &[], &[by_provider_name]);
        assert_eq!(spend.source, LlmSpendSource::Metrics);
        assert!((spend.spend_in_usd - 3.0).abs() < 1e-9);
    }

    #[test]
    fn a_budget_s_gauges_carry_its_id_name_and_scope() {
        let mut scoped = budget(1, None);
        scoped.service_id = Some(Uuid::from_u128(5));
        scoped.llm_system = Some("openai".to_string());
        let now = DateTime::<Utc>::from_timestamp(1_765_000_000, 0).unwrap_or_default();
        let rows = build_budget_metric_rows(&scoped, 6.5, 65.0, now);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], LLM_BUDGET_SPEND_METRIC_NAME);
        assert_eq!(rows[0]["value"], 6.5);
        assert_eq!(rows[1]["name"], LLM_BUDGET_PERCENT_METRIC_NAME);
        assert_eq!(rows[1]["value"], 65.0);
        assert_eq!(rows[0]["metricPointType"], "Gauge");
        assert_eq!(rows[0]["primaryEntityType"], "OpenTelemetry");
        assert_eq!(rows[0]["timeUnixNano"], 1_765_000_000_000_000_000_i64);
        assert_eq!(
            rows[0]["attributeKeys"],
            json!([
                LLM_BUDGET_ID_ATTRIBUTE,
                LLM_BUDGET_NAME_ATTRIBUTE,
                LLM_BUDGET_PROVIDER_ATTRIBUTE,
                LLM_BUDGET_SERVICE_ID_ATTRIBUTE,
            ])
        );
        assert_eq!(
            rows[0]["attributes"][LLM_BUDGET_ID_ATTRIBUTE],
            scoped.id.to_string()
        );
        assert_eq!(rows[0]["time"], "2025-12-06 05:46:40");
        assert_eq!(rows[0]["retentionDate"], "2025-12-21 05:46:40");
        assert_ne!(rows[0]["_id"], rows[1]["_id"]);

        // A provider account's bill names no service.
        scoped.spend_source = LLM_BUDGET_SPEND_SOURCE_PROVIDERS.to_string();
        let rows = build_budget_metric_rows(&scoped, 1.0, 10.0, now);
        assert!(rows[0]["attributes"]
            .get(LLM_BUDGET_SERVICE_ID_ATTRIBUTE)
            .is_none());
    }

    #[test]
    fn a_provider_budget_reads_the_bill_of_its_provider_and_model() {
        assert_eq!(llm_provider_name("OpenAI"), "openai");
        assert_eq!(llm_provider_name(" bedrock "), "aws.bedrock");
        assert_eq!(llm_provider_name("my-gateway"), "my-gateway");
        let now = Utc::now();
        let statement = build_provider_spend_statement(
            Uuid::nil(),
            utc_day_start(now),
            now,
            Some("Bedrock"),
            Some(" claude-opus-5-5 "),
        );
        let sql = &statement.sql;
        assert!(sql.starts_with("SELECT sum(value) AS total FROM MetricItemV3 WHERE projectId = "));
        assert_eq!(sql.matches("attributes[").count(), 2, "{sql}");
        let params: Vec<&String> = statement.params.values().collect();
        for wanted in [
            LLM_PROVIDER_COST_METRIC_NAME,
            "gen_ai.provider.name",
            "aws.bedrock",
            "gen_ai.request.model",
            "claude-opus-5-5",
        ] {
            assert!(
                params.iter().any(|param| param.as_str() == wanted),
                "{wanted}: {params:?}"
            );
        }
        // No scope: the whole bill.
        let whole =
            build_provider_spend_statement(Uuid::nil(), utc_day_start(now), now, None, Some(" "));
        assert!(!whole.sql.contains("attributes["), "{}", whole.sql);
    }

    #[test]
    fn the_summary_says_what_was_not_done() {
        let sweep = BudgetSweep {
            evaluated: 3,
            failed: 1,
            not_reached: 2,
            first_error: Some("timeout".to_string()),
        };
        assert_eq!(
            sweep.summary(),
            "evaluated 3 LLM cost budget(s); 1 failed (timeout); 2 not reached before the run's time ran out; the next run starts with them"
        );
    }
}
