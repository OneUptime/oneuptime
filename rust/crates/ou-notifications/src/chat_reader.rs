//! What a member is shown and asked in a chat, read as they may read it in OneUptime.

use chrono::{DateTime, Utc};
use ou_db_pg::table_permission::{check_model_permissions, ModelPermissions};
use ou_db_pg::{find_table, DatabaseRequestType, DbError, PgService};
use ou_markdown::fit_text_to_length;
use ou_model_hooks::line_items::read_date;
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_members::{try_find_readable, write_refusal, ChatMember, ChatRefusal};

/// A row as the member reads it.
pub(crate) type Row = Map<String, Value>;

/// The server's own address, from its Dashboard's.
pub(crate) fn server_address(dashboard_url: &str) -> Option<&str> {
    dashboard_url
        .trim_end_matches('/')
        .strip_suffix("/dashboard")
}

/// Who reads in a chat, and where their project is read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChatReader<'a> {
    pub(crate) pool: &'a PgPool,
    pub(crate) service: &'a PgService,
    pub(crate) member: &'a ChatMember,
    /// What the installation calls itself.
    pub(crate) product_name: &'a str,
    /// The server's own address, when it knows it.
    pub(crate) base_url: Option<&'a str>,
}

impl ChatReader<'_> {
    /// A page of the project in the Dashboard: "incidents/unresolved".
    pub(crate) fn page(&self, path: &str) -> Option<String> {
        let project_id = self.member.project_id;
        self.base_url
            .map(|base| format!("{base}/dashboard/{project_id}/{path}"))
    }

    /// Whether the member may create rows of the table. `action` completes "You do not have
    /// permission to ...".
    pub(crate) fn assert_may_create(
        &self,
        table_name: &str,
        action: &str,
    ) -> Result<(), ChatRefusal> {
        find_table(table_name)
            .ok_or_else(|| DbError::Database(format!("{table_name} is not in the schema")))
            .and_then(|table| {
                check_model_permissions(
                    &ModelPermissions::for_table(table),
                    &self.member.props,
                    DatabaseRequestType::Create,
                )
            })
            .map_err(|error| write_refusal(error, action))
    }

    /// The rows of a table the member may read, the first `limit` of them in the order of `by`:
    /// a column, and "ASC" or "DESC". None of a table they may not read.
    pub(crate) async fn find(
        &self,
        table_name: &str,
        query: Row,
        select: &[&str],
        by: (&str, &str),
        limit: usize,
    ) -> Result<Vec<Row>, DbError> {
        let select = select
            .iter()
            .map(|column| ((*column).to_owned(), Value::Bool(true)))
            .collect();
        let sort = Row::from_iter([(by.0.to_owned(), Value::from(by.1))]);
        let limit = u32::try_from(limit).unwrap_or(u32::MAX);
        try_find_readable(
            self.service,
            self.member,
            table_name,
            query,
            &select,
            &sort,
            limit,
        )
        .await
    }
}

/// A row's id.
pub(crate) fn id_of(row: &Row) -> Option<Uuid> {
    Uuid::try_parse(text_of(row, "_id")?).ok()
}

/// A row's text in `column`, trimmed; none when it is empty.
pub(crate) fn text_of<'a>(row: &'a Row, column: &str) -> Option<&'a str> {
    let text = row.get(column)?.as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

/// The name of what a row names in `relation`: its severity, its state.
pub(crate) fn name_of<'a>(row: &'a Row, relation: &str) -> Option<&'a str> {
    text_of(row.get(relation)?.as_object()?, "name")
}

/// A row's moment in `column`.
pub(crate) fn moment_of(row: &Row, column: &str) -> Option<DateTime<Utc>> {
    read_date(row.get(column))
}

/// A record's number as OneUptime shows it: "INC-12", or "#12" without a prefix. `stem` is the
/// column of the number itself.
pub(crate) fn number_of(row: &Row, stem: &str) -> String {
    match text_of(row, &format!("{stem}WithPrefix")) {
        Some(number) => number.to_owned(),
        None => {
            let number = row.get(stem).and_then(Value::as_i64);
            format!(
                "#{}",
                number.map_or_else(String::new, |number| number.to_string())
            )
        }
    }
}

/// A text on one line, cut to `max` characters.
pub(crate) fn one_line(text: &str, max: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    fit_text_to_length(&words.join(" "), max, "…")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn row(value: &Value) -> Row {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_row_is_read_as_oneuptime_shows_it() {
        let incident = row(&json!({
            "incidentNumber": 12, "incidentNumberWithPrefix": " INC-12 ", "title": "",
            "incidentSeverity": { "name": "Critical" }, "currentIncidentState": null,
            "declaredAt": "2026-10-08T17:15:00.000Z",
        }));
        assert_eq!(number_of(&incident, "incidentNumber"), "INC-12");
        assert_eq!(text_of(&incident, "title"), None);
        assert_eq!(name_of(&incident, "incidentSeverity"), Some("Critical"));
        assert_eq!(name_of(&incident, "currentIncidentState"), None);
        let declared = moment_of(&incident, "declaredAt").map(|at| at.timestamp());
        assert_eq!(declared, Some(1_791_479_700));
        assert_eq!(moment_of(&incident, "createdAt"), None);

        let alert = row(&json!({ "alertNumber": 7, "alertNumberWithPrefix": null }));
        assert_eq!(number_of(&alert, "alertNumber"), "#7");
        assert_eq!(number_of(&row(&json!({})), "alertNumber"), "#");
    }

    #[test]
    fn a_text_is_cut_on_one_line() {
        assert_eq!(one_line(" Checkout\n is\tdown ", 20), "Checkout is down");
        assert_eq!(one_line("Checkout is down", 10), "Checkout…");
    }
}
