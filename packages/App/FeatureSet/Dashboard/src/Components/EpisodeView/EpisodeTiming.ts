import {
  EventStanding,
  EventStateTimelineDate,
  getEventEndDateForCurrentState,
  getEventStanding,
} from "../../Utils/EventDuration";
import ResolvedStateUtil, {
  ResolvedStateList,
} from "Common/Utils/ResolvedState";
import AcknowledgedStateUtil from "Common/Utils/AcknowledgedState";

export interface EpisodeTimingState {
  id: string;
  name?: string | undefined;
  // Where it sits in the project's list: 1 is the top.
  order?: number | undefined;
  isAcknowledgedState?: boolean | undefined;
  isResolvedState?: boolean | undefined;
}

export interface EpisodeTimingInput {
  /*
   * When the episode started: declaredAt for an incident episode (falling
   * back to createdAt), createdAt for an alert episode. Never the first
   * state timeline entry, which can be written well after the episode opened.
   */
  startedAt?: Date | undefined;
  // The episode's own resolvedAt, used only when no timeline was loaded.
  resolvedAt?: Date | undefined;
  // The project's incident states, or its alert states.
  list: ResolvedStateList;
  // The project's states, in state order.
  states: Array<EpisodeTimingState>;
  // The episode's state timeline, in any order.
  timelines: Array<EventStateTimelineDate>;
}

export interface EpisodeTiming {
  durationStartsAt?: Date | undefined;
  // Set only while the episode's current state counts as resolved.
  durationEndsAt?: Date | undefined;
  isResolved: boolean;
  /*
   * Where the episode stands now - open, acknowledged or resolved - by its
   * latest dated state (getEventStanding), as an incident's and an alert's
   * pages read theirs: what the page offers follows it (the feed's Execute
   * On-Call Policy). Undefined while no state is dated.
   */
  standing: EventStanding | undefined;
}

/**
 * The state the episode is in right now according to its timeline: the state
 * of the latest dated entry (a later entry in the list wins a tie, matching
 * getEventEndDateForCurrentState). Undefined when nothing is dated.
 */
export function getLatestTimelineStateId(
  timelines: Array<EventStateTimelineDate>,
): string | undefined {
  let latestTimeline: EventStateTimelineDate | undefined = undefined;

  for (const timeline of timelines) {
    if (!timeline.startsAt) {
      continue;
    }

    if (
      !latestTimeline?.startsAt ||
      timeline.startsAt.getTime() >= latestTimeline.startsAt.getTime()
    ) {
      latestTimeline = timeline;
    }
  }

  return latestTimeline?.stateId || undefined;
}

/**
 * How long an episode has been going on and where it stands, for both episode
 * overview pages and their header, computed in one place so they never
 * disagree. It ends when the episode was last resolved, only while it still
 * is - moving on from one resolved state to another does not move it.
 */
export function getEpisodeTiming(input: EpisodeTimingInput): EpisodeTiming {
  /*
   * Every state that counts as resolved: the project's resolved state and any
   * state placed after it (Common/Utils/ResolvedState).
   */
  const resolvedStateIds: Array<string> = ResolvedStateUtil.getResolvedStates({
    list: input.list,
    states: input.states,
  })
    .map((state: EpisodeTimingState) => {
      return state.id;
    })
    .filter((id: string) => {
      return Boolean(id);
    });

  // Sort a copy by start time; entries without a date cannot be placed.
  const sortedTimelines: Array<EventStateTimelineDate> = input.timelines
    .filter((timeline: EventStateTimelineDate) => {
      return Boolean(timeline.startsAt);
    })
    .sort((a: EventStateTimelineDate, b: EventStateTimelineDate) => {
      return a.startsAt!.getTime() - b.startsAt!.getTime();
    });

  const durationEndsAt: Date | undefined =
    sortedTimelines.length > 0
      ? getEventEndDateForCurrentState(sortedTimelines, resolvedStateIds)
      : input.resolvedAt || undefined;

  /*
   * The states the episode is acknowledged but not resolved in: the
   * acknowledged state and every state after it, up to the resolved one
   * (Common/Utils/AcknowledgedState).
   */
  const acknowledgedStateIds: Array<string> =
    AcknowledgedStateUtil.getAcknowledgedUnresolvedStates({
      list: input.list,
      states: input.states,
    })
      .map((state: EpisodeTimingState) => {
        return state.id;
      })
      .filter((id: string) => {
        return Boolean(id);
      });

  return {
    durationStartsAt: input.startedAt,
    durationEndsAt,
    isResolved: Boolean(durationEndsAt),
    standing: getEventStanding({
      timelines: input.timelines,
      acknowledgedStateIds: acknowledgedStateIds,
      resolvedStateIds: resolvedStateIds,
    }),
  };
}
