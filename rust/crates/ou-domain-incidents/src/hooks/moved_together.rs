//! Records another one takes along into a state: an episode its incidents or alerts, an incident
//! its linked alerts (Node's `IncidentStatesChange` and `AlertStatesChange`).
//!
//! Each says so in its own feed as it moves. Its channels hear of it once all have moved: those
//! opened for it, of it alone; a channel that hears of several of them, of all in one message that
//! links to what took them along - and not where that was posted, which says how many moved.

use super::state_steps::StateSteps;
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceMessageOfMany, WorkspaceMessagesOfMany,
    WorkspaceRecord, WorkspaceUpdateKind,
};
use ou_db_pg::{DbError, HookContext};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::entry_words::{archiving, state_changed};
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::state_changes::{in_background, RecordStates, StateChange, StateMeaning};
use parking_lot::Mutex;
use std::future::Future;
use std::sync::Arc;

/// The records an incident episode takes along.
pub(super) const INCIDENTS: &[WorkspaceEventType] = &[WorkspaceEventType::Incident];

/// The records an alert episode takes along, and an incident its linked ones.
pub(super) const ALERTS: &[WorkspaceEventType] = &[WorkspaceEventType::Alert];

/// A record that moved along with another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MovedRecord {
    /// The record.
    pub(super) record: WorkspaceRecord,
    /// The state it moved into.
    pub(super) state_id: String,
    state_before_id: Option<String>,
}

/// What moved along with another record.
#[derive(Debug, Default)]
pub(super) struct Taken {
    /// The records that moved, whose channels are still to be told ([`tell`]).
    pub(super) moved: Vec<MovedRecord>,
    /// The incidents among them whose linked alerts are still to follow.
    pub(super) incidents: Vec<LeadingIncident>,
}

/// An incident in a state that its linked alerts follow it into.
#[derive(Debug)]
pub(super) struct LeadingIncident {
    /// The incident, as the alerts are taken along by it.
    pub(super) incident: TakenAlongBy,
    /// What its own move sets off, which ends with its alerts.
    pub(super) steps: StateSteps,
}

/// The records moving along in a task.
#[derive(Debug, Clone)]
struct Along {
    kinds: &'static [WorkspaceEventType],
    taken: Arc<Mutex<Taken>>,
}

tokio::task_local! {
    static ALONG: Along;
}

/// Runs `work`, which moves records of `kinds` along with another one: its answer, and what moved.
pub(super) async fn take_along<F: Future>(
    kinds: &'static [WorkspaceEventType],
    work: F,
) -> (F::Output, Taken) {
    let along = Along {
        kinds,
        taken: Arc::default(),
    };
    let taken = Arc::clone(&along.taken);
    let answer = ALONG.scope(along, work).await;
    let taken = std::mem::take(&mut *taken.lock());
    (answer, taken)
}

/// Whether the record of `change` moves along with another, and is kept to be told with the rest.
pub(super) fn is_along(change: &StateChange<'_>) -> bool {
    ALONG
        .try_with(|along| {
            let is_kept = along.kinds.contains(&change.record.event_type);
            if is_kept && change.is_current && change.state_before_id.is_some() {
                along.taken.lock().moved.push(MovedRecord {
                    record: change.record.clone(),
                    state_id: change.state_id.to_string(),
                    state_before_id: change.state_before_id.map(str::to_string),
                });
            }
            is_kept
        })
        .unwrap_or(false)
}

/// Keeps an incident that moves along with its episode, whose linked alerts follow with those of
/// the others. Gives back one that moves on its own.
pub(super) fn keep_incident(incident: LeadingIncident) -> Option<LeadingIncident> {
    let along = ALONG.try_with(|along| {
        let is_kept = along.kinds.contains(&WorkspaceEventType::Incident);
        is_kept.then(|| Arc::clone(&along.taken))
    });
    let Ok(Some(taken)) = along else {
        return Some(incident);
    };
    taken.lock().incidents.push(incident);
    None
}

/// What took records along into a state.
#[derive(Debug, Clone)]
pub(super) struct TakenAlongBy {
    /// The episode, or the incident.
    pub(super) record: WorkspaceRecord,
    /// The updates its own move was posted as; none when it was not posted.
    pub(super) posted_as: Option<Vec<WorkspaceUpdateKind>>,
}

/// Writes in an incident's feed how many of its linked alerts moved along into which state, and
/// posts it as the incident's own move was posted.
pub(super) async fn write_linked_alerts_moved(
    ctx: HookContext<'_>,
    feeds: &RecordFeeds,
    by: &TakenAlongBy,
    moved: &[MovedRecord],
) {
    let Some(first) = moved.first() else {
        return;
    };
    let written = async {
        let states = RecordStates::read(ctx.service, &first.record).await?;
        let mut moved_into: Vec<(usize, &str)> = Vec::new();
        for one in moved {
            let known = moved_into.iter_mut().find(|(_, id)| *id == one.state_id);
            match known {
                Some((count, _)) => *count += 1,
                None => moved_into.push((1, &one.state_id)),
            }
        }
        let mut counts: Vec<(usize, StateMeaning)> = moved_into
            .into_iter()
            .filter_map(|(count, id)| Some((count, states.get(id)?)))
            .collect();
        // The resolved ones first: it is what the incident's move did to most of them.
        counts.sort_by_key(|(_, state)| !state.is_complete);
        let incident = feeds.name(ctx.service, &by.record).await?.markdown();
        let Some(said) = linked_alerts_moved(&counts, &incident) else {
            return Ok::<_, DbError>(());
        };
        let mut entry = RecordEntry::new("IncidentStateChanged", said);
        if let Some(color) = counts.first().and_then(|(_, state)| state.color.as_ref()) {
            entry = entry.color(color);
        }
        if let Some(kinds) = &by.posted_as {
            entry = entry.posted().as_updates(kinds.clone());
        }
        feeds.write(ctx.service, &by.record, entry).await;
        Ok(())
    };
    if let Err(error) = written.await {
        tracing::error!(
            record_id = %by.record.id,
            error = %error,
            "how many linked alerts moved with an incident could not be written in its feed"
        );
    }
}

/// `✅ **5 linked alerts** moved to **Resolved**, and **2** to **Acknowledged**, with **[Incident
/// INC-7](…)**.` (`getLinkedAlertsMovedMarkdown`). None when no alert moved.
fn linked_alerts_moved(
    counts: &[(usize, StateMeaning)],
    incident: &MarkdownText,
) -> Option<String> {
    let ((count, state), others) = counts.split_first()?;
    let alerts = format!("{count} linked alert{}", if *count == 1 { "" } else { "s" });
    let opening = format!("{} **", state.stage.emoji());
    let mut others: String = others
        .iter()
        .map(|(count, state)| {
            FeedMarkdown::template(
                &[", and **", "** to **", "**"],
                &[
                    MarkdownArg::Text(&count.to_string()),
                    MarkdownArg::Text(&state.name),
                ],
            )
            .into_string()
        })
        .collect();
    if !others.is_empty() {
        others.push(',');
    }
    let said = FeedMarkdown::template(
        &[&opening, "** moved to **", "**", " with **", "**."],
        &[
            MarkdownArg::Text(&alerts),
            MarkdownArg::Text(&state.name),
            MarkdownArg::Markdown(&FeedMarkdown::as_markdown(&others)),
            MarkdownArg::Markdown(incident),
        ],
    );
    Some(said.into_string())
}

/// Tells the channels of the records that moved along with another, in the background. Where that
/// one moved along itself, its own are told with the rest of them.
pub(super) async fn tell(
    ctx: HookContext<'_>,
    feeds: &RecordFeeds,
    by: TakenAlongBy,
    mut moved: Vec<MovedRecord>,
) {
    let _ = ALONG.try_with(|along| {
        let (kept, rest) = moved
            .drain(..)
            .partition::<Vec<_>, _>(|one| along.kinds.contains(&one.record.event_type));
        along.taken.lock().moved.extend(kept);
        moved = rest;
    });
    while let Some(first) = moved.first() {
        let key = (first.record.event_type, first.state_id.clone());
        let (together, rest) = moved
            .into_iter()
            .partition::<Vec<_>, _>(|one| (one.record.event_type, one.state_id.clone()) == key);
        moved = rest;
        match telling(ctx, feeds, &by, &together).await {
            Ok(Some(telling)) => {
                let messaging = Arc::clone(&feeds.workspace_messaging);
                in_background(async move {
                    for (message, last_words) in &telling.own {
                        messaging.post_message(message).await;
                        if let Some(last_words) = last_words {
                            messaging
                                .archive_record_channels(&message.record, last_words)
                                .await;
                        }
                    }
                    messaging.post_messages_together(&telling.shared).await;
                })
                .await;
            }
            Ok(None) => {}
            Err(error) => tracing::error!(
                record_id = %by.record.id,
                event_type = by.record.event_type.as_str(),
                error = %error,
                "the channels of the records that moved along with another could not be told"
            ),
        }
    }
}

/// What the channels of records that moved into one state are told.
struct Telling {
    /// For the channels opened for each record: that it moved and, once it is over, the words they
    /// are archived with.
    own: Vec<(WorkspaceMessage, Option<String>)>,
    shared: WorkspaceMessagesOfMany,
}

async fn telling(
    ctx: HookContext<'_>,
    feeds: &RecordFeeds,
    by: &TakenAlongBy,
    moved: &[MovedRecord],
) -> Result<Option<Telling>, DbError> {
    let Some(first) = moved.first() else {
        return Ok(None);
    };
    let states = RecordStates::read(ctx.service, &first.record).await?;
    let Some(state) = states.get(&first.state_id) else {
        return Ok(None);
    };
    let noun = match first.record.event_type {
        WorkspaceEventType::Incident => "Incidents",
        _ => "Alerts",
    };
    let taken_by = feeds.name(ctx.service, &by.record).await?.markdown();
    let opening = format!(
        "{} Changed the State of **{{count}} {noun}** to **",
        state.stage.emoji()
    );
    let heading = FeedMarkdown::template(
        &[&opening, "** with **", "**:"],
        &[
            MarkdownArg::Text(&state.name),
            MarkdownArg::Markdown(&taken_by),
        ],
    )
    .into_string();
    let mut telling = Telling {
        own: Vec::with_capacity(moved.len()),
        shared: WorkspaceMessagesOfMany {
            messages: Vec::with_capacity(moved.len()),
            shared_channels_only: true,
            except_where_heard: by.posted_as.clone().map(|kinds| (by.record.clone(), kinds)),
            skips_records_not_announced: true,
        },
    };
    for one in moved {
        let name = feeds.name(ctx.service, &one.record).await?.markdown();
        let was_complete = one
            .state_before_id
            .as_deref()
            .and_then(|before| states.get(before))
            .is_some_and(|state| state.is_complete);
        let mut message = WorkspaceMessage::new(
            one.record.clone(),
            state_changed(state.stage, &name, &state.name).into_string(),
        );
        message.update_kinds = Some(vec![if state.is_complete == was_complete {
            WorkspaceUpdateKind::StateChanges
        } else {
            WorkspaceUpdateKind::ResolvedAndReopened
        }]);
        telling.shared.messages.push(WorkspaceMessageOfMany {
            message: message.clone(),
            say_together_as: one.state_id.clone(),
            heading: heading.clone(),
            line: name.to_string(),
        });
        message.only_record_channels = true;
        telling
            .own
            .push((message, state.is_last.then(|| archiving(&name, false))));
    }
    Ok(Some(telling))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{CreateBy, InteractionProps, OnCreate, PgRow};
    use ou_model_hooks::entry_words::StateStage;

    fn change<'a>(
        kind: WorkspaceEventType,
        before: Option<&'a str>,
        props: &'a InteractionProps,
    ) -> StateChange<'a> {
        StateChange {
            record: WorkspaceRecord::new("p", kind, "r"),
            state_id: "resolved",
            state_before_id: before,
            has_state_after: false,
            is_current: true,
            root_cause: None,
            user_id: None,
            props,
            members_moved: 0,
        }
    }

    #[test]
    fn an_incident_s_feed_counts_the_linked_alerts_that_moved_with_it() {
        let state = |name: &str, stage: StateStage| StateMeaning {
            name: name.to_string(),
            color: None,
            is_complete: stage == StateStage::Over,
            is_last: stage == StateStage::Over,
            stage,
        };
        let resolved = state("Resolved", StateStage::Over);
        let is_maintenance = false;
        let acknowledged = state("Acknowledged", StateStage::UnderWay { is_maintenance });
        let incident = FeedMarkdown::as_markdown("[Incident INC-7](https://ou.test/i)");
        for (counts, said) in [
            (
                vec![(2, resolved.clone())],
                "✅ **2 linked alerts** moved to **Resolved** with **[Incident INC-7](https://ou.test/i)**.",
            ),
            (
                vec![(1, resolved), (3, acknowledged)],
                "✅ **1 linked alert** moved to **Resolved**, and **3** to **Acknowledged**, with **[Incident INC-7](https://ou.test/i)**.",
            ),
        ] {
            assert_eq!(linked_alerts_moved(&counts, &incident).as_deref(), Some(said));
        }
        assert_eq!(linked_alerts_moved(&[], &incident), None);
    }

    #[tokio::test]
    async fn only_records_of_the_kinds_taken_along_are_told_with_the_rest() {
        let props = InteractionProps::root();
        let alert = change(WorkspaceEventType::Alert, Some("created"), &props);
        assert!(!is_along(&alert));
        let (answer, taken) = take_along(ALERTS, async {
            (
                is_along(&alert),
                is_along(&change(WorkspaceEventType::Incident, Some("x"), &props)),
                // Its Created message says its first state.
                is_along(&change(WorkspaceEventType::Alert, None, &props)),
            )
        })
        .await;
        assert_eq!(answer, (true, false, true));
        assert_eq!(taken.moved.len(), 1);
        assert_eq!(taken.moved[0].state_before_id.as_deref(), Some("created"));
    }

    #[tokio::test]
    async fn the_alerts_of_an_incident_follow_with_those_of_its_episode_s_others() {
        let line = OnCreate::new(CreateBy::new(PgRow::new(), InteractionProps::root()));
        let incident = || LeadingIncident {
            incident: TakenAlongBy {
                record: WorkspaceRecord::new("p", WorkspaceEventType::Incident, "i"),
                posted_as: None,
            },
            steps: StateSteps::begin(None, "IncidentStateTimeline", &line, &PgRow::new(), true).0,
        };
        let (is_on_its_own, taken) =
            take_along(INCIDENTS, async { keep_incident(incident()).is_some() }).await;
        assert!(!is_on_its_own);
        assert_eq!(taken.incidents.len(), 1);
        assert!(keep_incident(incident()).is_some());
        let (is_on_its_own, _) =
            take_along(ALERTS, async { keep_incident(incident()).is_some() }).await;
        assert!(is_on_its_own);
    }
}
