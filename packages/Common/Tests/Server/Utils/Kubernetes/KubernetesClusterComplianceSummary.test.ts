import KubernetesClusterComplianceSummary, {
  COMPLIANCE_SUMMARY_CHANGE_MARK_SQL,
  ComplianceSummaryRefreshResult,
  MAX_SUMMARIES_PER_RUN,
} from "../../../../Server/Utils/Kubernetes/KubernetesClusterComplianceSummary";
import KubernetesClusterCompliance from "../../../../Server/Utils/Kubernetes/KubernetesClusterCompliance";
import KubernetesClusterService from "../../../../Server/Services/KubernetesClusterService";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import { ComplianceRequirementStatus } from "../../../../Types/DataSecurity/ComplianceRequirementCatalog";
import {
  KubernetesComplianceAcceptanceEntry,
  KubernetesComplianceResponse,
} from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceApiTypes";
import { KubernetesComplianceFramework } from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceFramework";
import {
  KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES,
  KUBERNETES_COMPLIANCE_SUMMARY_VERSION,
  KubernetesComplianceSummary,
  getKubernetesComplianceSummaryNextDueAt,
} from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceSummary";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * EACH CLUSTER'S COMPLIANCE SUMMARY, KEPT FRESH (#9876): written on the
 * cluster's record in one hook-free statement, from the answer its own
 * Compliance page draws, with when it is due again (#12345); and the job's
 * run, which reads the clusters due from SQL, the one due longest first,
 * and scores each until its cap or deadline. What the statements do to a
 * row is KubernetesCompliancePostgres's to check, on a real database.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const NOW: Date = new Date("2026-11-19T12:00:00.000Z");
const MARK: string = "2026-11-19T11:40:00.123456|2026-11-19T11:41:02.654321";

function minutesAfter(date: Date, minutes: number): Date {
  return new Date(date.getTime() + minutes * 60000);
}

function answer(
  clusterId: string,
  score: number,
  acceptances: Array<KubernetesComplianceAcceptanceEntry> = [],
): KubernetesComplianceResponse {
  return {
    clusterId,
    kubernetesVersion: "1.31",
    standardVersion: "1.31",
    provider: null,
    isManagedControlPlane: false,
    podCount: 4,
    podsRead: 4,
    templateCount: 0,
    hasPolicyObjects: true,
    policyEngine: null,
    isTruncated: false,
    namespaces: [],
    frameworks: [
      {
        framework: KubernetesComplianceFramework.PssBaseline,
        fullName: "Pod Security Standards: Baseline",
        scope: "Pods",
        score,
        isTurnedOff: false,
        turnedOffRequirements: [],
        turnedOffNamespaces: [],
        workloadsEvaluated: 3,
        workloadsPassing: 2,
        podsNotRead: 0,
        failingByNamespace: {},
        requirements: [
          {
            requirement: "Privileged Containers",
            title: "Privileged Containers",
            status: ComplianceRequirementStatus.Failing,
            failingCount: 1,
            findings: [],
            turnedOffNamespaces: [],
          },
        ],
        turnedOff: [],
        acceptances,
      },
    ],
  };
}

interface DueRow {
  _id: string;
  projectId: string;
  name: string | null;
  clusterIdentifier: string | null;
  provider: string | null;
}

function dueRow(name: string | null, data: Partial<DueRow> = {}): DueRow {
  return {
    _id: ObjectID.generate().toString(),
    projectId: PROJECT_ID.toString(),
    name,
    clusterIdentifier: null,
    provider: null,
    ...data,
  };
}

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

let statements: Array<Statement>;
let dueRows: Array<DueRow>;
let dueCount: number;
let failNextUpdate: Error | null;

function collapsed(sql: string): string {
  return sql.replace(/\s+/g, " ").trim();
}

function updates(): Array<Statement> {
  return statements.filter((statement: Statement): boolean => {
    return statement.sql.trim().startsWith("UPDATE");
  });
}

beforeEach(() => {
  statements = [];
  dueRows = [];
  dueCount = 0;
  failNextUpdate = null;
  jest.spyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);
  jest.spyOn(logger, "debug").mockImplementation((() => {
    return undefined;
  }) as never);
  jest.spyOn(KubernetesClusterService, "getRepository").mockReturnValue({
    manager: {
      query: async (
        sql: string,
        parameters: Array<unknown>,
      ): Promise<unknown> => {
        statements.push({ sql, parameters });

        if (sql.includes(`AS "changeMark"`)) {
          return [{ changeMark: MARK }];
        }

        if (sql.includes(`count(*)`)) {
          return [{ dueCount: String(dueCount) }];
        }

        if (sql.trim().startsWith("UPDATE")) {
          if (failNextUpdate) {
            const error: Error = failNextUpdate;
            failNextUpdate = null;
            throw error;
          }

          return [[], 1];
        }

        return dueRows.slice(0, parameters[1] as number);
      },
    },
  } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a scoring's change mark", () => {
  test("is when the cluster is due and when its inventory changed, to the microsecond, in UTC", () => {
    const sql: string = collapsed(COMPLIANCE_SUMMARY_CHANGE_MARK_SQL);

    expect(sql).toContain(
      `to_char("complianceSummaryDueAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US')`,
    );
    expect(sql).toContain(
      `COALESCE(to_char("inventoryChangedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US'), '-')`,
    );
  });

  test("is read from the cluster's row alone", async () => {
    const clusterId: ObjectID = ObjectID.generate();

    expect(
      await KubernetesClusterComplianceSummary.readChangeMark(clusterId),
    ).toBe(MARK);
    expect(collapsed(statements[0]!.sql)).toBe(
      `SELECT ${collapsed(COMPLIANCE_SUMMARY_CHANGE_MARK_SQL)} AS "changeMark" FROM "KubernetesCluster" WHERE "_id" = $1`,
    );
    expect(statements[0]!.parameters).toEqual([clusterId.toString()]);
  });
});

describe("storing a cluster's summary", () => {
  test("writes the summary, when it was worked out and when it is due again, in one statement, and nothing else", async () => {
    const clusterId: ObjectID = ObjectID.generate();
    const compliance: KubernetesComplianceResponse = answer(
      clusterId.toString(),
      64,
    );
    const summary: KubernetesComplianceSummary =
      await KubernetesClusterComplianceSummary.store({
        clusterId,
        compliance,
        refreshedAt: NOW,
        changeMark: MARK,
      });

    expect(summary).toMatchObject({
      version: KUBERNETES_COMPLIANCE_SUMMARY_VERSION,
      refreshedAt: NOW.toISOString(),
      frameworks: [
        {
          framework: KubernetesComplianceFramework.PssBaseline,
          score: 64,
          failingControls: [
            {
              requirement: "Privileged Containers",
              title: "Privileged Containers",
              failingCount: 1,
            },
          ],
        },
      ],
    });
    expect(statements).toHaveLength(1);

    const sql: string = collapsed(statements[0]!.sql);

    // Bookkeeping, no hooks: nobody changed the cluster, so updatedAt and version stay.
    expect(sql).toMatch(/^UPDATE "KubernetesCluster" SET /);
    expect(sql).not.toContain(`"updatedAt"`);
    expect(sql).not.toContain(`"version"`);
    expect(sql).toContain(`"complianceSummary" = $2::jsonb`);
    expect(sql).toContain(`"complianceSummaryRefreshedAt" = $3`);
    expect(sql).toContain(
      `"complianceSummaryDueAt" = CASE WHEN $4::text IS NOT NULL AND ${collapsed(COMPLIANCE_SUMMARY_CHANGE_MARK_SQL)} = $4::text THEN $5::timestamptz ELSE LEAST("complianceSummaryDueAt", $6::timestamptz) END`,
    );
    expect(sql).toMatch(/WHERE "_id" = \$1$/);

    const [id, json, refreshedAt, mark, nextDueAt, dueAgainSoon] =
      statements[0]!.parameters as [string, string, Date, string, Date, Date];

    expect(id).toBe(clusterId.toString());
    expect(JSON.parse(json)).toEqual(summary);
    expect(refreshedAt).toBe(NOW);
    expect(mark).toBe(MARK);
    // Nothing changed while it was scored: due by its max age.
    expect(nextDueAt.toISOString()).toBe(
      getKubernetesComplianceSummaryNextDueAt({
        clusterId: clusterId.toString(),
        refreshedAt: NOW,
        compliance,
      }).toISOString(),
    );
    expect(nextDueAt.getTime()).toBeGreaterThanOrEqual(
      minutesAfter(NOW, 300).getTime(),
    );
    // Something did: due again within the refresh interval.
    expect(dueAgainSoon.toISOString()).toBe(
      minutesAfter(
        NOW,
        KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES,
      ).toISOString(),
    );
  });

  test("a finding it accepts that expires before the max age makes it due then", async () => {
    const expiresAt: Date = minutesAfter(NOW, 45);

    await KubernetesClusterComplianceSummary.store({
      clusterId: ObjectID.generate(),
      compliance: answer("c", 70, [
        {
          id: "acceptance-1",
          framework: KubernetesComplianceFramework.PssBaseline,
          requirement: "Privileged Containers",
          object: {
            kind: "DaemonSet",
            namespace: "kube-system",
            name: "cilium",
          },
          note: "Programs the node's network.",
          acceptedAt: null,
          acceptedBy: null,
          expiresAt: expiresAt.toISOString(),
          isExpired: false,
          isOnCluster: true,
        },
      ]),
      refreshedAt: NOW,
      changeMark: MARK,
    });

    expect((statements[0]!.parameters[4] as Date).toISOString()).toBe(
      expiresAt.toISOString(),
    );
  });

  test("with no change mark, the cluster stays due within the refresh interval", async () => {
    await KubernetesClusterComplianceSummary.store({
      clusterId: ObjectID.generate(),
      compliance: answer("c", 70),
      refreshedAt: NOW,
      changeMark: null,
    });

    // The CASE asks `$4::text IS NOT NULL` first: no mark, no max age.
    expect(statements[0]!.parameters[3]).toBeNull();
  });

  test("after a person's read, a failed write is logged and the read goes on", async () => {
    failNextUpdate = new Error("connection reset");

    await expect(
      KubernetesClusterComplianceSummary.storeQuietly({
        clusterId: ObjectID.generate(),
        compliance: answer("c", 50),
        refreshedAt: NOW,
        changeMark: MARK,
      }),
    ).resolves.toBeUndefined();
    expect(logger.error).toHaveBeenCalledTimes(1);
  });

  test("refreshing one cluster reads its change mark first, then scores it at that time, with its own name and platform, and keeps the result", async () => {
    const readCompliance: jest.SpyInstance = jest
      .spyOn(KubernetesClusterCompliance, "readCompliance")
      .mockImplementation((async () => {
        // The mark was read before the scoring began.
        expect(statements).toHaveLength(1);
        return answer("c", 80);
      }) as never);
    const id: ObjectID = ObjectID.generate();

    await KubernetesClusterComplianceSummary.refresh(
      { id, projectId: PROJECT_ID, name: "prod-eu", provider: "GKE" },
      NOW,
    );

    expect(readCompliance).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      cluster: { id, name: "prod-eu", provider: "GKE" },
      now: NOW,
    });
    expect(statements[0]!.sql).toContain(`AS "changeMark"`);
    expect(updates()).toHaveLength(1);
    expect(updates()[0]!.parameters[2]).toBe(NOW);
    expect(updates()[0]!.parameters[3]).toBe(MARK);
  });
});

describe("the clusters due", () => {
  test("read from SQL: due by now, the one due longest first, at most the limit, archived and deleted ones left out", async () => {
    dueRows = [dueRow("a"), dueRow("b")];

    const result: {
      due: Array<{ name: string }>;
      dueCount: number;
    } = await KubernetesClusterComplianceSummary.findDueClusters({
      now: NOW,
      limit: 10,
    });

    expect(
      result.due.map((cluster: { name: string }): string => {
        return cluster.name;
      }),
    ).toEqual(["a", "b"]);
    // Fewer than the limit: all of them, so nothing else is counted.
    expect(result.dueCount).toBe(2);
    expect(statements).toHaveLength(1);
    expect(collapsed(statements[0]!.sql)).toBe(
      `SELECT "_id", "projectId", "name", "clusterIdentifier", "provider" FROM "KubernetesCluster" WHERE "isArchived" = false AND "deletedAt" IS NULL AND "complianceSummaryDueAt" <= $1 ORDER BY "complianceSummaryDueAt" LIMIT $2`,
    );
    expect(statements[0]!.parameters).toEqual([NOW, 10]);
  });

  test("when they fill the run, counts how many are due in all", async () => {
    dueRows = [
      dueRow("a"),
      dueRow(null, { clusterIdentifier: "arn:eks:prod" }),
      dueRow("c"),
    ];
    dueCount = 4200;

    const result: {
      due: Array<{
        name: string;
        projectId: ObjectID;
        provider: string | null;
      }>;
      dueCount: number;
    } = await KubernetesClusterComplianceSummary.findDueClusters({
      now: NOW,
      limit: 2,
    });

    expect(result.due).toHaveLength(2);
    expect(result.dueCount).toBe(4200);
    // A cluster with no name is named by its identifier.
    expect(result.due[1]!.name).toBe("arn:eks:prod");
    expect(result.due[1]!.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(collapsed(statements[1]!.sql)).toBe(
      `SELECT count(*) AS "dueCount" FROM "KubernetesCluster" WHERE "isArchived" = false AND "deletedAt" IS NULL AND "complianceSummaryDueAt" <= $1`,
    );
    expect(MAX_SUMMARIES_PER_RUN).toBe(100);
  });

  test("a cluster with neither name nor identifier is named by its id", async () => {
    const row: DueRow = dueRow(null);
    dueRows = [row];

    const result: { due: Array<{ name: string }> } =
      await KubernetesClusterComplianceSummary.findDueClusters({
        now: NOW,
        limit: 10,
      });

    expect(result.due[0]!.name).toBe(row._id);
  });
});

describe("a run of the job", () => {
  test("scores each cluster due; one that fails is logged and left due, the others scored all the same", async () => {
    dueRows = [dueRow("a"), dueRow("broken"), dueRow("c")];
    jest
      .spyOn(KubernetesClusterCompliance, "readCompliance")
      .mockImplementation((async (data: {
        cluster: { name: string; id: ObjectID };
      }) => {
        if (data.cluster.name === "broken") {
          throw new Error("inventory read timed out");
        }

        return answer(data.cluster.id.toString(), 90);
      }) as never);

    const result: ComplianceSummaryRefreshResult =
      await KubernetesClusterComplianceSummary.refreshDueClusters({ now: NOW });

    expect(result).toEqual({ refreshed: 2, failed: 1, left: 0 });
    // The broken one's row is left as it was: still due, tried next run.
    expect(
      updates().map((statement: Statement): unknown => {
        return statement.parameters[0];
      }),
    ).toEqual([dueRows[0]!._id, dueRows[2]!._id]);
    expect(logger.error).toHaveBeenCalledTimes(1);
  });

  test("reads at most its cap, and says how many it left", async () => {
    dueRows = Array.from({ length: 150 }, (_: unknown, index: number) => {
      return dueRow(`cluster-${index}`);
    });
    dueCount = 150;
    jest
      .spyOn(KubernetesClusterCompliance, "readCompliance")
      .mockImplementation((async (data: { cluster: { id: ObjectID } }) => {
        return answer(data.cluster.id.toString(), 90);
      }) as never);

    const result: ComplianceSummaryRefreshResult =
      await KubernetesClusterComplianceSummary.refreshDueClusters({ now: NOW });

    expect(statements[0]!.parameters).toEqual([NOW, MAX_SUMMARIES_PER_RUN]);
    expect(result).toEqual({ refreshed: 100, failed: 0, left: 50 });
  });

  test("stops at its deadline, leaving the rest for the next run", async () => {
    dueRows = [dueRow("a"), dueRow("b"), dueRow("c")];
    const deadline: JobDeadline = new JobDeadline({});
    jest
      .spyOn(KubernetesClusterCompliance, "readCompliance")
      .mockImplementation((async (data: { cluster: { id: ObjectID } }) => {
        // The run's time is up once the first cluster is scored.
        deadline.end(new Error("time is up"));
        return answer(data.cluster.id.toString(), 70);
      }) as never);

    const result: ComplianceSummaryRefreshResult =
      await KubernetesClusterComplianceSummary.refreshDueClusters({
        now: NOW,
        deadline,
      });

    expect(result).toEqual({ refreshed: 1, failed: 0, left: 2 });
  });

  test("with nothing due, scores nothing", async () => {
    const readCompliance: jest.SpyInstance = jest.spyOn(
      KubernetesClusterCompliance,
      "readCompliance",
    );

    expect(
      await KubernetesClusterComplianceSummary.refreshDueClusters({ now: NOW }),
    ).toEqual({ refreshed: 0, failed: 0, left: 0 });
    expect(readCompliance).not.toHaveBeenCalled();
    expect(statements).toHaveLength(1);
  });
});
