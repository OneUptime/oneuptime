//! The records the chains would open that are hidden from one caller (#7213, #9370): private,
//! and not theirs to see once they exist (`WhoIsToldService.readHiddenFromCaller`) - as each
//! monitor's card hides them from the same caller.

use super::model::{is_event_hidden, Event, WhoIsToldResult};
use crate::state::DomainError;
use ou_db_pg::record_privacy::should_bypass_record_privacy;
use ou_db_pg::{InteractionProps, UserType};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// The most rows of a kind read at once (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;

/// Whether a caller may read a private record held in memory, whose owners are known by id
/// (`canReadPrivateRecordWithOwners`): when they see every private record, when they are one of
/// its owners, or when they have accepted their invitation to a team of its owners - by
/// lower-cased id. A caller who is no person reads none, and neither does a run whose report
/// others read.
pub fn can_read_private_record_with_owners(
    props: &InteractionProps,
    owner_user_ids: &[String],
    owner_team_ids: &[String],
    caller_accepted_team_ids: &HashSet<String>,
) -> bool {
    if props.audience().is_some() {
        return false;
    }
    if should_bypass_record_privacy(props) {
        return true;
    }
    let Some(caller) = props
        .user_id
        .as_deref()
        .filter(|_| props.user_type != UserType::Workflow)
        .map(str::to_lowercase)
        .filter(|id| !id.is_empty())
    else {
        return false;
    };
    owner_user_ids.iter().any(|id| id.to_lowercase() == caller)
        || owner_team_ids
            .iter()
            .any(|id| caller_accepted_team_ids.contains(&id.to_lowercase()))
}

/// The teams among `team_ids` whose invitation the caller has accepted, by lower-cased id
/// (`readCallerAcceptedTeamIds`): those through which a private record's owner team lets them
/// read it. None for a caller who sees every private record anyway, or who is no person.
async fn read_caller_accepted_team_ids(
    pool: &PgPool,
    props: &InteractionProps,
    team_ids: &HashSet<String>,
) -> Result<HashSet<String>, DomainError> {
    let Some(user) = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Ok(HashSet::new());
    };
    if team_ids.is_empty() || should_bypass_record_privacy(props) {
        return Ok(HashSet::new());
    }
    let teams: Vec<Uuid> = team_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let rows: Vec<(Option<String>,)> = sqlx::query_as(
        r#"SELECT "teamId"::text FROM "TeamMember"
           WHERE "userId" = $1 AND "teamId" = ANY($2) AND "hasAcceptedInvitation" = true
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(user)
    .bind(&teams)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await
    .map_err(|error| {
        DomainError::Internal(format!(
            "Who is told could not read the caller's teams: {error}"
        ))
    })?;
    Ok(rows
        .into_iter()
        .filter_map(|(id,)| id)
        .map(|id| id.to_lowercase())
        .filter(|id| !id.is_empty())
        .collect())
}

/// Who a caller is, for the private records the chains would open: what tells whether each is
/// hidden from them.
#[derive(Debug, Clone)]
pub struct HiddenFromCaller {
    props: InteractionProps,
    accepted_team_ids: HashSet<String>,
}

impl HiddenFromCaller {
    /// Whether `event` is hidden from the caller (`isWhoIsToldEventHidden`): private, and not
    /// theirs to read by the owners the resolver worked out for it.
    pub fn is_hidden(&self, event: &Event) -> bool {
        is_event_hidden(event, &|event| {
            can_read_private_record_with_owners(
                &self.props,
                &event.owner_ids.user_ids,
                &event.owner_ids.team_ids,
                &self.accepted_team_ids,
            )
        })
    }
}

/// What tells the records these chains would open that are hidden from the caller
/// (`readHiddenFromCaller`): the teams that own a private one are read for the caller once.
pub async fn read_hidden_from_caller(
    pool: &PgPool,
    props: &InteractionProps,
    chains: &[WhoIsToldResult],
) -> Result<HiddenFromCaller, DomainError> {
    let private_owner_team_ids: HashSet<String> = chains
        .iter()
        .flat_map(WhoIsToldResult::all_events)
        .filter(|event| event.is_private)
        .flat_map(|event| event.owner_ids.team_ids.iter().cloned())
        .collect();
    Ok(HiddenFromCaller {
        props: props.clone(),
        accepted_team_ids: read_caller_accepted_team_ids(pool, props, &private_owner_team_ids)
            .await?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::ReadAudience;

    fn person(id: &str) -> InteractionProps {
        InteractionProps {
            user_id: Some(id.to_string()),
            user_type: UserType::User,
            ..InteractionProps::default()
        }
    }

    #[test]
    fn a_private_record_is_read_by_its_owners_and_the_members_of_its_teams() {
        let teams: HashSet<String> = ["team-a".to_string()].into_iter().collect();
        let owners = ["Ana".to_string()];
        let owner_teams = ["TEAM-A".to_string()];
        assert!(can_read_private_record_with_owners(
            &person("ana"),
            &owners,
            &[],
            &HashSet::new()
        ));
        assert!(can_read_private_record_with_owners(
            &person("bob"),
            &[],
            &owner_teams,
            &teams
        ));
        assert!(!can_read_private_record_with_owners(
            &person("bob"),
            &owners,
            &[],
            &teams
        ));
        // A workflow's step is no person, and reads none.
        let step = InteractionProps {
            user_type: UserType::Workflow,
            ..person("ana")
        };
        assert!(!can_read_private_record_with_owners(
            &step,
            &owners,
            &[],
            &HashSet::new()
        ));
        // The server itself reads every one, but none for a report that others read.
        assert!(can_read_private_record_with_owners(
            &InteractionProps::root(),
            &[],
            &[],
            &HashSet::new()
        ));
        assert!(!can_read_private_record_with_owners(
            &ReadAudience::of_project(Uuid::nil()).read_props(),
            &owners,
            &owner_teams,
            &teams
        ));
    }
}
