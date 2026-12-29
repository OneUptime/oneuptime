//! Whose a record is, for one person (#16262): theirs, nobody's, or somebody else's. The bell's
//! red number, the lists it opens and the marks on Home's rows ask it here, so they agree.
//!
//! A record is **theirs** when they own it, one of their teams owns it, they hold a role on it,
//! or it pages an on-call policy they are on duty for. It is **nobody's** when it has no owner,
//! nobody holds a role on it, and it pages no policy in service. An incident or alert grouped in
//! an episode is looked after through the episode as well, whose people answer for all of it. A
//! kind without roles or policies, a monitor say, has its owners alone.
//!
//! What waits for a person is what is theirs and what is nobody's. A record nobody was given is
//! everyone's to pick up: said to wait for others, it would wait for no one.
//!
//! The conditions are the server's (`ScopePredicate`): no caller sends one, and the reader's own
//! permissions and the rules of private records hold beside it. Each is an `EXISTS` on the
//! record, never a list of all a person or a team ever owned: under the `OR` that joins them,
//! PostgreSQL would read that whole list first.

use crate::metadata::{OwnerTableEntry, OwnerTableRegistry};
use crate::props::DbError;
use crate::query::{quote_ident, ParamBinder, SqlParam};
use uuid::Uuid;

/// The person a record is weighed for, with what they answer for now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Responder {
    /// The person.
    pub user_id: Uuid,
    /// The teams they are an accepted member of, in every project the read reaches.
    pub team_ids: Vec<Uuid>,
    /// The on-call policies they are on duty for, in every project the read reaches.
    pub on_duty_policy_ids: Vec<Uuid>,
}

/// Which records a condition keeps, by whose they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    /// The person's.
    Theirs,
    /// Nobody's.
    Nobodys,
    /// What waits for the person: theirs, and nobody's.
    WaitsForThem,
    /// What waits for others alone: neither theirs nor nobody's.
    WaitsForOthers,
}

/// The records of one table that are [`Whose`] says, for one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhoseRecord {
    kind: OwnerTableEntry,
    whose: Whose,
    responder: Responder,
}

impl WhoseRecord {
    /// The condition on the rows of `table_name`; `None` for a table whose records have no
    /// owners.
    pub fn of(table_name: &str, whose: Whose, responder: Responder) -> Option<Self> {
        Some(Self {
            kind: OwnerTableRegistry::get(table_name)?,
            whose,
            responder,
        })
    }

    /// The condition on the row aliased `alias`.
    pub fn compile(&self, alias: &str, binder: &mut ParamBinder) -> Result<String, DbError> {
        let holders = holders_of(self.kind, alias)?;
        match self.whose {
            Whose::Theirs => self.theirs(&holders, binder),
            Whose::Nobodys => nobodys(&holders, binder),
            Whose::WaitsForThem => self.waits_for_them(&holders, binder),
            Whose::WaitsForOthers => {
                Ok(format!("(NOT {})", self.waits_for_them(&holders, binder)?))
            }
        }
    }

    fn waits_for_them(
        &self,
        holders: &[Holders],
        binder: &mut ParamBinder,
    ) -> Result<String, DbError> {
        let theirs = self.theirs(holders, binder)?;
        let nobodys = nobodys(holders, binder)?;
        Ok(format!("({theirs} OR {nobodys})"))
    }

    fn theirs(&self, holders: &[Holders], binder: &mut ParamBinder) -> Result<String, DbError> {
        let person = binder.push(SqlParam::Uuid(self.responder.user_id));
        let mut any_of = |ids: &[Uuid]| {
            (!ids.is_empty()).then(|| binder.push(SqlParam::UuidArray(ids.to_vec())))
        };
        let teams = any_of(&self.responder.team_ids);
        let policies = any_of(&self.responder.on_duty_policy_ids);
        let mut held = Vec::with_capacity(holders.len());
        for holder in holders {
            let named = match holder.by {
                HeldBy::Person => Some(format!("= {person}")),
                HeldBy::Team => teams.as_ref().map(|ids| format!("= ANY({ids}::uuid[])")),
                HeldBy::Policy => policies.as_ref().map(|ids| format!("= ANY({ids}::uuid[])")),
            };
            // Somebody in no team, or on duty for nothing, holds nothing that way.
            if let Some(named) = named {
                held.push(holder.exists(Some(&named), binder)?);
            }
        }
        Ok(format!("({})", held.join(" OR ")))
    }
}

/// Nobody holds the record in any of the ways of `holders`.
fn nobodys(holders: &[Holders], binder: &mut ParamBinder) -> Result<String, DbError> {
    let mut held = Vec::with_capacity(holders.len());
    for holder in holders {
        held.push(format!("NOT {}", holder.exists(None, binder)?));
    }
    Ok(format!("({})", held.join(" AND ")))
}

/// Who a table says a record is held by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldBy {
    /// A person: one of its owners, or somebody with a role on it.
    Person,
    /// A team that owns it.
    Team,
    /// An on-call policy it pages.
    Policy,
}

impl HeldBy {
    /// The table's column naming them.
    const fn column(self) -> &'static str {
        match self {
            Self::Person => "userId",
            Self::Team => "teamId",
            Self::Policy => "onCallDutyPolicyId",
        }
    }
}

/// One table that says who looks after a record, or after the episode it is grouped in.
struct Holders {
    table: &'static str,
    /// Its column naming the record.
    key: &'static str,
    /// The record, as SQL names it.
    record: String,
    by: HeldBy,
}

impl Holders {
    /// Whether the table names somebody for the record or, with `named`, them.
    fn exists(&self, named: Option<&str>, binder: &mut ParamBinder) -> Result<String, DbError> {
        let (table, key) = (quote_ident(self.table)?, quote_ident(self.key)?);
        let holder = quote_ident(self.by.column())?;
        let row = binder.next_alias("h");
        let record = &self.record;
        let named = match (self.by, named) {
            (HeldBy::Policy, Some(named)) => format!("{row}.{holder} {named}"),
            // An archived policy pages no one, so nobody answers through it.
            (HeldBy::Policy, None) => {
                let policy = binder.next_alias("p");
                format!(
                    "EXISTS (SELECT 1 FROM \"OnCallDutyPolicy\" {policy} WHERE \
                     {policy}.\"_id\" = {row}.{holder} AND {policy}.\"deletedAt\" IS NULL \
                     AND NOT {policy}.\"isArchived\")"
                )
            }
            (_, Some(named)) => format!("{row}.{holder} {named} AND {row}.\"deletedAt\" IS NULL"),
            (_, None) => format!("{row}.\"deletedAt\" IS NULL"),
        };
        Ok(format!(
            "EXISTS (SELECT 1 FROM {table} {row} WHERE {row}.{key} = {record} AND {named})"
        ))
    }
}

/// Every table that says who looks after the record of `kind` aliased `alias`.
fn holders_of(kind: OwnerTableEntry, alias: &str) -> Result<Vec<Holders>, DbError> {
    let mut holders = holders_named_by(kind, &format!("{alias}.\"_id\""));
    if let Some(episode) = episode_of(kind) {
        let named = format!("{alias}.{}", quote_ident(episode.fk_column)?);
        holders.extend(holders_named_by(episode, &named));
    }
    Ok(holders)
}

fn holders_named_by(kind: OwnerTableEntry, record: &str) -> Vec<Holders> {
    let named_in = |table, by| Holders {
        table,
        key: kind.fk_column,
        record: record.to_string(),
        by,
    };
    let mut holders = vec![
        named_in(kind.owner_user_table, HeldBy::Person),
        named_in(kind.owner_team_table, HeldBy::Team),
    ];
    holders.extend(role_table(kind).map(|table| named_in(table, HeldBy::Person)));
    holders.extend(policy_table(kind).map(|table| named_in(table, HeldBy::Policy)));
    holders
}

/// The kind of episode a record of `kind` can be grouped in, named on it by the episode's own key.
fn episode_of(kind: OwnerTableEntry) -> Option<OwnerTableEntry> {
    let episode = match kind.table_name {
        "Incident" => "IncidentEpisode",
        "Alert" => "AlertEpisode",
        _ => return None,
    };
    OwnerTableRegistry::get(episode)
}

/// The table of the people who hold a role on a record of `kind`; alerts have no roles.
fn role_table(kind: OwnerTableEntry) -> Option<&'static str> {
    match kind.table_name {
        "Incident" => Some("IncidentMember"),
        "IncidentEpisode" => Some("IncidentEpisodeRoleMember"),
        _ => None,
    }
}

/// The join table of the on-call policies a record of `kind` pages.
fn policy_table(kind: OwnerTableEntry) -> Option<&'static str> {
    match kind.table_name {
        "Incident" => Some("IncidentOnCallDutyPolicy"),
        "Alert" => Some("AlertOnCallDutyPolicy"),
        "IncidentEpisode" => Some("IncidentEpisodeOnCallDutyPolicy"),
        "AlertEpisode" => Some("AlertEpisodeOnCallDutyPolicy"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const PERSON: Uuid = Uuid::from_u128(1);
    const TEAM: Uuid = Uuid::from_u128(2);
    const POLICY: Uuid = Uuid::from_u128(3);

    fn responder(team_ids: Vec<Uuid>, on_duty_policy_ids: Vec<Uuid>) -> Responder {
        Responder {
            user_id: PERSON,
            team_ids,
            on_duty_policy_ids,
        }
    }

    fn compiled(
        table: &str,
        whose: Whose,
        responder: Responder,
    ) -> TestResult<(String, Vec<SqlParam>)> {
        let condition = WhoseRecord::of(table, whose, responder)
            .ok_or_else(|| format!("{table} is looked after by nobody"))?;
        let mut binder = ParamBinder::new();
        let sql = condition.compile("t0", &mut binder)?;
        Ok((sql, binder.into_params()))
    }

    #[test]
    fn an_alert_episode_is_theirs_by_owner_team_or_policy() -> TestResult {
        let on_duty_in_a_team = responder(vec![TEAM], vec![POLICY]);
        let (sql, params) = compiled("AlertEpisode", Whose::Theirs, on_duty_in_a_team)?;
        assert_eq!(
            sql,
            "(EXISTS (SELECT 1 FROM \"AlertEpisodeOwnerUser\" h1 WHERE h1.\"alertEpisodeId\" = t0.\"_id\" \
             AND h1.\"userId\" = $1 AND h1.\"deletedAt\" IS NULL) \
             OR EXISTS (SELECT 1 FROM \"AlertEpisodeOwnerTeam\" h2 WHERE h2.\"alertEpisodeId\" = t0.\"_id\" \
             AND h2.\"teamId\" = ANY($2::uuid[]) AND h2.\"deletedAt\" IS NULL) \
             OR EXISTS (SELECT 1 FROM \"AlertEpisodeOnCallDutyPolicy\" h3 WHERE h3.\"alertEpisodeId\" = t0.\"_id\" \
             AND h3.\"onCallDutyPolicyId\" = ANY($3::uuid[])))"
        );
        assert_eq!(
            params,
            vec![
                SqlParam::Uuid(PERSON),
                SqlParam::UuidArray(vec![TEAM]),
                SqlParam::UuidArray(vec![POLICY]),
            ]
        );
        Ok(())
    }

    #[test]
    fn somebody_in_no_team_and_off_duty_is_weighed_as_a_person_alone() -> TestResult {
        let alone = responder(vec![], vec![]);
        let (sql, params) = compiled("AlertEpisode", Whose::Theirs, alone)?;
        assert_eq!(
            sql,
            "(EXISTS (SELECT 1 FROM \"AlertEpisodeOwnerUser\" h1 WHERE h1.\"alertEpisodeId\" = t0.\"_id\" \
             AND h1.\"userId\" = $1 AND h1.\"deletedAt\" IS NULL))"
        );
        assert_eq!(params, vec![SqlParam::Uuid(PERSON)]);
        Ok(())
    }

    #[test]
    fn an_archived_policy_answers_for_nothing() -> TestResult {
        let alone = responder(vec![], vec![]);
        let (sql, params) = compiled("AlertEpisode", Whose::Nobodys, alone)?;
        assert_eq!(
            sql,
            "(NOT EXISTS (SELECT 1 FROM \"AlertEpisodeOwnerUser\" h1 WHERE h1.\"alertEpisodeId\" = t0.\"_id\" \
             AND h1.\"deletedAt\" IS NULL) \
             AND NOT EXISTS (SELECT 1 FROM \"AlertEpisodeOwnerTeam\" h2 WHERE h2.\"alertEpisodeId\" = t0.\"_id\" \
             AND h2.\"deletedAt\" IS NULL) \
             AND NOT EXISTS (SELECT 1 FROM \"AlertEpisodeOnCallDutyPolicy\" h3 WHERE h3.\"alertEpisodeId\" = t0.\"_id\" \
             AND EXISTS (SELECT 1 FROM \"OnCallDutyPolicy\" p4 WHERE p4.\"_id\" = h3.\"onCallDutyPolicyId\" \
             AND p4.\"deletedAt\" IS NULL AND NOT p4.\"isArchived\")))"
        );
        assert_eq!(params, vec![]);
        Ok(())
    }

    /// The tables read for each kind of record: its own by its id, and its episode's by the
    /// episode it names.
    #[test]
    fn a_record_in_an_episode_is_looked_after_through_the_episode_too() -> TestResult {
        let own_and_episodes: [(&str, &[&str], &str, &[&str]); 4] = [
            (
                "Incident",
                &[
                    "IncidentOwnerUser",
                    "IncidentOwnerTeam",
                    "IncidentMember",
                    "IncidentOnCallDutyPolicy",
                ],
                "incidentEpisodeId",
                &[
                    "IncidentEpisodeOwnerUser",
                    "IncidentEpisodeOwnerTeam",
                    "IncidentEpisodeRoleMember",
                    "IncidentEpisodeOnCallDutyPolicy",
                ],
            ),
            (
                "Alert",
                &["AlertOwnerUser", "AlertOwnerTeam", "AlertOnCallDutyPolicy"],
                "alertEpisodeId",
                &[
                    "AlertEpisodeOwnerUser",
                    "AlertEpisodeOwnerTeam",
                    "AlertEpisodeOnCallDutyPolicy",
                ],
            ),
            (
                "IncidentEpisode",
                &[
                    "IncidentEpisodeOwnerUser",
                    "IncidentEpisodeOwnerTeam",
                    "IncidentEpisodeRoleMember",
                    "IncidentEpisodeOnCallDutyPolicy",
                ],
                "",
                &[],
            ),
            (
                "AlertEpisode",
                &[
                    "AlertEpisodeOwnerUser",
                    "AlertEpisodeOwnerTeam",
                    "AlertEpisodeOnCallDutyPolicy",
                ],
                "",
                &[],
            ),
        ];
        for (table, own, episode, episodes) in own_and_episodes {
            for whose in [Whose::Theirs, Whose::Nobodys] {
                let on_duty_in_a_team = responder(vec![TEAM], vec![POLICY]);
                let (sql, _) = compiled(table, whose, on_duty_in_a_team)?;
                let read_by = |record: String| -> Vec<&str> {
                    sql.split("SELECT 1 FROM \"")
                        .filter(|read| read.contains(&format!("= t0.\"{record}\"")))
                        .filter_map(|read| read.split('"').next())
                        .collect()
                };
                assert_eq!(read_by("_id".to_string()), own, "{table} {whose:?}: {sql}");
                assert_eq!(
                    read_by(episode.to_string()),
                    episodes,
                    "{table} {whose:?}: {sql}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn what_waits_for_others_is_everything_that_does_not_wait_for_them() -> TestResult {
        for table in ["Incident", "Alert", "IncidentEpisode", "AlertEpisode"] {
            let person = responder(vec![TEAM], vec![POLICY]);
            let (for_them, _) = compiled(table, Whose::WaitsForThem, person.clone())?;
            let (for_others, _) = compiled(table, Whose::WaitsForOthers, person)?;
            assert_eq!(for_others, format!("(NOT {for_them})"));
        }
        Ok(())
    }

    #[test]
    fn a_monitor_is_looked_after_by_its_owners_alone() -> TestResult {
        let on_duty_in_a_team = responder(vec![TEAM], vec![POLICY]);
        let (sql, _) = compiled("Monitor", Whose::Theirs, on_duty_in_a_team)?;
        assert_eq!(
            sql,
            "(EXISTS (SELECT 1 FROM \"MonitorOwnerUser\" h1 WHERE h1.\"monitorId\" = t0.\"_id\" \
             AND h1.\"userId\" = $1 AND h1.\"deletedAt\" IS NULL) \
             OR EXISTS (SELECT 1 FROM \"MonitorOwnerTeam\" h2 WHERE h2.\"monitorId\" = t0.\"_id\" \
             AND h2.\"teamId\" = ANY($2::uuid[]) AND h2.\"deletedAt\" IS NULL))"
        );
        Ok(())
    }

    #[test]
    fn a_record_with_no_owners_is_weighed_for_nobody() {
        let alone = responder(vec![], vec![]);
        assert_eq!(WhoseRecord::of("Label", Whose::Theirs, alone), None);
    }
}
