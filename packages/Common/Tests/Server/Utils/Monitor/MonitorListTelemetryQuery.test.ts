import MonitorProbeService from "../../../../Server/Services/MonitorProbeService";
import SelectPermission from "../../../../Server/Types/Database/Permissions/SelectPermission";
import MonitorListTelemetryQuery from "../../../../Server/Utils/Monitor/MonitorListTelemetryQuery";
import MonitorRecordEvidence from "../../../../Server/Utils/Monitor/MonitorRecordEvidence";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MonitorProbe from "../../../../Models/DatabaseModels/MonitorProbe";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import Dictionary from "../../../../Types/Dictionary";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../../Types/JSON";
import { MonitorRowTelemetry } from "../../../../Types/Monitor/MonitorListTelemetry";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../../Types/Permission";
import UserType from "../../../../Types/UserType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * THE MONITOR LIST'S "LAST CHECKED" AND "RESPONSE TIME", READ WITHOUT THE
 * CHECKS' RESPONSES (#12427).
 *
 * The rows are read as the list read them, but for lastMonitoringLog; of
 * that column, a query reads each step's monitoredAt and responseTimeInMs
 * alone. A fake MonitorProbeService stands in for both reads here (the SQL
 * itself runs on Postgres in MonitorListTelemetryPostgres). Held here:
 * what is read and with whose props, how each monitor's values are worked
 * out from it, and the two facts the shortcut rests on - lastMonitoringLog
 * is read by whoever reads lastPingAt, and redaction never changes the two
 * fields.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12427000-0000-4000-8000-000000000001",
);
const MONITOR_A: ObjectID = new ObjectID(
  "12427000-0000-4000-8000-0000000000a1",
);
const MONITOR_B: ObjectID = new ObjectID(
  "12427000-0000-4000-8000-0000000000b2",
);
const MONITOR_C: ObjectID = new ObjectID(
  "12427000-0000-4000-8000-0000000000c3",
);

const T0: number = Date.parse("2026-12-03T10:00:00.000Z");

function at(offsetSeconds: number): Date {
  return new Date(T0 + offsetSeconds * 1000);
}

function memberProps(
  permissions: Array<Permission>,
): DatabaseCommonInteractionProps {
  const grants: Array<UserPermission> = permissions.map(
    (permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        isBlockPermission: false,
      };
    },
  );

  const permissionMap: Dictionary<UserTenantAccessPermission> = {};
  permissionMap[PROJECT_ID.toString()] = {
    _type: "UserTenantAccessPermission",
    projectId: PROJECT_ID,
    permissions: grants,
  };

  return {
    tenantId: PROJECT_ID,
    userId: new ObjectID("12427000-0000-4000-8000-0000000000ee"),
    userType: UserType.User,
    userTenantAccessPermission: permissionMap,
  };
}

function probeRow(data: {
  id: string;
  monitorId: ObjectID;
  isEnabled?: boolean;
  lastPingAt?: Date | null;
}): MonitorProbe {
  return Object.assign(new MonitorProbe(), {
    _id: data.id,
    monitorId: data.monitorId,
    isEnabled: data.isEnabled ?? true,
    lastPingAt: data.lastPingAt ?? null,
  });
}

interface LastChecksRow {
  monitorProbeId: string;
  lastChecks: JSONObject | null;
}

const reads: {
  findBy: Array<Record<string, unknown>>;
  sql: Array<{ sql: string; params: Array<unknown> }>;
  rows: Array<MonitorProbe>;
  lastChecks: Array<LastChecksRow>;
} = { findBy: [], sql: [], rows: [], lastChecks: [] };

beforeEach(() => {
  reads.findBy = [];
  reads.sql = [];
  reads.rows = [];
  reads.lastChecks = [];

  jest.spyOn(MonitorProbeService, "findBy").mockImplementation((async (
    args: Record<string, unknown>,
  ): Promise<Array<MonitorProbe>> => {
    reads.findBy.push(args);
    return reads.rows;
  }) as never);

  jest.spyOn(MonitorProbeService, "getRepository").mockReturnValue({
    manager: {
      query: async (
        sql: string,
        params: Array<unknown>,
      ): Promise<Array<LastChecksRow>> => {
        reads.sql.push({ sql, params });
        return reads.lastChecks;
      },
    },
  } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MonitorListTelemetryQuery.getTelemetry", () => {
  test("reads the rows as the list read them - with the caller's props, by project and monitor, newest first, up to the list's limit - but for lastMonitoringLog", async () => {
    const props: DatabaseCommonInteractionProps = memberProps([
      Permission.ProjectMember,
    ]);
    reads.rows = [
      probeRow({ id: ObjectID.generate().toString(), monitorId: MONITOR_A }),
    ];

    await MonitorListTelemetryQuery.getTelemetry({
      projectId: PROJECT_ID,
      monitorIds: [MONITOR_A, MONITOR_B],
      props,
    });

    expect(reads.findBy).toHaveLength(1);
    const findBy: Record<string, unknown> = reads.findBy[0]!;

    expect(findBy["props"]).toBe(props);
    expect(findBy["query"]).toEqual({
      projectId: PROJECT_ID,
      monitorId: new Includes([MONITOR_A, MONITOR_B]),
    });
    expect(findBy["select"]).toEqual({
      _id: true,
      monitorId: true,
      isEnabled: true,
      lastPingAt: true,
    });
    expect(findBy["limit"]).toBe(LIMIT_PER_PROJECT);
    expect(findBy["skip"]).toBe(0);
    // No order of its own: the default, newest first, as the list's read had.
    expect(findBy["sort"]).toBeUndefined();
  });

  test("asks Postgres for those rows' checks alone: by their ids, in the project, a Synthetic monitor's left unread", async () => {
    const first: string = ObjectID.generate().toString();
    const second: string = ObjectID.generate().toString();
    reads.rows = [
      probeRow({ id: first, monitorId: MONITOR_A }),
      probeRow({ id: second, monitorId: MONITOR_B }),
    ];

    await MonitorListTelemetryQuery.getTelemetry({
      projectId: PROJECT_ID,
      monitorIds: [MONITOR_A, MONITOR_B],
      props: memberProps([Permission.ProjectMember]),
    });

    expect(reads.sql).toHaveLength(1);
    expect(reads.sql[0]!.params).toEqual([
      [first, second],
      PROJECT_ID.toString(),
      MonitorType.SyntheticMonitor,
    ]);

    const sql: string = reads.sql[0]!.sql;
    // Each step's two fields, and no other part of the column.
    expect(sql).toContain(`'monitoredAt', step.value -> 'monitoredAt'`);
    expect(sql).toContain(
      `'responseTimeInMs', step.value -> 'responseTimeInMs'`,
    );
    expect(sql.split(`mp."lastMonitoringLog"`)).toHaveLength(3);
    expect(sql).toContain(`WHEN m."monitorType" = $3 THEN NULL`);

    /*
     * The two fields kept beside the log (lastCheckTimes, #12493) are read
     * first; the log only for a row without them, and Postgres evaluates a
     * CASE's branches in order.
     */
    expect(sql).toContain(
      `WHEN jsonb_typeof(mp."lastCheckTimes") = 'object' THEN mp."lastCheckTimes"`,
    );
    expect(sql.indexOf(`mp."lastCheckTimes"`)).toBeLessThan(
      sql.indexOf(`mp."lastMonitoringLog"`),
    );
    expect(sql.indexOf(`WHEN m."monitorType" = $3 THEN NULL`)).toBeLessThan(
      sql.indexOf(`mp."lastCheckTimes"`),
    );
  });

  test("works each monitor's values out from its rows, in the order they were read, each check read as the browser read it", async () => {
    const same: string = at(60).toISOString();
    const a1: string = ObjectID.generate().toString();
    const a2: string = ObjectID.generate().toString();
    const b1: string = ObjectID.generate().toString();
    const c1: string = ObjectID.generate().toString();

    reads.rows = [
      probeRow({ id: a1, monitorId: MONITOR_A, lastPingAt: at(0) }),
      probeRow({ id: b1, monitorId: MONITOR_B, lastPingAt: at(10) }),
      probeRow({ id: a2, monitorId: MONITOR_A, lastPingAt: at(5) }),
      // A Synthetic monitor's row: Postgres gives no checks for it.
      probeRow({ id: c1, monitorId: MONITOR_C, lastPingAt: at(42) }),
    ];

    // Postgres answers in an order of its own.
    reads.lastChecks = [
      {
        monitorProbeId: a2.toUpperCase(),
        lastChecks: {
          step: { monitoredAt: same, responseTimeInMs: 2 },
        },
      },
      {
        monitorProbeId: b1,
        lastChecks: {
          step: {
            monitoredAt: { _type: "DateTime", value: at(90).toISOString() },
            responseTimeInMs: null,
          },
          other: { monitoredAt: null, responseTimeInMs: 33 },
        },
      },
      {
        monitorProbeId: a1,
        lastChecks: {
          step: { monitoredAt: same, responseTimeInMs: 1 },
        },
      },
      { monitorProbeId: c1, lastChecks: null },
    ];

    const telemetry: Map<string, MonitorRowTelemetry> =
      await MonitorListTelemetryQuery.getTelemetry({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_A, MONITOR_B, MONITOR_C],
        props: memberProps([Permission.ProjectMember]),
      });

    expect(Array.from(telemetry.keys())).toEqual([
      MONITOR_A.toString(),
      MONITOR_B.toString(),
      MONITOR_C.toString(),
    ]);

    // Checks at the same moment: the row read later (a2) wins, as in the list.
    expect(telemetry.get(MONITOR_A.toString())).toEqual({
      lastCheckedAt: at(60),
      responseTimeInMs: 2,
    });
    // A typed date is its date; a check with no time of its own is at the ping.
    expect(telemetry.get(MONITOR_B.toString())).toEqual({
      lastCheckedAt: at(90),
      responseTimeInMs: 33,
    });
    expect(telemetry.get(MONITOR_C.toString())).toEqual({
      lastCheckedAt: at(42),
      responseTimeInMs: null,
    });
  });

  test("nothing is read for no monitors, and no checks for no rows", async () => {
    expect(
      await MonitorListTelemetryQuery.getTelemetry({
        projectId: PROJECT_ID,
        monitorIds: [],
        props: memberProps([Permission.ProjectMember]),
      }),
    ).toEqual(new Map());
    expect(reads.findBy).toHaveLength(0);

    expect(
      await MonitorListTelemetryQuery.getTelemetry({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_A],
        props: memberProps([Permission.ProjectMember]),
      }),
    ).toEqual(new Map());
    expect(reads.findBy).toHaveLength(1);
    expect(reads.sql).toHaveLength(0);
  });

  test("lastMonitoringLog is checked as a column the caller may read, as the list's select checked it; root and server admins skip the check, as their reads do", async () => {
    const check: SpyInstance = jest.spyOn(
      SelectPermission,
      "checkSelectPermission",
    ) as unknown as SpyInstance;
    const member: DatabaseCommonInteractionProps = memberProps([
      Permission.MonitorViewer,
    ]);

    await MonitorListTelemetryQuery.getTelemetry({
      projectId: PROJECT_ID,
      monitorIds: [MONITOR_A],
      props: member,
    });

    expect(check).toHaveBeenCalledTimes(1);
    expect(check).toHaveBeenCalledWith(
      MonitorProbe,
      { lastMonitoringLog: true },
      member,
    );

    for (const props of [
      { isRoot: true },
      { ...member, isMasterAdmin: true, userType: UserType.MasterAdmin },
    ] as Array<DatabaseCommonInteractionProps>) {
      check.mockClear();

      await MonitorListTelemetryQuery.getTelemetry({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_A],
        props,
      });

      expect(check).not.toHaveBeenCalled();
    }
  });

  test("a caller who may not read lastMonitoringLog is refused before anything is read, as the list's read was", async () => {
    await expect(
      MonitorListTelemetryQuery.getTelemetry({
        projectId: PROJECT_ID,
        monitorIds: [MONITOR_A],
        props: memberProps([Permission.ReadProjectIncident]),
      }),
    ).rejects.toThrow(NotAuthorizedException);

    expect(reads.findBy).toHaveLength(0);
    expect(reads.sql).toHaveLength(0);
  });
});

describe("what reading the two fields alone rests on", () => {
  test("lastMonitoringLog is read by exactly who reads lastPingAt, so a row read with one is a row its caller may read the other of", () => {
    const model: MonitorProbe = new MonitorProbe();
    const readersOf: (column: string) => Array<Permission> = (
      column: string,
    ): Array<Permission> => {
      return [...(model.getColumnAccessControlFor(column)?.read || [])].sort();
    };

    expect(readersOf("lastMonitoringLog").length).toBeGreaterThan(0);
    expect(readersOf("lastMonitoringLog")).toEqual(readersOf("lastPingAt"));
  });

  test("redacting a probe's checks for a reader never changes a step's monitoredAt or responseTimeInMs", () => {
    const stepId: string = ObjectID.generate().toString();
    const lastChecks: JSONObject = {
      [stepId]: {
        isOnline: true,
        monitoredAt: at(30).toISOString(),
        responseTimeInMs: 245.5,
        responseCode: 200,
        responseHeaders: {
          authorization: "Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.abc",
          "set-cookie": "session=s3cr3t",
        },
        responseBody:
          '{"token":"ghp_0123456789abcdefghijklmnopqrstuvwxyz","email":"a@b.co","card":"4111 1111 1111 1111"}',
        requestBody: "password=hunter2",
        monitorDestination: "https://user:pass@example.com/health?api_key=k",
      },
      typed: {
        monitoredAt: { _type: "DateTime", value: at(60).toISOString() },
        responseTimeInMs: 0,
      },
      bare: { responseTimeInMs: 12 },
    };

    for (const monitor of [
      undefined,
      Object.assign(new Monitor(), { keepResponseContent: true }),
      Object.assign(new Monitor(), { keepResponseContent: false }),
    ]) {
      const redacted: JSONObject = MonitorRecordEvidence.redactLastChecks({
        lastChecks: JSON.parse(JSON.stringify(lastChecks)) as JSONObject,
        monitor,
      });

      expect(Object.keys(redacted)).toEqual(Object.keys(lastChecks));

      for (const step of Object.keys(lastChecks)) {
        for (const field of ["monitoredAt", "responseTimeInMs"]) {
          expect((redacted[step] as JSONObject)[field]).toEqual(
            (lastChecks[step] as JSONObject)[field],
          );
        }
      }
    }
  });
});
