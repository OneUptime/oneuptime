import CloudResourceInstance from "../../../../Models/DatabaseModels/CloudResourceInstance";
import DockerHost from "../../../../Models/DatabaseModels/DockerHost";
import PodmanHost from "../../../../Models/DatabaseModels/PodmanHost";
import ServerlessFunctionInstance from "../../../../Models/DatabaseModels/ServerlessFunctionInstance";
import CloudResourceInstanceService from "../../../../Server/Services/CloudResourceInstanceService";
import DockerResourceService from "../../../../Server/Services/DockerResourceService";
import PodmanResourceService from "../../../../Server/Services/PodmanResourceService";
import ServerlessFunctionInstanceService from "../../../../Server/Services/ServerlessFunctionInstanceService";
import {
  DOCKER_INVENTORY_TABLES,
  HostStaleCutoff,
  HostSweepStatement,
  PODMAN_INVENTORY_TABLES,
  getContainerCountsOfHostsStatement,
  getStaleRowsOfHostsStatement,
  readAffectedRowCount,
  readDeletedPerHost,
} from "../../../../Server/Utils/Database/HostInventorySweep";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";

/*
 * The stale-cleanup statements for a page of parents (#12362): Docker and
 * Podman hosts' stale rows and container counts, and serverless functions'
 * and cloud environments' stale instances, one statement a page instead of
 * one or three a parent.
 * Pinned here with the query mocked: the statement each method sends, its
 * parameters (two arrays, whatever the page's size), what it reads back,
 * and that an empty page sends nothing. That the statements do what they
 * say on Postgres is pinned in App's DockerHostReRegisterPostgres.
 *
 * The statements go around the ORM, so what they write must not need it:
 * neither host table nor either instance table sends realtime events or
 * runs workflows, the instance tables keep no audit log, and the hosts'
 * audit log does not track the counters. That is pinned too, so a table
 * that starts to is a test that fails here.
 */

interface SentQuery {
  sql: string;
  params: Array<unknown>;
}

function mockQuery(
  service: { getRepository: () => unknown },
  answer: unknown,
): Array<SentQuery> {
  const sent: Array<SentQuery> = [];
  jest.spyOn(service, "getRepository").mockReturnValue({
    manager: {
      query: async (sql: string, params: Array<unknown>): Promise<unknown> => {
        sent.push({ sql, params });
        return answer;
      },
    },
  } as never);
  return sent;
}

function oneLine(sql: string): string {
  return sql.replace(/\s+/g, " ").trim();
}

const HOST_A: ObjectID = ObjectID.generate();
const HOST_B: ObjectID = ObjectID.generate();
const CUTOFF_A: Date = new Date("2026-12-03T09:43:00.000Z");
const CUTOFF_B: Date = new Date("2026-12-03T09:25:00.000Z");

const CUTOFFS: Array<HostStaleCutoff> = [
  { hostId: HOST_A, olderThan: CUTOFF_A },
  { hostId: HOST_B, olderThan: CUTOFF_B },
];

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the stale rows of a page of hosts", () => {
  test("are one DELETE of each host's rows last seen before its own cutoff, counted per host", () => {
    const statement: HostSweepStatement = getStaleRowsOfHostsStatement(
      DOCKER_INVENTORY_TABLES,
      CUTOFFS,
    );

    expect(oneLine(statement.sql)).toBe(
      oneLine(`WITH "swept" AS (
        DELETE FROM "DockerResource" AS r
        USING unnest($1::uuid[], $2::timestamptz[]) AS h("hostId", "olderThan")
        WHERE r."dockerHostId" = h."hostId"
          AND r."lastSeenAt" < h."olderThan"
        RETURNING r."dockerHostId" AS "hostId"
      )
      SELECT "hostId"::text AS "hostId", COUNT(*)::text AS "deleted"
      FROM "swept"
      GROUP BY "hostId"`),
    );
    expect(statement.params).toEqual([
      [HOST_A.toString(), HOST_B.toString()],
      [CUTOFF_A, CUTOFF_B],
    ]);
  });

  test("are two parameters for a page of 10,000 hosts", () => {
    const page: Array<HostStaleCutoff> = Array.from(
      { length: 10000 },
      (): HostStaleCutoff => {
        return { hostId: ObjectID.generate(), olderThan: CUTOFF_A };
      },
    );

    const statement: HostSweepStatement = getStaleRowsOfHostsStatement(
      DOCKER_INVENTORY_TABLES,
      page,
    );

    expect(statement.params).toHaveLength(2);
    expect(statement.params[0]).toHaveLength(10000);
    expect(statement.sql).not.toContain("$3");
  });

  test("name Podman's tables for Podman, and nothing else differs", () => {
    const docker: string = getStaleRowsOfHostsStatement(
      DOCKER_INVENTORY_TABLES,
      CUTOFFS,
    ).sql;
    const podman: string = getStaleRowsOfHostsStatement(
      PODMAN_INVENTORY_TABLES,
      CUTOFFS,
    ).sql;

    expect(podman).toContain('DELETE FROM "PodmanResource" AS r');
    expect(podman).toContain('r."podmanHostId" = h."hostId"');
    expect(
      podman
        .replace(/PodmanResource/g, "DockerResource")
        .replace(/podmanHostId/g, "dockerHostId"),
    ).toBe(docker);
  });
});

describe("the container counts of a page of hosts", () => {
  test("are one UPDATE that writes only the hosts whose counts moved, counting a host with no container as zero", () => {
    const statement: HostSweepStatement = getContainerCountsOfHostsStatement(
      DOCKER_INVENTORY_TABLES,
      [HOST_A, HOST_B],
    );
    const sql: string = oneLine(statement.sql);

    expect(sql).toContain('UPDATE "DockerHost" AS h SET');
    // A LEFT JOIN, so a host whose containers are all gone counts zero.
    expect(sql).toContain(
      'FROM "DockerHost" AS host LEFT JOIN "DockerResource" AS r',
    );
    expect(sql).toContain('ON r."dockerHostId" = host."_id"');
    // As getContainerCountsForHost counts one host: its own project's live containers.
    expect(sql).toContain('AND r."projectId" = host."projectId"');
    expect(sql).toContain("AND r.\"kind\" = 'Container'");
    expect(sql).toContain('AND r."deletedAt" IS NULL');
    expect(sql).toContain(
      'COUNT(r."_id") FILTER (WHERE LOWER(r."state") = \'running\')',
    );
    expect(sql).toContain(
      "COUNT(r.\"_id\") FILTER (WHERE LOWER(r.\"state\") IN ('exited', 'dead', 'created'))",
    );
    expect(sql).toContain(
      'COUNT(r."_id") FILTER (WHERE LOWER(r."state") = \'paused\')',
    );
    expect(sql).toContain('WHERE host."_id" = ANY($1::uuid[])');
    // Only where a count moved: no new row version for a host that did not change.
    expect(sql).toContain(
      'AND (h."containersRunning", h."containersStopped", h."containersPaused") IS DISTINCT FROM (c."running", c."stopped", c."paused")',
    );
    // A host it writes gets a new updatedAt and version, as the ORM's update gave it.
    expect(sql).toContain('"updatedAt" = now()');
    expect(sql).toContain('"version" = h."version" + 1');
    expect(statement.params).toEqual([[HOST_A.toString(), HOST_B.toString()]]);
  });

  test("name Podman's tables for Podman", () => {
    const sql: string = getContainerCountsOfHostsStatement(
      PODMAN_INVENTORY_TABLES,
      [HOST_A],
    ).sql;

    expect(sql).toContain('UPDATE "PodmanHost" AS h SET');
    expect(sql).toContain('LEFT JOIN "PodmanResource" AS r');
    expect(sql).toContain('r."podmanHostId" = host."_id"');
    expect(sql).not.toContain("Docker");
  });
});

describe("reading the statements' answers", () => {
  test("the DELETE's rows are what each host lost", () => {
    expect(
      readDeletedPerHost([
        { hostId: HOST_A.toString(), deleted: "3" },
        { hostId: HOST_B.toString(), deleted: "250" },
      ]),
    ).toEqual(
      new Map<string, number>([
        [HOST_A.toString(), 3],
        [HOST_B.toString(), 250],
      ]),
    );
  });

  test("an UPDATE's or a DELETE's count is the second of TypeORM's two answers", () => {
    expect(readAffectedRowCount([[], 7])).toBe(7);
    expect(readAffectedRowCount([[], 0])).toBe(0);
    expect(readAffectedRowCount([])).toBe(0);
    expect(readAffectedRowCount(undefined)).toBe(0);
    expect(readAffectedRowCount([[], "7"])).toBe(0);
  });
});

describe.each([
  {
    name: "DockerResourceService",
    service: DockerResourceService,
    table: "DockerResource",
    hostTable: "DockerHost",
  },
  {
    name: "PodmanResourceService",
    service: PodmanResourceService,
    table: "PodmanResource",
    hostTable: "PodmanHost",
  },
])(
  "$name",
  (pillar: {
    name: string;
    service: typeof DockerResourceService | typeof PodmanResourceService;
    table: string;
    hostTable: string;
  }) => {
    test("deleteStaleForHosts sends one statement for the page, totals what went, and warns for a host that lost more than 100 rows", async () => {
      const warn: jest.SpyInstance = jest
        .spyOn(logger, "warn")
        .mockImplementation((): void => {
          return undefined;
        });
      const sent: Array<SentQuery> = mockQuery(pillar.service, [
        { hostId: HOST_A.toString(), deleted: "4" },
        { hostId: HOST_B.toString(), deleted: "101" },
      ]);

      const deleted: number = await pillar.service.deleteStaleForHosts(CUTOFFS);

      expect(deleted).toBe(105);
      expect(sent).toHaveLength(1);
      expect(sent[0]!.sql).toContain(`DELETE FROM "${pillar.table}" AS r`);
      expect(sent[0]!.params).toEqual([
        [HOST_A.toString(), HOST_B.toString()],
        [CUTOFF_A, CUTOFF_B],
      ]);
      expect(warn).toHaveBeenCalledTimes(1);
      expect(warn).toHaveBeenCalledWith(
        expect.stringContaining(
          `deleted 101 stale rows for host ${HOST_B.toString()}`,
        ),
      );
    });

    test("refreshContainerCountsForHosts sends one statement and answers how many hosts it wrote", async () => {
      const sent: Array<SentQuery> = mockQuery(pillar.service, [[], 2]);

      const written: number =
        await pillar.service.refreshContainerCountsForHosts([HOST_A, HOST_B]);

      expect(written).toBe(2);
      expect(sent).toHaveLength(1);
      expect(sent[0]!.sql).toContain(`UPDATE "${pillar.hostTable}" AS h SET`);
      expect(sent[0]!.params).toEqual([[HOST_A.toString(), HOST_B.toString()]]);
    });

    test("an empty page sends nothing", async () => {
      const sent: Array<SentQuery> = mockQuery(pillar.service, []);

      expect(await pillar.service.deleteStaleForHosts([])).toBe(0);
      expect(await pillar.service.refreshContainerCountsForHosts([])).toBe(0);
      expect(sent).toHaveLength(0);
    });
  },
);

describe("ServerlessFunctionInstanceService.deleteStaleForFunctions", () => {
  test("sends one DELETE for the page: each function's instances last seen before its own cutoff", async () => {
    const sent: Array<SentQuery> = mockQuery(
      ServerlessFunctionInstanceService,
      [[], 6],
    );

    const deleted: number =
      await ServerlessFunctionInstanceService.deleteStaleForFunctions([
        { serverlessFunctionId: HOST_A, olderThan: CUTOFF_A },
        { serverlessFunctionId: HOST_B, olderThan: CUTOFF_B },
      ]);

    expect(deleted).toBe(6);
    expect(sent).toHaveLength(1);
    expect(oneLine(sent[0]!.sql)).toBe(
      oneLine(`DELETE FROM "ServerlessFunctionInstance" AS i
         USING unnest($1::uuid[], $2::timestamptz[]) AS f("serverlessFunctionId", "olderThan")
         WHERE i."serverlessFunctionId" = f."serverlessFunctionId"
           AND i."lastSeenAt" < f."olderThan"`),
    );
    expect(sent[0]!.params).toEqual([
      [HOST_A.toString(), HOST_B.toString()],
      [CUTOFF_A, CUTOFF_B],
    ]);
  });

  test("an empty page sends nothing", async () => {
    const sent: Array<SentQuery> = mockQuery(
      ServerlessFunctionInstanceService,
      [[], 0],
    );

    expect(
      await ServerlessFunctionInstanceService.deleteStaleForFunctions([]),
    ).toBe(0);
    expect(sent).toHaveLength(0);
  });

  test("lets a failure propagate, for the worker to log", async () => {
    jest
      .spyOn(ServerlessFunctionInstanceService, "getRepository")
      .mockReturnValue({
        manager: {
          query: async (): Promise<never> => {
            throw new Error("db connection reset");
          },
        },
      } as never);

    await expect(
      ServerlessFunctionInstanceService.deleteStaleForFunctions([
        { serverlessFunctionId: HOST_A, olderThan: CUTOFF_A },
      ]),
    ).rejects.toThrow("db connection reset");
  });
});

describe("CloudResourceInstanceService.deleteStaleForResources", () => {
  test("sends one DELETE for the page: each environment's instances last seen before its own cutoff", async () => {
    const sent: Array<SentQuery> = mockQuery(CloudResourceInstanceService, [
      [],
      4,
    ]);

    const deleted: number =
      await CloudResourceInstanceService.deleteStaleForResources([
        { cloudResourceId: HOST_A, olderThan: CUTOFF_A },
        { cloudResourceId: HOST_B, olderThan: CUTOFF_B },
      ]);

    expect(deleted).toBe(4);
    expect(sent).toHaveLength(1);
    expect(oneLine(sent[0]!.sql)).toBe(
      oneLine(`DELETE FROM "CloudResourceInstance" AS i
         USING unnest($1::uuid[], $2::timestamptz[]) AS e("cloudResourceId", "olderThan")
         WHERE i."cloudResourceId" = e."cloudResourceId"
           AND i."lastSeenAt" < e."olderThan"`),
    );
    expect(sent[0]!.params).toEqual([
      [HOST_A.toString(), HOST_B.toString()],
      [CUTOFF_A, CUTOFF_B],
    ]);
  });

  test("an empty page sends nothing", async () => {
    const sent: Array<SentQuery> = mockQuery(CloudResourceInstanceService, [
      [],
      0,
    ]);

    expect(await CloudResourceInstanceService.deleteStaleForResources([])).toBe(
      0,
    );
    expect(sent).toHaveLength(0);
  });

  test("lets a failure propagate, for the worker to log", async () => {
    jest.spyOn(CloudResourceInstanceService, "getRepository").mockReturnValue({
      manager: {
        query: async (): Promise<never> => {
          throw new Error("db connection reset");
        },
      },
    } as never);

    await expect(
      CloudResourceInstanceService.deleteStaleForResources([
        { cloudResourceId: HOST_A, olderThan: CUTOFF_A },
      ]),
    ).rejects.toThrow("db connection reset");
  });
});

describe("the tables these statements write without the ORM", () => {
  test.each([
    { name: "DockerHost", model: new DockerHost() },
    { name: "PodmanHost", model: new PodmanHost() },
    {
      name: "ServerlessFunctionInstance",
      model: new ServerlessFunctionInstance(),
    },
    {
      name: "CloudResourceInstance",
      model: new CloudResourceInstance(),
    },
  ])(
    "$name sends no realtime events and runs no workflows",
    (row: {
      name: string;
      model:
        | DockerHost
        | PodmanHost
        | ServerlessFunctionInstance
        | CloudResourceInstance;
    }) => {
      expect(row.model.enableRealtimeEventsOn ?? null).toBeNull();
      expect(row.model.enableWorkflowOn?.create ?? false).toBe(false);
      expect(row.model.enableWorkflowOn?.update ?? false).toBe(false);
      expect(row.model.enableWorkflowOn?.delete ?? false).toBe(false);
    },
  );

  test.each([
    {
      name: "ServerlessFunctionInstance",
      model: new ServerlessFunctionInstance(),
    },
    {
      name: "CloudResourceInstance",
      model: new CloudResourceInstance(),
    },
  ])(
    "$name keeps no audit log, so its rows go with nothing recorded",
    (row: {
      name: string;
      model: ServerlessFunctionInstance | CloudResourceInstance;
    }) => {
      expect(row.model.enableAuditLogOn).toBeUndefined();
    },
  );

  /*
   * The hosts are audited, but the audit log tracks none of the counters
   * (AUDIT_LOG_REPORTED_COLUMNS): an update that writes only them records
   * nothing, through the ORM or not (EnableAuditLogOn.ignoreColumns).
   */
  test.each([
    { name: "DockerHost", model: new DockerHost() },
    { name: "PodmanHost", model: new PodmanHost() },
  ])(
    "$name's audit log does not track the container counters",
    (row: { name: string; model: DockerHost | PodmanHost }) => {
      expect(row.model.enableAuditLogOn?.update).toBe(true);
      expect(row.model.enableAuditLogOn?.ignoreColumns).toEqual(
        expect.arrayContaining([
          "containersRunning",
          "containersStopped",
          "containersPaused",
        ]),
      );
    },
  );
});
