//! What a pull request opened from a conversation carries (Node's `ChatCarriedRecords` and
//! `CarriedRecords`, #9186, #9242): the incidents and alerts its words can come from.
//!
//! OneUptime AI writes a pull request's title and description in the conversation, and OneUptime
//! keeps a copy of both for the project's pull requests. The copy is read only by people who may
//! read every record it carries (`AiRunCondition::CarriesSeenRecords`):
//! - the conversation's subject: the incident or alert on whose page it was asked, and the one
//!   under whose investigation it is asked;
//! - every one the conversation opened by itself and found, in its newest messages;
//! - every one of a list it was shown whose title the pull request quotes. The others of the
//!   list are not carried: a list of fifty would tie the pull request to all fifty;
//! - every private one whose title the pull request quotes and which the person asking may read:
//!   an answer does not keep what each of its lists showed.
//!
//! What the model only paraphrased cannot be told for certain, and is not carried. A
//! conversation that cannot be read opens no pull request.

use std::collections::BTreeSet;

use futures::TryStreamExt as _;
use ou_db_pg::{DbError, PostgresErrorTranslator};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::page_context::collapse_white_space;
use super::store::AskAiStore;
use crate::setup_actions::reads::{read_as_person, row_id};
use crate::setup_actions::{ActionFailure, SetupActionContext};
use crate::tool_serialize::arg_string;

/// The action whose words are kept for others to read.
const OPEN_PULL_REQUEST: &str = "open_code_pull_request";
/// Why no pull request was opened: whom its words are for could not be told.
const NOT_READ: &str = "OneUptime could not read which incidents and alerts this conversation is about, so no pull request was opened. Nothing was written to the repository";

/// The newest messages of a conversation that are read (`MAX_CHAT_MESSAGES_READ`): more than a
/// turn shows the model again.
const MAX_MESSAGES_READ: i64 = 100;
/// The shortest title, in characters, a pull request is held to quote
/// (`MIN_QUOTED_TITLE_LENGTH`): a shorter one ("Outage") is a word or two that a pull request
/// writes for reasons of its own.
const MIN_QUOTED_TITLE_LENGTH: usize = 8;
/// The most private records of quoted titles that are carried, the newest first.
const MAX_PRIVATE_QUOTED: u32 = 100;

/// The incidents and alerts a row carries (`CarriedRecordIds`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CarriedRecords {
    pub(crate) incidents: BTreeSet<Uuid>,
    pub(crate) alerts: BTreeSet<Uuid>,
}

/// How a conversation names one of the two kinds of record.
#[derive(Debug)]
struct Kind {
    /// Its table, which is also what its page is called.
    table: &'static str,
    /// The argument that names one.
    id_argument: &'static str,
    /// The page of one, as a citation opens it.
    view: &'static str,
    /// A list of them, as an answer shows it.
    list: &'static str,
    /// The reads that take one as `id` too.
    reads: [&'static str; 3],
}

static INCIDENT: Kind = Kind {
    table: "Incident",
    id_argument: "incidentId",
    view: "IncidentView",
    list: "IncidentList",
    reads: [
        "query_incidents",
        "search_incidents",
        "get_incident_timeline",
    ],
};

static ALERT: Kind = Kind {
    table: "Alert",
    id_argument: "alertId",
    view: "AlertView",
    list: "AlertList",
    reads: ["query_alerts", "search_alerts", "get_alert_timeline"],
};

fn id_of(value: &Value) -> Option<Uuid> {
    Uuid::parse_str(value.as_str()?.trim()).ok()
}

/// Text as a quote is looked for in it: lower case, each run of white space one space.
fn normalized(text: &str) -> String {
    collapse_white_space(&text.to_lowercase())
}

fn quotes(normalized_text: &str, title: &str) -> bool {
    let title = normalized(title);
    title.chars().count() >= MIN_QUOTED_TITLE_LENGTH && normalized_text.contains(&title)
}

impl Kind {
    /// The records a citation names one by one, of a call that found something: by the page it
    /// opens, or by what the tool was asked with.
    fn opened_by(&self, citation: &Value) -> Vec<Uuid> {
        if !citation["rowCount"].as_f64().is_some_and(|rows| rows > 0.0) {
            return Vec::new();
        }
        let asked = &citation["queryArguments"];
        let mut named = vec![&asked[self.id_argument]];
        if citation["target"]["type"] == self.view {
            named.push(&citation["target"]["params"][self.id_argument]);
        }
        if self.reads.iter().any(|read| citation["toolName"] == *read) {
            named.push(&asked["id"]);
        }
        named.into_iter().filter_map(id_of).collect()
    }

    /// The records of a list an answer showed whose title `text` quotes.
    fn quoted_from(&self, widget: &Value, text: &str) -> Vec<Uuid> {
        if widget["type"] != self.list {
            return Vec::new();
        }
        let items = widget["data"]["items"].as_array();
        items
            .into_iter()
            .flatten()
            .filter(|item| {
                item["title"]
                    .as_str()
                    .is_some_and(|title| quotes(text, title))
            })
            .filter_map(|item| id_of(&item["id"]))
            .collect()
    }

    /// The private records whose title `text` quotes, of those the person may read: one they
    /// may not read was never in the conversation, and is not told of.
    async fn private_quoted(
        &self,
        ctx: &SetupActionContext,
        text: &str,
    ) -> Result<Vec<Uuid>, DbError> {
        // The table is one of the two above; every value is bound.
        let sql = format!(
            r#"SELECT "_id", "title" FROM "{}"
               WHERE "projectId" = $1 AND "isPrivate" IS TRUE AND "deletedAt" IS NULL"#,
            self.table
        );
        let mut rows = sqlx::query_as::<_, (Uuid, Option<String>)>(sqlx::AssertSqlSafe(sql))
            .bind(ctx.project_id)
            .fetch(&ctx.pool);
        let mut quoted = Vec::new();
        while let Some((id, title)) = rows
            .try_next()
            .await
            .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, Some(self.table)))?
        {
            if title.is_some_and(|title| quotes(text, &title)) {
                quoted.push(id.to_string());
            }
        }
        if quoted.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": quoted }),
        );
        let newest = Some(("createdAt", "DESC"));
        match read_as_person(ctx, self.table, query, &["_id"], newest, MAX_PRIVATE_QUOTED).await {
            Ok(rows) => Ok(rows.iter().filter_map(|row| row_id(row, "_id")).collect()),
            // They may read none of the project's.
            Err(
                DbError::NotAuthorized(_) | DbError::Forbidden(_) | DbError::PaymentRequired(_),
            ) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }
}

/// What the action `name` carries when it opens a pull request, read before anything is written
/// to the code host; nothing for another action.
pub(crate) async fn carried_by_action(
    ctx: &SetupActionContext,
    name: &str,
    args: &Map<String, Value>,
) -> Result<CarriedRecords, ActionFailure> {
    if name != OPEN_PULL_REQUEST {
        return Ok(CarriedRecords::default());
    }
    let words = |key: &str| arg_string(args, key).unwrap_or_default();
    carried_by_pull_request(ctx, words("title"), words("description"))
        .await
        .map_err(|error| {
            tracing::error!(project_id = %ctx.project_id, "What a pull request carries was not read: {error}");
            ActionFailure::Failed(NOT_READ.to_string())
        })
}

/// What the pull request that `ctx`'s conversation opens under this title and description
/// carries.
async fn carried_by_pull_request(
    ctx: &SetupActionContext,
    title: &str,
    description: &str,
) -> Result<CarriedRecords, DbError> {
    let text = normalized(&format!("{title}\n{description}"));
    let mut incident = None;
    let mut alert = None;
    let mut citations = Vec::new();
    let mut widgets = Vec::new();
    if let Some(conversation) = &ctx.conversation {
        let store = AskAiStore::new(ctx.pool.clone());
        (incident, alert) = store.thread_subject(conversation.id).await?;
        (citations, widgets) = store
            .citations_and_widgets(conversation.id, MAX_MESSAGES_READ)
            .await?;
        citations.extend_from_slice(&conversation.citations);
        widgets.extend_from_slice(&conversation.widgets);
    }
    let mut carried = CarriedRecords::default();
    for (kind, thread_of, ids) in [
        (&INCIDENT, incident, &mut carried.incidents),
        (&ALERT, alert, &mut carried.alerts),
    ] {
        ids.extend(thread_of);
        if let Some(page) = ctx.page.as_ref().filter(|page| page.kind == kind.table) {
            ids.extend(
                page.entity_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok()),
            );
        }
        ids.extend(citations.iter().flat_map(|each| kind.opened_by(each)));
        ids.extend(
            widgets
                .iter()
                .flat_map(|each| kind.quoted_from(each, &text)),
        );
        ids.extend(kind.private_quoted(ctx, &text).await?);
    }
    Ok(carried)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "7e1e0000-0000-4000-8000-000000000001";
    const OTHER: &str = "7e1e0000-0000-4000-8000-000000000002";
    const NONE: [Uuid; 0] = [];

    fn id(text: &str) -> Uuid {
        Uuid::parse_str(text).unwrap_or_default()
    }

    #[test]
    fn a_record_the_conversation_opened_by_itself_is_carried() {
        for citation in [
            json!({ "toolName": "get_incident_timeline", "rowCount": 3,
                    "queryArguments": { "incidentId": ID.to_uppercase() } }),
            json!({ "toolName": "query_incidents", "rowCount": 1, "queryArguments": { "id": ID } }),
            json!({ "toolName": "create_incident", "rowCount": 1,
                    "queryArguments": { "title": "Checkout fails" },
                    "target": { "type": "IncidentView", "params": { "incidentId": ID } } }),
        ] {
            assert_eq!(INCIDENT.opened_by(&citation), vec![id(ID)], "{citation}");
            assert_eq!(ALERT.opened_by(&citation), NONE, "{citation}");
        }
        let alert = json!({ "toolName": "add_alert_note", "rowCount": 1,
                            "queryArguments": { "alertId": OTHER, "note": "Seen" } });
        assert_eq!(ALERT.opened_by(&alert), vec![id(OTHER)]);
    }

    #[test]
    fn a_list_an_empty_result_and_another_record_open_none() {
        for citation in [
            json!({ "toolName": "query_incidents", "rowCount": 20, "queryArguments": {},
                    "target": { "type": "Incidents" } }),
            json!({ "toolName": "query_incidents", "rowCount": 0,
                    "queryArguments": { "incidentId": ID },
                    "target": { "type": "IncidentView", "params": { "incidentId": ID } } }),
            json!({ "toolName": "query_monitors", "rowCount": 1,
                    "queryArguments": { "id": ID, "monitorId": ID },
                    "target": { "type": "MonitorView", "params": { "monitorId": ID } } }),
            json!({ "toolName": "get_incident_timeline", "rowCount": 1,
                    "queryArguments": { "incidentId": "INC-42" } }),
            json!("C1"),
            Value::Null,
        ] {
            assert_eq!(INCIDENT.opened_by(&citation), NONE, "{citation}");
            assert_eq!(ALERT.opened_by(&citation), NONE, "{citation}");
        }
    }

    #[test]
    fn a_list_carries_only_the_records_whose_title_is_quoted() {
        let list = json!({ "type": "IncidentList", "data": { "items": [
            { "id": ID, "title": "Checkout fails  for EU cards" },
            { "id": OTHER, "title": "Outage" },
            { "id": "not-an-id", "title": "Checkout fails for EU cards" },
            { "id": OTHER, "title": 42 },
            null
        ] } });
        let text = normalized("fix: retry\nAn outage: CHECKOUT fails\tfor eu cards.");
        assert_eq!(INCIDENT.quoted_from(&list, &text), vec![id(ID)]);
        assert_eq!(ALERT.quoted_from(&list, &text), NONE);
        for unquoted in ["fix: retry the charge once", ""] {
            assert_eq!(INCIDENT.quoted_from(&list, &normalized(unquoted)), NONE);
        }
        let exceptions = json!({ "type": "ExceptionList", "data": list["data"] });
        assert_eq!(INCIDENT.quoted_from(&exceptions, &text), NONE);
    }
}
