import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import { getServedProjectSql } from "../../../../Server/Utils/DataSecurity/DataSecurityProbeClaim";
import logger from "../../../../Server/Utils/Logger";
import {
  SET_ASIDE_FOR_MINUTES,
  SET_ASIDE_SPREAD_IN_MINUTES,
} from "../../../../Server/Utils/Probe/ClaimSetAside";
import ProbePendingWorkHints from "../../../../Server/Utils/Probe/ProbePendingWorkHints";
import ProjectsServedAgain, {
  PROBE_WORK_TABLES,
  ProbeWorkTable,
  RESUME_DUE_WITHIN_MINUTES,
  SERVED_PROJECTS_STATEMENT,
  getResumeStatement,
} from "../../../../Server/Utils/Probe/ProjectsServedAgain";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "../../../../Types/Billing/SubscriptionStatus";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import { ProbePendingWorkFeature } from "../../../../Types/Probe/ProbePendingWork";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import { DataSource } from "typeorm";

/*
 * A project served again - unblocked, or its subscriptions active again -
 * has the probe work its probes' claims set aside while it was not served
 * made due now, and its probes told (#12697). Run on Postgres by
 * ProbeCollectionClaimSetAsidePostgres; ProjectsServedAgainWriters holds
 * every write of a project's serving columns to it.
 */

const WHITESPACE: RegExp = /\s+/g;

function flat(sql: string): string {
  return sql.replace(WHITESPACE, " ").trim();
}

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");

const SERVED_AGAIN: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000001",
);
const STILL_NOT_SERVED: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000002",
);
const SERVED_ALL_ALONG: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000003",
);

const PROBE_A: string = "b1000000-0000-4000-8000-00000000000a";
const PROBE_B: string = "b1000000-0000-4000-8000-00000000000b";

const INACTIVE_STATUSES: Array<SubscriptionStatus> = Object.values(
  SubscriptionStatus,
).filter((status: SubscriptionStatus): boolean => {
  return SubscriptionStatusUtil.isSubscriptionInactive(status);
});

interface Call {
  sql: string;
  parameters: Array<unknown>;
}

let calls: Array<Call>;
let servedNow: Set<string>;
// The probes each table's statement answers, by table.
let probesOf: Record<string, Array<string>>;
// Tables whose statement fails.
let failing: Set<string>;
let marked: Array<[string, ProbePendingWorkFeature]>;
let errors: Array<string>;

// The table a resume statement writes.
const UPDATED_TABLE: RegExp = /UPDATE "(\w+)"/;

function tableOf(sql: string): string {
  return UPDATED_TABLE.exec(sql)?.[1] || "";
}

beforeEach(() => {
  calls = [];
  servedNow = new Set([SERVED_AGAIN.toString(), SERVED_ALL_ALONG.toString()]);
  probesOf = {};
  failing = new Set();
  marked = [];
  errors = [];

  const query: (
    sql: string,
    parameters: Array<unknown>,
  ) => Promise<unknown> = async (
    sql: string,
    parameters: Array<unknown>,
  ): Promise<unknown> => {
    calls.push({ sql, parameters });

    if (sql === SERVED_PROJECTS_STATEMENT) {
      return (parameters[0] as Array<string>)
        .filter((id: string): boolean => {
          return servedNow.has(id);
        })
        .map((id: string): { id: string } => {
          return { id };
        });
    }

    const table: string = tableOf(sql);

    if (failing.has(table)) {
      throw new Error(`${table} is locked`);
    }

    return (probesOf[table] || []).map(
      (probeId: string): { probeId: string } => {
        return { probeId };
      },
    );
  };

  jest
    .spyOn(PostgresAppInstance, "getDataSource")
    .mockReturnValue({ query } as unknown as DataSource);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  jest
    .spyOn(ProbePendingWorkHints, "markPendingWithoutWaiting")
    .mockImplementation(
      (
        probeId: ObjectID | string | null | undefined,
        feature: ProbePendingWorkFeature,
      ): void => {
        marked.push([probeId ? probeId.toString() : "", feature]);
      },
    );
  jest.spyOn(logger, "error").mockImplementation(((message: unknown) => {
    errors.push(String(message));
  }) as never);
  jest.spyOn(logger, "info").mockImplementation((() => {
    return undefined;
  }) as never);
  jest.spyOn(logger, "debug").mockImplementation((() => {
    return undefined;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function resumeCalls(): Array<Call> {
  return calls.filter((call: Call): boolean => {
    return call.sql !== SERVED_PROJECTS_STATEMENT;
  });
}

describe("which writes may serve a project again", () => {
  test("unblocking may; blocking may not", () => {
    expect(ProjectsServedAgain.mayServeAgain({ isBlocked: false })).toBe(true);
    expect(ProjectsServedAgain.mayServeAgain({ isBlocked: true })).toBe(false);
  });

  test.each(SubscriptionStatusUtil.getActiveSubscriptionStatuses())(
    "a subscription status of %s may, in either column",
    (status: SubscriptionStatus) => {
      expect(
        ProjectsServedAgain.mayServeAgain({
          paymentProviderSubscriptionStatus: status,
        }),
      ).toBe(true);
      expect(
        ProjectsServedAgain.mayServeAgain({
          paymentProviderMeteredSubscriptionStatus: status,
        }),
      ).toBe(true);
    },
  );

  test("no status at all may: a project with no subscription is served", () => {
    expect(
      ProjectsServedAgain.mayServeAgain({
        paymentProviderSubscriptionStatus: null,
      }),
    ).toBe(true);
  });

  test.each(INACTIVE_STATUSES)(
    "a subscription status of %s may not",
    (status: SubscriptionStatus) => {
      expect(
        ProjectsServedAgain.mayServeAgain({
          paymentProviderSubscriptionStatus: status,
          paymentProviderMeteredSubscriptionStatus: status,
        }),
      ).toBe(false);
    },
  );

  test("one active status beside an inactive one may: the project's row decides", () => {
    expect(
      ProjectsServedAgain.mayServeAgain({
        paymentProviderSubscriptionStatus: SubscriptionStatus.Active,
        paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Unpaid,
      }),
    ).toBe(true);
  });

  test("a write of anything else may not", () => {
    expect(ProjectsServedAgain.mayServeAgain({ name: "Renamed" })).toBe(false);
    expect(
      ProjectsServedAgain.mayServeAgain({
        paymentProviderSubscriptionStatus: undefined,
      }),
    ).toBe(false);
    expect(ProjectsServedAgain.mayServeAgain(null)).toBe(false);
    expect(ProjectsServedAgain.mayServeAgain("isBlocked")).toBe(false);
  });
});

describe("reading which projects are served", () => {
  test("one read, by the rule every probe claim reads", async () => {
    const served: Set<string> | null = await ProjectsServedAgain.readServed([
      SERVED_AGAIN,
      STILL_NOT_SERVED,
      SERVED_AGAIN,
    ]);

    expect(served).toEqual(new Set([SERVED_AGAIN.toString()]));
    expect(calls).toEqual([
      {
        sql: SERVED_PROJECTS_STATEMENT,
        parameters: [
          [SERVED_AGAIN.toString(), STILL_NOT_SERVED.toString()],
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        ],
      },
    ]);
  });

  test("the rule is the claims' own (getServedProjectSql)", () => {
    expect(flat(SERVED_PROJECTS_STATEMENT)).toContain(
      `WHERE p."_id" = ANY($1::uuid[]) AND ${flat(getServedProjectSql("$2").join(" AND "))}`,
    );
  });

  test("no ids, no read", async () => {
    await expect(ProjectsServedAgain.readServed([])).resolves.toEqual(
      new Set(),
    );
    expect(calls).toEqual([]);
  });

  test("without a database, or when the read fails, it is not known: null", async () => {
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);

    await expect(
      ProjectsServedAgain.readServed([SERVED_AGAIN]),
    ).resolves.toBeNull();

    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
      query: async (): Promise<never> => {
        throw new Error("connection reset");
      },
    } as unknown as DataSource);

    await expect(
      ProjectsServedAgain.readServed([SERVED_AGAIN]),
    ).resolves.toBeNull();
    expect(errors.join("\n")).toContain("connection reset");
  });

  test("before a write that cannot serve a project again, nothing is read", async () => {
    await expect(
      ProjectsServedAgain.readServedBefore([SERVED_AGAIN], {
        isBlocked: true,
      }),
    ).resolves.toBeNull();
    await expect(
      ProjectsServedAgain.readServedBefore([SERVED_AGAIN], {
        paymentProviderSubscriptionStatus: SubscriptionStatus.Canceled,
      }),
    ).resolves.toBeNull();
    expect(calls).toEqual([]);

    await expect(
      ProjectsServedAgain.readServedBefore([SERVED_AGAIN], {
        isBlocked: false,
      }),
    ).resolves.toEqual(new Set([SERVED_AGAIN.toString()]));
  });
});

describe("resuming a project served again", () => {
  test("every table a probe's claim sets aside rows in, made due for the projects served again only", async () => {
    probesOf = {
      MonitorProbe: [PROBE_A, PROBE_B],
      VMwareVCenter: [PROBE_A],
      DataStore: [PROBE_B],
    };

    await ProjectsServedAgain.resume({
      projectIds: [SERVED_AGAIN, STILL_NOT_SERVED, SERVED_ALL_ALONG],
      servedBefore: new Set([SERVED_ALL_ALONG.toString()]),
    });

    // Only the two not served before are read again.
    expect(calls[0]).toEqual({
      sql: SERVED_PROJECTS_STATEMENT,
      parameters: [
        [SERVED_AGAIN.toString(), STILL_NOT_SERVED.toString()],
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      ],
    });

    expect(resumeCalls()).toEqual(
      PROBE_WORK_TABLES.map((table: ProbeWorkTable): Call => {
        return {
          sql: getResumeStatement(table),
          parameters: [
            [SERVED_AGAIN.toString()],
            NOW,
            new Date(NOW.getTime() + RESUME_DUE_WITHIN_MINUTES * 60 * 1000),
          ],
        };
      }),
    );

    // Each probe told of the work made due on it, once per kind of work.
    expect(marked).toEqual([
      [PROBE_A, ProbePendingWorkFeature.Monitors],
      [PROBE_B, ProbePendingWorkFeature.Monitors],
      [PROBE_A, ProbePendingWorkFeature.VMware],
      [PROBE_B, ProbePendingWorkFeature.DataObservability],
      [PROBE_B, ProbePendingWorkFeature.DataSecurity],
    ]);
  });

  test("a move between two served states makes nothing due", async () => {
    await ProjectsServedAgain.resume({
      projectIds: [SERVED_ALL_ALONG],
      servedBefore: new Set([SERVED_ALL_ALONG.toString()]),
    });

    expect(calls).toEqual([]);
    expect(marked).toEqual([]);
  });

  test("a project still not served makes nothing due", async () => {
    await ProjectsServedAgain.resume({
      projectIds: [STILL_NOT_SERVED],
      servedBefore: new Set(),
    });

    expect(resumeCalls()).toEqual([]);
    expect(marked).toEqual([]);
  });

  test("not knowing who was served before, nothing is made due", async () => {
    await ProjectsServedAgain.resume({
      projectIds: [SERVED_AGAIN],
      servedBefore: null,
    });

    expect(calls).toEqual([]);
  });

  test("a table that fails is logged, and the others are still made due: it never throws", async () => {
    failing = new Set(["MonitorProbe"]);
    probesOf = { NetworkDevice: [PROBE_A] };

    await expect(
      ProjectsServedAgain.resume({
        projectIds: [SERVED_AGAIN],
        servedBefore: new Set(),
      }),
    ).resolves.toBeUndefined();

    expect(resumeCalls()).toHaveLength(PROBE_WORK_TABLES.length);
    expect(errors.join("\n")).toContain("MonitorProbe");
    expect(marked).toEqual([[PROBE_A, ProbePendingWorkFeature.NetworkDevices]]);
  });

  test("without a database it does nothing, and never throws", async () => {
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);

    await expect(
      ProjectsServedAgain.resume({
        projectIds: [SERVED_AGAIN],
        servedBefore: new Set(),
      }),
    ).resolves.toBeUndefined();
    expect(marked).toEqual([]);
  });
});

describe("the statement that makes a table's rows due", () => {
  test("only the due times a set-aside may have moved: those due by its furthest, and a minute more", () => {
    expect(RESUME_DUE_WITHIN_MINUTES).toBe(
      SET_ASIDE_FOR_MINUTES + SET_ASIDE_SPREAD_IN_MINUTES + 1,
    );
  });

  test("a monitor probe switched on, of the projects, due by then or never given a time: now, unless due already", () => {
    expect(flat(getResumeStatement(PROBE_WORK_TABLES[0]!))).toBe(
      flat(`
        WITH "madeDue" AS (
          UPDATE "MonitorProbe"
          SET "nextPingAt" = CASE WHEN "nextPingAt" > $3::timestamptz THEN "nextPingAt" ELSE LEAST(COALESCE("nextPingAt", $2::timestamptz), $2::timestamptz) END
          WHERE "projectId" = ANY($1::uuid[])
            AND "deletedAt" IS NULL
            AND "probeId" IS NOT NULL
            AND "isEnabled" = true
            AND (
              "nextPingAt" IS NULL OR "nextPingAt" <= $3::timestamptz
            )
          RETURNING "probeId"
        )
        SELECT DISTINCT md."probeId"::text AS "probeId"
        FROM "madeDue" md
        WHERE md."probeId" IS NOT NULL
      `),
    );
  });

  test("a store's two kinds of work, each moved only if it is due by then; a store no probe scans is the workers'", () => {
    const sql: string = flat(
      getResumeStatement(
        PROBE_WORK_TABLES.find((table: ProbeWorkTable): boolean => {
          return table.table === "DataStore";
        })!,
      ),
    );

    for (const column of ["nextTableHealthCollectionAt", "nextContentScanAt"]) {
      expect(sql).toContain(
        `"${column}" = CASE WHEN "${column}" > $3::timestamptz THEN "${column}" ELSE LEAST(COALESCE("${column}", $2::timestamptz), $2::timestamptz) END`,
      );
    }

    expect(sql).toContain(`AND "scanProbeId" IS NOT NULL`);
    expect(sql).toContain(
      `( "nextTableHealthCollectionAt" IS NULL OR "nextTableHealthCollectionAt" <= $3::timestamptz OR "nextContentScanAt" IS NULL OR "nextContentScanAt" <= $3::timestamptz )`,
    );
    expect(sql).toContain(`RETURNING "scanProbeId"`);
  });

  test("an OpenStack check that names no probe runs from its cloud's, and that probe is told", () => {
    const sql: string = flat(
      getResumeStatement(
        PROBE_WORK_TABLES.find((table: ProbeWorkTable): boolean => {
          return table.table === "OpenStackCloudCheck";
        })!,
      ),
    );

    expect(sql).toContain(
      `"probeId" IS NOT NULL OR "openStackCloudId" IN ( SELECT c."_id" FROM "OpenStackCloud" c WHERE c."projectId" = ANY($1::uuid[]) AND c."collectionProbeId" IS NOT NULL )`,
    );
    expect(sql).toContain(`RETURNING "probeId", "openStackCloudId"`);
    expect(sql).toContain(
      `SELECT DISTINCT COALESCE(md."probeId", parent."collectionProbeId")::text AS "probeId" FROM "madeDue" md LEFT JOIN "OpenStackCloud" parent ON parent."_id" = md."openStackCloudId" WHERE COALESCE(md."probeId", parent."collectionProbeId") IS NOT NULL`,
    );
  });
});

/*
 * A probe feature whose claim sets rows aside, and that is not here, would
 * have a project served again wait out its set-aside, as every one did
 * before #12697.
 */
describe("every table a probe's claim sets rows aside in is resumed", () => {
  const SERVER_ROOT: string = path.resolve(
    __dirname,
    "..",
    "..",
    "..",
    "..",
    "Server",
  );

  function serverFiles(directory: string): Array<string> {
    return fs
      .readdirSync(directory, { withFileTypes: true })
      .flatMap((entry: fs.Dirent): Array<string> => {
        const file: string = path.join(directory, entry.name);

        if (entry.isDirectory()) {
          return entry.name === "node_modules" ? [] : serverFiles(file);
        }

        return entry.name.endsWith(".ts") ? [file] : [];
      });
  }

  const SET_ASIDE_CALL: RegExp =
    /getClaimSetAsideStatement\(\{\s*table: "(\w+)",\s*alias: "\w+",\s*dueColumn: ([^,]+),/g;

  function tableNamed(name: string): ProbeWorkTable | undefined {
    return PROBE_WORK_TABLES.find((table: ProbeWorkTable): boolean => {
      return table.table === name;
    });
  }

  test("each claim's set-aside, by its table and due column", () => {
    const found: Array<{ table: string; dueColumn: string }> = [];

    for (const file of serverFiles(SERVER_ROOT)) {
      for (const match of fs
        .readFileSync(file, "utf8")
        .matchAll(SET_ASIDE_CALL)) {
        found.push({ table: match[1]!, dueColumn: match[2]!.trim() });
      }
    }

    // XCP-ng, OpenStack clouds and checks, vCenters, storage arrays, and stores twice.
    expect(found.length).toBeGreaterThanOrEqual(7);

    for (const setAside of found) {
      const table: ProbeWorkTable | undefined = tableNamed(setAside.table);

      expect(table).toBeDefined();

      // A due column chosen by the kind of check: both kinds are resumed.
      const dueColumns: Array<string> = setAside.dueColumn.startsWith('"')
        ? [JSON.parse(setAside.dueColumn) as string]
        : ["nextApiCheckAt", "nextLifecycleCheckAt"];

      for (const dueColumn of dueColumns) {
        expect(table!.dueColumns).toContain(dueColumn);
      }
    }
  });

  test("and the monitors' and network devices' own", () => {
    const monitorProbes: string = fs.readFileSync(
      path.join(SERVER_ROOT, "Services", "MonitorProbeService.ts"),
      "utf8",
    );
    const devices: string = fs.readFileSync(
      path.join(SERVER_ROOT, "Services", "NetworkDeviceService.ts"),
      "utf8",
    );

    expect(monitorProbes).toContain("public async setAsideUnprobeable(");
    expect(devices).toContain("public async setAsideUnpollable(");
    expect(tableNamed("MonitorProbe")?.dueColumns).toEqual(["nextPingAt"]);
    expect(tableNamed("NetworkDevice")?.dueColumns).toEqual(["nextPollAt"]);
  });

  test("an OpenStack check's due column is one of its two kinds", () => {
    expect(
      fs.readFileSync(
        path.join(SERVER_ROOT, "Utils", "OpenStack", "OpenStackCheckStore.ts"),
        "utf8",
      ),
    ).toContain(
      `return kind === "api" ? "nextApiCheckAt" : "nextLifecycleCheckAt";`,
    );
  });
});
