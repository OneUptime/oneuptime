import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import KubernetesContainerService, {
  ParsedKubernetesContainer,
} from "../../../Server/Services/KubernetesContainerService";
import KubernetesResourceService, {
  KubernetesInventoryObjectRef,
  getKubernetesFullSnapshotDueAfter,
  getKubernetesInventoryKey,
} from "../../../Server/Services/KubernetesResourceService";
import logger from "../../../Server/Utils/Logger";
import { ParsedKubernetesResource } from "../../../Types/Kubernetes/KubernetesInventoryExtractor";
import { KubernetesHealthSeverity } from "../../../Types/Kubernetes/KubernetesHealth";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { createHash } from "crypto";
import { DataSource } from "typeorm";

/*
 * WHAT A KUBERNETES INVENTORY SNAPSHOT WRITES TO POSTGRES WHEN IT SAYS THE
 * SAME AGAIN (#12344).
 *
 * The agent pulls every Pod, Node, workload, claim and autoscaler in full
 * every five minutes, and nearly all of them say the same each time. The
 * upsert used to write every column of every row on every pull: a pod's
 * spec and status - kilobytes, kept out of line in the table's TOAST
 * relation - again, with the WAL to match, and updatedAt moved every time.
 * Now the snapshot's hashes are compared, and an object that says the same
 * again writes only that it was seen. These run the services' own
 * statements and count what they write (pg_stat's TOAST tuples, WAL bytes):
 *
 *   - an identical pull writes no JSON - no TOAST tuple - and leaves each
 *     row's hashes and updatedAt, while lastSeenAt moves;
 *   - a pod whose status changes, or whose container restarts, is written
 *     on the first pull that says so, and nothing else of it is;
 *   - the cluster's inventoryChangedAt moves when an object appears or
 *     goes, or what one declares changes, or a node's status does - not
 *     for a pull that only says the same, nor an autoscaler's readings;
 *   - the stale sweep (15 minutes) never removes an object every pull
 *     still sends, and removes the one they stopped sending;
 *   - after three identical pulls, every pod and container was seen by the
 *     last one: DatabaseServer:DiscoverContainerDatabases counts a member
 *     only within four minutes of its parent's newest row;
 *   - a snapshot older than the row changes nothing, and a row written
 *     before the hashes existed is written once more, then left alone;
 *   - with the room the migrations keep on each page (fillfactor 80,
 *     1809188470000-SetKubernetesInventoryFillfactor), and no index naming
 *     lastSeenAt or updatedAt, an hour of identical pulls are HOT updates
 *     once the tables have settled: no index entry, a fifth of the WAL
 *     they write at the default fillfactor of 100.
 *
 * Opt in as KubernetesResourceHealthPostgres does, with
 * RUN_POSTGRES_KUBERNETES_HEALTH_TESTS=true against a database the
 * registered migrations have been applied to, e.g. from packages/Common:
 *
 *   RUN_POSTGRES_KUBERNETES_HEALTH_TESTS=true \
 *   KUBERNETES_HEALTH_TEST_DATABASE_HOST=127.0.0.1 \
 *   KUBERNETES_HEALTH_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/Services/KubernetesInventoryWritesPostgres.test.ts --forceExit
 *
 * CI runs it beside that suite in .github/workflows/postgres-schema-drift.yaml.
 * It works on structure-only clones of the migrated tables (LIKE does not
 * copy the fillfactor, so each test sets the migrated one), emptied by
 * TRUNCATE before each test, in a uniquely named schema dropped afterwards,
 * over one connection, so each statement's counts are flushed before they
 * are read (pg_stat_force_next_flush).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_KUBERNETES_HEALTH_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "KubernetesCluster",
  "KubernetesResource",
  "KubernetesContainer",
];
const PROJECT_ID: ObjectID = ObjectID.generate();
const CLUSTER_ID: ObjectID = ObjectID.generate();
const PODS: number = 60;
const T0: Date = new Date("2026-12-03T12:00:00.000Z");
const MINUTE_MS: number = 60 * 1000;
// DatabaseServer:DiscoverContainerDatabases' MEMBER_FRESHNESS_WINDOW_MS.
const MEMBER_FRESHNESS_WINDOW_MS: number = 4 * MINUTE_MS;

function minutesAfterT0(minutes: number): Date {
  return new Date(T0.getTime() + minutes * MINUTE_MS);
}

/*
 * Hex the compressor cannot shrink much, so a pod's spec stays several
 * kilobytes and is kept out of line, as a real pod's environment and
 * volumes are.
 */
function noise(seed: number, length: number): string {
  let text: string = "";
  for (let block: number = 0; text.length < length; block++) {
    text += createHash("sha256").update(`${seed}:${block}`).digest("hex");
  }
  return text.substring(0, length);
}

interface PodState {
  image?: string | undefined;
  restartCount?: number | undefined;
  phase?: string | undefined;
  uid?: string | undefined;
}

function podName(index: number): string {
  return `checkout-7d9f8c6b5d-${index.toString().padStart(3, "0")}`;
}

function pod(
  index: number,
  seenAt: Date,
  state: PodState = {},
): ParsedKubernetesResource {
  const image: string = state.image || "registry/checkout:1.4.2";
  return {
    kind: "Pod",
    namespaceKey: "payments",
    name: podName(index),
    uid: state.uid || `pod-uid-${index}`,
    phase: state.phase || "Running",
    isReady: null,
    hasMemoryPressure: null,
    hasDiskPressure: null,
    hasPidPressure: null,
    labels: { app: "checkout", "pod-template-hash": "7d9f8c6b5d" },
    annotations: { "checksum/config": noise(index, 64) },
    ownerReferences: {
      items: [{ kind: "ReplicaSet", name: "checkout-7d9f8c6b5d", uid: "rs" }],
    } as unknown as JSONObject,
    spec: {
      nodeName: "node-1",
      serviceAccountName: "checkout",
      containers: [
        {
          name: "checkout",
          image: image,
          env: [{ name: "SIGNING_KEYS", value: noise(1000 + index, 6000) }],
        },
      ],
    } as unknown as JSONObject,
    containerCount: 1,
    status: {
      phase: state.phase || "Running",
      podIP: `10.42.0.${index}`,
      containerStatuses: [
        {
          name: "checkout",
          image: image,
          ready: true,
          restartCount: state.restartCount ?? 0,
          state: { running: { startedAt: "2026-12-01T08:00:30Z" } },
        },
      ],
    } as unknown as JSONObject,
    lastSeenAt: seenAt,
    resourceCreationTimestamp: new Date("2026-12-01T08:00:00.000Z"),
    healthSeverity: null,
  };
}

function container(
  index: number,
  seenAt: Date,
  state: PodState = {},
): ParsedKubernetesContainer {
  return {
    podNamespaceKey: "payments",
    podName: podName(index),
    name: "checkout",
    image: state.image || "registry/checkout:1.4.2",
    state: "running",
    reason: null,
    isReady: true,
    restartCount: state.restartCount ?? 0,
    memoryLimitBytes: 512 * 1024 * 1024,
    lastSeenAt: seenAt,
  };
}

function node(seenAt: Date, isReady: boolean = true): ParsedKubernetesResource {
  return {
    kind: "Node",
    namespaceKey: "",
    name: "node-1",
    uid: "node-uid-1",
    phase: null,
    isReady: isReady,
    hasMemoryPressure: false,
    hasDiskPressure: false,
    hasPidPressure: false,
    labels: { "kubernetes.io/hostname": "node-1" },
    annotations: null,
    ownerReferences: null,
    spec: { unschedulable: false, taints: [] } as unknown as JSONObject,
    containerCount: null,
    status: {
      conditions: [
        {
          type: "Ready",
          status: isReady ? "True" : "False",
          lastTransitionTime: "2026-12-01T07:00:00Z",
        },
      ],
      nodeInfo: { kubeletVersion: "v1.31.4", osImage: "Ubuntu 24.04" },
    } as unknown as JSONObject,
    lastSeenAt: seenAt,
    resourceCreationTimestamp: new Date("2026-11-01T00:00:00.000Z"),
    healthSeverity: null,
  };
}

function autoscaler(
  seenAt: Date,
  currentCpu: number,
): ParsedKubernetesResource {
  return {
    kind: "HorizontalPodAutoscaler",
    namespaceKey: "payments",
    name: "checkout",
    uid: "hpa-uid-1",
    phase: null,
    isReady: null,
    hasMemoryPressure: null,
    hasDiskPressure: null,
    hasPidPressure: null,
    labels: null,
    annotations: null,
    ownerReferences: null,
    spec: { minReplicas: 2, maxReplicas: 10 } as unknown as JSONObject,
    containerCount: null,
    status: {
      currentReplicas: 3,
      desiredReplicas: 3,
      currentCPUUtilizationPercentage: currentCpu,
    } as unknown as JSONObject,
    lastSeenAt: seenAt,
    resourceCreationTimestamp: new Date("2026-11-01T00:00:00.000Z"),
    healthSeverity: null,
  };
}

interface PullOptions {
  // How each pod says it is, by index; the same as ever when absent.
  pods?: ((index: number) => PodState) | undefined;
  nodeReady?: boolean | undefined;
  autoscalerCpu?: number | undefined;
  // Pods the pull no longer sends.
  without?: Array<number> | undefined;
  // Pods the pull sends beyond the usual ones.
  extraPods?: Array<number> | undefined;
}

interface StoredRow {
  kind: string;
  name: string;
  uid: string | null;
  labels: JSONObject | null;
  ownerReferences: JSONObject | null;
  spec: JSONObject | null;
  status: JSONObject | null;
  specFingerprint: string | null;
  statusFingerprint: string | null;
  specChangedAt: Date | null;
  updatedAt: Date;
  lastSeenAt: Date;
}

interface StoredContainer {
  podName: string;
  restartCount: number | null;
  updatedAt: Date;
  lastSeenAt: Date;
}

interface TableCounts {
  // Tuples inserted into the table's TOAST relation: JSON written out of line.
  toastInserted: number;
  updated: number;
  hotUpdated: number;
}

interface Writes {
  resource: TableCounts;
  container: TableCounts;
  walBytes: number;
}

describePostgres("What a Kubernetes inventory pull writes on Postgres", () => {
  const schema: string = `k8s_writes_${ObjectID.generate().toString().replace(/-/g, "")}`;
  let database: DataSource;

  async function pull(seenAt: Date, options: PullOptions = {}): Promise<void> {
    const indexes: Array<number> = [];
    for (let index: number = 0; index < PODS; index++) {
      if (!(options.without || []).includes(index)) {
        indexes.push(index);
      }
    }
    indexes.push(...(options.extraPods || []));

    const stateOf: (index: number) => PodState = (index: number): PodState => {
      return options.pods ? options.pods(index) : {};
    };

    await KubernetesResourceService.bulkUpsert({
      projectId: PROJECT_ID,
      kubernetesClusterId: CLUSTER_ID,
      resources: [
        ...indexes.map((index: number): ParsedKubernetesResource => {
          return pod(index, seenAt, stateOf(index));
        }),
        node(seenAt, options.nodeReady ?? true),
        autoscaler(seenAt, options.autoscalerCpu ?? 41),
      ],
    });
    await KubernetesContainerService.bulkUpsert({
      projectId: PROJECT_ID,
      kubernetesClusterId: CLUSTER_ID,
      containers: indexes.map((index: number): ParsedKubernetesContainer => {
        return container(index, seenAt, stateOf(index));
      }),
    });
  }

  async function rows(): Promise<Map<string, StoredRow>> {
    const stored: Array<StoredRow> = await database.query(
      `SELECT "kind", "name", "uid", "labels", "ownerReferences", "spec",
                "status", "specFingerprint",
                "statusFingerprint", "specChangedAt", "updatedAt", "lastSeenAt"
           FROM "${schema}"."KubernetesResource"
          WHERE "kubernetesClusterId" = $1`,
      [CLUSTER_ID.toString()],
    );
    const byName: Map<string, StoredRow> = new Map();
    for (const row of stored) {
      byName.set(`${row.kind}/${row.name}`, row);
    }
    return byName;
  }

  async function containers(): Promise<Map<string, StoredContainer>> {
    const stored: Array<StoredContainer> = await database.query(
      `SELECT "podName", "restartCount", "updatedAt", "lastSeenAt"
           FROM "${schema}"."KubernetesContainer"
          WHERE "kubernetesClusterId" = $1`,
      [CLUSTER_ID.toString()],
    );
    const byPod: Map<string, StoredContainer> = new Map();
    for (const row of stored) {
      byPod.set(row.podName, row);
    }
    return byPod;
  }

  async function inventoryChangedAt(): Promise<Date | null> {
    const stored: Array<{ inventoryChangedAt: Date | null }> =
      await database.query(
        `SELECT "inventoryChangedAt" FROM "${schema}"."KubernetesCluster" WHERE "_id" = $1`,
        [CLUSTER_ID.toString()],
      );
    return stored[0]?.inventoryChangedAt ?? null;
  }

  async function countsOf(table: string): Promise<TableCounts> {
    const stored: Array<TableCounts> = await database.query(
      `SELECT pg_stat_get_tuples_inserted(c."reltoastrelid")::int AS "toastInserted",
                pg_stat_get_tuples_updated(c."oid")::int AS "updated",
                pg_stat_get_tuples_hot_updated(c."oid")::int AS "hotUpdated"
           FROM pg_class c
          WHERE c."oid" = $1::regclass`,
      [`"${schema}"."${table}"`],
    );
    return stored[0]!;
  }

  async function flushedCounts(): Promise<Record<string, TableCounts>> {
    await database.query("SELECT pg_stat_force_next_flush()");
    await database.query("SELECT pg_stat_clear_snapshot()");
    return {
      KubernetesResource: await countsOf("KubernetesResource"),
      KubernetesContainer: await countsOf("KubernetesContainer"),
    };
  }

  async function walPosition(): Promise<string> {
    const stored: Array<{ lsn: string }> = await database.query(
      `SELECT pg_current_wal_insert_lsn()::text AS "lsn"`,
    );
    return stored[0]!.lsn;
  }

  function difference(after: TableCounts, before: TableCounts): TableCounts {
    return {
      toastInserted: after.toastInserted - before.toastInserted,
      updated: after.updated - before.updated,
      hotUpdated: after.hotUpdated - before.hotUpdated,
    };
  }

  // What one write cost: what it wrote to each table, and the WAL.
  async function writesOf(write: () => Promise<void>): Promise<Writes> {
    const before: Record<string, TableCounts> = await flushedCounts();
    const walBefore: string = await walPosition();
    await write();
    const walAfter: string = await walPosition();
    const after: Record<string, TableCounts> = await flushedCounts();
    const wal: Array<{ bytes: string }> = await database.query(
      `SELECT pg_wal_lsn_diff($1::pg_lsn, $2::pg_lsn)::bigint::text AS "bytes"`,
      [walAfter, walBefore],
    );
    return {
      resource: difference(
        after["KubernetesResource"]!,
        before["KubernetesResource"]!,
      ),
      container: difference(
        after["KubernetesContainer"]!,
        before["KubernetesContainer"]!,
      ),
      walBytes: Number(wal[0]!.bytes),
    };
  }

  function sum(writes: Array<Writes>): Writes {
    const add: (a: TableCounts, b: TableCounts) => TableCounts = (
      a: TableCounts,
      b: TableCounts,
    ): TableCounts => {
      return {
        toastInserted: a.toastInserted + b.toastInserted,
        updated: a.updated + b.updated,
        hotUpdated: a.hotUpdated + b.hotUpdated,
      };
    };
    const zero: TableCounts = { toastInserted: 0, updated: 0, hotUpdated: 0 };
    return writes.reduce(
      (total: Writes, one: Writes): Writes => {
        return {
          resource: add(total.resource, one.resource),
          container: add(total.container, one.container),
          walBytes: total.walBytes + one.walBytes,
        };
      },
      { resource: zero, container: zero, walBytes: 0 },
    );
  }

  // The room the migrations keep on a table's pages; null for the default of 100.
  async function migratedFillfactor(table: string): Promise<number | null> {
    const stored: Array<{ reloptions: Array<string> | null }> =
      await database.query(
        `SELECT reloptions FROM pg_class WHERE oid = $1::regclass`,
        [`public."${table}"`],
      );
    const option: string | undefined = (stored[0]?.reloptions || []).find(
      (candidate: string): boolean => {
        return candidate.startsWith("fillfactor=");
      },
    );
    return option ? Number(option.split("=")[1]) : null;
  }

  async function setFillfactor(
    table: string,
    fillfactor: number | null,
  ): Promise<void> {
    await database.query(
      fillfactor === null
        ? `ALTER TABLE "${schema}"."${table}" RESET (fillfactor)`
        : `ALTER TABLE "${schema}"."${table}" SET (fillfactor = ${fillfactor})`,
    );
  }

  // As autovacuum does a table every pull rewrites, when the test says.
  async function vacuum(): Promise<void> {
    await database.query(`VACUUM "${schema}"."KubernetesResource"`);
    await database.query(`VACUUM "${schema}"."KubernetesContainer"`);
  }

  /*
   * Two hours of identical pulls, five minutes apart, a vacuum after each:
   * the first hour settles the tables into their room, the second is how
   * they stay.
   */
  async function twoHoursOfIdenticalPulls(): Promise<{
    firstHour: Writes;
    secondHour: Writes;
    perPull: Array<Writes>;
  }> {
    await pull(T0);
    await vacuum();
    const perPull: Array<Writes> = [];
    for (let index: number = 1; index <= 24; index++) {
      perPull.push(
        await writesOf(async () => {
          await pull(minutesAfterT0(5 * index));
        }),
      );
      await vacuum();
    }
    return {
      firstHour: sum(perPull.slice(0, 12)),
      secondHour: sum(perPull.slice(12)),
      perPull,
    };
  }

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["KUBERNETES_HEALTH_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["KUBERNETES_HEALTH_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["KUBERNETES_HEALTH_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      // One connection: a statement's counts are flushed before it answers.
      extra: { options: `-c search_path=${schema},public`, max: 1 },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    for (const table of TABLES) {
      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
      // Vacuum, when it comes, is not what these count.
      await database.query(
        `ALTER TABLE "${schema}"."${table}" SET (autovacuum_enabled = false)`,
      );
    }

    // A pod's spec is kept out of line, in the table's TOAST relation.
    const toast: Array<{ hasToast: boolean }> = await database.query(
      `SELECT c."reltoastrelid" <> 0 AS "hasToast" FROM pg_class c WHERE c."oid" = $1::regclass`,
      [`"${schema}"."KubernetesResource"`],
    );
    expect(toast[0]!.hasToast).toBe(true);
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    // Empty pages for every test: a HOT update needs room on its page.
    await database.query(
      `TRUNCATE ${TABLES.map((table: string): string => {
        return `"${schema}"."${table}"`;
      }).join(", ")}`,
    );
    for (const table of ["KubernetesResource", "KubernetesContainer"]) {
      await setFillfactor(table, await migratedFillfactor(table));
    }
    await database.query(
      `INSERT INTO "${schema}"."KubernetesCluster"
           ("_id", "projectId", "name", "slug", "clusterIdentifier", "version")
         VALUES ($1, $2, 'production', 'production', 'production', 1)`,
      [CLUSTER_ID.toString(), PROJECT_ID.toString()],
    );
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

  test("an identical pull writes no JSON: no TOAST tuple, the same hashes and updatedAt, a new lastSeenAt", async () => {
    const first: Writes = await writesOf(async () => {
      await pull(T0);
    });
    // Each pod's spec is out of line: the first pull wrote it there.
    expect(first.resource.toastInserted).toBeGreaterThanOrEqual(PODS);
    const before: Map<string, StoredRow> = await rows();
    const containersBefore: Map<string, StoredContainer> = await containers();
    expect(before.size).toBe(PODS + 2);

    const again: Writes = await writesOf(async () => {
      await pull(minutesAfterT0(5));
    });

    expect(again.resource.toastInserted).toBe(0);
    expect(again.container.toastInserted).toBe(0);

    const after: Map<string, StoredRow> = await rows();
    expect(after.size).toBe(PODS + 2);
    for (const [key, row] of after) {
      const was: StoredRow = before.get(key)!;
      expect(row.lastSeenAt).toEqual(minutesAfterT0(5));
      expect(row.updatedAt).toEqual(was.updatedAt);
      expect(row.specFingerprint).toBe(was.specFingerprint);
      expect(row.statusFingerprint).toBe(was.statusFingerprint);
      expect(row.specChangedAt).toEqual(was.specChangedAt);
      expect(row.spec).toEqual(was.spec);
      expect(row.status).toEqual(was.status);
      expect(row.specFingerprint).not.toBeNull();
    }
    for (const [podNameKey, row] of await containers()) {
      expect(row.lastSeenAt).toEqual(minutesAfterT0(5));
      expect(row.updatedAt).toEqual(
        containersBefore.get(podNameKey)!.updatedAt,
      );
    }

    // Each row is still updated - lastSeenAt moved - once.
    expect(again.resource.updated).toBe(PODS + 2);
    expect(again.container.updated).toBe(PODS);

    const third: Writes = await writesOf(async () => {
      await pull(minutesAfterT0(10));
    });
    expect(third.resource.toastInserted).toBe(0);

    /*
     * A pull where every pod rolled out a new image writes every spec
     * again, as each pull used to: the WAL an identical pull no longer
     * writes.
     */
    const rolledOut: Writes = await writesOf(async () => {
      await pull(minutesAfterT0(15), {
        pods: (): PodState => {
          return { image: "registry/checkout:1.4.3" };
        },
      });
    });
    expect(rolledOut.resource.toastInserted).toBeGreaterThanOrEqual(PODS);
    expect(again.walBytes * 2).toBeLessThan(rolledOut.walBytes);
    expect(third.walBytes * 2).toBeLessThan(rolledOut.walBytes);

    const described: (label: string, writes: Writes) => string = (
      label: string,
      writes: Writes,
    ): string => {
      return `${label}: ${writes.resource.toastInserted} TOAST tuples, ${writes.resource.updated} resource updates (${writes.resource.hotUpdated} HOT), ${writes.container.updated} container updates (${writes.container.hotUpdated} HOT), ${writes.walBytes} bytes of WAL`;
    };
    // eslint-disable-next-line no-console
    console.info(
      `A pull of ${PODS} pods, a node and an autoscaler. ${[
        described("first", first),
        described("the same again", again),
        described("and again", third),
        described("every pod rolled out", rolledOut),
      ].join("; ")}.`,
    );
  });

  test("a pod whose container restarted is written on the first pull that says so, and nothing else of it is", async () => {
    await pull(T0);
    const before: Map<string, StoredRow> = await rows();
    const containersBefore: Map<string, StoredContainer> = await containers();
    const changedAt: Date | null = await inventoryChangedAt();

    const restarted: Writes = await writesOf(async () => {
      await pull(minutesAfterT0(5), {
        pods: (index: number): PodState => {
          return index === 7 ? { restartCount: 1 } : {};
        },
      });
    });

    // Its status is small and in the row: no spec is written again.
    expect(restarted.resource.toastInserted).toBe(0);

    const after: Map<string, StoredRow> = await rows();
    const was: StoredRow = before.get(`Pod/${podName(7)}`)!;
    const now: StoredRow = after.get(`Pod/${podName(7)}`)!;
    expect(
      (now.status!["containerStatuses"] as Array<JSONObject>)[0]![
        "restartCount"
      ],
    ).toBe(1);
    expect(now.statusFingerprint).not.toBe(was.statusFingerprint);
    expect(now.updatedAt.getTime()).toBeGreaterThan(was.updatedAt.getTime());
    expect(now.specFingerprint).toBe(was.specFingerprint);
    expect(now.specChangedAt).toEqual(was.specChangedAt);
    expect(now.spec).toEqual(was.spec);

    for (const [key, row] of after) {
      if (key !== `Pod/${podName(7)}`) {
        expect(row.updatedAt).toEqual(before.get(key)!.updatedAt);
      }
    }

    const containersAfter: Map<string, StoredContainer> = await containers();
    expect(containersAfter.get(podName(7))!.restartCount).toBe(1);
    expect(
      containersAfter.get(podName(7))!.updatedAt.getTime(),
    ).toBeGreaterThan(containersBefore.get(podName(7))!.updatedAt.getTime());
    expect(containersAfter.get(podName(8))!.updatedAt).toEqual(
      containersBefore.get(podName(8))!.updatedAt,
    );

    // A restart changes what the pod says of itself, not what it declares.
    expect(await inventoryChangedAt()).toEqual(changedAt);
  });

  test("a pod that failed is written with its new phase on the first pull that says so", async () => {
    await pull(T0);

    await pull(minutesAfterT0(5), {
      pods: (index: number): PodState => {
        return index === 3 ? { phase: "Failed" } : {};
      },
    });

    const stored: StoredRow = (await rows()).get(`Pod/${podName(3)}`)!;
    expect(stored.status!["phase"]).toBe("Failed");
    const phases: Array<{ phase: string }> = await database.query(
      `SELECT "phase" FROM "${schema}"."KubernetesResource" WHERE "name" = $1`,
      [podName(3)],
    );
    expect(phases[0]!.phase).toBe("Failed");
  });

  test("the cluster's inventory changed when an object appeared, went or declared something new, or a node's status changed", async () => {
    async function changedBy(write: () => Promise<void>): Promise<boolean> {
      const before: Date | null = await inventoryChangedAt();
      await write();
      const after: Date | null = await inventoryChangedAt();
      return (
        after !== null &&
        (before === null || after.getTime() > before.getTime())
      );
    }

    // The first pull: every object appeared.
    expect(
      await changedBy(async () => {
        await pull(T0);
      }),
    ).toBe(true);
    // The same again.
    expect(
      await changedBy(async () => {
        await pull(minutesAfterT0(5));
      }),
    ).toBe(false);
    // An autoscaler's readings moved, which they do on every pull.
    expect(
      await changedBy(async () => {
        await pull(minutesAfterT0(10), { autoscalerCpu: 77 });
      }),
    ).toBe(false);
    // A node went not ready: its status, which compliance reads.
    expect(
      await changedBy(async () => {
        await pull(minutesAfterT0(15), {
          autoscalerCpu: 77,
          nodeReady: false,
        });
      }),
    ).toBe(true);
    // A pod rolled out a new image.
    expect(
      await changedBy(async () => {
        await pull(minutesAfterT0(20), {
          autoscalerCpu: 77,
          nodeReady: false,
          pods: (index: number): PodState => {
            return index === 0 ? { image: "registry/checkout:1.4.3" } : {};
          },
        });
      }),
    ).toBe(true);
    // A new pod.
    expect(
      await changedBy(async () => {
        await pull(minutesAfterT0(25), {
          autoscalerCpu: 77,
          nodeReady: false,
          pods: (index: number): PodState => {
            return index === 0 ? { image: "registry/checkout:1.4.3" } : {};
          },
          extraPods: [PODS],
        });
      }),
    ).toBe(true);
    // The stale sweep removed one.
    await database.query(
      `UPDATE "${schema}"."KubernetesResource" SET "lastSeenAt" = $1 WHERE "name" = $2`,
      [T0, podName(PODS)],
    );
    expect(
      await changedBy(async () => {
        expect(
          await KubernetesResourceService.deleteStaleForCluster({
            kubernetesClusterId: CLUSTER_ID,
            olderThan: minutesAfterT0(10),
          }),
        ).toBe(1);
      }),
    ).toBe(true);
    // A sweep that found nothing.
    expect(
      await changedBy(async () => {
        await KubernetesResourceService.deleteStaleForCluster({
          kubernetesClusterId: CLUSTER_ID,
          olderThan: minutesAfterT0(10),
        });
      }),
    ).toBe(false);
  });

  test("the stale sweep never removes an object every pull sends, and removes one they stopped sending", async () => {
    // Pod 5 is sent by the first pull only.
    await pull(T0);
    for (const minutes of [5, 10, 15, 20]) {
      await pull(minutesAfterT0(minutes), { without: [5] });
      const removed: number =
        await KubernetesResourceService.deleteStaleForCluster({
          kubernetesClusterId: CLUSTER_ID,
          olderThan: KubernetesResourceService.getStaleThresholdDate(
            minutesAfterT0(minutes),
          ),
        });

      const stored: Map<string, StoredRow> = await rows();
      // Fifteen minutes after it was last seen, and not before.
      expect(removed).toBe(minutes === 20 ? 1 : 0);
      expect(stored.has(`Pod/${podName(5)}`)).toBe(minutes < 20);
      for (let index: number = 0; index < PODS; index++) {
        if (index !== 5) {
          expect(stored.get(`Pod/${podName(index)}`)!.lastSeenAt).toEqual(
            minutesAfterT0(minutes),
          );
        }
      }
    }
  });

  test("after three identical pulls every pod and container was seen by the last: database discovery counts them all", async () => {
    await pull(T0);
    const first: Map<string, StoredRow> = await rows();
    for (const minutes of [5, 10]) {
      await pull(minutesAfterT0(minutes));
    }

    const pods: Array<StoredRow> = Array.from((await rows()).values()).filter(
      (row: StoredRow): boolean => {
        return row.kind === "Pod";
      },
    );
    const podContainers: Array<StoredContainer> = Array.from(
      (await containers()).values(),
    );
    expect(pods).toHaveLength(PODS);
    expect(podContainers).toHaveLength(PODS);

    // Discovery's pod inventory (its POD_INVENTORY_SQL): every pod, seen now.
    const inventory: Array<{ podCount: number; newestSeenAt: Date }> =
      await database.query(
        `SELECT COUNT(*)::int AS "podCount", MAX(r."lastSeenAt") AS "newestSeenAt"
             FROM "${schema}"."KubernetesResource" r
            WHERE r."projectId" = $1
              AND r."kubernetesClusterId" = $2
              AND r."kind" = 'Pod'
              AND r."deletedAt" IS NULL`,
        [PROJECT_ID.toString(), CLUSTER_ID.toString()],
      );
    expect(inventory[0]!.podCount).toBe(PODS);
    const newest: number = inventory[0]!.newestSeenAt.getTime();
    expect(newest).toBe(minutesAfterT0(10).getTime());

    // A member counts while within the window of the newest row (isFreshMember).
    for (const row of [...pods, ...podContainers]) {
      expect(row.lastSeenAt.getTime()).toBeGreaterThanOrEqual(
        newest - MEMBER_FRESHNESS_WINDOW_MS,
      );
      expect(row.lastSeenAt).toEqual(minutesAfterT0(10));
    }

    // What its candidate query reads of a pod is what the first pull wrote.
    for (const pod of pods) {
      const was: StoredRow = first.get(`Pod/${pod.name}`)!;
      expect(pod.labels).toEqual(was.labels);
      expect(pod.ownerReferences).toEqual(was.ownerReferences);
      expect(pod.spec).toEqual(was.spec);
      expect(pod.status).toEqual(was.status);
      expect(pod.labels).not.toBeNull();
    }
  });

  test("a snapshot older than the row changes nothing", async () => {
    await pull(minutesAfterT0(10));
    const before: Map<string, StoredRow> = await rows();

    await pull(minutesAfterT0(5), {
      pods: (): PodState => {
        return { image: "registry/checkout:0.9.0", restartCount: 4 };
      },
    });

    const after: Map<string, StoredRow> = await rows();
    for (const [key, row] of after) {
      expect(row).toEqual(before.get(key));
    }
  });

  test("a row written before the hashes existed is written once more, then left alone", async () => {
    await pull(T0);
    await database.query(
      `UPDATE "${schema}"."KubernetesResource" SET "specFingerprint" = NULL, "statusFingerprint" = NULL`,
    );
    const before: Map<string, StoredRow> = await rows();

    const once: Writes = await writesOf(async () => {
      await pull(minutesAfterT0(5));
    });
    const after: Map<string, StoredRow> = await rows();
    expect(once.resource.toastInserted).toBeGreaterThanOrEqual(PODS);
    for (const [key, row] of after) {
      expect(row.specFingerprint).not.toBeNull();
      expect(row.statusFingerprint).not.toBeNull();
      expect(row.updatedAt.getTime()).toBeGreaterThan(
        before.get(key)!.updatedAt.getTime(),
      );
    }

    const then: Writes = await writesOf(async () => {
      await pull(minutesAfterT0(10));
    });
    expect(then.resource.toastInserted).toBe(0);
  });

  test("an object made again under the same name, the same as before, takes its new uid", async () => {
    await pull(T0);
    const was: StoredRow = (await rows()).get(`Pod/${podName(2)}`)!;

    await pull(minutesAfterT0(5), {
      pods: (index: number): PodState => {
        return index === 2 ? { uid: "pod-uid-2-again" } : {};
      },
    });

    const now: StoredRow = (await rows()).get(`Pod/${podName(2)}`)!;
    expect(now.uid).toBe("pod-uid-2-again");
    expect(now.updatedAt.getTime()).toBeGreaterThan(was.updatedAt.getTime());
    // What it declares is what the old one declared.
    expect(now.specChangedAt).toEqual(was.specChangedAt);
  });

  describe("a watch's DELETED record (#12488)", () => {
    // Pulled before any test here: the cluster's inventory is seen to change only after.
    async function pulledAndSettled(): Promise<Date | null> {
      await pull(T0);
      await database.query(
        `UPDATE "${schema}"."KubernetesCluster" SET "inventoryChangedAt" = NULL`,
      );
      return inventoryChangedAt();
    }

    test("deletes the object's row, and a pod's containers with it; the cluster's inventory changed", async () => {
      expect(await pulledAndSettled()).toBeNull();

      const gone: Array<KubernetesInventoryObjectRef> =
        await KubernetesResourceService.deleteObjects({
          projectId: PROJECT_ID,
          kubernetesClusterId: CLUSTER_ID,
          objects: [
            {
              kind: "Pod",
              namespaceKey: "payments",
              name: podName(3),
              uid: "pod-uid-3",
            },
            {
              kind: "HorizontalPodAutoscaler",
              namespaceKey: "payments",
              name: "checkout",
              uid: "hpa-uid-1",
            },
          ],
        });
      expect(
        gone
          .map((object: KubernetesInventoryObjectRef): string => {
            return `${object.kind}/${object.name}`;
          })
          .sort(),
      ).toEqual([`HorizontalPodAutoscaler/checkout`, `Pod/${podName(3)}`]);
      expect(await inventoryChangedAt()).not.toBeNull();

      expect(
        await KubernetesContainerService.deleteForPods({
          projectId: PROJECT_ID,
          kubernetesClusterId: CLUSTER_ID,
          pods: [{ podNamespaceKey: "payments", podName: podName(3) }],
        }),
      ).toBe(1);

      const stored: Map<string, StoredRow> = await rows();
      expect(stored.size).toBe(PODS);
      expect(stored.has(`Pod/${podName(3)}`)).toBe(false);
      expect(stored.has("HorizontalPodAutoscaler/checkout")).toBe(false);
      expect(stored.has("Node/node-1")).toBe(true);
      const storedContainers: Map<string, StoredContainer> = await containers();
      expect(storedContainers.size).toBe(PODS - 1);
      expect(storedContainers.has(podName(3))).toBe(false);
    });

    test("leaves the row of an object of the same name made since, under another uid", async () => {
      await pull(T0, {
        pods: (index: number): PodState => {
          return index === 4 ? { uid: "pod-uid-4-made-again" } : {};
        },
      });
      await database.query(
        `UPDATE "${schema}"."KubernetesCluster" SET "inventoryChangedAt" = NULL`,
      );

      const gone: Array<KubernetesInventoryObjectRef> =
        await KubernetesResourceService.deleteObjects({
          projectId: PROJECT_ID,
          kubernetesClusterId: CLUSTER_ID,
          objects: [
            {
              kind: "Pod",
              namespaceKey: "payments",
              name: podName(4),
              uid: "pod-uid-4",
            },
          ],
        });

      expect(gone).toEqual([]);
      expect((await rows()).get(`Pod/${podName(4)}`)!.uid).toBe(
        "pod-uid-4-made-again",
      );
      // Nothing went: the inventory did not change.
      expect(await inventoryChangedAt()).toBeNull();
    });

    test("deletes when it cannot tell: a deletion with no uid, or a row with none", async () => {
      await pulledAndSettled();
      await database.query(
        `UPDATE "${schema}"."KubernetesResource" SET "uid" = NULL WHERE "name" = $1`,
        [podName(6)],
      );

      const gone: Array<KubernetesInventoryObjectRef> =
        await KubernetesResourceService.deleteObjects({
          projectId: PROJECT_ID,
          kubernetesClusterId: CLUSTER_ID,
          objects: [
            {
              kind: "Pod",
              namespaceKey: "payments",
              name: podName(6),
              uid: "pod-uid-6",
            },
            { kind: "Node", namespaceKey: "", name: "node-1", uid: null },
          ],
        });

      expect(
        gone
          .map((object: KubernetesInventoryObjectRef): string => {
            return `${object.kind}/${object.name}`;
          })
          .sort(),
      ).toEqual(["Node/node-1", `Pod/${podName(6)}`]);
    });

    test("deletes only in its own cluster and project", async () => {
      await pulledAndSettled();
      const otherCluster: ObjectID = ObjectID.generate();

      expect(
        await KubernetesResourceService.deleteObjects({
          projectId: PROJECT_ID,
          kubernetesClusterId: otherCluster,
          objects: [
            { kind: "Node", namespaceKey: "", name: "node-1", uid: null },
          ],
        }),
      ).toEqual([]);
      expect(
        await KubernetesResourceService.deleteObjects({
          projectId: ObjectID.generate(),
          kubernetesClusterId: CLUSTER_ID,
          objects: [
            { kind: "Node", namespaceKey: "", name: "node-1", uid: null },
          ],
        }),
      ).toEqual([]);
      expect(
        await KubernetesContainerService.deleteForPods({
          projectId: PROJECT_ID,
          kubernetesClusterId: otherCluster,
          pods: [{ podNamespaceKey: "payments", podName: podName(0) }],
        }),
      ).toBe(0);
      expect((await rows()).size).toBe(PODS + 2);
      expect((await containers()).size).toBe(PODS);
      expect(await inventoryChangedAt()).toBeNull();
    });

    test("finds an object whose name is longer than its column, as the upsert clamped it", async () => {
      const longName: string = `checkout-${"x".repeat(600)}`;
      await KubernetesResourceService.bulkUpsert({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
        resources: [{ ...pod(0, T0), name: longName, uid: "long-uid" }],
      });
      await KubernetesContainerService.bulkUpsert({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
        containers: [{ ...container(0, T0), podName: longName }],
      });

      expect(
        (
          await KubernetesResourceService.deleteObjects({
            projectId: PROJECT_ID,
            kubernetesClusterId: CLUSTER_ID,
            objects: [
              {
                kind: "Pod",
                namespaceKey: "payments",
                name: longName,
                uid: "long-uid",
              },
            ],
          })
        ).map((object: KubernetesInventoryObjectRef): number => {
          return object.name.length;
        }),
      ).toEqual([500]);
      expect(
        await KubernetesContainerService.deleteForPods({
          projectId: PROJECT_ID,
          kubernetesClusterId: CLUSTER_ID,
          pods: [{ podNamespaceKey: "payments", podName: longName }],
        }),
      ).toBe(1);
    });

    test("of many objects at once, in statements of 500, deletes every one", async () => {
      const many: number = 1200;
      const resources: Array<ParsedKubernetesResource> = [];
      for (let index: number = 0; index < many; index++) {
        resources.push({
          ...pod(index, T0),
          name: `burst-${index}`,
          uid: `burst-uid-${index}`,
        });
      }
      await KubernetesResourceService.bulkUpsert({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
        resources,
      });

      const gone: Array<KubernetesInventoryObjectRef> =
        await KubernetesResourceService.deleteObjects({
          projectId: PROJECT_ID,
          kubernetesClusterId: CLUSTER_ID,
          objects: resources.map(
            (
              resource: ParsedKubernetesResource,
            ): KubernetesInventoryObjectRef => {
              return {
                kind: resource.kind,
                namespaceKey: resource.namespaceKey,
                name: resource.name,
                uid: resource.uid,
              };
            },
          ),
        });

      expect(gone).toHaveLength(many);
      expect((await rows()).size).toBe(0);
    });
  });

  describe("an object that did not change (#12488)", () => {
    interface SeenRow {
      name: string;
      resourceVersion: string | null;
      snapshotWrittenAt: Date | null;
      refreshIntervalMinutes: number | null;
      healthSeverity: string | null;
      lastSeenAt: Date;
      updatedAt: Date;
      specFingerprint: string | null;
      spec: JSONObject | null;
    }

    // A pod as a pull at that time sends it: its version, and its verdict then.
    function seenPod(
      index: number,
      seenAt: Date,
      overrides: Partial<ParsedKubernetesResource> = {},
    ): ParsedKubernetesResource {
      return {
        ...pod(index, seenAt),
        resourceVersion: `${1000 + index}`,
        ...overrides,
      };
    }

    function seenPods(
      seenAt: Date,
      overrides: (index: number) => Partial<ParsedKubernetesResource> = () => {
        return {};
      },
    ): Array<ParsedKubernetesResource> {
      const pods: Array<ParsedKubernetesResource> = [];
      for (let index: number = 0; index < PODS; index++) {
        pods.push(seenPod(index, seenAt, overrides(index)));
      }
      return pods;
    }

    function role(
      seenAt: Date,
      refreshIntervalMinutes: number | null,
    ): ParsedKubernetesResource {
      return {
        kind: "Role",
        namespaceKey: "payments",
        name: "pod-reader",
        uid: "role-uid-1",
        phase: null,
        isReady: null,
        hasMemoryPressure: null,
        hasDiskPressure: null,
        hasPidPressure: null,
        labels: null,
        annotations: null,
        ownerReferences: null,
        spec: {
          rules: [{ apiGroups: [""], resources: ["pods"], verbs: ["get"] }],
        } as unknown as JSONObject,
        containerCount: null,
        status: null,
        lastSeenAt: seenAt,
        resourceCreationTimestamp: new Date("2026-11-01T00:00:00.000Z"),
        healthSeverity: null,
        resourceVersion: "77",
        refreshIntervalMinutes: refreshIntervalMinutes,
      };
    }

    async function writeInFull(
      resources: Array<ParsedKubernetesResource>,
    ): Promise<void> {
      await KubernetesResourceService.bulkUpsert({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
        resources,
      });
    }

    async function touch(
      resources: Array<ParsedKubernetesResource>,
    ): Promise<Set<string>> {
      return KubernetesResourceService.touchUnchanged({
        projectId: PROJECT_ID,
        kubernetesClusterId: CLUSTER_ID,
        resources,
      });
    }

    async function seenRows(): Promise<Map<string, SeenRow>> {
      const stored: Array<SeenRow> = await database.query(
        `SELECT "name", "resourceVersion", "snapshotWrittenAt",
                "refreshIntervalMinutes", "healthSeverity", "lastSeenAt",
                "updatedAt", "specFingerprint", "spec"
           FROM "${schema}"."KubernetesResource"
          WHERE "kubernetesClusterId" = $1`,
        [CLUSTER_ID.toString()],
      );
      const byName: Map<string, SeenRow> = new Map();
      for (const row of stored) {
        byName.set(row.name, row);
      }
      return byName;
    }

    function keyOf(resource: ParsedKubernetesResource): string {
      return getKubernetesInventoryKey(resource);
    }

    /*
     * Whether the object's hour began after its row was written in full
     * and by this snapshot: it is written in full again then, not touched.
     * An object's hour begins in a given five minutes one time in twelve.
     */
    function dueBetween(
      resource: ParsedKubernetesResource,
      writtenAt: Date,
      at: Date,
    ): boolean {
      return getKubernetesFullSnapshotDueAfter(keyOf(resource), at) > writtenAt;
    }

    // The pods whose hour does not begin after T0 and by that time, by index.
    function steadyPodsUntil(at: Date): Array<number> {
      const steady: Array<number> = [];
      for (let index: number = 0; index < PODS; index++) {
        if (!dueBetween(seenPod(index, at), T0, at)) {
          steady.push(index);
        }
      }
      return steady;
    }

    test("a full write keeps which version it wrote, and when", async () => {
      await writeInFull([...seenPods(T0), role(T0, 60)]);

      const stored: Map<string, SeenRow> = await seenRows();
      expect(stored.get(podName(4))!.resourceVersion).toBe("1004");
      expect(stored.get(podName(4))!.snapshotWrittenAt).toEqual(T0);
      expect(stored.get(podName(4))!.refreshIntervalMinutes).toBeNull();
      expect(stored.get("pod-reader")!.refreshIntervalMinutes).toBe(60);
    });

    test("the same version again writes only that it was seen: no JSON, no updatedAt, no full write", async () => {
      await writeInFull(seenPods(T0));
      const before: Map<string, SeenRow> = await seenRows();
      const later: Date = minutesAfterT0(5);
      const steady: Array<number> = steadyPodsUntil(later);
      expect(steady.length).toBeGreaterThan(PODS / 2);
      expect(steady.length).toBeLessThan(PODS);

      let unchanged: Set<string> = new Set();
      const writes: Writes = await writesOf(async () => {
        unchanged = await touch(seenPods(later));
      });

      expect(unchanged).toEqual(
        new Set(
          steady.map((index: number): string => {
            return keyOf(seenPod(index, later));
          }),
        ),
      );
      expect(writes.resource.toastInserted).toBe(0);
      expect(writes.resource.updated).toBe(steady.length);
      const after: Map<string, SeenRow> = await seenRows();
      for (let index: number = 0; index < PODS; index++) {
        const row: SeenRow = after.get(podName(index))!;
        const was: SeenRow = before.get(podName(index))!;
        // Touched; or, its hour begun, left for the full write ingest makes.
        expect(row.lastSeenAt).toEqual(steady.includes(index) ? later : T0);
        expect(row.snapshotWrittenAt).toEqual(T0);
        expect(row.updatedAt).toEqual(was.updatedAt);
        expect(row.specFingerprint).toBe(was.specFingerprint);
        expect(row.spec).toEqual(was.spec);
      }
    });

    test("a verdict that time changed is written, and updatedAt with it: a pod pending too long turns Warning", async () => {
      await writeInFull(seenPods(T0));
      const before: Map<string, SeenRow> = await seenRows();
      const [pending, running] = steadyPodsUntil(minutesAfterT0(10)) as [
        number,
        number,
      ];

      await touch(
        seenPods(minutesAfterT0(5), (index: number) => {
          return index === pending
            ? { healthSeverity: KubernetesHealthSeverity.Warning }
            : {};
        }),
      );

      const stored: Map<string, SeenRow> = await seenRows();
      expect(stored.get(podName(pending))!.healthSeverity).toBe("warning");
      expect(stored.get(podName(pending))!.updatedAt.getTime()).toBeGreaterThan(
        before.get(podName(pending))!.updatedAt.getTime(),
      );
      expect(stored.get(podName(running))!.healthSeverity).toBeNull();
      expect(stored.get(podName(running))!.updatedAt).toEqual(
        before.get(podName(running))!.updatedAt,
      );

      // And back, when it is no longer pending.
      await touch(seenPods(minutesAfterT0(10)));
      expect(
        (await seenRows()).get(podName(pending))!.healthSeverity,
      ).toBeNull();
    });

    test("a new version, another object of the name, a row written before #12488 or a snapshot older than the row is no unchanged object", async () => {
      await writeInFull(seenPods(T0));
      await database.query(
        `UPDATE "${schema}"."KubernetesResource"
            SET "resourceVersion" = NULL, "snapshotWrittenAt" = NULL
          WHERE "name" = $1`,
        [podName(9)],
      );
      const steady: number = steadyPodsUntil(minutesAfterT0(5)).find(
        (index: number): boolean => {
          return ![1, 2, 9].includes(index);
        },
      )!;

      const unchanged: Set<string> = await touch([
        seenPod(1, minutesAfterT0(5), { resourceVersion: "2001" }),
        seenPod(2, minutesAfterT0(5), { uid: "pod-uid-2-again" }),
        seenPod(9, minutesAfterT0(5)),
        seenPod(steady, minutesAfterT0(5)),
      ]);
      expect(unchanged).toEqual(
        new Set([keyOf(seenPod(steady, minutesAfterT0(5)))]),
      );

      const stored: Map<string, SeenRow> = await seenRows();
      for (const index of [1, 2, 9]) {
        expect(stored.get(podName(index))!.lastSeenAt).toEqual(T0);
      }

      // Seen at T0+5 already: a snapshot of T0+3 is no newer.
      expect(await touch([seenPod(steady, minutesAfterT0(3))])).toEqual(
        new Set(),
      );
      expect((await seenRows()).get(podName(steady))!.lastSeenAt).toEqual(
        minutesAfterT0(5),
      );
    });

    test("pulled every five minutes for two hours, each object is written in full once an hour, at its own pull: a few at each, never all at once", async () => {
      await writeInFull(seenPods(T0));

      // As ingest does: what is not found unchanged is written in full.
      const writtenInFull: Map<string, Array<number>> = new Map();
      const perPull: Array<number> = [];
      for (let minutes: number = 5; minutes <= 120; minutes += 5) {
        const pods: Array<ParsedKubernetesResource> = seenPods(
          minutesAfterT0(minutes),
        );
        const unchanged: Set<string> = await touch(pods);
        const changed: Array<ParsedKubernetesResource> = pods.filter(
          (resource: ParsedKubernetesResource): boolean => {
            return !unchanged.has(keyOf(resource));
          },
        );
        if (changed.length > 0) {
          await writeInFull(changed);
        }
        perPull.push(changed.length);
        for (const resource of changed) {
          writtenInFull.set(resource.name, [
            ...(writtenInFull.get(resource.name) || []),
            minutes,
          ]);
        }

        // Each one, written in full or not, was seen by this pull.
        for (const row of (await seenRows()).values()) {
          expect(row.lastSeenAt).toEqual(minutesAfterT0(minutes));
        }
      }

      // Once in each hour, an hour apart, at the pull its hour began by.
      expect(writtenInFull.size).toBe(PODS);
      for (const resource of seenPods(T0)) {
        const pulls: Array<number> = writtenInFull.get(resource.name)!;
        expect(pulls).toHaveLength(2);
        expect(pulls[1]! - pulls[0]!).toBe(60);
        const hourStart: Date = getKubernetesFullSnapshotDueAfter(
          keyOf(resource),
          minutesAfterT0(pulls[0]!),
        );
        expect(hourStart.getTime()).toBeGreaterThan(
          minutesAfterT0(pulls[0]! - 5).getTime(),
        );
      }
      // Spread: no pull writes more than a third of them.
      expect(Math.max(...perPull)).toBeLessThan(PODS / 3);
      expect(
        perPull.reduce((total: number, count: number): number => {
          return total + count;
        }, 0),
      ).toBe(2 * PODS);
    });

    test("a claim's verdict is worked out with the disk its row holds", async () => {
      const claim: ParsedKubernetesResource = {
        kind: "PersistentVolumeClaim",
        namespaceKey: "payments",
        name: "data-checkout-0",
        uid: "pvc-uid-1",
        phase: "Bound",
        isReady: null,
        hasMemoryPressure: null,
        hasDiskPressure: null,
        hasPidPressure: null,
        labels: null,
        annotations: null,
        ownerReferences: null,
        spec: { volumeName: "pv-1" } as unknown as JSONObject,
        containerCount: null,
        status: { phase: "Bound" } as unknown as JSONObject,
        lastSeenAt: T0,
        resourceCreationTimestamp: new Date("2026-11-01T00:00:00.000Z"),
        healthSeverity: null,
        resourceVersion: "500",
      };
      // Written in full as its hour begins, so the next pulls are in it.
      const writtenAt: Date = getKubernetesFullSnapshotDueAfter(
        keyOf(claim),
        T0,
      );
      const after: (minutes: number) => Date = (minutes: number): Date => {
        return new Date(writtenAt.getTime() + minutes * MINUTE_MS);
      };
      await writeInFull([{ ...claim, lastSeenAt: writtenAt }]);
      // Its disk 95% used, read a minute ago.
      await database.query(
        `UPDATE "${schema}"."KubernetesResource"
            SET "latestVolumeCapacityBytes" = 100000000000,
                "latestVolumeAvailableBytes" = 5000000000,
                "latestVolumeMeasuredAt" = $2,
                "metricsUpdatedAt" = $2
          WHERE "name" = $1`,
        [claim.name, after(4)],
      );

      expect((await touch([{ ...claim, lastSeenAt: after(5) }])).size).toBe(1);
      expect((await seenRows()).get(claim.name)!.healthSeverity).toBe(
        "critical",
      );
    });

    test("a watched kind's row outlives the stale sweep three refresh intervals; any other row, its own threshold", async () => {
      await writeInFull([...seenPods(T0), role(T0, 60)]);

      const sweep: (at: Date) => Promise<number> = async (
        at: Date,
      ): Promise<number> => {
        return KubernetesResourceService.deleteStaleForCluster({
          kubernetesClusterId: CLUSTER_ID,
          olderThan: KubernetesResourceService.getStaleThresholdDate(at),
        });
      };

      // Not seen since T0: the pods go at 15 minutes, as they always did.
      expect(await sweep(minutesAfterT0(14))).toBe(0);
      expect(await sweep(minutesAfterT0(16))).toBe(PODS);
      // The Role, resynced hourly, is kept three hours.
      expect(await sweep(minutesAfterT0(61))).toBe(0);
      expect(await sweep(minutesAfterT0(179))).toBe(0);
      expect((await seenRows()).has("pod-reader")).toBe(true);
      expect(await sweep(minutesAfterT0(181))).toBe(1);
      expect((await seenRows()).has("pod-reader")).toBe(false);
    });

    test("a row whose agent stops saying a refresh interval is swept at the threshold again, after a touch as after a full write", async () => {
      // Written in full as its hour begins, so the next pull is in it.
      const writtenAt: Date = getKubernetesFullSnapshotDueAfter(
        keyOf(role(T0, 60)),
        T0,
      );
      const after: (minutes: number) => Date = (minutes: number): Date => {
        return new Date(writtenAt.getTime() + minutes * MINUTE_MS);
      };
      await writeInFull([role(writtenAt, 60)]);

      // The next pull says none: the agent pulls the kind again.
      expect((await touch([role(after(5), null)])).size).toBe(1);
      expect(
        (await seenRows()).get("pod-reader")!.refreshIntervalMinutes,
      ).toBeNull();
      expect(
        await KubernetesResourceService.deleteStaleForCluster({
          kubernetesClusterId: CLUSTER_ID,
          olderThan: KubernetesResourceService.getStaleThresholdDate(after(21)),
        }),
      ).toBe(1);
    });
  });

  test("with the migrated room on each page, an hour of identical pulls are HOT updates once the tables have settled", async () => {
    // The room the migrations keep, and no index names what such a pull changes.
    for (const table of ["KubernetesResource", "KubernetesContainer"]) {
      expect({ table, fillfactor: await migratedFillfactor(table) }).toEqual({
        table,
        fillfactor: 80,
      });

      const indexes: Array<{
        name: string;
        columns: Array<string> | null;
        predicate: string | null;
        expressions: string | null;
      }> = await database.query(
        `SELECT ic.relname AS name,
                (SELECT array_agg(a.attname::text ORDER BY k.position)
                   FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, position)
                   JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
                ) AS columns,
                pg_get_expr(i.indpred, i.indrelid) AS predicate,
                pg_get_expr(i.indexprs, i.indrelid) AS expressions
           FROM pg_index i
           JOIN pg_class ic ON ic.oid = i.indexrelid
          WHERE i.indrelid = $1::regclass`,
        [`public."${table}"`],
      );
      expect(indexes.length).toBeGreaterThan(0);
      for (const index of indexes) {
        const named: string = [
          ...(index.columns || []),
          index.predicate || "",
          index.expressions || "",
        ].join(" ");
        for (const column of ["lastSeenAt", "updatedAt"]) {
          expect({
            index: index.name,
            names: column,
            found: named.includes(column),
          }).toEqual({
            index: index.name,
            names: column,
            found: false,
          });
        }
      }
    }

    const migrated: {
      firstHour: Writes;
      secondHour: Writes;
      perPull: Array<Writes>;
    } = await twoHoursOfIdenticalPulls();

    // Each pull updates every object and container once, and writes no JSON.
    for (const writes of migrated.perPull) {
      expect(writes.resource.updated).toBe(PODS + 2);
      expect(writes.container.updated).toBe(PODS);
      expect(writes.resource.toastInserted).toBe(0);
    }
    expect(
      migrated.secondHour.resource.hotUpdated /
        migrated.secondHour.resource.updated,
    ).toBeGreaterThanOrEqual(0.95);
    expect(
      migrated.secondHour.container.hotUpdated /
        migrated.secondHour.container.updated,
    ).toBeGreaterThanOrEqual(0.95);

    // The same pulls at the default fillfactor of 100, as before the migration.
    await database.query(
      `TRUNCATE "${schema}"."KubernetesResource", "${schema}"."KubernetesContainer"`,
    );
    await setFillfactor("KubernetesResource", null);
    await setFillfactor("KubernetesContainer", null);
    const packed: {
      firstHour: Writes;
      secondHour: Writes;
      perPull: Array<Writes>;
    } = await twoHoursOfIdenticalPulls();

    const described: (label: string, hour: Writes) => string = (
      label: string,
      hour: Writes,
    ): string => {
      return `${label}: ${hour.resource.hotUpdated}/${hour.resource.updated} resource and ${hour.container.hotUpdated}/${hour.container.updated} container updates HOT, ${Math.round(hour.walBytes / 12)} bytes of WAL a pull`;
    };
    // eslint-disable-next-line no-console
    console.info(
      `Two hours of identical pulls of ${PODS} pods, a node and an autoscaler, a vacuum after each. ${[
        described("fillfactor 80, first hour", migrated.firstHour),
        described("fillfactor 80, second hour", migrated.secondHour),
        described("fillfactor 100, first hour", packed.firstHour),
        described("fillfactor 100, second hour", packed.secondHour),
      ].join("; ")}. Per pull at 80: ${migrated.perPull
        .map((writes: Writes): string => {
          return `${writes.resource.hotUpdated}/${writes.resource.updated}`;
        })
        .join(" ")}.`,
    );

    expect(
      packed.secondHour.resource.hotUpdated /
        packed.secondHour.resource.updated,
    ).toBeLessThan(
      migrated.secondHour.resource.hotUpdated /
        migrated.secondHour.resource.updated,
    );
    expect(migrated.secondHour.walBytes * 2).toBeLessThan(
      packed.secondHour.walBytes,
    );
  });
});
