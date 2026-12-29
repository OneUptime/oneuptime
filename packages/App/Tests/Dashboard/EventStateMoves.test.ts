import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { TableColumnMetadata } from "Common/Types/Database/TableColumn";
import TableColumnType from "Common/Types/Database/TableColumnType";
import {
  ALREADY_ACKNOWLEDGED,
  ALREADY_AT_OR_PAST_STATE,
  ALREADY_RESOLVED,
  BULK_QUICK_MOVE_DESCRIPTIONS,
  BULK_QUICK_MOVE_TITLES,
  EVENT_STATE_KINDS,
  EventStateKind,
  EventStateKindDefinition,
  EventStateQuickMove,
  MARK_AS_STATE,
  QUICK_MOVE_RESULT_LABELS,
  ROW_CHANGE_STATE_DESCRIPTION,
  STATE_IS_FOR_OTHER_LABELS,
} from "../../FeatureSet/Dashboard/src/Components/EventView/EventStateKinds";
import {
  EventStateButton,
  EventStateLike,
  getMoveRefusal,
  getQuickMoveTarget,
  getRowLabels,
  getRowStateId,
  getStateButtons,
  getStateId,
  getStatesToOffer,
  getStatesToOfferSelection,
  isQuickMoveOffered,
} from "../../FeatureSet/Dashboard/src/Components/EventView/EventStateMoves";
import { getEventStateMenuStates } from "../../FeatureSet/Dashboard/src/Components/EventView/EventStateMenu";
import { BulkStateChangeNoteType } from "../../FeatureSet/Dashboard/src/Utils/BulkStateChange";
import StateLabelsUtil, { RecordLabels } from "Common/Utils/StateLabels";
import { DASHBOARD_LANGUAGES } from "Common/Tests/Helpers/TranslatedLanguages";

/*
 * "I dont see the button to assign to me, change priority, change status
 * here ... Please also check the entire product for missing things in more
 * menu just like this and build those as well." - the maintainer.
 *
 * Incidents, alerts, episodes and scheduled maintenance events are moved from
 * their lists - Acknowledge, Resolve, Mark as Ongoing / Ended, Change State,
 * in each row's ⋯ menu and in Bulk Actions - by one engine
 * (useEventStateActions). These hold its rules: which move a row is offered
 * (EventStateMoves), what the server is asked to leave alone and why, and
 * the catalogue of the five kinds (EventStateKinds) that says what differs
 * between them.
 */

const DASHBOARD_LOCALES: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Locales",
);

const LANGUAGES: Array<string> = [...DASHBOARD_LANGUAGES];

// A project's incident states, as the incidents list reads them.
const INCIDENT_STATES: Array<
  EventStateLike & {
    isCreatedState?: boolean;
    isAcknowledgedState?: boolean;
    isResolvedState?: boolean;
  }
> = [
  {
    _id: "a0000000-0000-4000-8000-000000000001",
    name: "Identified",
    order: 1,
    isCreatedState: true,
  },
  {
    _id: "a0000000-0000-4000-8000-000000000002",
    name: "Acknowledged",
    order: 2,
    isAcknowledgedState: true,
  },
  {
    _id: "a0000000-0000-4000-8000-000000000003",
    name: "Investigating",
    order: 3,
  },
  {
    _id: "a0000000-0000-4000-8000-000000000004",
    name: "Resolved",
    order: 4,
    isResolvedState: true,
  },
  {
    _id: "a0000000-0000-4000-8000-000000000005",
    name: "Postmortem",
    order: 5,
  },
  {
    _id: "a0000000-0000-4000-8000-000000000006",
    name: "Retired",
    order: 6,
    isArchived: true,
  },
];

const [IDENTIFIED, ACKNOWLEDGED, INVESTIGATING, RESOLVED, POSTMORTEM, RETIRED] =
  INCIDENT_STATES.map((state: EventStateLike): string => {
    return getStateId(state);
  }) as [string, string, string, string, string, string];

// A project's scheduled maintenance states.
const MAINTENANCE_STATES: Array<
  EventStateLike & {
    isScheduledState?: boolean;
    isOngoingState?: boolean;
    isEndedState?: boolean;
    isResolvedState?: boolean;
  }
> = [
  {
    _id: "b0000000-0000-4000-8000-000000000001",
    name: "Scheduled",
    order: 1,
    isScheduledState: true,
  },
  {
    _id: "b0000000-0000-4000-8000-000000000002",
    name: "Ongoing",
    order: 2,
    isOngoingState: true,
  },
  {
    _id: "b0000000-0000-4000-8000-000000000003",
    name: "Ended",
    order: 3,
    isEndedState: true,
  },
  {
    _id: "b0000000-0000-4000-8000-000000000004",
    name: "Completed",
    order: 4,
    isResolvedState: true,
  },
];

const [SCHEDULED, ONGOING, ENDED, COMPLETED] = MAINTENANCE_STATES.map(
  (state: EventStateLike): string => {
    return getStateId(state);
  },
) as [string, string, string, string];

const INCIDENT: EventStateKindDefinition =
  EVENT_STATE_KINDS[EventStateKind.Incident];
const ALERT: EventStateKindDefinition = EVENT_STATE_KINDS[EventStateKind.Alert];
const MAINTENANCE: EventStateKindDefinition =
  EVENT_STATE_KINDS[EventStateKind.ScheduledMaintenance];

type OfferedFunction = (data: {
  definition: EventStateKindDefinition;
  states: Array<EventStateLike>;
  currentStateId: string | null | undefined;
}) => Array<EventStateQuickMove>;

// The named moves a row in that state is offered, in the kind's order.
const offered: OfferedFunction = (data: {
  definition: EventStateKindDefinition;
  states: Array<EventStateLike>;
  currentStateId: string | null | undefined;
}): Array<EventStateQuickMove> => {
  return data.definition.quickMoves.filter(
    (move: EventStateQuickMove): boolean => {
      return isQuickMoveOffered({
        definition: data.definition,
        states: data.states,
        move: move,
        currentStateId: data.currentStateId,
      });
    },
  );
};

describe("where a named move goes", () => {
  test("Acknowledge and Resolve go to the project's acknowledged and resolved states", () => {
    expect(
      getStateId(
        getQuickMoveTarget({
          definition: INCIDENT,
          states: INCIDENT_STATES,
          move: EventStateQuickMove.Acknowledge,
        }),
      ),
    ).toBe(ACKNOWLEDGED);
    expect(
      getStateId(
        getQuickMoveTarget({
          definition: INCIDENT,
          states: INCIDENT_STATES,
          move: EventStateQuickMove.Resolve,
        }),
      ),
    ).toBe(RESOLVED);
  });

  test("Mark as Ongoing and Mark as Ended go to the ongoing and ended states, a project without an ended state to its completed one", () => {
    expect(
      getStateId(
        getQuickMoveTarget({
          definition: MAINTENANCE,
          states: MAINTENANCE_STATES,
          move: EventStateQuickMove.Start,
        }),
      ),
    ).toBe(ONGOING);
    expect(
      getStateId(
        getQuickMoveTarget({
          definition: MAINTENANCE,
          states: MAINTENANCE_STATES,
          move: EventStateQuickMove.End,
        }),
      ),
    ).toBe(ENDED);

    const withoutEnded: Array<EventStateLike> = MAINTENANCE_STATES.filter(
      (state: EventStateLike): boolean => {
        return getStateId(state) !== ENDED;
      },
    );

    expect(
      getStateId(
        getQuickMoveTarget({
          definition: MAINTENANCE,
          states: withoutEnded,
          move: EventStateQuickMove.End,
        }),
      ),
    ).toBe(COMPLETED);
  });

  test("a maintenance event has no Acknowledge or Resolve, and a project without the state offers no such move", () => {
    expect(
      getQuickMoveTarget({
        definition: MAINTENANCE,
        states: MAINTENANCE_STATES,
        move: EventStateQuickMove.Acknowledge,
      }),
    ).toBeNull();
    expect(
      getQuickMoveTarget({
        definition: MAINTENANCE,
        states: MAINTENANCE_STATES,
        move: EventStateQuickMove.Resolve,
      }),
    ).toBeNull();
    expect(
      getQuickMoveTarget({
        definition: INCIDENT,
        states: [],
        move: EventStateQuickMove.Acknowledge,
      }),
    ).toBeNull();
    expect(
      isQuickMoveOffered({
        definition: INCIDENT,
        states: [],
        move: EventStateQuickMove.Acknowledge,
        currentStateId: undefined,
      }),
    ).toBe(false);
  });
});

describe("which named moves a row is offered", () => {
  test.each([
    ["Identified", IDENTIFIED, ["Acknowledge", "Resolve"]],
    ["Acknowledged", ACKNOWLEDGED, ["Resolve"]],
    // Placed after Acknowledged: acknowledged already.
    ["Investigating", INVESTIGATING, ["Resolve"]],
    ["Resolved", RESOLVED, []],
    // Placed after Resolved: resolved already.
    ["Postmortem", POSTMORTEM, []],
  ] as Array<[string, string, Array<string>]>)(
    "an incident in %s is offered %j",
    (_name: string, current: string, expected: Array<string>) => {
      expect(
        offered({
          definition: INCIDENT,
          states: INCIDENT_STATES,
          currentStateId: current,
        }),
      ).toEqual(expected);
    },
  );

  test("a row whose state the list did not read is offered both, and the move asks the server", () => {
    expect(
      offered({
        definition: INCIDENT,
        states: INCIDENT_STATES,
        currentStateId: "",
      }),
    ).toEqual(["Acknowledge", "Resolve"]);
  });

  test("an alert's list reads its own states the same way", () => {
    expect(
      offered({
        definition: ALERT,
        states: INCIDENT_STATES,
        currentStateId: ACKNOWLEDGED,
      }),
    ).toEqual(["Resolve"]);
  });

  test.each([
    ["Scheduled", SCHEDULED, ["Start", "End"]],
    ["Ongoing", ONGOING, ["End"]],
    ["Ended", ENDED, []],
    ["Completed", COMPLETED, []],
  ] as Array<[string, string, Array<string>]>)(
    "a maintenance event in %s is offered %j",
    (_name: string, current: string, expected: Array<string>) => {
      expect(
        offered({
          definition: MAINTENANCE,
          states: MAINTENANCE_STATES,
          currentStateId: current,
        }),
      ).toEqual(expected);
    },
  );
});

describe("what a move leaves alone, and why", () => {
  test("Acknowledge leaves an acknowledged record alone - or one further along", () => {
    for (const current of [ACKNOWLEDGED, INVESTIGATING, RESOLVED]) {
      expect(
        getMoveRefusal({
          definition: INCIDENT,
          states: INCIDENT_STATES,
          move: EventStateQuickMove.Acknowledge,
          currentStateId: current,
          targetStateId: ACKNOWLEDGED,
          labels: null,
        }),
      ).toBe(ALREADY_ACKNOWLEDGED);
    }
  });

  test("Resolve leaves a resolved record alone - or one further along", () => {
    for (const current of [RESOLVED, POSTMORTEM]) {
      expect(
        getMoveRefusal({
          definition: INCIDENT,
          states: INCIDENT_STATES,
          move: EventStateQuickMove.Resolve,
          currentStateId: current,
          targetStateId: RESOLVED,
          labels: null,
        }),
      ).toBe(ALREADY_RESOLVED);
    }
  });

  test("Change State never moves a record into the state it is in, or back up the list", () => {
    expect(
      getMoveRefusal({
        definition: INCIDENT,
        states: INCIDENT_STATES,
        move: null,
        currentStateId: INVESTIGATING,
        targetStateId: INVESTIGATING,
        labels: null,
      }),
    ).toBe(ALREADY_AT_OR_PAST_STATE);
    expect(
      getMoveRefusal({
        definition: INCIDENT,
        states: INCIDENT_STATES,
        move: null,
        currentStateId: RESOLVED,
        targetStateId: INVESTIGATING,
        labels: null,
      }),
    ).toBe(ALREADY_AT_OR_PAST_STATE);
  });

  test("a move forward is made", () => {
    expect(
      getMoveRefusal({
        definition: INCIDENT,
        states: INCIDENT_STATES,
        move: null,
        currentStateId: IDENTIFIED,
        targetStateId: INVESTIGATING,
        labels: null,
      }),
    ).toBeNull();
    expect(
      getMoveRefusal({
        definition: INCIDENT,
        states: INCIDENT_STATES,
        move: EventStateQuickMove.Acknowledge,
        currentStateId: IDENTIFIED,
        targetStateId: ACKNOWLEDGED,
        labels: null,
      }),
    ).toBeNull();
    expect(
      getMoveRefusal({
        definition: MAINTENANCE,
        states: MAINTENANCE_STATES,
        move: EventStateQuickMove.End,
        currentStateId: SCHEDULED,
        targetStateId: ENDED,
        labels: null,
      }),
    ).toBeNull();
  });

  test("a maintenance event already ended is not ended again", () => {
    expect(
      getMoveRefusal({
        definition: MAINTENANCE,
        states: MAINTENANCE_STATES,
        move: EventStateQuickMove.End,
        currentStateId: ENDED,
        targetStateId: ENDED,
        labels: null,
      }),
    ).toBe(ALREADY_AT_OR_PAST_STATE);
  });
});

describe("the states a row's Change State offers", () => {
  test("the ones after the row's, archived ones left out", () => {
    expect(
      getStatesToOffer({
        definition: INCIDENT,
        states: INCIDENT_STATES,
        currentStateId: ACKNOWLEDGED,
        labels: null,
      }).map(getStateId),
    ).toEqual([INVESTIGATING, RESOLVED, POSTMORTEM]);
  });

  test("none after the last live one: the row's Change State is not offered", () => {
    expect(
      getStatesToOffer({
        definition: INCIDENT,
        states: INCIDENT_STATES,
        currentStateId: POSTMORTEM,
        labels: null,
      }),
    ).toEqual([]);
  });

  test("every live state for a row whose state the list did not read", () => {
    expect(
      getStatesToOffer({
        definition: INCIDENT,
        states: INCIDENT_STATES,
        currentStateId: undefined,
        labels: null,
      }).map(getStateId),
    ).not.toContain(RETIRED);
  });
});

/*
 * The header of a record's own page (#16340): the main button is the next
 * state in the project's own order, what the track under it shows as next;
 * Resolve, or the next named move, keeps a button beside it; every other
 * state is in the main button's menu.
 */
describe("the state buttons of a record's own header", () => {
  type BuiltInFlag =
    | "isCreatedState"
    | "isAcknowledgedState"
    | "isResolvedState"
    | "isScheduledState"
    | "isOngoingState"
    | "isEndedState";

  // "*" marks the built-in states in a list written as people read it.
  const BUILT_IN: Record<string, BuiltInFlag> = {
    "*Created": "isCreatedState",
    "*Acknowledged": "isAcknowledgedState",
    "*Resolved": "isResolvedState",
    "*Scheduled": "isScheduledState",
    "*Ongoing": "isOngoingState",
    "*Ended": "isEndedState",
    "*Completed": "isResolvedState",
  };

  const listOf: (names: Array<string>) => Array<EventStateLike> = (
    names: Array<string>,
  ): Array<EventStateLike> => {
    return names.map((name: string, index: number): EventStateLike => {
      const flag: BuiltInFlag | undefined = BUILT_IN[name];

      return {
        _id: `c0000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
        name: flag ? name.slice(1) : name,
        order: index + 1,
        ...(flag ? { [flag]: true } : {}),
      };
    });
  };

  /*
   * What the header shows for a record in `current`: the main button in
   * [ ], or ( ) when it is a quiet one, the button beside it, and what the
   * main button's menu holds.
   */
  const headerOf: (data: {
    kind: EventStateKind;
    names: Array<string>;
    current: string | undefined;
  }) => string = (data: {
    kind: EventStateKind;
    names: Array<string>;
    current: string | undefined;
  }): string => {
    const definition: EventStateKindDefinition = EVENT_STATE_KINDS[data.kind];
    const states: Array<EventStateLike> = listOf(data.names);
    const currentStateId: string | undefined = data.current
      ? getStateId(
          states.find((state: EventStateLike): boolean => {
            return state.name === data.current;
          }) || { _id: "c0000000-9999-4999-8999-999999999999" },
        )
      : undefined;
    const buttons: Array<EventStateButton<EventStateLike>> = getStateButtons({
      definition: definition,
      states: states,
      currentStateId: currentStateId,
      labels: null,
    });
    const menu: Array<string> = getEventStateMenuStates({
      list: definition.stateList,
      states: states.map((state: EventStateLike) => {
        return {
          id: getStateId(state),
          name: state.name || "",
          order: state.order || undefined,
        };
      }),
      currentStateId: currentStateId,
      buttonStateIds: buttons.map(
        (button: EventStateButton<EventStateLike>): string => {
          return getStateId(button.state);
        },
      ),
    }).map((state: { name: string }): string => {
      return state.name;
    });

    return [
      ...buttons.map((button: EventStateButton<EventStateLike>): string => {
        const words: string =
          button.move === EventStateQuickMove.Acknowledge ||
          button.move === EventStateQuickMove.Resolve
            ? button.move
            : `Mark as ${button.state.name}`;

        return button.isPrimary ? `[${words}]` : `(${words})`;
      }),
      ...(menu.length > 0 ? [`v ${menu.join(", ")}`] : []),
    ].join(" ");
  };

  const DEFAULT_STATES: Array<string> = [
    "*Created",
    "*Acknowledged",
    "*Resolved",
  ];

  const RESPONSE_KINDS: Array<EventStateKind> = [
    EventStateKind.Incident,
    EventStateKind.Alert,
    EventStateKind.IncidentEpisode,
    EventStateKind.AlertEpisode,
  ];

  describe.each(RESPONSE_KINDS)("%s", (kind: EventStateKind) => {
    const header: (names: Array<string>, current: string) => string = (
      names: Array<string>,
      current: string,
    ): string => {
      return headerOf({ kind, names, current });
    };

    test("a project without states of its own sees the buttons it always saw", () => {
      expect(header(DEFAULT_STATES, "Created")).toBe("[Acknowledge] (Resolve)");
      expect(header(DEFAULT_STATES, "Acknowledged")).toBe("[Resolve]");
      expect(header(DEFAULT_STATES, "Resolved")).toBe("");
    });

    test("a state between Acknowledged and Resolved is the main button, with Resolve beside it", () => {
      // The reporter's own project (#16340).
      const names: Array<string> = [
        "*Created",
        "*Acknowledged",
        "Stable",
        "*Resolved",
      ];

      expect(header(names, "Created")).toBe("[Acknowledge] (Resolve) v Stable");
      expect(header(names, "Acknowledged")).toBe("[Mark as Stable] (Resolve)");
      expect(header(names, "Stable")).toBe("[Resolve]");
      expect(header(names, "Resolved")).toBe("");
    });

    test("each later state waits in the main button's menu, in the project's order", () => {
      const names: Array<string> = [
        "*Created",
        "*Acknowledged",
        "Identified",
        "Stable",
        "Monitoring",
        "*Resolved",
      ];

      expect(header(names, "Acknowledged")).toBe(
        "[Mark as Identified] (Resolve) v Stable, Monitoring",
      );
      expect(header(names, "Identified")).toBe(
        "[Mark as Stable] (Resolve) v Monitoring",
      );
      expect(header(names, "Stable")).toBe("[Mark as Monitoring] (Resolve)");
      expect(header(names, "Monitoring")).toBe("[Resolve]");
    });

    test("Acknowledge comes first until somebody has acknowledged, past a state before it", () => {
      const names: Array<string> = [
        "*Created",
        "Triaged",
        "*Acknowledged",
        "Stable",
        "*Resolved",
      ];

      expect(header(names, "Created")).toBe(
        "[Acknowledge] (Resolve) v Triaged, Stable",
      );
      expect(header(names, "Triaged")).toBe("[Acknowledge] (Resolve) v Stable");
      expect(header(names, "Acknowledged")).toBe("[Mark as Stable] (Resolve)");
    });

    test("a resolved record moves on to the states after Resolved with a quiet button", () => {
      const names: Array<string> = [...DEFAULT_STATES, "Reviewed", "Closed"];

      expect(header(names, "Acknowledged")).toBe(
        "[Resolve] v Reviewed, Closed",
      );
      expect(header(names, "Resolved")).toBe("(Mark as Reviewed) v Closed");
      expect(header(names, "Reviewed")).toBe("(Mark as Closed)");
      expect(header(names, "Closed")).toBe("");
    });

    test("a record in a state the project no longer has can still be moved on", () => {
      expect(header([...DEFAULT_STATES, "Closed"], "Deleted since")).toBe(
        "[Acknowledge] (Resolve) v Created, Closed",
      );
    });
  });

  describe("a scheduled maintenance event", () => {
    const header: (names: Array<string>, current: string) => string = (
      names: Array<string>,
      current: string,
    ): string => {
      return headerOf({
        kind: EventStateKind.ScheduledMaintenance,
        names,
        current,
      });
    };

    test("starts, ends, then completes", () => {
      const names: Array<string> = [
        "*Scheduled",
        "*Ongoing",
        "*Ended",
        "*Completed",
      ];

      expect(header(names, "Scheduled")).toBe(
        "[Mark as Ongoing] (Mark as Ended) v Completed",
      );
      expect(header(names, "Ongoing")).toBe("[Mark as Ended] v Completed");
      expect(header(names, "Ended")).toBe("(Mark as Completed)");
      expect(header(names, "Completed")).toBe("");
    });

    test("goes through the project's own states, the next named move beside each", () => {
      const names: Array<string> = [
        "*Scheduled",
        "Preparing",
        "*Ongoing",
        "Verifying",
        "*Ended",
        "*Completed",
      ];

      expect(header(names, "Scheduled")).toBe(
        "[Mark as Preparing] (Mark as Ongoing) v Verifying, Ended, Completed",
      );
      expect(header(names, "Preparing")).toBe(
        "[Mark as Ongoing] (Mark as Ended) v Verifying, Completed",
      );
      expect(header(names, "Ongoing")).toBe(
        "[Mark as Verifying] (Mark as Ended) v Completed",
      );
      expect(header(names, "Verifying")).toBe("[Mark as Ended] v Completed");
    });

    test("without an ended state, ends in the completed one", () => {
      const names: Array<string> = ["*Scheduled", "*Ongoing", "*Completed"];

      expect(header(names, "Scheduled")).toBe(
        "[Mark as Ongoing] (Mark as Completed)",
      );
      expect(header(names, "Ongoing")).toBe("[Mark as Completed]");
      expect(header(names, "Completed")).toBe("");
    });

    test("in a state the list does not hold, is not told to start or end: nobody knows whether it has", () => {
      const names: Array<string> = [
        "*Scheduled",
        "*Ongoing",
        "*Ended",
        "*Completed",
      ];

      expect(header(names, "Deleted since")).toBe(
        "(Mark as Scheduled) v Ongoing, Ended, Completed",
      );
    });
  });

  test("the states' places decide, not the order the list arrives in", () => {
    for (const kind of Object.values(EventStateKind)) {
      const states: Array<EventStateLike> = listOf(
        kind === EventStateKind.ScheduledMaintenance
          ? ["*Scheduled", "Preparing", "*Ongoing", "Verifying", "*Ended"]
          : ["*Created", "Triaged", "*Acknowledged", "Stable", "*Resolved"],
      );
      const buttonsOf: (
        arrived: Array<EventStateLike>,
        current: EventStateLike | null,
      ) => Array<string> = (
        arrived: Array<EventStateLike>,
        current: EventStateLike | null,
      ): Array<string> => {
        return getStateButtons({
          definition: EVENT_STATE_KINDS[kind],
          states: arrived,
          currentStateId: getStateId(current),
          labels: null,
        }).map((button: EventStateButton<EventStateLike>): string => {
          return `${button.state.name} ${button.isPrimary}`;
        });
      };

      for (const current of [null, ...states]) {
        const inOrder: Array<string> = buttonsOf(states, current);

        expect(buttonsOf([...states].reverse(), current)).toEqual(inOrder);
        expect(
          buttonsOf([...states.slice(3), ...states.slice(0, 3)], current),
        ).toEqual(inOrder);
      }
    }
  });

  test("an archived state is never a button, only a place in the order", () => {
    const states: Array<EventStateLike> = listOf([
      "*Created",
      "*Acknowledged",
      "Stable",
      "Monitoring",
      "*Resolved",
    ]).map((state: EventStateLike): EventStateLike => {
      return state.name === "Stable" ? { ...state, isArchived: true } : state;
    });
    const buttonNamesFrom: (index: number) => Array<string> = (
      index: number,
    ): Array<string> => {
      return getStateButtons({
        definition: INCIDENT,
        states: states,
        currentStateId: getStateId(states[index]),
        labels: null,
      }).map((button: EventStateButton<EventStateLike>): string => {
        return button.state.name || "";
      });
    };

    expect(buttonNamesFrom(1)).toEqual(["Monitoring", "Resolved"]);
    // A record still in the archived state goes on from its place.
    expect(buttonNamesFrom(2)).toEqual(["Monitoring", "Resolved"]);
  });

  test("a state without its place takes the place the list gives it", () => {
    const states: Array<EventStateLike> = listOf([
      "*Created",
      "*Acknowledged",
      "Stable",
      "*Resolved",
    ]).map((state: EventStateLike): EventStateLike => {
      return { ...state, order: undefined };
    });

    expect(
      states.map((current: EventStateLike): Array<string> => {
        return getStateButtons({
          definition: INCIDENT,
          states: states,
          currentStateId: getStateId(current),
          labels: null,
        }).map((button: EventStateButton<EventStateLike>): string => {
          return button.state.name || "";
        });
      }),
    ).toEqual([
      ["Acknowledged", "Resolved"],
      ["Stable", "Resolved"],
      // Never back to Acknowledged.
      ["Resolved"],
      [],
    ]);
  });

  test("a button or a menu entry never offers a move the server refuses, and none is left out", () => {
    for (const kind of Object.values(EventStateKind)) {
      const isMaintenance: boolean =
        kind === EventStateKind.ScheduledMaintenance;
      const names: Array<string> = isMaintenance
        ? [
            "Draft",
            "*Scheduled",
            "Preparing",
            "*Ongoing",
            "Verifying",
            "*Ended",
            "Reviewing",
            "*Completed",
            "Filed",
          ]
        : [
            "*Created",
            "Triaged",
            "*Acknowledged",
            "Identified",
            "Stable",
            "*Resolved",
            "Closed",
          ];
      const definition: EventStateKindDefinition = EVENT_STATE_KINDS[kind];
      const states: Array<EventStateLike> = listOf(names);

      states.forEach((current: EventStateLike, index: number): void => {
        const shown: string = headerOf({
          kind,
          names,
          current: current.name || "",
        });
        const later: Array<string> = states
          .slice(index + 1)
          .map((state: EventStateLike): string => {
            return state.name || "";
          });
        const buttons: Array<EventStateButton<EventStateLike>> =
          getStateButtons({
            definition: definition,
            states: states,
            currentStateId: getStateId(current),
            labels: null,
          });

        // Every later state is somewhere in the header, and nothing else is.
        for (const state of states) {
          const isNamed: boolean =
            shown.includes(state.name || "") ||
            buttons.some(
              (button: EventStateButton<EventStateLike>): boolean => {
                return button.state === state;
              },
            );

          expect({ kind, from: current.name, to: state.name, isNamed }).toEqual(
            {
              kind,
              from: current.name,
              to: state.name,
              isNamed: later.includes(state.name || ""),
            },
          );
        }

        // A main button wherever there is a state left, for the menu to open from.
        expect(buttons.length > 0).toBe(later.length > 0);
        // And never more than one in the primary colour, always the first.
        expect(
          buttons.slice(1).some((button: EventStateButton<EventStateLike>) => {
            return button.isPrimary;
          }),
        ).toBe(false);
      });
    }
  });
});

/*
 * The issue's own project (#13775): an alert is Created, then Acknowledged,
 * and a certificate's goes through three steps of its own before it is
 * Resolved. A full disk's never does.
 */
describe("states that are only for some labels", () => {
  const TLS: string = "d0000000-0000-4000-8000-000000000001";
  const DISK: string = "d0000000-0000-4000-8000-000000000002";
  const TEAM: string = "d0000000-0000-4000-8000-000000000003";

  const stateOf: (
    index: number,
    name: string,
    more?: Record<string, unknown>,
  ) => EventStateLike = (
    index: number,
    name: string,
    more: Record<string, unknown> = {},
  ): EventStateLike => {
    return {
      _id: `e0000000-0000-4000-8000-00000000000${index}`,
      name: name,
      order: index,
      onlyForLabels: [],
      ...more,
    };
  };

  const STATES: Array<EventStateLike> = [
    stateOf(1, "Created", { isCreatedState: true }),
    stateOf(2, "Acknowledged", { isAcknowledgedState: true }),
    stateOf(3, "CSR sent", { onlyForLabels: [{ _id: TLS }] }),
    stateOf(4, "Certificate received", { onlyForLabels: [{ _id: TLS }] }),
    stateOf(5, "Space freed", { onlyForLabels: [{ _id: DISK }] }),
    stateOf(6, "Certificate revoked", {
      onlyForLabels: [{ _id: TLS }],
      isArchived: true,
    }),
    stateOf(7, "Resolved", { isResolvedState: true }),
    stateOf(8, "Closed"),
  ];

  const idOf: (name: string) => string = (name: string): string => {
    return getStateId(
      STATES.find((state: EventStateLike): boolean => {
        return state.name === name;
      }),
    );
  };

  const namesOf: (states: Array<EventStateLike>) => Array<string> = (
    states: Array<EventStateLike>,
  ): Array<string> => {
    return states.map((state: EventStateLike): string => {
      return state.name || "";
    });
  };

  const KINDS: Array<EventStateKind> = [
    EventStateKind.Alert,
    EventStateKind.AlertEpisode,
    EventStateKind.Incident,
    EventStateKind.IncidentEpisode,
  ];

  test.each(KINDS)(
    "%s: Change State offers the ones for its labels",
    (kind: EventStateKind) => {
      const offeredTo: (labels: RecordLabels) => Array<string> = (
        labels: RecordLabels,
      ): Array<string> => {
        return namesOf(
          getStatesToOffer({
            definition: EVENT_STATE_KINDS[kind],
            states: STATES,
            currentStateId: idOf("Acknowledged"),
            labels: labels,
          }),
        );
      };

      expect(offeredTo([{ _id: TLS }])).toEqual([
        "CSR sent",
        "Certificate received",
        "Resolved",
        "Closed",
      ]);
      expect(offeredTo([{ _id: DISK }, { _id: TEAM }])).toEqual([
        "Space freed",
        "Resolved",
        "Closed",
      ]);
      expect(offeredTo([])).toEqual(["Resolved", "Closed"]);
      // Labels the list did not read rule out nothing.
      expect(offeredTo(undefined)).toEqual([
        "CSR sent",
        "Certificate received",
        "Space freed",
        "Resolved",
        "Closed",
      ]);
    },
  );

  /*
   * What the header of an alert's page shows in each of its states: the main
   * button, the one beside it, and what is left in the menu.
   */
  const headerIn: (
    current: string,
    labels: RecordLabels,
  ) => { buttons: Array<string>; menu: Array<string> } = (
    current: string,
    labels: RecordLabels,
  ): { buttons: Array<string>; menu: Array<string> } => {
    const buttons: Array<EventStateButton<EventStateLike>> = getStateButtons({
      definition: ALERT,
      states: STATES,
      currentStateId: idOf(current),
      labels: labels,
    });

    return {
      buttons: buttons.map(
        (button: EventStateButton<EventStateLike>): string => {
          return button.state.name || "";
        },
      ),
      // As the panel draws it: from the states it was handed, no archived one.
      menu: namesOf(
        StateLabelsUtil.getStatesOfferedOn<EventStateLike>({
          states: STATES,
          labels: labels,
          currentStateId: idOf(current),
        }).filter((state: EventStateLike): boolean => {
          return (
            !state.isArchived &&
            getEventStateMenuStates({
              list: ALERT.stateList,
              states: STATES.map((one: EventStateLike) => {
                return { id: getStateId(one), order: one.order || undefined };
              }),
              currentStateId: idOf(current),
              buttonStateIds: buttons.map(
                (button: EventStateButton<EventStateLike>): string => {
                  return getStateId(button.state);
                },
              ),
            }).some((offeredState: { id: string }): boolean => {
              return offeredState.id === getStateId(state);
            })
          );
        }),
      ),
    };
  };

  test("a certificate's alert walks down its own steps, the next one its main button", () => {
    const labels: RecordLabels = [{ _id: TLS }];

    expect(headerIn("Created", labels)).toEqual({
      buttons: ["Acknowledged", "Resolved"],
      menu: ["CSR sent", "Certificate received", "Closed"],
    });
    expect(headerIn("Acknowledged", labels)).toEqual({
      buttons: ["CSR sent", "Resolved"],
      menu: ["Certificate received", "Closed"],
    });
    expect(headerIn("CSR sent", labels)).toEqual({
      buttons: ["Certificate received", "Resolved"],
      menu: ["Closed"],
    });
    expect(headerIn("Certificate received", labels)).toEqual({
      buttons: ["Resolved"],
      menu: ["Closed"],
    });
  });

  test("a full disk's alert is never told the next step is a certificate's", () => {
    expect(headerIn("Acknowledged", [{ _id: DISK }])).toEqual({
      buttons: ["Space freed", "Resolved"],
      menu: ["Closed"],
    });
    expect(headerIn("Acknowledged", [])).toEqual({
      buttons: ["Resolved"],
      menu: ["Closed"],
    });
  });

  test("an alert in a state that is no longer for its labels moves on from there", () => {
    expect(headerIn("CSR sent", [])).toEqual({
      buttons: ["Resolved"],
      menu: ["Closed"],
    });
    expect(
      isQuickMoveOffered({
        definition: ALERT,
        states: STATES,
        move: EventStateQuickMove.Resolve,
        currentStateId: idOf("Certificate received"),
      }),
    ).toBe(true);
  });

  test("a record moved with others is left alone where the state is not for its labels", () => {
    const refusalFor: (data: {
      current: string;
      target: string;
      labels: RecordLabels;
    }) => string | null = (data: {
      current: string;
      target: string;
      labels: RecordLabels;
    }): string | null => {
      return getMoveRefusal({
        definition: ALERT,
        states: STATES,
        move: null,
        currentStateId: idOf(data.current),
        targetStateId: idOf(data.target),
        labels: data.labels,
      });
    };

    expect(
      refusalFor({ current: "Created", target: "CSR sent", labels: [] }),
    ).toBe(STATE_IS_FOR_OTHER_LABELS);
    expect(
      refusalFor({
        current: "Created",
        target: "CSR sent",
        labels: [{ _id: DISK }],
      }),
    ).toBe(STATE_IS_FOR_OTHER_LABELS);
    expect(
      refusalFor({
        current: "Created",
        target: "CSR sent",
        labels: [{ _id: DISK }, { _id: TLS }],
      }),
    ).toBeNull();
    // Where it stands comes first: labels would not help it back up the list.
    expect(
      refusalFor({ current: "Resolved", target: "CSR sent", labels: [] }),
    ).toBe(ALREADY_AT_OR_PAST_STATE);
    // The built-in states, and one that names no label, are for every alert.
    for (const target of ["Acknowledged", "Resolved", "Closed"]) {
      expect(
        refusalFor({ current: "Created", target: target, labels: [] }),
      ).toBeNull();
    }
  });

  test("the selected rows are offered every state that is for at least one of them", () => {
    const offeredToAll: (labels: Array<RecordLabels>) => Array<string> = (
      labels: Array<RecordLabels>,
    ): Array<string> => {
      return namesOf(
        getStatesToOfferSelection({ states: STATES, labels: labels }),
      );
    };

    expect(offeredToAll([[], [{ _id: TEAM }]])).toEqual([
      "Created",
      "Acknowledged",
      "Resolved",
      "Closed",
    ]);
    expect(offeredToAll([[], [{ _id: DISK }]])).toEqual([
      "Created",
      "Acknowledged",
      "Space freed",
      "Resolved",
      "Closed",
    ]);
    // Never an archived one, whoever's labels it names or nobody knows.
    expect(offeredToAll([[{ _id: TLS }], undefined])).toEqual([
      "Created",
      "Acknowledged",
      "CSR sent",
      "Certificate received",
      "Space freed",
      "Resolved",
      "Closed",
    ]);
  });

  test("a row's labels are known only where the list read them", () => {
    expect(getRowLabels({ _id: "1", labels: [{ _id: TLS }] })).toEqual([
      { _id: TLS },
    ]);
    expect(getRowLabels({ _id: "1", labels: [] })).toEqual([]);

    for (const item of [null, undefined, "1", {}, { labels: null }]) {
      expect(getRowLabels(item)).toBeUndefined();
    }
  });
});

describe("a row's state, as the list read it", () => {
  test("is the _id of the record's current state", () => {
    expect(
      getRowStateId({
        definition: INCIDENT,
        item: { currentIncidentState: { _id: RESOLVED, name: "Resolved" } },
      }),
    ).toBe(RESOLVED);
    expect(
      getRowStateId({
        definition: MAINTENANCE,
        item: { currentScheduledMaintenanceState: { _id: ONGOING } },
      }),
    ).toBe(ONGOING);
  });

  test("is empty when the list did not read it", () => {
    expect(getRowStateId({ definition: INCIDENT, item: {} })).toBe("");
    expect(getRowStateId({ definition: INCIDENT, item: null })).toBe("");
    expect(
      getRowStateId({
        definition: INCIDENT,
        item: { currentIncidentState: null },
      }),
    ).toBe("");
  });
});

describe("the five kinds", () => {
  const KINDS: Array<EventStateKindDefinition> = Object.values(
    EVENT_STATE_KINDS,
  ) as Array<EventStateKindDefinition>;

  test("are incidents, alerts, both episodes and scheduled maintenance", () => {
    expect(
      KINDS.map((kind: EventStateKindDefinition): string => {
        return kind.kind;
      }).sort(),
    ).toEqual(
      [
        "Alert",
        "AlertEpisode",
        "Incident",
        "IncidentEpisode",
        "ScheduledMaintenance",
      ].sort(),
    );
  });

  test.each(
    KINDS.map((kind: EventStateKindDefinition) => {
      return [kind.kind, kind];
    }),
  )(
    "%s: the timeline and the record have the columns the engine writes and reads",
    (_name: unknown, kind: unknown) => {
      const definition: EventStateKindDefinition =
        kind as EventStateKindDefinition;
      const timeline: BaseModel = new definition.timelineModelType();
      const event: BaseModel = new definition.eventModelType();

      expect(timeline.hasColumn(definition.eventIdField)).toBe(true);
      expect(timeline.hasColumn(definition.stateIdField)).toBe(true);
      expect(timeline.hasColumn("projectId")).toBe(true);
      expect(
        (
          event.getTableColumnMetadata(
            definition.currentStateColumn,
          ) as TableColumnMetadata
        ).type,
      ).toBe(TableColumnType.Entity);

      if (definition.notifiesSubscribers) {
        expect(
          timeline.hasColumn("shouldStatusPageSubscribersBeNotified"),
        ).toBe(true);
      }
    },
  );

  test("only incidents and scheduled maintenance reach status page subscribers, with public notes", () => {
    for (const kind of KINDS) {
      const reaches: boolean =
        kind.kind === EventStateKind.Incident ||
        kind.kind === EventStateKind.ScheduledMaintenance;

      expect({ kind: kind.kind, notifies: kind.notifiesSubscribers }).toEqual({
        kind: kind.kind,
        notifies: reaches,
      });
      expect({ kind: kind.kind, noteType: kind.noteType }).toEqual({
        kind: kind.kind,
        noteType: reaches
          ? BulkStateChangeNoteType.Public
          : BulkStateChangeNoteType.Private,
      });
    }
  });

  test("only an incident is private on its own, and posts a private note then", () => {
    for (const kind of KINDS) {
      expect({ kind: kind.kind, privacy: kind.hasPerEventPrivacy }).toEqual({
        kind: kind.kind,
        privacy: kind.kind === EventStateKind.Incident,
      });
    }

    expect(INCIDENT.privateNoteModelType).toBeDefined();
  });

  test("incidents, alerts and episodes are acknowledged and resolved; maintenance is started and ended", () => {
    for (const kind of KINDS) {
      expect(kind.quickMoves).toEqual(
        kind.kind === EventStateKind.ScheduledMaintenance
          ? [EventStateQuickMove.Start, EventStateQuickMove.End]
          : [EventStateQuickMove.Acknowledge, EventStateQuickMove.Resolve],
      );

      for (const move of kind.quickMoves) {
        expect(kind.quickMoveWords[move]).toBeDefined();
      }
    }
  });

  test("a row's quick move says what the record's own page says", () => {
    expect(
      INCIDENT.quickMoveWords[EventStateQuickMove.Acknowledge]!.rowTitle,
    ).toBe("Acknowledge Incident");
    expect(
      INCIDENT.quickMoveWords[EventStateQuickMove.Acknowledge]!.rowDescription,
    ).toBe(
      "This records an acknowledgement on the incident timeline and stops any on-call escalation for this incident.",
    );
    expect(ALERT.quickMoveWords[EventStateQuickMove.Resolve]!.rowTitle).toBe(
      "Resolve Alert",
    );
    expect(
      MAINTENANCE.quickMoveWords[EventStateQuickMove.Start]!.rowTitle,
    ).toBe("Mark Scheduled Maintenance as {{state}}");
  });

  test("an episode's bulk Acknowledge and Resolve say its members move too", () => {
    expect(
      EVENT_STATE_KINDS[EventStateKind.IncidentEpisode].words
        .bulkMembersSentence,
    ).toBe("The incidents in each episode are updated too.");
    expect(
      EVENT_STATE_KINDS[EventStateKind.AlertEpisode].words.bulkMembersSentence,
    ).toBe("The alerts in each episode are updated too.");
    expect(INCIDENT.words.bulkMembersSentence).toBeUndefined();
  });
});

describe("the words, in every Dashboard language", () => {
  const english: Record<string, string> = JSON.parse(
    fs.readFileSync(path.join(DASHBOARD_LOCALES, "en.json"), "utf8"),
  ) as Record<string, string>;

  const locales: Record<string, Record<string, string>> = Object.fromEntries(
    LANGUAGES.map((language: string): [string, Record<string, string>] => {
      return [
        language,
        JSON.parse(
          fs.readFileSync(
            path.join(DASHBOARD_LOCALES, `${language}.json`),
            "utf8",
          ),
        ) as Record<string, string>,
      ];
    }),
  );

  const sentences: Array<string> = [
    ROW_CHANGE_STATE_DESCRIPTION,
    MARK_AS_STATE,
    ALREADY_ACKNOWLEDGED,
    ALREADY_RESOLVED,
    ALREADY_AT_OR_PAST_STATE,
    STATE_IS_FOR_OTHER_LABELS,
    ...Object.values(BULK_QUICK_MOVE_DESCRIPTIONS),
    ...Object.values(BULK_QUICK_MOVE_TITLES).map(
      (template: { other: string }): string => {
        return template.other;
      },
    ),
    ...Object.values(QUICK_MOVE_RESULT_LABELS).flatMap(
      (labels: { succeeded: { other: string }; failed: { other: string } }) => {
        return [labels.succeeded.other, labels.failed.other];
      },
    ),
    ...(
      Object.values(EVENT_STATE_KINDS) as Array<EventStateKindDefinition>
    ).flatMap((kind: EventStateKindDefinition): Array<string> => {
      return [
        kind.words.changeStateTitle,
        kind.words.changeStateBulkDescription,
        kind.words.bulkNoteTitle,
        kind.words.bulkNoteDescription,
        kind.words.rowNoteDescription,
        ...(kind.words.rowPrivateNoteDescription
          ? [kind.words.rowPrivateNoteDescription]
          : []),
        ...(kind.words.bulkMembersSentence
          ? [kind.words.bulkMembersSentence]
          : []),
        ...Object.values(kind.quickMoveWords).flatMap(
          (words: {
            rowTitle: string;
            rowDescription: string;
          }): Array<string> => {
            return [words.rowTitle, words.rowDescription];
          },
        ),
      ];
    }),
  ];

  test.each(
    [...new Set(sentences)].map((sentence: string) => {
      return [sentence];
    }),
  )("%s is a Dashboard key, worded in every language", (sentence: string) => {
    expect(english[sentence]).toBe(sentence);

    for (const language of LANGUAGES) {
      const translated: string | undefined = locales[language]![sentence];

      expect({ language, isText: typeof translated === "string" }).toEqual({
        language,
        isText: true,
      });
      expect({ language, same: translated === sentence }).toEqual({
        language,
        same: false,
      });
    }
  });
});
