//! `query_data_security_issues`: what is wrong with how the stores keep their data, the greatest
//! risk first, or one issue with why it matters and how it is fixed on its store's cloud.

use super::rows::{issue_list_row, issue_row, Group};
use super::{
    bad_data, check_store, columns, id_asked, listed, one_of, store_asked, table_named, text,
    Answer, DataTypes, Reads, Told, MOST_ROWS,
};
use crate::data_security::actions::words::CitationTarget;
use crate::data_security::ai::group_names::describe_issue_group_cause;
use crate::data_security::checks::check_of;
use crate::data_security::grouping::GroupFacts;
use crate::data_security::issue_groups::{GroupFixState, IssueGroups};
use crate::data_security::reconciler::status;
use crate::data_security::risk::Severity;
use async_trait::async_trait;
use chrono::Utc;
use ou_ai::read_widgets::shown::figure;
use ou_ai::read_widgets::Column;
use ou_ai::setup_actions::words::{term, text as said, Sentence};
use ou_ai::tool_serialize::{arg_string, Page, Row};
use ou_db_pg::{DbError, InteractionProps, PgRow};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// Issues that can be asked for.
struct Listed {
    /// As they are asked for.
    word: &'static str,
    /// Their status; none for issues of every status.
    status: Option<&'static str>,
    /// What the list is called, and what the one of a single severity is.
    label: &'static str,
    of_severity: &'static str,
}

/// The open ones first: those are listed when nothing is said.
const LISTS: [Listed; 5] = [
    Listed {
        word: "open",
        status: Some(status::OPEN),
        label: "Data security issues (open) - {{count}} found",
        of_severity: "Data security issues (open, {{severity}}) - {{count}} found",
    },
    Listed {
        word: "accepted",
        status: Some(status::ACCEPTED),
        label: "Data security issues (accepted) - {{count}} found",
        of_severity: "Data security issues (accepted, {{severity}}) - {{count}} found",
    },
    Listed {
        word: "resolved",
        status: Some(status::RESOLVED),
        label: "Data security issues (resolved) - {{count}} found",
        of_severity: "Data security issues (resolved, {{severity}}) - {{count}} found",
    },
    Listed {
        word: "not-an-issue",
        status: Some(status::NOT_AN_ISSUE),
        label: "Data security issues (not-an-issue) - {{count}} found",
        of_severity: "Data security issues (not-an-issue, {{severity}}) - {{count}} found",
    },
    Listed {
        word: "all",
        status: None,
        label: "Data security issues (all) - {{count}} found",
        of_severity: "Data security issues (all, {{severity}}) - {{count}} found",
    },
];

/// The most severe first.
const SEVERITIES: [Severity; 4] = [
    Severity::Critical,
    Severity::High,
    Severity::Medium,
    Severity::Low,
];

/// What is read of an issue in a list, beside its store.
const LISTED_COLUMNS: [&str; 9] = [
    "_id",
    "title",
    "checkId",
    "severity",
    "riskScore",
    "status",
    "firstDetectedAt",
    "dataStoreId",
    "dataSecurityIssueGroupId",
];

/// What is read of one issue besides.
const ONE_ISSUE_COLUMNS: [&str; 9] = [
    "checkGroup",
    "evidence",
    "dataTypeIds",
    "lastDetectedAt",
    "resolvedAt",
    "acceptedUntil",
    "securityCaseId",
    "alertId",
    "incidentId",
];

/// What one issue says of its store that not everybody who may read the issue may read.
const STORE_FACTS: [&str; 5] = [
    "region",
    "sensitivity",
    "sensitivityOverride",
    "exposure",
    "providerResourceId",
];

pub(super) async fn query_data_security_issues(
    reads: Reads<'_>,
    args: &Map<String, Value>,
) -> Result<Answer, DbError> {
    let one = id_asked(
        args,
        "dataSecurityIssueId",
        "dataSecurityIssueId must be an issue's ID: list issues with query_data_security_issues first.",
    )?;
    if let Some(id) = one {
        return one_issue(reads, id).await;
    }
    let asked = one_of(args, "status", &LISTS.map(|listed| listed.word))?;
    let [open, ..] = &LISTS;
    let which = LISTS
        .iter()
        .find(|listed| asked == Some(listed.word))
        .unwrap_or(open);
    let severity = one_of(args, "severity", &SEVERITIES.map(Severity::as_str))?;
    let store = store_asked(args)?;
    let check = arg_string(args, "checkId");

    let mut query = Map::new();
    if let Some(status) = which.status {
        query.insert("status".to_string(), json!(status));
    }
    if let Some(severity) = severity {
        query.insert("severity".to_string(), json!(severity));
    }
    if let Some(store) = store {
        query.insert("dataStoreId".to_string(), json!(store.to_string()));
    }
    if let Some(check) = check {
        query.insert("checkId".to_string(), json!(check));
    }
    let total = reads.count("DataSecurityIssue", query.clone()).await?;
    if total == 0 {
        check_filters(reads, store, check).await?;
    }
    let page = Page::asked(args, 15, MOST_ROWS);
    let mut select = columns(&LISTED_COLUMNS);
    select.insert(
        "dataStore".to_string(),
        json!({ "name": true, "kind": true }),
    );
    let issues = reads
        .records("DataSecurityIssue", query, &select, Some("riskScore"), page)
        .await?;
    let groups = groups_of(reads, &issues).await?;
    let rows: Vec<Row> = issues
        .iter()
        .map(|issue| issue_list_row(issue, group_of(&groups, issue)))
        .collect();
    let count = ("count", figure(total));
    let label = match severity {
        Some(severity) => {
            Sentence::of(which.of_severity, vec![("severity", term(severity)), count])
        }
        None => Sentence::of(which.label, vec![count]),
    };
    let target = json!({ "type": "DataSecurityIssues" });
    let title = Sentence::of(
        "Data security issues ({{count}})",
        vec![("count", figure(rows.len()))],
    );
    let columns = [
        Column::text("title", "Issue"),
        Column::text("store", "Store"),
        Column::text("severity", "Severity"),
        Column::number("riskScore", "Risk"),
        Column::text("status", "Status"),
    ];
    Ok(Answer::page_of(label, page, &rows, total, target).with_table(&title, &columns, &rows))
}

/// Refuses a store that is not there and a check that nothing is called: that no issue names one
/// says nothing of what is wrong.
async fn check_filters(
    reads: Reads<'_>,
    store: Option<Uuid>,
    check: Option<&str>,
) -> Result<(), DbError> {
    if let Some(check) = check.filter(|check| check_of(check).is_none()) {
        return Err(bad_data(format!(
            "No check is called \"{check}\". checkId takes a check's id, such as public-read or not-encrypted-at-rest."
        )));
    }
    match store {
        Some(store) => check_store(reads, store).await,
        None => Ok(()),
    }
}

async fn one_issue(reads: Reads<'_>, id: Uuid) -> Result<Answer, DbError> {
    let mut asked = columns(&LISTED_COLUMNS);
    asked.append(&mut columns(&ONE_ISSUE_COLUMNS));
    let mut of_store = columns(&STORE_FACTS);
    of_store.append(&mut columns(&["name", "kind"]));
    asked.insert("dataStore".to_string(), Value::Object(of_store));
    // Who may read the issue and not its store reads the issue, with the store's name and kind.
    let select = reads.service.rbac().without_unreadable_columns(
        table_named("DataSecurityIssue")?,
        &asked,
        reads.props,
    );
    let issue = reads
        .record("DataSecurityIssue", id, &select)
        .await?
        .ok_or_else(|| {
            bad_data("Data security issue not found, or you do not have access to it.")
        })?;
    let groups = groups_of(reads, std::slice::from_ref(&issue)).await?;
    let mut types = DataTypes::of(reads);
    let names = types.naming(&listed(&issue, "dataTypeIds")).await?;
    let row = issue_row(&issue, names, group_of(&groups, &issue));
    let title = ["title", "checkId", "_id"]
        .into_iter()
        .map(|column| text(&issue, column))
        .find(|title| !title.is_empty())
        .unwrap_or_default();
    let answer = Answer {
        label: Sentence::of(
            "Data security issue: {{title}}",
            vec![("title", said(title))],
        ),
        told: Told::rows(&[row]),
        row_count: 1,
        target: CitationTarget::data_security_issue(id).to_json(),
        widget: None,
    };
    let of_store = select.get("dataStore").and_then(Value::as_object);
    let reads_store =
        of_store.is_some_and(|read| STORE_FACTS.iter().all(|fact| read.contains_key(*fact)));
    Ok(match reads_store {
        true => answer,
        false => answer.without(&["the store's region, sensitivity and exposure"]),
    })
}

/// Where a group's fix stands is not told, and so it is not read.
#[derive(Debug)]
struct FixNotTold;

#[async_trait]
impl GroupFixState for FixNotTold {
    async fn read(
        &self,
        _project_id: Uuid,
        _task_id: Uuid,
        _props: &InteractionProps,
    ) -> Option<Value> {
        None
    }
}

/// The groups of issues one mistake made that `issues` are of, by their ids, as whoever asks may
/// read them.
async fn groups_of(reads: Reads<'_>, issues: &[PgRow]) -> Result<HashMap<String, Group>, DbError> {
    let mut ids: Vec<&str> = issues.iter().map(group_id).collect();
    ids.retain(|id| !id.is_empty());
    ids.sort_unstable();
    ids.dedup();
    // With none named, every group of the project would be listed.
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let groups = IssueGroups {
        service: reads.service,
        pool: reads.pool,
        fix_state: &FixNotTold,
    };
    let answered = groups
        .list(reads.project_id, reads.props, Some(&json!(ids)), Utc::now())
        .await?;
    let count = |group: &Value, key: &str| group[key].as_u64().unwrap_or_default();
    Ok(answered["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|group| {
            let id = group["groupId"].as_str()?.to_string();
            let cause = match group["name"].as_str() {
                Some(name) => name.to_string(),
                None => describe_issue_group_cause(&GroupFacts::read(group.get("facts"))?),
            };
            let group = Group {
                cause,
                issues: count(group, "issueCount"),
                open: count(group, "openIssueCount"),
                fixed: count(group, "fixedIssueCount"),
            };
            Some((id, group))
        })
        .collect())
}

fn group_id(issue: &PgRow) -> &str {
    text(issue, "dataSecurityIssueGroupId")
}

fn group_of<'a>(groups: &'a HashMap<String, Group>, issue: &PgRow) -> Option<&'a Group> {
    groups.get(group_id(issue))
}
