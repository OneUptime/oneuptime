//! An OpenStack cloud's budgets, checked on what a reading just worked out (Node's
//! `Common/Server/Utils/OpenStack/OpenStackBudgetEvaluator.ts`).
//!
//! The same pattern as a connected cloud's budgets, and the same decision: [`decide`] says what a
//! budget raises from what it has spent, where that's heading and what it said already this
//! month. What differs is where the figures come from, a project's estimate as this reading worked
//! it out, and the words, which say estimate, because nobody's being asked to pay anything.
//!
//! While nothing has a price or a rate, there's nothing to compare, so a budget stays quiet and its
//! row says it hasn't been checked. That's a budget with no figures. It isn't a budget in good
//! shape.
//!
//! A project's budget alert reaches whoever that project's alerts go to: the owner and label rules
//! on the project, or on its domain, add to it as to any other alert of the project's (Node's
//! `OpenStackScopedRules`).

use crate::cloud_budgets::alerts::{
    create_alert, open_alert, resolve_alert, severity_id, NewAlert,
};
use crate::cloud_budgets::decide::{decide, AlertKind, AlertState, DecideInput, Spend};
use crate::cloud_budgets::words::{format_amount as format_currency_amount, to_fixed};
use crate::openstack_reach::openstack_scoped_rules::{self, ReachedProject, ScopedRecord};
use chrono::{DateTime, Datelike, Utc};
use ou_db_pg::DbError;
use ou_kubernetes::js_builtins::math_round;
use ou_model_hooks::budgets::read_cloud_budget_thresholds;
use ou_model_hooks::js;
use ou_openstack::spend::{month_start, SpendProject, SpendSummary};
use ou_openstack::usage::usage_month;
use ou_openstack::usage_refresh::Reading;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

/// How many of a cloud's budgets one reading checks (`LIMIT_PER_PROJECT`).
const BUDGETS_READ: i64 = 10_000;

/// What an alert of a month that is over is resolved with.
const MONTH_OVER: &str =
    "Resolved by OneUptime: the month this OpenStack budget alert was raised in is over.";

/// The cloud a reading's budgets are of.
#[derive(Debug, Clone)]
pub struct BudgetCloud {
    /// Its project.
    pub project_id: Uuid,
    /// The cloud.
    pub cloud_id: Uuid,
    /// Its name, as an alert names it.
    pub cloud_name: String,
}

/// What a budget reads (`OpenStackBudgetSpend`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudgetSpend {
    /// What its scope has used this month; `None` while nothing has a price.
    pub spent: Option<f64>,
    /// What this month is on course for.
    pub projected: Option<f64>,
}

/// `getOpenStackBudgetSpend`: one project's figures, or the whole cloud's with no project named.
pub fn budget_spend(
    open_stack_project_id: Option<&str>,
    summary: &SpendSummary,
    projects: &[SpendProject],
) -> BudgetSpend {
    let Some(id) = open_stack_project_id.filter(|id| !id.is_empty()) else {
        return BudgetSpend {
            spent: summary.this_month,
            projected: summary.on_course_for,
        };
    };
    let project = projects
        .iter()
        .find(|project| project.open_stack_project_id == id);
    BudgetSpend {
        spent: project.and_then(|project| project.this_month),
        projected: project.and_then(|project| project.on_course_for),
    }
}

/// `getOpenStackBudgetFingerprint`: what a budget's alert of a month is known by, so it is raised
/// once.
pub fn budget_fingerprint(budget_id: &str, month: &str, alert: &AlertKind) -> String {
    let kind = match alert {
        AlertKind::Threshold(threshold) => {
            format!("threshold-{}", js::to_string(&js::number_value(*threshold)))
        }
        _ => "projection".to_string(),
    };
    format!("openstack-budget:{budget_id}:{month}:{kind}")
}

/// `formatAmount`: CloudKitty doesn't say a currency, and a budget's figures aren't to be given
/// one that nobody set.
fn format_amount(amount: f64, currency: Option<&str>) -> String {
    match currency.filter(|currency| !currency.is_empty()) {
        Some(currency) => format_currency_amount(amount, currency),
        None => to_fixed(math_round(amount * 100.0) / 100.0, 2),
    }
}

/// The days of `now`'s month (`daysInUtcMonth`).
fn days_in_month(now: DateTime<Utc>) -> i64 {
    (month_start(now, 1) - month_start(now, 0)).num_days()
}

/// What an alert of a budget says (`describeOpenStackBudgetAlert`).
#[derive(Debug, Clone)]
pub struct BudgetAlertFacts<'a> {
    /// The budget's name.
    pub budget_name: &'a str,
    /// What it is of: "project web of OpenStack cloud east".
    pub scope: &'a str,
    /// What it allows a month.
    pub amount: f64,
    /// The price list's currency.
    pub currency: Option<&'a str>,
    /// What has been used.
    pub spent: f64,
    /// What the month is on course for.
    pub projected: f64,
    /// Now.
    pub now: DateTime<Utc>,
}

/// `describeOpenStackBudgetAlert`: an alert's title and description.
pub fn describe_budget_alert(facts: &BudgetAlertFacts<'_>, alert: &AlertKind) -> (String, String) {
    let amount = format_amount(facts.amount, facts.currency);
    let spent = format_amount(facts.spent, facts.currency);
    let projected = format_amount(facts.projected, facts.currency);
    let percent = if facts.amount > 0.0 {
        math_round((facts.spent / facts.amount) * 100.0)
    } else {
        0.0
    };
    let percent = js::to_string(&js::number_value(percent));
    let days_left = (days_in_month(facts.now) - i64::from(facts.now.day())).max(0);
    let days_word = if days_left == 1 { "day" } else { "days" };
    let (budget_name, scope) = (facts.budget_name, facts.scope);
    match alert {
        AlertKind::Threshold(threshold) => (
            format!(
                "OpenStack budget \"{budget_name}\" passed {}%",
                js::to_string(&js::number_value(*threshold))
            ),
            format!(
                "This month's estimated usage of {scope} is {spent} of the {amount} budget ({percent}%), with {days_left} {days_word} of the month to go. Holding what it holds now, the month is on course for {projected}. This is an estimate from your own prices or CloudKitty's rates, not a bill."
            ),
        ),
        _ => (
            format!("OpenStack budget \"{budget_name}\" is on course to be passed"),
            format!(
                "Holding what it holds now, this month's estimated usage of {scope} is on course for {projected}, over the {amount} budget. {spent} ({percent}%) has been used so far, with {days_left} {days_word} to go. This is an estimate from your own prices or CloudKitty's rates, not a bill."
            ),
        ),
    }
}

/// `getScope`: what a budget is of, in an alert's words.
fn budget_scope(
    open_stack_project_id: Option<&str>,
    cloud_name: &str,
    projects: &[SpendProject],
) -> String {
    let Some(id) = open_stack_project_id.filter(|id| !id.is_empty()) else {
        return format!("the whole of OpenStack cloud {cloud_name}");
    };
    let name = projects
        .iter()
        .find(|project| project.open_stack_project_id == id)
        .and_then(|project| project.name.as_deref())
        .filter(|name| !name.is_empty())
        .unwrap_or(id);
    format!("project {name} of OpenStack cloud {cloud_name}")
}

/// One budget, as `BUDGET_SELECT` reads it.
#[derive(Debug, Clone)]
struct Budget {
    id: Uuid,
    project_id: Uuid,
    name: Option<String>,
    open_stack_project_id: Option<String>,
    monthly_amount: Option<String>,
    alert_thresholds: Option<String>,
    alert_on_projection: Option<bool>,
    alert_severity_id: Option<Uuid>,
    alert_state: Option<Value>,
    on_call_policy_ids: Vec<Uuid>,
}

/// `evaluateCloud`: a cloud's budgets, on what a reading just worked out. One budget's trouble
/// stops none of the others. How many budgets there were.
pub async fn evaluate_cloud_budgets(
    deps: &ExecutorDeps,
    cloud: &BudgetCloud,
    reading: &Reading,
    now: DateTime<Utc>,
) -> Result<usize, String> {
    let budgets: Vec<Budget> = sqlx::query(
        r#"SELECT b."_id", b."projectId", b."name", b."openStackProjectId",
                  b."monthlyAmount"::text AS "monthlyAmount", b."alertThresholds",
                  b."alertOnProjection", b."alertSeverityId", b."alertState",
                  ARRAY(
                    SELECT p."onCallDutyPolicyId"
                    FROM "OpenStackBudgetOnCallDutyPolicy" p
                    JOIN "OnCallDutyPolicy" o
                      ON o."_id" = p."onCallDutyPolicyId" AND o."deletedAt" IS NULL
                    WHERE p."openStackBudgetId" = b."_id"
                  ) AS "onCallDutyPolicyIds"
           FROM "OpenStackBudget" b
           WHERE b."projectId" = $1 AND b."openStackCloudId" = $2
             AND b."isEnabled" = TRUE AND b."deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.cloud_id)
    .bind(BUDGETS_READ)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("its budgets could not be read: {error}"))?
    .iter()
    .map(|row| -> Result<Budget, sqlx::Error> {
        Ok(Budget {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            name: row.try_get("name")?,
            open_stack_project_id: row.try_get("openStackProjectId")?,
            monthly_amount: row.try_get("monthlyAmount")?,
            alert_thresholds: row.try_get("alertThresholds")?,
            alert_on_projection: row.try_get("alertOnProjection")?,
            alert_severity_id: row.try_get("alertSeverityId")?,
            alert_state: row.try_get("alertState")?,
            on_call_policy_ids: row.try_get("onCallDutyPolicyIds")?,
        })
    })
    .collect::<Result<_, _>>()
    .map_err(|error| format!("its budgets could not be read: {error}"))?;

    for budget in &budgets {
        if let Err(error) = evaluate(deps, cloud, reading, budget, now).await {
            tracing::error!(
                "OpenStack budget {} could not be checked: {error}",
                budget.id
            );
        }
    }
    Ok(budgets.len())
}

/// `evaluate`: one budget's month, its alerts raised and resolved, and what it says now.
async fn evaluate(
    deps: &ExecutorDeps,
    cloud: &BudgetCloud,
    reading: &Reading,
    budget: &Budget,
    now: DateTime<Utc>,
) -> Result<(), DbError> {
    let spend = budget_spend(
        budget.open_stack_project_id.as_deref(),
        &reading.summary,
        &reading.projects,
    );
    let is_known = spend.spent.is_some();
    let amount = budget
        .monthly_amount
        .as_deref()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|amount| amount.is_finite())
        .unwrap_or(0.0);

    // A month's alerts and thresholds, by the same decision every cloud budget takes.
    let as_spend = Spend {
        spent: spend.spent.unwrap_or(0.0),
        projected: spend.projected.or(spend.spent).unwrap_or(0.0),
        accounts_counted: u32::from(is_known),
        accounts_in_other_currencies: 0,
        top_services: Vec::new(),
    };
    let thresholds: Vec<f64> = read_cloud_budget_thresholds(
        &budget
            .alert_thresholds
            .clone()
            .map_or(Value::Null, Value::String),
    )
    .into_iter()
    .map(|threshold| threshold as f64)
    .collect();
    let state = AlertState::read(budget.alert_state.as_ref());
    let month = usage_month(now);
    let mut decision = decide(&DecideInput {
        amount,
        thresholds: &thresholds,
        alert_on_projection: budget.alert_on_projection != Some(false),
        alert_on_anomaly: true,
        anomaly_days: &[],
        spend: &as_spend,
        state: state.as_ref(),
        today: now.date_naive(),
        window_key: &month,
    });

    for alert_id in &decision.resolve_alert_ids {
        if let Ok(alert_id) = Uuid::parse_str(alert_id) {
            resolve_alert(
                deps,
                budget.project_id,
                alert_id,
                MONTH_OVER,
                "OpenStack budget",
            )
            .await;
        }
    }

    let scope = budget_scope(
        budget.open_stack_project_id.as_deref(),
        &cloud.cloud_name,
        &reading.projects,
    );
    for kind in decision.raise.clone() {
        let fingerprint = budget_fingerprint(&budget.id.to_string(), &decision.state.month, &kind);
        if open_alert(&deps.pool, budget.project_id, &fingerprint)
            .await?
            .is_some()
        {
            continue;
        }
        let Some(severity_id) =
            severity_id(&deps.pool, budget.project_id, budget.alert_severity_id).await?
        else {
            tracing::error!(
                "OpenStack budget {}: the project has no alert severity, so its alert could not be raised.",
                budget.id
            );
            continue;
        };
        let (title, description) = describe_budget_alert(
            &BudgetAlertFacts {
                budget_name: budget
                    .name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .unwrap_or("OpenStack budget"),
                scope: &scope,
                amount,
                currency: reading.summary.currency.as_deref(),
                spent: as_spend.spent,
                projected: as_spend.projected,
                now,
            },
            &kind,
        );
        // And it reaches whoever a project's alerts go to: the same rules as any other alert of
        // its, by the project and the domain this reading has it in.
        let reached: Vec<ReachedProject> = budget
            .open_stack_project_id
            .as_ref()
            .map(|project| {
                let domain_id = reading
                    .projects
                    .iter()
                    .find(|entry| &entry.open_stack_project_id == project)
                    .and_then(|entry| entry.domain_id.clone());
                vec![ReachedProject::new(project.clone(), domain_id)]
            })
            .unwrap_or_default();
        let rules = openstack_scoped_rules::read(
            &deps.service,
            &deps.pool,
            budget.project_id,
            Some(cloud.cloud_id),
            &reached,
        )
        .await;
        // On the cloud's own Alerts page, among everything else that's happening there, and to
        // whoever the budget's on-call policies page.
        let alert_id = create_alert(
            deps,
            &NewAlert {
                project_id: budget.project_id,
                title,
                description,
                root_cause: None,
                severity_id,
                fingerprint,
                on_call_policy_ids: budget.on_call_policy_ids.clone(),
                owner_user_ids: Vec::new(),
                owner_teams_ids: Vec::new(),
                open_stack_cloud_ids: vec![cloud.cloud_id],
                label_ids: rules
                    .label_ids
                    .iter()
                    .filter_map(|id| Uuid::parse_str(id).ok())
                    .collect(),
            },
        )
        .await?;
        if let Some(alert_id) = alert_id {
            openstack_scoped_rules::finish(
                &deps.service,
                &deps.pool,
                ScopedRecord::Alert,
                budget.project_id,
                alert_id,
                &rules,
            )
            .await;
            decision.state.alert_ids.push(alert_id.to_string());
        }
    }

    sqlx::query(
        r#"UPDATE "OpenStackBudget"
           SET "spentThisMonth" = $2::float8::numeric,
               "projectedThisMonth" = $3::float8::numeric,
               "lastCheckedAt" = $4,
               "alertState" = $5,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(budget.id)
    .bind(is_known.then_some(as_spend.spent))
    .bind(is_known.then_some(as_spend.projected))
    .bind(is_known.then_some(now))
    .bind(decision.state.to_json())
    .execute(&deps.pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, day, 9, 0, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn an_alert_says_estimate_and_counts_the_days_left() {
        let facts = BudgetAlertFacts {
            budget_name: "Web",
            scope: "project web of OpenStack cloud east",
            amount: 1000.0,
            currency: Some("EUR"),
            spent: 812.345,
            projected: 1210.0,
            now: at(29),
        };
        let (title, description) = describe_budget_alert(&facts, &AlertKind::Threshold(80.0));
        assert_eq!(title, "OpenStack budget \"Web\" passed 80%");
        assert_eq!(
            description,
            "This month's estimated usage of project web of OpenStack cloud east is €812.35 of the €1,000.00 budget (81%), with 1 day of the month to go. Holding what it holds now, the month is on course for €1,210.00. This is an estimate from your own prices or CloudKitty's rates, not a bill."
        );
        let (title, description) = describe_budget_alert(
            &BudgetAlertFacts {
                currency: None,
                now: at(2),
                ..facts
            },
            &AlertKind::Projection,
        );
        assert_eq!(title, "OpenStack budget \"Web\" is on course to be passed");
        assert_eq!(
            description,
            "Holding what it holds now, this month's estimated usage of project web of OpenStack cloud east is on course for 1210.00, over the 1000.00 budget. 812.35 (81%) has been used so far, with 28 days to go. This is an estimate from your own prices or CloudKitty's rates, not a bill."
        );
    }

    #[test]
    fn a_budget_is_known_by_its_month_and_what_it_said() {
        assert_eq!(
            budget_fingerprint("b1", "2026-11", &AlertKind::Threshold(100.0)),
            "openstack-budget:b1:2026-11:threshold-100"
        );
        assert_eq!(
            budget_fingerprint("b1", "2026-11", &AlertKind::Projection),
            "openstack-budget:b1:2026-11:projection"
        );
    }
}
