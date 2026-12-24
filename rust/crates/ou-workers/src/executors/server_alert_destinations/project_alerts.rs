//! Alerts in a OneUptime project: on another OneUptime, through its API with a key of the project,
//! or on this server, as the project's own alerts are opened and resolved.
//!
//! One alert is opened for each thing that stopped, and kept until it is over. People resolve
//! alerts by hand too, so one that was kept is looked at before it is taken for open.

use super::*;
use crate::executors::support::table;
use async_trait::async_trait;
use chrono::Utc;
use ou_admin::health_history::iso;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgService};
use sqlx::PgPool;
use uuid::Uuid;

/// Why a project did not do what it was asked.
#[derive(Debug)]
struct NotDone {
    said: String,
    /// It said no to what was asked. Else it was not reached, or something failed there.
    is_refusal: bool,
}

impl NotDone {
    fn refused(said: impl Into<String>) -> Self {
        Self {
            said: said.into(),
            is_refusal: true,
        }
    }

    /// It answered, but not what was asked.
    fn unclear(said: impl Into<String>) -> Self {
        Self {
            said: said.into(),
            is_refusal: false,
        }
    }
}

impl From<PostResult> for NotDone {
    fn from(answer: PostResult) -> Self {
        Self {
            is_refusal: (400..500).contains(&answer.status_code) && answer.status_code != 429,
            said: answer.said.unwrap_or_else(|| NO_REASON.to_string()),
        }
    }
}

impl From<DbError> for NotDone {
    fn from(err: DbError) -> Self {
        Self {
            is_refusal: err.is_refusal(),
            said: err.to_string(),
        }
    }
}

impl From<sqlx::Error> for NotDone {
    fn from(err: sqlx::Error) -> Self {
        Self::unclear(err.to_string())
    }
}

/// A project that takes a server's alerts.
#[async_trait]
trait AlertProject: Send + Sync {
    /// Its most severe alert severity, of those that are not archived.
    async fn severity(&self) -> Result<Option<String>, NotDone>;

    /// Its label [`ONEUPTIME_SERVER_ALERT_LABEL`], made when it has none.
    async fn label(&self) -> Result<String, NotDone>;

    /// Whether it has this on-call policy, not archived: an archived one pages nobody.
    async fn has_policy(&self, policy_id: &str) -> Result<bool, NotDone>;

    /// Creates an alert, and answers its ID.
    async fn create(&self, alert: Map<String, Value>) -> Result<String, NotDone>;

    /// Whether an alert is over: resolved, in a state after that, or gone.
    async fn is_over(&self, alert_id: &str) -> Result<bool, NotDone>;

    /// Moves an alert to the project's resolved state.
    async fn resolve(&self, alert_id: &str) -> Result<(), NotDone>;
}

// ============================================================================
// Telling a project
// ============================================================================

impl ServerAlertDestinationSender {
    /// One event to a OneUptime project, keeping the alert it has open in `open`.
    pub(super) async fn send_to_project(
        &self,
        destination: &ServerAlertDestination,
        event: &DestinationEvent,
        open: &mut DestinationOpens,
        now: DateTime<Utc>,
    ) -> Taken {
        let another = AnotherOneUptime {
            poster: &self.poster,
            destination,
        };
        let this_server = ThisServer {
            pool: &self.pool,
            service: &self.service,
            destination,
        };
        let project: &dyn AlertProject = if is_on_this_server(destination) {
            &this_server
        } else {
            &another
        };
        let told = if is_opening(event) {
            tell_it_goes_on(project, &destination.on_call_policy_id, event, open, now).await
        } else {
            tell_it_is_over(project, event, open, now)
                .await
                .map(|()| None)
        };
        match told {
            Ok(said) => Taken { took: true, said },
            Err(err) => Taken::refused(err.said),
        }
    }
}

/// Opens an alert unless the one kept is still open, and answers what it had to open without.
async fn tell_it_goes_on(
    project: &dyn AlertProject,
    policy_id: &str,
    event: &DestinationEvent,
    open: &mut DestinationOpens,
    now: DateTime<Utc>,
) -> Result<Option<String>, NotDone> {
    let key = &event.finding_key;
    let kept = open
        .get(key)
        .and_then(|kept| Some((kept.clone(), kept.alert_id.clone()?)));
    if let Some((kept, alert_id)) = kept {
        match project.is_over(&alert_id).await {
            Ok(false) => {
                let still_open = DestinationOpen {
                    is_resolve_pending: false,
                    ..kept
                };
                open.insert(key.clone(), still_open);
                return Ok(None);
            }
            // Somebody resolved it, and the thing goes on: they hear of it by an alert of its own.
            Ok(true) => {
                open.remove(key);
            }
            // One that should have been resolved may well be: rather one alert too many than an
            // outage nobody hears of.
            Err(_) if kept.is_resolve_pending => {}
            Err(err) => return Err(err),
        }
    }
    let (alert_id, without) = open_alert(project, policy_id, event).await?;
    let opened = DestinationOpen {
        opened_at: iso(now),
        alert_id: Some(alert_id),
        is_resolve_pending: false,
    };
    open.insert(key.clone(), opened);
    Ok(without)
}

/// Resolves the alert kept, if there is one. One that cannot be resolved now stays, to try again.
async fn tell_it_is_over(
    project: &dyn AlertProject,
    event: &DestinationEvent,
    open: &mut DestinationOpens,
    now: DateTime<Utc>,
) -> Result<(), NotDone> {
    let key = &event.finding_key;
    let Some(alert_id) = open.get(key).and_then(|kept| kept.alert_id.clone()) else {
        open.remove(key);
        return Ok(());
    };
    let mut resolved = project.resolve(&alert_id).await;
    // Somebody may have been there first. A key may resolve alerts that may not read them.
    let is_over = match &resolved {
        Err(err) if err.is_refusal => {
            says_it_is_over(&err.said) || matches!(project.is_over(&alert_id).await, Ok(true))
        }
        _ => false,
    };
    if is_over {
        resolved = Ok(());
    }
    keep_open(open, key, false, resolved.is_ok(), now);
    resolved
}

/// Whether a refused move to Resolved says that the alert is in that state, or in one after it.
fn says_it_is_over(said: &str) -> bool {
    said.contains(SAME_STATE) || said.contains("Alert cannot transition to ")
}

/// Opens an alert: its ID, and what it had to be opened without.
async fn open_alert(
    project: &dyn AlertProject,
    policy_id: &str,
    event: &DestinationEvent,
) -> Result<(String, Option<String>), NotDone> {
    let severity = project.severity().await?.ok_or_else(|| {
        NotDone::refused("The project has no alert severity to open the alert at.")
    })?;
    let mut alert = record([
        ("title", json!(alert_title(event))),
        ("description", json!(alert_description(event))),
        ("alertSeverityId", json!(severity)),
    ]);
    let mut without = Vec::new();
    match project.label().await {
        Ok(label) => {
            alert.insert("labels".to_string(), json!([{ "_id": label }]));
        }
        Err(err) => without.push(format!(
            "The alert was opened without the label {ONEUPTIME_SERVER_ALERT_LABEL}: {}",
            err.said
        )),
    }
    if !policy_id.is_empty() {
        // A key that may not read policies may still name one: the project says no if it is gone.
        if project.has_policy(policy_id).await.unwrap_or(true) {
            let policies = json!([{ "_id": policy_id }]);
            alert.insert("onCallDutyPolicies".to_string(), policies);
        } else {
            without.push("The alert was opened without its on-call policy, which is archived or no longer in the project.".to_string());
        }
    }
    let alert_id = project.create(alert).await?;
    Ok((alert_id, (!without.is_empty()).then(|| without.join(" "))))
}

fn record<const N: usize>(columns: [(&str, Value); N]) -> Map<String, Value> {
    Map::from_iter(columns.map(|(column, value)| (column.to_string(), value)))
}

/// An ID as the API writes it: text, or an `ObjectID`'s `{ value }`.
fn read_id(record: Option<&Map<String, Value>>) -> Option<String> {
    let id = record?.get("_id")?;
    id.as_str()
        .or_else(|| id.get("value")?.as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

// ============================================================================
// On another OneUptime
// ============================================================================

struct AnotherOneUptime<'a> {
    poster: &'a DestinationPoster,
    destination: &'a ServerAlertDestination,
}

impl AnotherOneUptime<'_> {
    async fn call(&self, route: &str, body: &Value) -> Result<Map<String, Value>, NotDone> {
        let url = format!("{}/api{route}", self.destination.url.trim_end_matches('/'));
        let key = [("apikey", self.destination.key.clone())];
        let answer = self.poster.post(&url, body, &key, None, None).await;
        if !answer.took {
            return Err(answer.into());
        }
        Ok(match answer.data {
            Some(Value::Object(answer)) => answer,
            _ => Map::new(),
        })
    }

    /// The first record of a list: in the list's own order, where that is asked for too.
    async fn first(
        &self,
        route: &str,
        query: &Map<String, Value>,
        select: &Value,
    ) -> Result<Option<Map<String, Value>>, NotDone> {
        let mut asked = json!({"query": query, "select": select, "limit": 1, "skip": 0});
        if select.get("order").is_some() {
            asked["sort"] = json!({"order": "ASC"});
        }
        match self.call(route, &asked).await?.remove("data") {
            Some(Value::Array(list)) => Ok(list.first().and_then(Value::as_object).cloned()),
            _ => Err(NotDone::unclear(
                "The address did not answer as a OneUptime does.",
            )),
        }
    }

    /// The ID of the first record of a list that is not archived. A OneUptime from before that
    /// kind of record could be archived refuses the question: there it is the first of all.
    async fn first_in_use(
        &self,
        route: &str,
        mut query: Map<String, Value>,
        select: Value,
    ) -> Result<Option<String>, NotDone> {
        let of_all = query.clone();
        query.insert("isArchived".to_string(), json!(false));
        let found = match self.first(route, &query, &select).await {
            Err(err) if err.is_refusal => self.first(route, &of_all, &select).await,
            answered => answered,
        }?;
        Ok(read_id(found.as_ref()))
    }

    async fn resolved_state(&self) -> Result<Map<String, Value>, NotDone> {
        let query = record([("isResolvedState", json!(true))]);
        let select = json!({"_id": true, "order": true});
        self.first("/alert-state/get-list", &query, &select)
            .await?
            .ok_or_else(|| NotDone::refused("The project has no resolved alert state."))
    }
}

#[async_trait]
impl AlertProject for AnotherOneUptime<'_> {
    async fn severity(&self) -> Result<Option<String>, NotDone> {
        let select = json!({"_id": true, "order": true});
        self.first_in_use("/alert-severity/get-list", Map::new(), select)
            .await
    }

    async fn label(&self) -> Result<String, NotDone> {
        let named = record([("name", json!(ONEUPTIME_SERVER_ALERT_LABEL))]);
        let found = self
            .first_in_use("/label/get-list", named, json!({"_id": true}))
            .await;
        if let Ok(Some(label)) = found {
            return Ok(label);
        }
        let label = json!({"data": {
            "name": ONEUPTIME_SERVER_ALERT_LABEL,
            "color": ONEUPTIME_SERVER_ALERT_LABEL_COLOR,
            "description": "Alerts OneUptime opens about a server it runs on (Outage Notifications).",
        }});
        let made = self.call("/label", &label).await?;
        read_id(Some(&made))
            .ok_or_else(|| NotDone::unclear("The OneUptime did not say which label it made."))
    }

    async fn has_policy(&self, policy_id: &str) -> Result<bool, NotDone> {
        let this_one = record([("_id", json!(policy_id))]);
        self.first_in_use(
            "/on-call-duty-policy/get-list",
            this_one,
            json!({"_id": true}),
        )
        .await
        .map(|found| found.is_some())
    }

    async fn create(&self, alert: Map<String, Value>) -> Result<String, NotDone> {
        let created = self.call("/alert", &json!({ "data": alert })).await?;
        read_id(Some(&created))
            .ok_or_else(|| NotDone::unclear("The OneUptime did not say which alert it opened."))
    }

    async fn is_over(&self, alert_id: &str) -> Result<bool, NotDone> {
        let select = json!({
            "_id": true,
            "currentAlertState": {"_id": true, "isResolvedState": true, "order": true},
        });
        let this_one = record([("_id", json!(alert_id))]);
        let alert = self.first("/alert/get-list", &this_one, &select).await?;
        let Some(alert) = alert else {
            return Ok(true);
        };
        let state = alert
            .get("currentAlertState")
            .filter(|state| state.is_object())
            .ok_or_else(|| {
                NotDone::unclear("The OneUptime did not say which state the alert is in.")
            })?;
        if state.get("isResolvedState") == Some(&json!(true)) {
            return Ok(true);
        }
        let Some(order) = state.get("order").and_then(Value::as_f64) else {
            return Ok(false);
        };
        let resolved = self.resolved_state().await?;
        let resolved = resolved.get("order").and_then(Value::as_f64);
        Ok(resolved.is_some_and(|resolved| order >= resolved))
    }

    async fn resolve(&self, alert_id: &str) -> Result<(), NotDone> {
        let state = read_id(Some(&self.resolved_state().await?));
        let moved = json!({"data": {"alertId": alert_id, "alertStateId": state}});
        self.call("/alert-state-timeline", &moved).await.map(|_| ())
    }
}

// ============================================================================
// On this server
// ============================================================================

struct ThisServer<'a> {
    pool: &'a PgPool,
    service: &'a PgService,
    destination: &'a ServerAlertDestination,
}

impl ThisServer<'_> {
    fn project(&self) -> Result<Uuid, NotDone> {
        Uuid::parse_str(&self.destination.project_id)
            .map_err(|_| NotDone::refused("The project to open the alert in is not an ID."))
    }

    fn alert(alert_id: &str) -> Result<Uuid, NotDone> {
        Uuid::parse_str(alert_id)
            .map_err(|_| NotDone::refused("The alert to resolve is not an ID."))
    }

    /// Creates a record as OneUptime itself does, so its hooks page and notify.
    async fn create_record(
        &self,
        name: &'static str,
        project: Uuid,
        mut data: Map<String, Value>,
    ) -> Result<String, NotDone> {
        data.insert("projectId".to_string(), json!(project.to_string()));
        let table = table(name).map_err(NotDone::unclear)?;
        let create = CreateBy::new(data, InteractionProps::root());
        let created = self.service.create_with(table, create).await?;
        read_id(Some(&created.record)).ok_or_else(|| NotDone::unclear(NO_REASON))
    }
}

#[async_trait]
impl AlertProject for ThisServer<'_> {
    async fn severity(&self) -> Result<Option<String>, NotDone> {
        let severity: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" IS NOT TRUE
               ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(self.project()?)
        .fetch_optional(self.pool)
        .await?;
        Ok(severity.map(|id| id.to_string()))
    }

    async fn label(&self) -> Result<String, NotDone> {
        let project = self.project()?;
        let found: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Label"
               WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
                 AND "isArchived" IS NOT TRUE
               LIMIT 1"#,
        )
        .bind(project)
        .bind(ONEUPTIME_SERVER_ALERT_LABEL)
        .fetch_optional(self.pool)
        .await?;
        if let Some(label) = found {
            return Ok(label.to_string());
        }
        let label = record([
            ("name", json!(ONEUPTIME_SERVER_ALERT_LABEL)),
            ("color", json!(ONEUPTIME_SERVER_ALERT_LABEL_COLOR)),
            (
                "description",
                json!("Alerts OneUptime opens about the server it runs on (Outage Notifications)."),
            ),
        ]);
        self.create_record("Label", project, label).await
    }

    async fn has_policy(&self, policy_id: &str) -> Result<bool, NotDone> {
        let Ok(policy) = Uuid::parse_str(policy_id) else {
            return Ok(false);
        };
        let found: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "OnCallDutyPolicy"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                 AND "isArchived" IS NOT TRUE"#,
        )
        .bind(policy)
        .bind(self.project()?)
        .fetch_optional(self.pool)
        .await?;
        Ok(found.is_some())
    }

    async fn create(&self, mut alert: Map<String, Value>) -> Result<String, NotDone> {
        alert.insert("isCreatedAutomatically".to_string(), json!(true));
        self.create_record("Alert", self.project()?, alert).await
    }

    async fn is_over(&self, alert_id: &str) -> Result<bool, NotDone> {
        let is_over: Option<bool> = sqlx::query_scalar(
            r#"SELECT "now"."isResolvedState" IS TRUE
                      OR COALESCE("now"."order" >= (
                        SELECT MIN("resolved"."order") FROM "AlertState" AS "resolved"
                        WHERE "resolved"."projectId" = "Alert"."projectId"
                          AND "resolved"."isResolvedState" = TRUE
                          AND "resolved"."deletedAt" IS NULL
                      ), FALSE)
               FROM "Alert"
               LEFT JOIN "AlertState" AS "now" ON "now"."_id" = "Alert"."currentAlertStateId"
               WHERE "Alert"."_id" = $1 AND "Alert"."deletedAt" IS NULL"#,
        )
        .bind(Self::alert(alert_id)?)
        .fetch_optional(self.pool)
        .await?;
        Ok(is_over.unwrap_or(true))
    }

    async fn resolve(&self, alert_id: &str) -> Result<(), NotDone> {
        // The alert's own project: the destination may name another one by now.
        let to: Option<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "Alert"."projectId", "AlertState"."_id"
               FROM "Alert"
               JOIN "AlertState" ON "AlertState"."projectId" = "Alert"."projectId"
               WHERE "Alert"."_id" = $1 AND "Alert"."deletedAt" IS NULL
                 AND "AlertState"."isResolvedState" = TRUE AND "AlertState"."deletedAt" IS NULL
               ORDER BY "AlertState"."order" ASC NULLS LAST, "AlertState"."createdAt" ASC
               LIMIT 1"#,
        )
        .bind(Self::alert(alert_id)?)
        .fetch_optional(self.pool)
        .await?;
        let (project, state) =
            to.ok_or_else(|| NotDone::refused("The project has no resolved alert state."))?;
        let moved = record([
            ("alertId", json!(alert_id)),
            ("alertStateId", json!(state.to_string())),
            ("isOwnerNotified", json!(false)),
        ]);
        self.create_record("AlertStateTimeline", project, moved)
            .await
            .map(|_| ())
    }
}
