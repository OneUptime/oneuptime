import IconProp from "Common/Types/Icon/IconProp";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import { recordNameInSentence } from "Common/Utils/DefaultRecordNames";
import { RecordLabels } from "Common/Utils/StateLabels";
import {
  EVENT_STATE_KINDS,
  EventStateKind,
  EventStateKindDefinition,
  EventStateQuickMove,
  MARK_AS_STATE,
  QUICK_MOVE_ICONS,
} from "./EventStateKinds";
import {
  EventStateButton,
  EventStateLike,
  getStateButtons,
  getStateId,
} from "./EventStateMoves";
import type { EventStateAction } from "./EventStatusPanel";
import {
  EVENT_TRIAGE_KEYS,
  EventTriageKeyAction,
  EventTriageShortcut,
} from "./useEventTriageShortcuts";

/*
 * THE STATE BUTTONS OF AN EVENT'S HEADER, IN WORDS.
 *
 * Which states get a button is one rule for every kind of record
 * (EventStateMoves.getStateButtons); this gives each its words, its icon,
 * its id and its key, as EventStatusPanel draws them. The five headers
 * (Incident, Alert, IncidentEpisode, AlertEpisode and ScheduledMaintenance's
 * ChangeState) each kept a copy of both before.
 */

// How each header's button ids start: "incident-acknowledge-btn".
const BUTTON_ID_PREFIXES: Record<EventStateKind, string> = {
  [EventStateKind.Incident]: "incident",
  [EventStateKind.Alert]: "alert",
  [EventStateKind.IncidentEpisode]: "episode",
  [EventStateKind.AlertEpisode]: "episode",
  [EventStateKind.ScheduledMaintenance]: "sm",
};

interface StateButtonLook {
  id: string;
  icon: IconProp;
  /*
   * Its own word. Left out, the button names the state it moves into: "Mark
   * as Stable".
   */
  label?: string | undefined;
  // The key that presses it, on a page that listens for one.
  key?: EventTriageShortcut | undefined;
}

// A state of the project's own: the next one in its order.
const NEXT_STATE_LOOK: StateButtonLook = {
  id: "next-state-btn",
  icon: IconProp.ArrowCircleRight,
  key: EventTriageKeyAction.NextState,
};

const MOVE_LOOKS: Record<EventStateQuickMove, StateButtonLook> = {
  [EventStateQuickMove.Acknowledge]: {
    id: "acknowledge-btn",
    icon: QUICK_MOVE_ICONS[EventStateQuickMove.Acknowledge],
    label: translationKey("Acknowledge"),
    key: EventTriageKeyAction.Acknowledge,
  },
  [EventStateQuickMove.Resolve]: {
    id: "resolve-btn",
    icon: QUICK_MOVE_ICONS[EventStateQuickMove.Resolve],
    label: translationKey("Resolve"),
    key: EventTriageKeyAction.Resolve,
  },
  [EventStateQuickMove.Start]: {
    id: "mark-ongoing-btn",
    icon: QUICK_MOVE_ICONS[EventStateQuickMove.Start],
  },
  [EventStateQuickMove.End]: {
    id: "mark-complete-btn",
    icon: QUICK_MOVE_ICONS[EventStateQuickMove.End],
  },
};

export function getEventHeaderStateActions<T extends EventStateLike>(data: {
  kind: EventStateKind;
  // The project's states, in its order.
  states: Array<T>;
  currentStateId: string | null | undefined;
  // The record's labels: a state only for others is none of its buttons.
  labels: RecordLabels;
  translator: Translator;
}): Array<EventStateAction> {
  const definition: EventStateKindDefinition = EVENT_STATE_KINDS[data.kind];

  return getStateButtons<T>({
    definition: definition,
    states: data.states,
    currentStateId: data.currentStateId,
    labels: data.labels,
  }).map((button: EventStateButton<T>): EventStateAction => {
    const look: StateButtonLook = button.move
      ? MOVE_LOOKS[button.move]
      : NEXT_STATE_LOOK;
    // A maintenance event's page listens for no triage key.
    const key: EventTriageShortcut | undefined =
      data.kind === EventStateKind.ScheduledMaintenance ? undefined : look.key;

    return {
      stateId: getStateId(button.state),
      label:
        look.label ||
        data.translator.translateTemplate(MARK_AS_STATE, {
          state: recordNameInSentence(definition.stateList, button.state.name),
        }),
      icon: look.icon,
      buttonStyle: button.isPrimary
        ? ButtonStyleType.PRIMARY
        : ButtonStyleType.OUTLINE,
      id: `${BUTTON_ID_PREFIXES[data.kind]}-${look.id}`,
      shortcutKey: key && EVENT_TRIAGE_KEYS[key],
    };
  });
}
