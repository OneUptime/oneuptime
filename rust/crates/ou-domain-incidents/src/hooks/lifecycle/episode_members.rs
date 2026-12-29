//! An episode takes its members along into a later state: an incident episode its incidents, an
//! alert episode its alerts (Node's `IncidentStatesChange` and `AlertStatesChange`).

use super::super::records::{Moved, MovingRecords, Record, ToMove};
use super::super::state_steps::StateSteps;
use super::*;
use crate::episode_causes::STATE_CHANGED_BY_EPISODE;

/// An episode's move into a state that it takes its members along into.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EpisodeMove {
    /// Whether it is an episode of incidents, not of alerts.
    pub(crate) is_incident: bool,
    pub(crate) project_id: Uuid,
    pub(crate) episode_id: Uuid,
    pub(crate) state_id: Uuid,
    /// Only the members that joined it up to then, when given.
    pub(crate) members_up_to: Option<DateTime<Utc>>,
}

/// The members an episode takes along.
#[derive(Debug, Default)]
pub(crate) struct MembersAlong {
    /// Those that moved together.
    pub(super) moved: Vec<Moved>,
    /// Those that are still to move, each by itself.
    pub(super) alone: Vec<ToMove>,
}

/// Moves the members of an episode whose state comes before the one it moved into, for whoever
/// moved it. Their owners are not told of it (`isOwnerNotified`). They move now, whatever time the
/// episode's change is dated (`IncidentStatesChange`): what a record went through since then stays
/// before it in its timeline. The on-call runs and pages about them end as they move; `steps` keep
/// their lines, for whoever goes on with what else that sets off. One that cannot be moved is left,
/// and keeps no other from it.
///
/// How many move is known then, unless the members could not be read.
pub(crate) async fn take_members_along(
    pool: &PgPool,
    episode: EpisodeMove,
    steps: &mut StateSteps,
) -> MembersAlong {
    let (states, members) = match read_members(pool, episode).await {
        Ok(read) => read,
        Err(error) => {
            steps.left().leave();
            tracing::error!(
                project_id = %episode.project_id,
                episode_id = %episode.episode_id,
                %error,
                "The members of an episode could not be read to move along with it"
            );
            return MembersAlong::default();
        }
    };
    let members = members_before(&states, members, episode.state_id);
    steps.count_members(members.len());
    let by = steps.moved_by().clone();
    let records = MovingRecords {
        pool,
        record: if episode.is_incident {
            Record::Incident
        } else {
            Record::Alert
        },
        project_id: episode.project_id,
        states: &states,
        by: &by,
    };
    let outcome = records.move_together(members, steps).await;
    if !outcome.left.is_empty() {
        steps.left().leave();
    }
    MembersAlong {
        moved: outcome.moved,
        alone: outcome.alone,
    }
}

/// A member of an episode, and the state it is in.
type MemberNow = (Uuid, Uuid);

/// The states the members of `episode` can be in, and its members.
async fn read_members(
    pool: &PgPool,
    episode: EpisodeMove,
) -> Result<(Vec<StateDefinition>, Vec<MemberNow>), DomainError> {
    let (state_table, membership, episode_column, record_column, table, state_column) =
        if episode.is_incident {
            (
                "IncidentState",
                "IncidentEpisodeMember",
                "incidentEpisodeId",
                "incidentId",
                "Incident",
                "currentIncidentStateId",
            )
        } else {
            (
                "AlertState",
                "AlertEpisodeMember",
                "alertEpisodeId",
                "alertId",
                "Alert",
                "currentAlertStateId",
            )
        };
    let states = load_state_definitions(pool, state_table, episode.project_id).await?;
    let members = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT DISTINCT record."_id", record."{state_column}"
           FROM "{membership}" member
           JOIN "{table}" record
             ON record."_id" = member."{record_column}" AND record."deletedAt" IS NULL
           WHERE member."{episode_column}" = $1 AND member."projectId" = $2
             AND member."deletedAt" IS NULL
             AND ($3::timestamptz IS NULL OR member."createdAt" <= $3)"#
    )))
    .bind(episode.episode_id)
    .bind(episode.project_id)
    .bind(episode.members_up_to)
    .fetch_all(pool)
    .await
    .map_err(pg_err("episode members"))?;
    Ok((states, members))
}

/// The moves of those of `members` that an episode takes along into `target`: their own state comes
/// before it, or has no place among the project's.
fn members_before(
    states: &[StateDefinition],
    members: Vec<MemberNow>,
    target: Uuid,
) -> Vec<ToMove> {
    let order_of = |state_id: Uuid| {
        let state_id = state_id.to_string();
        let state = (states.iter()).find(|state| state.id.eq_ignore_ascii_case(&state_id));
        state.and_then(|state| state.order)
    };
    let Some(target_order) = order_of(target) else {
        return Vec::new();
    };
    (members.into_iter())
        .filter(|&(_, state_id)| {
            state_id != target && order_of(state_id).is_none_or(|order| order < target_order)
        })
        .map(|(record_id, from)| ToMove {
            record_id,
            from,
            to: target,
            cause: STATE_CHANGED_BY_EPISODE.to_string(),
            with_incident: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_episode_takes_along_the_members_whose_state_comes_before_its_own() {
        let [created, acknowledged, monitoring, resolved, unknown] =
            [1, 2, 3, 4, 5].map(Uuid::from_u128);
        let states: Vec<StateDefinition> = [created, acknowledged, monitoring, resolved]
            .into_iter()
            .zip(1..)
            .map(|(id, order)| StateDefinition {
                id: id.to_string(),
                project_id: "p".to_string(),
                name: format!("State {order}"),
                order: Some(order),
                is_created_state: id == created,
                is_acknowledged_state: id == acknowledged,
                is_resolved_state: id == resolved,
            })
            .collect();
        let member = |of: Uuid| (Uuid::from_u128(10 + of.as_u128()), of);
        let members = [created, acknowledged, monitoring, resolved, unknown].map(member);
        let taken = |into: Uuid| -> Vec<Uuid> {
            let moves = members_before(&states, members.to_vec(), into);
            assert!(moves.iter().all(|one| one.to == into));
            moves.into_iter().map(|one| one.from).collect()
        };
        assert_eq!(taken(acknowledged), [created, unknown]);
        assert_eq!(
            taken(resolved),
            [created, acknowledged, monitoring, unknown]
        );
        assert_eq!(taken(created), [unknown]);
        assert!(taken(unknown).is_empty());
    }
}
