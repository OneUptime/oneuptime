import { describe, expect, test } from "@jest/globals";
import { getEventHeaderStateActions } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderStateActions";
import { EventStateKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateKinds";
import { EventStateLike } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateMoves";
import type { EventStateAction } from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import IconProp from "../../../Types/Icon/IconProp";
import { createTranslator, Translator } from "../../../Types/Translator";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * The state buttons in the header of an incident, an alert, an episode or a
 * scheduled maintenance event, as they are drawn: their words, their look,
 * their ids and their keys (#16340). Which states get one is
 * EventStateMoves.getStateButtons, held in App's EventStateMoves test.
 */

type StateFlag =
  | "isCreatedState"
  | "isAcknowledgedState"
  | "isResolvedState"
  | "isScheduledState"
  | "isOngoingState"
  | "isEndedState";

const state: (
  id: string,
  name: string,
  order: number,
  flag?: StateFlag,
) => EventStateLike = (
  id: string,
  name: string,
  order: number,
  flag?: StateFlag,
): EventStateLike => {
  return { _id: id, name, order, ...(flag ? { [flag]: true } : {}) };
};

const RESPONSE_STATES: Array<EventStateLike> = [
  state("created", "Identified", 1, "isCreatedState"),
  state("acknowledged", "Acknowledged", 2, "isAcknowledgedState"),
  state("stable", "Stable", 3),
  state("resolved", "Resolved", 4, "isResolvedState"),
  state("closed", "Closed", 5),
];

const MAINTENANCE_STATES: Array<EventStateLike> = [
  state("scheduled", "Scheduled", 1, "isScheduledState"),
  state("ongoing", "Ongoing", 2, "isOngoingState"),
  state("verifying", "Verifying", 3),
  state("ended", "Ended", 4, "isEndedState"),
  state("completed", "Completed", 5, "isResolvedState"),
];

const ENGLISH: Translator = createTranslator(undefined, "en");

function translatorFor(language: string): Translator {
  const words: Record<string, string> = readDashboardLocale(language);

  return createTranslator((text: string): string | undefined => {
    return words[text];
  }, language);
}

const RESPONSE_KINDS: Array<[EventStateKind, string]> = [
  [EventStateKind.Incident, "incident"],
  [EventStateKind.Alert, "alert"],
  [EventStateKind.IncidentEpisode, "episode"],
  [EventStateKind.AlertEpisode, "episode"],
];

describe.each(RESPONSE_KINDS)(
  "the state buttons of %s",
  (kind: EventStateKind, idPrefix: string) => {
    const buttonsFor: (currentStateId: string) => Array<EventStateAction> = (
      currentStateId: string,
    ): Array<EventStateAction> => {
      return getEventHeaderStateActions({
        kind: kind,
        states: RESPONSE_STATES,
        currentStateId: currentStateId,
        translator: ENGLISH,
        labels: null,
      });
    };

    test("not acknowledged yet: Acknowledge, with Resolve beside it", () => {
      expect(buttonsFor("created")).toEqual([
        {
          stateId: "acknowledged",
          label: "Acknowledge",
          icon: IconProp.Check,
          buttonStyle: ButtonStyleType.PRIMARY,
          id: `${idPrefix}-acknowledge-btn`,
          shortcutKey: "A",
        },
        {
          stateId: "resolved",
          label: "Resolve",
          icon: IconProp.CheckCircle,
          buttonStyle: ButtonStyleType.OUTLINE,
          id: `${idPrefix}-resolve-btn`,
          shortcutKey: "R",
        },
      ]);
    });

    test("acknowledged: into the project's next state, with Resolve still beside it", () => {
      expect(buttonsFor("acknowledged")).toEqual([
        {
          stateId: "stable",
          label: "Mark as Stable",
          icon: IconProp.ArrowCircleRight,
          buttonStyle: ButtonStyleType.PRIMARY,
          id: `${idPrefix}-next-state-btn`,
          shortcutKey: "N",
        },
        {
          stateId: "resolved",
          label: "Resolve",
          icon: IconProp.CheckCircle,
          buttonStyle: ButtonStyleType.OUTLINE,
          id: `${idPrefix}-resolve-btn`,
          shortcutKey: "R",
        },
      ]);
    });

    test("Resolved comes next: Resolve is the main button, on its own", () => {
      expect(buttonsFor("stable")).toEqual([
        {
          stateId: "resolved",
          label: "Resolve",
          icon: IconProp.CheckCircle,
          buttonStyle: ButtonStyleType.PRIMARY,
          id: `${idPrefix}-resolve-btn`,
          shortcutKey: "R",
        },
      ]);
    });

    test("resolved, with a state after it: a quiet button that names it", () => {
      expect(buttonsFor("resolved")).toEqual([
        {
          stateId: "closed",
          label: "Mark as Closed",
          icon: IconProp.ArrowCircleRight,
          buttonStyle: ButtonStyleType.OUTLINE,
          id: `${idPrefix}-next-state-btn`,
          shortcutKey: "N",
        },
      ]);
      expect(buttonsFor("closed")).toEqual([]);
    });

    test("no two buttons share an id or a key", () => {
      for (const current of RESPONSE_STATES) {
        const buttons: Array<EventStateAction> = buttonsFor(
          current._id as string,
        );

        for (const read of [
          (button: EventStateAction): string | undefined => {
            return button.id;
          },
          (button: EventStateAction): string | undefined => {
            return button.shortcutKey;
          },
        ]) {
          expect(new Set(buttons.map(read)).size).toBe(buttons.length);
        }
      }
    });
  },
);

describe("the state buttons of a scheduled maintenance event", () => {
  const buttonsFor: (
    currentStateId: string,
  ) => Array<Partial<EventStateAction>> = (
    currentStateId: string,
  ): Array<Partial<EventStateAction>> => {
    return getEventHeaderStateActions({
      kind: EventStateKind.ScheduledMaintenance,
      states: MAINTENANCE_STATES,
      currentStateId: currentStateId,
      translator: ENGLISH,
      labels: null,
    }).map((button: EventStateAction): Partial<EventStateAction> => {
      // Its page listens for no triage key, so no button shows one.
      expect(button.shortcutKey).toBeUndefined();

      return { id: button.id, label: button.label, icon: button.icon };
    });
  };

  test("name the state each moves it into, by the ids they always had", () => {
    expect(buttonsFor("scheduled")).toEqual([
      {
        id: "sm-mark-ongoing-btn",
        label: "Mark as Ongoing",
        icon: IconProp.Clock,
      },
      {
        id: "sm-mark-complete-btn",
        label: "Mark as Ended",
        icon: IconProp.CheckCircle,
      },
    ]);
    expect(buttonsFor("ongoing")).toEqual([
      {
        id: "sm-next-state-btn",
        label: "Mark as Verifying",
        icon: IconProp.ArrowCircleRight,
      },
      {
        id: "sm-mark-complete-btn",
        label: "Mark as Ended",
        icon: IconProp.CheckCircle,
      },
    ]);
    expect(buttonsFor("ended")).toEqual([
      {
        id: "sm-next-state-btn",
        label: "Mark as Completed",
        icon: IconProp.ArrowCircleRight,
      },
    ]);
  });
});

/*
 * A project names its states what it likes. The button is one sentence in
 * every language with the name set in it as written, so any name reads well:
 * a word the Dashboard has a translation for ("Open" is the verb "Abrir" in
 * Spanish), several words, another alphabet, or punctuation.
 */
describe("a state's name on its button, in every Dashboard language", () => {
  const NAMES: Array<string> = [
    "Stable",
    "Open",
    "Waiting for customer confirmation",
    "Überwachung läuft",
    "En observación",
    "مستقر",
    "監視中",
    "Rolled back (v2.1) & verified",
    "{{state}}",
  ];

  test.each([...DASHBOARD_LANGUAGES])(
    "%s sets the project's own names in its own sentence",
    (language: string) => {
      const translator: Translator = translatorFor(language);
      const sentence: string =
        readDashboardLocale(language)["Mark as {{state}}"] || "";

      expect(sentence.split("{{state}}")).toHaveLength(2);

      for (const name of NAMES) {
        const [button] = getEventHeaderStateActions({
          kind: EventStateKind.Incident,
          states: [
            state("acknowledged", "Acknowledged", 1, "isAcknowledgedState"),
            state("own", name, 2),
            state("resolved", "Resolved", 3, "isResolvedState"),
          ],
          currentStateId: "acknowledged",
          translator: translator,
          labels: null,
        }) as [EventStateAction];

        // As it is written, once.
        expect(button.label.split(name)).toHaveLength(2);
        expect(button.label.length).toBeGreaterThan(name.length);
      }
    },
  );

  test("a state OneUptime named reads in the reader's language", () => {
    const [button] = getEventHeaderStateActions({
      kind: EventStateKind.ScheduledMaintenance,
      states: MAINTENANCE_STATES,
      currentStateId: "scheduled",
      translator: translatorFor("de"),
      labels: null,
    }) as [EventStateAction];
    const german: Record<string, string> = readDashboardLocale("de");

    expect(german["Ongoing"]).not.toBe("Ongoing");
    expect(button.label).toBe(
      german["Mark as {{state}}"]!.replace("{{state}}", german["Ongoing"]!),
    );
  });
});
