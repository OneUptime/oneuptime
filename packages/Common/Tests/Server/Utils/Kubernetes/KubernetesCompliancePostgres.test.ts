import DatabaseService from "../../../../Server/Services/DatabaseService";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import DataSecurityComplianceSettingService from "../../../../Server/Services/DataSecurityComplianceSettingService";
import KubernetesClusterService from "../../../../Server/Services/KubernetesClusterService";
import KubernetesResourceService from "../../../../Server/Services/KubernetesResourceService";
import ProjectReferenceCheck from "../../../../Server/Utils/Database/ProjectReferenceCheck";
import logger from "../../../../Server/Utils/Logger";
import KubernetesClusterCompliance from "../../../../Server/Utils/Kubernetes/KubernetesClusterCompliance";
import KubernetesClusterComplianceSummary, {
  ComplianceSummaryCluster,
  ComplianceSummaryRefreshResult,
} from "../../../../Server/Utils/Kubernetes/KubernetesClusterComplianceSummary";
import DataSecurityComplianceSetting from "../../../../Models/DatabaseModels/DataSecurityComplianceSetting";
import Entities from "../../../../Models/DatabaseModels/Index";
import KubernetesCluster from "../../../../Models/DatabaseModels/KubernetesCluster";
import { ComplianceRequirementStatus } from "../../../../Types/DataSecurity/ComplianceRequirementCatalog";
import { DataStoreResourceKind } from "../../../../Types/DataSecurity/DataStoreResource";
import BadDataException from "../../../../Types/Exception/BadDataException";
import {
  ExtractedInventoryRecord,
  ParsedKubernetesResource,
  extractInventoryResource,
} from "../../../../Types/Kubernetes/KubernetesInventoryExtractor";
import {
  KubernetesComplianceFrameworkResponse,
  KubernetesComplianceResponse,
} from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceApiTypes";
import { KubernetesComplianceFramework } from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceFramework";
import { KubernetesComplianceRequirementResult } from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceScoring";
import {
  KUBERNETES_COMPLIANCE_SUMMARY_LATE_MINUTES,
  KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_MINUTES,
  KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_SPREAD_MINUTES,
  KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES,
  KubernetesComplianceSummary,
  readKubernetesComplianceSummary,
  summarizeKubernetesCompliance,
} from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceSummary";
import ObjectID from "../../../../Types/ObjectID";
import {
  PlainValue,
  toOtlpAnyValue,
} from "../../../Helpers/KubernetesEventRecords";
import { createHash } from "crypto";
import { DataSource, DataSourceOptions } from "typeorm";

/*
 * A KUBERNETES CLUSTER'S COMPLIANCE FOLLOW-UPS, ON A MIGRATED POSTGRES
 * (#9874, #9876, #9880).
 *
 * Opt in with RUN_POSTGRES_KUBERNETES_COMPLIANCE_TESTS=true against a
 * database the registered migrations (1809186710000-AddKubernetesCompliance
 * AcceptancesAndSummaries included) have been applied to, e.g. from
 * packages/Common:
 *
 *   RUN_POSTGRES_KUBERNETES_COMPLIANCE_TESTS=true \
 *   KUBERNETES_COMPLIANCE_TEST_DATABASE_HOST=127.0.0.1 \
 *   KUBERNETES_COMPLIANCE_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/Utils/Kubernetes/KubernetesCompliancePostgres.test.ts --forceExit
 *
 * Without the flag the suite is skipped; CI runs it in
 * .github/workflows/postgres-schema-drift.yaml once every migration is
 * applied. Why a real Postgres:
 *
 *   - #9880: the agent's snapshots go through the extractor and the
 *     inventory's upsert, and the compliance read's hand-written SQL - the
 *     workloads by `"kind" = ANY($3)`, their template blocks out of the
 *     spec's JSONB - scores a CronJob between runs from its template.
 *   - #9874: an acceptance is made and changed through the settings
 *     service, whose update hook reads the rows it writes through
 *     findRowsAndHoldUpdateToThem (UpdateChecksReadHeldRows): here the
 *     update path's own read and hold run.
 *   - #9876: the summary is written on the cluster's row in one hook-free
 *     statement, read back through the model, and the job's run scores the
 *     clusters that are due.
 *   - #12345: when a cluster is due is the database's to keep - the
 *     inventory's upsert and the settings service mark it, the summary's
 *     statement sets it from a change mark read before the scoring, and the
 *     job reads the clusters due by an index. The clock is moved by moving
 *     back every time those rows hold (travel), so the marks' own now() and
 *     the job's agree. And the TOAST pages one scoring reads are counted
 *     on a connection of their own.
 *
 * The tables it writes are structure-only clones (LIKE ... INCLUDING ALL)
 * in a uniquely named schema that is the connection's first search_path
 * entry and is dropped afterwards; every other table a read joins (a user's
 * name) is found, empty, in public. Every row is synthetic.
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_KUBERNETES_COMPLIANCE_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

// The data source below is built here; the app's own needs no migrations.
jest.mock(
  "../../../../Server/Infrastructure/Postgres/DataSourceOptions",
  () => {
    return {};
  },
);

// The audit trail is written elsewhere; its coverage has its own suites.
jest.mock("../../../../Server/Services/AuditLogService", () => {
  return {
    __esModule: true,
    default: {
      recordCreate: jest.fn(),
      recordUpdate: jest.fn(),
      recordDelete: jest.fn(),
    },
  };
});

const TABLES: Array<string> = [
  "KubernetesResource",
  "KubernetesCluster",
  "DataSecurityComplianceSetting",
];

const PROJECT_ID: ObjectID = ObjectID.generate();
const ACCEPTING_USER: ObjectID = ObjectID.generate();
const RENEWING_USER: ObjectID = ObjectID.generate();
const SEEN: Date = new Date("2026-11-19T11:55:00.000Z");
const NOW: Date = new Date("2026-11-19T12:00:00.000Z");

const PRIVILEGED_TEMPLATE: PlainValue = {
  metadata: { labels: { app: "agent" } },
  spec: {
    hostNetwork: true,
    containers: [
      {
        name: "agent",
        image: "ghcr.io/acme/agent:2",
        securityContext: { privileged: true },
      },
    ],
  },
};

const HARDENED_POD_SPEC: PlainValue = {
  serviceAccountName: "api",
  securityContext: {
    runAsNonRoot: true,
    seccompProfile: { type: "RuntimeDefault" },
  },
  automountServiceAccountToken: false,
  containers: [
    {
      name: "api",
      image: "ghcr.io/acme/api:1",
      securityContext: {
        allowPrivilegeEscalation: false,
        capabilities: { drop: ["ALL"] },
      },
    },
  ],
};

// An object as the agent's k8sobjects pull sends it, through the extractor.
function snapshot(
  resourceType: string,
  object: PlainValue,
): ParsedKubernetesResource {
  const record: ExtractedInventoryRecord | null = extractInventoryResource({
    resourceType,
    logBody: JSON.stringify(toOtlpAnyValue(object)),
    lastSeenAt: SEEN,
  });

  expect(record).not.toBeNull();

  return record!.resource;
}

/*
 * A cluster with a hardened API, a privileged DaemonSet and a CronJob
 * between runs; or, once someone made the API's pod privileged, with that.
 */
function inventory(
  options: { apiPrivileged?: boolean } = {},
): Array<ParsedKubernetesResource> {
  return [
    snapshot("deployments", {
      kind: "Deployment",
      metadata: { name: "api", namespace: "payments", uid: "d-1" },
      spec: {
        replicas: 1,
        selector: { matchLabels: { app: "api" } },
        template: { metadata: {}, spec: HARDENED_POD_SPEC },
      },
    }),
    snapshot("pods", {
      kind: "Pod",
      metadata: {
        name: "api-7d9f8-abcde",
        namespace: "payments",
        uid: "p-1",
        labels: { "pod-template-hash": "7d9f8" },
        ownerReferences: [
          { kind: "ReplicaSet", name: "api-7d9f8", uid: "rs-1" },
        ],
      },
      spec: options.apiPrivileged
        ? (PRIVILEGED_TEMPLATE as { spec: PlainValue }).spec
        : HARDENED_POD_SPEC,
      status: { phase: "Running" },
    }),
    snapshot("daemonsets", {
      kind: "DaemonSet",
      metadata: { name: "cilium", namespace: "kube-system", uid: "ds-1" },
      spec: { template: PRIVILEGED_TEMPLATE },
    }),
    snapshot("pods", {
      kind: "Pod",
      metadata: {
        name: "cilium-x1",
        namespace: "kube-system",
        uid: "p-2",
        ownerReferences: [{ kind: "DaemonSet", name: "cilium", uid: "ds-1" }],
      },
      spec: (PRIVILEGED_TEMPLATE as { spec: PlainValue }).spec,
      status: { phase: "Running" },
    }),
    // Between runs: its Jobs and their pods are cleaned up.
    snapshot("cronjobs", {
      kind: "CronJob",
      metadata: { name: "nightly-backup", namespace: "ops", uid: "cj-1" },
      spec: {
        schedule: "0 2 * * *",
        jobTemplate: { spec: { template: PRIVILEGED_TEMPLATE } },
      },
    }),
    snapshot("namespaces", {
      kind: "Namespace",
      metadata: { name: "payments", uid: "ns-1" },
      status: { phase: "Active" },
    }),
  ];
}

function requirementOf(
  framework: KubernetesComplianceFrameworkResponse,
  requirement: string,
): KubernetesComplianceRequirementResult {
  return framework.requirements.find(
    (each: KubernetesComplianceRequirementResult): boolean => {
      return each.requirement === requirement;
    },
  )!;
}

function baselineOf(
  response: KubernetesComplianceResponse,
): KubernetesComplianceFrameworkResponse {
  return response.frameworks.find(
    (each: KubernetesComplianceFrameworkResponse): boolean => {
      return each.framework === KubernetesComplianceFramework.PssBaseline;
    },
  )!;
}

describePostgres("A Kubernetes cluster's compliance on Postgres", () => {
  const schema: string = `k8s_compliance_${ObjectID.generate().toString().replace(/-/g, "")}`;
  let database: DataSource;
  let clusterId: ObjectID;

  // A cluster as an agent's first report makes it: due from when it was made.
  async function insertCluster(
    name: string,
    fields: {
      connected?: boolean;
      refreshedAt?: Date | null;
      dueAt?: Date;
    } = {},
  ): Promise<ObjectID> {
    const id: ObjectID = ObjectID.generate();
    const createdAt: Date = new Date("2026-11-01T00:00:00.000Z");

    await database.query(
      `INSERT INTO "${schema}"."KubernetesCluster"
         ("_id", "projectId", "name", "slug", "clusterIdentifier", "version",
          "otelCollectorStatus", "complianceSummaryRefreshedAt",
          "complianceSummaryDueAt", "createdAt", "updatedAt")
       VALUES ($1, $2, $3, $3, $3, 1, $4, $5, $6, $7, $7)`,
      [
        id.toString(),
        PROJECT_ID.toString(),
        name,
        fields.connected === false ? "disconnected" : "connected",
        fields.refreshedAt || null,
        fields.dueAt || createdAt,
        createdAt,
      ],
    );

    return id;
  }

  async function read(now: Date = NOW): Promise<KubernetesComplianceResponse> {
    return await KubernetesClusterCompliance.readCompliance({
      projectId: PROJECT_ID,
      cluster: { id: clusterId, name: "prod-eu", provider: null },
      now,
    });
  }

  async function accept(
    data: Partial<DataSecurityComplianceSetting>,
  ): Promise<DataSecurityComplianceSetting> {
    const setting: DataSecurityComplianceSetting =
      new DataSecurityComplianceSetting();
    setting.projectId = PROJECT_ID;
    setting.resourceType = DataStoreResourceKind.KubernetesCluster;
    setting.resourceId = clusterId;
    setting.framework = KubernetesComplianceFramework.PssBaseline;
    setting.requirement = "Privileged Containers";
    setting.namespace = "kube-system";
    setting.objectKind = "DaemonSet";
    setting.objectName = "cilium";
    setting.note = "Cilium's agent programs the node's network.";
    setting.isEnabled = false;
    Object.assign(setting, data);

    return await DataSecurityComplianceSettingService.create({
      data: setting,
      props: { isRoot: true, userId: ACCEPTING_USER },
    });
  }

  async function storedSetting(id: ObjectID): Promise<{
    isEnabled: boolean;
    note: string | null;
    expiresAt: Date | null;
    turnedOffAt: Date | null;
    turnedOffByUserId: string | null;
  }> {
    const rows: Array<{
      isEnabled: boolean;
      note: string | null;
      expiresAt: Date | null;
      turnedOffAt: Date | null;
      turnedOffByUserId: string | null;
    }> = await database.query(
      `SELECT "isEnabled", "note", "expiresAt", "turnedOffAt", "turnedOffByUserId"
         FROM "${schema}"."DataSecurityComplianceSetting" WHERE "_id" = $1`,
      [id.toString()],
    );

    expect(rows).toHaveLength(1);
    return rows[0]!;
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["KUBERNETES_COMPLIANCE_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["KUBERNETES_COMPLIANCE_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["KUBERNETES_COMPLIANCE_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      synchronize: false,
      extra: { options: `-c search_path=${schema},public` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    for (const table of TABLES) {
      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
    jest.spyOn(GlobalCache, "getJSONObject").mockResolvedValue(null as never);
    jest.spyOn(GlobalCache, "setJSON").mockResolvedValue(undefined as never);
    jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined as never);
    // Workflows run elsewhere; the project's rows are other suites' to check.
    jest
      .spyOn(DatabaseService.prototype as never, "onTriggerWorkflow" as never)
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(ProjectReferenceCheck, "validateCreate")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(ProjectReferenceCheck, "validateUpdate")
      .mockResolvedValue(undefined as never);

    for (const table of TABLES) {
      await database.query(`DELETE FROM "${schema}"."${table}"`);
    }

    clusterId = await insertCluster("prod-eu");
    await KubernetesResourceService.bulkUpsert({
      projectId: PROJECT_ID,
      kubernetesClusterId: clusterId,
      resources: inventory(),
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      try {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      } finally {
        await database.destroy();
      }
    }
  });

  describe("a workload that runs no pod (#9880)", () => {
    test("a CronJob between runs is scored from the template its snapshot carried", async () => {
      const response: KubernetesComplianceResponse = await read();
      const privileged: KubernetesComplianceRequirementResult = requirementOf(
        baselineOf(response),
        "Privileged Containers",
      );

      expect(response.podCount).toBe(2);
      expect(response.templateCount).toBe(1);
      expect(
        privileged.findings.map(
          (finding: {
            object: { kind: string; name: string };
            isFromTemplate?: boolean | undefined;
            podCount?: number | undefined;
          }) => {
            return [
              finding.object.kind,
              finding.object.name,
              finding.isFromTemplate === true,
              finding.podCount || 0,
            ];
          },
        ),
      ).toEqual([
        ["DaemonSet", "cilium", false, 1],
        ["CronJob", "nightly-backup", true, 0],
      ]);
      // The Deployment runs a pod: read from it, passing.
      expect(baselineOf(response).workloadsEvaluated).toBe(3);
      expect(baselineOf(response).workloadsFromTemplates).toBe(1);
    });
  });

  describe("an accepted finding (#9874)", () => {
    test("made through the settings service, it is read back and accepts the DaemonSet's finding alone", async () => {
      const made: DataSecurityComplianceSetting = await accept({
        expiresAt: new Date("2027-05-01T00:00:00.000Z"),
      });
      const response: KubernetesComplianceResponse = await read();
      const baseline: KubernetesComplianceFrameworkResponse =
        baselineOf(response);
      const privileged: KubernetesComplianceRequirementResult = requirementOf(
        baseline,
        "Privileged Containers",
      );

      expect(privileged.status).toBe(ComplianceRequirementStatus.Failing);
      expect(
        privileged.findings.map((finding: { object: { name: string } }) => {
          return finding.object.name;
        }),
      ).toEqual(["nightly-backup"]);
      expect(privileged.accepted).toEqual([
        expect.objectContaining({
          object: {
            kind: "DaemonSet",
            namespace: "kube-system",
            name: "cilium",
          },
          acceptanceId: made.id!.toString(),
        }),
      ]);
      // It turned nothing off for kube-system.
      expect(baseline.turnedOffNamespaces).toEqual([]);
      expect(baseline.acceptances).toEqual([
        expect.objectContaining({
          id: made.id!.toString(),
          requirement: "Privileged Containers",
          note: "Cilium's agent programs the node's network.",
          expiresAt: "2027-05-01T00:00:00.000Z",
          isExpired: false,
          isOnCluster: true,
        }),
      ]);
      expect((await storedSetting(made.id!)).turnedOffByUserId).toBe(
        ACCEPTING_USER.toString(),
      );
    });

    test("once it expires the finding fails again; accepted again, the update's held rows say who and when anew", async () => {
      const made: DataSecurityComplianceSetting = await accept({
        expiresAt: new Date("2027-01-01T00:00:00.000Z"),
      });
      const firstAcceptedAt: Date = (await storedSetting(made.id!))
        .turnedOffAt!;

      // Read after its expiry: it fails again.
      const later: KubernetesComplianceResponse = await read(
        new Date("2027-01-02T00:00:00.000Z"),
      );

      expect(baselineOf(later).acceptances![0]!.isExpired).toBe(true);
      expect(
        requirementOf(baselineOf(later), "Privileged Containers").findings,
      ).toHaveLength(2);

      // Its expiry passes: as the database stores it.
      await database.query(
        `UPDATE "${schema}"."DataSecurityComplianceSetting" SET "expiresAt" = $2 WHERE "_id" = $1`,
        [made.id!.toString(), new Date("2026-11-01T00:00:00.000Z")],
      );

      await DataSecurityComplianceSettingService.updateOneById({
        id: made.id!,
        data: {
          isEnabled: false,
          note: "Still needed until Cilium 1.17.",
          expiresAt: new Date("2027-06-01T00:00:00.000Z"),
        },
        props: { isRoot: true, userId: RENEWING_USER },
      });

      const renewed: {
        isEnabled: boolean;
        note: string | null;
        expiresAt: Date | null;
        turnedOffAt: Date | null;
        turnedOffByUserId: string | null;
      } = await storedSetting(made.id!);

      expect(renewed.note).toBe("Still needed until Cilium 1.17.");
      expect(new Date(renewed.expiresAt!).toISOString()).toBe(
        "2027-06-01T00:00:00.000Z",
      );
      expect(renewed.turnedOffByUserId).toBe(RENEWING_USER.toString());
      expect(new Date(renewed.turnedOffAt!).getTime()).toBeGreaterThanOrEqual(
        new Date(firstAcceptedAt).getTime(),
      );
      expect(
        requirementOf(baselineOf(await read()), "Privileged Containers")
          .acceptedCount,
      ).toBe(1);
    });

    test("revoked, it accepts nothing and names nobody; its row stays, to accept again", async () => {
      const made: DataSecurityComplianceSetting = await accept({});

      await DataSecurityComplianceSettingService.updateOneById({
        id: made.id!,
        data: { isEnabled: true },
        props: { isRoot: true, userId: RENEWING_USER },
      });

      const revoked: {
        isEnabled: boolean;
        turnedOffAt: Date | null;
        turnedOffByUserId: string | null;
      } = await storedSetting(made.id!);

      expect(revoked).toMatchObject({
        isEnabled: true,
        turnedOffAt: null,
        turnedOffByUserId: null,
      });
      expect(baselineOf(await read()).acceptances).toEqual([]);
    });

    test("an expiry on a setting that accepts nothing is refused, and nothing is written", async () => {
      const turnedOff: DataSecurityComplianceSetting =
        await DataSecurityComplianceSettingService.create({
          data: (() => {
            const setting: DataSecurityComplianceSetting =
              new DataSecurityComplianceSetting();
            setting.projectId = PROJECT_ID;
            setting.resourceType = DataStoreResourceKind.KubernetesCluster;
            setting.resourceId = clusterId;
            setting.framework = KubernetesComplianceFramework.PssBaseline;
            setting.namespace = "ops";
            setting.isEnabled = false;
            return setting;
          })(),
          props: { isRoot: true, userId: ACCEPTING_USER },
        });

      await expect(
        DataSecurityComplianceSettingService.updateOneById({
          id: turnedOff.id!,
          data: { expiresAt: new Date("2027-06-01T00:00:00.000Z") },
          props: { isRoot: true },
        }),
      ).rejects.toThrow(BadDataException);
      expect((await storedSetting(turnedOff.id!)).expiresAt).toBeNull();
    });
  });

  describe("the cluster's summary (#9876)", () => {
    test("is written on the cluster's row in one statement, as the answer summarizes, leaving its updatedAt and version", async () => {
      const before: Array<{ updatedAt: Date; version: number }> =
        await database.query(
          `SELECT "updatedAt", "version" FROM "${schema}"."KubernetesCluster" WHERE "_id" = $1`,
          [clusterId.toString()],
        );

      const summary: KubernetesComplianceSummary =
        await KubernetesClusterComplianceSummary.refresh(
          {
            id: clusterId,
            projectId: PROJECT_ID,
            name: "prod-eu",
            provider: null,
          },
          NOW,
        );
      const after: Array<{
        updatedAt: Date;
        version: number;
        complianceSummaryRefreshedAt: Date;
      }> = await database.query(
        `SELECT "updatedAt", "version", "complianceSummaryRefreshedAt" FROM "${schema}"."KubernetesCluster" WHERE "_id" = $1`,
        [clusterId.toString()],
      );
      const throughModel: KubernetesCluster | null =
        await KubernetesClusterService.findOneById({
          id: clusterId,
          select: {
            complianceSummary: true,
            complianceSummaryRefreshedAt: true,
          },
          props: { isRoot: true },
        });

      expect(summary).toEqual(summarizeKubernetesCompliance(await read(), NOW));
      expect(
        readKubernetesComplianceSummary(throughModel?.complianceSummary),
      ).toEqual(summary);
      expect(
        new Date(after[0]!.complianceSummaryRefreshedAt).toISOString(),
      ).toBe(NOW.toISOString());
      expect(new Date(after[0]!.updatedAt).getTime()).toBe(
        new Date(before[0]!.updatedAt).getTime(),
      );
      expect(after[0]!.version).toBe(before[0]!.version);
      expect(
        summary.frameworks.find((framework: { framework: string }) => {
          return (
            framework.framework === KubernetesComplianceFramework.PssBaseline
          );
        })?.failingControls,
      ).toEqual(
        expect.arrayContaining([
          {
            requirement: "Privileged Containers",
            title: "Privileged Containers",
            failingCount: 2,
          },
        ]),
      );
    });

    test("the job's run scores the clusters due, the one due longest first, and leaves one not due", async () => {
      const fresh: ObjectID = await insertCluster("fresh", {
        refreshedAt: new Date(NOW.getTime() - 60 * 1000),
        dueAt: new Date(NOW.getTime() + 5 * 60 * 60 * 1000),
      });
      const silentOld: ObjectID = await insertCluster("silent-old", {
        connected: false,
        refreshedAt: new Date(NOW.getTime() - 7 * 60 * 60 * 1000),
        dueAt: new Date(NOW.getTime() - 60 * 60 * 1000),
      });
      const scored: Array<string> = [];
      const readCompliance: (
        data: Parameters<typeof KubernetesClusterCompliance.readCompliance>[0],
      ) => Promise<KubernetesComplianceResponse> =
        KubernetesClusterCompliance.readCompliance.bind(
          KubernetesClusterCompliance,
        );
      jest
        .spyOn(KubernetesClusterCompliance, "readCompliance")
        .mockImplementation(
          async (
            data: Parameters<
              typeof KubernetesClusterCompliance.readCompliance
            >[0],
          ) => {
            scored.push(data.cluster.name);
            return await readCompliance(data);
          },
        );

      const result: ComplianceSummaryRefreshResult =
        await KubernetesClusterComplianceSummary.refreshDueClusters({
          now: NOW,
        });
      const rows: Array<{ _id: string; complianceSummaryRefreshedAt: Date }> =
        await database.query(
          `SELECT "_id", "complianceSummaryRefreshedAt" FROM "${schema}"."KubernetesCluster"`,
        );
      const refreshedAt: (id: ObjectID) => string = (id: ObjectID): string => {
        return new Date(
          rows.find((row: { _id: string }) => {
            return row._id === id.toString();
          })!.complianceSummaryRefreshedAt,
        ).toISOString();
      };

      expect(result).toEqual({ refreshed: 2, failed: 0, left: 0 });
      // prod-eu has been due since it was made, silent-old for an hour.
      expect(scored).toEqual(["prod-eu", "silent-old"]);
      expect(refreshedAt(clusterId)).toBe(NOW.toISOString());
      expect(refreshedAt(silentOld)).toBe(NOW.toISOString());
      expect(refreshedAt(fresh)).toBe(
        new Date(NOW.getTime() - 60 * 1000).toISOString(),
      );
    });
  });

  /*
   * #12345: a cluster is scored again when what its compliance reads
   * changed, and otherwise by its summary's max age - not every fifteen
   * minutes whatever happened - and the job reads only the clusters due.
   */
  describe("when a cluster is scored again (#12345)", () => {
    interface Schedule {
      refreshedAt: Date | null;
      dueAt: Date;
      inventoryChangedAt: Date | null;
      databaseNow: Date;
    }

    async function scheduleOf(id: ObjectID = clusterId): Promise<Schedule> {
      const rows: Array<Schedule> = await database.query(
        `SELECT "complianceSummaryRefreshedAt" AS "refreshedAt",
                "complianceSummaryDueAt" AS "dueAt",
                "inventoryChangedAt", now() AS "databaseNow"
           FROM "${schema}"."KubernetesCluster" WHERE "_id" = $1`,
        [id.toString()],
      );

      return rows[0]!;
    }

    function minutesBetween(from: Date | null, to: Date | null): number {
      return (new Date(to!).getTime() - new Date(from!).getTime()) / 60000;
    }

    /*
     * The clock moves on: every time the cluster's rows and its settings
     * hold moves back as much, so the database's own now() - which the
     * marks write - and the job's agree.
     */
    async function travel(minutes: number): Promise<void> {
      await database.query(
        `UPDATE "${schema}"."KubernetesCluster"
            SET "complianceSummaryDueAt" = "complianceSummaryDueAt" - make_interval(mins => $1::int),
                "complianceSummaryRefreshedAt" = "complianceSummaryRefreshedAt" - make_interval(mins => $1::int),
                "inventoryChangedAt" = "inventoryChangedAt" - make_interval(mins => $1::int)`,
        [minutes],
      );
      await database.query(
        `UPDATE "${schema}"."DataSecurityComplianceSetting"
            SET "expiresAt" = "expiresAt" - make_interval(mins => $1::int)`,
        [minutes],
      );
    }

    /*
     * A run of the job, now: after every change the test has made. A change
     * marks its cluster due with the database's now(), to the microsecond
     * (markComplianceSummaryDue); the job's now is a Date, to the
     * millisecond. Asked within the millisecond of a change, a run reads it
     * as not yet due - due at 12:00:00.000400, read at 12:00:00.000 - and
     * scores the cluster only on the run after. So the run starts once the
     * clock has left the millisecond it is asked in, as the job's next run
     * always has.
     */
    async function run(): Promise<ComplianceSummaryRefreshResult> {
      const asked: number = Date.now();

      while (Date.now() <= asked) {
        await new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, 1);
        });
      }

      return await KubernetesClusterComplianceSummary.refreshDueClusters({
        now: new Date(),
      });
    }

    // The agent's pull of the cluster.
    async function pull(
      resources: Array<ParsedKubernetesResource>,
      cluster: ObjectID = clusterId,
    ): Promise<void> {
      await KubernetesResourceService.bulkUpsert({
        projectId: PROJECT_ID,
        kubernetesClusterId: cluster,
        resources,
      });
    }

    async function privilegedFailing(): Promise<number> {
      const throughModel: KubernetesCluster | null =
        await KubernetesClusterService.findOneById({
          id: clusterId,
          select: { complianceSummary: true },
          props: { isRoot: true },
        });
      const summary: KubernetesComplianceSummary | null =
        readKubernetesComplianceSummary(throughModel?.complianceSummary);

      return (
        summary?.frameworks
          .find((framework: { framework: string }): boolean => {
            return (
              framework.framework === KubernetesComplianceFramework.PssBaseline
            );
          })
          ?.failingControls.find((control: { requirement: string }) => {
            return control.requirement === "Privileged Containers";
          })?.failingCount || 0
      );
    }

    test("a reporting cluster nothing changed on is not scored again for five hours or more, and is by its max age", async () => {
      expect(await run()).toEqual({ refreshed: 1, failed: 0, left: 0 });

      const scored: Schedule = await scheduleOf();
      const dueIn: number = minutesBetween(scored.refreshedAt, scored.dueAt);

      expect(dueIn).toBeGreaterThanOrEqual(
        KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_MINUTES -
          KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_SPREAD_MINUTES,
      );
      expect(dueIn).toBeLessThanOrEqual(
        KUBERNETES_COMPLIANCE_SUMMARY_MAX_AGE_MINUTES,
      );

      // Its agent pulls every five minutes, saying the same: nothing is due.
      let elapsed: number = 0;
      while (elapsed + 5 < dueIn) {
        await travel(5);
        elapsed += 5;
        await pull(inventory());
        expect((await run()).refreshed).toBe(0);
      }

      const unchanged: Schedule = await scheduleOf();
      expect(new Date(unchanged.inventoryChangedAt!).getTime()).toBe(
        new Date(scored.inventoryChangedAt!).getTime() - elapsed * 60000,
      );
      expect(elapsed).toBeGreaterThanOrEqual(295);

      // The run after its due time scores it.
      await travel(5);
      expect(await run()).toEqual({ refreshed: 1, failed: 0, left: 0 });
      expect(
        minutesBetween((await scheduleOf()).refreshedAt, new Date()),
      ).toBeLessThan(1);
    });

    test("an inventory change is scored within one run: at once when it was scored long ago, else fifteen minutes after", async () => {
      await run();
      expect(await privilegedFailing()).toBe(2);

      // Two minutes on, someone makes the API's pod privileged.
      await travel(2);
      await pull(inventory({ apiPrivileged: true }));

      const marked: Schedule = await scheduleOf();
      expect(minutesBetween(marked.refreshedAt, marked.dueAt)).toBeCloseTo(
        KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES,
        5,
      );
      await travel(5);
      expect((await run()).refreshed).toBe(0);
      await travel(8);
      expect((await run()).refreshed).toBe(1);
      expect(await privilegedFailing()).toBe(3);

      // An hour on, it is made hardened again: due at once.
      await travel(60);
      await pull(inventory());
      const again: Schedule = await scheduleOf();
      expect(
        minutesBetween(again.dueAt, again.databaseNow),
      ).toBeGreaterThanOrEqual(0);
      expect((await run()).refreshed).toBe(1);
      expect(await privilegedFailing()).toBe(2);
    });

    test("a compliance setting changed through the API, not the cluster's page, shows in its summary within one run", async () => {
      await run();
      await travel(30);
      expect(await privilegedFailing()).toBe(2);

      // Accepted, through the settings service the API writes with.
      const made: DataSecurityComplianceSetting = await accept({});
      expect((await run()).refreshed).toBe(1);
      expect(await privilegedFailing()).toBe(1);

      // Revoked.
      await travel(30);
      await DataSecurityComplianceSettingService.updateOneById({
        id: made.id!,
        data: { isEnabled: true },
        props: { isRoot: true, userId: RENEWING_USER },
      });
      expect((await run()).refreshed).toBe(1);
      expect(await privilegedFailing()).toBe(2);

      // Accepted again, then removed.
      await travel(30);
      await DataSecurityComplianceSettingService.updateOneById({
        id: made.id!,
        data: { isEnabled: false },
        props: { isRoot: true, userId: RENEWING_USER },
      });
      expect((await run()).refreshed).toBe(1);
      expect(await privilegedFailing()).toBe(1);
      await travel(30);
      await DataSecurityComplianceSettingService.deleteOneById({
        id: made.id!,
        props: { isRoot: true },
      });
      expect((await run()).refreshed).toBe(1);
      expect(await privilegedFailing()).toBe(2);
      // Nothing else is due.
      expect((await run()).refreshed).toBe(0);
    });

    test("an accepted finding that expires is scored when it does", async () => {
      const expiresAt: Date = new Date(Date.now() + 45 * 60000);
      await accept({ expiresAt });
      await run();

      const scored: Schedule = await scheduleOf();
      expect(new Date(scored.dueAt).getTime()).toBe(expiresAt.getTime());
      expect(await privilegedFailing()).toBe(1);

      await travel(40);
      expect((await run()).refreshed).toBe(0);
      await travel(6);
      expect((await run()).refreshed).toBe(1);
      // It fails again.
      expect(await privilegedFailing()).toBe(2);
    });

    test("a change that lands while a cluster is scored keeps it due: the answer is not trusted for hours", async () => {
      const cluster: ComplianceSummaryCluster = {
        id: clusterId,
        projectId: PROJECT_ID,
        name: "prod-eu",
        provider: null,
      };

      // Nothing lands: due by its max age.
      let mark: string | null =
        await KubernetesClusterComplianceSummary.readChangeMark(clusterId);
      let refreshedAt: Date = new Date();
      await KubernetesClusterComplianceSummary.store({
        clusterId,
        compliance: await read(refreshedAt),
        refreshedAt,
        changeMark: mark,
      });
      expect(
        minutesBetween(refreshedAt, (await scheduleOf()).dueAt),
      ).toBeGreaterThanOrEqual(300);

      // An agent's pull lands after the scoring read the inventory.
      await travel(30);
      mark = await KubernetesClusterComplianceSummary.readChangeMark(clusterId);
      refreshedAt = new Date();
      const before: KubernetesComplianceResponse = await read(refreshedAt);
      await pull(inventory({ apiPrivileged: true }));
      await KubernetesClusterComplianceSummary.store({
        clusterId,
        compliance: before,
        refreshedAt,
        changeMark: mark,
      });
      expect(
        minutesBetween(refreshedAt, (await scheduleOf()).dueAt),
      ).toBeLessThanOrEqual(KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES);
      await travel(15);
      expect((await run()).refreshed).toBe(1);
      expect(await privilegedFailing()).toBe(3);

      // A setting lands while a cluster that is due already is scored.
      await travel(400);
      expect((await scheduleOf()).dueAt.getTime()).toBeLessThan(Date.now());
      mark = await KubernetesClusterComplianceSummary.readChangeMark(clusterId);
      refreshedAt = new Date();
      const beforeSetting: KubernetesComplianceResponse =
        await read(refreshedAt);
      await accept({});
      await KubernetesClusterComplianceSummary.store({
        clusterId,
        compliance: beforeSetting,
        refreshedAt,
        changeMark: mark,
      });
      expect(
        new Date((await scheduleOf()).dueAt).getTime(),
      ).toBeLessThanOrEqual(Date.now());
      expect(await privilegedFailing()).toBe(3);
      expect((await run()).refreshed).toBe(1);
      expect(await privilegedFailing()).toBe(2);

      // The job's own scoring reads its mark first, the same way.
      expect(
        (await KubernetesClusterComplianceSummary.refresh(cluster, new Date()))
          .frameworks.length,
      ).toBeGreaterThan(0);
    });

    test("the job reads at most its cap from 20,000 clusters, the one due longest first, by the index: never the fleet", async () => {
      await database.query(
        `INSERT INTO "${schema}"."KubernetesCluster"
           ("_id", "projectId", "name", "slug", "clusterIdentifier", "version",
            "otelCollectorStatus", "isArchived", "complianceSummaryDueAt",
            "createdAt", "updatedAt")
         SELECT gen_random_uuid(), $1, 'fleet-' || i, 'fleet-' || i,
                'fleet-' || i, 1, 'connected', i % 50 = 0,
                CASE WHEN i <= 150 THEN $2::timestamptz - make_interval(mins => i)
                     ELSE $2::timestamptz + make_interval(mins => i) END,
                $3::timestamptz + make_interval(secs => i),
                $3::timestamptz + make_interval(secs => i)
           FROM generate_series(1, 20000) AS i`,
        [PROJECT_ID.toString(), NOW, new Date("2025-01-01T00:00:00.000Z")],
      );
      await database.query(`ANALYZE "${schema}"."KubernetesCluster"`);

      const statements: Array<{ sql: string; parameters: Array<unknown> }> = [];
      const rowsReturned: Array<number> = [];
      const query: typeof database.manager.query = database.manager.query.bind(
        database.manager,
      );
      const spy: jest.SpyInstance = jest
        .spyOn(database.manager, "query")
        .mockImplementation(
          async (sql: string, parameters?: Array<unknown>) => {
            statements.push({ sql, parameters: parameters || [] });
            const result: unknown = await query(sql, parameters);
            rowsReturned.push(Array.isArray(result) ? result.length : 0);
            return result;
          },
        );

      const { due, dueCount } =
        await KubernetesClusterComplianceSummary.findDueClusters({
          now: NOW,
          limit: 100,
        });

      /*
       * prod-eu, due since it was made, then the fleet's due ones, the
       * one due longest first. They are the oldest made: read newest
       * first and 10,000 at a time, as the job read the fleet before,
       * none of them was ever looked at.
       */
      expect(due).toHaveLength(100);
      expect(dueCount).toBe(148);
      expect(
        due.slice(0, 4).map((cluster: ComplianceSummaryCluster): string => {
          return cluster.name;
        }),
      ).toEqual(["prod-eu", "fleet-149", "fleet-148", "fleet-147"]);
      // Archived clusters are left out.
      expect(
        due.filter((cluster: ComplianceSummaryCluster): boolean => {
          return ["fleet-50", "fleet-100"].includes(cluster.name);
        }),
      ).toEqual([]);
      // Two statements: the page, and - as it is full - how many are due.
      expect(statements).toHaveLength(2);
      expect(rowsReturned).toEqual([100, 1]);

      // The page is read by the index, as many rows as it returns.
      spy.mockRestore();
      const plan: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
        await database.query(
          `EXPLAIN (ANALYZE, FORMAT JSON) ${statements[0]!.sql}`,
          statements[0]!.parameters,
        );
      const nodes: Array<PlanNode> = flatten(plan[0]!["QUERY PLAN"][0]!.Plan);
      const scans: Array<PlanNode> = nodes.filter((node: PlanNode): boolean => {
        return node["Relation Name"] === "KubernetesCluster";
      });

      expect(scans).toHaveLength(1);
      expect(scans[0]!["Node Type"]).toBe("Index Scan");
      expect(scans[0]!["Index Name"]).toContain("complianceSummaryDueAt");
      expect(
        scans[0]!["Actual Rows"]! + (scans[0]!["Rows Removed by Filter"] || 0),
      ).toBeLessThanOrEqual(101);
    });

    test("one scoring reads each pod's spec once", async () => {
      // Forty pods whose specs are kept out of line, as a real pod's environment makes them.
      await pull(
        Array.from({ length: 40 }, (_: unknown, index: number) => {
          return bigPod(index);
        }),
      );

      // A connection of its own: its statistics are flushed before each count.
      const single: DataSource = new DataSource({
        ...(database.options as DataSourceOptions),
        extra: { max: 1, options: `-c search_path=${schema},public` },
      } as DataSourceOptions);
      await single.initialize();

      try {
        jest
          .spyOn(PostgresAppInstance, "getDataSource")
          .mockReturnValue(single);

        const toastPagesRead: () => Promise<number> =
          async (): Promise<number> => {
            await single.query("SELECT pg_stat_force_next_flush()");
            await single.query("SELECT pg_stat_clear_snapshot()");
            const rows: Array<{ pages: number }> = await single.query(
              `SELECT pg_stat_get_blocks_fetched(c."reltoastrelid")::int AS "pages"
                 FROM pg_class c WHERE c."oid" = $1::regclass`,
              [`"${schema}"."KubernetesResource"`],
            );
            return rows[0]!.pages;
          };

        // Each pod's spec read once, and nothing else: what a scoring may read.
        let before: number = await toastPagesRead();
        await single.query(
          `SELECT length("spec"::text) FROM "KubernetesResource"
            WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "kind" = 'Pod'`,
          [PROJECT_ID.toString(), clusterId.toString()],
        );
        const eachSpecOnce: number = (await toastPagesRead()) - before;

        before = await toastPagesRead();
        const response: KubernetesComplianceResponse = await read(new Date());
        const scoring: number = (await toastPagesRead()) - before;

        expect(response.podCount).toBe(42);
        expect(eachSpecOnce).toBeGreaterThanOrEqual(40);
        expect(scoring).toBeGreaterThan(0);
        expect(scoring).toBeLessThanOrEqual(eachSpecOnce);
      } finally {
        await single.destroy();
      }
    });

    test(
      "2,000 reporting clusters, 1% changing an hour: twelve hours on, no summary is late",
      async () => {
        // What is scored is not what this measures: every cluster's answer is the same.
        const answer: KubernetesComplianceResponse = await read(new Date());
        jest
          .spyOn(KubernetesClusterCompliance, "readCompliance")
          .mockResolvedValue(answer);
        await database.query(`DELETE FROM "${schema}"."KubernetesCluster"`);

        /*
         * Each scored within the last six hours, as a job that keeps up
         * leaves them: each due within its max age from now.
         */
        await database.query(
          `INSERT INTO "${schema}"."KubernetesCluster"
           ("_id", "projectId", "name", "slug", "clusterIdentifier", "version",
            "otelCollectorStatus", "complianceSummaryRefreshedAt",
            "complianceSummaryDueAt", "createdAt", "updatedAt")
         SELECT gen_random_uuid(), $1, 'reporting-' || i, 'reporting-' || i,
                'reporting-' || i, 1, 'connected',
                now() + make_interval(secs => (i * 9973) % 19800) - make_interval(mins => 300 + i % 60),
                now() + make_interval(secs => (i * 9973) % 19800),
                now(), now()
           FROM generate_series(1, 2000) AS i`,
          [PROJECT_ID.toString()],
        );
        const clusters: Array<{ _id: string }> = await database.query(
          `SELECT "_id" FROM "${schema}"."KubernetesCluster" ORDER BY "name"`,
        );

        let scorings: number = 0;
        let mostInARun: number = 0;
        let longestDue: number = 0;
        let changes: number = 0;

        for (let step: number = 1; step <= 144; step++) {
          await travel(5);

          // Two clusters' inventories change each run: 24 an hour, 1.2%.
          for (const offset of [0, 1000]) {
            const cluster: ObjectID = new ObjectID(
              clusters[(step * 7 + offset) % clusters.length]!._id,
            );
            await pull(
              [
                snapshot("namespaces", {
                  kind: "Namespace",
                  metadata: {
                    name: "team",
                    uid: `ns-${cluster.toString()}`,
                    labels: { revision: String(step) },
                  },
                  status: { phase: "Active" },
                }),
              ],
              cluster,
            );
            changes += 1;
          }

          const waited: Array<{ minutes: number | null }> =
            await database.query(
              `SELECT max(extract(epoch FROM now() - "complianceSummaryDueAt")) / 60 AS "minutes"
             FROM "${schema}"."KubernetesCluster"
            WHERE "complianceSummaryDueAt" <= now()`,
            );
          longestDue = Math.max(longestDue, Number(waited[0]!.minutes || 0));

          const result: ComplianceSummaryRefreshResult = await run();

          expect(result.failed).toBe(0);
          expect(result.left).toBe(0);
          scorings += result.refreshed;
          mostInARun = Math.max(mostInARun, result.refreshed);
        }

        /*
         * Every cluster due is scored by the run after: none waits a run's
         * five minutes, far inside the margin after which its row says late.
         */
        expect(longestDue).toBeLessThanOrEqual(6);
        expect(longestDue).toBeLessThan(
          KUBERNETES_COMPLIANCE_SUMMARY_LATE_MINUTES,
        );
        expect(mostInARun).toBeLessThan(100);
        expect(changes).toBe(288);
        /*
         * About two scorings each, twelve hours on, and one for each change:
         * scored every fifteen minutes, the 2,000 would have needed 96,000,
         * where the job can do 14,400.
         */
        expect(scorings).toBeGreaterThan(3800);
        expect(scorings).toBeLessThan(5200);
      },
      10 * 60 * 1000,
    );
  });
});

interface PlanNode {
  "Node Type": string;
  "Relation Name"?: string;
  "Index Name"?: string;
  "Actual Rows"?: number;
  "Rows Removed by Filter"?: number;
  Plans?: Array<PlanNode>;
}

function flatten(node: PlanNode): Array<PlanNode> {
  return [node, ...(node.Plans || []).flatMap(flatten)];
}

/*
 * Hex the compressor cannot shrink much, so a pod's spec stays several
 * kilobytes and is kept out of line, as a real pod's environment makes it.
 */
function noise(seed: number, length: number): string {
  let text: string = "";
  for (let block: number = 0; text.length < length; block++) {
    text += createHash("sha256").update(`${seed}:${block}`).digest("hex");
  }
  return text.substring(0, length);
}

function bigPod(index: number): ParsedKubernetesResource {
  return snapshot("pods", {
    kind: "Pod",
    metadata: {
      name: `worker-5f6d7-${index}`,
      namespace: "batch",
      uid: `big-${index}`,
      labels: { "pod-template-hash": "5f6d7" },
      ownerReferences: [
        { kind: "ReplicaSet", name: "worker-5f6d7", uid: "rs-9" },
      ],
    },
    spec: {
      ...(HARDENED_POD_SPEC as Record<string, PlainValue>),
      nodeName: "node-1",
      containers: [
        {
          name: "worker",
          image: "ghcr.io/acme/worker:3",
          env: [{ name: "SIGNING_KEYS", value: noise(index, 6000) }],
        },
      ],
    },
    status: { phase: "Running" },
  });
}
