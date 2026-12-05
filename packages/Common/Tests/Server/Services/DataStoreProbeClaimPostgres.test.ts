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
import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import DataStoreService from "../../../Server/Services/DataStoreService";
import { DATA_OBSERVABILITY_KINDS } from "../../../Server/Utils/DataObservability/DataObservabilityEngines";
import { TABLE_HEALTH_CLAIM_IN_MINUTES } from "../../../Server/Utils/DataObservability/DataObservabilityProbeCollect";
import {
  claimDueTableHealthStoresForProbe,
  getNextTableHealthCollectionDueAt,
} from "../../../Server/Utils/DataObservability/DataObservabilityProbeClaim";
import {
  claimDueDataStoresForProbe,
  getNextContentScanDueAt,
  isDataStoreContentScannableByProbe,
} from "../../../Server/Utils/DataSecurity/DataSecurityProbeClaim";
import {
  CLAIM_DUE_DATA_STORES_FOR_WORKERS_STATEMENT,
  DATA_SECURITY_WORKER_CLAIM_IN_HOURS,
  claimDueDataStoresForWorkers,
  isDataStoreContentScannableByWorkers,
} from "../../../Server/Utils/DataSecurity/DataSecurityWorkerClaim";
import {
  getTelemetryOwnersNotScanned,
  isProjectTelemetryScannable,
} from "../../../Server/Utils/DataSecurity/DataSecurityTelemetryScanRule";
import { telemetryDataStoreKey } from "../../../Types/DataSecurity/DataStoreKey";
import {
  DATA_SECURITY_PROBE_CLAIM_IN_MINUTES,
  PROBE_SCANNABLE_KINDS,
  getProbeClaimableKinds,
} from "../../../Server/Utils/DataSecurity/DataSecurityProbeScan";
import { NEXT_DUE_ROWS_READ } from "../../../Server/Utils/Probe/ClaimNextDue";
import logger from "../../../Server/Utils/Logger";
import {
  SET_ASIDE_FOR_MINUTES,
  SET_ASIDE_SPREAD_IN_MINUTES,
} from "../../../Server/Utils/Probe/ClaimSetAside";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "../../../Types/Billing/SubscriptionStatus";
import {
  DataStoreKind,
  DataStoreProvider,
  WORKER_CLAIMED_DATA_STORE_KINDS,
} from "../../../Types/DataSecurity/DataStoreKind";
import ObjectID from "../../../Types/ObjectID";
import {
  createReferencingTable,
  expectClaimLocksHoldOnlyTheRow,
  expectConcurrentClaimsHandOutEachRowOnce,
  expectHeldRowSkipped,
} from "../TestingUtils/Postgres/ClaimRowLocks";
import { DataSource } from "typeorm";

/*
 * The probes' claims of the data stores they read, against a real Postgres:
 * Data Security's content scans (claimDueDataStoresForProbe) and Data
 * Observability's table health (claimDueTableHealthStoresForProbe). Which
 * stores each hands a probe, in what order, how long it holds them, and
 * the locks it takes: one self-committing statement, FOR NO KEY UPDATE
 * SKIP LOCKED, so a store another writer holds is skipped and a row that
 * names a claimed store - a finding, an issue - never waits for the claim
 * (OneUptime issues #7194 and #7390). The unit suites pin the statements'
 * text, and this runs them.
 *
 * Opt in with RUN_POSTGRES_DATA_STORE_PROBE_CLAIM_TESTS=true against a
 * Postgres migrated to the current head: the Postgres Schema Drift
 * workflow's database right after its drift check (CI runs it in
 * .github/workflows/postgres-schema-drift.yaml). The Project, Probe,
 * DataSecuritySetting and DataStore tables' STRUCTURE is cloned into a
 * unique schema (search_path holds only that schema), and dropped
 * afterwards. Credentials come from DATABASE_USERNAME / DATABASE_PASSWORD,
 * the database from DATA_STORE_PROBE_CLAIM_TEST_DATABASE_NAME or
 * DATABASE_NAME, the endpoint from DATA_STORE_PROBE_CLAIM_TEST_DATABASE_HOST
 * / _PORT (default localhost:5400, Scripts/Dev/docker-compose.dev.yml).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_DATA_STORE_PROBE_CLAIM_TESTS"] === "true"
    ? describe
    : describe.skip;

// A statement that blocks instead of skipping a locked row fails, never hangs.
const LOCK_TIMEOUT_MS: number = 5000;

const TABLES: Array<string> = [
  "Project",
  "Probe",
  "DataSecuritySetting",
  "DataStore",
];

const DASHES: RegExp = /-/g;

function minutesFromNow(minutes: number): Date {
  return new Date(Date.now() + minutes * 60 * 1000);
}

type NextColumn = "nextContentScanAt" | "nextTableHealthCollectionAt";

interface StoreTimes {
  nextContentScanAt?: Date | null;
  nextTableHealthCollectionAt?: Date | null;
}

interface ClaimedStore {
  _id: string;
  projectId: string;
}

// One of the two claims, and what sets it apart from the other.
interface StoreClaim {
  name: string;
  claim: (data: {
    probeId: ObjectID;
    limit: number;
  }) => Promise<Array<ClaimedStore>>;
  // The store's switch for this work.
  isOn: "contentScan" | "tableHealth";
  // When the store is next due for it, which the claim moves.
  nextColumn: NextColumn;
  // The other work's time, which this claim leaves as it is.
  otherNextColumn: NextColumn;
  // The kinds of store a probe reads for it.
  kinds: ReadonlyArray<DataStoreKind>;
  // How long a claimed store is held for the probe it was handed to.
  heldForMinutes: number;
  /*
   * When the first store the claim may hand the probe comes due after
   * `after` (#12511): what an empty poll tells the probe.
   */
  nextDueAt: (data: { probeId: ObjectID; after: Date }) => Promise<Date | null>;
}

const CLAIMS: Array<StoreClaim> = [
  {
    name: "content scan",
    claim: claimDueDataStoresForProbe,
    isOn: "contentScan",
    nextColumn: "nextContentScanAt",
    otherNextColumn: "nextTableHealthCollectionAt",
    kinds: PROBE_SCANNABLE_KINDS,
    heldForMinutes: DATA_SECURITY_PROBE_CLAIM_IN_MINUTES,
    nextDueAt: getNextContentScanDueAt,
  },
  {
    name: "table health",
    claim: claimDueTableHealthStoresForProbe,
    isOn: "tableHealth",
    nextColumn: "nextTableHealthCollectionAt",
    otherNextColumn: "nextContentScanAt",
    kinds: DATA_OBSERVABILITY_KINDS,
    heldForMinutes: TABLE_HEALTH_CLAIM_IN_MINUTES,
    nextDueAt: getNextTableHealthCollectionDueAt,
  },
];

// The claim's own time set to `next`; the other left to its default.
function dueAt(claim: StoreClaim, next: Date | null): StoreTimes {
  return claim.nextColumn === "nextContentScanAt"
    ? { nextContentScanAt: next }
    : { nextTableHealthCollectionAt: next };
}

function idsOf(stores: Array<ClaimedStore>): Array<string> {
  return stores.map((store: ClaimedStore): string => {
    return store._id;
  });
}

describePostgres("Data store probe claims against Postgres", () => {
  const schema: string = `data_store_claim_${ObjectID.generate()
    .toString()
    .replace(DASHES, "")}`;
  let database: DataSource;
  // Rows that name a store by a foreign key, as a finding or an issue does.
  let referencingTable: string;

  const projectId: ObjectID = ObjectID.generate();
  const otherProjectId: ObjectID = ObjectID.generate();
  const probeId: ObjectID = ObjectID.generate();
  const siblingProbeId: ObjectID = ObjectID.generate();
  const foreignProbeId: ObjectID = ObjectID.generate();
  const globalProbeId: ObjectID = ObjectID.generate();

  let storeCount: number = 0;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["DATA_STORE_PROBE_CLAIM_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["DATA_STORE_PROBE_CLAIM_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["DATA_STORE_PROBE_CLAIM_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: {
        options: `-c search_path=${schema} -c lock_timeout=${LOCK_TIMEOUT_MS}`,
      },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    for (const table of TABLES) {
      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
    }

    // A fixture names only what a statement reads; ids stay NOT NULL.
    const columns: Array<{ table_name: string; column_name: string }> =
      await database.query(
        `SELECT table_name, column_name FROM information_schema.columns
         WHERE table_schema = $1 AND is_nullable = 'NO' AND column_name <> '_id'`,
        [schema],
      );

    for (const column of columns) {
      await database.query(
        `ALTER TABLE "${schema}"."${column.table_name}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
      );
    }

    referencingTable = await createReferencingTable({
      database: database,
      schema: schema,
      parentTable: "DataStore",
    });

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(database as never);

    for (const table of [...TABLES].reverse()) {
      await database.query(`DELETE FROM "${schema}"."${table}"`);
    }

    await insertProject({ id: projectId });
    await insertProject({ id: otherProjectId });
    await insertProbe({ id: probeId, projectId: projectId });
    await insertProbe({ id: siblingProbeId, projectId: projectId });
    await insertProbe({ id: foreignProbeId, projectId: otherProjectId });
    await insertProbe({
      id: globalProbeId,
      projectId: null,
      isGlobalProbe: true,
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  interface StoreRow {
    _id: string;
    nextContentScanAt: Date | null;
    nextTableHealthCollectionAt: Date | null;
  }

  async function insertProject(data: {
    id: ObjectID;
    subscriptionStatus?: SubscriptionStatus | null;
    deleted?: boolean;
    blocked?: boolean;
  }): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."Project" ("_id", "name", "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus", "deletedAt", "isBlocked")
       VALUES ($1, $2, $3, NULL, $4, $5)`,
      [
        data.id.toString(),
        `Project ${data.id.toString()}`,
        data.subscriptionStatus ?? null,
        data.deleted ? new Date() : null,
        Boolean(data.blocked),
      ],
    );
  }

  async function insertProbe(data: {
    id: ObjectID;
    projectId: ObjectID | null;
    isGlobalProbe?: boolean;
    deleted?: boolean;
  }): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."Probe" ("_id", "projectId", "name", "isGlobalProbe", "deletedAt")
       VALUES ($1, $2, $3, $4, $5)`,
      [
        data.id.toString(),
        data.projectId ? data.projectId.toString() : null,
        `Probe ${data.id.toString()}`,
        Boolean(data.isGlobalProbe),
        data.deleted ? new Date() : null,
      ],
    );
  }

  // A project with its own probe, as each probe is its project's.
  async function insertProjectWithProbe(
    data: {
      subscriptionStatus?: SubscriptionStatus | null;
      deleted?: boolean;
      blocked?: boolean;
    } = {},
  ): Promise<{ project: ObjectID; probe: ObjectID }> {
    const project: ObjectID = ObjectID.generate();
    const probe: ObjectID = ObjectID.generate();

    await insertProject({ id: project, ...data });
    await insertProbe({ id: probe, projectId: project });

    return { project: project, probe: probe };
  }

  async function insertSetting(data: {
    project: ObjectID;
    isContentScanEnabled: boolean;
    isTelemetryScanEnabled?: boolean;
    deleted?: boolean;
  }): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."DataSecuritySetting" ("_id", "projectId", "isContentScanEnabled", "isTelemetryScanEnabled", "createdAt", "updatedAt", "deletedAt", "version")
       VALUES ($1, $2, $3, $4, now(), now(), $5, 1)`,
      [
        ObjectID.generate().toString(),
        data.project.toString(),
        data.isContentScanEnabled,
        data.isTelemetryScanEnabled ?? true,
        data.deleted ? new Date() : null,
      ],
    );
  }

  async function insertStore(
    data: {
      project?: ObjectID;
      probe?: ObjectID | null;
      kind?: DataStoreKind;
      provider?: DataStoreProvider;
      connectionVariable?: string | null;
      contentScan?: boolean;
      tableHealth?: boolean;
      archived?: boolean;
      deleted?: boolean;
      times?: StoreTimes;
      storeKey?: string;
    } = {},
  ): Promise<ObjectID> {
    const id: ObjectID = ObjectID.generate();
    storeCount++;

    await database.query(
      `INSERT INTO "${schema}"."DataStore"
        ("_id", "projectId", "name", "storeKey", "kind", "provider", "scanProbeId", "probeConnectionVariable",
         "isContentScanEnabled", "isTableHealthEnabled", "isArchived", "nextContentScanAt", "nextTableHealthCollectionAt",
         "createdAt", "updatedAt", "deletedAt", "version")
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, now(), now(), $14, 1)`,
      [
        id.toString(),
        (data.project || projectId).toString(),
        `Store ${storeCount}`,
        data.storeKey || `manual:${id.toString()}`,
        data.kind || DataStoreKind.PostgreSql,
        data.provider || DataStoreProvider.SelfManaged,
        data.probe === null ? null : (data.probe || probeId).toString(),
        data.connectionVariable === undefined
          ? "ORDERS_DATABASE_URL"
          : data.connectionVariable,
        data.contentScan ?? true,
        data.tableHealth ?? true,
        Boolean(data.archived),
        data.times?.nextContentScanAt === undefined
          ? minutesFromNow(-1)
          : data.times.nextContentScanAt,
        data.times?.nextTableHealthCollectionAt === undefined
          ? minutesFromNow(-1)
          : data.times.nextTableHealthCollectionAt,
        data.deleted ? new Date() : null,
      ],
    );

    return id;
  }

  async function readStore(id: ObjectID): Promise<StoreRow> {
    const rows: Array<StoreRow> = await database.query(
      `SELECT "_id", "nextContentScanAt", "nextTableHealthCollectionAt" FROM "${schema}"."DataStore" WHERE "_id" = $1`,
      [id.toString()],
    );

    return rows[0]!;
  }

  describe.each(CLAIMS)("the $name claim", (claim: StoreClaim) => {
    function switchedOff(): { contentScan?: boolean; tableHealth?: boolean } {
      return claim.isOn === "contentScan"
        ? { contentScan: false }
        : { tableHealth: false };
    }

    test("hands a probe only its due stores - switched on, not archived, self-managed, of a kind it reads, with a connection variable - the longest overdue first, and holds each for the claim's time", async () => {
      const neverRead: ObjectID = await insertStore({
        times: dueAt(claim, null),
      });
      const longestOverdue: ObjectID = await insertStore({
        times: dueAt(claim, minutesFromNow(-3)),
      });
      const due: ObjectID = await insertStore({
        times: dueAt(claim, minutesFromNow(-1)),
      });

      // Not due yet: left as it is.
      const notDue: ObjectID = await insertStore({
        times: dueAt(claim, minutesFromNow(5)),
      });
      // Due on this probe, but nothing may read them: set aside (ClaimSetAside).
      const unreadable: Array<ObjectID> = [
        await insertStore(switchedOff()),
        await insertStore({ archived: true }),
        await insertStore({ deleted: true }),
        await insertStore({ provider: DataStoreProvider.Aws }),
        await insertStore({ kind: DataStoreKind.Redis }),
        await insertStore({ connectionVariable: null }),
        await insertStore({ connectionVariable: "" }),
      ];

      const before: Map<string, StoreRow> = new Map();

      for (const id of [
        neverRead,
        longestOverdue,
        due,
        notDue,
        ...unreadable,
      ]) {
        before.set(id.toString(), await readStore(id));
      }

      const startedAt: number = Date.now();
      const claimed: Array<ClaimedStore> = await claim.claim({
        probeId: probeId,
        limit: 20,
      });
      const endedAt: number = Date.now();

      /*
       * The read is `due <= now`, a range of the (scanProbeId, due) index:
       * a store never read has no due time, so the set-aside after the claim
       * makes it due (at the claim's own clock reading), and the next claim
       * hands it out.
       */
      expect(claimed).toEqual(
        [longestOverdue, due].map((id: ObjectID): ClaimedStore => {
          return { _id: id.toString(), projectId: projectId.toString() };
        }),
      );

      const madeDue: StoreRow = await readStore(neverRead);
      expect(madeDue[claim.nextColumn]!.getTime()).toBeGreaterThanOrEqual(
        startedAt,
      );
      expect(madeDue[claim.nextColumn]!.getTime()).toBeLessThanOrEqual(endedAt);
      expect(madeDue[claim.otherNextColumn]).toEqual(
        before.get(neverRead.toString())![claim.otherNextColumn],
      );

      for (const id of [longestOverdue, due]) {
        const row: StoreRow = await readStore(id);

        // Held from the claim's own clock reading, which lies between the two.
        const heldUntil: number = row[claim.nextColumn]!.getTime();
        expect(heldUntil).toBeGreaterThanOrEqual(
          startedAt + claim.heldForMinutes * 60_000,
        );
        expect(heldUntil).toBeLessThanOrEqual(
          endedAt + claim.heldForMinutes * 60_000,
        );

        // The other work keeps its own time.
        expect(row[claim.otherNextColumn]).toEqual(
          before.get(id.toString())![claim.otherNextColumn],
        );
      }

      expect(await readStore(notDue)).toEqual(before.get(notDue.toString()));

      for (const id of unreadable) {
        const row: StoreRow = await readStore(id);
        const next: number = row[claim.nextColumn]!.getTime();

        // A quarter of an hour on, plus the spread; the other work's time kept.
        expect(next).toBeGreaterThanOrEqual(
          startedAt + SET_ASIDE_FOR_MINUTES * 60_000,
        );
        expect(next).toBeLessThanOrEqual(
          endedAt +
            (SET_ASIDE_FOR_MINUTES + SET_ASIDE_SPREAD_IN_MINUTES) * 60_000,
        );
        expect(row[claim.otherNextColumn]).toEqual(
          before.get(id.toString())![claim.otherNextColumn],
        );
      }

      // A second claim right away hands out the one made due, nothing twice.
      expect(idsOf(await claim.claim({ probeId: probeId, limit: 20 }))).toEqual(
        [neverRead.toString()],
      );
      expect(await claim.claim({ probeId: probeId, limit: 20 })).toEqual([]);
    });

    test("a store is handed only to the probe it names, of its own project - never a global probe, nor a deleted one", async () => {
      const siblings: ObjectID = await insertStore({ probe: siblingProbeId });
      // A row naming this probe from another project: never handed out.
      await insertStore({ project: otherProjectId });
      await insertStore({ probe: globalProbeId });

      const deletedProbeId: ObjectID = ObjectID.generate();
      await insertProbe({
        id: deletedProbeId,
        projectId: projectId,
        deleted: true,
      });
      await insertStore({ probe: deletedProbeId });

      for (const probe of [
        probeId,
        foreignProbeId,
        globalProbeId,
        deletedProbeId,
      ]) {
        expect({
          probe: probe.toString(),
          claimed: await claim.claim({ probeId: probe, limit: 10 }),
        }).toEqual({ probe: probe.toString(), claimed: [] });
      }

      expect(
        idsOf(await claim.claim({ probeId: siblingProbeId, limit: 10 })),
      ).toEqual([siblings.toString()]);
    });

    test("a project that is deleted, blocked, or whose subscription ended is not read; one past due still is", async () => {
      const deleted: { project: ObjectID; probe: ObjectID } =
        await insertProjectWithProbe({ deleted: true });
      const blocked: { project: ObjectID; probe: ObjectID } =
        await insertProjectWithProbe({ blocked: true });
      const canceled: { project: ObjectID; probe: ObjectID } =
        await insertProjectWithProbe({
          subscriptionStatus: SubscriptionStatus.Canceled,
        });
      const pastDue: { project: ObjectID; probe: ObjectID } =
        await insertProjectWithProbe({
          subscriptionStatus: SubscriptionStatus.PastDue,
        });

      for (const owner of [deleted, blocked, canceled]) {
        await insertStore({ project: owner.project, probe: owner.probe });

        expect(await claim.claim({ probeId: owner.probe, limit: 10 })).toEqual(
          [],
        );
      }

      // past_due is still served, because Stripe is still retrying.
      const pastDueStore: ObjectID = await insertStore({
        project: pastDue.project,
        probe: pastDue.probe,
      });

      expect(await claim.claim({ probeId: pastDue.probe, limit: 10 })).toEqual([
        { _id: pastDueStore.toString(), projectId: pastDue.project.toString() },
      ]);
    });

    test("of a store of every kind, it hands out exactly the kinds a probe reads for it", async () => {
      const kinds: Array<DataStoreKind> = Object.values(DataStoreKind);
      const kindOf: Map<string, DataStoreKind> = new Map();

      for (const [index, kind] of kinds.entries()) {
        const id: ObjectID = await insertStore({
          kind: kind,
          times: dueAt(claim, minutesFromNow(-100 + index)),
        });
        kindOf.set(id.toString(), kind);
      }

      const claimed: Array<ClaimedStore> = await claim.claim({
        probeId: probeId,
        limit: kinds.length + 1,
      });

      expect(
        claimed
          .map((store: ClaimedStore): DataStoreKind | undefined => {
            return kindOf.get(store._id);
          })
          .sort(),
      ).toEqual([...claim.kinds].sort());
    });

    test("hands out no more than the limit, and four claims at once hand out each store once", async () => {
      const ids: Array<string> = [];

      for (let index: number = 0; index < 6; index++) {
        ids.push(
          (
            await insertStore({
              times: dueAt(claim, minutesFromNow(-10 + index)),
            })
          ).toString(),
        );
      }

      expect(idsOf(await claim.claim({ probeId: probeId, limit: 2 }))).toEqual(
        ids.slice(0, 2),
      );

      // The rest, shared by four claims at once: none twice, none lost.
      await expectConcurrentClaimsHandOutEachRowOnce({
        due: ids.slice(2),
        claim: async (limit: number): Promise<Array<string>> => {
          return idsOf(await claim.claim({ probeId: probeId, limit: limit }));
        },
      });
    });

    test("a store another writer holds is skipped, not waited for, and is handed out once it is free", async () => {
      const held: ObjectID = await insertStore({
        times: dueAt(claim, minutesFromNow(-9)),
      });
      const free: Array<ObjectID> = [
        await insertStore({ times: dueAt(claim, minutesFromNow(-8)) }),
        await insertStore({ times: dueAt(claim, minutesFromNow(-7)) }),
      ];

      await expectHeldRowSkipped({
        database: database,
        schema: schema,
        table: "DataStore",
        held: held,
        free: free,
        claim: async (): Promise<Array<string>> => {
          return idsOf(await claim.claim({ probeId: probeId, limit: 10 }));
        },
      });
    });

    /*
     * The failure OneUptime issue #7194 reported, at its root: a claim held
     * every store it handed out FOR UPDATE for a whole transaction, and
     * every row that names one - a finding, an issue, a column - waited for
     * it, past lock_timeout on a busy database.
     */
    test("while a claim's row locks are held, a row that names the store is still written; only the store row itself waits", async () => {
      const store: ObjectID = await insertStore({});

      await expectClaimLocksHoldOnlyTheRow({
        database: database,
        schema: schema,
        service: DataStoreService,
        table: "DataStore",
        referencingTable: referencingTable,
        id: store,
        claim: async (): Promise<Array<string>> => {
          return idsOf(await claim.claim({ probeId: probeId, limit: 10 }));
        },
      });
    });
  });

  /*
   * WHEN A PROBE'S NEXT STORE COMES DUE (#12511). A poll that found nothing
   * tells the probe when the first store its claim may hand it comes due,
   * read by the claim's own rule, so an idle probe asks then and not at its
   * fallback poll.
   */
  describe.each(CLAIMS)(
    "when the $name claim's next store comes due",
    (claim: StoreClaim) => {
      function switchedOff(): {
        contentScan?: boolean;
        tableHealth?: boolean;
      } {
        return claim.isOn === "contentScan"
          ? { contentScan: false }
          : { tableHealth: false };
      }

      test("the first upcoming store the claim may hand the probe: not one due already, one nothing may read, or another probe's", async () => {
        const after: Date = new Date();

        // Due already: the claim's to hand out, not the next due time.
        await insertStore({ times: dueAt(claim, minutesFromNow(-1)) });

        // Coming up sooner, but nothing may read them: never a due time.
        await insertStore({
          ...switchedOff(),
          times: dueAt(claim, minutesFromNow(1)),
        });
        await insertStore({
          archived: true,
          times: dueAt(claim, minutesFromNow(2)),
        });
        await insertStore({
          kind: DataStoreKind.Redis,
          times: dueAt(claim, minutesFromNow(3)),
        });
        await insertStore({
          connectionVariable: null,
          times: dueAt(claim, minutesFromNow(4)),
        });
        await insertStore({
          provider: DataStoreProvider.Aws,
          times: dueAt(claim, minutesFromNow(5)),
        });
        await insertStore({
          deleted: true,
          times: dueAt(claim, minutesFromNow(6)),
        });

        // Another probe's, of this project: its own due time.
        const siblings: Date = minutesFromNow(7);
        await insertStore({
          probe: siblingProbeId,
          times: dueAt(claim, siblings),
        });

        const next: Date = minutesFromNow(30);
        await insertStore({ times: dueAt(claim, next) });
        const later: Date = minutesFromNow(45);
        await insertStore({ times: dueAt(claim, later) });

        expect(
          await claim.nextDueAt({ probeId: probeId, after: after }),
        ).toEqual(next);
        expect(
          await claim.nextDueAt({ probeId: siblingProbeId, after: after }),
        ).toEqual(siblings);

        // Asked from later on: the next one after then.
        expect(
          await claim.nextDueAt({ probeId: probeId, after: next }),
        ).toEqual(later);
        expect(
          await claim.nextDueAt({ probeId: probeId, after: later }),
        ).toBeNull();
      });

      test("no due time when nothing upcoming may be read, for a project not served, or through a probe the stores may not be read by", async () => {
        await insertStore({
          ...switchedOff(),
          times: dueAt(claim, minutesFromNow(10)),
        });
        await insertStore({ times: dueAt(claim, minutesFromNow(-10)) });

        expect(
          await claim.nextDueAt({ probeId: probeId, after: new Date() }),
        ).toBeNull();

        const blocked: { project: ObjectID; probe: ObjectID } =
          await insertProjectWithProbe({ blocked: true });
        const canceled: { project: ObjectID; probe: ObjectID } =
          await insertProjectWithProbe({
            subscriptionStatus: SubscriptionStatus.Canceled,
          });

        for (const owner of [blocked, canceled]) {
          await insertStore({
            project: owner.project,
            probe: owner.probe,
            times: dueAt(claim, minutesFromNow(10)),
          });

          expect(
            await claim.nextDueAt({ probeId: owner.probe, after: new Date() }),
          ).toBeNull();
        }

        // A global probe, or another project's probe, never reads a store.
        await insertStore({
          probe: globalProbeId,
          times: dueAt(claim, minutesFromNow(10)),
        });
        await insertStore({
          project: otherProjectId,
          probe: probeId,
          times: dueAt(claim, minutesFromNow(11)),
        });

        for (const probe of [globalProbeId, probeId]) {
          expect(
            await claim.nextDueAt({ probeId: probe, after: new Date() }),
          ).toBeNull();
        }
      });

      test("past as many upcoming stores as it reads, none of them readable, the last one read is the due time", async () => {
        for (let index: number = 1; index <= NEXT_DUE_ROWS_READ; index++) {
          await insertStore({
            ...switchedOff(),
            times: dueAt(claim, minutesFromNow(index)),
          });
        }

        const readable: Date = minutesFromNow(NEXT_DUE_ROWS_READ + 10);
        await insertStore({ times: dueAt(claim, readable) });

        const nextDueAt: Date | null = await claim.nextDueAt({
          probeId: probeId,
          after: new Date(),
        });

        // Asked then, the probe reads on from there and finds the readable one.
        expect(nextDueAt!.getTime()).toBeGreaterThan(
          minutesFromNow(NEXT_DUE_ROWS_READ - 1).getTime(),
        );
        expect(nextDueAt!.getTime()).toBeLessThan(readable.getTime());
        expect(
          await claim.nextDueAt({ probeId: probeId, after: nextDueAt! }),
        ).toEqual(readable);
      });
    },
  );

  describe("when the content scan claim's next store comes due, for what the probe and the project allow", () => {
    test("read for the kinds the probe may be handed: a search cluster only for a probe whose build reads one", async () => {
      const databaseKinds: ReadonlyArray<DataStoreKind> =
        getProbeClaimableKinds({ readsSearchClusters: false });
      const searchKind: DataStoreKind | undefined = PROBE_SCANNABLE_KINDS.find(
        (kind: DataStoreKind): boolean => {
          return !databaseKinds.includes(kind);
        },
      );
      expect(searchKind).toBeDefined();

      const searchCluster: Date = minutesFromNow(5);
      await insertStore({
        kind: searchKind!,
        times: { nextContentScanAt: searchCluster },
      });
      const databaseStore: Date = minutesFromNow(15);
      await insertStore({ times: { nextContentScanAt: databaseStore } });

      expect(
        await getNextContentScanDueAt({
          probeId: probeId,
          after: new Date(),
          kinds: databaseKinds,
        }),
      ).toEqual(databaseStore);
      expect(
        await getNextContentScanDueAt({
          probeId: probeId,
          after: new Date(),
          kinds: getProbeClaimableKinds({ readsSearchClusters: true }),
        }),
      ).toEqual(searchCluster);
      // Every kind a probe samples, when none is said.
      expect(
        await getNextContentScanDueAt({ probeId: probeId, after: new Date() }),
      ).toEqual(searchCluster);
    });

    test("none for a project whose Data Security scans no content, while its tables' collections still come due", async () => {
      const owner: { project: ObjectID; probe: ObjectID } =
        await insertProjectWithProbe();
      await insertSetting({
        project: owner.project,
        isContentScanEnabled: false,
      });
      const times: StoreTimes = {
        nextContentScanAt: minutesFromNow(10),
        nextTableHealthCollectionAt: minutesFromNow(20),
      };
      await insertStore({
        project: owner.project,
        probe: owner.probe,
        times: times,
      });

      expect(
        await getNextContentScanDueAt({
          probeId: owner.probe,
          after: new Date(),
        }),
      ).toBeNull();
      expect(
        await getNextTableHealthCollectionDueAt({
          probeId: owner.probe,
          after: new Date(),
        }),
      ).toEqual(times.nextTableHealthCollectionAt);
    });
  });

  /*
   * THE RESULT ROUTE'S QUESTION (#8391). A probe scans for minutes after
   * its claim; what it reports is kept only while the claim's rule still
   * holds for the store, through the probe the store names.
   */
  describe("whether a probe may still keep its scan of a store", () => {
    async function mayKeep(
      store: ObjectID,
      probe: ObjectID = probeId,
    ): Promise<boolean> {
      return await isDataStoreContentScannableByProbe({
        probeId: probe,
        dataStoreId: store,
      });
    }

    async function updateStore(store: ObjectID, set: string): Promise<void> {
      await database.query(
        `UPDATE "${schema}"."DataStore" SET ${set} WHERE "_id" = $1`,
        [store.toString()],
      );
    }

    test("a store its probe claimed: yes, though the claim moved its due time on; one never due yet: yes, it is the rule, not the schedule", async () => {
      const claimed: ObjectID = await insertStore({});
      const notDue: ObjectID = await insertStore({
        times: { nextContentScanAt: minutesFromNow(60) },
      });
      const neverScheduled: ObjectID = await insertStore({
        times: { nextContentScanAt: null },
      });

      expect(
        idsOf(await claimDueDataStoresForProbe({ probeId: probeId, limit: 1 })),
      ).toEqual([claimed.toString()]);
      expect(
        (await readStore(claimed)).nextContentScanAt!.getTime(),
      ).toBeGreaterThan(Date.now());

      for (const store of [claimed, notDue, neverScheduled]) {
        expect(await mayKeep(store)).toBe(true);
      }
    });

    test.each([
      ["the store's Scan Content turned off", `"isContentScanEnabled" = false`],
      ["the store archived", `"isArchived" = true`],
      ["the store deleted", `"deletedAt" = now()`],
      [
        "the store's connection variable cleared",
        `"probeConnectionVariable" = NULL`,
      ],
      [
        "the store's connection variable emptied",
        `"probeConnectionVariable" = ''`,
      ],
      ["the store moved to OneUptime's workers", `"scanProbeId" = NULL`],
    ])(
      "%s while its probe scanned: no; set back, yes",
      async (_reason: string, set: string) => {
        const store: ObjectID = await insertStore({});

        expect(
          idsOf(
            await claimDueDataStoresForProbe({ probeId: probeId, limit: 5 }),
          ),
        ).toEqual([store.toString()]);

        await updateStore(store, set);
        expect(await mayKeep(store)).toBe(false);

        await updateStore(
          store,
          `"isContentScanEnabled" = true, "isArchived" = false, "deletedAt" = NULL, "probeConnectionVariable" = 'ORDERS_DATABASE_URL', "scanProbeId" = '${probeId.toString()}'`,
        );
        expect(await mayKeep(store)).toBe(true);
      },
    );

    test("the project's Scan Content turned off while its probe scanned: no; a deleted setting is no setting, and one turned on is on", async () => {
      const owner: { project: ObjectID; probe: ObjectID } =
        await insertProjectWithProbe();
      const store: ObjectID = await insertStore({
        project: owner.project,
        probe: owner.probe,
      });

      expect(
        idsOf(
          await claimDueDataStoresForProbe({ probeId: owner.probe, limit: 5 }),
        ),
      ).toEqual([store.toString()]);

      await insertSetting({
        project: owner.project,
        isContentScanEnabled: false,
      });
      expect(await mayKeep(store, owner.probe)).toBe(false);

      await database.query(
        `UPDATE "${schema}"."DataSecuritySetting" SET "deletedAt" = now() WHERE "projectId" = $1`,
        [owner.project.toString()],
      );
      expect(await mayKeep(store, owner.probe)).toBe(true);

      await database.query(
        `UPDATE "${schema}"."DataSecuritySetting" SET "deletedAt" = NULL, "isContentScanEnabled" = true WHERE "projectId" = $1`,
        [owner.project.toString()],
      );
      expect(await mayKeep(store, owner.probe)).toBe(true);
    });

    test("the project suspended, blocked or deleted while its probe scanned: no; past due: still yes", async () => {
      const cases: Array<[string, string, boolean]> = [
        ["blocked", `"isBlocked" = true`, false],
        ["deleted", `"deletedAt" = now()`, false],
        [
          "canceled",
          `"paymentProviderSubscriptionStatus" = '${SubscriptionStatus.Canceled}'`,
          false,
        ],
        [
          "unpaid",
          `"paymentProviderSubscriptionStatus" = '${SubscriptionStatus.Unpaid}'`,
          false,
        ],
        [
          "metered canceled",
          `"paymentProviderMeteredSubscriptionStatus" = '${SubscriptionStatus.Canceled}'`,
          false,
        ],
        [
          "past due",
          `"paymentProviderSubscriptionStatus" = '${SubscriptionStatus.PastDue}'`,
          true,
        ],
      ];

      for (const [name, set, kept] of cases) {
        const owner: { project: ObjectID; probe: ObjectID } =
          await insertProjectWithProbe();
        const store: ObjectID = await insertStore({
          project: owner.project,
          probe: owner.probe,
        });

        expect(await mayKeep(store, owner.probe)).toBe(true);

        await database.query(
          `UPDATE "${schema}"."Project" SET ${set} WHERE "_id" = $1`,
          [owner.project.toString()],
        );

        expect({ name: name, kept: await mayKeep(store, owner.probe) }).toEqual(
          { name: name, kept: kept },
        );
      }
    });

    test("only through the probe the store names, of its own project: never another of its probes, another project's, a global one or a deleted one", async () => {
      const store: ObjectID = await insertStore({});

      for (const probe of [siblingProbeId, foreignProbeId, globalProbeId]) {
        expect(await mayKeep(store, probe)).toBe(false);
      }

      // A store naming another project's probe, or a global one.
      const foreign: ObjectID = await insertStore({ probe: foreignProbeId });
      const global: ObjectID = await insertStore({ probe: globalProbeId });
      expect(await mayKeep(foreign, foreignProbeId)).toBe(false);
      expect(await mayKeep(global, globalProbeId)).toBe(false);

      // The store's probe deleted while it scanned.
      expect(await mayKeep(store)).toBe(true);
      await database.query(
        `UPDATE "${schema}"."Probe" SET "deletedAt" = now() WHERE "_id" = $1`,
        [probeId.toString()],
      );
      expect(await mayKeep(store)).toBe(false);
    });

    test("of a store of every kind, only the kinds a probe samples, self-managed; a store that does not exist: no", async () => {
      const kept: Array<DataStoreKind> = [];

      for (const kind of Object.values(DataStoreKind)) {
        const store: ObjectID = await insertStore({ kind: kind });

        if (await mayKeep(store)) {
          kept.push(kind);
        }
      }

      expect(kept.sort()).toEqual([...PROBE_SCANNABLE_KINDS].sort());

      const cloud: ObjectID = await insertStore({
        provider: DataStoreProvider.Aws,
      });
      expect(await mayKeep(cloud)).toBe(false);
      expect(await mayKeep(ObjectID.generate())).toBe(false);
    });
  });

  describe("what sets the two claims apart", () => {
    test("a project whose Data Security scans no content has none of its stores scanned, yet their tables collected; a deleted setting is no setting", async () => {
      const scansNothing: { project: ObjectID; probe: ObjectID } =
        await insertProjectWithProbe();
      const settingDeleted: { project: ObjectID; probe: ObjectID } =
        await insertProjectWithProbe();
      const scansContent: { project: ObjectID; probe: ObjectID } =
        await insertProjectWithProbe();

      await insertSetting({
        project: scansNothing.project,
        isContentScanEnabled: false,
      });
      await insertSetting({
        project: settingDeleted.project,
        isContentScanEnabled: false,
        deleted: true,
      });
      await insertSetting({
        project: scansContent.project,
        isContentScanEnabled: true,
      });

      const stores: Map<string, ObjectID> = new Map();

      for (const owner of [scansNothing, settingDeleted, scansContent]) {
        stores.set(
          owner.probe.toString(),
          await insertStore({ project: owner.project, probe: owner.probe }),
        );
      }

      expect(
        await claimDueDataStoresForProbe({
          probeId: scansNothing.probe,
          limit: 10,
        }),
      ).toEqual([]);

      for (const owner of [settingDeleted, scansContent]) {
        expect(
          idsOf(
            await claimDueDataStoresForProbe({
              probeId: owner.probe,
              limit: 10,
            }),
          ),
        ).toEqual([stores.get(owner.probe.toString())!.toString()]);
      }

      // Data Security's switch is about content: the tables are still collected.
      expect(
        idsOf(
          await claimDueTableHealthStoresForProbe({
            probeId: scansNothing.probe,
            limit: 10,
          }),
        ),
      ).toEqual([stores.get(scansNothing.probe.toString())!.toString()]);
    });

    test("each claim moves only its own time, so a store's scans and its table collections keep their own schedules", async () => {
      const store: ObjectID = await insertStore({});

      expect(
        idsOf(await claimDueDataStoresForProbe({ probeId: probeId, limit: 5 })),
      ).toEqual([store.toString()]);

      // Its tables are still due, though its content scan is claimed.
      expect(
        idsOf(
          await claimDueTableHealthStoresForProbe({
            probeId: probeId,
            limit: 5,
          }),
        ),
      ).toEqual([store.toString()]);

      const row: StoreRow = await readStore(store);
      const scanHeldFor: number = row.nextContentScanAt!.getTime() - Date.now();
      const tablesHeldFor: number =
        row.nextTableHealthCollectionAt!.getTime() - Date.now();

      expect(scanHeldFor).toBeGreaterThan(
        (DATA_SECURITY_PROBE_CLAIM_IN_MINUTES - 1) * 60_000,
      );
      expect(scanHeldFor).toBeLessThanOrEqual(
        DATA_SECURITY_PROBE_CLAIM_IN_MINUTES * 60_000,
      );
      expect(tablesHeldFor).toBeGreaterThan(
        (TABLE_HEALTH_CLAIM_IN_MINUTES - 1) * 60_000,
      );
      expect(tablesHeldFor).toBeLessThanOrEqual(
        TABLE_HEALTH_CLAIM_IN_MINUTES * 60_000,
      );

      // Held for both now: neither hands it out again.
      expect(
        await claimDueDataStoresForProbe({ probeId: probeId, limit: 5 }),
      ).toEqual([]);
      expect(
        await claimDueTableHealthStoresForProbe({ probeId: probeId, limit: 5 }),
      ).toEqual([]);
    });
  });

  /*
   * THE WORKERS' CONTENT-SCAN CLAIM, AND THE SCAN'S QUESTION (#8325). The
   * claim read neither the project's content switch nor the project: a
   * suspended project's stores were sampled, and a project that turned
   * content scanning off had every store claimed and dropped every hour.
   */
  // A worker's S3 bucket: no scan probe.
  function workerStore(
    data: Parameters<typeof insertStore>[0] = {},
  ): Promise<ObjectID> {
    return insertStore({
      kind: DataStoreKind.AwsS3Bucket,
      provider: DataStoreProvider.Aws,
      probe: null,
      connectionVariable: null,
      ...data,
    });
  }

  describe("the workers' content-scan claim", () => {
    async function claimForWorkers(limit: number): Promise<Array<string>> {
      return idsOf(await claimDueDataStoresForWorkers({ limit: limit }));
    }

    async function mayScan(
      store: ObjectID,
      project: ObjectID = projectId,
    ): Promise<boolean> {
      return await isDataStoreContentScannableByWorkers({
        projectId: project,
        dataStoreId: store,
      });
    }

    test("hands out only the due stores no probe scans - switched on, not archived, of a kind a worker samples - one never scanned first, then the longest overdue, and holds each an hour", async () => {
      const neverScanned: ObjectID = await workerStore({
        times: { nextContentScanAt: null },
      });
      const longestOverdue: ObjectID = await workerStore({
        times: { nextContentScanAt: minutesFromNow(-30) },
      });
      const due: ObjectID = await workerStore({
        times: { nextContentScanAt: minutesFromNow(-1) },
      });
      const notDue: ObjectID = await workerStore({
        times: { nextContentScanAt: minutesFromNow(5) },
      });
      const unscannable: Array<ObjectID> = [
        await workerStore({ contentScan: false }),
        await workerStore({ archived: true }),
        await workerStore({ deleted: true }),
        await workerStore({
          kind: DataStoreKind.AwsDynamoDbTable,
          provider: DataStoreProvider.Aws,
        }),
        await workerStore({
          kind: DataStoreKind.TelemetryLogs,
          provider: DataStoreProvider.OneUptime,
        }),
        // A probe's store is the probe's to claim.
        await insertStore({}),
      ];

      const before: Map<string, StoreRow> = new Map();

      for (const id of [notDue, ...unscannable]) {
        before.set(id.toString(), await readStore(id));
      }

      const startedAt: number = Date.now();
      const claimed: Array<ClaimedStore> = await claimDueDataStoresForWorkers({
        limit: 20,
      });
      const endedAt: number = Date.now();

      expect(claimed).toEqual(
        [neverScanned, longestOverdue, due].map(
          (id: ObjectID): ClaimedStore => {
            return { _id: id.toString(), projectId: projectId.toString() };
          },
        ),
      );

      for (const id of [neverScanned, longestOverdue, due]) {
        const heldUntil: number = (
          await readStore(id)
        ).nextContentScanAt!.getTime();

        expect(heldUntil).toBeGreaterThanOrEqual(
          startedAt + DATA_SECURITY_WORKER_CLAIM_IN_HOURS * 3_600_000 - 1000,
        );
        expect(heldUntil).toBeLessThanOrEqual(
          endedAt + DATA_SECURITY_WORKER_CLAIM_IN_HOURS * 3_600_000 + 1000,
        );
      }

      // A store nothing may scan keeps its due time: scanned once it may be.
      for (const id of [notDue, ...unscannable]) {
        expect(await readStore(id)).toEqual(before.get(id.toString()));
      }

      // Held: the next run hands out nothing.
      expect(await claimForWorkers(20)).toEqual([]);
    });

    test("a project whose content scanning is off has none of its stores claimed; a deleted setting is no setting", async () => {
      const scansNothing: ObjectID = ObjectID.generate();
      const settingDeleted: ObjectID = ObjectID.generate();
      const scansContent: ObjectID = ObjectID.generate();

      for (const project of [scansNothing, settingDeleted, scansContent]) {
        await insertProject({ id: project });
      }

      await insertSetting({
        project: scansNothing,
        isContentScanEnabled: false,
      });
      await insertSetting({
        project: settingDeleted,
        isContentScanEnabled: false,
        deleted: true,
      });
      await insertSetting({
        project: scansContent,
        isContentScanEnabled: true,
      });

      const off: ObjectID = await workerStore({ project: scansNothing });
      const deletedSetting: ObjectID = await workerStore({
        project: settingDeleted,
      });
      const on: ObjectID = await workerStore({ project: scansContent });
      const before: StoreRow = await readStore(off);

      expect((await claimForWorkers(10)).sort()).toEqual(
        [deletedSetting.toString(), on.toString()].sort(),
      );
      // Not claimed and dropped every hour: left as it was.
      expect(await readStore(off)).toEqual(before);
      expect(await mayScan(off, scansNothing)).toBe(false);
      expect(await mayScan(on, scansContent)).toBe(true);
    });

    test("a project that is deleted, blocked, or whose subscription ended has none of its stores read; one past due still has", async () => {
      const refused: Array<{ project: ObjectID; store: ObjectID }> = [];

      for (const data of [
        { deleted: true },
        { blocked: true },
        { subscriptionStatus: SubscriptionStatus.Canceled },
        { subscriptionStatus: SubscriptionStatus.Unpaid },
      ]) {
        const project: ObjectID = ObjectID.generate();
        await insertProject({ id: project, ...data });
        refused.push({
          project: project,
          store: await workerStore({ project: project }),
        });
      }

      const pastDue: ObjectID = ObjectID.generate();
      await insertProject({
        id: pastDue,
        subscriptionStatus: SubscriptionStatus.PastDue,
      });
      const pastDueStore: ObjectID = await workerStore({ project: pastDue });

      expect(await claimForWorkers(20)).toEqual([pastDueStore.toString()]);

      for (const owner of refused) {
        expect(await mayScan(owner.store, owner.project)).toBe(false);
      }

      expect(await mayScan(pastDueStore, pastDue)).toBe(true);
    });

    test("of a store of every kind, it hands out exactly the kinds a worker samples, SQL Server among them", async () => {
      const kindOf: Map<string, DataStoreKind> = new Map();

      for (const [index, kind] of Object.values(DataStoreKind).entries()) {
        const id: ObjectID = await workerStore({
          kind: kind,
          provider: DataStoreProvider.SelfManaged,
          times: { nextContentScanAt: minutesFromNow(-100 + index) },
        });
        kindOf.set(id.toString(), kind);
      }

      const claimed: Array<string> = await claimForWorkers(
        Object.values(DataStoreKind).length + 1,
      );

      expect(
        claimed
          .map((id: string): DataStoreKind | undefined => {
            return kindOf.get(id);
          })
          .sort(),
      ).toEqual([...WORKER_CLAIMED_DATA_STORE_KINDS].sort());
      expect(WORKER_CLAIMED_DATA_STORE_KINDS).toContain(
        DataStoreKind.SqlServer,
      );
    });

    test("hands out no more than the limit, and four runs at once hand out each store once", async () => {
      const ids: Array<string> = [];

      for (let index: number = 0; index < 6; index++) {
        ids.push(
          (
            await workerStore({
              times: { nextContentScanAt: minutesFromNow(-10 + index) },
            })
          ).toString(),
        );
      }

      expect(await claimForWorkers(2)).toEqual(ids.slice(0, 2));

      await expectConcurrentClaimsHandOutEachRowOnce({
        due: ids.slice(2),
        claim: claimForWorkers,
      });
    });

    test("a store another writer holds is skipped, not waited for", async () => {
      const held: ObjectID = await workerStore({
        times: { nextContentScanAt: minutesFromNow(-9) },
      });
      const free: Array<ObjectID> = [
        await workerStore({ times: { nextContentScanAt: minutesFromNow(-8) } }),
        await workerStore({ times: { nextContentScanAt: minutesFromNow(-7) } }),
      ];

      await expectHeldRowSkipped({
        database: database,
        schema: schema,
        table: "DataStore",
        held: held,
        free: free,
        claim: async (): Promise<Array<string>> => {
          return await claimForWorkers(10);
        },
      });
    });

    test("the scan's question: each switch off, archived, a probe's store, another project's id - no; a store not yet due - still yes", async () => {
      const scannable: ObjectID = await workerStore({});
      const notDue: ObjectID = await workerStore({
        times: { nextContentScanAt: minutesFromNow(60) },
      });

      expect(await mayScan(scannable)).toBe(true);
      // Scan Now makes a store due, and the claim's hold moves it on.
      expect(await mayScan(notDue)).toBe(true);
      expect(await mayScan(scannable, otherProjectId)).toBe(false);
      expect(await mayScan(ObjectID.generate())).toBe(false);

      for (const id of [
        await workerStore({ contentScan: false }),
        await workerStore({ archived: true }),
        await workerStore({ deleted: true }),
        await workerStore({ kind: DataStoreKind.MongoDb }),
        await insertStore({}),
      ]) {
        expect(await mayScan(id)).toBe(false);
      }

      await insertSetting({ project: projectId, isContentScanEnabled: false });

      expect(await mayScan(scannable)).toBe(false);
    });

    /*
     * OneUptime issue #8450: most of DataStore is telemetry and cloud kinds no worker samples,
     * and the claim read all of it, every five minutes. Through the ("kind",
     * "nextContentScanAt") index of the stores no probe scans, it reads only the due stores of
     * the kinds a worker samples.
     */
    describe("on a table of mostly kinds no worker samples", () => {
      // Stores of kinds no worker samples, all due: never claimed, never moved on.
      async function seedUnsampled(count: number): Promise<void> {
        await database.query(
          `INSERT INTO "${schema}"."DataStore"
            ("_id", "projectId", "name", "storeKey", "kind", "provider", "isContentScanEnabled",
             "isTableHealthEnabled", "isArchived", "nextContentScanAt", "createdAt", "updatedAt", "version")
           SELECT gen_random_uuid(), $1, 'Telemetry ' || n, 'telemetry:' || n,
                  (ARRAY[$3, $4, $5])[1 + n % 3], $6, true, true, false,
                  CASE WHEN n % 4 = 0 THEN NULL ELSE now() - (n || ' seconds')::interval END,
                  now(), now(), 1
           FROM generate_series(1, $2) AS n`,
          [
            projectId.toString(),
            count,
            DataStoreKind.TelemetryLogs,
            DataStoreKind.TelemetryTraces,
            DataStoreKind.AwsDynamoDbTable,
            DataStoreProvider.OneUptime,
          ],
        );
      }

      async function analyze(): Promise<void> {
        for (const table of ["Project", "DataSecuritySetting", "DataStore"]) {
          await database.query(`VACUUM ANALYZE "${schema}"."${table}"`);
        }
      }

      interface PlanNode {
        "Node Type": string;
        "Relation Name"?: string;
        "Index Name"?: string;
        Plans?: Array<PlanNode>;
      }

      function nodesOf(node: PlanNode): Array<PlanNode> {
        return [
          node,
          ...(node.Plans || []).flatMap((child: PlanNode): Array<PlanNode> => {
            return nodesOf(child);
          }),
        ];
      }

      // The claim's plan, as the planner chooses it with the claim's own parameters, not run.
      async function claimPlan(): Promise<PlanNode> {
        const now: Date = new Date();
        const explained: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
          await database.query(
            `EXPLAIN (FORMAT JSON) ${CLAIM_DUE_DATA_STORES_FOR_WORKERS_STATEMENT}`,
            [
              now,
              [...WORKER_CLAIMED_DATA_STORE_KINDS],
              SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
              50,
              new Date(now.getTime() + 3_600_000),
            ],
          );

        return explained[0]!["QUERY PLAN"][0]!.Plan;
      }

      async function definitionOf(indexName: string): Promise<string> {
        const rows: Array<{ indexdef: string }> = await database.query(
          `SELECT indexdef FROM pg_indexes WHERE schemaname = $1 AND indexname = $2`,
          [schema, indexName],
        );

        expect(rows).toHaveLength(1);

        return rows[0]!.indexdef;
      }

      test("the table has the index: each kind's due time, of the stores no probe scans", async () => {
        const rows: Array<{ indexdef: string }> = await database.query(
          `SELECT indexdef FROM pg_indexes WHERE schemaname = $1 AND tablename = 'DataStore'`,
          [schema],
        );

        expect(
          rows.filter((row: { indexdef: string }): boolean => {
            return row.indexdef.includes(
              `(kind, "nextContentScanAt") WHERE ("scanProbeId" IS NULL)`,
            );
          }),
        ).toHaveLength(1);
      });

      test("EXPLAIN: the claim reads DataStore only through that index, never the whole table", async () => {
        await seedUnsampled(20_000);

        for (let index: number = 0; index < 30; index++) {
          await workerStore({
            times: { nextContentScanAt: minutesFromNow(-index - 1) },
          });
          await workerStore({
            contentScan: false,
            times: { nextContentScanAt: minutesFromNow(-index - 1) },
          });
          await workerStore({
            times: { nextContentScanAt: minutesFromNow(index + 5) },
          });
        }

        await analyze();

        const nodes: Array<PlanNode> = nodesOf(await claimPlan());

        expect(
          nodes.some((node: PlanNode): boolean => {
            return (
              node["Node Type"] === "Seq Scan" &&
              node["Relation Name"] === "DataStore"
            );
          }),
        ).toBe(false);

        const read: Array<string> = nodes
          .filter((node: PlanNode): boolean => {
            return (
              (node["Node Type"] === "Bitmap Index Scan" ||
                node["Node Type"] === "Index Scan") &&
              Boolean(node["Index Name"])
            );
          })
          .map((node: PlanNode): string => {
            return node["Index Name"]!;
          });
        const definitions: Array<string> = await Promise.all(
          read.map(definitionOf),
        );

        expect(
          definitions.some((definition: string): boolean => {
            return definition.includes(
              `(kind, "nextContentScanAt") WHERE ("scanProbeId" IS NULL)`,
            );
          }),
        ).toBe(true);
      });

      test("and hands out what it always did: the sampled kinds' due stores, never scanned first, then the longest overdue", async () => {
        await seedUnsampled(5_000);

        const neverScanned: ObjectID = await workerStore({
          times: { nextContentScanAt: null },
        });
        const due: Array<ObjectID> = [];

        for (let index: number = 0; index < 5; index++) {
          due.push(
            await workerStore({
              kind:
                index % 2 === 0
                  ? DataStoreKind.PostgreSql
                  : DataStoreKind.AwsS3Bucket,
              provider:
                index % 2 === 0
                  ? DataStoreProvider.SelfManaged
                  : DataStoreProvider.Aws,
              times: { nextContentScanAt: minutesFromNow(-50 + index) },
            }),
          );
        }

        await workerStore({ contentScan: false });
        await workerStore({
          times: { nextContentScanAt: minutesFromNow(30) },
        });
        await analyze();

        expect(await claimForWorkers(50)).toEqual(
          [neverScanned, ...due].map((id: ObjectID): string => {
            return id.toString();
          }),
        );
        // None of the telemetry is touched: still due, as it was.
        const moved: Array<{ count: string }> = await database.query(
          `SELECT count(*) AS count FROM "${schema}"."DataStore"
           WHERE "kind" = ANY($1::text[]) AND "nextContentScanAt" > now()`,
          [
            [
              DataStoreKind.TelemetryLogs,
              DataStoreKind.TelemetryTraces,
              DataStoreKind.AwsDynamoDbTable,
            ],
          ],
        );

        expect(Number(moved[0]!.count)).toBe(0);
      });
    });
  });

  /*
   * THE HOURLY TELEMETRY SCAN'S RULE (#8323): a project served that scans
   * telemetry, and of it the services whose store's switch is on.
   */
  describe("the telemetry scan's rule", () => {
    test("a project's telemetry is read when it is served and scans telemetry; its Scan Content switch is not the telemetry scan's", async () => {
      expect(await isProjectTelemetryScannable(projectId)).toBe(true);

      const contentOff: ObjectID = ObjectID.generate();
      await insertProject({ id: contentOff });
      await insertSetting({
        project: contentOff,
        isContentScanEnabled: false,
        isTelemetryScanEnabled: true,
      });

      expect(await isProjectTelemetryScannable(contentOff)).toBe(true);

      const telemetryOff: ObjectID = ObjectID.generate();
      await insertProject({ id: telemetryOff });
      await insertSetting({
        project: telemetryOff,
        isContentScanEnabled: true,
        isTelemetryScanEnabled: false,
      });

      expect(await isProjectTelemetryScannable(telemetryOff)).toBe(false);

      const settingDeleted: ObjectID = ObjectID.generate();
      await insertProject({ id: settingDeleted });
      await insertSetting({
        project: settingDeleted,
        isContentScanEnabled: true,
        isTelemetryScanEnabled: false,
        deleted: true,
      });

      expect(await isProjectTelemetryScannable(settingDeleted)).toBe(true);
    });

    test("a project that is deleted, blocked, or whose subscription ended is not read; one past due is; one that does not exist is not", async () => {
      for (const data of [
        { deleted: true },
        { blocked: true },
        { subscriptionStatus: SubscriptionStatus.Canceled },
      ]) {
        const project: ObjectID = ObjectID.generate();
        await insertProject({ id: project, ...data });

        expect(await isProjectTelemetryScannable(project)).toBe(false);
      }

      const pastDue: ObjectID = ObjectID.generate();
      await insertProject({
        id: pastDue,
        subscriptionStatus: SubscriptionStatus.PastDue,
      });

      expect(await isProjectTelemetryScannable(pastDue)).toBe(true);
      expect(await isProjectTelemetryScannable(ObjectID.generate())).toBe(
        false,
      );
    });

    test("the services left out: the project's telemetry stores switched off, by kind - not one switched on, deleted, of another project, or not telemetry", async () => {
      const service: string = ObjectID.generate().toString();
      const rumApplication: string = ObjectID.generate().toString();
      const telemetryStore: (
        owner: string,
        kind: DataStoreKind,
        data?: Parameters<typeof insertStore>[0],
      ) => Promise<ObjectID> = (
        owner: string,
        kind: DataStoreKind,
        data: Parameters<typeof insertStore>[0] = {},
      ): Promise<ObjectID> => {
        return insertStore({
          kind: kind,
          provider: DataStoreProvider.OneUptime,
          probe: null,
          storeKey: telemetryDataStoreKey({ serviceId: owner, kind: kind }),
          ...data,
        });
      };

      await telemetryStore(service, DataStoreKind.TelemetryLogs, {
        contentScan: false,
      });
      await telemetryStore(service, DataStoreKind.TelemetryTraces);
      await telemetryStore(
        rumApplication,
        DataStoreKind.TelemetrySessionReplays,
        { contentScan: false },
      );
      await telemetryStore(
        ObjectID.generate().toString(),
        DataStoreKind.TelemetryExceptions,
        { contentScan: false, deleted: true },
      );
      await telemetryStore(
        ObjectID.generate().toString(),
        DataStoreKind.TelemetryLogs,
        { contentScan: false, project: otherProjectId },
      );
      await workerStore({ contentScan: false });

      const off: Map<DataStoreKind, ReadonlySet<string>> = new Map(
        await getTelemetryOwnersNotScanned(projectId),
      );

      expect(
        Array.from(off.entries())
          .map(([kind, owners]: [DataStoreKind, ReadonlySet<string>]) => {
            return [kind, Array.from(owners)];
          })
          .sort(),
      ).toEqual(
        [
          [DataStoreKind.TelemetryLogs, [service]],
          [DataStoreKind.TelemetrySessionReplays, [rumApplication]],
        ].sort(),
      );
    });
  });
});
