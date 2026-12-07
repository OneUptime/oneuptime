import Probe from "../../../../Models/DatabaseModels/Probe";
import { Service as MonitorProbeServiceClass } from "../../../../Server/Services/MonitorProbeService";
import MonitorService from "../../../../Server/Services/MonitorService";
import ProbeService from "../../../../Server/Services/ProbeService";
import logger from "../../../../Server/Utils/Logger";
import MonitorTieOnProbeChange from "../../../../Server/Utils/NetworkDevice/MonitorTieOnProbeChange";
import GlobalProbeAddToMonitors, {
  ADD_BATCH_SIZE,
  ADD_GLOBAL_PROBE_TO_MONITORS_STATEMENT,
  COUNT_MONITORS_FOR_GLOBAL_PROBE_STATEMENT,
  getProbedMonitorTypes,
} from "../../../../Server/Utils/Probe/GlobalProbeAddToMonitors";
import BadDataException from "../../../../Types/Exception/BadDataException";
import MonitorType, {
  MonitorTypeHelper,
} from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import { GlobalProbeAddToMonitorsResult } from "../../../../Types/Probe/GlobalProbeAddToMonitors";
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
 * ADD A GLOBAL PROBE TO THE MONITORS THAT ARE THERE ALREADY (#12954).
 *
 * A master admin who adds a global probe puts it on the monitors made
 * before it with Add to Existing Monitors. This pins what the step checks
 * before it writes (a global probe), what it hands its statements, that it
 * adds in batches until a batch finds fewer, how it reads the answers, and
 * that what follows runs only when a monitor got the probe and never fails
 * the step. The statements themselves run on Postgres in
 * GlobalProbeAddToMonitorsPostgres.test.ts.
 */

const PROBE_ID: ObjectID = new ObjectID("aaaaaaaa-0000-4000-8000-0000000000aa");
const PROJECT_ID: ObjectID = new ObjectID(
  "cccccccc-0000-4000-8000-0000000000cc",
);
const ADMIN_ID: ObjectID = new ObjectID("bbbbbbbb-0000-4000-8000-0000000000bb");

type QueryRunner = Mock<
  (sql: string, parameters: Array<unknown>) => Promise<unknown>
>;

function monitorId(index: number): string {
  return `dddddddd-0000-4000-8000-${index.toString().padStart(12, "0")}`;
}

function probe(data: {
  isGlobalProbe: boolean;
  projectId?: ObjectID | undefined;
}): Probe {
  const each: Probe = new Probe();
  each.id = PROBE_ID;
  each.name = "Frankfurt";
  each.isGlobalProbe = data.isGlobalProbe;
  if (data.projectId) {
    each.projectId = data.projectId;
  }
  return each;
}

// What one batch statement answers: a row per monitor it added the probe to.
function added(...indexes: Array<number>): Array<{ monitorId: string }> {
  return indexes.map((index: number) => {
    return { monitorId: monitorId(index) };
  });
}

describe("the monitor types it adds a global probe to", () => {
  test("are the ones probes check, and no other", () => {
    const types: Array<string> = getProbedMonitorTypes();

    expect(types.length).toBeGreaterThan(0);
    expect(types).toEqual(
      Object.values(MonitorType).filter((type: MonitorType) => {
        return MonitorTypeHelper.isProbableMonitor(type);
      }),
    );
    expect(types).toContain(MonitorType.Website);
    expect(types).toContain(MonitorType.SyntheticMonitor);
    expect(types).not.toContain(MonitorType.Manual);
    expect(types).not.toContain(MonitorType.IncomingRequest);
    expect(types).not.toContain(MonitorType.Server);
  });
});

describe("GlobalProbeAddToMonitors", () => {
  let findOneById: SpyInstance<typeof ProbeService.findOneById>;
  let followUp: SpyInstance<typeof GlobalProbeAddToMonitors.followUp>;

  beforeEach(() => {
    findOneById = jest
      .spyOn(ProbeService, "findOneById")
      .mockResolvedValue(probe({ isGlobalProbe: true }));
    followUp = jest
      .spyOn(GlobalProbeAddToMonitors, "followUp")
      .mockResolvedValue(undefined);
    jest.spyOn(logger, "info").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("counts the monitors it would add the probe to, in one statement", async () => {
    const runQuery: QueryRunner = jest.fn(async () => {
      return [{ monitorCount: 42 }];
    });

    expect(
      await GlobalProbeAddToMonitors.count({
        probeId: PROBE_ID,
        runQuery: runQuery,
      }),
    ).toEqual({ monitorCount: 42 });

    expect(runQuery).toHaveBeenCalledTimes(1);
    const [sql, parameters] = runQuery.mock.calls[0]!;
    expect(sql).toBe(COUNT_MONITORS_FOR_GLOBAL_PROBE_STATEMENT);
    expect(parameters).toEqual([PROBE_ID.toString(), getProbedMonitorTypes()]);

    // The probe read as OneUptime, for whether it is a global probe.
    expect(findOneById).toHaveBeenCalledTimes(1);
    expect(findOneById.mock.calls[0]![0].props).toEqual({ isRoot: true });
  });

  test("adds the probe in batches until a batch finds fewer, and says to how many", async () => {
    const answers: Array<Array<{ monitorId: string }>> = [
      added(1, 2, 3),
      added(4, 5, 6),
      added(7),
    ];
    const runQuery: QueryRunner = jest.fn(async () => {
      return answers.shift() || [];
    });

    const result: GlobalProbeAddToMonitorsResult =
      await GlobalProbeAddToMonitors.add({
        probeId: PROBE_ID,
        addedByUserId: ADMIN_ID,
        runQuery: runQuery,
        batchSize: 3,
      });

    expect(result).toEqual({ addedMonitorCount: 7 });
    expect(runQuery).toHaveBeenCalledTimes(3);

    for (const [sql, parameters] of runQuery.mock.calls) {
      expect(sql).toBe(ADD_GLOBAL_PROBE_TO_MONITORS_STATEMENT);
      expect(parameters[0]).toBe(PROBE_ID.toString());
      expect(parameters[1]).toEqual(getProbedMonitorTypes());
      expect(parameters[2]).toBe(3);
      expect(parameters[3]).toBeInstanceOf(Date);
      // Written by the master admin who asked.
      expect(parameters[4]).toBe(ADMIN_ID.toString());
      expect(parameters[5]).toBe("MasterAdmin");
    }

    // What follows: the probe, and every monitor it was added to, once.
    expect(followUp).toHaveBeenCalledTimes(1);
    const followed: {
      probeId: ObjectID;
      addedMonitorIds: Array<ObjectID>;
    } = followUp.mock.calls[0]![0];
    expect(followed.probeId.toString()).toBe(PROBE_ID.toString());
    expect(
      followed.addedMonitorIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([1, 2, 3, 4, 5, 6, 7].map(monitorId));
  });

  test("a batch exactly full is followed by one more, which finds none", async () => {
    const answers: Array<Array<{ monitorId: string }>> = [added(1, 2), []];
    const runQuery: QueryRunner = jest.fn(async () => {
      return answers.shift() || [];
    });

    expect(
      await GlobalProbeAddToMonitors.add({
        probeId: PROBE_ID,
        runQuery: runQuery,
        batchSize: 2,
      }),
    ).toEqual({ addedMonitorCount: 2 });
    expect(runQuery).toHaveBeenCalledTimes(2);
    // Nobody named: the rows say no one.
    expect(runQuery.mock.calls[0]![1][4]).toBeNull();
  });

  test("adds ADD_BATCH_SIZE monitors a statement unless told otherwise", async () => {
    const runQuery: QueryRunner = jest.fn(async () => {
      return [];
    });

    await GlobalProbeAddToMonitors.add({
      probeId: PROBE_ID,
      runQuery: runQuery,
    });

    expect(ADD_BATCH_SIZE).toBe(500);
    expect(runQuery.mock.calls[0]![1][2]).toBe(ADD_BATCH_SIZE);
  });

  test("adding again, with every monitor on it already, adds nothing and follows up nothing", async () => {
    const runQuery: QueryRunner = jest.fn(async () => {
      return [];
    });

    expect(
      await GlobalProbeAddToMonitors.add({
        probeId: PROBE_ID,
        runQuery: runQuery,
      }),
    ).toEqual({ addedMonitorCount: 0 });
    expect(runQuery).toHaveBeenCalledTimes(1);
    expect(followUp).not.toHaveBeenCalled();
  });

  test("a batch that fails stops the rest and is said, and what the batches before it added is still followed up", async () => {
    const runQuery: QueryRunner = jest
      .fn<(sql: string, parameters: Array<unknown>) => Promise<unknown>>()
      .mockResolvedValueOnce(added(1, 2))
      .mockRejectedValueOnce(new Error("the database went away"));

    await expect(
      GlobalProbeAddToMonitors.add({
        probeId: PROBE_ID,
        runQuery: runQuery,
        batchSize: 2,
      }),
    ).rejects.toThrow("the database went away");

    expect(runQuery).toHaveBeenCalledTimes(2);
    expect(followUp).toHaveBeenCalledTimes(1);
    expect(
      followUp.mock.calls[0]![0].addedMonitorIds.map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([monitorId(1), monitorId(2)]);
  });

  test.each([
    [
      "a project's own probe",
      probe({ isGlobalProbe: false, projectId: PROJECT_ID }),
    ],
    [
      "a probe marked global that a project owns",
      probe({ isGlobalProbe: true, projectId: PROJECT_ID }),
    ],
    ["a probe that is not there", null],
  ])(
    "refuses %s, before it counts or writes anything",
    async (_label: string, found: Probe | null) => {
      findOneById.mockResolvedValue(found);
      const runQuery: QueryRunner = jest.fn(async () => {
        return [];
      });

      const refusal: BadDataException = new BadDataException(
        "Only a global probe can be added to the monitors of every project.",
      );

      await expect(
        GlobalProbeAddToMonitors.count({
          probeId: PROBE_ID,
          runQuery: runQuery,
        }),
      ).rejects.toThrow(refusal);
      await expect(
        GlobalProbeAddToMonitors.add({
          probeId: PROBE_ID,
          runQuery: runQuery,
        }),
      ).rejects.toThrow(refusal);

      expect(runQuery).not.toHaveBeenCalled();
      expect(followUp).not.toHaveBeenCalled();
    },
  );
});

describe("GlobalProbeAddToMonitors's answers, read", () => {
  test("the monitors a statement added the probe to, once each", () => {
    expect(
      GlobalProbeAddToMonitors.readMonitorIds([
        { monitorId: monitorId(1) },
        { monitorId: monitorId(1).toUpperCase() },
        { monitorId: monitorId(2) },
      ]).map((id: ObjectID) => {
        return id.toString();
      }),
    ).toEqual([monitorId(1), monitorId(2)]);
  });

  test.each([
    ["nothing", undefined],
    ["no row", []],
    ["rows that name no monitor", [{}, null, { monitorId: 42 }]],
    ["an id that is not one", [{ monitorId: "not-an-id" }]],
    ["a row that is not a list", { monitorId: monitorId(1) }],
  ])("reads %s as no monitor", (_label: string, raw: unknown) => {
    expect(GlobalProbeAddToMonitors.readMonitorIds(raw)).toEqual([]);
  });

  test.each([
    ["a count", [{ monitorCount: 12 }], 12],
    ["a count as text, as Postgres may send it", [{ monitorCount: "12" }], 12],
    ["no row", [], 0],
    ["nothing", undefined, 0],
    ["a negative count", [{ monitorCount: -1 }], 0],
    ["a count that is not a number", [{ monitorCount: "many" }], 0],
  ])(
    "reads %s as a whole count, never below 0",
    (_label: string, raw: unknown, expected: number) => {
      expect(GlobalProbeAddToMonitors.readCount(raw)).toBe(expected);
    },
  );
});

describe("GlobalProbeAddToMonitors.followUp", () => {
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

  const ADDED: Array<ObjectID> = [new ObjectID(monitorId(1))];

  test("tells the probe its monitors are due, works their flags out again, and their network devices", async () => {
    await GlobalProbeAddToMonitors.followUp({
      probeId: PROBE_ID,
      addedMonitorIds: ADDED,
    });

    expect(markProbesPending).toHaveBeenCalledWith([PROBE_ID]);
    expect(refreshProbeStatus).toHaveBeenCalledWith(PROBE_ID);
    expect(followProbesOf).toHaveBeenCalledWith(ADDED);
    expect(loggedError).not.toHaveBeenCalled();
  });

  test("never fails what it follows: each step that fails is logged, and the next still runs", async () => {
    refreshProbeStatus.mockRejectedValue(new Error("database went away"));
    followProbesOf.mockRejectedValue(new Error("valkey went away"));

    await expect(
      GlobalProbeAddToMonitors.followUp({
        probeId: PROBE_ID,
        addedMonitorIds: ADDED,
      }),
    ).resolves.toBeUndefined();

    expect(followProbesOf).toHaveBeenCalledWith(ADDED);
    expect(loggedError).toHaveBeenCalled();
  });
});
