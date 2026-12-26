//! A person, a team and a schedule are on an escalation rule once (Node's
//! `OnCallDutyPolicyEscalationRuleResponderService`): a schedule once for whoever is on call in it,
//! and once for the next person in its rotation. A second row is refused before it is written, and
//! one that loses to another at the same moment by the table's index, both in the words of
//! `EscalationRuleResponderOnce`. So nobody is told a second time that they were added.

use super::{
    columns, default_escalation_rule_name, find_rows, id_of, is_set, js, object, RuleTargetKind,
};
use crate::hooks::user_overrides::name_in_project;
use ou_db_pg::{DbError, HookContext, PgRow};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tracing::warn;
use uuid::Uuid;

/// Whom a new row puts on which escalation rule.
pub(super) struct Responder {
    kind: RuleTargetKind,
    project: Uuid,
    rule: Uuid,
    /// The person, team or schedule.
    target: Uuid,
    /// A schedule's next in rotation, rather than whoever is on call in it.
    is_next_in_rotation: bool,
}

impl Responder {
    /// Read from the row as it will be written; none when it names no rule, or nobody.
    pub(super) fn of(kind: RuleTargetKind, row: &PgRow) -> Option<Self> {
        let id = |column: &str| Uuid::parse_str(&id_of(row, column)).ok();
        Some(Self {
            kind,
            project: id("projectId")?,
            rule: id("onCallDutyPolicyEscalationRuleId")?,
            target: id(kind.columns().0)?,
            is_next_in_rotation: is_set(row, "pageNextInRotation"),
        })
    }

    /// The unique index that holds one row for each.
    const fn index(&self) -> &'static str {
        match self.kind {
            RuleTargetKind::User => "IDX_OnCallDutyPolicyEscalationRuleUser_rule_user",
            RuleTargetKind::Team => "IDX_OnCallDutyPolicyEscalationRuleTeam_rule_team",
            RuleTargetKind::Schedule => "IDX_OnCallDutyPolicyEscalationRuleSchedule_rule_schedule",
        }
    }

    /// What the index holds of the row.
    fn key(&self) -> Map<String, Value> {
        let mut key = object([
            ("onCallDutyPolicyEscalationRuleId", json!(self.rule)),
            (self.kind.columns().0, json!(self.target)),
        ]);
        if self.kind == RuleTargetKind::Schedule {
            let is_next = json!(self.is_next_in_rotation);
            key.insert("pageNextInRotation".to_string(), is_next);
        }
        key
    }

    /// Whether the rule pages them already.
    pub(super) async fn is_on_rule(&self, ctx: HookContext<'_>) -> Result<bool, DbError> {
        let table = ctx.table.table_name;
        let rows = find_rows(ctx, table, self.key(), columns(&["_id"]), None, 1).await?;
        Ok(!rows.is_empty())
    }

    /// Whether `refusal` is the index's, which took the row of another add a moment before.
    pub(super) fn is_refused_by(&self, refusal: &DbError) -> bool {
        matches!(refusal, DbError::ValueTaken { constraint: Some(index), .. }
            if index == self.index())
    }

    /// The refusal of a second row, which names the rule and whom it pages already. It is told as
    /// the index's, as what adds people to a rule takes that one for "there already".
    pub(super) async fn refusal(&self, ctx: HookContext<'_>, pool: Option<&PgPool>) -> DbError {
        let mut select = columns(&["name", "order"]);
        select.insert("onCallDutyPolicy".to_string(), json!({ "name": true }));
        let rule = read_one(ctx, "OnCallDutyPolicyEscalationRule", self.rule, select).await;
        let policy = rule
            .get("onCallDutyPolicy")
            .and_then(|policy| filled(policy.get("name")));
        let rule_and_policy = policy.map(|policy| {
            let level = rule.get("order").and_then(Value::as_u64).unwrap_or(1);
            let name = filled(rule.get("name"));
            let name = name.unwrap_or_else(|| default_escalation_rule_name(level));
            (name, policy)
        });
        let named_in = match self.kind {
            RuleTargetKind::User => None,
            RuleTargetKind::Team => Some("Team"),
            RuleTargetKind::Schedule => Some("OnCallDutyPolicySchedule"),
        };
        let who = match (named_in, pool) {
            (Some(table), _) => {
                let named = read_one(ctx, table, self.target, columns(&["name"])).await;
                filled(named.get("name"))
            }
            (None, Some(pool)) => name_in_project(pool, self.project, self.target).await,
            (None, None) => None,
        };
        DbError::ValueTaken {
            message: self.words(rule_and_policy.as_ref(), who.as_deref()),
            key_columns: self.key().into_iter().map(|(column, _)| column).collect(),
            constraint: Some(self.index().to_string()),
            field: None,
            taken_by: None,
        }
    }

    /// The sentence of `EscalationRuleResponderOnce`: the rule by its name and its policy's, and
    /// `who` by the name the project has for them; without the ones that nothing is known of.
    fn words(&self, rule_and_policy: Option<&(String, String)>, who: Option<&str>) -> String {
        let rule = match rule_and_policy {
            Some((rule, policy)) => {
                format!("The escalation rule \"{rule}\" of the on-call policy \"{policy}\"")
            }
            None => "This escalation rule".to_string(),
        };
        match self.kind {
            RuleTargetKind::User => {
                let person = who.unwrap_or("this person");
                format!("{rule} pages {person} already, so they were not added again.")
            }
            RuleTargetKind::Team => {
                let team = who.map(|team| format!("the team \"{team}\""));
                let team = team.unwrap_or_else(|| "this team".to_string());
                format!("{rule} pages {team} already, so it was not added again.")
            }
            RuleTargetKind::Schedule => {
                let schedule = who.map(|schedule| format!("the on-call schedule \"{schedule}\""));
                let schedule = schedule.unwrap_or_else(|| "this on-call schedule".to_string());
                let paged = if self.is_next_in_rotation {
                    "the next person in the rotation of"
                } else {
                    "whoever is on call in"
                };
                format!(
                    "{rule} pages {paged} {schedule} already, so the schedule was not added again."
                )
            }
        }
    }
}

/// What `value` says, trimmed; none for nothing.
fn filled(value: Option<&Value>) -> Option<String> {
    let text = js::trim(value?.as_str()?);
    (!text.is_empty()).then(|| text.to_string())
}

/// The record `id` of `table`, as OneUptime reads it. The refusal stands without its name when it
/// is gone, or cannot be read.
async fn read_one(
    ctx: HookContext<'_>,
    table: &str,
    id: Uuid,
    select: Map<String, Value>,
) -> PgRow {
    let query = object([("_id", json!(id))]);
    match find_rows(ctx, table, query, select, None, 1).await {
        Ok(rows) => rows.into_iter().next().unwrap_or_default(),
        Err(error) => {
            warn!(%id, table, %error, "Whom an escalation rule pages already is told without a name");
            PgRow::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    fn responder(kind: RuleTargetKind, is_next_in_rotation: bool) -> Responder {
        Responder {
            kind,
            project: Uuid::from_u128(1),
            rule: Uuid::from_u128(2),
            target: Uuid::from_u128(3),
            is_next_in_rotation,
        }
    }

    const EVERY_WAY: [(RuleTargetKind, bool, &str); 4] = [
        (RuleTargetKind::User, false, "{{person}}"),
        (RuleTargetKind::Team, false, "{{team}}"),
        (RuleTargetKind::Schedule, false, "{{schedule}}"),
        (RuleTargetKind::Schedule, true, "{{schedule}}"),
    ];

    /// The Dashboard reads the names back out of the sentence, to say it in the reader's language.
    #[test]
    fn a_refusal_is_one_of_the_sentences_the_dashboard_translates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let shared =
            "../../../packages/Common/Types/OnCallDutyPolicy/EscalationRuleResponderOnce.ts";
        let shared = Path::new(env!("CARGO_MANIFEST_DIR")).join(shared);
        let shared = std::fs::read_to_string(shared)?;
        let sentences: BTreeSet<String> = shared
            .split("translationKey(")
            .skip(1)
            .filter_map(|rest| {
                let rest = rest.trim_start();
                let quote = rest.chars().next().filter(|first| "'\"".contains(*first))?;
                rest.split(quote).nth(1).map(str::to_string)
            })
            .collect();
        assert_eq!(sentences.len(), 8, "{sentences:?}");

        let rule = ("{{rule}}".to_string(), "{{policy}}".to_string());
        let said: BTreeSet<String> = EVERY_WAY
            .into_iter()
            .flat_map(|(kind, is_next, who)| {
                let responder = responder(kind, is_next);
                [Some(&rule), None].map(|rule| responder.words(rule, Some(who)))
            })
            .collect();
        assert_eq!(said, sentences);
        Ok(())
    }

    #[test]
    fn whoever_has_no_name_is_told_without_one() {
        let said = EVERY_WAY.map(|(kind, is_next, _)| responder(kind, is_next).words(None, None));
        assert_eq!(
            said,
            [
                "This escalation rule pages this person already, so they were not added again.",
                "This escalation rule pages this team already, so it was not added again.",
                "This escalation rule pages whoever is on call in this on-call schedule already, so the schedule was not added again.",
                "This escalation rule pages the next person in the rotation of this on-call schedule already, so the schedule was not added again.",
            ]
        );
    }

    /// The indexes are the schema's own, and hold what the check before the write asks for.
    #[test]
    fn the_check_asks_for_what_the_index_holds() -> Result<(), Box<dyn std::error::Error>> {
        for (kind, is_next, _) in EVERY_WAY {
            let responder = responder(kind, is_next);
            let taken = |constraint: &str| DbError::ValueTaken {
                message: "taken".to_string(),
                key_columns: Vec::new(),
                constraint: Some(constraint.to_string()),
                field: None,
                taken_by: None,
            };
            assert!(responder.is_refused_by(&taken(responder.index())));
            assert!(!responder.is_refused_by(&taken("PK_another")));

            let mut row = responder.key();
            assert!(Responder::of(kind, &row).is_none());
            row.insert("projectId".to_string(), json!(responder.project));
            let read = Responder::of(kind, &row).ok_or("it names both")?;
            assert_eq!(read.key(), responder.key());
        }
        Ok(())
    }
}
