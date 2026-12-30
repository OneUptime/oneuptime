import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import StateLabelsUtil, { RecordLabels } from "Common/Utils/StateLabels";
import { EventStateTimelineDate } from "../../Utils/EventDuration";
import { EventStateLike, getStateId } from "./EventStateMoves";
import type { EventStateItem } from "./EventStatusPanel";

/*
 * THE STATES AN EVENT'S HEADER DRAWS, in the project's order.
 *
 * The ones the record is offered: not the archived ones
 * (Common/Utils/ArchivableValues), and not those that are only for other
 * labels (Common/Utils/StateLabels, #13775). And every state the record is
 * or has been in, whatever became of it since: the header says when it came
 * into each of its states, and one that was archived last week was still
 * where somebody took it on. Those are no states to move to.
 */

interface EventHeaderState extends EventStateLike {
  color?: Color | undefined;
}

export function getEventHeaderStates<T extends EventHeaderState>(data: {
  // The project's states, in its order.
  states: Array<T>;
  // The record's labels: null for a kind whose states are for every record.
  labels: RecordLabels;
  currentStateId: string | undefined;
  // The record's state timeline.
  timeline: Array<EventStateTimelineDate>;
}): Array<EventStateItem> {
  const beenInStateIds: Set<string | undefined> = new Set<string | undefined>([
    data.currentStateId,
    ...data.timeline.map(
      (entry: EventStateTimelineDate): string | undefined => {
        return entry.stateId;
      },
    ),
  ]);

  return data.states
    .map((state: T): EventStateItem => {
      return {
        id: getStateId(state),
        name: state.name || "",
        color: state.color || Black,
        order: state.order ?? undefined,
        isOffered:
          !state.isArchived &&
          StateLabelsUtil.isOfferedOn({ state: state, labels: data.labels }),
      };
    })
    .filter((state: EventStateItem): boolean => {
      return Boolean(state.isOffered) || beenInStateIds.has(state.id);
    });
}
