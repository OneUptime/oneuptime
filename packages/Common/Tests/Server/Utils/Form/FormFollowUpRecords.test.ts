import AlertService from "../../../../Server/Services/AlertService";
import AlertStateService from "../../../../Server/Services/AlertStateService";
import AlertStateTimelineService from "../../../../Server/Services/AlertStateTimelineService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateService from "../../../../Server/Services/IncidentStateService";
import IncidentStateTimelineService from "../../../../Server/Services/IncidentStateTimelineService";
import ScheduledMaintenanceService from "../../../../Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../../../../Server/Services/ScheduledMaintenanceStateService";
import ScheduledMaintenanceStateTimelineService from "../../../../Server/Services/ScheduledMaintenanceStateTimelineService";
import {
  FormFollowUpRecordFacts,
  getFormFollowUpRecordKind,
  isFormFollowUpRecordType,
} from "../../../../Server/Utils/Form/FormFollowUpRecords";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import Color from "../../../../Types/Color";
import {
  FORM_FOLLOW_UP_STATE_CHANGE_LIMIT,
  PublicFormRequestState,
  PublicFormRequestStateChange,
} from "../../../../Types/Form/FormFollowUp";
import FormTargetType from "../../../../Types/Form/FormTargetType";
import ObjectID from "../../../../Types/ObjectID";
import { StateListType } from "../../../../Utils/StateListType";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * What the people following a request are told of the record it created
 * (Server/Utils/Form/FormFollowUpRecords, readFacts): its state's name and
 * colour, its number as the project shows it, and whether it is over -
 * decided by each list's own rule, never by a flag read on its own:
 *
 *   - an incident or an alert is closed when the project's rule says its
 *     state is resolved (Common/Utils/ResolvedState) - a state of the
 *     project's own placed after Resolved ("Closed") too;
 *   - a maintenance event is closed when it is over (ScheduledMaintenance-
 *     StartUtil.hasEnded) - ended, completed, or a state of the project's
 *     own after Ended ("Reviewing").
 *
 * And each state says which list it is one of, which decides whether its
 * name is OneUptime's - read in the reader's language - or the project's.
 *
 * The records and the rules are stood in for; everything is read as root.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "1f2504e0-4f89-41d3-9a0c-0305e82c3301",
);
const RECORD_ID: ObjectID = new ObjectID(
  "2f2504e0-4f89-41d3-9a0c-0305e82c3302",
);
const STATE_ID: ObjectID = new ObjectID("3f2504e0-4f89-41d3-9a0c-0305e82c3303");
const OTHER_STATE_ID: ObjectID = new ObjectID(
  "4f2504e0-4f89-41d3-9a0c-0305e82c3304",
);

type FindOneByIdArgs = {
  id: ObjectID;
  select: Record<string, unknown>;
  props: Record<string, unknown>;
};

const readFacts: (
  type: FormTargetType,
) => Promise<FormFollowUpRecordFacts | null> = (
  type: FormTargetType,
): Promise<FormFollowUpRecordFacts | null> => {
  return getFormFollowUpRecordKind(type).readFacts(RECORD_ID);
};

const findCall: (spy: unknown) => FindOneByIdArgs = (
  spy: unknown,
): FindOneByIdArgs => {
  return (spy as { mock: { calls: Array<Array<unknown>> } }).mock
    .calls[0]![0] as FindOneByIdArgs;
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the records a follow-up can be about", () => {
  test("are the three a form can create, and nothing else", () => {
    expect(isFormFollowUpRecordType(FormTargetType.Incident)).toBe(true);
    expect(isFormFollowUpRecordType(FormTargetType.Alert)).toBe(true);
    expect(isFormFollowUpRecordType(FormTargetType.ScheduledMaintenance)).toBe(
      true,
    );
    expect(isFormFollowUpRecordType("Monitor")).toBe(false);
    expect(isFormFollowUpRecordType("")).toBe(false);
  });
});

describe("an incident's facts", () => {
  const anIncident: (data?: Record<string, unknown>) => unknown = (
    data?: Record<string, unknown>,
  ): unknown => {
    return {
      projectId: PROJECT_ID,
      incidentNumber: 42,
      incidentNumberWithPrefix: "INC-42",
      currentIncidentStateId: STATE_ID,
      currentIncidentState: {
        name: "Investigating",
        color: new Color("#D97706"),
      },
      ...(data || {}),
    };
  };

  test("name its state, its colour and its number as the project shows it", async () => {
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(anIncident() as never);
    jest
      .spyOn(IncidentStateService, "isResolvedIncidentState")
      .mockResolvedValue(false as never);

    expect(await readFacts(FormTargetType.Incident)).toEqual({
      state: {
        name: "Investigating",
        list: StateListType.IncidentState,
        color: "#d97706",
        isClosed: false,
      },
      reference: "INC-42",
    });
  });

  test("are closed exactly when the project's rule says its state is resolved", async () => {
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(anIncident() as never);
    const isResolved: unknown = jest
      .spyOn(IncidentStateService, "isResolvedIncidentState")
      .mockResolvedValue(true as never);

    expect((await readFacts(FormTargetType.Incident))?.state?.isClosed).toBe(
      true,
    );
    expect(isResolved).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      incidentStateId: STATE_ID,
    });
  });

  test("read the record as root, its state's id and no flag of it", async () => {
    const find: unknown = jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(anIncident() as never);
    jest
      .spyOn(IncidentStateService, "isResolvedIncidentState")
      .mockResolvedValue(false as never);

    await readFacts(FormTargetType.Incident);

    const call: FindOneByIdArgs = findCall(find);

    expect(call.id).toBe(RECORD_ID);
    expect(call.props).toEqual({ isRoot: true });
    expect(call.select["currentIncidentStateId"]).toBe(true);
    expect(call.select["currentIncidentState"]).toEqual({
      name: true,
      color: true,
    });
  });

  test("fall back to its bare number, and have no state when it has none", async () => {
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(
      anIncident({
        incidentNumberWithPrefix: "  ",
        currentIncidentStateId: undefined,
        currentIncidentState: undefined,
      }) as never,
    );
    const isResolved: unknown = jest.spyOn(
      IncidentStateService,
      "isResolvedIncidentState",
    );

    expect(await readFacts(FormTargetType.Incident)).toEqual({
      state: null,
      reference: "#42",
    });
    expect(isResolved).not.toHaveBeenCalled();
  });

  test("are nothing once the incident is gone", async () => {
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(null as never);

    expect(await readFacts(FormTargetType.Incident)).toBeNull();
  });
});

describe("an alert's facts", () => {
  const anAlert: () => unknown = (): unknown => {
    return {
      projectId: PROJECT_ID,
      alertNumber: 7,
      alertNumberWithPrefix: "ALT-7",
      currentAlertStateId: STATE_ID,
      currentAlertState: { name: "Acknowledged", color: new Color("#2563eb") },
    };
  };

  test("are closed exactly when the project's rule says its state is resolved", async () => {
    jest
      .spyOn(AlertService, "findOneById")
      .mockResolvedValue(anAlert() as never);
    const isResolved: unknown = jest
      .spyOn(AlertStateService, "isResolvedAlertState")
      .mockResolvedValue(true as never);

    expect(await readFacts(FormTargetType.Alert)).toEqual({
      state: {
        name: "Acknowledged",
        list: StateListType.AlertState,
        color: "#2563eb",
        isClosed: true,
      },
      reference: "ALT-7",
    });
    expect(isResolved).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      alertStateId: STATE_ID,
    });
  });

  test("are open in a state the rule does not resolve", async () => {
    jest
      .spyOn(AlertService, "findOneById")
      .mockResolvedValue(anAlert() as never);
    jest
      .spyOn(AlertStateService, "isResolvedAlertState")
      .mockResolvedValue(false as never);

    expect((await readFacts(FormTargetType.Alert))?.state?.isClosed).toBe(
      false,
    );
  });
});

describe("a maintenance event's facts", () => {
  const anEvent: (stateId: ObjectID) => unknown = (
    stateId: ObjectID,
  ): unknown => {
    return {
      projectId: PROJECT_ID,
      scheduledMaintenanceNumber: 3,
      scheduledMaintenanceNumberWithPrefix: "SM-3",
      currentScheduledMaintenanceStateId: stateId,
      currentScheduledMaintenanceState: {
        name: "Reviewing",
        color: new Color("#475569"),
      },
    };
  };

  test("are closed when its state is one the project's events are over in", async () => {
    jest
      .spyOn(ScheduledMaintenanceService, "findOneById")
      .mockResolvedValue(anEvent(STATE_ID) as never);
    const over: unknown = jest
      .spyOn(
        ScheduledMaintenanceStateService,
        "getOverScheduledMaintenanceStateIds",
      )
      .mockResolvedValue([
        OTHER_STATE_ID,
        new ObjectID(STATE_ID.toString()),
      ] as never);

    expect(await readFacts(FormTargetType.ScheduledMaintenance)).toEqual({
      state: {
        name: "Reviewing",
        list: StateListType.ScheduledMaintenanceState,
        color: "#475569",
        isClosed: true,
      },
      reference: "SM-3",
    });
    expect(over).toHaveBeenCalledWith(PROJECT_ID);
  });

  test("are open in any other state", async () => {
    jest
      .spyOn(ScheduledMaintenanceService, "findOneById")
      .mockResolvedValue(anEvent(STATE_ID) as never);
    jest
      .spyOn(
        ScheduledMaintenanceStateService,
        "getOverScheduledMaintenanceStateIds",
      )
      .mockResolvedValue([OTHER_STATE_ID] as never);

    expect(
      (await readFacts(FormTargetType.ScheduledMaintenance))?.state?.isClosed,
    ).toBe(false);
  });

  test("read the event as root, its state's id and no flag of it", async () => {
    const find: unknown = jest
      .spyOn(ScheduledMaintenanceService, "findOneById")
      .mockResolvedValue(anEvent(STATE_ID) as never);
    jest
      .spyOn(
        ScheduledMaintenanceStateService,
        "getOverScheduledMaintenanceStateIds",
      )
      .mockResolvedValue([] as never);

    await readFacts(FormTargetType.ScheduledMaintenance);

    const call: FindOneByIdArgs = findCall(find);

    expect(call.props).toEqual({ isRoot: true });
    expect(call.select["currentScheduledMaintenanceStateId"]).toBe(true);
    expect(call.select["currentScheduledMaintenanceState"]).toEqual({
      name: true,
      color: true,
    });
  });
});

describe("a state's colour", () => {
  test.each([
    ["a colour in capitals, lowered", "#16A34A", "#16a34a"],
    ["no colour", "", undefined],
    ["something that is no colour", "red;background:url(x)", undefined],
    ["a short colour", "#abc", undefined],
  ])(
    "is drawn for %s",
    async (_name: string, stored: string, drawn: string | undefined) => {
      jest.spyOn(IncidentService, "findOneById").mockResolvedValue({
        projectId: PROJECT_ID,
        incidentNumber: 1,
        currentIncidentStateId: STATE_ID,
        currentIncidentState: {
          name: "Open",
          color: stored
            ? {
                toString: (): string => {
                  return stored;
                },
              }
            : undefined,
        },
      } as never);
      jest
        .spyOn(IncidentStateService, "isResolvedIncidentState")
        .mockResolvedValue(false as never);

      expect((await readFacts(FormTargetType.Incident))?.state?.color).toBe(
        drawn,
      );
    },
  );
});

/*
 * ---------------------------------------------------------------------------
 * A state the record moved into (readState), which the people following are
 * emailed, and every move the record made (readStateChanges), which their
 * request's conversation shows - for each of the three records.
 * ---------------------------------------------------------------------------
 */

interface RecordList {
  type: FormTargetType;
  list: StateListType;
  // The service the list's states are read from.
  stateService:
    | typeof IncidentStateService
    | typeof AlertStateService
    | typeof ScheduledMaintenanceStateService;
  // The service the record's state timeline is read from.
  timelineService:
    | typeof IncidentStateTimelineService
    | typeof AlertStateTimelineService
    | typeof ScheduledMaintenanceStateTimelineService;
  // The timeline's column of the record, and of the state.
  recordColumn: string;
  stateColumn: string;
  // Stands in for the list's own rule of a state that is over.
  closeWhen: (isClosed: boolean) => unknown;
  // What the rule was asked.
  closedRuleAsked: (rule: unknown) => void;
}

const RECORD_LISTS: Array<RecordList> = [
  {
    type: FormTargetType.Incident,
    list: StateListType.IncidentState,
    stateService: IncidentStateService,
    timelineService: IncidentStateTimelineService,
    recordColumn: "incidentId",
    stateColumn: "incidentState",
    closeWhen: (isClosed: boolean): unknown => {
      return jest
        .spyOn(IncidentStateService, "isResolvedIncidentState")
        .mockResolvedValue(isClosed as never);
    },
    closedRuleAsked: (rule: unknown): void => {
      expect(rule).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        incidentStateId: STATE_ID,
      });
    },
  },
  {
    type: FormTargetType.Alert,
    list: StateListType.AlertState,
    stateService: AlertStateService,
    timelineService: AlertStateTimelineService,
    recordColumn: "alertId",
    stateColumn: "alertState",
    closeWhen: (isClosed: boolean): unknown => {
      return jest
        .spyOn(AlertStateService, "isResolvedAlertState")
        .mockResolvedValue(isClosed as never);
    },
    closedRuleAsked: (rule: unknown): void => {
      expect(rule).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        alertStateId: STATE_ID,
      });
    },
  },
  {
    type: FormTargetType.ScheduledMaintenance,
    list: StateListType.ScheduledMaintenanceState,
    stateService: ScheduledMaintenanceStateService,
    timelineService: ScheduledMaintenanceStateTimelineService,
    recordColumn: "scheduledMaintenanceId",
    stateColumn: "scheduledMaintenanceState",
    closeWhen: (isClosed: boolean): unknown => {
      return jest
        .spyOn(
          ScheduledMaintenanceStateService,
          "getOverScheduledMaintenanceStateIds",
        )
        .mockResolvedValue(
          (isClosed
            ? [OTHER_STATE_ID, new ObjectID(STATE_ID.toString())]
            : [OTHER_STATE_ID]) as never,
        );
    },
    closedRuleAsked: (rule: unknown): void => {
      expect(rule).toHaveBeenCalledWith(PROJECT_ID);
    },
  },
];

type FindOneByArgs = {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  props: Record<string, unknown>;
};

type FindByArgs = FindOneByArgs & {
  sort: Record<string, unknown>;
  limit: number;
  skip: number;
};

const firstCall: <T>(spy: unknown) => T = <T>(spy: unknown): T => {
  return (spy as { mock: { calls: Array<Array<unknown>> } }).mock
    .calls[0]![0] as T;
};

const readState: (
  type: FormTargetType,
) => Promise<PublicFormRequestState | null> = (
  type: FormTargetType,
): Promise<PublicFormRequestState | null> => {
  return getFormFollowUpRecordKind(type).readState({
    projectId: PROJECT_ID,
    stateId: STATE_ID,
  });
};

const readStateChanges: (
  type: FormTargetType,
) => Promise<Array<PublicFormRequestStateChange>> = (
  type: FormTargetType,
): Promise<Array<PublicFormRequestStateChange>> => {
  return getFormFollowUpRecordKind(type).readStateChanges(RECORD_ID);
};

describe.each(RECORD_LISTS)(
  "the state a $type moved into",
  (record: RecordList) => {
    test("is read by its id, in the record's own project, as root - and named as its list's", async () => {
      const find: unknown = jest
        .spyOn(record.stateService, "findOneBy")
        .mockResolvedValue({
          name: "Resolved",
          color: new Color("#16A34A"),
        } as never);
      const rule: unknown = record.closeWhen(true);

      expect(await readState(record.type)).toEqual({
        name: "Resolved",
        list: record.list,
        color: "#16a34a",
        isClosed: true,
      });

      const call: FindOneByArgs = firstCall<FindOneByArgs>(find);

      expect(call.query).toEqual({
        _id: STATE_ID.toString(),
        projectId: PROJECT_ID,
      });
      expect(call.select).toEqual({ name: true, color: true });
      expect(call.props).toEqual({ isRoot: true });
      record.closedRuleAsked(rule);
    });

    test("is open in a state its list's rule does not close", async () => {
      jest
        .spyOn(record.stateService, "findOneBy")
        .mockResolvedValue({ name: "Investigating" } as never);
      record.closeWhen(false);

      expect(await readState(record.type)).toEqual({
        name: "Investigating",
        list: record.list,
        isClosed: false,
      });
    });

    test("is nothing once the state is gone - or of another project - and no rule is asked", async () => {
      jest
        .spyOn(record.stateService, "findOneBy")
        .mockResolvedValue(null as never);
      const rule: unknown = record.closeWhen(true);

      expect(await readState(record.type)).toBeNull();
      expect(rule).not.toHaveBeenCalled();
    });

    test("is nothing for a state with no name", async () => {
      jest
        .spyOn(record.stateService, "findOneBy")
        .mockResolvedValue({ name: "   " } as never);
      record.closeWhen(false);

      expect(await readState(record.type)).toBeNull();
    });
  },
);

// A timeline row as its service hands it back.
const rowOf: (data: {
  stateColumn: string;
  id?: string | undefined;
  startsAt?: string | undefined;
  name?: string | undefined;
  color?: string | undefined;
}) => Record<string, unknown> = (data: {
  stateColumn: string;
  id?: string | undefined;
  startsAt?: string | undefined;
  name?: string | undefined;
  color?: string | undefined;
}): Record<string, unknown> => {
  return {
    id: data.id ? new ObjectID(data.id) : undefined,
    startsAt: data.startsAt ? new Date(data.startsAt) : undefined,
    [data.stateColumn]:
      data.name === undefined
        ? undefined
        : {
            name: data.name,
            color: data.color ? new Color(data.color) : undefined,
          },
  };
};

const ROW_IDS: Array<string> = [
  "a1111111-1111-4111-8111-111111111111",
  "a2222222-2222-4222-8222-222222222222",
  "a3333333-3333-4333-8333-333333333333",
  "a4444444-4444-4444-8444-444444444444",
];

describe.each(RECORD_LISTS)(
  "the moves of a $type, from its state timeline",
  (record: RecordList) => {
    test("are every state after the one it was created in, oldest first", async () => {
      // Newest first, as asked.
      jest.spyOn(record.timelineService, "findBy").mockResolvedValue([
        rowOf({
          stateColumn: record.stateColumn,
          id: ROW_IDS[2],
          startsAt: "2026-11-28T11:30:00.000Z",
          name: "Resolved",
          color: "#16A34A",
        }),
        rowOf({
          stateColumn: record.stateColumn,
          id: ROW_IDS[1],
          startsAt: "2026-11-28T10:05:00.000Z",
          name: "Acknowledged",
          color: "#D97706",
        }),
        rowOf({
          stateColumn: record.stateColumn,
          id: ROW_IDS[0],
          startsAt: "2026-11-28T10:00:00.000Z",
          name: "Created",
          color: "#DC2626",
        }),
      ] as never);

      expect(await readStateChanges(record.type)).toEqual([
        {
          id: ROW_IDS[1],
          changedAt: "2026-11-28T10:05:00.000Z",
          name: "Acknowledged",
          list: record.list,
          color: "#d97706",
        },
        {
          id: ROW_IDS[2],
          changedAt: "2026-11-28T11:30:00.000Z",
          name: "Resolved",
          list: record.list,
          color: "#16a34a",
        },
      ]);
    });

    test("read the record's own timeline as root, newest first, one row past the limit", async () => {
      const find: unknown = jest
        .spyOn(record.timelineService, "findBy")
        .mockResolvedValue([] as never);

      await readStateChanges(record.type);

      const call: FindByArgs = firstCall<FindByArgs>(find);

      expect(call.query).toEqual({ [record.recordColumn]: RECORD_ID });
      expect(call.sort).toEqual({ startsAt: SortOrder.Descending });
      expect(call.limit).toBe(FORM_FOLLOW_UP_STATE_CHANGE_LIMIT + 1);
      expect(call.skip).toBe(0);
      expect(call.props).toEqual({ isRoot: true });
      expect(call.select).toEqual({
        _id: true,
        startsAt: true,
        [record.stateColumn]: { name: true, color: true },
      });
    });

    test("are none for a record still in the state it was created in, or with no timeline", async () => {
      const find: unknown = jest
        .spyOn(record.timelineService, "findBy")
        .mockResolvedValueOnce([
          rowOf({
            stateColumn: record.stateColumn,
            id: ROW_IDS[0],
            startsAt: "2026-11-28T10:00:00.000Z",
            name: "Created",
          }),
        ] as never)
        .mockResolvedValueOnce([] as never);

      expect(await readStateChanges(record.type)).toEqual([]);
      expect(await readStateChanges(record.type)).toEqual([]);
      expect(find).toHaveBeenCalledTimes(2);
    });

    test("leave out a row whose state is gone, or that has no time or id", async () => {
      jest.spyOn(record.timelineService, "findBy").mockResolvedValue([
        rowOf({
          stateColumn: record.stateColumn,
          id: ROW_IDS[3],
          startsAt: "2026-11-28T12:00:00.000Z",
          name: "Resolved",
        }),
        rowOf({
          stateColumn: record.stateColumn,
          id: ROW_IDS[2],
          startsAt: "2026-11-28T11:00:00.000Z",
        }),
        rowOf({
          stateColumn: record.stateColumn,
          id: ROW_IDS[1],
          name: "Acknowledged",
        }),
        rowOf({
          stateColumn: record.stateColumn,
          startsAt: "2026-11-28T10:30:00.000Z",
          name: "Investigating",
        }),
        rowOf({
          stateColumn: record.stateColumn,
          id: ROW_IDS[0],
          startsAt: "2026-11-28T10:00:00.000Z",
          name: "Created",
        }),
      ] as never);

      expect(await readStateChanges(record.type)).toEqual([
        {
          id: ROW_IDS[3],
          changedAt: "2026-11-28T12:00:00.000Z",
          name: "Resolved",
          list: record.list,
        },
      ]);
    });
  },
);

describe("a record with more moves than a request shows", () => {
  test("shows the latest of them, oldest first", async () => {
    const start: number = Date.parse("2026-11-01T00:00:00.000Z");

    // One row past the limit, newest first: what the timeline is asked for.
    const rows: Array<Record<string, unknown>> = Array.from(
      { length: FORM_FOLLOW_UP_STATE_CHANGE_LIMIT + 1 },
      (_value: unknown, index: number): Record<string, unknown> => {
        const minute: number = FORM_FOLLOW_UP_STATE_CHANGE_LIMIT - index;

        return {
          id: ObjectID.generate(),
          startsAt: new Date(start + minute * 60_000),
          incidentState: { name: `State ${minute}` },
        };
      },
    );

    jest
      .spyOn(IncidentStateTimelineService, "findBy")
      .mockResolvedValue(rows as never);

    const moves: Array<PublicFormRequestStateChange> = await readStateChanges(
      FormTargetType.Incident,
    );

    expect(moves).toHaveLength(FORM_FOLLOW_UP_STATE_CHANGE_LIMIT);
    // The oldest row read - one past the limit - is the one left out.
    expect(moves[0]!.name).toBe("State 1");
    expect(moves[moves.length - 1]!.name).toBe(
      `State ${FORM_FOLLOW_UP_STATE_CHANGE_LIMIT}`,
    );

    const times: Array<number> = moves.map(
      (move: PublicFormRequestStateChange): number => {
        return Date.parse(move.changedAt);
      },
    );

    expect(
      [...times].sort((a: number, b: number): number => {
        return a - b;
      }),
    ).toEqual(times);
  });
});

describe("a move's colour", () => {
  test.each([
    ["a colour in capitals, lowered", "#16A34A", "#16a34a"],
    ["something that is no colour", "red;background:url(x)", undefined],
    ["a short colour", "#abc", undefined],
  ])(
    "is drawn for %s",
    async (_name: string, stored: string, drawn: string | undefined) => {
      jest.spyOn(AlertStateTimelineService, "findBy").mockResolvedValue([
        {
          id: new ObjectID(ROW_IDS[1]!),
          startsAt: new Date("2026-11-28T10:05:00.000Z"),
          alertState: {
            name: "Acknowledged",
            color: {
              toString: (): string => {
                return stored;
              },
            },
          },
        },
        {
          id: new ObjectID(ROW_IDS[0]!),
          startsAt: new Date("2026-11-28T10:00:00.000Z"),
          alertState: { name: "Created" },
        },
      ] as never);

      expect((await readStateChanges(FormTargetType.Alert))[0]!.color).toBe(
        drawn,
      );
    },
  );
});
