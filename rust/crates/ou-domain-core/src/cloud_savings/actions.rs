//! Acting on a saving from OneUptime (Node's `CloudSavingsActions.ts`): what the Savings
//! page's Apply does, and its approval card's Approve, Dismiss and Undo.
//!
//! - offer: what Apply would do, for its dialog - the change, what it saves, whether it can
//!   be undone, who must approve it and whether the person asking may; or why it cannot be
//!   made from here.
//! - apply: asks for it. Someone who may approve it makes it at once, as themself; anyone
//!   else's waits on an approval card for an owner. A change that cannot be undone takes two
//!   people's approvals where the project asks for two.
//! - approve, dismiss (with a reason), undo: by an owner (or an admin, for a resource nobody
//!   owns), or by whoever asked for or approved it.
//!
//! Every change of state is a claim (a conditional update): of two presses at once exactly
//! one acts. Approve and undo claim the change leased to the request, then take its first
//! step at once ([`Engine::advance`]); the step job takes the rest.
//!
//! Every change a saving's plan offers is made, in each cloud, as Node made it: a stop, a
//! resize, a volume type, a clean-up (a disk, a snapshot, an image, an address). One declared
//! in code is offered as a pull request instead ([`code_fix::fix_in_code`]).

use super::code_fix::{self, SavingsCodeTasks};
use super::environment::{self, Readings};
use super::feed::{self, FeedEvent};
use super::owners::{self, EditCheck, Owners};
use super::plan::{self, Facts, NotOffered, Plan};
use super::runner::{
    clamp_text, is_kind_allowed, savings_access, ActionRow, Engine, LONG_TEXT, ORIGIN_PERSON,
    ORIGIN_RULE, SHORT_TEXT, STATUS_APPLIED, STATUS_APPLIED_WITHOUT_ASKING, STATUS_APPLYING,
    STATUS_DISMISSED, STATUS_FAILED, STATUS_PROPOSED, STEP_LEASE,
};
use super::starts::KEPT_TRIES_SQL;
use crate::DomainError;
use chrono::{DateTime, Utc};
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Why a dismissal needs a reason.
pub const DISMISS_REASON_REQUIRED: &str =
    "Say why the change is dismissed: the owners and the timeline see it.";

/// Why a person who may not edit cloud resources cannot ask for a change.
pub const MAY_NOT_REQUEST: &str =
    "You may not act on this project's savings: it takes permission to edit its cloud resources.";

/// What a saving that is not there answers, and one that whoever asks does not read.
pub(super) const SAVING_NOT_FOUND: &str =
    "This saving was not found: the recommender may no longer make it. Refresh the page.";

const NO_LONGER_PROPOSED: &str =
    "This change is no longer waiting for an approval. Refresh the page.";
const SOMEONE_ELSE_ACTED: &str =
    "Someone else acted on this change at the same moment. Refresh the page.";

/// A database read or write that failed.
pub(crate) fn read_failed(error: sqlx::Error) -> DomainError {
    DomainError::Internal(error.to_string())
}

/// What asking for a saving's pull request answers on a server built without OneUptime AI's
/// Code tasks.
pub const PULL_REQUEST_NOT_SERVED_MESSAGE: &str =
    "Opening a pull request for a saving is not served by this OneUptime server.";

/// Who asks, about which project, and what reaches what they ask about.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    /// The project's database.
    pub pool: &'a PgPool,
    /// The person.
    pub props: &'a InteractionProps,
    /// The project, as its id is written in a request.
    pub project: &'a str,
    /// The project.
    pub project_id: Uuid,
    /// Whether plans limit what a project may do.
    pub billing_enabled: bool,
    /// When they ask.
    pub now: DateTime<Utc>,
    /// What starts OneUptime AI's Code tasks, when the server has them.
    pub code_tasks: Option<&'a dyn SavingsCodeTasks>,
}

impl Ask<'_> {
    fn edit_check(&self) -> EditCheck<'_> {
        EditCheck {
            pool: self.pool,
            billing_enabled: self.billing_enabled,
        }
    }

    fn user(&self) -> Option<Uuid> {
        owners::user_of(self.props)
    }
}

/// A saving (`CloudCostRecommendation`), as its change is decided on.
#[derive(Debug, Clone)]
pub struct Recommendation {
    /// The saving.
    pub id: Uuid,
    /// Its account.
    pub cloud_account_id: Uuid,
    /// The resource OneUptime holds it for.
    pub cloud_resource_id: Option<Uuid>,
    /// `aws`, `azure` or `gcp`.
    pub provider: String,
    /// The recommender's own id of it.
    pub recommendation_id: String,
    /// The resource's Region.
    pub region: String,
    /// The resource's id in its cloud.
    pub resource_id: String,
    /// The resource's type.
    pub resource_type: String,
    /// The resource's name, as the recommender said it.
    pub resource_name: String,
    /// `rightsize`, `idle`, `commitment`, ...
    pub kind: String,
    /// What the recommender says to do.
    pub action: String,
    /// What it is now.
    pub current_configuration: String,
    /// What it should be.
    pub recommended_configuration: String,
    /// What it saves a month.
    pub monthly_savings: f64,
    /// In what currency.
    pub currency: String,
}

/// Everything about a saving its change is decided on (Node's `CloudSavingContext`).
#[derive(Debug, Clone)]
pub struct Saving {
    /// The saving.
    pub recommendation: Recommendation,
    /// Its account's id in its cloud.
    pub account_cloud_id: String,
    /// Its account's connection.
    pub cloud_connection_id: Option<Uuid>,
    /// The resource's name in OneUptime, when OneUptime holds it.
    pub resource_name: Option<String>,
    /// The resource's tags, when OneUptime holds it.
    pub resource_tags: Option<Map<String, Value>>,
    /// Whether OneUptime holds the resource.
    pub has_resource: bool,
    /// The change, or why OneUptime does not make it.
    pub plan: Result<Plan, NotOffered>,
    /// The resource's environment, as a person reads it and as nobody's change reads it.
    pub readings: Readings,
    /// What the connection lets OneUptime change: `off`, `clean-up` or `resize`.
    pub access: &'static str,
    /// Whether the connection lets OneUptime make it now (`CloudSavingsConnectionState`).
    pub connection_state: &'static str,
}

fn text(row: &sqlx::postgres::PgRow, column: &str) -> Result<String, sqlx::Error> {
    Ok(row
        .try_get::<Option<String>, _>(column)?
        .unwrap_or_default())
}

/// Cached cloud account facts for batch savings evaluation (`CloudSavingsActions.readSavingOf`).
#[derive(Debug, Clone)]
pub struct AccountCacheEntry {
    /// Cloud account / subscription / project ID.
    pub account_cloud_id: String,
    /// Account-level environment setting (`Production`, `NonProduction`, etc.).
    pub environment: String,
    /// Linked cloud connection row ID.
    pub cloud_connection_id: Option<Uuid>,
}

/// Cached cloud connection facts for batch savings evaluation (`CloudSavingsActions.readSavingOf`).
#[derive(Debug, Clone)]
pub struct ConnectionCacheEntry {
    /// Connection `config` JSON.
    pub config: Option<Value>,
    /// Whether the connection is enabled.
    pub is_enabled: Option<bool>,
}

/// AI rule attribution written onto a rule-originated `CloudSavingsAction`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RuleAttribution<'a> {
    /// `AutoRemediationRule._id`.
    pub id: Option<Uuid>,
    /// `AutoRemediationRule.name`.
    pub name: Option<&'a str>,
}

impl Recommendation {
    /// Reads a `CloudCostRecommendation` row from SQL columns.
    pub fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            cloud_account_id: row.try_get("cloudAccountId")?,
            cloud_resource_id: row.try_get("cloudResourceId")?,
            provider: text(row, "provider")?,
            recommendation_id: text(row, "recommendationId")?,
            region: text(row, "region")?,
            resource_id: text(row, "resourceId")?,
            resource_type: text(row, "resourceType")?,
            resource_name: text(row, "resourceName")?,
            kind: text(row, "kind")?,
            action: text(row, "action")?,
            current_configuration: text(row, "currentConfiguration")?,
            recommended_configuration: text(row, "recommendedConfiguration")?,
            monthly_savings: row
                .try_get::<Option<f64>, _>("monthlySavings")?
                .filter(|amount| amount.is_finite())
                .unwrap_or(0.0),
            currency: text(row, "currency")?,
        })
    }
}

/// A saving and everything its change is decided on, read as OneUptime: the person asking
/// may read savings, not connections (`readSaving`).
pub async fn read_saving(
    pool: &PgPool,
    project_id: Uuid,
    recommendation_id: Uuid,
) -> Result<Saving, DomainError> {
    let Some(row) = sqlx::query(
        r#"SELECT "_id", "cloudAccountId", "cloudResourceId", "provider", "recommendationId",
                  "region", "resourceId", "resourceType", "resourceName", "kind", "action",
                  "currentConfiguration", "recommendedConfiguration",
                  "monthlySavings"::float8 AS "monthlySavings", "currency"
           FROM "CloudCostRecommendation"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(recommendation_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(read_failed)?
    else {
        return Err(DomainError::NotFound(SAVING_NOT_FOUND.to_string()));
    };
    let recommendation = Recommendation::from_row(&row).map_err(read_failed)?;
    let mut accounts = HashMap::new();
    let mut connections = HashMap::new();
    read_saving_of(
        pool,
        project_id,
        recommendation,
        &mut accounts,
        &mut connections,
    )
    .await
}

/// Builds the full [`Saving`] context for an already-loaded [`Recommendation`], caching
/// `CloudAccount` and `CloudConnection` lookups across a batch (`CloudSavingsActions.readSavingOf`).
pub async fn read_saving_of(
    pool: &PgPool,
    project_id: Uuid,
    recommendation: Recommendation,
    accounts: &mut HashMap<Uuid, Option<AccountCacheEntry>>,
    connections: &mut HashMap<Uuid, Option<ConnectionCacheEntry>>,
) -> Result<Saving, DomainError> {
    let account = if let Some(cached) = accounts.get(&recommendation.cloud_account_id) {
        cached.clone()
    } else {
        let fetched = sqlx::query(
            r#"SELECT "accountId", "environment", "cloudConnectionId" FROM "CloudAccount"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(recommendation.cloud_account_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(read_failed)?
        .map(|row| -> Result<AccountCacheEntry, sqlx::Error> {
            Ok(AccountCacheEntry {
                account_cloud_id: text(&row, "accountId")?,
                environment: text(&row, "environment")?,
                cloud_connection_id: row.try_get("cloudConnectionId")?,
            })
        })
        .transpose()
        .map_err(read_failed)?;
        accounts.insert(recommendation.cloud_account_id, fetched.clone());
        fetched
    };
    let Some(account) = account else {
        return Err(DomainError::NotFound(
            "The saving's cloud account was not found.".to_string(),
        ));
    };
    let account_cloud_id = account.account_cloud_id;
    let account_environment = account.environment;
    let cloud_connection_id = account.cloud_connection_id;
    let connection = match cloud_connection_id {
        Some(id) => {
            if let Some(cached) = connections.get(&id) {
                cached.clone()
            } else {
                let fetched = sqlx::query(
                    r#"SELECT "config", "isEnabled" FROM "CloudConnection"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(project_id)
                .fetch_optional(pool)
                .await
                .map_err(read_failed)?
                .map(|row| -> Result<ConnectionCacheEntry, sqlx::Error> {
                    Ok(ConnectionCacheEntry {
                        config: row.try_get("config")?,
                        is_enabled: row.try_get("isEnabled")?,
                    })
                })
                .transpose()
                .map_err(read_failed)?;
                connections.insert(id, fetched.clone());
                fetched
            }
        }
        None => None,
    };
    let resource = match recommendation.cloud_resource_id {
        Some(id) => sqlx::query(
            r#"SELECT "name", "cloudTags" FROM "CloudResource"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(read_failed)?,
        None => None,
    };
    let (has_resource, resource_name, resource_tags, labels) =
        match (&resource, recommendation.cloud_resource_id) {
            (Some(row), Some(id)) => {
                let labels: Vec<Option<String>> = sqlx::query_scalar(
                    r#"SELECT l."name" FROM "CloudResourceLabel" crl
                   INNER JOIN "Label" l ON l."_id" = crl."labelId"
                   WHERE crl."cloudResourceId" = $1 AND l."deletedAt" IS NULL"#,
                )
                .bind(id)
                .fetch_all(pool)
                .await
                .map_err(read_failed)?;
                let tags: Option<Value> = row.try_get("cloudTags").map_err(read_failed)?;
                (
                    true,
                    Some(text(row, "name").map_err(read_failed)?),
                    tags.and_then(|tags| tags.as_object().cloned()),
                    labels.into_iter().flatten().collect::<Vec<String>>(),
                )
            }
            _ => (false, None, None, Vec::new()),
        };
    let plan = plan::plan_of(&Facts {
        provider: &recommendation.provider,
        kind: &recommendation.kind,
        action: &recommendation.action,
        resource_id: &recommendation.resource_id,
        region: &recommendation.region,
        current_configuration: &recommendation.current_configuration,
        recommended_configuration: &recommendation.recommended_configuration,
        account_id: &account_cloud_id,
    });
    let readings = environment::readings(
        resource_tags.as_ref(),
        Some(account_environment.as_str()),
        &labels,
    );
    let access = savings_access(connection.as_ref().and_then(|c| c.config.as_ref()));
    let connection_state = if cloud_connection_id.is_none() {
        "NoConnection"
    } else if connection
        .as_ref()
        .is_none_or(|c| c.is_enabled == Some(false))
    {
        "ConnectionOff"
    } else if access == "off" {
        "SavingsActionsOff"
    } else if plan
        .as_ref()
        .is_ok_and(|plan| !is_kind_allowed(access, plan.kind))
    {
        "ResizeNotGranted"
    } else {
        "Ready"
    };
    Ok(Saving {
        recommendation,
        account_cloud_id,
        cloud_connection_id,
        resource_name,
        resource_tags,
        has_resource,
        plan,
        readings,
        access,
        connection_state,
    })
}

/// Refused with why, before anything is asked of the cloud (`assertCanBeMade`).
fn assert_can_be_made(saving: &Saving) -> Result<&Plan, DomainError> {
    let Ok(plan) = saving.plan.as_ref() else {
        return Err(DomainError::BadData(
            "OneUptime cannot make this change from here. Make it in your cloud's console."
                .to_string(),
        ));
    };
    let refusal = match saving.connection_state {
        "NoConnection" => "This account was found through no cloud connection, so OneUptime cannot change it.",
        "ConnectionOff" => "The account's cloud connection is gone or turned off, so OneUptime cannot change it.",
        "SavingsActionsOff" => "Turn on \"Savings actions\" on the account's cloud connection and run its updated setup command: it grants the narrow access this needs.",
        "ResizeNotGranted" => "Set the account's cloud connection's Savings actions to \"Stop, start, clean up and resize\" and run its updated setup command: resizing restarts the resource, so it is granted on its own.",
        _ => return Ok(plan),
    };
    Err(DomainError::BadData(refusal.to_string()))
}

/// Whether the project asks two approvals of a change that cannot be undone.
async fn needs_two_approvals(
    pool: &PgPool,
    project_id: Uuid,
    undo: &str,
) -> Result<bool, DomainError> {
    if undo != plan::UNDO_NEVER {
        return Ok(false);
    }
    let asks: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "requireTwoApprovalsForRiskierFixes" FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(read_failed)?;
    Ok(asks.flatten().unwrap_or(false))
}

/// The change of a saving already waiting or under way, if there is one: `(id, status)`.
async fn find_open_action(
    pool: &PgPool,
    project_id: Uuid,
    cloud_account_id: Uuid,
    recommendation_id: &str,
) -> Result<Option<(Uuid, String)>, DomainError> {
    let row = sqlx::query(
        r#"SELECT "_id", "status" FROM "CloudSavingsAction"
           WHERE "projectId" = $1 AND "cloudAccountId" = $2 AND "recommendationId" = $3
             AND "status" IN ('Proposed', 'Applying', 'Undoing') AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(cloud_account_id)
    .bind(recommendation_id)
    .fetch_optional(pool)
    .await
    .map_err(read_failed)?;
    row.map(|row| -> Result<_, sqlx::Error> { Ok((row.try_get("_id")?, row.try_get("status")?)) })
        .transpose()
        .map_err(read_failed)
}

/// What Apply would do, for the dialog that asks (`offer`).
pub async fn offer(ask: Ask<'_>, recommendation_id: Uuid) -> Result<Value, DomainError> {
    let saving = read_saving(ask.pool, ask.project_id, recommendation_id).await?;
    let recommendation = &saving.recommendation;
    let owners = owners::owners_of(ask.pool, ask.project_id, recommendation.cloud_resource_id)
        .await
        .map_err(read_failed)?;
    // The dialog starts with the final snapshot ticked.
    let undo = saving
        .plan
        .as_ref()
        .ok()
        .map(|plan| plan::undo_of(plan.kind, plan.final_snapshot.is_some()));
    let open = find_open_action(
        ask.pool,
        ask.project_id,
        recommendation.cloud_account_id,
        &recommendation.recommendation_id,
    )
    .await?;
    let mut answer = Map::new();
    answer.insert(
        "cloudCostRecommendationId".into(),
        json!(recommendation.id.to_string()),
    );
    answer.insert("provider".into(), json!(recommendation.provider));
    let resource_name = [
        saving.resource_name.as_deref().unwrap_or(""),
        &recommendation.resource_name,
        &recommendation.resource_id,
    ]
    .into_iter()
    .find(|name| !name.is_empty())
    .unwrap_or("");
    answer.insert("resourceName".into(), json!(resource_name));
    answer.insert("resourceId".into(), json!(recommendation.resource_id));
    answer.insert("resourceType".into(), json!(recommendation.resource_type));
    answer.insert("region".into(), json!(recommendation.region));
    if let Some(resource) = recommendation.cloud_resource_id {
        answer.insert("cloudResourceId".into(), json!(resource.to_string()));
    }
    answer.insert(
        "monthlySavings".into(),
        json!(recommendation.monthly_savings),
    );
    answer.insert(
        "currency".into(),
        json!(if recommendation.currency.is_empty() {
            "USD"
        } else {
            recommendation.currency.as_str()
        }),
    );
    match &saving.plan {
        Ok(plan) => {
            answer.insert("kind".into(), json!(plan.kind));
            if let Some(from) = &plan.from {
                answer.insert("from".into(), json!(from));
            }
            if let Some(to) = &plan.to {
                answer.insert("to".into(), json!(to));
            }
            answer.insert("restarts".into(), json!(plan.restarts));
            if let Some(final_snapshot) = plan.final_snapshot {
                answer.insert("finalSnapshot".into(), json!(final_snapshot));
            }
            if let Some(undo) = undo {
                answer.insert("undo".into(), json!(undo));
            }
        }
        Err(not_offered) => {
            answer.insert("notOffered".into(), json!(not_offered.as_str()));
        }
    }
    if recommendation.kind == plan::SAVING_COMMITMENT {
        if let Some(url) = plan::purchase_url(&recommendation.provider) {
            answer.insert("purchaseUrl".into(), json!(url));
        }
    }
    answer.insert("connectionState".into(), json!(saving.connection_state));
    if let Some(connection) = saving.cloud_connection_id {
        answer.insert("cloudConnectionId".into(), json!(connection.to_string()));
    }
    answer.insert("savingsActionsAccess".into(), json!(saving.access));
    answer.insert(
        "environment".into(),
        json!(saving.readings.reading.environment.as_str()),
    );
    answer.insert(
        "environmentSource".into(),
        json!(saving.readings.reading.source.as_str()),
    );
    answer.insert("owners".into(), owners.users_json());
    answer.insert("ownerTeams".into(), owners.teams_json());
    answer.insert(
        "approvedBy".into(),
        json!(if owners.has_owners() {
            "owners"
        } else {
            "admins"
        }),
    );
    answer.insert(
        "canApprove".into(),
        json!(
            owners::is_approver(
                ask.edit_check(),
                ask.props,
                &owners,
                ask.project,
                recommendation.cloud_resource_id,
            )
            .await?
        ),
    );
    answer.insert(
        "canRequest".into(),
        json!(owners::can_request(ask.props, ask.project)),
    );
    answer.insert(
        "needsTwoApprovals".into(),
        json!(match undo {
            Some(undo) => needs_two_approvals(ask.pool, ask.project_id, undo).await?,
            None => false,
        }),
    );
    if saving.plan.is_ok() {
        if let Some(declared) =
            code_fix::declared_in_code(ask.code_tasks, ask.project_id, &saving).await
        {
            answer.insert("declaredInCode".into(), declared);
        }
    }
    if let Some((id, status)) = open {
        answer.insert("openActionId".into(), json!(id.to_string()));
        answer.insert("openActionStatus".into(), json!(status));
    }
    Ok(Value::Object(answer))
}

/// What an apply, approve, dismiss or undo came to (`CloudSavingsActionResult`).
fn result(id: Uuid, status: &str) -> Value {
    json!({ "actionId": id.to_string(), "status": status })
}

/// Takes the change's first step, and answers where it got to (`stepAndAnswer`).
async fn step_and_answer(
    engine: &Engine,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Value, DomainError> {
    engine.advance(id, now).await.map_err(read_failed)?;
    let after = sqlx::query(
        r#"SELECT "status", "summary", "failureMessage" FROM "CloudSavingsAction"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(&engine.pool)
    .await
    .map_err(read_failed)?;
    let (status, summary, failure): (String, Option<String>, Option<String>) = match after {
        Some(row) => (
            row.try_get("status").map_err(read_failed)?,
            row.try_get("summary").map_err(read_failed)?,
            row.try_get("failureMessage").map_err(read_failed)?,
        ),
        None => (STATUS_APPLYING.to_string(), None, None),
    };
    let said = if status == STATUS_FAILED {
        failure
    } else {
        summary
    };
    let mut answer = result(id, &status);
    if let (Some(said), Some(answer)) =
        (said.filter(|said| !said.is_empty()), answer.as_object_mut())
    {
        answer.insert("summary".into(), json!(said));
    }
    Ok(answer)
}

/// The change, read for a person's approve, dismiss or undo (`readAction`).
async fn read_action(ask: &Ask<'_>, id: Uuid) -> Result<ActionRow, DomainError> {
    Engine::load_in_project(ask.pool, id, ask.project_id)
        .await
        .map_err(read_failed)?
        .ok_or_else(|| DomainError::NotFound("This change was not found.".to_string()))
}

/// Apply, pressed on a saving: the change is asked for - and made at once when the person
/// may approve it and no second approval is needed (`apply`).
pub async fn apply(
    ask: Ask<'_>,
    engine: &Engine,
    recommendation_id: Uuid,
    final_snapshot: bool,
) -> Result<Value, DomainError> {
    let Some(user) = ask.user() else {
        return Err(DomainError::NotAuthorized(
            "Sign in to act on a saving.".to_string(),
        ));
    };
    if !owners::can_request(ask.props, ask.project) {
        return Err(DomainError::NotAuthorized(MAY_NOT_REQUEST.to_string()));
    }
    let saving = read_saving(ask.pool, ask.project_id, recommendation_id).await?;
    let plan = assert_can_be_made(&saving)?;
    let recommendation = &saving.recommendation;
    if let Some((id, status)) = find_open_action(
        ask.pool,
        ask.project_id,
        recommendation.cloud_account_id,
        &recommendation.recommendation_id,
    )
    .await?
    {
        return Ok(result(id, &status));
    }
    let id = Uuid::new_v4();
    let final_snapshot = plan.final_snapshot == Some("always")
        || (plan.final_snapshot == Some("offered") && final_snapshot);
    let resource_id = if recommendation.resource_id.is_empty() {
        &plan.target.id
    } else {
        &recommendation.resource_id
    };
    let resource_name = [
        saving.resource_name.as_deref().unwrap_or(""),
        &recommendation.resource_name,
    ]
    .into_iter()
    .find(|name| !name.is_empty())
    .unwrap_or(&plan.target.id);
    sqlx::query(
        r#"INSERT INTO "CloudSavingsAction"
           ("_id", "version", "createdAt", "updatedAt", "projectId", "cloudAccountId",
            "cloudConnectionId", "cloudResourceId", "recommendationId", "provider", "kind",
            "status", "origin", "environment", "resourceId", "resourceName", "resourceType",
            "region", "fromConfiguration", "toConfiguration", "finalSnapshot", "undo",
            "monthlySavings", "currency", "target", "progress", "undoProgress",
            "requestedByUserId", "createdByActorType")
           VALUES ($1, 1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15,
                   $16, $17, $18, $19, $20, $21, $22, $23, '{}'::jsonb, '{}'::jsonb, $24,
                   'System')"#,
    )
    .bind(id)
    .bind(ask.now)
    .bind(ask.project_id)
    .bind(recommendation.cloud_account_id)
    .bind(saving.cloud_connection_id)
    .bind(recommendation.cloud_resource_id)
    .bind(clamp_text(&recommendation.recommendation_id, LONG_TEXT))
    .bind(&recommendation.provider)
    .bind(plan.kind)
    .bind(STATUS_PROPOSED)
    .bind(ORIGIN_PERSON)
    .bind(saving.readings.reading.environment.as_str())
    .bind(clamp_text(resource_id, LONG_TEXT))
    .bind(clamp_text(resource_name, SHORT_TEXT))
    .bind(clamp_text(&recommendation.resource_type, SHORT_TEXT))
    .bind(clamp_text(&recommendation.region, SHORT_TEXT))
    .bind(clamp_text(plan.from.as_deref().unwrap_or(""), SHORT_TEXT))
    .bind(clamp_text(plan.to.as_deref().unwrap_or(""), SHORT_TEXT))
    .bind(final_snapshot)
    .bind(plan::undo_of(plan.kind, final_snapshot))
    .bind(recommendation.monthly_savings.max(0.0))
    .bind(if recommendation.currency.is_empty() {
        "USD"
    } else {
        recommendation.currency.as_str()
    })
    .bind(serde_json::to_value(&plan.target).unwrap_or_else(|_| json!({})))
    .bind(user)
    .execute(ask.pool)
    .await
    .map_err(read_failed)?;
    let created = read_action(&ask, id).await?;
    let owners = owners::owners_of(ask.pool, ask.project_id, created.cloud_resource_id)
        .await
        .map_err(read_failed)?;
    if !owners::is_approver(
        ask.edit_check(),
        ask.props,
        &owners,
        ask.project,
        created.cloud_resource_id,
    )
    .await?
    {
        feed::write(
            ask.pool,
            FeedEvent::Proposed,
            &created,
            None,
            Some(user),
            ask.now,
        )
        .await;
        return Ok(result(id, STATUS_PROPOSED));
    }
    approve_as(ask, engine, created, Some(owners)).await
}

/// An owner's approval: the change is made as them, at once - or, for a change that cannot
/// be undone where the project asks for two, recorded as the first of two (`approve`).
pub async fn approve(ask: Ask<'_>, engine: &Engine, action_id: Uuid) -> Result<Value, DomainError> {
    let action = read_action(&ask, action_id).await?;
    approve_as(ask, engine, action, None).await
}

async fn approve_as(
    ask: Ask<'_>,
    engine: &Engine,
    action: ActionRow,
    owners: Option<Owners>,
) -> Result<Value, DomainError> {
    if action.status != STATUS_PROPOSED {
        return Err(DomainError::BadData(NO_LONGER_PROPOSED.to_string()));
    }
    let owners = match owners {
        Some(owners) => owners,
        None => owners::owners_of(ask.pool, ask.project_id, action.cloud_resource_id)
            .await
            .map_err(read_failed)?,
    };
    let user = ask
        .user()
        .filter(|_| owners::can_approve(ask.props, &owners, ask.project))
        .ok_or_else(|| owners.refusal())?;
    owners::assert_may_change_resource(
        ask.edit_check(),
        ask.props,
        ask.project,
        action.cloud_resource_id,
    )
    .await?;
    let first = action.first_approved_by_user_id;
    if needs_two_approvals(ask.pool, ask.project_id, &action.undo).await? {
        match first {
            None => {
                let recorded = sqlx::query(
                    r#"UPDATE "CloudSavingsAction"
                       SET "status" = 'Proposed', "firstApprovedByUserId" = $2,
                           "firstApprovedAt" = $3, "updatedAt" = $3, "version" = "version" + 1
                       WHERE "_id" = $1 AND "status" = 'Proposed' AND "deletedAt" IS NULL
                         AND "firstApprovedByUserId" IS NULL"#,
                )
                .bind(action.id)
                .bind(user)
                .bind(ask.now)
                .execute(ask.pool)
                .await
                .map_err(read_failed)?
                .rows_affected();
                if recorded == 0 {
                    return Err(DomainError::BadData(
                        "Someone else approved this change at the same moment. Refresh the page."
                            .to_string(),
                    ));
                }
                let mut answer = result(action.id, STATUS_PROPOSED);
                if let Some(answer) = answer.as_object_mut() {
                    answer.insert("waitsForSecondApproval".into(), json!(true));
                }
                return Ok(answer);
            }
            Some(first) if first == user => {
                return Err(DomainError::BadData(
                    "You approved this change already. It cannot be undone, so a second person must approve it too."
                        .to_string(),
                ));
            }
            Some(_) => {}
        }
    }
    let claimed = sqlx::query(
        r#"UPDATE "CloudSavingsAction"
           SET "status" = 'Applying', "approvedByUserId" = $2, "approvedAt" = $3,
               "nextStepAt" = $4, "updatedAt" = $3, "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Proposed' AND "deletedAt" IS NULL
             AND ($5::uuid IS NULL OR "firstApprovedByUserId" = $5)"#,
    )
    .bind(action.id)
    .bind(user)
    .bind(ask.now)
    .bind(ask.now + STEP_LEASE)
    .bind(first)
    .execute(ask.pool)
    .await
    .map_err(read_failed)?
    .rows_affected();
    if claimed == 0 {
        return Err(DomainError::BadData(SOMEONE_ELSE_ACTED.to_string()));
    }
    step_and_answer(engine, action.id, ask.now).await
}

/// A person's no, with why: by an owner, or whoever asked for it (`dismiss`).
pub async fn dismiss(
    ask: Ask<'_>,
    action_id: Uuid,
    reason: Option<&Value>,
) -> Result<Value, DomainError> {
    let reason = reason.and_then(Value::as_str).map(str::trim).unwrap_or("");
    if reason.is_empty() {
        return Err(DomainError::BadData(DISMISS_REASON_REQUIRED.to_string()));
    }
    let action = read_action(&ask, action_id).await?;
    if action.status != STATUS_PROPOSED {
        return Err(DomainError::BadData(NO_LONGER_PROPOSED.to_string()));
    }
    let owners = owners::owners_of(ask.pool, ask.project_id, action.cloud_resource_id)
        .await
        .map_err(read_failed)?;
    let user = ask
        .user()
        .filter(|user| {
            action.requested_by_user_id == Some(*user)
                || owners::can_approve(ask.props, &owners, ask.project)
        })
        .ok_or_else(|| owners.refusal())?;
    let dismiss_reason = clamp_text(reason, LONG_TEXT);
    let claimed = sqlx::query(
        r#"UPDATE "CloudSavingsAction"
           SET "status" = 'Dismissed', "dismissedByUserId" = $2, "dismissedAt" = $3,
               "dismissReason" = $4, "updatedAt" = $3, "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Proposed' AND "deletedAt" IS NULL"#,
    )
    .bind(action.id)
    .bind(user)
    .bind(ask.now)
    .bind(&dismiss_reason)
    .execute(ask.pool)
    .await
    .map_err(read_failed)?
    .rows_affected();
    if claimed == 0 {
        return Err(DomainError::BadData(SOMEONE_ELSE_ACTED.to_string()));
    }
    let mut dismissed = action;
    dismissed.status = STATUS_DISMISSED.to_string();
    dismissed.dismiss_reason = Some(dismiss_reason);
    feed::write(
        ask.pool,
        FeedEvent::Dismissed,
        &dismissed,
        None,
        Some(user),
        ask.now,
    )
    .await;
    Ok(result(dismissed.id, STATUS_DISMISSED))
}

/// Takes a change back: by an owner, or whoever approved it. What cannot be undone says
/// why (`undo`).
pub async fn undo(ask: Ask<'_>, engine: &Engine, action_id: Uuid) -> Result<Value, DomainError> {
    let action = read_action(&ask, action_id).await?;
    if action.status != STATUS_APPLIED && action.status != STATUS_APPLIED_WITHOUT_ASKING {
        return Err(DomainError::BadData(
            "Only a change that was made and stands can be undone. Refresh the page.".to_string(),
        ));
    }
    if action.undo == plan::UNDO_NEVER {
        return Err(DomainError::BadData(
            "This change cannot be undone: what it deleted or released is gone.".to_string(),
        ));
    }
    let owners = owners::owners_of(ask.pool, ask.project_id, action.cloud_resource_id)
        .await
        .map_err(read_failed)?;
    let user = ask
        .user()
        .filter(|user| {
            action.approved_by_user_id == Some(*user)
                || owners::can_approve(ask.props, &owners, ask.project)
        })
        .ok_or_else(|| owners.refusal())?;
    owners::assert_may_change_resource(
        ask.edit_check(),
        ask.props,
        ask.project,
        action.cloud_resource_id,
    )
    .await?;
    let claimed = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "CloudSavingsAction"
           SET "status" = 'Undoing', "undoneByUserId" = $2,
               "undoProgress" = $3 || {KEPT_TRIES_SQL},
               "nextStepAt" = $4, "updatedAt" = $5, "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = $6 AND "deletedAt" IS NULL"#
    )))
    .bind(action.id)
    .bind(user)
    .bind(json!({ "from": action.status }))
    .bind(ask.now + STEP_LEASE)
    .bind(ask.now)
    .bind(&action.status)
    .execute(ask.pool)
    .await
    .map_err(read_failed)?
    .rows_affected();
    if claimed == 0 {
        return Err(DomainError::BadData(SOMEONE_ELSE_ACTED.to_string()));
    }
    step_and_answer(engine, action.id, ask.now).await
}

/// Inserts a rule-originated `CloudSavingsAction` row matching Node's
/// `CloudSavingsActions.buildAction`.
#[allow(clippy::too_many_arguments)]
async fn insert_rule_action(
    pool: &PgPool,
    project_id: Uuid,
    saving: &Saving,
    plan: &Plan,
    status: &str,
    rule: RuleAttribution<'_>,
    summary: Option<&str>,
    next_step_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<ActionRow, DomainError> {
    let id = Uuid::new_v4();
    let recommendation = &saving.recommendation;
    // A rule's delete of a disk always takes its final snapshot first (`finalSnapshot: true`).
    let final_snapshot = plan.final_snapshot.is_some();
    let resource_id = if recommendation.resource_id.is_empty() {
        &plan.target.id
    } else {
        &recommendation.resource_id
    };
    let resource_name = [
        saving.resource_name.as_deref().unwrap_or(""),
        &recommendation.resource_name,
    ]
    .into_iter()
    .find(|name| !name.is_empty())
    .unwrap_or(&plan.target.id);
    let summary_text = summary
        .filter(|s| !s.is_empty())
        .map(|s| clamp_text(s, LONG_TEXT));
    let rule_name = rule
        .name
        .filter(|n| !n.is_empty())
        .map(|n| clamp_text(n, SHORT_TEXT));

    sqlx::query(
        r#"INSERT INTO "CloudSavingsAction"
           ("_id", "version", "createdAt", "updatedAt", "projectId", "cloudAccountId",
            "cloudConnectionId", "cloudResourceId", "recommendationId", "provider", "kind",
            "status", "origin", "environment", "resourceId", "resourceName", "resourceType",
            "region", "fromConfiguration", "toConfiguration", "finalSnapshot", "undo",
            "monthlySavings", "currency", "target", "progress", "undoProgress",
            "summary", "nextStepAt", "autoRemediationRuleId", "autoRemediationRuleName",
            "createdByActorType")
           VALUES ($1, 1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15,
                   $16, $17, $18, $19, $20, $21, $22, $23, '{}'::jsonb, '{}'::jsonb,
                   $24, $25, $26, $27, 'System')"#,
    )
    .bind(id)
    .bind(now)
    .bind(project_id)
    .bind(recommendation.cloud_account_id)
    .bind(saving.cloud_connection_id)
    .bind(recommendation.cloud_resource_id)
    .bind(clamp_text(&recommendation.recommendation_id, LONG_TEXT))
    .bind(&recommendation.provider)
    .bind(plan.kind)
    .bind(status)
    .bind(ORIGIN_RULE)
    .bind(saving.readings.reading.environment.as_str())
    .bind(clamp_text(resource_id, LONG_TEXT))
    .bind(clamp_text(resource_name, SHORT_TEXT))
    .bind(clamp_text(&recommendation.resource_type, SHORT_TEXT))
    .bind(clamp_text(&recommendation.region, SHORT_TEXT))
    .bind(clamp_text(plan.from.as_deref().unwrap_or(""), SHORT_TEXT))
    .bind(clamp_text(plan.to.as_deref().unwrap_or(""), SHORT_TEXT))
    .bind(final_snapshot)
    .bind(plan::undo_of(plan.kind, final_snapshot))
    .bind(recommendation.monthly_savings.max(0.0))
    .bind(if recommendation.currency.is_empty() {
        "USD"
    } else {
        recommendation.currency.as_str()
    })
    .bind(serde_json::to_value(&plan.target).unwrap_or_else(|_| json!({})))
    .bind(summary_text)
    .bind(next_step_at)
    .bind(rule.id)
    .bind(rule_name)
    .execute(pool)
    .await
    .map_err(read_failed)?;

    Engine::load_in_project(pool, id, project_id)
        .await
        .map_err(read_failed)?
        .ok_or_else(|| DomainError::Internal("Created savings action not found.".to_string()))
}

/// A proposal for an owner, from an AI rule (or the project's defaults), with why it is proposed
/// rather than made (`CloudSavingsActions.propose`).
pub async fn propose(
    pool: &PgPool,
    project_id: Uuid,
    saving: &Saving,
    rule: RuleAttribution<'_>,
    reason: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ActionRow, DomainError> {
    let plan = saving.plan.as_ref().map_err(|_| {
        DomainError::BadData("OneUptime cannot make this change from here.".to_string())
    })?;
    let created = insert_rule_action(
        pool,
        project_id,
        saving,
        plan,
        STATUS_PROPOSED,
        rule,
        reason,
        None,
        now,
    )
    .await?;
    feed::write(pool, FeedEvent::Proposed, &created, None, None, now).await;
    Ok(created)
}

/// A change an AI rule makes without asking: created `Applying` with `nextStepAt = now`, taken
/// through its steps by the worker (`CloudSavingsActions.makeWithoutAsking`).
pub async fn make_without_asking(
    pool: &PgPool,
    project_id: Uuid,
    saving: &Saving,
    rule: RuleAttribution<'_>,
    now: DateTime<Utc>,
) -> Result<ActionRow, DomainError> {
    let plan = saving.plan.as_ref().map_err(|_| {
        DomainError::BadData("OneUptime cannot make this change from here.".to_string())
    })?;
    insert_rule_action(
        pool,
        project_id,
        saving,
        plan,
        STATUS_APPLYING,
        rule,
        None,
        Some(now),
        now,
    )
    .await
}

/// Expires `Proposed` actions whose recommendation is no longer made by the recommender
/// (`CloudSavingsActions.expireGone`). Leaves changes already under way to finish.
pub async fn expire_gone(
    pool: &PgPool,
    project_id: Uuid,
    cloud_account_ids: &[Uuid],
    current_recommendation_ids: &HashSet<String>,
    now: DateTime<Utc>,
) -> Result<usize, sqlx::Error> {
    if cloud_account_ids.is_empty() {
        return Ok(0);
    }
    let waiting = sqlx::query(
        r#"SELECT "_id", "recommendationId" FROM "CloudSavingsAction"
           WHERE "projectId" = $1
             AND "cloudAccountId" = ANY($2)
             AND "status" = 'Proposed'
             AND "deletedAt" IS NULL
           LIMIT 1000"#,
    )
    .bind(project_id)
    .bind(cloud_account_ids)
    .fetch_all(pool)
    .await?;

    let mut expired = 0usize;
    for row in waiting {
        let id: Uuid = row.try_get("_id")?;
        let Some(rec_id) = row
            .try_get::<Option<String>, _>("recommendationId")?
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if current_recommendation_ids.contains(&rec_id) {
            continue;
        }
        let updated = sqlx::query(
            r#"UPDATE "CloudSavingsAction"
               SET "status" = 'Expired',
                   "expiredAt" = $2,
                   "summary" = 'No longer needed: the recommender no longer makes this saving.',
                   "updatedAt" = $2,
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Proposed' AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(now)
        .execute(pool)
        .await?
        .rows_affected();
        expired += updated as usize;
    }
    Ok(expired)
}
