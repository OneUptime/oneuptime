//! The form that declares an incident, and what becomes of a sent one (Node's
//! `MicrosoftTeamsIncidentActions`, `SlackIncidentActions`, `WorkspaceIncidentDeclaredByHand` and
//! `WorkspaceIncidentSubscriberNotification`).
//!
//! It asks what "Declare Incident" in the Dashboard asks, and starts as that does: the project's
//! switches decide whether subscribers are told unless somebody unticks it, whether an on-call
//! policy has to be picked, and whether an incident that pages nobody starts acknowledged.

use ou_db_pg::table_permission::column_who_may;
use ou_db_pg::{DatabaseRequestType, DbError};
use ou_markdown::{cut_to_length, FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::column_writers::{column_permissions, holds_column_permission};
use serde_json::{json, Value};
use uuid::Uuid;

use super::choices::{ChoiceList, ListKind};
use super::from_alert::{alert_of_value, not_linked_answer, DeclaringAlert};
use super::resources::ResourcePicks;
use super::{picked, set_list, set_monitors, Created, Creates};
use crate::chat_answers::{bold_link, ChatAnswer};
use crate::chat_members::{write_refusal, ChatRefusal};
use crate::chat_reader::{id_of, number_of, text_of, ChatReader, Row};
use crate::router::user_routes::subscribers_told;

/// The longest an incident's title may be.
pub(crate) const MAX_TITLE_LENGTH: usize = 500;

/// The column that says whether status page subscribers are told of a new incident.
const TELLS_SUBSCRIBERS: &str = "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated";

const NO_POLICY_TO_PICK: &str = "This project requires an on-call policy when declaring an incident, and there are no active on-call policies you can select. Ask a Project Owner or Project Admin for access or declare the incident in OneUptime.";

/// What the form asks, and what it starts with.
#[derive(Debug, Clone)]
pub(crate) struct IncidentForm {
    pub(crate) title: String,
    /// The open alert it is declared from.
    pub(crate) alert: Option<DeclaringAlert>,
    pub(crate) severities: ChoiceList,
    /// Whether it asks for affected resources.
    pub(crate) asks_for_resources: bool,
    pub(crate) monitors: ChoiceList,
    pub(crate) monitor_statuses: ChoiceList,
    /// How "Notify Status Page Subscribers" starts; none when the form does not ask.
    pub(crate) tells_subscribers: Option<bool>,
    pub(crate) on_call_policies: ChoiceList,
    pub(crate) needs_a_policy: bool,
    pub(crate) labels: ChoiceList,
    starts_acknowledged: bool,
    is_ai_on: bool,
}

impl IncidentForm {
    pub(crate) const RESOURCES_PLACEHOLDER: &'static str = "Search hosts, clusters, databases…";
    pub(crate) const MONITORS_HINT: &'static str = "A monitor you pick here pauses its checks until the incident is resolved, unless it is set to keep monitoring during incidents.";
    pub(crate) const SUBSCRIBERS_LABEL: &'static str = "Status Page Subscribers";
    pub(crate) const SUBSCRIBERS_BOX: &'static str = "Notify Status Page Subscribers";
    pub(crate) const PICK_A_POLICY: &'static str = "Select at least one on-call policy.";

    /// Why the form asks for the affected resources.
    pub(crate) fn resources_hint(&self, product_name: &str) -> Option<String> {
        self.is_ai_on
            .then(|| format!("{product_name} AI investigates what you pick here, and can fix it."))
    }

    /// What the box asks. It says so when the project leaves it unticked.
    pub(crate) const fn subscribers_question(is_ticked: bool) -> &'static str {
        if is_ticked {
            "Should status page subscribers be notified when this incident is created?"
        } else {
            "Should status page subscribers be notified when this incident is created? Unticked by default in this project."
        }
    }

    /// What picking no on-call policy means.
    pub(crate) const fn policies_hint(&self) -> Option<&'static str> {
        if self.starts_acknowledged && !self.needs_a_policy {
            Some("Leave empty and the incident starts acknowledged, so no one is paged.")
        } else {
            None
        }
    }
}

/// The form, sent. Its fields have the names Node's forms gave them.
#[derive(Debug, Clone, Default)]
pub(crate) struct SubmittedIncident {
    title: String,
    description: String,
    severity: String,
    resources: ResourcePicks,
    monitors: Vec<String>,
    monitor_status: Option<String>,
    /// As the box was left; none for a form that did not ask.
    tells_subscribers: Option<bool>,
    on_call_policies: Vec<String>,
    labels: Vec<String>,
    /// What the form was opened from: "alert:<id>".
    declared_from: String,
}

impl SubmittedIncident {
    /// `declared_from` is what the form carried beside its fields.
    pub(crate) fn read(sent: &Row, declared_from: &str) -> Self {
        let text = |field: &str| text_of(sent, field).unwrap_or_default().to_owned();
        Self {
            title: text("incidentTitle"),
            description: text("incidentDescription"),
            severity: text("incidentSeverity"),
            resources: ResourcePicks::read(sent.get("affectedResources")),
            monitors: picked(sent, "incidentMonitors"),
            monitor_status: text_of(sent, "monitorStatus").map(str::to_owned),
            tells_subscribers: box_left(sent.get("notifyStatusPageSubscribers")),
            on_call_policies: picked(sent, "onCallDutyPolicies"),
            labels: picked(sent, "labels"),
            declared_from: declared_from.to_owned(),
        }
    }
}

/// How a box was left. Slack sends the options that are ticked, Microsoft Teams "true" or
/// "false". Anything else is no answer.
fn box_left(sent: Option<&Value>) -> Option<bool> {
    match sent? {
        Value::Array(ticked) => Some(!ticked.is_empty()),
        Value::Bool(is_ticked) => Some(*is_ticked),
        Value::String(is_ticked) => match is_ticked.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// How a project has incidents declared by hand.
struct Switches {
    tells_subscribers: bool,
    needs_a_policy: bool,
    starts_acknowledged: bool,
    is_ai_on: bool,
}

impl ChatReader<'_> {
    /// The form, for the member to fill in. In an alert's own channel it starts from that alert.
    pub(crate) async fn incident_form(
        &self,
        title: &str,
        channel_id: &str,
    ) -> Result<IncidentForm, ChatRefusal> {
        const CREATES: Creates = Creates::Incident;
        self.assert_creates(CREATES)?;
        // Slack takes a form for three seconds after somebody asked for it.
        let lists = async {
            tokio::try_join!(
                self.choices(ListKind::IncidentSeverities),
                self.choices(ListKind::Monitors),
                self.choices(ListKind::MonitorStatuses),
                self.choices(ListKind::OnCallPolicies),
                self.choices(ListKind::Labels),
                self.switches(),
            )
        };
        let (lists, alert, has_resources) = tokio::join!(
            lists,
            self.alert_of_channel(channel_id),
            self.has_resources()
        );
        let (severities, monitors, monitor_statuses, on_call_policies, labels, switches) =
            lists.map_err(|error| self.not_loaded(CREATES, &error))?;
        if severities.choices.is_empty() {
            let page = self.page("incidents/settings/severity");
            let page = page.map_or_else(String::new, |page| format!(" ({page})"));
            return Err(ChatRefusal::Said(format!(
                "An incident needs a severity, and this project has no incident severities yet. Add one in {} under Incidents → Settings → States & Severities → Incident Severity{page}, then try again.",
                self.product_name
            )));
        }
        if switches.needs_a_policy && on_call_policies.choices.is_empty() {
            return Err(ChatRefusal::Said(NO_POLICY_TO_PICK.to_owned()));
        }
        // No status page shows a private alert's incident.
        let is_private = alert.as_ref().is_some_and(|alert| alert.is_private);
        let is_asked = !is_private && self.may_choose_subscribers();
        let title = match (title.trim(), &alert) {
            ("", Some(alert)) => alert.title.as_str(),
            (title, _) => title,
        };
        Ok(IncidentForm {
            title: cut_to_length(title, MAX_TITLE_LENGTH).to_owned(),
            asks_for_resources: has_resources
                || alert
                    .as_ref()
                    .is_some_and(|alert| !alert.resources.is_empty()),
            alert,
            severities,
            monitors,
            monitor_statuses,
            tells_subscribers: is_asked.then_some(switches.tells_subscribers),
            on_call_policies,
            needs_a_policy: switches.needs_a_policy,
            labels,
            starts_acknowledged: switches.starts_acknowledged,
            is_ai_on: switches.is_ai_on,
        })
    }

    /// Declares the incident, as the member. A refusal leaves nothing behind.
    pub(crate) async fn declare_incident(
        &self,
        sent: &SubmittedIncident,
    ) -> Result<Created, ChatRefusal> {
        const CREATES: Creates = Creates::Incident;
        let refuse = |why: String| Err(ChatRefusal::Said(why));
        let failed = |error: DbError| write_refusal(error, CREATES.done());
        if sent.title.is_empty() || sent.description.is_empty() || sent.severity.is_empty() {
            return refuse("Unable to create incident: missing required fields (title, description, or severity).".to_owned());
        }
        self.assert_creates(CREATES)?;
        if sent.tells_subscribers.is_some() && !self.may_choose_subscribers() {
            let who_may =
                column_permissions("Incident", TELLS_SUBSCRIBERS, DatabaseRequestType::Create);
            return refuse(format!(
                "You do not have permission to choose whether status page subscribers are notified, so the incident was not declared. {} Open the form again to declare it without this choice.",
                column_who_may("create", &who_may)
            ));
        }
        let resources = self.linked_resources(&sent.resources).await;
        let resources = resources.map_err(failed)?;
        let alert = match alert_of_value(&sent.declared_from) {
            Some(id) => Some(self.alert_to_link(id).await),
            None => None,
        };
        let linked = alert.as_ref().filter(|alert| alert.refusal.is_none());

        let mut incident = Row::from_iter([
            ("title".to_owned(), json!(sent.title)),
            ("description".to_owned(), json!(sent.description)),
            ("incidentSeverityId".to_owned(), json!(sent.severity)),
        ]);
        set_monitors(&mut incident, &sent.monitors, sent.monitor_status.as_ref());
        set_list(&mut incident, "labels", &sent.labels);
        set_list(&mut incident, "onCallDutyPolicies", &sent.on_call_policies);
        resources.set_on(&mut incident);
        // It starts from the alert's title and resources, linked or not.
        if alert.as_ref().is_some_and(|alert| alert.is_private) {
            incident.insert("isPrivate".to_owned(), json!(true));
        }
        let tells_subscribers = match sent.tells_subscribers {
            Some(as_left) => Some(as_left),
            None => {
                let by_default = self.switches().await.map_err(failed)?.tells_subscribers;
                // An incident tells them unless it is told not to.
                (!by_default).then_some(false)
            }
        };
        if let Some(tells_subscribers) = tells_subscribers {
            incident.insert(TELLS_SUBSCRIBERS.to_owned(), json!(tells_subscribers));
        }
        let mut beside = Row::from_iter([("declaredByHand".to_owned(), json!(true))]);
        if let Some(alert) = linked {
            beside.insert("alertIdsToLink".to_owned(), json!([alert.id]));
        }

        // Once it exists nothing is told as a failure: whoever hears of one declares it again.
        let created = self.create(CREATES, incident, beside).await?;
        let mut paragraphs = vec![self.created_line(CREATES, &created)];
        paragraphs.extend(resources.line(linked.and_then(|alert| alert.name.as_ref())));
        if self.is_acknowledged(&created).await {
            let started = "Acknowledged as it was declared, so no one was paged.";
            paragraphs.push(FeedMarkdown::template(&[started], &[]));
        }
        paragraphs.push(subscribers_told(self.pool, self.service, self.member, &created).await);
        let paragraphs: Vec<MarkdownArg<'_>> =
            paragraphs.iter().map(MarkdownArg::Markdown).collect();
        let name = self.incident_name(&created);
        Ok(Created {
            confirmation: ChatAnswer::of(FeedMarkdown::join(&paragraphs, "\n\n")),
            left_out: not_linked_answer(&name, resources.not_linked, alert.as_ref()),
        })
    }

    /// "**[INC-43](link)**"
    fn incident_name(&self, created: &Row) -> MarkdownText {
        let page = id_of(created).and_then(|id| self.page(&format!("incidents/{id}")));
        bold_link(&number_of(created, "incidentNumber"), page.as_deref())
    }

    /// Whether the member may say of a new incident that subscribers are or are not told.
    fn may_choose_subscribers(&self) -> bool {
        holds_column_permission(
            &self.member.props,
            Some(&self.member.project_id.to_string()),
            "Incident",
            TELLS_SUBSCRIBERS,
            DatabaseRequestType::Create,
        )
    }

    async fn switches(&self) -> Result<Switches, DbError> {
        let (tells_subscribers, needs_a_policy, starts_acknowledged, is_ai_on) = sqlx::query_as(
            r#"SELECT COALESCE("notifyStatusPageSubscribersOfNewIncidentsByDefault", TRUE),
                      COALESCE("requireOnCallPolicyWhenDeclaringIncident", FALSE),
                      COALESCE("startIncidentsDeclaredByHandAcknowledged", FALSE),
                      COALESCE("enableAi", TRUE)
               FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(self.member.project_id)
        .fetch_one(self.pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(Switches {
            tells_subscribers,
            needs_a_policy,
            starts_acknowledged,
            is_ai_on,
        })
    }

    /// Whether an incident started acknowledged. One whose state cannot be read is not said to.
    async fn is_acknowledged(&self, created: &Row) -> bool {
        let state_id = text_of(created, "currentIncidentStateId").map(Uuid::try_parse);
        let Some(Ok(state_id)) = state_id else {
            return false;
        };
        let found: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "isAcknowledgedState" FROM "IncidentState" WHERE "_id" = $1"#,
        )
        .bind(state_id)
        .fetch_optional(self.pool)
        .await;
        matches!(found, Ok(Some(true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_is_read_as_each_chat_sends_it() {
        for (sent, left) in [
            (json!(["value"]), Some(true)),
            (json!([]), Some(false)),
            (json!("true"), Some(true)),
            (json!(" False "), Some(false)),
            (json!(true), Some(true)),
            (json!(""), None),
            (json!(null), None),
        ] {
            assert_eq!(box_left(Some(&sent)), left, "{sent}");
        }
        assert_eq!(box_left(None), None);
    }
}
