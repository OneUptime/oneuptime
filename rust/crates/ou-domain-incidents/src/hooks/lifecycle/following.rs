//! What the moves of an episode's members set off, and those of the alerts linked to an incident,
//! done behind whoever moved the episode or the incident (#18561).
//!
//! The on-call runs and pages about them ended as they moved (`MovingRecords::move_together`).
//! What else follows a change of state - feeds and chats, reminders, SLA, measurements - is done
//! here line by line, as for a record that moved by itself. The job of the change that took them
//! along keeps the lines until all of that is done ([`StateSteps`]).

use super::super::moved_together::{
    keep_incident, take_along, tell, write_linked_alerts_moved, MovedRecord, Taken, TakenAlongBy,
    ALERTS, INCIDENTS,
};
use super::super::records::{announce_moves, move_alone, Moved, Record, ToMove};
use super::super::state_steps::{handed_on_to_line_along, FollowersNotice, LineAlong, StateSteps};
use super::episode_members::MembersAlong;
use super::linked_alerts::take_linked_along;
use super::*;
use crate::on_their_way;
use futures::{stream, StreamExt};
use ou_model_hooks::record_follow_up::IS_LAST_TRY;
use std::collections::BTreeMap;

const INCIDENT_LINES: &str = "IncidentStateTimeline";

/// How many lines are gone on with at the same time.
const GONE_ON_WITH_AT_ONCE: usize = 5;

/// Has the alerts linked to an incident follow it, behind whoever moved it, and then ends what its
/// own move set off, `steps`. When its episode took it along, they follow with the alerts of the
/// episode's other incidents.
pub(crate) async fn follow_incident(
    ctx: HookContext<'_>,
    pool: &PgPool,
    feeds: &RecordFeeds,
    incident: TakenAlongBy,
    steps: StateSteps,
) {
    if steps.are_along() {
        keep_incident(incident);
        steps.end().await;
    } else {
        let members = MembersAlong::default();
        go_on_with_those_along(ctx, pool, feeds, incident, steps, members).await;
    }
}

/// Goes on, behind whoever moved `by`, with what the records set off that moved along with it, and
/// moves those that still are to: `members`, when it is an episode, and the alerts linked to an
/// incident among them, or to itself. Then ends what its own move set off, `steps`.
pub(crate) async fn go_on_with_those_along(
    ctx: HookContext<'_>,
    pool: &PgPool,
    feeds: &RecordFeeds,
    by: TakenAlongBy,
    steps: StateSteps,
    members: MembersAlong,
) {
    let takes_some = by.record.event_type == WorkspaceEventType::Incident
        || !steps.along().is_empty()
        || !members.alone.is_empty();
    let project_id = Uuid::parse_str(&by.record.project_id).ok();
    let Some(project_id) = project_id.filter(|_| takes_some) else {
        steps.end().await;
        return;
    };
    let (service, table) = (ctx.service.clone(), ctx.table);
    let (pool, feeds) = (pool.clone(), feeds.clone());
    on_their_way::start(async move {
        let ctx = HookContext {
            service: &service,
            table,
        };
        let following = Following {
            ctx,
            pool: &pool,
            feeds: &feeds,
            project_id,
            by,
            steps,
        };
        following.finish(members).await;
    });
}

/// An episode or an incident, and what is left to do of what its move set off.
struct Following<'a> {
    ctx: HookContext<'a>,
    pool: &'a PgPool,
    feeds: &'a RecordFeeds,
    project_id: Uuid,
    by: TakenAlongBy,
    steps: StateSteps,
}

/// The lines that were gone on with, each with whether nothing is left of what it set off, and what
/// their records kept meanwhile.
#[derive(Debug)]
struct GoneOn {
    lines: Vec<(LineAlong, bool)>,
    taken: Taken,
}

impl Following<'_> {
    async fn finish(mut self, members: MembersAlong) {
        // Its feed says that it moved, unless that step is among those that are left.
        let is_said_itself = !self.steps.left().are_any();
        let is_last_try = self.steps.are_last_try();

        let leading = self.incidents_with_alerts();
        let leading = (self.project_id, leading.as_slice());
        let mut linked = take_linked_along(self.pool, leading, &mut self.steps).await;
        let moves: Vec<Moved> = (members.moved.into_iter())
            .chain(std::mem::take(&mut linked.moved))
            .collect();
        // Side by side: one that somebody else is changing holds up nobody but itself.
        let (mut moved, linked_alone, (incidents, mut alerts)) = tokio::join!(
            self.move_alone(members.alone),
            linked.move_alone(self.ctx, self.pool, &self.steps),
            self.go_on_with_lines(&moves),
        );
        self.count_alerts(is_said_itself, &incidents, &mut alerts, &linked_alone)
            .await;

        // An incident stays with its alerts, which need it to be moved and counted.
        let is_waited_for = |incident_id: Uuid| {
            let mut names = alerts.lines.iter().map(|(line, _)| line.with_incident);
            linked.not_followed.contains(&incident_id) || names.any(|id| id == Some(incident_id))
        };
        let incidents_stay = (incidents.lines.iter())
            .filter(|(line, is_done)| !is_done || is_waited_for(line.record_id));
        let alerts_stay = (alerts.lines.iter())
            .filter(|(line, is_done)| !is_done || line.with_incident.is_some());
        let mut stay: Vec<LineAlong> = incidents_stay
            .chain(alerts_stay)
            .map(|(line, _)| line.clone())
            .collect();
        if !stay.is_empty() {
            self.steps.left().leave();
        }

        // The channels hear of all that moved in one message, and of each of them once.
        let is_told = |one: &MovedRecord| {
            let mut lines = incidents.lines.iter().chain(&alerts.lines);
            lines.any(|(line, _)| line.is_told && is_move_of(line, one))
        };
        moved.extend(linked_alone.into_iter().map(|(_, alert)| alert));
        let kept = incidents.taken.moved.into_iter().chain(alerts.taken.moved);
        moved.extend(kept.filter(|one| !is_told(one)));
        for line in &mut stay {
            line.is_told = line.is_told || moved.iter().any(|one| is_move_of(line, one));
        }
        // The emails about one whose line stays go out when that is gone on with again.
        let goes_again = |notice: &FollowersNotice| {
            !is_last_try && (stay.iter()).any(|line| is_record(&notice.record_id, line.record_id))
        };
        let followers = (incidents.taken.followers.into_iter())
            .chain(alerts.taken.followers)
            .filter(|notice| !goes_again(notice))
            .collect();

        let Self {
            ctx,
            feeds,
            by,
            mut steps,
            ..
        } = self;
        steps.keep_along(stay, followers);
        // Nothing notes that they heard of it, so they do not where the job tells them once more.
        if steps.end().await {
            tell(ctx, feeds, &by, moved).await;
        }
    }

    /// Tells of `moves`, and does what the lines of those that moved along set off: those of the
    /// incidents first, and then those of the alerts.
    async fn go_on_with_lines(&self, moves: &[Moved]) -> (GoneOn, GoneOn) {
        announce_moves(self.ctx, self.project_id, moves).await;
        let is_last_try = self.steps.are_last_try();
        let (of_incidents, of_alerts) = (self.steps.along().iter().cloned())
            .partition::<Vec<_>, _>(|line| line.timeline == INCIDENT_LINES);
        let incidents = go_on_with(self.ctx, INCIDENTS, of_incidents, is_last_try).await;
        let alerts = go_on_with(self.ctx, ALERTS, of_alerts, is_last_try).await;
        (incidents, alerts)
    }

    /// Has the feed of each incident say how many of the alerts linked to it moved along, `alerts`
    /// and those that moved alone, once it says that the incident did. Those that are counted go
    /// without its name from then on.
    async fn count_alerts(
        &self,
        is_said_itself: bool,
        incidents: &GoneOn,
        alerts: &mut GoneOn,
        moved_alone: &[(Uuid, MovedRecord)],
    ) {
        let mut moved_into: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
        for (line, _) in &alerts.lines {
            if let Some(incident_id) = line.with_incident {
                let states = moved_into.entry(incident_id).or_default();
                states.push(line.state_id.to_string());
            }
        }
        for (incident_id, alert) in moved_alone {
            let states = moved_into.entry(*incident_id).or_default();
            states.push(alert.state_id.clone());
        }
        for (incident_id, states) in moved_into {
            let is_it = |by: &&TakenAlongBy| is_record(&by.record.id, incident_id);
            let (incident, is_said) = if is_it(&&self.by) {
                (Some(&self.by), is_said_itself)
            } else {
                let line = (incidents.lines.iter()).find(|(line, _)| line.record_id == incident_id);
                // No line is there any more where the change was taken back.
                let is_done = line.is_none_or(|(_, is_done)| *is_done);
                (incidents.taken.incidents.iter().find(is_it), is_done)
            };
            let is_counted = match incident {
                Some(incident) if is_said || self.steps.are_last_try() => {
                    let since = self.steps.since();
                    write_linked_alerts_moved(self.ctx, self.feeds, incident, &states, since).await
                }
                Some(_) => false,
                None => is_said,
            };
            if is_counted {
                for (line, _) in &mut alerts.lines {
                    line.with_incident = line.with_incident.filter(|id| *id != incident_id);
                }
            }
        }
    }

    /// The incidents whose linked alerts are to follow: itself, or those that moved along with it.
    fn incidents_with_alerts(&self) -> Vec<Uuid> {
        if self.by.record.event_type == WorkspaceEventType::Incident {
            return Uuid::parse_str(&self.by.record.id).into_iter().collect();
        }
        (self.steps.along().iter())
            .filter(|line| line.timeline == INCIDENT_LINES)
            .map(|line| line.record_id)
            .collect()
    }

    /// Moves the members that did not move with the others, each by itself: those that did.
    async fn move_alone(&self, members: Vec<ToMove>) -> Vec<MovedRecord> {
        let (record, kinds) = match self.by.record.event_type {
            WorkspaceEventType::IncidentEpisode => (Record::Incident, INCIDENTS),
            _ => (Record::Alert, ALERTS),
        };
        let moving = async {
            for member in &members {
                let of_project = (record, self.project_id);
                let by = self.steps.moved_by();
                let moved = move_alone(self.ctx, self.pool, of_project, member, by).await;
                if let Err(error) = moved {
                    self.steps.left().leave_unless_refused(&error);
                    tracing::error!(
                        project_id = %self.project_id,
                        episode_id = %self.by.record.id,
                        record_id = %member.record_id,
                        %error,
                        "A member of an episode could not move along with it"
                    );
                }
            }
        };
        let ((), taken) = take_along(kinds, moving).await;
        taken.moved
    }
}

/// Does what `lines`, of records of `kinds`, set off, but for one that is not there any more.
async fn go_on_with(
    ctx: HookContext<'_>,
    kinds: &'static [WorkspaceEventType],
    lines: Vec<LineAlong>,
    is_last_try: bool,
) -> GoneOn {
    let going_on = stream::iter(lines)
        .map(|line| go_on_with_line(ctx, line, is_last_try))
        .buffer_unordered(GONE_ON_WITH_AT_ONCE)
        .collect::<Vec<_>>();
    let (lines, taken) = take_along(kinds, going_on).await;
    GoneOn {
        lines: lines.into_iter().flatten().collect(),
        taken,
    }
}

async fn go_on_with_line(
    ctx: HookContext<'_>,
    line: LineAlong,
    is_last_try: bool,
) -> Option<(LineAlong, bool)> {
    let mut create_by = CreateBy::new(PgRow::new(), InteractionProps::root());
    if is_last_try {
        let misc = &mut create_by.misc_data_props;
        misc.insert(IS_LAST_TRY.to_string(), json!(true));
    }
    let gone_on = async {
        let timeline = table(&line.timeline)?;
        let handed_on = handed_on_to_line_along();
        (ctx.service)
            .finish_create(timeline, line.line_id, create_by, handed_on)
            .await
    };
    match gone_on.await {
        Ok(Some(_)) => Some((line, true)),
        Ok(None) => None,
        Err(error) => {
            tracing::error!(
                timeline = %line.timeline,
                line_id = %line.line_id,
                record_id = %line.record_id,
                %error,
                "What a record sets off that moved along with another could not all be done"
            );
            Some((line, false))
        }
    }
}

fn is_record(id: &str, record_id: Uuid) -> bool {
    Uuid::parse_str(id).is_ok_and(|id| id == record_id)
}

/// Whether `line` is of the move that `moved` tells of.
fn is_move_of(line: &LineAlong, moved: &MovedRecord) -> bool {
    is_record(&moved.record.id, line.record_id) && is_record(&moved.state_id, line.state_id)
}
