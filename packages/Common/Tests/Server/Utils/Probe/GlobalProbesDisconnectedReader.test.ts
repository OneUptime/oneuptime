import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import ProbeService from "../../../../Server/Services/ProbeService";
import GlobalProbesDisconnectedReader, {
  GLOBAL_PROBES_DISCONNECTED_STATEMENT,
  GlobalProbesDisconnectedQueryRunner,
} from "../../../../Server/Utils/Probe/GlobalProbesDisconnectedReader";
import Probe, {
  ProbeConnectionStatus,
} from "../../../../Models/DatabaseModels/Probe";
import ObjectID from "../../../../Types/ObjectID";
import { GlobalProbesDisconnected } from "../../../../Types/Probe/GlobalProbesDisconnected";

/*
 * WHICH GLOBAL PROBES STOPPED REPORTING, AND WHAT THEY LEAVE OF THEIR
 * MONITORS (#12953).
 *
 * Every global probe is read; for those Disconnected that reported once,
 * one statement counts their monitors and those no other Connected probe
 * checks. One that never reported has not stopped, and a row left behind -
 * no monitor, silent for more than 30 days - is left out. The database is
 * stood in for here; the statement was run against PostgreSQL by hand.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const DAY: number = 24 * 60 * 60 * 1000;

const PROBE_1: string = "11111111-1111-4111-8111-111111111111";
const PROBE_2: string = "22222222-2222-4222-8222-222222222222";
const PROBE_3: string = "33333333-3333-4333-8333-333333333333";
const PROBE_4: string = "44444444-4444-4444-8444-444444444444";

const probe: (data: {
  id: string;
  name: string;
  connectionStatus?: ProbeConnectionStatus | undefined;
  lastAlive?: Date | undefined;
}) => Probe = (data: {
  id: string;
  name: string;
  connectionStatus?: ProbeConnectionStatus | undefined;
  lastAlive?: Date | undefined;
}): Probe => {
  const row: Probe = new Probe();
  row.id = new ObjectID(data.id);
  row.name = data.name;

  if (data.connectionStatus) {
    row.connectionStatus = data.connectionStatus;
  }

  if (data.lastAlive) {
    row.lastAlive = data.lastAlive;
  }

  return row;
};

const PROBE_1_CONNECTED: Probe = probe({
  id: PROBE_1,
  name: "Probe-1",
  connectionStatus: ProbeConnectionStatus.Connected,
  lastAlive: NOW,
});

const PROBE_2_STOPPED: Probe = probe({
  id: PROBE_2,
  name: "Probe-2",
  connectionStatus: ProbeConnectionStatus.Disconnected,
  lastAlive: new Date(NOW.getTime() - 6 * 60 * 1000),
});

interface Ran {
  sql: string;
  parameters: Array<unknown>;
}

let ran: Array<Ran> = [];

const answering: (rows: unknown) => GlobalProbesDisconnectedQueryRunner = (
  rows: unknown,
): GlobalProbesDisconnectedQueryRunner => {
  return async (sql: string, parameters: Array<unknown>): Promise<unknown> => {
    ran.push({ sql, parameters });
    return rows;
  };
};

let findBy: SpyInstance<typeof ProbeService.findBy>;

beforeEach(() => {
  ran = [];
  findBy = jest.spyOn(ProbeService, "findBy").mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GlobalProbesDisconnectedReader.read", () => {
  test("every global probe, as OneUptime, with whether it is Connected and when it last reported", async () => {
    findBy.mockResolvedValue([PROBE_1_CONNECTED, PROBE_2_STOPPED]);

    const read: GlobalProbesDisconnected =
      await GlobalProbesDisconnectedReader.read({
        now: NOW,
        runQuery: answering([
          { probeId: PROBE_2.toUpperCase(), monitors: 15, unchecked: "12" },
        ]),
      });

    expect(findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: { isGlobalProbe: true },
        select: {
          _id: true,
          name: true,
          connectionStatus: true,
          lastAlive: true,
        },
        props: { isRoot: true },
      }),
    );
    expect(read).toEqual({
      disconnected: [
        {
          id: PROBE_2,
          name: "Probe-2",
          lastAlive: "2026-12-04T11:54:00.000Z",
          monitors: 15,
          unchecked: 12,
        },
      ],
      reporting: [{ id: PROBE_1, name: "Probe-1" }],
    });

    // One statement, for the probe that stopped, by the probes' own rule.
    expect(ran).toHaveLength(1);
    expect(ran[0]!.sql).toBe(GLOBAL_PROBES_DISCONNECTED_STATEMENT);
    expect(ran[0]!.parameters).toEqual([
      [PROBE_2],
      ProbeConnectionStatus.Connected,
      ["active", "trialing", "past_due"],
    ]);
  });
});

describe("GlobalProbesDisconnectedReader.fromProbes", () => {
  test("all Connected: no statement is run", async () => {
    expect(
      await GlobalProbesDisconnectedReader.fromProbes({
        probes: [PROBE_1_CONNECTED],
        now: NOW,
        runQuery: answering([]),
      }),
    ).toEqual({
      disconnected: [],
      reporting: [{ id: PROBE_1, name: "Probe-1" }],
    });
    expect(ran).toEqual([]);
  });

  test("one that never reported has not stopped: nobody started it yet", async () => {
    const read: GlobalProbesDisconnected =
      await GlobalProbesDisconnectedReader.fromProbes({
        probes: [
          PROBE_1_CONNECTED,
          probe({
            id: PROBE_3,
            name: "Probe-3",
            connectionStatus: ProbeConnectionStatus.Disconnected,
          }),
          // Not yet judged by Probe:UpdateConnectionStatus.
          probe({ id: PROBE_4, name: "Probe-4", lastAlive: NOW }),
        ],
        now: NOW,
        runQuery: answering([]),
      });

    expect(read.disconnected).toEqual([]);
    expect(read.reporting).toEqual([{ id: PROBE_1, name: "Probe-1" }]);
    expect(ran).toEqual([]);
  });

  test("one without monitors is kept for a month, then left out as a row left behind", async () => {
    const read: GlobalProbesDisconnected =
      await GlobalProbesDisconnectedReader.fromProbes({
        probes: [
          PROBE_1_CONNECTED,
          probe({
            id: PROBE_2,
            name: "Probe-2",
            connectionStatus: ProbeConnectionStatus.Disconnected,
            lastAlive: new Date(NOW.getTime() - 29 * DAY),
          }),
          probe({
            id: PROBE_3,
            name: "Probe-3 (old key)",
            connectionStatus: ProbeConnectionStatus.Disconnected,
            lastAlive: new Date(NOW.getTime() - 31 * DAY),
          }),
          probe({
            id: PROBE_4,
            name: "Probe-4",
            connectionStatus: ProbeConnectionStatus.Disconnected,
            lastAlive: new Date(NOW.getTime() - 90 * DAY),
          }),
        ],
        now: NOW,
        // Only Probe-4 still has a monitor.
        runQuery: answering([
          { probeId: PROBE_4, monitors: 1, unchecked: 1 },
        ]),
      });

    expect(
      read.disconnected.map(
        (stopped: { id: string; monitors: number }): string => {
          return `${stopped.id} ${stopped.monitors}`;
        },
      ),
    ).toEqual([`${PROBE_2} 0`, `${PROBE_4} 1`]);
  });

  test("a row the statement sends that does not read counts nothing", () => {
    expect(
      GlobalProbesDisconnectedReader.readCounts([
        { probeId: PROBE_2, monitors: "x", unchecked: -3 },
        { monitors: 4, unchecked: 4 },
        null,
      ]),
    ).toEqual(new Map([[PROBE_2, { monitors: 0, unchecked: 0 }]]));
    expect(GlobalProbesDisconnectedReader.readCounts(undefined)).toEqual(
      new Map(),
    );
  });

  test("never more unchecked than its monitors", async () => {
    const read: GlobalProbesDisconnected =
      await GlobalProbesDisconnectedReader.fromProbes({
        probes: [PROBE_1_CONNECTED, PROBE_2_STOPPED],
        now: NOW,
        runQuery: answering([{ probeId: PROBE_2, monitors: 2, unchecked: 5 }]),
      });

    expect(read.disconnected[0]!.unchecked).toBe(2);
  });
});

describe("the statement", () => {
  test("counts by the probes' own rule, and only another Connected probe's enabled rows", () => {
    for (const part of [
      'mp."probeId" = ANY($1::uuid[])',
      'mp."isEnabled" = true',
      'm."disableActiveMonitoring" = false',
      'p."deletedAt" IS NULL',
      'other_row."probeId" <> mp."probeId"',
      'other_row."isEnabled" = true',
      'other_probe."connectionStatus" = $2',
      "ANY($3::text[])",
      'GROUP BY "monitorsOfProbe"."probeId"',
    ]) {
      expect(GLOBAL_PROBES_DISCONNECTED_STATEMENT).toContain(part);
    }
  });
});
