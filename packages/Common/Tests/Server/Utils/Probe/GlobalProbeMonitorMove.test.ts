import Probe from "../../../../Models/DatabaseModels/Probe";
import { Service as MonitorProbeServiceClass } from "../../../../Server/Services/MonitorProbeService";
import MonitorService from "../../../../Server/Services/MonitorService";
import ProbeService from "../../../../Server/Services/ProbeService";
import logger from "../../../../Server/Utils/Logger";
import MonitorTieOnProbeChange from "../../../../Server/Utils/NetworkDevice/MonitorTieOnProbeChange";
import GlobalProbeMonitorMove, {
  GlobalProbeMoveAnswer,
  MOVE_GLOBAL_PROBE_MONITORS_STATEMENT,
} from "../../../../Server/Utils/Probe/GlobalProbeMonitorMove";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";
import { GlobalProbeMonitorMoveResult } from "../../../../Types/Probe/GlobalProbeMonitorMove";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";

/*
 * MOVE MONITORS OF A GLOBAL PROBE TO ANOTHER (#12952).
 *
 * A global probe that came back under a new key is a new row of its name,
 * and its monitors stay on the old one. A master admin moves them, in one
 * step: this pins what the step checks before it writes (both probes
 * global, not the same one), what it hands the statement, how it reads the
 * answer, and that what follows a move runs only when a monitor moved and
 * never fails the move. The statement itself runs on Postgres in
 * GlobalProbeMonitorMovePostgres.test.ts.
 */

const FROM_ID: ObjectID = new ObjectID("aaaaaaaa-0000-4000-8000-0000000000aa");
const TO_ID: ObjectID = new ObjectID("bbbbbbbb-0000-4000-8000-0000000000bb");
const PROJECT_ID: ObjectID = new ObjectID(
  "cccccccc-0000-4000-8000-0000000000cc",
);
const MONITOR_A: string = "dddddddd-0000-4000-8000-0000000000dd";
const MONITOR_B: string = "eeeeeeee-0000-4000-8000-0000000000ee";

function probe(data: {
  id: ObjectID;
  name: string;
  isGlobalProbe: boolean;
  projectId?: ObjectID | undefined;
}): Probe {
  const each: Probe = new Probe();
  each.id = data.id;
  each.name = data.name;
  each.isGlobalProbe = data.isGlobalProbe;
  if (data.projectId) {
    each.projectId = data.projectId;
  }
  return each;
}

const OLD_PROBE: Probe = probe({
  id: FROM_ID,
  name: "Probe-1",
  isGlobalProbe: true,
});
const NEW_PROBE: Probe = probe({
  id: TO_ID,
  name: "Probe-1",
  isGlobalProbe: true,
});

describe("GlobalProbeMonitorMove.move", () => {
  let findBy: SpyInstance<typeof ProbeService.findBy>;
  let followUp: SpyInstance<typeof GlobalProbeMonitorMove.followUp>;

  beforeEach(() => {
    findBy = jest
      .spyOn(ProbeService, "findBy")
      .mockResolvedValue([OLD_PROBE, NEW_PROBE]);
    followUp = jest
      .spyOn(GlobalProbeMonitorMove, "followUp")
      .mockResolvedValue(undefined);
    jest.spyOn(logger, "info").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("moves the monitors in one statement, and says how many moved and how many ran on both", async () => {
    const runQuery: Mock<
      (sql: string, parameters: Array<unknown>) => Promise<unknown>
    > = jest.fn(async () => {
      return [
        {
          movedMonitorIds: [MONITOR_A, MONITOR_B],
          alreadyOnTargetCount: 1,
        },
      ];
    });

    const result: GlobalProbeMonitorMoveResult =
      await GlobalProbeMonitorMove.move({
        fromProbeId: FROM_ID,
        toProbeId: TO_ID,
        runQuery: runQuery,
      });

    expect(result).toEqual({
      movedMonitorCount: 2,
      alreadyOnTargetMonitorCount: 1,
    });

    expect(runQuery).toHaveBeenCalledTimes(1);
    const [sql, parameters] = runQuery.mock.calls[0]!;
    expect(sql).toBe(MOVE_GLOBAL_PROBE_MONITORS_STATEMENT);
    expect(parameters[0]).toBe(FROM_ID.toString());
    expect(parameters[1]).toBe(TO_ID.toString());
    expect(parameters[2]).toBeInstanceOf(Date);

    // Both probes read, with the root's props, in one lookup.
    expect(findBy).toHaveBeenCalledTimes(1);
    expect(findBy.mock.calls[0]![0].props).toEqual({ isRoot: true });
    expect(findBy.mock.calls[0]![0].select).toEqual({
      _id: true,
      name: true,
      isGlobalProbe: true,
      projectId: true,
    });

    // What follows a move: the probe moved to, and the monitors moved.
    expect(followUp).toHaveBeenCalledTimes(1);
    const followed: {
      toProbeId: ObjectID;
      movedMonitorIds: Array<ObjectID>;
    } = followUp.mock.calls[0]![0];
    expect(followed.toProbeId.toString()).toBe(TO_ID.toString());
    expect(
      followed.movedMonitorIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([MONITOR_A, MONITOR_B]);
  });

  test("a second move, with nothing left to move, moves nothing and follows up nothing", async () => {
    const result: GlobalProbeMonitorMoveResult =
      await GlobalProbeMonitorMove.move({
        fromProbeId: FROM_ID,
        toProbeId: TO_ID,
        runQuery: async () => {
          return [{ movedMonitorIds: [], alreadyOnTargetCount: 2 }];
        },
      });

    expect(result).toEqual({
      movedMonitorCount: 0,
      alreadyOnTargetMonitorCount: 2,
    });
    expect(followUp).not.toHaveBeenCalled();
  });

  test("refuses the same probe twice, before it reads or writes anything", async () => {
    const runQuery: Mock<
      (sql: string, parameters: Array<unknown>) => Promise<unknown>
    > = jest.fn(async () => {
      return [];
    });

    await expect(
      GlobalProbeMonitorMove.move({
        fromProbeId: FROM_ID,
        toProbeId: new ObjectID(FROM_ID.toString()),
        runQuery: runQuery,
      }),
    ).rejects.toThrow(
      new BadDataException(
        "Pick another global probe to move the monitors to.",
      ),
    );

    expect(findBy).not.toHaveBeenCalled();
    expect(runQuery).not.toHaveBeenCalled();
  });

  test.each([
    [
      "a project's own probe",
      probe({
        id: FROM_ID,
        name: "Office",
        isGlobalProbe: false,
        projectId: PROJECT_ID,
      }),
    ],
    [
      "a probe marked global that a project owns",
      probe({
        id: FROM_ID,
        name: "Office",
        isGlobalProbe: true,
        projectId: PROJECT_ID,
      }),
    ],
  ])(
    "refuses to move the monitors of %s, and writes nothing",
    async (_label: string, fromProbe: Probe) => {
      findBy.mockResolvedValue([fromProbe, NEW_PROBE]);
      const runQuery: Mock<
        (sql: string, parameters: Array<unknown>) => Promise<unknown>
      > = jest.fn(async () => {
        return [];
      });

      await expect(
        GlobalProbeMonitorMove.move({
          fromProbeId: FROM_ID,
          toProbeId: TO_ID,
          runQuery: runQuery,
        }),
      ).rejects.toThrow(
        new BadDataException(
          "The probe to move monitors from is not a global probe.",
        ),
      );
      expect(runQuery).not.toHaveBeenCalled();
    },
  );

  test("refuses a probe to move to that is not there, or not global, and writes nothing", async () => {
    const runQuery: Mock<
      (sql: string, parameters: Array<unknown>) => Promise<unknown>
    > = jest.fn(async () => {
      return [];
    });

    findBy.mockResolvedValue([OLD_PROBE]);

    await expect(
      GlobalProbeMonitorMove.move({
        fromProbeId: FROM_ID,
        toProbeId: TO_ID,
        runQuery: runQuery,
      }),
    ).rejects.toThrow(
      new BadDataException(
        "The probe to move monitors to is not a global probe.",
      ),
    );

    findBy.mockResolvedValue([
      OLD_PROBE,
      probe({
        id: TO_ID,
        name: "Office",
        isGlobalProbe: false,
        projectId: PROJECT_ID,
      }),
    ]);

    await expect(
      GlobalProbeMonitorMove.move({
        fromProbeId: FROM_ID,
        toProbeId: TO_ID,
        runQuery: runQuery,
      }),
    ).rejects.toThrow(
      new BadDataException(
        "The probe to move monitors to is not a global probe.",
      ),
    );

    expect(runQuery).not.toHaveBeenCalled();
  });
});

describe("GlobalProbeMonitorMove.readAnswer", () => {
  test("reads the ids moved, once each, and the count that ran on both", () => {
    const answer: GlobalProbeMoveAnswer = GlobalProbeMonitorMove.readAnswer([
      {
        movedMonitorIds: [MONITOR_A, MONITOR_A.toUpperCase(), MONITOR_B],
        alreadyOnTargetCount: "3",
      },
    ]);

    expect(
      answer.movedMonitorIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([MONITOR_A, MONITOR_B]);
    expect(answer.alreadyOnTargetMonitorCount).toBe(3);
  });

  test("passes over an id that is not one", () => {
    const answer: GlobalProbeMoveAnswer = GlobalProbeMonitorMove.readAnswer([
      {
        movedMonitorIds: [null, 42, "not-an-id", "", MONITOR_B],
        alreadyOnTargetCount: 0,
      },
    ]);

    expect(
      answer.movedMonitorIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([MONITOR_B]);
  });

  test.each([
    ["nothing", undefined],
    ["no row", []],
    ["a row without its columns", [{}]],
    ["a row that is not a list", { movedMonitorIds: [MONITOR_A] }],
  ])("reads %s as nothing moved", (_label: string, raw: unknown) => {
    expect(GlobalProbeMonitorMove.readAnswer(raw)).toEqual({
      movedMonitorIds: [],
      alreadyOnTargetMonitorCount: 0,
    });
  });

  test.each([
    ["a negative count", -2, 0],
    ["a count that is not a number", "many", 0],
    ["a fraction", 2.7, 2],
    ["null", null, 0],
  ])(
    "reads %s as a whole count, never below 0",
    (_label: string, raw: unknown, expected: number) => {
      expect(
        GlobalProbeMonitorMove.readAnswer([
          { movedMonitorIds: [], alreadyOnTargetCount: raw },
        ]).alreadyOnTargetMonitorCount,
      ).toBe(expected);
    },
  );
});

describe("GlobalProbeMonitorMove.followUp", () => {
  let markProbesPending: SpyInstance<
    typeof MonitorProbeServiceClass.markProbesPending
  >;
  let refreshProbeStatus: SpyInstance<typeof MonitorService.refreshProbeStatus>;
  let followProbesOf: SpyInstance<
    typeof MonitorTieOnProbeChange.followProbesOf
  >;
  let loggedError: SpyInstance<typeof logger.error>;

  beforeEach(() => {
    markProbesPending = jest
      .spyOn(MonitorProbeServiceClass, "markProbesPending")
      .mockImplementation(() => {
        return undefined;
      });
    refreshProbeStatus = jest
      .spyOn(MonitorService, "refreshProbeStatus")
      .mockResolvedValue(undefined);
    followProbesOf = jest
      .spyOn(MonitorTieOnProbeChange, "followProbesOf")
      .mockResolvedValue([]);
    loggedError = jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const MOVED: Array<ObjectID> = [new ObjectID(MONITOR_A)];

  test("tells the probe moved to its monitors are due, works their flags out again, and their network devices", async () => {
    await GlobalProbeMonitorMove.followUp({
      toProbeId: TO_ID,
      movedMonitorIds: MOVED,
    });

    expect(markProbesPending).toHaveBeenCalledWith([TO_ID]);
    expect(refreshProbeStatus).toHaveBeenCalledWith(TO_ID);
    expect(followProbesOf).toHaveBeenCalledWith(MOVED);
    expect(loggedError).not.toHaveBeenCalled();
  });

  test("never fails the move it follows: each step that fails is logged, and the next still runs", async () => {
    refreshProbeStatus.mockRejectedValue(new Error("database went away"));
    followProbesOf.mockRejectedValue(new Error("valkey went away"));

    await expect(
      GlobalProbeMonitorMove.followUp({
        toProbeId: TO_ID,
        movedMonitorIds: MOVED,
      }),
    ).resolves.toBeUndefined();

    expect(followProbesOf).toHaveBeenCalledWith(MOVED);
    expect(loggedError).toHaveBeenCalled();
  });
});
