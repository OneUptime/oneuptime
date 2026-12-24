//! What the forms that create a record in a chat list (Node's `MicrosoftTeamsCardChoices`, and
//! the lists of Slack's modals), as the member reads it.

use std::collections::HashMap;

use ou_db_pg::DbError;
use serde_json::Value;
use uuid::Uuid;

use crate::chat_members::count_readable;
use crate::chat_reader::{id_of, text_of, ChatReader, Row};
use crate::chat_shared_names::{details, has_twins, label, Reader, DESCRIPTION_LENGTH};

/// The lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListKind {
    IncidentSeverities,
    Monitors,
    MonitorStatuses,
    Labels,
    OnCallPolicies,
}

/// One choice of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListChoice {
    pub(crate) id: Uuid,
    pub(crate) label: String,
}

/// The first of a project's records of one kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ChoiceList {
    pub(crate) choices: Vec<ListChoice>,
    /// How many there are, listed or not.
    pub(crate) total: usize,
}

impl ListKind {
    /// The table, what it is ordered by, and how many a form lists.
    const fn source(self) -> (&'static str, &'static str, usize) {
        match self {
            Self::IncidentSeverities => ("IncidentSeverity", "order", 50),
            Self::Monitors => ("Monitor", "name", 250),
            Self::MonitorStatuses => ("MonitorStatus", "priority", 50),
            Self::Labels => ("Label", "name", 100),
            Self::OnCallPolicies => ("OnCallDutyPolicy", "name", 100),
        }
    }

    /// Whether two of them may have one name, and are told apart then.
    const fn may_share_a_name(self) -> bool {
        matches!(self, Self::Labels | Self::OnCallPolicies)
    }

    /// Which of them a form offers: never an archived one.
    fn query(self) -> Row {
        match self {
            Self::Monitors => Row::new(),
            _ => Row::from_iter([("isArchived".to_owned(), Value::Bool(false))]),
        }
    }
}

impl ChatReader<'_> {
    /// A list, with only what the member may read in it. One they may not read at all is empty.
    pub(super) async fn choices(&self, kind: ListKind) -> Result<ChoiceList, DbError> {
        let (table, order, limit) = kind.source();
        let select: &[&str] = if kind.may_share_a_name() {
            &["_id", "name", "description", "createdAt"]
        } else {
            &["_id", "name"]
        };
        let rows = self
            .find(table, kind.query(), select, (order, "ASC"), limit)
            .await?;
        let total = if rows.len() < limit {
            rows.len()
        } else {
            let all = count_readable(self.service, self.member, table, kind.query()).await;
            usize::try_from(all).unwrap_or(usize::MAX).max(rows.len())
        };
        let twins = if kind.may_share_a_name() && has_twins(&rows) {
            let reader = Reader::read(self.pool, self.member.user_id).await;
            details(&rows, &reader, DESCRIPTION_LENGTH)
        } else {
            HashMap::new()
        };
        Ok(ChoiceList {
            choices: choices_of(&rows, &twins),
            total,
        })
    }
}

/// `twins` sets those apart that share a name.
fn choices_of(rows: &[Row], twins: &HashMap<Uuid, String>) -> Vec<ListChoice> {
    let choices = rows.iter().filter_map(|row| {
        let id = id_of(row)?;
        let twin = twins.get(&id).map(String::as_str).unwrap_or_default();
        Some(ListChoice {
            id,
            label: label(text_of(row, "name")?, twin),
        })
    });
    choices.collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_list_offers_what_has_a_name() {
        let row = |id: u128, name: &str| {
            Row::from_iter([
                ("_id".to_owned(), json!(Uuid::from_u128(id))),
                ("name".to_owned(), json!(name)),
            ])
        };
        let twins = HashMap::from([(Uuid::from_u128(2), " · Berlin".to_owned())]);
        let rows = [row(1, " Web "), row(2, "Primary"), row(3, " ")];
        let labels: Vec<String> = choices_of(&rows, &twins)
            .into_iter()
            .map(|choice| choice.label)
            .collect();
        assert_eq!(labels, ["Web", "Primary · Berlin"]);
    }
}
